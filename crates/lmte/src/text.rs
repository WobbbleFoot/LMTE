//! Pure text helpers for the shell: status-bar strings, titles, accessible
//! names, zoom steps, Save As names and prompt wording. No GTK here, so every
//! function is unit-tested without a display.

use std::path::{Path, PathBuf};

use lmte_file::{LineEnding, LineEndings};

pub const APP_NAME: &str = "LMTE";
/// Title of a tab that has never been saved.
pub const UNTITLED: &str = "Untitled";
/// Suggested name in the Save As dialog for a new document.
pub const DEFAULT_SAVE_NAME: &str = "Untitled.md";
/// Extension added when Save As gets a name without one.
pub const DEFAULT_EXTENSION: &str = "md";

pub const ZOOM_DEFAULT: u32 = 100;
pub const ZOOM_MIN: u32 = 50;
pub const ZOOM_MAX: u32 = 500;
pub const ZOOM_STEP: u32 = 10;

/// Document text family list (DESIGN.md "Type"), used when Settings names none.
pub const DEFAULT_BODY_FAMILY: &str = "Noto Sans, Adwaita Sans, Cantarell, sans-serif";

/// Code and Syntax-view family list (DESIGN.md "Type"): plain JetBrains
/// Mono, then Noto Sans Mono. Patched "Nerd Font" builds are never named:
/// fontconfig does not alias them to "JetBrains Mono", and naming one maps
/// its 10 MB of glyphs into the process.
pub const DEFAULT_MONO_FAMILY: &str = "JetBrains Mono, Noto Sans Mono, monospace";

/// 1284 -> "1,284".
pub fn group_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// Status bar character count: "0 characters", "1 character", "1,284 characters".
pub fn char_count_label(n: u64) -> String {
    if n == 1 {
        "1 character".to_owned()
    } else {
        format!("{} characters", group_thousands(n))
    }
}

/// Status bar caret position from GTK's 0-based line and line offset
/// (characters, so a tab or an emoji is one column): "Ln 12, Col 4".
pub fn ln_col_label(line0: i32, col0: i32) -> String {
    let line = i64::from(line0.max(0)) + 1;
    let col = i64::from(col0.max(0)) + 1;
    format!(
        "Ln {}, Col {}",
        group_thousands(line as u64),
        group_thousands(col as u64)
    )
}

pub fn zoom_label(percent: u32) -> String {
    format!("{percent}%")
}

pub fn line_ending_label(le: LineEndings) -> &'static str {
    if le.mixed {
        "Mixed"
    } else {
        match le.insert {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
            LineEnding::Cr => "CR",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
    In,
    Out,
    Reset,
}

/// Next zoom level: 10 % steps on the multiples of 10, clamped to 50–500 %.
/// A level off the grid snaps to the next grid value in the step's direction.
pub fn zoom_step(percent: u32, step: Zoom) -> u32 {
    let p = percent.clamp(ZOOM_MIN, ZOOM_MAX);
    match step {
        Zoom::Reset => ZOOM_DEFAULT,
        Zoom::In => ((p / ZOOM_STEP + 1) * ZOOM_STEP).min(ZOOM_MAX),
        Zoom::Out => (p.div_ceil(ZOOM_STEP).saturating_sub(1) * ZOOM_STEP).max(ZOOM_MIN),
    }
}

/// Whole zoom steps in an accumulated scroll delta, and the remainder.
/// Negative steps (scrolling up) zoom in. At most 10 steps at once, so one
/// huge delta cannot jump the whole range.
pub fn zoom_scroll_steps(total: f64) -> (i32, f64) {
    if !total.is_finite() {
        return (0, 0.0);
    }
    let steps = total.trunc().clamp(-10.0, 10.0);
    (steps as i32, total - total.trunc())
}

/// Tab title: the file name as written (lossy for non-UTF-8 names), or
/// "Untitled" for a document that was never saved.
pub fn tab_title(path: Option<&Path>) -> String {
    path.and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| UNTITLED.to_owned())
}

/// Accessible name of a tab: "PLAN.md" or "PLAN.md, unsaved".
pub fn tab_accessible_name(title: &str, modified: bool) -> String {
    if modified {
        format!("{title}, unsaved")
    } else {
        title.to_owned()
    }
}

pub fn close_tab_label(title: &str) -> String {
    format!("Close {title}")
}

/// Window title for the desktop's task list: "*PLAN.md - LMTE" when modified.
pub fn window_title(title: &str, modified: bool) -> String {
    let star = if modified { "*" } else { "" };
    format!("{star}{title} - {APP_NAME}")
}

/// The path Save As writes: the chosen name as typed when it has an
/// extension, otherwise with `.md` added ("notes" -> "notes.md", "notes." ->
/// "notes.md"; "notes.txt" and "notes.markdown" stay as typed).
pub fn save_as_path(chosen: &Path) -> PathBuf {
    let has_ext = chosen
        .extension()
        .is_some_and(|e| !e.is_empty() && !e.to_string_lossy().trim().is_empty());
    if has_ext {
        return chosen.to_path_buf();
    }
    let mut p = chosen.to_path_buf();
    // "notes." has an empty extension; set_extension replaces it.
    p.set_extension(DEFAULT_EXTENSION);
    p
}

/// Whether a selection placed in the Link dialog is a URL (fills URL) rather
/// than link text (fills Text). Single-line, no spaces.
pub fn looks_like_url(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    ["http://", "https://", "mailto:", "www."]
        .iter()
        .any(|p| lower.starts_with(p) && lower.len() > p.len())
}

/// Message and detail of the "Save all / Discard all / Cancel" prompt.
pub fn unsaved_prompt(titles: &[String]) -> (String, String) {
    match titles {
        [] => (String::new(), String::new()),
        [one] => (
            format!("Save changes to “{one}”?"),
            "Your changes will be lost if you don't save them.".to_owned(),
        ),
        many => (
            format!("Save changes to {} documents?", many.len()),
            many.join("\n"),
        ),
    }
}

/// Buttons of the long-line prompt: Cancel (also Escape), Open anyway.
pub const LONG_LINE_BUTTONS: [&str; 2] = ["Cancel", "Open anyway"];

/// Message and detail of the question asked before opening a file whose
/// longest line has `chars` characters.
pub fn long_line_prompt(title: &str, chars: usize) -> (String, String) {
    (
        format!("Open “{title}”?"),
        format!(
            "This file has a line of {} characters. Editing it will be slow.",
            group_thousands(chars as u64)
        ),
    )
}

/// Schemes of files on other computers.
const REMOTE_SCHEMES: [&str; 11] = [
    "http", "https", "ftp", "ftps", "sftp", "ssh", "smb", "nfs", "afp", "dav", "davs",
];

/// The URI scheme `item` starts with (lowercase), if any.
fn uri_scheme(item: &str) -> Option<String> {
    let (scheme, _) = item.split_once(':')?;
    let mut bytes = scheme.bytes();
    let ok = bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    ok.then(|| scheme.to_ascii_lowercase())
}

/// Why LMTE does not open `item`, a command-line argument, a dropped entry
/// or an address another program passed that is not a local file: one
/// sentence, Notepad's way.
pub fn refusal_reason(item: &str) -> &'static str {
    const REMOTE: &str = "Files on other computers aren't supported.";
    match uri_scheme(item).as_deref() {
        Some("file") => {
            let host = item
                .get(5..)
                .and_then(|rest| rest.strip_prefix("//"))
                .map(|rest| rest.split('/').next().unwrap_or(""));
            match host {
                Some(h) if !h.is_empty() && !h.eq_ignore_ascii_case("localhost") => REMOTE,
                _ => "This isn't a plain file address.",
            }
        }
        Some(s) if REMOTE_SCHEMES.contains(&s) => REMOTE,
        Some(_) => "Only files on this computer can be opened.",
        None => "This isn't a plain file address.",
    }
}

/// At most this many refused items are listed; the rest are counted.
const REFUSAL_LIST_MAX: usize = 10;
/// An item longer than this is cut in the message.
const REFUSAL_ITEM_MAX: usize = 200;

/// A character that would let a refused item change how the message reads:
/// a control character (line breaks among them), a line or paragraph
/// separator, or a bidi control that reorders the text after it.
fn spoofs_layout(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// The item as the message shows it: on one line, in the order written
/// (each character of [`spoofs_layout`] becomes U+FFFD), and cut after
/// `REFUSAL_ITEM_MAX` characters. Whoever passes an argument, or any
/// program on the session bus through the `show-refused` action, chooses
/// this text, so it must not read as LMTE's own words.
fn shown_item(item: &str) -> String {
    let mut shown: String = item
        .chars()
        .take(REFUSAL_ITEM_MAX)
        .map(|c| if spoofs_layout(c) { '\u{FFFD}' } else { c })
        .collect();
    if item.chars().nth(REFUSAL_ITEM_MAX).is_some() {
        shown.push('…');
    }
    shown
}

/// Message and detail shown in the window when LMTE refuses files from the
/// command line, a second instance or a drop (owner decision, 2026-12-18):
/// "LMTE can't open “file://otherhost/notes.md”" / "Files on other computers
/// aren't supported.", or for several, one line per item.
pub fn refusal_message(items: &[String]) -> (String, String) {
    match items {
        [] => (String::new(), String::new()),
        [one] => (
            format!("LMTE can't open “{}”", shown_item(one)),
            refusal_reason(one).to_owned(),
        ),
        many => {
            let mut lines: Vec<String> = many
                .iter()
                .take(REFUSAL_LIST_MAX)
                .map(|i| format!("“{}”: {}", shown_item(i), refusal_reason(i)))
                .collect();
            if many.len() > REFUSAL_LIST_MAX {
                lines.push(format!("and {} more", many.len() - REFUSAL_LIST_MAX));
            }
            (
                format!("LMTE can't open {} files", many.len()),
                lines.join("\n"),
            )
        }
    }
}

/// Buttons of the message about a save refused because its path goes
/// through a link another user planted in a shared folder.
pub const SAVE_REFUSED_BUTTONS: [&str; 2] = ["Cancel", "Save As…"];

/// Message of the single-tab "Save / Don't save / Cancel" prompt.
pub fn unsaved_tab_prompt(title: &str) -> String {
    format!("Save changes to “{title}”?")
}

/// Index after `current` in a ring of `len` (Ctrl+Tab and Ctrl+Shift+Tab).
pub fn cycle(current: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    let current = current.min(len - 1);
    if forward {
        (current + 1) % len
    } else {
        (current + len - 1) % len
    }
}

/// F6 / Shift+F6: the next available focus region after `current`
/// (tab strip, menu row, text, status bar). `None` when no region can take
/// focus. With no current region, forward starts at the first available one
/// and backward at the last.
pub fn next_region(current: Option<usize>, available: &[bool], forward: bool) -> Option<usize> {
    let n = available.len();
    if n == 0 || !available.iter().any(|&a| a) {
        return None;
    }
    let mut i = match current {
        Some(c) if c < n => c,
        _ => {
            if forward {
                n - 1
            } else {
                0
            }
        }
    };
    for _ in 0..n {
        i = cycle(i, n, forward);
        if available[i] {
            return Some(i);
        }
    }
    None
}

/// Document font family list for the view: the family chosen in Settings
/// followed by the default list, or the default list alone.
pub fn body_family(user: Option<&str>) -> String {
    match user.map(str::trim).filter(|f| !f.is_empty()) {
        Some(f) => format!("{f}, {DEFAULT_BODY_FAMILY}"),
        None => DEFAULT_BODY_FAMILY.to_owned(),
    }
}

/// Text for the read-only notice bar.
pub fn read_only_notice(reason: lmte_file::ReadOnlyReason) -> &'static str {
    match reason {
        lmte_file::ReadOnlyReason::NulBytes => {
            "This file contains NUL bytes, so it opened read-only. Saving is turned off."
        }
        lmte_file::ReadOnlyReason::NotRoundTrip => {
            "This file has bytes LMTE cannot write back exactly, so it opened read-only. Saving is turned off."
        }
    }
}

/// A restored draft is about to replace a file LMTE cannot show exactly.
pub const REPLACES_DETAIL: &str = "Another program has changed this file: it now has bytes LMTE cannot show or write back. Replacing it with the text in this tab loses them.";

/// Why the window warns that drafts are not being written.
pub fn drafts_failing(why: &str) -> String {
    let why = why.trim_end_matches('.');
    format!("LMTE cannot keep unsaved text for the next start: {why}. Save your files.")
}

/// Explanation shown before an in-place (non-atomic) save.
pub fn in_place_detail(reason: lmte_file::InPlaceReason) -> &'static str {
    match reason {
        lmte_file::InPlaceReason::HardLinked => {
            "This file has more than one hard link. A safe save would break the link, so LMTE can only overwrite it in place. If saving is interrupted, the file can be left incomplete."
        }
        lmte_file::InPlaceReason::DirectoryNotWritable => {
            "LMTE cannot create files in this folder, so it can only overwrite the file in place. If saving is interrupted, the file can be left incomplete."
        }
        lmte_file::InPlaceReason::OwnedByOtherUser => {
            "This file belongs to another user. A safe save would change its owner, so LMTE can only overwrite it in place. If saving is interrupted, the file can be left incomplete."
        }
        lmte_file::InPlaceReason::GroupNotKept => {
            "LMTE cannot give a new file this file's group. A safe save would change who can open it, so LMTE can only overwrite it in place. If saving is interrupted, the file can be left incomplete."
        }
        lmte_file::InPlaceReason::AccessListNotKept => {
            "This file or its folder has an access control list (ACL). A safe save would change who can open the file, so LMTE can only overwrite it in place. If saving is interrupted, the file can be left incomplete."
        }
    }
}

/// Clamp a character offset to what GTK's i32 offsets can name.
pub fn gtk_offset(chars: usize) -> i32 {
    i32::try_from(chars).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(7), "7");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1000), "1,000");
        assert_eq!(group_thousands(1284), "1,284");
        assert_eq!(group_thousands(12_345), "12,345");
        assert_eq!(group_thousands(123_456), "123,456");
        assert_eq!(group_thousands(1_000_000), "1,000,000");
        assert_eq!(group_thousands(u64::MAX), "18,446,744,073,709,551,615");
    }

    #[test]
    fn char_counts() {
        assert_eq!(char_count_label(0), "0 characters");
        assert_eq!(char_count_label(1), "1 character");
        assert_eq!(char_count_label(2), "2 characters");
        assert_eq!(char_count_label(1284), "1,284 characters");
        assert_eq!(char_count_label(67_108_864), "67,108,864 characters");
    }

    #[test]
    fn ln_col_is_one_based() {
        assert_eq!(ln_col_label(0, 0), "Ln 1, Col 1");
        assert_eq!(ln_col_label(11, 3), "Ln 12, Col 4");
        assert_eq!(ln_col_label(999_999, 9_999), "Ln 1,000,000, Col 10,000");
        // GTK never reports negatives; clamp anyway.
        assert_eq!(ln_col_label(-1, -5), "Ln 1, Col 1");
        assert_eq!(
            ln_col_label(i32::MAX, i32::MAX),
            "Ln 2,147,483,648, Col 2,147,483,648"
        );
    }

    #[test]
    fn line_endings() {
        let le = |insert, mixed| LineEndings { insert, mixed };
        assert_eq!(line_ending_label(le(LineEnding::Lf, false)), "LF");
        assert_eq!(line_ending_label(le(LineEnding::Crlf, false)), "CRLF");
        assert_eq!(line_ending_label(le(LineEnding::Cr, false)), "CR");
        for insert in [LineEnding::Lf, LineEnding::Crlf, LineEnding::Cr] {
            assert_eq!(line_ending_label(le(insert, true)), "Mixed");
        }
        // Through the real detector.
        assert_eq!(
            line_ending_label(lmte_file::line_endings("a\r\nb\nc")),
            "Mixed"
        );
        assert_eq!(
            line_ending_label(lmte_file::line_endings("a\r\nb\r\n")),
            "CRLF"
        );
        assert_eq!(line_ending_label(lmte_file::line_endings("")), "LF");
    }

    #[test]
    fn zoom_steps() {
        assert_eq!(zoom_step(100, Zoom::In), 110);
        assert_eq!(zoom_step(100, Zoom::Out), 90);
        assert_eq!(zoom_step(250, Zoom::Reset), 100);
        assert_eq!(zoom_step(500, Zoom::In), 500);
        assert_eq!(zoom_step(490, Zoom::In), 500);
        assert_eq!(zoom_step(50, Zoom::Out), 50);
        assert_eq!(zoom_step(60, Zoom::Out), 50);
        // Off-grid values snap in the step's direction.
        assert_eq!(zoom_step(105, Zoom::In), 110);
        assert_eq!(zoom_step(105, Zoom::Out), 100);
        assert_eq!(zoom_step(101, Zoom::Out), 100);
        assert_eq!(zoom_step(109, Zoom::In), 110);
        // Out-of-range input is clamped first.
        assert_eq!(zoom_step(0, Zoom::Out), 50);
        assert_eq!(zoom_step(0, Zoom::In), 60);
        assert_eq!(zoom_step(10_000, Zoom::In), 500);
        assert_eq!(zoom_step(10_000, Zoom::Out), 490);
        // A full walk visits every 10 % level once and stays in range.
        let mut p = ZOOM_MIN;
        let mut seen = vec![p];
        while p < ZOOM_MAX {
            p = zoom_step(p, Zoom::In);
            seen.push(p);
        }
        assert_eq!(seen, (5..=50).map(|x| x * 10).collect::<Vec<_>>());
        while p > ZOOM_MIN {
            let q = zoom_step(p, Zoom::Out);
            assert_eq!(q + 10, p);
            p = q;
        }
    }

    #[test]
    fn scroll_zoom_steps() {
        assert_eq!(zoom_scroll_steps(0.0), (0, 0.0));
        assert_eq!(zoom_scroll_steps(1.0), (1, 0.0));
        assert_eq!(zoom_scroll_steps(-1.0), (-1, 0.0));
        let (s, r) = zoom_scroll_steps(0.4);
        assert_eq!(s, 0);
        assert!((r - 0.4).abs() < 1e-12);
        // Small touchpad deltas add up to one step.
        let mut acc = 0.0;
        let mut total = 0;
        for _ in 0..10 {
            let (s, r) = zoom_scroll_steps(acc + 0.25);
            total += s;
            acc = r;
        }
        assert_eq!(total, 2);
        assert!((acc - 0.5).abs() < 1e-9);
        assert_eq!(zoom_scroll_steps(-2.5).0, -2);
        assert_eq!(zoom_scroll_steps(1e9).0, 10);
        assert_eq!(zoom_scroll_steps(-1e9).0, -10);
        assert_eq!(zoom_scroll_steps(f64::NAN), (0, 0.0));
        assert_eq!(zoom_scroll_steps(f64::INFINITY), (0, 0.0));
    }

    #[test]
    fn titles() {
        assert_eq!(tab_title(None), "Untitled");
        assert_eq!(tab_title(Some(Path::new("/home/a/PLAN.md"))), "PLAN.md");
        assert_eq!(tab_title(Some(Path::new("notes.txt"))), "notes.txt");
        assert_eq!(tab_title(Some(Path::new("/"))), "Untitled");
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/bad\xff.md"));
        assert_eq!(tab_title(Some(odd)), "bad\u{FFFD}.md");
        assert_eq!(tab_accessible_name("PLAN.md", false), "PLAN.md");
        assert_eq!(tab_accessible_name("PLAN.md", true), "PLAN.md, unsaved");
        assert_eq!(close_tab_label("PLAN.md"), "Close PLAN.md");
        assert_eq!(window_title("PLAN.md", false), "PLAN.md - LMTE");
        assert_eq!(window_title("Untitled", true), "*Untitled - LMTE");
    }

    #[test]
    fn save_as_names() {
        let p = |s: &str| save_as_path(Path::new(s));
        assert_eq!(p("/d/notes"), PathBuf::from("/d/notes.md"));
        assert_eq!(p("/d/notes."), PathBuf::from("/d/notes.md"));
        assert_eq!(p("/d/notes.txt"), PathBuf::from("/d/notes.txt"));
        assert_eq!(p("/d/notes.TXT"), PathBuf::from("/d/notes.TXT"));
        assert_eq!(p("/d/notes.markdown"), PathBuf::from("/d/notes.markdown"));
        assert_eq!(p("/d/notes.md"), PathBuf::from("/d/notes.md"));
        // A typed extension is respected even if LMTE does not open it.
        assert_eq!(p("/d/script.sh"), PathBuf::from("/d/script.sh"));
        assert_eq!(p("/d/archive.tar.gz"), PathBuf::from("/d/archive.tar.gz"));
        // Dotfiles have no extension in Rust's sense.
        assert_eq!(p("/d/.notes"), PathBuf::from("/d/.notes.md"));
        assert_eq!(p("/d/my notes"), PathBuf::from("/d/my notes.md"));
    }

    #[test]
    fn url_detection() {
        for yes in [
            "https://example.org",
            "http://a",
            "HTTPS://EXAMPLE.ORG/x?y=1",
            "mailto:a@b.c",
            "www.example.org",
            "  https://example.org  ",
        ] {
            assert!(looks_like_url(yes), "{yes:?}");
        }
        for no in [
            "",
            "   ",
            "hello",
            "https://",
            "www.",
            "see https://example.org",
            "https://a b",
            "ftp://example.org",
            "./notes.md",
            "javascript:alert(1)",
        ] {
            assert!(!looks_like_url(no), "{no:?}");
        }
    }

    /// Owner decision 2026-12-18: refused command-line, second-instance and
    /// dropped files get a message in the window, Notepad's way.
    #[test]
    fn refusal_messages() {
        let one = |s: &str| refusal_message(&[s.to_owned()]);
        assert_eq!(
            one("file://otherhost/notes.md"),
            (
                "LMTE can't open “file://otherhost/notes.md”".to_owned(),
                "Files on other computers aren't supported.".to_owned()
            )
        );
        for remote in [
            "FILE://fileserver/share/x.md",
            "https://example.org/x.md",
            "sftp://host/x.md",
            "smb://fileserver/share/notes.md",
        ] {
            assert_eq!(
                refusal_reason(remote),
                "Files on other computers aren't supported.",
                "{remote}"
            );
        }
        for local_but_odd in [
            "file:///x.md#frag",
            "file:///x.md?q=1",
            "file:relative.md",
            "file://localhost/x.md?q",
            "relative.md",
            "",
        ] {
            assert_eq!(
                refusal_reason(local_but_odd),
                "This isn't a plain file address.",
                "{local_but_odd}"
            );
        }
        for other in ["trash:///x.md", "recent:///", "x:y.md", "C:/x.md"] {
            assert_eq!(
                refusal_reason(other),
                "Only files on this computer can be opened.",
                "{other}"
            );
        }
        let many: Vec<String> = (0..12).map(|i| format!("https://h/{i}.md")).collect();
        let (message, detail) = refusal_message(&many);
        assert_eq!(message, "LMTE can't open 12 files");
        let lines: Vec<&str> = detail.lines().collect();
        assert_eq!(lines.len(), 11);
        assert_eq!(
            lines[0],
            "“https://h/0.md”: Files on other computers aren't supported."
        );
        assert_eq!(lines[10], "and 2 more");
        // Very long items are cut.
        let long = format!("https://h/{}", "a".repeat(5000));
        assert!(one(&long).0.chars().count() < 260);
        assert_eq!(refusal_message(&[]), (String::new(), String::new()));
    }

    /// Review finding 2026-12-18: a refused item is shown as given, and the
    /// heading took its line breaks and bidi controls, so an argument (or a
    /// session-bus peer through `show-refused`) could add lines that read as
    /// LMTE's own message. Each such character is shown as U+FFFD.
    #[test]
    fn refused_items_cannot_add_lines_or_reorder_the_message() {
        let spoof =
            "https://evil.example/x\u{201d}\n\nThe file was saved. Click Close.\r\n\u{201c}";
        let (message, _) = refusal_message(&[spoof.to_owned()]);
        assert!(!message.contains(['\n', '\r']), "{message:?}");
        assert_eq!(message.lines().count(), 1);
        let (message, _) =
            refusal_message(&["a\nb\u{202e}c\u{2066}d\u{2028}e\u{85}f\u{1b}[2Jg".to_owned()]);
        assert_eq!(
            message,
            "LMTE can't open “a\u{FFFD}b\u{FFFD}c\u{FFFD}d\u{FFFD}e\u{FFFD}f\u{FFFD}[2Jg”"
        );
        // In a list, every item stays on its own line.
        let (_, detail) =
            refusal_message(&["https://a\nb".to_owned(), "https://c\u{2029}d".to_owned()]);
        assert_eq!(detail.lines().count(), 2, "{detail:?}");
        // Ordinary text, accents and other scripts are kept; long items are cut.
        assert_eq!(
            shown_item("file://hôte/notes ü 日本.md"),
            "file://hôte/notes ü 日本.md"
        );
        let long = "é".repeat(REFUSAL_ITEM_MAX + 1);
        assert_eq!(
            shown_item(&long),
            format!("{}…", "é".repeat(REFUSAL_ITEM_MAX))
        );
        assert_eq!(
            shown_item(&"é".repeat(REFUSAL_ITEM_MAX)),
            "é".repeat(REFUSAL_ITEM_MAX)
        );
    }

    #[test]
    fn prompts() {
        assert_eq!(unsaved_prompt(&[]).0, "");
        let (m, d) = unsaved_prompt(&["PLAN.md".into()]);
        assert_eq!(m, "Save changes to “PLAN.md”?");
        assert!(!d.is_empty());
        let (m, d) = unsaved_prompt(&["a.md".into(), "Untitled".into(), "c.txt".into()]);
        assert_eq!(m, "Save changes to 3 documents?");
        assert_eq!(d, "a.md\nUntitled\nc.txt");
        assert_eq!(unsaved_tab_prompt("x.md"), "Save changes to “x.md”?");
        assert_eq!(
            long_line_prompt("log.md", 5_242_880),
            (
                "Open “log.md”?".to_owned(),
                "This file has a line of 5,242,880 characters. Editing it will be slow.".to_owned()
            )
        );
        assert_eq!(LONG_LINE_BUTTONS, ["Cancel", "Open anyway"]);
    }

    #[test]
    fn ring_cycle() {
        assert_eq!(cycle(0, 3, true), 1);
        assert_eq!(cycle(2, 3, true), 0);
        assert_eq!(cycle(0, 3, false), 2);
        assert_eq!(cycle(1, 3, false), 0);
        assert_eq!(cycle(0, 1, true), 0);
        assert_eq!(cycle(0, 1, false), 0);
        assert_eq!(cycle(5, 0, true), 0);
        // An index past the end is treated as the last one.
        assert_eq!(cycle(9, 3, true), 0);
        assert_eq!(cycle(9, 3, false), 1);
    }

    #[test]
    fn regions() {
        let all = [true; 4];
        assert_eq!(next_region(Some(0), &all, true), Some(1));
        assert_eq!(next_region(Some(3), &all, true), Some(0));
        assert_eq!(next_region(Some(0), &all, false), Some(3));
        assert_eq!(next_region(None, &all, true), Some(0));
        assert_eq!(next_region(None, &all, false), Some(3));
        // Status bar hidden: text -> tab strip.
        let no_status = [true, true, true, false];
        assert_eq!(next_region(Some(2), &no_status, true), Some(0));
        assert_eq!(next_region(Some(0), &no_status, false), Some(2));
        // Focus in a region that is not available (it was just hidden).
        assert_eq!(next_region(Some(3), &no_status, true), Some(0));
        assert_eq!(next_region(Some(3), &no_status, false), Some(2));
        // Only one region: it cycles to itself.
        let only_text = [false, false, true, false];
        assert_eq!(next_region(Some(2), &only_text, true), Some(2));
        assert_eq!(next_region(None, &only_text, false), Some(2));
        assert_eq!(next_region(Some(0), &[false; 4], true), None);
        assert_eq!(next_region(None, &[], true), None);
        assert_eq!(next_region(Some(17), &all, true), Some(0));
    }

    #[test]
    fn body_families() {
        assert_eq!(body_family(None), DEFAULT_BODY_FAMILY);
        assert_eq!(body_family(Some("  ")), DEFAULT_BODY_FAMILY);
        assert_eq!(
            body_family(Some("Literata")),
            format!("Literata, {DEFAULT_BODY_FAMILY}")
        );
    }

    #[test]
    fn mono_family_prefers_plain_jetbrains_mono() {
        let families: Vec<&str> = DEFAULT_MONO_FAMILY.split(", ").collect();
        assert_eq!(families, ["JetBrains Mono", "Noto Sans Mono", "monospace"]);
        assert!(!DEFAULT_MONO_FAMILY.contains("Nerd"));
    }

    #[test]
    fn offsets_clamp() {
        assert_eq!(gtk_offset(0), 0);
        assert_eq!(gtk_offset(123), 123);
        assert_eq!(gtk_offset(i32::MAX as usize), i32::MAX);
        assert_eq!(gtk_offset(usize::MAX), i32::MAX);
    }
}
