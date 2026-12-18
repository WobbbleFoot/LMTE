//! Settings and session state for LMTE (GLib KeyFile format).
//!
//! Settings: `$XDG_CONFIG_HOME/lmte/settings.ini`.
//! Session: `$XDG_STATE_HOME/lmte/` (mode 0700) holding `session.ini` and
//! `drafts/<tab-id>.md`, every file mode 0600, all written atomically
//! (via `lmte_file::write_private`).
//!
//! Every value read from disk is checked: settings fall back to their
//! defaults key by key, and a session file that is not exactly what
//! [`SessionStore::save`] writes is treated as unreadable, so that no draft
//! is ever deleted on the word of a damaged file. Tab ids are file names, so
//! they are restricted to `[A-Za-z0-9_-]{1,64}` ([`is_valid_tab_id`]) and
//! can never name anything outside the drafts directory.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use glib::{KeyFile, KeyFileFlags};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewPreference {
    Formatted,
    Syntax,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: Theme,
    /// Document font family; `None` = DESIGN.md default.
    pub font_family: Option<String>,
    pub font_size_pt: f64,
    pub word_wrap: bool,
    /// "Formatting" switch: off removes Formatted view entirely.
    pub formatting: bool,
    pub view: ViewPreference,
    pub status_bar: bool,
    pub session_restore: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            font_family: None,
            font_size_pt: 11.0,
            word_wrap: true,
            formatting: true,
            view: ViewPreference::Formatted,
            status_bar: true,
            session_restore: true,
        }
    }
}

/// Group that holds every setting.
const SETTINGS_GROUP: &str = "settings";
/// A settings file larger than this is not read (defaults are used).
const SETTINGS_MAX_BYTES: u64 = 1024 * 1024;

const KEY_THEME: &str = "theme";
const KEY_FONT_FAMILY: &str = "font-family";
const KEY_FONT_SIZE: &str = "font-size";
const KEY_WORD_WRAP: &str = "word-wrap";
const KEY_FORMATTING: &str = "formatting";
const KEY_VIEW: &str = "view";
const KEY_STATUS_BAR: &str = "status-bar";
const KEY_SESSION_RESTORE: &str = "session-restore";

impl Settings {
    /// Smallest document font size; smaller stored values are raised to it.
    pub const MIN_FONT_SIZE_PT: f64 = 6.0;
    /// Largest document font size; larger stored values are lowered to it.
    pub const MAX_FONT_SIZE_PT: f64 = 72.0;

    /// Loads from the default path; missing or unreadable files give defaults.
    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    /// Loads `path`. A missing, unreadable, non-regular, oversized (over
    /// 1 MiB) or syntactically broken file gives the defaults. Otherwise each
    /// key is read on its own: unknown keys are ignored, and a missing or
    /// invalid value gives that key's default. Invalid UTF-8 only spoils the
    /// values it occurs in. Font sizes are clamped to
    /// [`MIN_FONT_SIZE_PT`](Self::MIN_FONT_SIZE_PT)..=[`MAX_FONT_SIZE_PT`](Self::MAX_FONT_SIZE_PT);
    /// a non-finite size gives the default. A font family that is empty or
    /// contains control characters gives `None`.
    pub fn load_from(path: &Path) -> Self {
        match read_regular_file(path, SETTINGS_MAX_BYTES, Links::Follow) {
            Ok(bytes) => Self::from_ini(&lossy_text(&bytes)),
            Err(_) => Self::default(),
        }
    }

    fn from_ini(text: &str) -> Self {
        let defaults = Self::default();
        let kf = KeyFile::new();
        if kf.load_from_data(text, KeyFileFlags::NONE).is_err() {
            return defaults;
        }
        let raw = |key: &str| kf.value(SETTINGS_GROUP, key).ok();
        let flag =
            |key: &str, default: bool| raw(key).and_then(|v| parse_bool(&v)).unwrap_or(default);
        Self {
            theme: raw(KEY_THEME)
                .and_then(|v| parse_theme(&v))
                .unwrap_or(defaults.theme),
            font_family: kf
                .string(SETTINGS_GROUP, KEY_FONT_FAMILY)
                .ok()
                .and_then(|v| clean_font_family(&v)),
            font_size_pt: raw(KEY_FONT_SIZE)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .and_then(clamp_font_size)
                .unwrap_or(defaults.font_size_pt),
            word_wrap: flag(KEY_WORD_WRAP, defaults.word_wrap),
            formatting: flag(KEY_FORMATTING, defaults.formatting),
            view: raw(KEY_VIEW)
                .and_then(|v| parse_view(&v))
                .unwrap_or(defaults.view),
            status_bar: flag(KEY_STATUS_BAR, defaults.status_bar),
            session_restore: flag(KEY_SESSION_RESTORE, defaults.session_restore),
        }
    }

    /// Saves to the default path.
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::default_path())
    }

    /// Writes `path` atomically with mode 0600 (missing parent directories
    /// are created with mode 0700). Keys and comments of an existing readable
    /// file that LMTE does not know are kept, so a newer version's settings
    /// survive a run of an older one. Values are normalized the way
    /// [`load_from`](Self::load_from) reads them: the font size is clamped
    /// (non-finite gives the default) and a font family `load_from` would
    /// refuse is not written.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let kf = existing_settings(path);
        let g = SETTINGS_GROUP;
        kf.set_string(g, KEY_THEME, theme_name(self.theme));
        match self.font_family.as_deref().and_then(clean_font_family) {
            Some(family) => kf.set_string(g, KEY_FONT_FAMILY, &family),
            None => {
                // Absent already is fine.
                let _ = kf.remove_key(g, KEY_FONT_FAMILY);
            }
        }
        let size = clamp_font_size(self.font_size_pt).unwrap_or(Self::default().font_size_pt);
        kf.set_double(g, KEY_FONT_SIZE, size);
        kf.set_boolean(g, KEY_WORD_WRAP, self.word_wrap);
        kf.set_boolean(g, KEY_FORMATTING, self.formatting);
        kf.set_string(g, KEY_VIEW, view_name(self.view));
        kf.set_boolean(g, KEY_STATUS_BAR, self.status_bar);
        kf.set_boolean(g, KEY_SESSION_RESTORE, self.session_restore);
        lmte_file::write_private(path, kf.to_data().as_bytes())
    }

    /// `$XDG_CONFIG_HOME/lmte/settings.ini` (GLib's user config dir).
    pub fn default_path() -> PathBuf {
        glib::user_config_dir().join("lmte").join("settings.ini")
    }
}

/// The existing settings file as a KeyFile (comments kept), or an empty one
/// when it is missing or unreadable.
fn existing_settings(path: &Path) -> KeyFile {
    if let Ok(bytes) = read_regular_file(path, SETTINGS_MAX_BYTES, Links::Follow) {
        let kf = KeyFile::new();
        let flags = KeyFileFlags::KEEP_COMMENTS | KeyFileFlags::KEEP_TRANSLATIONS;
        if kf.load_from_data(&lossy_text(&bytes), flags).is_ok() {
            return kf;
        }
    }
    KeyFile::new()
}

fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::System => "system",
        Theme::Light => "light",
        Theme::Dark => "dark",
    }
}

fn parse_theme(v: &str) -> Option<Theme> {
    [Theme::System, Theme::Light, Theme::Dark]
        .into_iter()
        .find(|&t| v.trim().eq_ignore_ascii_case(theme_name(t)))
}

fn view_name(view: ViewPreference) -> &'static str {
    match view {
        ViewPreference::Formatted => "formatted",
        ViewPreference::Syntax => "syntax",
    }
}

fn parse_view(v: &str) -> Option<ViewPreference> {
    [ViewPreference::Formatted, ViewPreference::Syntax]
        .into_iter()
        .find(|&t| v.trim().eq_ignore_ascii_case(view_name(t)))
}

/// `true`/`false` (any case) or `1`/`0`, surrounding spaces allowed.
fn parse_bool(v: &str) -> Option<bool> {
    let v = v.trim();
    if v == "1" || v.eq_ignore_ascii_case("true") {
        Some(true)
    } else if v == "0" || v.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn clamp_font_size(pt: f64) -> Option<f64> {
    pt.is_finite()
        .then(|| pt.clamp(Settings::MIN_FONT_SIZE_PT, Settings::MAX_FONT_SIZE_PT))
}

/// A usable font family name: trimmed, non-empty, no control characters.
fn clean_font_family(v: &str) -> Option<String> {
    let v = v.trim();
    (!v.is_empty() && !v.chars().any(char::is_control)).then(|| v.to_owned())
}

/// Bytes as text for KeyFile: invalid UTF-8 and NUL become U+FFFD. NUL must
/// never reach GLib, which would cut the text short there.
fn lossy_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.contains('\0') {
        text.replace('\0', "\u{FFFD}")
    } else {
        text.into_owned()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Links {
    Follow,
    Refuse,
}

/// Reads a regular file of at most `max` bytes. Anything else (directory,
/// FIFO, device, socket, and with [`Links::Refuse`] a symlink) is refused
/// with `InvalidData` before it is opened, so a FIFO cannot block the read.
fn read_regular_file(path: &Path, max: u64, links: Links) -> io::Result<Vec<u8>> {
    let meta = match links {
        Links::Follow => fs::metadata(path)?,
        Links::Refuse => fs::symlink_metadata(path)?,
    };
    if !meta.is_file() {
        return Err(invalid_data("not a regular file"));
    }
    let file = File::open(path)?;
    // The path may have changed since the check.
    if !file.metadata()?.is_file() {
        return Err(invalid_data("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid_data("file too large"));
    }
    Ok(bytes)
}

fn invalid_data(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

fn invalid_input(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTab {
    /// Stable id; also the draft file name.
    pub id: String,
    /// The file the tab shows, if saved.
    pub path: Option<PathBuf>,
    /// True when a draft holds unsaved text for this tab.
    pub has_draft: bool,
    /// Caret offset in characters.
    pub caret: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SessionWindow {
    pub tabs: Vec<SessionTab>,
    pub active: usize,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Session {
    pub windows: Vec<SessionWindow>,
}

#[derive(Debug)]
pub enum SessionLoad {
    /// No session file (first run or session restore off last time).
    Empty,
    Loaded(Session),
    /// The session file exists but cannot be read: every draft comes back as a recovered tab.
    ///
    /// Also returned when the session file is missing but drafts exist
    /// (which LMTE itself never leaves behind), so they are not orphaned.
    /// Recovered tabs are sorted by id (roughly creation order), have no
    /// path, `has_draft` set and caret 0.
    Unreadable {
        recovered: Vec<SessionTab>,
    },
}

/// Owns the state directory.
#[derive(Clone, Debug)]
pub struct SessionStore {
    dir: PathBuf,
}

const SESSION_FILE: &str = "session.ini";
const DRAFTS_DIR: &str = "drafts";
const DRAFT_SUFFIX: &str = ".md";
/// Prefix and suffix of `lmte_file::write_private`'s temp files; one left
/// over by a crash is removed by the clean-ups.
const TEMP_PREFIX: &str = ".lmte-";
const TEMP_SUFFIX: &str = ".tmp";

const SESSION_GROUP: &str = "session";
const KEY_VERSION: &str = "version";
const KEY_WINDOWS: &str = "windows";
const SESSION_VERSION: u64 = 1;
const WINDOW_GROUP_PREFIX: &str = "window-";
const TAB_KEY_PREFIX: &str = "tab-";
const KEY_TABS: &str = "tabs";
const KEY_ACTIVE: &str = "active";
const KEY_WIDTH: &str = "width";
const KEY_HEIGHT: &str = "height";
const KEY_MAXIMIZED: &str = "maximized";

/// A session file larger than this is unreadable (tens of thousands of tabs fit).
const SESSION_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Drafts larger than this are refused. Far above anything LMTE writes: a
/// 64 MB Windows-1252 file can grow to about 192 MB as UTF-8.
const DRAFT_MAX_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TAB_ID_LEN: usize = 64;

/// A tab id that may name a draft file: 1 to 64 characters, each an ASCII
/// letter, digit, `_` or `-`. Such an id can never contain a path separator
/// or a dot, so `drafts/<id>.md` always stays inside the drafts directory and
/// never collides with a hidden temp file.
pub fn is_valid_tab_id(id: &str) -> bool {
    (1..=MAX_TAB_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl SessionStore {
    /// `$XDG_STATE_HOME/lmte`, created with mode 0700.
    pub fn open_default() -> io::Result<Self> {
        Self::open(&glib::user_state_dir().join("lmte"))
    }

    /// A store in `dir` (tests), created with mode 0700.
    ///
    /// Missing parents are created with mode 0700 too. An existing `dir` or
    /// `dir/drafts` whose mode is not 0700 is changed to 0700; that failing
    /// (for example for another user's directory) is an error, as is a `dir`
    /// that is not a directory.
    pub fn open(dir: &Path) -> io::Result<Self> {
        let store = Self {
            dir: dir.to_path_buf(),
        };
        ensure_private_dir(&store.dir)?;
        ensure_private_dir(&store.drafts_dir())?;
        Ok(store)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn session_path(&self) -> PathBuf {
        self.dir.join(SESSION_FILE)
    }

    fn drafts_dir(&self) -> PathBuf {
        self.dir.join(DRAFTS_DIR)
    }

    fn draft_path(&self, tab_id: &str) -> io::Result<PathBuf> {
        if !is_valid_tab_id(tab_id) {
            return Err(invalid_input("invalid tab id"));
        }
        Ok(self.drafts_dir().join(format!("{tab_id}{DRAFT_SUFFIX}")))
    }

    /// Reads session.ini.
    ///
    /// `Empty` when there is no session file and no draft. `Loaded` when the
    /// file has the structure [`save`](Self::save) writes: a `[session]`
    /// group with `version=1` and `windows=N`, exactly the groups
    /// `[window-0]` to `[window-(N-1)]`, and in each a `tabs=M` count with
    /// exactly the entries `tab-0-*` to `tab-(M-1)-*`, every one with a
    /// valid id unique across the session. Unknown keys and groups are
    /// ignored. Because save writes `[session]` last, a truncated file never
    /// loads as a shorter session. Within that structure, a bad scalar falls
    /// back on its own: caret 0, size 0 (negative sizes too), not maximized,
    /// an active index past the last tab is clamped to it, a path that cannot
    /// be read is `None`, and a `has_draft` that cannot be read is true
    /// exactly when the draft file exists. Anything else (unreadable, not a
    /// regular file, not UTF-8, a NUL byte, a syntax error, a missing or
    /// unknown version, a window or tab count that does not match the
    /// entries, a missing, invalid or duplicate tab id, a malformed
    /// `window-`/`tab-` index, over 16 MiB) gives `Unreadable` with one
    /// recovered tab per draft file.
    ///
    /// `has_draft` is reported as stored: a tab may say it has a draft whose
    /// file does not exist (a crash between the session write and the first
    /// draft write), so [`read_draft`](Self::read_draft) can fail with
    /// `NotFound`.
    pub fn load(&self) -> SessionLoad {
        let path = self.session_path();
        if let Err(e) = fs::symlink_metadata(&path)
            && e.kind() == io::ErrorKind::NotFound
        {
            let recovered = self.recovered_tabs();
            return if recovered.is_empty() {
                SessionLoad::Empty
            } else {
                SessionLoad::Unreadable { recovered }
            };
        }
        let session = read_regular_file(&path, SESSION_MAX_BYTES, Links::Follow)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|text| !text.contains('\0'))
            .and_then(|text| session_from_ini(&text, &self.drafts_dir()));
        match session {
            Some(session) => SessionLoad::Loaded(session),
            None => SessionLoad::Unreadable {
                recovered: self.recovered_tabs(),
            },
        }
    }

    /// Writes session.ini atomically. Call on every window/tab open, close and
    /// reorder, before a new tab's first draft is written, and at quit.
    ///
    /// Every tab id must be valid ([`is_valid_tab_id`]) and unique across
    /// the session; otherwise nothing is written and the error is
    /// `InvalidInput`. Paths are stored as KeyFile-escaped strings (any UTF-8
    /// path round-trips, including spaces, `=`, `#` and newlines); a path
    /// that is not UTF-8 is stored as hex bytes; an empty path or one with a
    /// NUL byte (neither can name a file) is stored as no path.
    pub fn save(&self, session: &Session) -> io::Result<()> {
        let text = session_to_ini(session)?;
        lmte_file::write_private(&self.session_path(), text.as_bytes())
    }

    /// Writes `drafts/<tab_id>.md` atomically with mode 0600. An invalid id
    /// is `InvalidInput`.
    pub fn write_draft(&self, tab_id: &str, text: &str) -> io::Result<()> {
        lmte_file::write_private(&self.draft_path(tab_id)?, text.as_bytes())
    }

    /// Reads a draft. An invalid id is `InvalidInput`; a missing draft is
    /// `NotFound`; a draft that is a symlink or not a regular file is
    /// `InvalidData` and never opened. Bytes that are not UTF-8, and NUL
    /// (which a text buffer cannot hold), come back as U+FFFD, so a damaged
    /// draft still gives back as much text as possible.
    pub fn read_draft(&self, tab_id: &str) -> io::Result<String> {
        let bytes = read_regular_file(&self.draft_path(tab_id)?, DRAFT_MAX_BYTES, Links::Refuse)?;
        Ok(match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => text,
            Ok(text) => text.replace('\0', "\u{FFFD}"),
            Err(e) => lossy_text(e.as_bytes()),
        })
    }

    /// Deletes a draft. A draft that does not exist is not an error. An
    /// invalid id is `InvalidInput`.
    pub fn delete_draft(&self, tab_id: &str) -> io::Result<()> {
        ignore_not_found(fs::remove_file(self.draft_path(tab_id)?))
    }

    /// Removes drafts `session` does not list (call after a successful load).
    ///
    /// A draft counts as listed when any tab in `session` has its id, whatever
    /// that tab's `has_draft` says: the session file is written before a
    /// tab's first draft, and a crash between the two must not cost the draft.
    /// Leftover temp files from interrupted writes are removed too. Files that
    /// are not drafts and subdirectories are left alone. Every removal is
    /// attempted; the first error is returned.
    pub fn remove_unlisted_drafts(&self, session: &Session) -> io::Result<()> {
        let listed: HashSet<&str> = session
            .windows
            .iter()
            .flat_map(|w| &w.tabs)
            .map(|t| t.id.as_str())
            .collect();
        self.remove_drafts_where(|id| !listed.contains(id))
    }

    /// Deletes session.ini and all drafts (session restore turned off).
    ///
    /// Drafts go first and session.ini last, so an interrupted clear never
    /// leaves drafts without a session file. Leftover temp files are removed
    /// too. Every removal is attempted; the first error is returned.
    pub fn clear(&self) -> io::Result<()> {
        let drafts = self.remove_drafts_where(|_| true);
        let session = ignore_not_found(fs::remove_file(self.session_path()));
        let temps = remove_temp_files(&self.dir);
        drafts.and(session).and(temps)
    }

    /// Removes `<id>.md` entries (files or symlinks, never directories) whose
    /// id matches, plus temp files, in the drafts directory.
    fn remove_drafts_where(&self, mut remove: impl FnMut(&str) -> bool) -> io::Result<()> {
        let dir = self.drafts_dir();
        let entries = match dir_entries(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let mut result = Ok(());
        for entry in entries {
            let doomed = match &entry.kind {
                EntryKind::Draft(id) => !entry.is_dir && remove(id),
                EntryKind::Temp => !entry.is_dir,
                EntryKind::Other => false,
            };
            if doomed {
                let removed = ignore_not_found(fs::remove_file(dir.join(&entry.name)));
                result = result.and(removed);
            }
        }
        result
    }

    /// One tab per regular draft file, sorted by id.
    fn recovered_tabs(&self) -> Vec<SessionTab> {
        let mut ids: Vec<String> = dir_entries(&self.drafts_dir())
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.is_file)
            .filter_map(|e| match e.kind {
                EntryKind::Draft(id) => Some(id),
                _ => None,
            })
            .collect();
        ids.sort();
        ids.into_iter()
            .map(|id| SessionTab {
                id,
                path: None,
                has_draft: true,
                caret: 0,
            })
            .collect()
    }
}

fn ignore_not_found(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Creates `dir` (and missing parents) with mode 0700, and sets an existing
/// one to exactly 0700.
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = fs::metadata(dir)?;
    if !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "the state path is not a directory",
        ));
    }
    // Also covers a mode the umask narrowed below 0700 at creation.
    if meta.permissions().mode() & 0o7777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

enum EntryKind {
    /// `<valid id>.md`
    Draft(String),
    /// A temp file left by an interrupted atomic write.
    Temp,
    Other,
}

struct DirEntryInfo {
    name: OsString,
    kind: EntryKind,
    /// A regular file (not a symlink).
    is_file: bool,
    is_dir: bool,
}

fn dir_entries(dir: &Path) -> io::Result<Vec<DirEntryInfo>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        // `file_type` does not follow symlinks.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let kind = match name.to_str() {
            Some(s) => match s.strip_suffix(DRAFT_SUFFIX) {
                Some(id) if is_valid_tab_id(id) => EntryKind::Draft(id.to_owned()),
                _ if s.starts_with(TEMP_PREFIX) && s.ends_with(TEMP_SUFFIX) => EntryKind::Temp,
                _ => EntryKind::Other,
            },
            None => EntryKind::Other,
        };
        out.push(DirEntryInfo {
            name,
            kind,
            is_file: file_type.is_file(),
            is_dir: file_type.is_dir(),
        });
    }
    Ok(out)
}

/// Removes leftover temp files directly in `dir`.
fn remove_temp_files(dir: &Path) -> io::Result<()> {
    let entries = match dir_entries(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut result = Ok(());
    for entry in entries {
        if matches!(entry.kind, EntryKind::Temp) && !entry.is_dir {
            result = result.and(ignore_not_found(fs::remove_file(dir.join(&entry.name))));
        }
    }
    result
}

fn tab_key(index: usize, field: &str) -> String {
    format!("tab-{index}-{field}")
}

const FIELD_ID: &str = "id";
const FIELD_PATH: &str = "path";
const FIELD_PATH_HEX: &str = "path-hex";
const FIELD_HAS_DRAFT: &str = "has-draft";
const FIELD_CARET: &str = "caret";

fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn session_to_ini(session: &Session) -> io::Result<String> {
    let mut seen = HashSet::new();
    for tab in session.windows.iter().flat_map(|w| &w.tabs) {
        if !is_valid_tab_id(&tab.id) {
            return Err(invalid_input("invalid tab id"));
        }
        if !seen.insert(tab.id.as_str()) {
            return Err(invalid_input("duplicate tab id"));
        }
    }

    let kf = KeyFile::new();
    for (w, window) in session.windows.iter().enumerate() {
        let g = format!("{WINDOW_GROUP_PREFIX}{w}");
        kf.set_uint64(&g, KEY_TABS, to_u64(window.tabs.len()));
        kf.set_uint64(&g, KEY_ACTIVE, to_u64(window.active));
        kf.set_integer(&g, KEY_WIDTH, window.width);
        kf.set_integer(&g, KEY_HEIGHT, window.height);
        kf.set_boolean(&g, KEY_MAXIMIZED, window.maximized);
        for (t, tab) in window.tabs.iter().enumerate() {
            kf.set_string(&g, &tab_key(t, FIELD_ID), &tab.id);
            match tab.path.as_deref().and_then(encode_path) {
                Some(StoredPath::Text(s)) => kf.set_string(&g, &tab_key(t, FIELD_PATH), s),
                Some(StoredPath::Hex(h)) => kf.set_string(&g, &tab_key(t, FIELD_PATH_HEX), &h),
                None => {}
            }
            kf.set_boolean(&g, &tab_key(t, FIELD_HAS_DRAFT), tab.has_draft);
            kf.set_uint64(&g, &tab_key(t, FIELD_CARET), to_u64(tab.caret));
        }
    }
    // Written last (KeyFile keeps groups in creation order) and ending in the
    // window count: every strict prefix of the file lacks this group, lacks
    // a key of it, or has a count that does not match the windows present,
    // so a truncated file is unreadable rather than a shorter session.
    kf.set_uint64(SESSION_GROUP, KEY_VERSION, SESSION_VERSION);
    kf.set_uint64(SESSION_GROUP, KEY_WINDOWS, to_u64(session.windows.len()));
    Ok(kf.to_data().as_str().to_owned())
}

enum StoredPath<'a> {
    Text(&'a str),
    Hex(String),
}

/// How a path is stored, or `None` for a path that cannot name a file.
fn encode_path(path: &Path) -> Option<StoredPath<'_>> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    Some(match path.to_str() {
        Some(s) if keyfile_keeps(s) => StoredPath::Text(s),
        _ => StoredPath::Hex(hex_encode(bytes)),
    })
}

/// Whether `KeyFile::set_string` + `string` round-trips `s`. The parser
/// drops leading ASCII whitespace after `=`; set_string escapes a leading
/// space and every tab, CR and LF, but has no escape for vertical tab and
/// form feed, so a value starting with either would lose it.
fn keyfile_keeps(s: &str) -> bool {
    !s.starts_with(['\u{b}', '\u{c}'])
}

fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    (!bytes.is_empty() && !bytes.contains(&0)).then(|| PathBuf::from(OsString::from_vec(bytes)))
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0xF)]));
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let (pairs, odd) = s.as_bytes().as_chunks::<2>();
    if !odd.is_empty() {
        return None;
    }
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    pairs
        .iter()
        .map(|&[hi, lo]| Some(digit(hi)? << 4 | digit(lo)?))
        .collect()
}

/// Plain decimal digits only (no sign, no spaces inside), so `-1` is not
/// read as `u64::MAX` the way `strtoull` would.
fn parse_u64(v: &str) -> Option<u64> {
    let v = v.trim();
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse().ok()
}

fn parse_usize(v: &str) -> Option<usize> {
    parse_u64(v).and_then(|n| usize::try_from(n).ok())
}

/// A `window-N` group or `tab-N-` key index: canonical decimal (no leading
/// zeros), so two names can never mean the same window or tab.
fn parse_window_index(v: &str) -> Option<u64> {
    if v.len() > 1 && v.starts_with('0') {
        return None;
    }
    if v.len() != v.trim().len() {
        return None;
    }
    parse_u64(v)
}

fn session_from_ini(text: &str, drafts_dir: &Path) -> Option<Session> {
    let kf = KeyFile::new();
    kf.load_from_data(text, KeyFileFlags::NONE).ok()?;
    let version = parse_u64(&kf.value(SESSION_GROUP, KEY_VERSION).ok()?)?;
    if version != SESSION_VERSION {
        return None;
    }
    let count = parse_u64(&kf.value(SESSION_GROUP, KEY_WINDOWS).ok()?)?;
    let mut groups = Vec::new();
    for name in kf.groups().iter() {
        let name = name.as_str();
        if let Some(index) = name.strip_prefix(WINDOW_GROUP_PREFIX) {
            groups.push((parse_window_index(index)?, name.to_owned()));
        }
    }
    groups.sort();
    // Exactly window-0 .. window-(count-1): none missing, none extra.
    // (Group names are unique, so sorted indices equal to their positions
    // mean the set is exactly 0..count.)
    if to_u64(groups.len()) != count || groups.iter().enumerate().any(|(i, (n, _))| to_u64(i) != *n)
    {
        return None;
    }
    let mut seen = HashSet::new();
    let mut windows = Vec::with_capacity(groups.len());
    for (_, group) in &groups {
        windows.push(read_window(&kf, group, drafts_dir, &mut seen)?);
    }
    Some(Session { windows })
}

/// For a `tab-<digits>-<field>` key: `Some(Some(index))`, or `Some(None)`
/// when the digits are not canonical (`tab-01-id`). `None` for other keys.
fn tab_key_index(key: &str) -> Option<Option<u64>> {
    let rest = key.strip_prefix(TAB_KEY_PREFIX)?;
    let (index, _field) = rest.split_once('-')?;
    if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(parse_window_index(index))
}

fn read_window(
    kf: &KeyFile,
    g: &str,
    drafts_dir: &Path,
    seen: &mut HashSet<String>,
) -> Option<SessionWindow> {
    let raw = |key: &str| kf.value(g, key).ok();
    let count = parse_u64(&raw(KEY_TABS)?)?;
    // A tab entry past the count, or under a non-canonical index, would be a
    // tab silently dropped (and its draft deleted by the clean-up): refuse
    // the file instead.
    if kf
        .keys(g)
        .ok()?
        .iter()
        .any(|k| match tab_key_index(k.as_str()) {
            Some(Some(i)) => i >= count,
            Some(None) => true,
            None => false,
        })
    {
        return None;
    }
    // No preallocation from `count`: it is untrusted. A count larger than
    // the entries present fails at the first missing id.
    let mut tabs = Vec::new();
    for t in 0..count {
        let t = usize::try_from(t).ok()?;
        let id = kf.string(g, &tab_key(t, FIELD_ID)).ok()?;
        if !is_valid_tab_id(&id) || !seen.insert(id.to_string()) {
            return None;
        }
        let id = id.to_string();
        let path = kf
            .string(g, &tab_key(t, FIELD_PATH))
            .ok()
            .and_then(|s| path_from_bytes(s.as_bytes().to_vec()))
            .or_else(|| {
                raw(&tab_key(t, FIELD_PATH_HEX))
                    .and_then(|h| hex_decode(h.trim()))
                    .and_then(path_from_bytes)
            });
        let has_draft = raw(&tab_key(t, FIELD_HAS_DRAFT))
            .and_then(|v| parse_bool(&v))
            .unwrap_or_else(|| {
                fs::symlink_metadata(drafts_dir.join(format!("{id}{DRAFT_SUFFIX}")))
                    .is_ok_and(|m| m.is_file())
            });
        let caret = raw(&tab_key(t, FIELD_CARET))
            .and_then(|v| parse_usize(&v))
            .unwrap_or(0);
        tabs.push(SessionTab {
            id,
            path,
            has_draft,
            caret,
        });
    }
    let size = |key: &str| {
        raw(key)
            .and_then(|v| v.trim().parse::<i32>().ok())
            .filter(|&n| n >= 0)
            .unwrap_or(0)
    };
    let active = raw(KEY_ACTIVE)
        .and_then(|v| parse_usize(&v))
        .unwrap_or(0)
        .min(tabs.len().saturating_sub(1));
    Some(SessionWindow {
        active,
        width: size(KEY_WIDTH),
        height: size(KEY_HEIGHT),
        maximized: raw(KEY_MAXIMIZED)
            .and_then(|v| parse_bool(&v))
            .unwrap_or(false),
        tabs,
    })
}

/// A new unique tab id (time + process id + counter; no randomness crate).
///
/// `<nanoseconds since 1970, 16 hex>-<pid, 8 hex>-<per-process counter, 16
/// hex>`, 42 characters, always [`is_valid_tab_id`]. The counter makes ids
/// unique within a process even if the clock stalls or steps back; the pid
/// separates processes running at the same time. Fixed widths make ids sort
/// in creation order while the clock runs forward.
pub fn new_tab_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    format!("{nanos:016x}-{:08x}-{count:016x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_id_validation() {
        for ok in ["a", "A-z_0", "-", "_", &"x".repeat(64), "0123456789abcdef"] {
            assert!(is_valid_tab_id(ok), "{ok:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/b",
            "/abs",
            "a.b",
            "a b",
            "a\0b",
            "a\nb",
            "é",
            ".lmte-1.tmp",
            "a\\b",
            &"x".repeat(65),
        ] {
            assert!(!is_valid_tab_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn hex_round_trip_and_rejects() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(hex_decode(&hex_encode(&all)).unwrap(), all);
        assert_eq!(hex_encode(b"\x00\xff/"), "00ff2f");
        assert_eq!(hex_decode("ABcd").unwrap(), vec![0xAB, 0xCD]);
        assert_eq!(hex_decode(""), Some(vec![]));
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("zz"), None);
        assert_eq!(hex_decode("+1"), None);
    }

    #[test]
    fn strict_integers() {
        assert_eq!(parse_u64("0"), Some(0));
        assert_eq!(parse_u64(" 42 "), Some(42));
        assert_eq!(parse_u64("18446744073709551615"), Some(u64::MAX));
        for bad in [
            "",
            "-1",
            "+1",
            "1.0",
            "1e3",
            "0x10",
            "18446744073709551616",
            "1 2",
        ] {
            assert_eq!(parse_u64(bad), None, "{bad:?}");
        }
        assert_eq!(parse_window_index("0"), Some(0));
        assert_eq!(parse_window_index("10"), Some(10));
        for bad in ["", "01", "00", " 1", "1 ", "-1", "a"] {
            assert_eq!(parse_window_index(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn booleans_and_names() {
        assert_eq!(parse_bool("true"), Some(true));
        assert_eq!(parse_bool(" TRUE "), Some(true));
        assert_eq!(parse_bool("1"), Some(true));
        assert_eq!(parse_bool("False"), Some(false));
        assert_eq!(parse_bool("0"), Some(false));
        for bad in ["", "yes", "no", "2", "truee", "t"] {
            assert_eq!(parse_bool(bad), None, "{bad:?}");
        }
        for t in [Theme::System, Theme::Light, Theme::Dark] {
            assert_eq!(parse_theme(theme_name(t)), Some(t));
        }
        assert_eq!(parse_theme("Dark"), Some(Theme::Dark));
        assert_eq!(parse_theme("darkish"), None);
        for v in [ViewPreference::Formatted, ViewPreference::Syntax] {
            assert_eq!(parse_view(view_name(v)), Some(v));
        }
        assert_eq!(parse_view("source"), None);
    }

    #[test]
    fn font_size_clamp() {
        assert_eq!(clamp_font_size(11.0), Some(11.0));
        assert_eq!(clamp_font_size(10.5), Some(10.5));
        assert_eq!(clamp_font_size(6.0), Some(6.0));
        assert_eq!(clamp_font_size(72.0), Some(72.0));
        assert_eq!(clamp_font_size(5.99), Some(6.0));
        assert_eq!(clamp_font_size(-3.0), Some(6.0));
        assert_eq!(clamp_font_size(1000.0), Some(72.0));
        assert_eq!(clamp_font_size(f64::NAN), None);
        assert_eq!(clamp_font_size(f64::INFINITY), None);
        assert_eq!(clamp_font_size(f64::NEG_INFINITY), None);
    }

    #[test]
    fn new_tab_id_shape() {
        let id = new_tab_id();
        assert_eq!(id.len(), 42, "{id}");
        assert!(is_valid_tab_id(&id));
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(
            u32::from_str_radix(parts[1], 16).unwrap(),
            std::process::id()
        );
        let a = new_tab_id();
        let b = new_tab_id();
        assert_ne!(a, b);
        // Same process: the counter part grows.
        let counter = |s: &str| u64::from_str_radix(s.rsplit('-').next().unwrap(), 16).unwrap();
        assert!(counter(&b) > counter(&a));
    }
}
