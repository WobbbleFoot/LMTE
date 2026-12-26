//! Debug-only self-test driver.
//!
//! With `LMTE_SELFTEST=<script>` set, a build with debug assertions reads the
//! script and runs it line by line once the first window exists. Release
//! builds do not contain this module (see `main.rs`), so the variable does
//! nothing there.
//!
//! GTK 4 cannot synthesize input events, so each command calls what the UI's
//! own handler calls: window and app actions for menu items and shortcuts,
//! `lmte_view::automation` for typing, Enter and clicks, the Settings page's
//! own dropdown for the theme, and the open and Save As paths the file
//! dialogs lead to.
//!
//! Output lines start with `LMTE-SELFTEST`. `mark <label>` prints
//! `LMTE-SELFTEST MARK <label>` once the window has painted the current state,
//! then, when `LMTE_SELFTEST_ACK=<dir>` is set, waits (up to 30 s) for a file
//! named `<label>` in that folder, so a harness can take a screenshot first.
//!
//! Commands (one per line, `#` starts a comment):
//!
//! | Command | Effect |
//! |---|---|
//! | `open <path>` / `open-nowait <path>` | open a file as File > Open or the command line does, wait until shown (and decorated) |
//! | `open-start <path>` | start opening a file that asks first (answer with `respond`) |
//! | `type <text>` | type text at the caret (`\n`, `\t`, `\\` escapes; `\n` is Enter) |
//! | `key <name>` | Return, BackSpace, Delete, Tab, arrows, Home, End, PageUp/Down (with `<Shift>`), or any shortcut such as `<Control>b` |
//! | `caret <pos>` / `select <pos> <pos>` | place the caret / select |
//! | `click <pos>` / `click-link <pos>` / `click-task <pos>` | plain click, Ctrl+click, click on the task box whose `[` is at pos |
//! | `hover <pos>` | print the tooltip the pointer would get there |
//! | `tags <pos>` / `tag-details <pos>` | print the LMTE tags on that character / every tag with priority and colour |
//! | `scroll <pos>` | scroll pos to the top of the view |
//! | `toggle-view`, `zoom-in`, `zoom-out`, `zoom-reset` | status-bar toggle, View > Zoom |
//! | `theme light\|dark\|system` | the Settings page theme dropdown |
//! | `expect-theme light\|dark` | fails unless LMTE's effective theme is this (waits up to 5 s) |
//! | `settings show\|hide` | the Settings button |
//! | `action <name> [int\|string]` | activate `win.*` / `app.*` |
//! | `save`, `save-as <path>`, `new-tab`, `tab <index>`, `close-tab` | File menu / tab strip |
//! | `focus [text\|other]` | which widget has the keyboard focus; `text` fails unless it is the shown tab's text, `other` fails when it is any text view |
//! | `type-focused <text>` | type into the text view that has the keyboard focus, as a key press would |
//! | `find-enter <text>` | fill in the Find box and press Enter at once, before its search delay has passed |
//! | `find-type <text>` / `find-text <text>` | type into the Find box, which gets the focus / fails unless the box holds this |
//! | `replace-with <text>` | fill in the Replace with box |
//! | `focus-text` | give the shown text the keyboard focus |
//! | `stall <ms> <command>` | run a command; fails when it held the main thread longer than this |
//! | `selected <text>` | fails unless exactly this is selected |
//! | `replace-one` | the find bar's Replace button |
//! | `match-count <text>` | fails unless the find bar's counter shows this (waits up to 30 s) |
//! | `expect-tabs <n>` | fails unless the window has n tabs |
//! | `expect-notice <text>` | fails unless a shown notice bar contains the text (`none`: no notice may be shown) |
//! | `exit-app` | end the application as a session manager does, without File > Exit |
//! | `sh <command>` | run a shell command and wait for it (to break files on purpose) |
//! | `tabs` | list the window's tabs: title (`*` active), whether its text is loaded, modified, draft |
//! | `drop <uri-list>` | what dropping that `text/uri-list` does (`\r\n` escapes) |
//! | `window <index>` | act on that window from now on (it is not focused) |
//! | `tabstrip [left\|right]` | press a tab-strip arrow, then report the strip (tabs, active tab in view, arrows, scroll) |
//! | `toplevels` | list the shown windows (by title) and alerts and dialogs (with their texts) |
//! | `replace-all <find> <with>` | Replace all in the find bar (single words) |
//! | `status [text]` | what the status bar shows, just before the next frame; fails when `text` is not in it |
//! | `one-refresh <command>` | run an edit (`type`, `caret`, `replace-all`, `action`); fails unless the status bar is refreshed exactly once for it, before the next frame is laid out |
//! | `mode`, `text-to <path>`, `expect-text <path>`, `expect-contains <text>` | report and check |
//! | `wait <ms>`, `idle`, `mark <label>` (alias `screenshot-marker`), `quit` | timing |
//! | `png <path>` | render the window offscreen into a PNG at the monitor's scale (works on any GDK backend, broadway included) |
//! | `respond <label>` | click the button with that label in the shown alert or dialog |
//! | `display` | the window's surface scale, GSK renderer and size |
//! | `menus heading\|list [open]` | report whether that dropdown's popover and the menu bar's menus are built (`open` pops the dropdown up and down first) |
//!
//! A position is a character offset, `end`, or `"needle"` (first occurrence,
//! same escapes as `type`) optionally followed by `+N` or `-N`.

use std::cell::Cell;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;

use lmte_session::Theme;
use lmte_view::automation;

use crate::app::shell;
use crate::shortcuts;
use crate::tab::Tab;
use crate::window::Window;

pub const ENV: &str = "LMTE_SELFTEST";
pub const ACK_ENV: &str = "LMTE_SELFTEST_ACK";

thread_local! {
    static STARTED: Cell<bool> = const { Cell::new(false) };
    /// Set by `window <index>`: the window later commands act on.
    static PICKED: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Milliseconds since this process started (from /proc, 10 ms steps), for
/// cold-start measurements. `None` when /proc cannot be read.
fn process_age_ms() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // Field 22 (starttime, clock ticks after boot) counts from after the
    // command name, which is in parentheses and may contain spaces.
    let after = &stat[stat.rfind(')')? + 2..];
    let start_ticks: f64 = after.split(' ').nth(19)?.parse().ok()?;
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split(' ')
        .next()?
        .parse()
        .ok()?;
    // USER_HZ is 100 on every Linux architecture LMTE targets.
    Some(((uptime - start_ticks / 100.0) * 1000.0).max(0.0) as u64)
}

fn say(msg: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "LMTE-SELFTEST {msg}");
    let _ = out.flush();
}

/// Starts the script named by `LMTE_SELFTEST`, once per process.
pub fn maybe_start() {
    let Some(path) = std::env::var_os(ENV) else {
        return;
    };
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    let path = PathBuf::from(path);
    let script = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            say(&format!("FAIL cannot read {}: {e}", path.display()));
            return;
        }
    };
    glib::spawn_future_local(async move {
        run(&script).await;
    });
}

async fn run(script: &str) {
    // The first window comes from activation or session restore.
    let start = Instant::now();
    while shell().windows().is_empty() {
        if start.elapsed() > Duration::from_secs(20) {
            say("FAIL no window appeared");
            return;
        }
        sleep(20).await;
    }
    let created = process_age_ms();
    if let Some(w) = shell().windows().first() {
        frames(w.win.upcast_ref(), 1).await;
    }
    // A restored session's active tab reads its text right after the first
    // frame: scripts start once it has (or once it asks about a long line).
    let unread = || {
        shell().windows().iter().any(|w| {
            w.active_tab()
                .is_some_and(|t| t.is_pending() && !t.asking.get())
        })
    };
    while unread() && start.elapsed() < Duration::from_secs(20) {
        sleep(5).await;
    }
    say(&format!(
        "start age_ms={} first_frame_age_ms={}",
        created.map_or("?".into(), |a| a.to_string()),
        process_age_ms().map_or("?".into(), |a| a.to_string())
    ));
    let mut failures = 0u32;
    for (n, raw) in script.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (cmd, rest) = match line.split_once(char::is_whitespace) {
            Some((c, r)) => (c, r.trim()),
            None => (line, ""),
        };
        let began = Instant::now();
        let result = step(cmd, rest).await;
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        match result {
            Ok(Flow::Next(detail)) => {
                if detail.is_empty() {
                    say(&format!("{}: {cmd} ok ({ms:.0} ms)", n + 1));
                } else {
                    say(&format!("{}: {cmd} ok ({ms:.0} ms) {detail}", n + 1));
                }
            }
            Ok(Flow::Quit) => {
                say(&format!("done failures={failures}"));
                quit();
                return;
            }
            Err(e) => {
                failures += 1;
                say(&format!("{}: {cmd} FAIL {e}", n + 1));
            }
        }
    }
    say(&format!("done failures={failures}"));
}

enum Flow {
    Next(String),
    Quit,
}

type Step = Result<Flow, String>;

fn ok() -> Step {
    Ok(Flow::Next(String::new()))
}

fn ok_with(detail: impl Into<String>) -> Step {
    Ok(Flow::Next(detail.into()))
}

async fn sleep(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

fn window() -> Result<Rc<Window>, String> {
    let s = shell();
    let windows = s.windows();
    if let Some(i) = PICKED.with(Cell::get) {
        return windows
            .get(i)
            .cloned()
            .ok_or_else(|| format!("no window {i} (there are {})", windows.len()));
    }
    let active = s.app.active_window();
    windows
        .iter()
        .find(|w| Some(w.win.upcast_ref::<gtk::Window>()) == active.as_ref())
        .or_else(|| windows.last())
        .cloned()
        .ok_or_else(|| "no window".to_owned())
}

fn tab() -> Result<(Rc<Window>, Rc<Tab>), String> {
    let w = window()?;
    let t = w.active_tab().ok_or("no active tab")?;
    Ok((w, t))
}

/// Waits until the active view is idle and the window painted a few frames.
async fn settle() -> Result<(), String> {
    let start = Instant::now();
    loop {
        let (_, t) = tab()?;
        if automation::is_idle(t.view()) {
            break;
        }
        if start.elapsed() > Duration::from_secs(60) {
            return Err("the view did not become idle within 60 s".into());
        }
        sleep(10).await;
    }
    let w = window()?;
    frames(w.win.upcast_ref(), 3).await;
    Ok(())
}

/// Waits for `n` frame-clock ticks of `widget` (at most 2 s).
async fn frames(widget: &gtk::Widget, n: u32) {
    let count = Rc::new(Cell::new(0u32));
    let c = count.clone();
    let id = widget.add_tick_callback(move |_, _| {
        c.set(c.get() + 1);
        glib::ControlFlow::Continue
    });
    widget.queue_draw();
    let start = Instant::now();
    while count.get() < n && start.elapsed() < Duration::from_secs(2) {
        sleep(5).await;
    }
    id.remove();
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Parses one position at the start of `s`; returns it and the rest.
fn position<'a>(t: &Tab, s: &'a str) -> Result<(usize, &'a str), String> {
    let s = s.trim_start();
    let text = t.view().text();
    let total = text.chars().count();
    let (base, rest) = if let Some(q) = s.strip_prefix('"') {
        // Find the closing quote that is not escaped.
        let mut end = None;
        let mut esc = false;
        for (i, c) in q.char_indices() {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                end = Some(i);
                break;
            }
        }
        let end = end.ok_or("unterminated quoted position")?;
        let needle = unescape(&q[..end]);
        let byte = text
            .find(&needle)
            .ok_or_else(|| format!("{needle:?} is not in the text"))?;
        (text[..byte].chars().count(), &q[end + 1..])
    } else if let Some(r) = s.strip_prefix("end") {
        (total, r)
    } else {
        let digits = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let n = s[..digits]
            .parse::<usize>()
            .map_err(|_| format!("bad position {s:?}"))?;
        (n, &s[digits..])
    };
    let (delta, rest) = match rest.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let r = &rest[1..];
            let digits = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
            let n = r[..digits]
                .parse::<i64>()
                .map_err(|_| format!("bad offset {rest:?}"))?;
            (if sign == '-' { -n } else { n }, &r[digits..])
        }
        _ => (0, rest),
    };
    let pos = (base as i64 + delta).clamp(0, total as i64) as usize;
    Ok((pos, rest))
}

fn one_position(t: &Tab, s: &str) -> Result<usize, String> {
    let (p, rest) = position(t, s)?;
    if !rest.trim().is_empty() {
        return Err(format!("unexpected {rest:?} after the position"));
    }
    Ok(p)
}

/// Scrolls `pos` into view and lets the view lay it out.
async fn reveal(t: &Tab, pos: usize) {
    let b = t.buffer();
    let it = b.iter_at_offset(crate::text::gtk_offset(pos));
    let mark = b.create_mark(None, &it, true);
    t.view().scroll_to_mark(&mark, 0.1, false, 0.0, 0.0);
    sleep(30).await;
    let _ = settle().await;
    b.delete_mark(&mark);
}

fn activate(widget: &impl IsA<gtk::Widget>, name: &str, param: Option<&glib::Variant>) -> Step {
    widget
        .activate_action(name, param)
        .map_err(|e| format!("{name}: {e}"))?;
    ok()
}

/// Runs an edit and looks at the status bar when the next frame is laid out.
async fn one_refresh(cmd: &str, rest: &str) -> Step {
    let w = window()?;
    // No refresh and no frame of an earlier step is left.
    settle().await?;
    sleep(100).await;
    let clock = w.win.frame_clock().ok_or("no frame clock")?;
    let seen = Rc::new(Cell::new(None));
    let (s, weak) = (seen.clone(), Rc::downgrade(&w));
    let before = w.status_refreshes();
    let handler = clock.connect_layout(move |_| {
        if let (None, Some(w)) = (s.get(), weak.upgrade()) {
            s.set(Some((w.status_refreshes() - before, w.status_is_queued())));
        }
    });
    // The edits this takes finish without waiting, so nothing else of the
    // main loop runs before the sleep below.
    let result = Box::pin(step(cmd, rest)).await;
    w.win.queue_draw();
    // The frame is due by the time the main loop goes on: a refresh that does
    // not come before GTK's frames would miss it.
    std::thread::sleep(Duration::from_millis(50));
    let start = Instant::now();
    while seen.get().is_none() && start.elapsed() < Duration::from_secs(5) {
        sleep(1).await;
    }
    clock.disconnect(handler);
    result?;
    match seen.get() {
        Some((1, false)) => ok(),
        Some((n, queued)) => Err(format!(
            "{n} refreshes before the frame, one still queued: {queued}"
        )),
        None => Err("no frame within 5 s".into()),
    }
}

async fn step(cmd: &str, rest: &str) -> Step {
    match cmd {
        "wait" => {
            let ms: u64 = rest.parse().map_err(|_| format!("bad wait {rest:?}"))?;
            sleep(ms).await;
            ok()
        }
        "idle" => {
            settle().await?;
            ok()
        }
        "mark" | "screenshot-marker" => mark(rest).await,
        "quit" => Ok(Flow::Quit),
        "exit-app" => {
            shell().app.quit();
            ok()
        }
        "open" => open(rest, true).await,
        "open-nowait" => open(rest, false).await,
        "open-start" => {
            // For opens that ask a question first (`respond` answers it).
            let w = window()?;
            shell().open_gfiles(&w, &[gio::File::for_path(rest)]);
            ok()
        }
        "type" => {
            let (_, t) = tab()?;
            automation::type_text(t.view(), &unescape(rest));
            ok()
        }
        "key" => key(rest),
        "caret" => {
            let (_, t) = tab()?;
            let p = one_position(&t, rest)?;
            let b = t.buffer();
            b.place_cursor(&b.iter_at_offset(crate::text::gtk_offset(p)));
            t.view().grab_focus();
            ok_with(format!("at {p}"))
        }
        "select" => {
            let (_, t) = tab()?;
            let (a, r) = position(&t, rest)?;
            let z = one_position(&t, r)?;
            let b = t.buffer();
            b.select_range(
                &b.iter_at_offset(crate::text::gtk_offset(z)),
                &b.iter_at_offset(crate::text::gtk_offset(a)),
            );
            ok_with(format!("{a}..{z}"))
        }
        "click" | "click-link" | "click-task" => click(cmd, rest).await,
        "hover" => {
            let (_, t) = tab()?;
            let p = one_position(&t, rest)?;
            reveal(&t, p).await;
            let (x, y) = automation::char_point(t.view(), p).ok_or("no character there")?;
            match automation::tooltip_at(t.view(), x, y) {
                Some(tip) => ok_with(format!("tooltip={tip:?}")),
                None => ok_with("tooltip=none"),
            }
        }
        "tags" => {
            let (_, t) = tab()?;
            let p = one_position(&t, rest)?;
            ok_with(format!(
                "at {p}: [{}]",
                automation::tags_at(t.view(), p).join(" ")
            ))
        }
        "counters" => {
            let (_, t) = tab()?;
            let (results, strays, reveals) = automation::counters(t.view());
            ok_with(format!(
                "results={results} strays={strays} reveals={reveals} idle={} {}",
                automation::is_idle(t.view()),
                automation::engine_info(t.view())
            ))
        }
        "css" => {
            let (_, t) = tab()?;
            ok_with(automation::css_info(t.view()))
        }
        "tag-details" => {
            let (_, t) = tab()?;
            let p = one_position(&t, rest)?;
            ok_with(format!(
                "at {p}: {}",
                automation::tag_details(t.view(), p).join(" ")
            ))
        }
        "scroll" if tab()?.1.following_caret() => {
            tab()?.1.user_scrolls();
            Box::pin(step(cmd, rest)).await
        }
        "scroll" if rest == "top" => {
            // The very top, top margin included (a scroll to offset 0 puts
            // the first line's top at the window's edge).
            let (_, t) = tab()?;
            if let Some(adj) = t.view().vadjustment() {
                adj.set_value(adj.lower());
            }
            settle().await?;
            ok()
        }
        "scroll" => {
            let (_, t) = tab()?;
            let p = one_position(&t, rest)?;
            let b = t.buffer();
            let it = b.iter_at_offset(crate::text::gtk_offset(p));
            let mark = b.create_mark(None, &it, true);
            t.view().scroll_to_mark(&mark, 0.0, true, 0.0, 0.0);
            sleep(50).await;
            t.view().scroll_to_mark(&mark, 0.0, true, 0.0, 0.0);
            b.delete_mark(&mark);
            settle().await?;
            ok()
        }
        "toggle-view" => activate(&window()?.win, "app.formatted", None),
        "zoom-in" => activate(&window()?.win, "win.zoom-in", None),
        "zoom-out" => activate(&window()?.win, "win.zoom-out", None),
        "zoom-reset" => activate(&window()?.win, "win.zoom-reset", None),
        "theme" => {
            let theme = match rest {
                "light" => Theme::Light,
                "dark" => Theme::Dark,
                "system" => Theme::System,
                other => return Err(format!("unknown theme {other:?}")),
            };
            window()?.automation_select_theme(theme);
            ok()
        }
        "expect-theme" => {
            let start = Instant::now();
            while shell().is_dark() != (rest == "dark") {
                if start.elapsed() > Duration::from_secs(5) {
                    return Err(format!("dark={}", shell().is_dark()));
                }
                sleep(20).await;
            }
            ok()
        }
        "settings" => {
            let w = window()?;
            let want = match rest {
                "show" => true,
                "hide" => false,
                other => return Err(format!("settings show|hide, not {other:?}")),
            };
            if w.settings_shown() != want {
                activate(&w.win, "win.settings", None)?;
            }
            ok()
        }
        "action" => {
            let w = window()?;
            let (name, arg) = match rest.split_once(char::is_whitespace) {
                Some((n, a)) => (n, Some(a.trim())),
                None => (rest, None),
            };
            let param = arg.map(|a| match a.parse::<i32>() {
                Ok(n) => n.to_variant(),
                Err(_) => a.to_variant(),
            });
            activate(&w.win, name, param.as_ref())
        }
        "save" => {
            let (w, t) = tab()?;
            if crate::files::save(&w, &t).await {
                ok()
            } else {
                Err("not saved".into())
            }
        }
        "save-as" => {
            let (w, t) = tab()?;
            let file = gio::File::for_path(rest);
            if crate::files::save_as_file(&w, &t, &file).await {
                ok_with(format!(
                    "saved as {}",
                    t.path().unwrap_or_default().display()
                ))
            } else {
                Err("not saved".into())
            }
        }
        "new-tab" => activate(&window()?.win, "win.new-tab", None),
        "close-tab" => activate(&window()?.win, "win.close-tab", None),
        "window" => {
            let i: usize = rest
                .parse()
                .map_err(|_| format!("bad window index {rest:?}"))?;
            let n = shell().windows().len();
            if i >= n {
                return Err(format!("no window {i} (there are {n})"));
            }
            PICKED.with(|p| p.set(Some(i)));
            ok_with(format!("of {n}"))
        }
        "tab" => {
            let w = window()?;
            let i: usize = rest
                .parse()
                .map_err(|_| format!("bad tab index {rest:?}"))?;
            let t = w
                .tabs()
                .get(i)
                .cloned()
                .ok_or_else(|| format!("no tab {i}"))?;
            w.tab_clicked(&t);
            ok()
        }
        "focus" => {
            let w = window()?;
            let focus = gtk::prelude::GtkWindowExt::focus(&w.win);
            let shown = w
                .active_tab()
                .and_then(|t| t.loaded_view().cloned())
                .is_some_and(|v| focus.as_ref() == Some(v.upcast_ref()));
            let any = focus.as_ref().is_some_and(|f| f.is::<gtk::TextView>());
            let name = focus.map_or("nothing".into(), |f| f.type_().name().to_owned());
            match rest {
                "text" if !shown => Err(format!("the shown text has no focus: {name}")),
                "other" if any => Err(format!("a text view has the focus: {name}")),
                "" | "text" | "other" => ok_with(format!("{name} shown_text={shown}")),
                _ => Err(format!("focus [text|other], not {rest:?}")),
            }
        }
        "type-focused" => {
            let w = window()?;
            let view = gtk::prelude::GtkWindowExt::focus(&w.win)
                .and_downcast::<lmte_view::MarkdownView>()
                .ok_or("no text view has the focus")?;
            automation::type_text(&view, &unescape(rest));
            ok()
        }
        "find-enter" => {
            let w = window()?;
            activate(&w.win, "win.find", None)?;
            let entry = &w.find_bar().find_entry;
            entry.set_text(rest);
            entry.emit_activate();
            ok()
        }
        "find-type" => {
            let w = window()?;
            let entry = &w.find_bar().find_entry;
            entry.grab_focus();
            entry.set_text(rest);
            ok()
        }
        "find-text" => {
            let got = window()?.find_bar().find_entry.text();
            if got == rest {
                ok()
            } else {
                Err(format!("the Find box holds {got:?}"))
            }
        }
        "replace-with" => {
            window()?.find_bar().replace_entry.set_text(rest);
            ok()
        }
        "focus-text" => {
            tab()?.1.focus_text();
            ok()
        }
        "stall" => {
            let (ms, rest) = rest.split_once(' ').ok_or("stall <ms> <command>")?;
            let limit: f64 = ms.parse().map_err(|_| format!("bad stall {ms:?}"))?;
            let (cmd, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            let start = Instant::now();
            Box::pin(step(cmd, rest)).await?;
            let took = start.elapsed().as_secs_f64() * 1000.0;
            if took <= limit {
                ok_with(format!("{took:.0} ms"))
            } else {
                Err(format!("held the main thread for {took:.0} ms"))
            }
        }
        "selected" => {
            let (_, t) = tab()?;
            let got = crate::editing::selected_text(t.view());
            if got == unescape(rest) {
                ok()
            } else {
                Err(format!("selected {got:?}"))
            }
        }
        "replace-one" => {
            window()?.replace_one();
            ok()
        }
        "match-count" => {
            let w = window()?;
            let start = Instant::now();
            loop {
                let got = w.find_bar().count_text();
                if got == rest {
                    return ok();
                }
                if start.elapsed() > Duration::from_secs(30) {
                    return Err(format!("the counter shows {got:?}"));
                }
                sleep(20).await;
            }
        }
        "expect-tabs" => {
            let n = window()?.tabs().len();
            if n.to_string() == rest {
                ok()
            } else {
                Err(format!("{n} tabs"))
            }
        }
        "expect-notice" => {
            let shown = notices(window()?.win.upcast_ref());
            let good = if rest == "none" {
                shown.is_empty()
            } else {
                shown.iter().any(|n| n.contains(rest))
            };
            if good {
                ok_with(format!("{shown:?}"))
            } else {
                Err(format!("notices: {shown:?}"))
            }
        }
        "sh" => {
            let (tx, rx) = std::sync::mpsc::channel();
            let command = rest.to_owned();
            std::thread::spawn(move || {
                let _ = tx.send(
                    std::process::Command::new("sh")
                        .arg("-c")
                        .arg(command)
                        .status(),
                );
            });
            loop {
                match rx.try_recv() {
                    Ok(Ok(s)) if s.success() => return ok(),
                    Ok(other) => return Err(format!("{other:?}")),
                    Err(std::sync::mpsc::TryRecvError::Empty) => sleep(5).await,
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        "tabs" => {
            let w = window()?;
            let active = w.active_index();
            let list: Vec<String> = w
                .tabs()
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    format!(
                        "{i}:{}{} loaded={} modified={} draft={}",
                        t.title(),
                        if i == active { "*" } else { "" },
                        t.is_loaded(),
                        t.is_modified(),
                        t.draft_written.get()
                    )
                })
                .collect();
            ok_with(list.join(" | "))
        }
        "drop" => {
            // What a drop of this text/uri-list does once its data is read.
            let w = window()?;
            let (paths, refused) = crate::files::uri_list_targets(&unescape(rest));
            shell().open_checked(&w, paths, refused);
            ok()
        }
        "png" => {
            settle().await?;
            let w = window()?;
            save_png(w.win.upcast_ref(), rest)?;
            ok_with(format!("wrote {rest}"))
        }
        "replace-all" => {
            let (find, with) = rest.split_once(' ').ok_or("two words are needed")?;
            let w = window()?;
            w.open_replace(find, with);
            w.replace_all();
            ok()
        }
        "one-refresh" => {
            let (cmd, rest) = rest.split_once(' ').unwrap_or((rest, ""));
            if !matches!(cmd, "type" | "caret" | "replace-all" | "action") {
                return Err(format!("not an edit: {cmd:?}"));
            }
            one_refresh(cmd, rest).await
        }
        "status" => {
            let w = window()?;
            // Edits refresh the status bar just before the next frame.
            while w.status_is_queued() {
                sleep(1).await;
            }
            let shown = w.automation_status();
            if !shown.contains(rest) {
                return Err(format!("no {rest:?} in: {shown}"));
            }
            ok_with(shown)
        }
        "caret-visible" => {
            // The caret's line is drawn inside the visible part of the view
            // (`caret-visible no`: it is not).
            let want = rest != "no";
            let (_, t) = tab()?;
            let b = t.buffer();
            let caret = b.iter_at_mark(&b.get_insert());
            let loc = t.view().iter_location(&caret);
            let vis = t.view().visible_rect();
            let (top, _) = t.view().line_at_y(vis.y());
            let detail = format!(
                "caret line {} at y {}..{}, visible y {}..{} from line {}",
                caret.line() + 1,
                loc.y(),
                loc.y() + loc.height(),
                vis.y(),
                vis.y() + vis.height(),
                top.line() + 1
            );
            if crate::tab::caret_visible(t.view().upcast_ref()) == want {
                ok_with(detail)
            } else {
                Err(detail)
            }
        }
        "caret-watch" => {
            // For `rest` ms, every painted frame of the tab that showed its
            // text: was the caret's line in view when it was painted?
            // Frames with the text still transparent (a restored caret not
            // scrolled to yet) are counted apart.
            let ms: u64 = rest
                .parse()
                .map_err(|_| format!("bad caret-watch {rest:?}"))?;
            let (_, t) = tab()?;
            let clock = t.view().frame_clock().ok_or("the view is not shown")?;
            let stats = Rc::new(Cell::new((0u32, 0u32, None::<u32>, 0u32)));
            let (s, v, sc) = (stats.clone(), t.view().clone(), t.scroller().clone());
            let id = clock.connect_after_paint(move |_| {
                let (n, off, first, veiled) = s.get();
                if sc.opacity() <= 0.0 {
                    s.set((n + 1, off, first, veiled + 1));
                    return;
                }
                let shown = crate::tab::caret_visible(v.upcast_ref());
                s.set((
                    n + 1,
                    off + u32::from(!shown),
                    if shown { first } else { first.or(Some(n)) },
                    veiled,
                ));
            });
            sleep(ms).await;
            clock.disconnect(id);
            let (n, off, first, veiled) = stats.get();
            let detail = format!(
                "frames={n} caret_off_screen={off} first_off={first:?} transparent={veiled}"
            );
            if n > 0 && off == 0 {
                ok_with(detail)
            } else {
                Err(detail)
            }
        }
        "toplevels" => ok_with(toplevels()),
        "respond" => respond(rest).await,
        "menus" => {
            // `menus heading|list [open]`
            let w = window()?;
            let (which, open) = match rest.split_once(' ') {
                Some((which, "open")) => (which, true),
                _ => (rest, false),
            };
            let report = w.automation_menus(which, open)?;
            frames(w.win.upcast_ref(), 2).await;
            ok_with(report)
        }
        "display" => {
            let w = window()?;
            let scale = w.win.surface().map_or(0.0, |s| s.scale());
            ok_with(format!(
                "scale={scale} renderer={} window={}x{}",
                crate::trace::renderer_name(w.win.upcast_ref()),
                w.win.width(),
                w.win.height()
            ))
        }
        "tabstrip" => {
            let w = window()?;
            match rest {
                "" => {}
                "left" => w.automation_tabstrip_step(false),
                "right" => w.automation_tabstrip_step(true),
                other => return Err(format!("tabstrip [left|right], not {other:?}")),
            }
            // GtkViewport animates its scrolling: wait until the strip has
            // stopped moving (at most 2 s).
            let start = Instant::now();
            let mut last = String::new();
            loop {
                frames(w.win.upcast_ref(), 3).await;
                let now = w.automation_tabstrip();
                if now == last || start.elapsed() > Duration::from_secs(2) {
                    break;
                }
                last = now;
            }
            ok_with(w.automation_tabstrip())
        }
        "mode" => {
            let (w, t) = tab()?;
            ok_with(format!(
                "mode={:?} forced={:?} tabs={} title={:?} modified={} scheme={:?}",
                t.view().mode(),
                t.view().forced(),
                w.tabs().len(),
                t.title(),
                t.is_modified(),
                automation::style_scheme(t.view())
            ))
        }
        "text-to" => {
            let (_, t) = tab()?;
            std::fs::write(rest, t.view().text()).map_err(|e| format!("{rest}: {e}"))?;
            ok()
        }
        "expect-text" => {
            let (_, t) = tab()?;
            let want = std::fs::read_to_string(rest).map_err(|e| format!("{rest}: {e}"))?;
            let got = t.view().text();
            if got == want {
                ok()
            } else {
                let at = got
                    .chars()
                    .zip(want.chars())
                    .position(|(a, b)| a != b)
                    .unwrap_or(got.chars().count().min(want.chars().count()));
                Err(format!(
                    "text differs from {rest} at char {at} (got {} chars, want {})",
                    got.chars().count(),
                    want.chars().count()
                ))
            }
        }
        "expect-contains" => {
            let (_, t) = tab()?;
            let needle = unescape(rest);
            if t.view().text().contains(&needle) {
                ok()
            } else {
                Err(format!("{needle:?} not in the text"))
            }
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

/// The texts of the notice bars shown in `w`.
fn notices(w: &gtk::Widget) -> Vec<String> {
    let mut out = Vec::new();
    if w.has_css_class("lmte-notice") {
        if w.is_mapped()
            && let Some(l) = w.first_child().and_downcast::<gtk::Label>()
        {
            out.push(l.text().to_string());
        }
        return out;
    }
    let mut c = w.first_child();
    while let Some(child) = c {
        out.extend(notices(&child));
        c = child.next_sibling();
    }
    out
}

/// Every shown toplevel (LMTE windows, alerts, dialogs) with the text of its
/// labels, so a script can check which message appeared.
fn toplevels() -> String {
    fn labels(w: &gtk::Widget, out: &mut Vec<String>) {
        if let Some(l) = w.downcast_ref::<gtk::Label>()
            && l.get_visible()
            && !l.text().is_empty()
        {
            out.push(l.text().replace('\n', "\\n"));
        }
        let mut c = w.first_child();
        while let Some(child) = c {
            labels(&child, out);
            c = child.next_sibling();
        }
    }
    let mut out = Vec::new();
    for w in gtk::Window::list_toplevels() {
        let Ok(w) = w.downcast::<gtk::Window>() else {
            continue;
        };
        if !w.get_visible() {
            continue;
        }
        // LMTE's own windows by title; alerts and dialogs with their text.
        if w.is::<gtk::ApplicationWindow>() {
            out.push(format!("[window {:?}]", w.title().unwrap_or_default()));
            continue;
        }
        let mut l = Vec::new();
        labels(w.upcast_ref(), &mut l);
        out.push(format!(
            "[{:?}: {}]",
            w.title().unwrap_or_default(),
            l.join(" | ")
        ));
    }
    format!("count={} {}", out.len(), out.join(" "))
}

/// Clicks the button labelled `label` in the alert or dialog that is shown
/// (waits up to 10 s for one to appear).
async fn respond(label: &str) -> Step {
    fn find(w: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(b) = w.downcast_ref::<gtk::Button>()
            && b.label().as_deref() == Some(label)
            && b.is_sensitive()
        {
            return Some(b.clone());
        }
        let mut c = w.first_child();
        while let Some(child) = c {
            if let Some(b) = find(&child, label) {
                return Some(b);
            }
            c = child.next_sibling();
        }
        None
    }
    let start = Instant::now();
    loop {
        for w in gtk::Window::list_toplevels() {
            let Ok(w) = w.downcast::<gtk::Window>() else {
                continue;
            };
            if !w.get_visible() || w.is::<gtk::ApplicationWindow>() {
                continue;
            }
            if let Some(b) = find(w.upcast_ref(), label) {
                b.emit_clicked();
                return ok_with(format!("clicked {label:?}"));
            }
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("no shown dialog has a {label:?} button"));
        }
        sleep(50).await;
    }
}

/// Renders `widget` offscreen with its window's renderer at the surface's
/// scale (1.25 on a 1.25x monitor) and writes a PNG.
fn save_png(widget: &gtk::Widget, path: &str) -> Result<(), String> {
    let (w, h) = (widget.width(), widget.height());
    if w <= 0 || h <= 0 {
        return Err("the window has no size yet".into());
    }
    let native = widget.native().ok_or("the widget is in no window")?;
    let scale = native.surface().map_or(1.0, |s| s.scale());
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    snapshot.scale(scale as f32, scale as f32);
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = snapshot.to_node().ok_or("nothing was drawn")?;
    let renderer = native.renderer().ok_or("the window has no renderer")?;
    let viewport = gtk::graphene::Rect::new(
        0.0,
        0.0,
        (f64::from(w) * scale).round() as f32,
        (f64::from(h) * scale).round() as f32,
    );
    renderer
        .render_texture(&node, Some(&viewport))
        .save_to_png(path)
        .map_err(|e| format!("{path}: {e}"))
}

async fn mark(label: &str) -> Step {
    if label.is_empty() || label.contains(['/', '\0']) {
        return Err(format!("bad label {label:?}"));
    }
    settle().await?;
    let age = process_age_ms().map_or("?".into(), |a| a.to_string());
    say(&format!("MARK {label}"));
    say(&format!("age_ms={age} at mark {label}"));
    if let Some(dir) = std::env::var_os(ACK_ENV) {
        let ack = Path::new(&dir).join(label);
        let start = Instant::now();
        while !ack.exists() {
            if start.elapsed() > Duration::from_secs(30) {
                return Err(format!("no acknowledgement {}", ack.display()));
            }
            sleep(20).await;
        }
    }
    ok()
}

async fn open(rest: &str, settle_after: bool) -> Step {
    let w = window()?;
    let path = PathBuf::from(rest);
    let want = std::fs::canonicalize(&path).map_err(|e| format!("{rest}: {e}"))?;
    shell().open_gfiles(&w, &[gio::File::for_path(&path)]);
    let start = Instant::now();
    loop {
        if let Ok((_, t)) = tab()
            && t.canonical().as_deref() == Some(want.as_path())
        {
            break;
        }
        if start.elapsed() > Duration::from_secs(20) {
            return Err(format!("{rest} did not open"));
        }
        sleep(20).await;
    }
    if settle_after {
        settle().await?;
    }
    let (_, t) = tab()?;
    ok_with(format!("mode={:?}", t.view().mode()))
}

fn key(name: &str) -> Step {
    let (w, t) = tab()?;
    let v = t.view();
    let (shift, base) = match name.strip_prefix("<Shift>") {
        Some(b) if !b.starts_with('<') => (true, b),
        _ => (false, name),
    };
    let mv = |step: gtk::MovementStep, count: i32| {
        v.emit_move_cursor(step, count, shift);
        ok()
    };
    match base {
        "Return" | "Enter" | "KP_Enter" if !shift => {
            automation::enter(v);
            ok()
        }
        "BackSpace" if !shift => {
            v.emit_backspace();
            ok()
        }
        "Delete" if !shift => {
            v.emit_delete_from_cursor(gtk::DeleteType::Chars, 1);
            ok()
        }
        "Tab" if !shift => {
            automation::type_text(v, "\t");
            ok()
        }
        "Left" => mv(gtk::MovementStep::VisualPositions, -1),
        "Right" => mv(gtk::MovementStep::VisualPositions, 1),
        "Up" => mv(gtk::MovementStep::DisplayLines, -1),
        "Down" => mv(gtk::MovementStep::DisplayLines, 1),
        "Home" => mv(gtk::MovementStep::DisplayLineEnds, -1),
        "End" => mv(gtk::MovementStep::DisplayLineEnds, 1),
        "PageUp" | "Page_Up" => mv(gtk::MovementStep::Pages, -1),
        "PageDown" | "Page_Down" => mv(gtk::MovementStep::Pages, 1),
        "<Control>Home" => mv(gtk::MovementStep::BufferEnds, -1),
        "<Control>End" => mv(gtk::MovementStep::BufferEnds, 1),
        "<Control>Left" => mv(gtk::MovementStep::Words, -1),
        "<Control>Right" => mv(gtk::MovementStep::Words, 1),
        _ => {
            let want = gtk::accelerator_parse(name).ok_or_else(|| format!("bad key {name:?}"))?;
            let normal = |(k, m): (gdk::Key, gdk::ModifierType)| (k.to_lower(), m);
            let action = shortcuts::BINDINGS
                .iter()
                .find(|b| {
                    b.accels
                        .iter()
                        .any(|a| gtk::accelerator_parse(*a).map(normal) == Some(normal(want)))
                })
                .map(|b| b.action)
                .ok_or_else(|| format!("no shortcut is bound to {name:?}"))?;
            activate(&w.win, action, None)?;
            ok_with(action)
        }
    }
}

async fn click(cmd: &str, rest: &str) -> Step {
    let (_, t) = tab()?;
    let p = one_position(&t, rest)?;
    reveal(&t, p).await;
    let (x, y) = if cmd == "click-task" {
        automation::task_box_point(t.view(), p)
    } else {
        automation::char_point(t.view(), p).ok_or("no character there")?
    };
    let claimed = automation::click_at(t.view(), x, y, cmd == "click-link");
    ok_with(format!("at {p} ({x:.0},{y:.0}) claimed={claimed}"))
}

fn quit() {
    if let Ok(w) = window() {
        let _ = WidgetExt::activate_action(&w.win, "app.quit", None);
    } else {
        shell().app.quit();
    }
}
