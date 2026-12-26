//! Open, Save and Save As (design doc "Files").
//!
//! Only native local files are accepted. Loading, save planning and writing
//! run on a worker (`gio::spawn_blocking`); dialogs and buffer changes stay on
//! the main thread.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4 as gtk;

use lmte_file::{Encoding, Limits, LoadedFile, SaveMode, SavePlan};

use crate::app::shell;
use crate::tab::Tab;
use crate::window::Window;
use crate::{dialogs, text};

/// The local path of a GFile, only when it is native.
///
/// A GFile made from `file://otherhost/x` is native with the path `/x`: GIO
/// drops the host. So text that can name a remote host (command-line
/// arguments, a dropped URI list) goes through [`command_line_target`] or
/// [`uri_list_targets`] before it becomes a GFile.
pub fn native_path(file: &gio::File) -> Option<PathBuf> {
    if file.is_native() { file.path() } else { None }
}

/// Whether `arg` starts with a URI scheme and a colon, the way
/// `g_file_new_for_commandline_arg` decides it is a URI.
fn has_uri_scheme(arg: &[u8]) -> bool {
    let Some((&first, rest)) = arg.split_first() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    for &b in rest {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
            return false;
        }
    }
    false
}

/// What one command-line argument names: a local path, or the argument as
/// text when it is refused (design doc "Files": only native local files;
/// `https:`, `sftp:`, `smb:` and `file://` with a remote host are refused
/// and never read). Paths are taken as they are, relative ones against
/// `cwd`; `file:` URIs go through [`lmte_file::local_path_from_uri`].
pub fn command_line_target(arg: &OsStr, cwd: Option<&Path>) -> Result<PathBuf, String> {
    let bytes = arg.as_bytes();
    if bytes.first() == Some(&b'/') {
        return Ok(PathBuf::from(arg));
    }
    if has_uri_scheme(bytes) {
        let Some(uri) = arg.to_str() else {
            return Err(arg.to_string_lossy().into_owned());
        };
        let is_file = uri
            .split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"));
        return if is_file {
            lmte_file::local_path_from_uri(uri).ok_or_else(|| uri.to_owned())
        } else {
            Err(uri.to_owned())
        };
    }
    Ok(match cwd {
        Some(dir) => dir.join(arg),
        None => PathBuf::from(arg),
    })
}

/// Splits command-line arguments into local paths and refused arguments.
pub fn command_line_targets(args: &[PathBuf], cwd: Option<&Path>) -> (Vec<PathBuf>, Vec<String>) {
    let mut paths = Vec::new();
    let mut refused = Vec::new();
    for a in args {
        match command_line_target(a.as_os_str(), cwd) {
            Ok(p) => paths.push(p),
            Err(r) => refused.push(r),
        }
    }
    (paths, refused)
}

/// The local files a dropped `text/uri-list` (RFC 2483) names, and the
/// entries refused (another scheme, a remote host, a relative URI).
/// Comment lines (`#`) and blank lines are skipped.
pub fn uri_list_targets(list: &str) -> (Vec<PathBuf>, Vec<String>) {
    let mut paths = Vec::new();
    let mut refused = Vec::new();
    for line in list.lines() {
        let uri = line.trim();
        if uri.is_empty() || uri.starts_with('#') {
            continue;
        }
        match lmte_file::local_path_from_uri(uri) {
            Some(p) => paths.push(p),
            None => refused.push(uri.to_owned()),
        }
    }
    (paths, refused)
}

/// A dropped URI list larger than this is not read (a list of a few thousand
/// files is far smaller).
pub const MAX_URI_LIST_BYTES: usize = 1 << 20;

/// Reads a dropped `text/uri-list` stream, at most [`MAX_URI_LIST_BYTES`].
pub async fn read_uri_list(stream: gio::InputStream) -> Result<String, String> {
    let mut data = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future(64 * 1024, glib::Priority::DEFAULT)
            .await
            .map_err(|e| e.to_string())?;
        if chunk.is_empty() {
            break;
        }
        data.extend_from_slice(&chunk);
        if data.len() > MAX_URI_LIST_BYTES {
            let _ = stream.close_future(glib::Priority::DEFAULT).await;
            return Err("The dropped file list is too large.".into());
        }
    }
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    String::from_utf8(data).map_err(|_| "The dropped file list is not valid text.".into())
}

fn display_name(path: &Path) -> String {
    text::tab_title(Some(path))
}

fn open_filters() -> (gio::ListStore, gtk::FileFilter) {
    let docs = gtk::FileFilter::new();
    docs.set_name(Some("Markdown and text (*.md, *.markdown, *.txt)"));
    for s in ["md", "markdown", "txt"] {
        docs.add_suffix(s);
    }
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let store = gio::ListStore::new::<gtk::FileFilter>();
    store.append(&docs);
    store.append(&all);
    (store, docs)
}

fn save_filters() -> (gio::ListStore, gtk::FileFilter) {
    let md = gtk::FileFilter::new();
    md.set_name(Some("Markdown (*.md)"));
    md.add_suffix("md");
    md.add_suffix("markdown");
    let txt = gtk::FileFilter::new();
    txt.set_name(Some("Text (*.txt)"));
    txt.add_suffix("txt");
    let store = gio::ListStore::new::<gtk::FileFilter>();
    store.append(&md);
    store.append(&txt);
    (store, md)
}

/// File > Open.
pub fn open_dialog(window: &Rc<Window>) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let dialog = gtk::FileDialog::builder().title("Open").modal(true).build();
        let (filters, default) = open_filters();
        dialog.set_filters(Some(&filters));
        dialog.set_default_filter(Some(&default));
        if let Some(dir) = window
            .active_tab()
            .and_then(|t| t.path())
            .and_then(|p| p.parent().map(Path::to_path_buf))
        {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
        let Ok(list) = dialog.open_multiple_future(Some(&window.win)).await else {
            return;
        };
        let files: Vec<gio::File> = (0..list.n_items())
            .filter_map(|i| list.item(i).and_downcast::<gio::File>())
            .collect();
        shell().open_gfiles(&window, &files);
    });
}

/// Whether [`open_paths`] asks before showing a file with a very long line
/// (over [`Limits::warn_line_chars`] characters), which is slow to edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongLines {
    /// The user asked for the file (Open dialog, command line, a second
    /// instance, drag and drop, a relative link): Open anyway or Cancel.
    Ask,
    /// Opened without asking (the benchmarks measure the cost itself).
    Open,
}

/// Opens `paths` in `window`, focusing files that are already open anywhere.
/// Returns the tab of the last path that ended up shown.
pub async fn open_paths(
    window: Rc<Window>,
    paths: Vec<PathBuf>,
    long_lines: LongLines,
) -> Option<Rc<Tab>> {
    let limits = Limits::default();
    let mut last = None;
    for path in paths {
        if let Some((w, t)) = shell().find_open(&path) {
            w.tab_clicked(&t);
            w.win.present();
            last = Some(t);
            continue;
        }
        let p = path.clone();
        let loaded = gio::spawn_blocking(move || lmte_file::load(&p, &limits)).await;
        let loaded: LoadedFile = match loaded {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                dialogs::error(
                    window.win.upcast_ref(),
                    &format!("Cannot open “{}”", display_name(&path)),
                    &e.to_string(),
                );
                continue;
            }
            Err(_) => {
                dialogs::error(
                    window.win.upcast_ref(),
                    &format!("Cannot open “{}”", display_name(&path)),
                    "Reading the file failed.",
                );
                continue;
            }
        };
        if long_lines == LongLines::Ask
            && let Some(chars) = loaded.long_line(&limits)
            && !confirm_long_line(&window, &path, chars).await
        {
            continue;
        }
        // It may have been opened while it loaded.
        if let Some((w, t)) = shell().find_open(&path) {
            w.tab_clicked(&t);
            last = Some(t);
            continue;
        }
        if window.closing.get() {
            break;
        }
        let tab = window.tab_for_open();
        tab.load_file(loaded);
        window.activate_tab(&tab);
        tab.focus_text();
        shell().write_session();
        last = Some(tab);
    }
    last
}

/// Open anyway / Cancel for a file whose longest line has `chars`
/// characters. Escape cancels.
async fn confirm_long_line(window: &Rc<Window>, path: &Path, chars: usize) -> bool {
    let (message, detail) = text::long_line_prompt(&display_name(path), chars);
    dialogs::choose(
        window.win.upcast_ref(),
        &message,
        &detail,
        &text::LONG_LINE_BUTTONS,
        0,
        1,
    )
    .await
        == 1
}

/// A restored tab whose draft and file both cannot be read has no text of
/// its own: it is never saved (an empty file would replace the one on disk),
/// and it closes, saying why. True when `tab` is such a tab.
fn refuse_unreadable(window: &Rc<Window>, tab: &Rc<Tab>) -> bool {
    let Some(why) = tab.unreadable() else {
        return false;
    };
    let owner = tab
        .window
        .borrow()
        .upgrade()
        .unwrap_or_else(|| window.clone());
    owner.drop_unreadable(tab, why);
    true
}

/// A restored draft whose file could not be read then (a stick not mounted
/// yet): before the first save, the file's encoding is looked up.
async fn learn_file(tab: &Rc<Tab>) {
    let Some(path) = tab.path().filter(|_| tab.file_unread.get()) else {
        return;
    };
    let limits = Limits::default();
    if let Ok(Ok(f)) = gio::spawn_blocking(move || lmte_file::load(&path, &limits)).await {
        tab.encoding.set(f.encoding);
        tab.replaces.set(f.read_only);
        tab.file_unread.set(false);
    }
}

/// Save. Returns true when the text is on disk.
pub async fn save(window: &Rc<Window>, tab: &Rc<Tab>) -> bool {
    if !tab.is_editable() || refuse_unreadable(window, tab) {
        return false;
    }
    let Some(path) = tab.path() else {
        return save_as(window, tab).await;
    };
    learn_file(tab).await;
    if tab.replaces.get().is_some() {
        let choice = dialogs::choose(
            window.win.upcast_ref(),
            &format!("Replace “{}”?", display_name(&path)),
            text::REPLACES_DETAIL,
            &["Cancel", "Save As…", "Replace"],
            0,
            1,
        )
        .await;
        match choice {
            2 => {}
            1 => return save_as(window, tab).await,
            _ => return false,
        }
    }
    match plan(&path).await {
        Ok(SavePlan::Atomic) => write(window, tab, path, SaveMode::Atomic).await,
        Ok(SavePlan::NeedsInPlaceConfirm(reason)) => {
            confirm_in_place(window, &path, reason).await
                && write(window, tab, path, SaveMode::InPlace).await
        }
        Ok(SavePlan::ReadOnly) => {
            let choice = dialogs::choose(
                window.win.upcast_ref(),
                &format!("“{}” is read-only", display_name(&path)),
                "LMTE cannot write to this file. Save the text under another name?",
                &["Cancel", "Save As…"],
                0,
                1,
            )
            .await;
            choice == 1 && save_as(window, tab).await
        }
        Err(e) => save_failed(window, tab, &path, &e).await,
    }
}

/// Save As. Returns true when the text is on disk under the new name.
pub async fn save_as(window: &Rc<Window>, tab: &Rc<Tab>) -> bool {
    if !tab.is_editable() || refuse_unreadable(window, tab) {
        return false;
    }
    let dialog = gtk::FileDialog::builder()
        .title("Save As")
        .modal(true)
        .build();
    let (filters, default) = save_filters();
    dialog.set_filters(Some(&filters));
    dialog.set_default_filter(Some(&default));
    match tab.path() {
        Some(p) => {
            dialog.set_initial_name(Some(&display_name(&p)));
            if let Some(dir) = p.parent() {
                dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
            }
        }
        None => dialog.set_initial_name(Some(text::DEFAULT_SAVE_NAME)),
    }
    let Ok(file) = dialog.save_future(Some(&window.win)).await else {
        return false;
    };
    save_as_file(window, tab, &file).await
}

/// Save As after the dialog: `file` is what the dialog returned.
pub async fn save_as_file(window: &Rc<Window>, tab: &Rc<Tab>, file: &gio::File) -> bool {
    if !tab.is_editable() {
        return false;
    }
    let Some(chosen) = native_path(file) else {
        dialogs::error(
            window.win.upcast_ref(),
            "LMTE saves only to local files",
            &file.uri(),
        );
        return false;
    };
    learn_file(tab).await;
    let path = text::save_as_path(&chosen);
    // The dialog confirmed replacing `chosen`, not the name with .md added.
    if path != chosen && std::fs::symlink_metadata(&path).is_ok() {
        let choice = dialogs::choose(
            window.win.upcast_ref(),
            &format!("“{}” already exists", display_name(&path)),
            "Do you want to replace it?",
            &["Cancel", "Replace"],
            0,
            0,
        )
        .await;
        if choice != 1 {
            return false;
        }
    }
    match plan(&path).await {
        Ok(SavePlan::Atomic) => write(window, tab, path, SaveMode::Atomic).await,
        Ok(SavePlan::NeedsInPlaceConfirm(reason)) => {
            confirm_in_place(window, &path, reason).await
                && write(window, tab, path, SaveMode::InPlace).await
        }
        Ok(SavePlan::ReadOnly) => {
            dialogs::error(
                window.win.upcast_ref(),
                &format!("Cannot save “{}”", display_name(&path)),
                "The file or its folder is read-only. Choose another name or folder.",
            );
            false
        }
        Err(e) => save_failed(window, tab, &path, &e).await,
    }
}

/// Saves each tab in order; stops at the first one that is not saved. A
/// restored tab whose text cannot be read is skipped: it has nothing to
/// save, and it closes saying why.
pub async fn save_tabs(window: &Rc<Window>, tabs: &[Rc<Tab>]) -> bool {
    for tab in tabs {
        if refuse_unreadable(window, tab) {
            continue;
        }
        let owner = tab
            .window
            .borrow()
            .upgrade()
            .unwrap_or_else(|| window.clone());
        // A restored tab not shown yet gets its text first: saving it is
        // what was asked, so it does not ask about long lines.
        tab.view();
        owner.activate_tab(tab);
        if !save(&owner, tab).await {
            return false;
        }
    }
    true
}

async fn plan(path: &Path) -> std::io::Result<SavePlan> {
    let p = path.to_path_buf();
    gio::spawn_blocking(move || lmte_file::plan_save(&p))
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("The save check failed.")))
}

async fn confirm_in_place(
    window: &Rc<Window>,
    path: &Path,
    reason: lmte_file::InPlaceReason,
) -> bool {
    dialogs::choose(
        window.win.upcast_ref(),
        &format!("Save “{}” in place?", display_name(path)),
        text::in_place_detail(reason),
        &["Cancel", "Save in place"],
        0,
        1,
    )
    .await
        == 1
}

/// What the message about a failed save offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFailure {
    /// The reason and Close.
    Close,
    /// The reason, Cancel and Save As…: the path goes through a link
    /// another user planted in a shared folder, and another name or folder
    /// is the way out (owner decision, 2026-12-18).
    SaveAs,
}

pub fn save_failure_offer(e: &std::io::Error) -> SaveFailure {
    if lmte_file::is_refused_link(e) {
        SaveFailure::SaveAs
    } else {
        SaveFailure::Close
    }
}

/// "Cannot save" with the reason. A refused link also offers Save As…,
/// which opens the Save As dialog for `tab`. Returns true when the text
/// ended up on disk (through that Save As).
async fn save_failed(window: &Rc<Window>, tab: &Rc<Tab>, path: &Path, e: &std::io::Error) -> bool {
    let message = format!("Cannot save “{}”", display_name(path));
    match save_failure_offer(e) {
        SaveFailure::Close => {
            dialogs::error(window.win.upcast_ref(), &message, &e.to_string());
            false
        }
        SaveFailure::SaveAs => {
            let choice = dialogs::choose(
                window.win.upcast_ref(),
                &message,
                &e.to_string(),
                &text::SAVE_REFUSED_BUTTONS,
                0,
                1,
            )
            .await;
            // Boxed: Save As can end here again.
            choice == 1 && Box::pin(save_as(window, tab)).await
        }
    }
}

/// Encodes with the tab's encoding (offering UTF-8 when Windows-1252 cannot
/// hold the text) and writes on a worker.
async fn write(window: &Rc<Window>, tab: &Rc<Tab>, path: PathBuf, mode: SaveMode) -> bool {
    if refuse_unreadable(window, tab) {
        return false;
    }
    let text = tab.view().text();
    let edits_at = tab.edits.get();
    let mut encoding = tab.encoding.get();
    let bytes = match lmte_file::encode(&text, encoding) {
        Ok(b) => b,
        Err(e) => {
            let choice = dialogs::choose(
                window.win.upcast_ref(),
                &format!(
                    "“{}” cannot be saved as {}",
                    display_name(&path),
                    encoding.label()
                ),
                &format!("{e} Save it as UTF-8 instead?"),
                &["Cancel", "Save as UTF-8"],
                0,
                1,
            )
            .await;
            if choice != 1 {
                return false;
            }
            encoding = Encoding::Utf8;
            text.as_bytes().to_vec()
        }
    };
    let p = path.clone();
    let result = gio::spawn_blocking(move || lmte_file::save(&p, &bytes, mode))
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("Writing the file failed.")));
    if let Err(e) = result {
        return save_failed(window, tab, &path, &e).await;
    }
    tab.encoding.set(encoding);
    tab.replaces.set(None);
    tab.file_unread.set(false);
    if tab.path().as_deref() != Some(path.as_path()) {
        tab.set_path(Some(path));
    }
    tab.refresh_line_endings(&text);
    // Edits made while the file was written keep the tab modified.
    if tab.edits.get() == edits_at {
        tab.buffer().set_modified(false);
    } else {
        // Undoing back to what the file holds now, not to what it held before.
        tab.view().note_saved_text(&text);
    }
    tab.refresh_title();
    if let Some(w) = tab.window.borrow().upgrade() {
        w.update_title();
        w.update_status();
    }
    shell().tab_saved(tab);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    fn target(arg: &str) -> Result<PathBuf, String> {
        command_line_target(OsStr::new(arg), Some(Path::new("/w")))
    }

    /// Owner decision 2026-12-18: a save refused because its path goes
    /// through a link another user planted in a shared folder offers Save
    /// As…; other failures only explain.
    #[test]
    fn a_refused_link_offers_save_as() {
        let planted = std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            lmte_file::RefusedLink {
                link: PathBuf::from("/tmp/notes.md"),
            },
        );
        assert_eq!(save_failure_offer(&planted), SaveFailure::SaveAs);
        assert!(planted.to_string().contains("“/tmp/notes.md”"), "{planted}");
        for other in [
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Permission denied"),
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            std::io::Error::other("The file changed on disk while it was being saved."),
        ] {
            assert_eq!(save_failure_offer(&other), SaveFailure::Close, "{other}");
        }
        assert_eq!(text::SAVE_REFUSED_BUTTONS, ["Cancel", "Save As…"]);
    }

    #[test]
    fn uri_scheme_detection_matches_gio() {
        for yes in ["file:", "https://x", "a+b-c.d:x", "C:/x.md", "x:y.md"] {
            assert!(has_uri_scheme(yes.as_bytes()), "{yes}");
        }
        for no in [
            "", ":x", "1a:x", "-a:x", "a b:x", "ab", "./x:y", "é:x", "a_b:x",
        ] {
            assert!(!has_uri_scheme(no.as_bytes()), "{no}");
        }
    }

    #[test]
    fn command_line_arguments() {
        assert_eq!(target("/a b/c.md"), Ok(PathBuf::from("/a b/c.md")));
        // An absolute path is a path even when it contains a colon.
        assert_eq!(target("/x/file://h/y"), Ok(PathBuf::from("/x/file://h/y")));
        assert_eq!(target("./x:y.md"), Ok(PathBuf::from("/w/./x:y.md")));
        assert_eq!(target("../up.md"), Ok(PathBuf::from("/w/../up.md")));
        assert_eq!(target("file:///a%20b.md"), Ok(PathBuf::from("/a b.md")));
        assert_eq!(target("file://LOCALHOST/c.md"), Ok(PathBuf::from("/c.md")));
        for refused in [
            "file://h/x.md",
            "file://[::1]/x.md",
            "file://127.0.0.1/x.md",
            "file:relative.md",
            "file:///x.md#frag",
            "file:///x.md?q=1",
            "file:///x%00y.md",
            "https://h/x.md",
            "sftp://h/x.md",
            "smb://h/s/x.md",
            "trash:///x.md",
            // Like GIO, a bare `name:rest` is a URI with scheme `name`.
            "x:y.md",
            "C:/x.md",
        ] {
            assert_eq!(target(refused), Err(refused.to_owned()), "{refused}");
        }
        // No current folder: a relative path stays relative.
        assert_eq!(
            command_line_target(OsStr::new("r.md"), None),
            Ok(PathBuf::from("r.md"))
        );
        // Non-UTF-8 paths are fine; a non-UTF-8 URI is refused.
        let raw = std::ffi::OsString::from_vec(b"/tmp/\xff.md".to_vec());
        assert_eq!(command_line_target(&raw, None), Ok(PathBuf::from(&raw)));
        let raw_uri = std::ffi::OsString::from_vec(b"file:///\xff.md".to_vec());
        assert!(command_line_target(&raw_uri, None).is_err());
    }

    #[test]
    fn dropped_uri_lists() {
        let list = "# a comment\r\nfile:///tmp/a.md\r\n\r\n  file://localhost/tmp/b%23c.md  \r\n\
                    file://fileserver/share/notes.md\r\nhttps://example.org/x.md\r\n\
                    file:///tmp/d.md#frag\r\nrelative.md\nfile:///tmp/e.md";
        let (paths, refused) = uri_list_targets(list);
        assert_eq!(
            paths,
            [
                PathBuf::from("/tmp/a.md"),
                PathBuf::from("/tmp/b#c.md"),
                PathBuf::from("/tmp/e.md"),
            ]
        );
        assert_eq!(
            refused,
            [
                "file://fileserver/share/notes.md",
                "https://example.org/x.md",
                "file:///tmp/d.md#frag",
                "relative.md",
            ]
        );
        assert_eq!(uri_list_targets(""), (vec![], vec![]));
        assert_eq!(
            uri_list_targets("\r\n# only a comment\r\n"),
            (vec![], vec![])
        );
    }

    fn read_all(bytes: &[u8]) -> Result<String, String> {
        let ctx = glib::MainContext::new();
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(bytes));
        ctx.block_on(read_uri_list(stream.upcast()))
    }

    #[test]
    fn reading_a_dropped_list() {
        assert_eq!(
            read_all(b"file:///a.md\r\n").as_deref(),
            Ok("file:///a.md\r\n")
        );
        // Longer than one read.
        let long = "file:///tmp/x.md\r\n".repeat(10_000);
        assert_eq!(read_all(long.as_bytes()), Ok(long.clone()));
        assert_eq!(read_all(b""), Ok(String::new()));
        assert!(read_all(b"file:///\xff\r\n").is_err());
        let huge = vec![b'a'; MAX_URI_LIST_BYTES + 1];
        assert!(read_all(&huge).is_err());
        let fits = vec![b'a'; MAX_URI_LIST_BYTES];
        assert_eq!(read_all(&fits).map(|s| s.len()), Ok(MAX_URI_LIST_BYTES));
    }
}
