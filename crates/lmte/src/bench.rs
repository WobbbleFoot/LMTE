//! Release-safe benchmarks, gated by environment variables. They run in
//! release builds (unlike the debug-only self-test), so the numbers are those
//! of the shipped binary. Results go to stdout as `LMTE-BENCH` lines; the
//! process exits when done. Run them on a display nobody uses, with private
//! XDG folders: `ci/bench.sh` runs them in a private headless mutter. They
//! refuse to run without `LMTE_TEST_INSTANCE=1`: they type into the
//! document and exit without saving.
//!
//! `LMTE_BENCH_TYPING=<file>`: opens the file (Formatted view), then at each
//! of four places (a paragraph near the top, one in the middle, a table cell
//! and a code block line after the middle; lines inside fenced code are not
//! paragraphs) types `LMTE_BENCH_KEYS` (300) characters at 30 per second
//! through the buffer, the way GtkTextView commits typed text. Each
//! keystroke is moved later by a seeded random 0-16.7 ms, so keystrokes meet
//! the 60 Hz frame clock at every phase (`LMTE_BENCH_JITTER=0`: exactly
//! 30/s). Before each place it waits until the view paints for nothing but
//! typing (see [`wait_view_quiet`]). Per keystroke it records
//!
//! - `frame`: from the keystroke to the end of the next painted frame (the
//!   frame clock's `after-paint`);
//! - `key`: the keystroke's own dispatch (GTK's insertion plus LMTE's
//!   buffer handlers). Builds before 2026-12-22 also refreshed the status bar
//!   in it: compare their `key` with `key_status`, never with `key`;
//! - `status`: the status-bar refreshes queued by the keystroke, which run
//!   after it and before the frame; `key_status`: `key` plus `status`;
//! - `slice`: the longest dispatch of LMTE work (fixup, debounce, parse
//!   result, tag slices, post work, timers, status bar) until the next
//!   keystroke;
//! - `fmt`: from the keystroke to the moment the tag work of a parse result
//!   that includes it finished (the formatting shown then is that of a fresh
//!   parse of a text that contains the keystroke).
//!
//! `LMTE_BENCH_OFFSETS=95000,1200` types at these character offsets of the
//! decoded text (no BOM) instead, in any document; the places are then named
//! `at-<offset>`.
//!
//! Then `LMTE_BENCH_SETTLE_KEYS` (20) single keystrokes per place, each
//! after the view settled: `settle` is the time from the keystroke until the
//! view is settled again (`MarkdownView::formatting_settled`: no work left,
//! formatting from a parse of exactly the current text).
//!
//! `LMTE_BENCH_OPEN=<file>`: opens the file and reports the time to the first
//! painted frame showing it, the times until what is on screen has its tags,
//! until its code is coloured and its tables are aligned too, and until the
//! view is settled (Formatted view only; the main thread's CPU time up to each
//! as well), the longest main-thread stall while that happens (a 5 ms
//! heartbeat timer), the frame latency of jumping to the middle and the end,
//! and the frame latency of typing 30 characters at 30 per second at the top
//! (its `key` leaves out the status bar, as above).
//!
//! `LMTE_BENCH_REPLACE=<file>`: Replace All of "to" (4,945 matches in the 1 MB
//! fixture) by "tu" in the find bar, then its undo, `LMTE_BENCH_ROUNDS` (3)
//! times: how long each call holds the main thread (wall clock and CPU), and
//! the time until the first frame and the settled view after it.
//!
//! `LMTE_BENCH_SHOW=<index>`: shows a restored session's tab, not shown yet,
//! as a click on it does, one step at a time: `read` (its file or draft,
//! decoded, and the long-line check), `build` (its view, `set_text` and what
//! that starts), `activate` (the page and the status bar); then the first
//! painted frame, the settled view and the longest stall.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::app::shell;
use crate::tab::Tab;
use crate::window::Window;

pub const TYPING_ENV: &str = "LMTE_BENCH_TYPING";
pub const OPEN_ENV: &str = "LMTE_BENCH_OPEN";
pub const SHOW_ENV: &str = "LMTE_BENCH_SHOW";
pub const REPLACE_ENV: &str = "LMTE_BENCH_REPLACE";
const ROUNDS_ENV: &str = "LMTE_BENCH_ROUNDS";
const OFFSETS_ENV: &str = "LMTE_BENCH_OFFSETS";
const KEYS_ENV: &str = "LMTE_BENCH_KEYS";
const SETTLE_KEYS_ENV: &str = "LMTE_BENCH_SETTLE_KEYS";
/// Typing rate: one keystroke every 1/30 s on average.
const KEY_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 30);
/// Each keystroke is moved later by up to this much (seeded, so runs repeat),
/// so keystrokes fall at every phase of the 60 Hz frame clock: at exactly
/// 30/s each place sat at one fixed phase, and the frame latency of a place
/// swung by a whole frame between runs of the same binary.
/// `LMTE_BENCH_JITTER=0` types at the fixed rate.
const KEY_JITTER: Duration = Duration::from_nanos(1_000_000_000 / 60);
const JITTER_ENV: &str = "LMTE_BENCH_JITTER";
const TEXT: &str = "the quick brown fox jumps over the lazy dog ";

thread_local! {
    static PAINTS: RefCell<Vec<Instant>> = const { RefCell::new(Vec::new()) };
    /// Frames that drew something (the frame clock's `paint` phase ran).
    static PAINTED: RefCell<Vec<Instant>> = const { RefCell::new(Vec::new()) };
    static STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Time in queued status-bar refreshes since [`take_status`].
    static STATUS: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Runs a queued status-bar refresh, timing it while a benchmark runs.
pub fn status_refresh(f: impl FnOnce()) {
    if !lmte_view::bench::enabled() {
        return f();
    }
    let t = Instant::now();
    f();
    STATUS.with(|c| c.set(c.get() + t.elapsed()));
}

fn take_status() -> Duration {
    STATUS.with(|c| c.replace(Duration::ZERO))
}

/// Starts a benchmark when one of the variables is set (once per process).
pub fn maybe_start() {
    let typing = std::env::var_os(TYPING_ENV).map(PathBuf::from);
    let open = std::env::var_os(OPEN_ENV).map(PathBuf::from);
    let show = std::env::var(SHOW_ENV).ok();
    let replace = std::env::var_os(REPLACE_ENV).map(PathBuf::from);
    if typing.is_none() && open.is_none() && show.is_none() && replace.is_none() {
        return;
    }
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    // A benchmark types into the document and exits without saving: never in
    // the owner's own instance, whose drafts would keep the typed text.
    if std::env::var_os(crate::app::TEST_ENV).is_none() {
        say(&format!(
            "FAIL the benchmarks run only with {}=1",
            crate::app::TEST_ENV
        ));
        return;
    }
    glib::spawn_future_local(async move {
        let code = if let Some(p) = typing {
            typing_bench(p).await
        } else if let Some(p) = open {
            open_bench(p).await
        } else if let Some(p) = replace {
            replace_bench(p).await
        } else if let Some(i) = show {
            show_bench(&i).await
        } else {
            Ok(())
        };
        if let Err(e) = &code {
            say(&format!("FAIL {e}"));
        }
        say("done");
        std::process::exit(i32::from(code.is_err()));
    });
}

fn say(msg: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "LMTE-BENCH {msg}");
    let _ = out.flush();
}

async fn sleep(d: Duration) {
    glib::timeout_future(d).await;
}

async fn sleep_until(t: Instant) {
    let now = Instant::now();
    if t > now {
        glib::timeout_future(t - now).await;
    }
}

async fn first_window() -> Result<Rc<Window>, String> {
    let start = Instant::now();
    loop {
        if let Some(w) = shell().windows().first() {
            return Ok(w.clone());
        }
        if start.elapsed() > Duration::from_secs(20) {
            return Err("no window appeared".into());
        }
        sleep(Duration::from_millis(10)).await;
    }
}

/// Records every frame of `w` (`after-paint`), and the frames that drew
/// (`paint`). GtkTextView runs a second frame after each keystroke that only
/// lays out (its line validation after the paint), so frames are about twice
/// the keystrokes while only the keystrokes paint.
fn record_paints(w: &Window) -> Result<(), String> {
    let clock = w.win.frame_clock().ok_or("the window has no frame clock")?;
    clock.connect_after_paint(|_| {
        let now = Instant::now();
        PAINTS.with(|p| p.borrow_mut().push(now));
    });
    clock.connect_paint(|_| {
        let now = Instant::now();
        PAINTED.with(|p| p.borrow_mut().push(now));
    });
    Ok(())
}

/// The first frame painted after `t`.
fn paint_after(t: Instant) -> Option<Instant> {
    PAINTS.with(|p| {
        let p = p.borrow();
        let i = p.partition_point(|x| *x <= t);
        p.get(i).copied()
    })
}

/// The last frame painted at or before `t`.
fn paint_before(t: Instant) -> Option<Instant> {
    PAINTS.with(|p| {
        let p = p.borrow();
        let i = p.partition_point(|x| *x <= t);
        i.checked_sub(1).map(|i| p[i])
    })
}

async fn wait_paint_after(t: Instant, limit: Duration) -> Option<Instant> {
    let end = Instant::now() + limit;
    loop {
        if let Some(p) = paint_after(t) {
            return Some(p);
        }
        if Instant::now() > end {
            return None;
        }
        sleep(Duration::from_millis(1)).await;
    }
}

async fn wait_settled(tab: &Tab, limit: Duration) -> Option<Instant> {
    let end = Instant::now() + limit;
    loop {
        if tab.view().formatting_settled() {
            return Some(Instant::now());
        }
        if Instant::now() > end {
            return None;
        }
        sleep(Duration::from_millis(1)).await;
    }
}

async fn open(w: &Rc<Window>, path: PathBuf) -> Result<Rc<Tab>, String> {
    let shown = path.display().to_string();
    // Without the long-line question: the benchmark measures the cost.
    crate::files::open_paths(w.clone(), vec![path], crate::files::LongLines::Open)
        .await
        .ok_or_else(|| format!("cannot open {shown}"))
}

/// One keystroke the way GtkTextView commits typed text (as the self-test's
/// `type` does): delete the selection, insert interactively at the caret,
/// one user action, keep the caret on screen. Returns (start, end).
fn keystroke(tab: &Tab, ch: &str) -> (Instant, Instant) {
    let v = tab.view();
    let b = v.buffer();
    let t0 = Instant::now();
    let editable = v.is_editable();
    b.begin_user_action();
    b.delete_selection(true, editable);
    b.insert_interactive_at_cursor(ch, editable);
    b.end_user_action();
    v.scroll_mark_onscreen(&b.get_insert());
    (t0, Instant::now())
}

fn place(tab: &Tab, offset: usize) {
    let b = tab.view().buffer();
    let it = b.iter_at_offset(offset as i32);
    b.place_cursor(&it);
    tab.view()
        .scroll_to_mark(&b.get_insert(), 0.0, true, 0.0, 0.4);
}

/// Waits (at most `limit`) until the view paints for nothing but typing:
///
/// - GTK has laid out every line. Its line validation runs at HIGH_IDLE + 25,
///   so a default-priority idle runs only once it has finished. Until then
///   it repaints at every vblank, and a scroll to the place used heights it
///   had not measured (lines not laid out count 0 px): the caret ended up
///   300-400 kpx away and the first keystroke scrolled there, animated.
/// - The place is scrolled to again, with every height known.
/// - The scrollbars have stopped animating. After every scroll
///   GtkScrolledWindow fades its overlay scrollbars in (0.5 s), holds them
///   (2 s) and fades them out (0.9 s), painting at every vblank while it
///   fades; typing 300 ms after the scroll had each keystroke wait for the
///   next vblank.
async fn wait_view_quiet(tab: &Tab, offset: usize, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    let laid_out = Rc::new(std::cell::Cell::new(false));
    let l = laid_out.clone();
    glib::idle_add_local_once(move || l.set(true));
    while !laid_out.get() {
        if Instant::now() > end {
            return false;
        }
        sleep(Duration::from_millis(5)).await;
    }
    place(tab, offset);
    sleep(Duration::from_millis(100)).await;
    loop {
        let s = tab.scroller();
        let quiet = [s.vscrollbar(), s.hscrollbar()]
            .iter()
            .all(|b| scrollbar_quiet(b.has_css_class("overlay-indicator"), b.opacity()));
        if quiet {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        sleep(Duration::from_millis(20)).await;
    }
}

/// A scrollbar that paints no frames by itself: a classic one (overlay
/// scrolling off), or an overlay indicator that has faded out.
fn scrollbar_quiet(overlay_indicator: bool, opacity: f64) -> bool {
    !overlay_indicator || opacity <= 0.0
}

/// Percentiles of durations in milliseconds: (p50, p95, max, n).
fn stats(v: &[f64]) -> (f64, f64, f64, usize) {
    if v.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN, 0);
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let pick = |q: f64| {
        // Nearest rank.
        let rank = (q * s.len() as f64).ceil() as usize;
        s[rank.clamp(1, s.len()) - 1]
    };
    (pick(0.50), pick(0.95), s[s.len() - 1], s.len())
}

fn stat_line(name: &str, v: &[f64]) -> String {
    let (p50, p95, max, n) = stats(v);
    format!("{name} p50={p50:.2} p95={p95:.2} max={max:.2} n={n}")
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Where the typing benchmark types, as character offsets.
#[derive(Debug, Clone, PartialEq)]
pub struct Places {
    pub top: usize,
    pub middle: usize,
    pub table: usize,
    pub code: usize,
}

fn is_plain_paragraph(line: &str) -> bool {
    let t = line.trim_start();
    t.len() > 20
        && !t.starts_with(['#', '-', '*', '+', '|', '`', '>', '~', '['])
        && !t.chars().next().is_some_and(|c| c.is_ascii_digit())
        && !line.starts_with("    ")
}

/// Finds the four places in `text`: the end of the first plain paragraph
/// line, the end of the first plain paragraph line after the middle, inside
/// the first cell of the first table body row after the middle, and the end
/// of the first line of the first fenced code block after the middle.
pub fn find_places(text: &str) -> Option<Places> {
    // (char offset of line start, line) for every line, and whether the
    // line lies inside a fenced code block (fences included), so a code line
    // that reads like prose is not taken for a paragraph.
    let mut lines = Vec::new();
    let mut fenced = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut off = 0usize;
    for l in text.split_inclusive('\n') {
        let body = l.trim_end_matches(['\n', '\r']);
        let t = body.trim_start();
        let run = |c: char| t.chars().take_while(|&x| x == c).count();
        let opener = ['`', '~']
            .into_iter()
            .map(|c| (c, run(c)))
            .find(|&(_, n)| n >= 3);
        let inside = match (fence, opener) {
            (None, Some(o)) => {
                fence = Some(o);
                true
            }
            (Some((c, n)), Some((c2, n2))) if c == c2 && n2 >= n && t.trim_end().len() == n2 => {
                fence = None;
                true
            }
            (Some(_), _) => true,
            (None, None) => false,
        };
        lines.push((off, body));
        fenced.push(inside);
        off += l.chars().count();
    }
    let plain = |i: usize| !fenced[i] && is_plain_paragraph(lines[i].1);
    let total = off;
    let end_of = |(o, l): &(usize, &str)| o + l.chars().count();
    let top = (0..lines.len())
        .find(|&i| plain(i))
        .map(|i| end_of(&lines[i]))?;
    let mid_i = lines.partition_point(|(o, _)| *o < total / 2);
    let after = &lines[mid_i..];
    let middle = (mid_i..lines.len())
        .find(|&i| plain(i))
        .map(|i| end_of(&lines[i]))?;
    let mut table = None;
    for w in after.windows(3) {
        let is_row = |l: &str| l.trim_start().starts_with('|') && l.matches('|').count() >= 3;
        let is_delim = |l: &str| is_row(l) && l.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
        if is_row(w[0].1) && is_delim(w[1].1) && is_row(w[2].1) && !is_delim(w[2].1) {
            // Inside the first body cell, after its first two characters.
            let (o, l) = w[2];
            let bar = l.find('|')?;
            let cell: &str = &l[bar + 1..];
            let lead = cell.len() - cell.trim_start().len();
            let chars_before = l[..bar + 1 + lead].chars().count();
            table = Some(o + chars_before + 2.min(cell.trim().chars().count()));
            break;
        }
    }
    let mut code = None;
    for w in after.windows(2) {
        let t = w[0].1.trim_start();
        if (t.starts_with("```") || t.starts_with("~~~")) && !w[1].1.trim_start().starts_with("```")
        {
            code = Some(end_of(&w[1]));
            break;
        }
    }
    Some(Places {
        top,
        middle,
        table: table?,
        code: code?,
    })
}

/// The places of `LMTE_BENCH_OFFSETS`: comma-separated character offsets into
/// `text`, as (`at-<offset>`, offset) from the bottom up, each once. An
/// offset GTK would move (past the end, inside a CR LF pair) is an error.
fn parse_offsets(spec: &str, text: &str) -> Result<Vec<(String, usize)>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut offsets = Vec::new();
    for word in spec.split(',') {
        let word = word.trim();
        let o: usize = word
            .parse()
            .map_err(|_| format!("{OFFSETS_ENV}: {word:?} is not a character offset"))?;
        if o > chars.len() {
            return Err(format!(
                "{OFFSETS_ENV}: {o} is past the end ({} characters)",
                chars.len()
            ));
        }
        if o > 0 && chars[o - 1] == '\r' && chars.get(o) == Some(&'\n') {
            return Err(format!("{OFFSETS_ENV}: {o} is inside a CR LF pair"));
        }
        offsets.push(o);
    }
    offsets.sort_unstable_by_key(|o| std::cmp::Reverse(*o));
    offsets.dedup();
    Ok(offsets
        .into_iter()
        .map(|o| (format!("at-{o}"), o))
        .collect())
}

/// Seeded xorshift64* for the keystroke jitter.
struct Jitter(u64);

impl Jitter {
    fn new(seed: u64) -> Self {
        Jitter(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// A duration in `[0, max)`.
    fn below(&mut self, max: Duration) -> Duration {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        max.mul_f64(r as f64 / (1u64 << 53) as f64)
    }
}

fn env_count(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

struct Key {
    t0: Instant,
    t1: Instant,
    /// Edit sequence number right after the keystroke.
    seq: u64,
    /// Longest LMTE dispatch until the next keystroke (or the end).
    slice: Option<(&'static str, Duration)>,
    /// Queued status-bar refreshes until the next keystroke (or the end).
    status: Duration,
}

impl Key {
    /// Takes what LMTE did since this keystroke.
    fn finish(&mut self) {
        self.status = take_status();
        self.slice = lmte_view::bench::take_longest();
        if self.status > self.slice.map_or(Duration::ZERO, |(_, d)| d) {
            self.slice = Some(("status bar", self.status));
        }
    }
}

async fn typing_bench(path: PathBuf) -> Result<(), String> {
    lmte_view::bench::set_enabled(true);
    let w = first_window().await?;
    record_paints(&w)?;
    let t_open = Instant::now();
    let tab = open(&w, path).await?;
    if tab.view().mode() != lmte_view::ViewMode::Formatted {
        return Err(format!("the file opened in {:?} view", tab.view().mode()));
    }
    let settled = wait_settled(&tab, Duration::from_secs(60))
        .await
        .ok_or("the view never settled after opening")?;
    say(&format!(
        "opened chars={} settled_ms={:.1} renderer={} window={}x{} view={}x{}",
        tab.view().buffer().char_count(),
        ms(settled - t_open),
        crate::trace::renderer_name(w.win.upcast_ref()),
        w.win.width(),
        w.win.height(),
        tab.view().width(),
        tab.view().height()
    ));
    let text = tab.view().text();
    let keys = env_count(KEYS_ENV, 300);
    let settle_keys = env_count(SETTLE_KEYS_ENV, 20);
    let jitter = env_count(JITTER_ENV, 1) != 0;
    // Places in text order from the bottom up, so typing at one place does
    // not move the offsets of the places still to come.
    let order = match std::env::var(OFFSETS_ENV) {
        Ok(spec) => parse_offsets(&spec, &text)?,
        Err(std::env::VarError::NotPresent) => {
            let p = find_places(&text).ok_or("no paragraph, table or code block to type in")?;
            let mut order = vec![
                ("top".to_string(), p.top),
                ("middle".to_string(), p.middle),
                ("table".to_string(), p.table),
                ("code".to_string(), p.code),
            ];
            order.sort_by_key(|(_, o)| std::cmp::Reverse(*o));
            order
        }
        Err(e) => return Err(format!("{OFFSETS_ENV}: {e}")),
    };
    let mut all: [Vec<f64>; 7] = Default::default();
    let mut slice_names: std::collections::BTreeMap<&'static str, usize> = Default::default();
    for (name, offset) in order {
        place(&tab, offset);
        sleep(Duration::from_millis(300)).await;
        wait_settled(&tab, Duration::from_secs(20))
            .await
            .ok_or_else(|| format!("{name}: not settled before typing"))?;
        if !wait_view_quiet(&tab, offset, Duration::from_secs(15)).await {
            say(&format!("{name}: the view still animated after 15 s"));
        }
        lmte_view::bench::take_longest();
        take_status();
        lmte_view::bench::take_formatted();
        lmte_view::bench::take_phase_report();
        let view_id = tab.view().view_id();
        let mut log: Vec<Key> = Vec::with_capacity(keys);
        let start = Instant::now() + Duration::from_millis(20);
        let mut rng = Jitter::new(offset as u64);
        for i in 0..keys {
            let shift = if jitter {
                rng.below(KEY_JITTER)
            } else {
                Duration::ZERO
            };
            sleep_until(start + KEY_INTERVAL * i as u32 + shift).await;
            if let Some(prev) = log.last_mut() {
                prev.finish();
            }
            let ch = &TEXT[i % TEXT.len()..][..1];
            let (t0, t1) = keystroke(&tab, ch);
            log.push(Key {
                t0,
                t1,
                seq: tab.view().edit_seq(),
                slice: None,
                status: Duration::ZERO,
            });
        }
        let last = log.last().map(|k| k.t0).unwrap_or_else(Instant::now);
        let settled = wait_settled(&tab, Duration::from_secs(30)).await;
        if let Some(prev) = log.last_mut() {
            prev.finish();
        }
        wait_paint_after(last, Duration::from_secs(2)).await;
        let formatted: Vec<_> = lmte_view::bench::take_formatted()
            .into_iter()
            .filter(|f| f.view == view_id)
            .collect();
        let mut frame = Vec::new();
        let mut key = Vec::new();
        let mut status = Vec::new();
        let mut key_status = Vec::new();
        let mut slice = Vec::new();
        let mut fmt = Vec::new();
        let mut unformatted = 0;
        for k in &log {
            if let Some(p) = paint_after(k.t1) {
                frame.push(ms(p - k.t0));
            }
            key.push(ms(k.t1 - k.t0));
            status.push(ms(k.status));
            key_status.push(ms(k.t1 - k.t0 + k.status));
            if let Some((n, d)) = k.slice {
                slice.push(ms(d));
                if d > Duration::from_millis(4) {
                    *slice_names.entry(n).or_default() += 1;
                }
            } else {
                slice.push(0.0);
            }
            match formatted.iter().find(|f| f.seq >= k.seq && f.at >= k.t0) {
                Some(f) => fmt.push(ms(f.at - k.t0)),
                None => unformatted += 1,
            }
        }
        say(&format!(
            "typing place={name} offset={offset} keys={keys} jitter_ms={:.1}",
            if jitter { ms(KEY_JITTER) } else { 0.0 }
        ));
        say(&format!("  {}", stat_line("frame_ms", &frame)));
        {
            // Frames during the burst and how many of them drew; the
            // keystrokes that took over 8 ms to their frame; and how many of
            // those came less than one frame interval after the last frame
            // (a frame was in flight, so the keystroke waited for the frame
            // clock, not for work).
            let first = log.first().map_or(last, |k| k.t0);
            let in_burst = |v: &RefCell<Vec<Instant>>| {
                v.borrow()
                    .iter()
                    .filter(|x| **x >= first && **x <= last)
                    .count()
            };
            let paints = PAINTS.with(in_burst);
            let painted = PAINTED.with(in_burst);
            let frame_iv = Duration::from_micros(16_700);
            let (mut slow, mut busy) = (0, 0);
            for k in &log {
                if paint_after(k.t1).is_some_and(|p| p - k.t0 > Duration::from_millis(8)) {
                    slow += 1;
                    if paint_before(k.t0).is_some_and(|p| k.t0 - p < frame_iv) {
                        busy += 1;
                    }
                }
            }
            say(&format!(
                "  paints={paints} painted={painted} slow_frames={slow} slow_after_a_recent_paint={busy}"
            ));
        }
        say(&format!("  {}", stat_line("key_ms", &key)));
        say(&format!("  {}", stat_line("status_ms", &status)));
        say(&format!("  {}", stat_line("key_status_ms", &key_status)));
        say(&format!("  {}", stat_line("slice_ms", &slice)));
        say(&format!(
            "  {} unformatted={unformatted}",
            stat_line("fmt_ms", &fmt)
        ));
        say(&format!(
            "  burst_settle_ms={}",
            settled.map_or("never".into(), |s| format!("{:.1}", ms(s - last)))
        ));
        let burst = [&frame, &key, &status, &key_status, &slice, &fmt];
        for (dst, src) in all.iter_mut().zip(burst) {
            dst.extend_from_slice(src);
        }
        if std::env::var_os("LMTE_BENCH_PHASES").is_some() {
            for line in lmte_view::bench::take_phase_report().lines() {
                say(&format!("  phase {}", line.trim()));
            }
        }

        // Single keystrokes, each after the view settled.
        let mut settle = Vec::new();
        let mut single_frame = Vec::new();
        let mut timeline = String::new();
        for i in 0..settle_keys {
            sleep(Duration::from_millis(150)).await;
            wait_settled(&tab, Duration::from_secs(20))
                .await
                .ok_or_else(|| format!("{name}: not settled before key {i}"))?;
            lmte_view::bench::take_timeline();
            let (t0, t1) = keystroke(&tab, &TEXT[i % TEXT.len()..][..1]);
            let done = wait_settled(&tab, Duration::from_secs(20))
                .await
                .ok_or_else(|| format!("{name}: key {i} never settled"))?;
            settle.push(ms(done - t0));
            if let Some(p) = wait_paint_after(t1, Duration::from_secs(1)).await {
                single_frame.push(ms(p - t0));
            }
            if i + 1 == settle_keys {
                // The last one's timeline: when each LMTE dispatch ran.
                for (n, at, d) in lmte_view::bench::take_timeline() {
                    if at >= t0 && at <= done {
                        let _ = write!(timeline, "{n}@{:.1}+{:.1} ", ms(at - t0), ms(d));
                    }
                }
                let _ = write!(timeline, "settled@{:.1}", ms(done - t0));
            }
        }
        all[6].extend_from_slice(&settle);
        say(&format!("  {}", stat_line("settle_ms", &settle)));
        say(&format!(
            "  {}",
            stat_line("single_frame_ms", &single_frame)
        ));
        say(&format!("  last_settle_timeline {timeline}"));
    }
    say("typing place=all");
    let names = [
        "frame_ms",
        "key_ms",
        "status_ms",
        "key_status_ms",
        "slice_ms",
        "fmt_ms",
        "settle_ms",
    ];
    for (name, v) in names.iter().zip(&all) {
        say(&format!("  {}", stat_line(name, v)));
    }
    let mut names = String::new();
    for (n, c) in &slice_names {
        let _ = write!(names, "{n}:{c} ");
    }
    say(&format!("  slices_over_4ms_by_kind {}", names.trim_end()));
    Ok(())
}

/// CPU time this thread has used, in ms: on a loaded machine it says more
/// than the wall clock. 0 when the kernel does not report it.
fn thread_cpu_ms() -> f64 {
    // The kernel brings the figure up to date when it schedules; without
    // this it can be one tick (1 ms) behind.
    std::thread::yield_now();
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split(' ').next()?.parse::<f64>().ok())
        .map_or(0.0, |ns| ns / 1e6)
}

async fn replace_bench(path: PathBuf) -> Result<(), String> {
    let w = first_window().await?;
    record_paints(&w)?;
    let tab = open(&w, path).await?;
    let limit = Duration::from_secs(60);
    let settled = || async {
        wait_settled(&tab, limit)
            .await
            .ok_or("the view never settled")
    };
    settled().await?;
    w.open_replace("to", "tu");
    // Looked up each time: Replace All can start a new context, and an old
    // one kept alive here would go on scanning every edit.
    let count = || {
        tab.existing_search_context()
            .map_or(-1, |ctx| ctx.occurrences_count())
    };
    // GtkSourceView counts the matches in idles after every edit; a Replace
    // All that starts before it has finished is a different measurement
    // (`LMTE_BENCH_UNCOUNTED=1`: it follows the undo at once).
    let wait_count = std::env::var_os("LMTE_BENCH_UNCOUNTED").is_none();
    let counted = || async {
        let start = Instant::now();
        while count() < 0 {
            if start.elapsed() > limit {
                return Err("the matches were never counted");
            }
            sleep(Duration::from_millis(10)).await;
        }
        Ok(ms(start.elapsed()))
    };
    counted().await?;
    let matches = count();
    let before = tab.view().text();
    for round in 1..=env_count(ROUNDS_ENV, 3) {
        for (name, undo) in [("replace", false), ("undo", true)] {
            let at_once = !undo && !wait_count;
            let count_ms = if !at_once {
                sleep(Duration::from_secs(1)).await;
                settled().await?;
                counted().await?
            } else {
                0.0
            };
            let (t0, cpu0) = (Instant::now(), thread_cpu_ms());
            if undo {
                // As Ctrl+Z with the caret in the text.
                tab.focus_text();
                let _ = WidgetExt::activate_action(&w.win, "win.undo", None);
            } else {
                w.replace_all();
            }
            let (t1, cpu1) = (Instant::now(), thread_cpu_ms());
            let frame = wait_paint_after(t1, limit).await.ok_or("no frame")?;
            let done = if !undo || wait_count {
                settled().await?
            } else {
                frame
            };
            say(&format!(
                "{name} round={round} matches={matches} counted_after_ms={count_ms:.0} call_ms={:.1} call_cpu_ms={:.1} first_paint_ms={:.1} settled_ms={:.1}",
                ms(t1 - t0),
                cpu1 - cpu0,
                ms(frame - t0),
                ms(done - t0)
            ));
        }
        if tab.view().text() != before {
            return Err("the undo did not restore the text".into());
        }
    }
    Ok(())
}

async fn show_bench(index: &str) -> Result<(), String> {
    lmte_view::bench::set_enabled(true);
    let w = first_window().await?;
    record_paints(&w)?;
    sleep(Duration::from_secs(2)).await;
    let tab = index
        .parse::<usize>()
        .ok()
        .and_then(|i| w.tabs().get(i).cloned())
        .filter(|t| t.is_pending())
        .ok_or_else(|| format!("{SHOW_ENV}: tab {index:?} is not a restored tab not shown yet"))?;
    let beats: Rc<RefCell<Vec<Instant>>> = Rc::default();
    let b = beats.clone();
    let heartbeat = glib::timeout_add_local(Duration::from_millis(5), move || {
        b.borrow_mut().push(Instant::now());
        glib::ControlFlow::Continue
    });
    sleep(Duration::from_millis(50)).await;
    let (t0, cpu0) = (Instant::now(), thread_cpu_ms());
    tab.prepare_shown();
    let (read, cpu1) = (Instant::now(), thread_cpu_ms());
    tab.view();
    let built = Instant::now();
    w.activate_tab(&tab);
    let active = Instant::now();
    let first = wait_paint_after(active, Duration::from_secs(30))
        .await
        .ok_or("no frame after showing the tab")?;
    let settled = if tab.view().mode() == lmte_view::ViewMode::Formatted {
        wait_settled(&tab, Duration::from_secs(60)).await
    } else {
        None
    };
    sleep(Duration::from_secs(2)).await;
    heartbeat.remove();
    say(&format!(
        "show tab={index} chars={} read_ms={:.2} read_cpu_ms={:.2} build_ms={:.1} activate_ms={:.1} first_paint_ms={:.1} settled_ms={} longest_stall_ms={:.1}",
        tab.view().buffer().char_count(),
        ms(read - t0),
        cpu1 - cpu0,
        ms(built - read),
        ms(active - built),
        ms(first - t0),
        settled.map_or("-".into(), |s| format!("{:.1}", ms(s - t0))),
        ms(longest_gap(&beats.borrow(), t0)),
    ));
    Ok(())
}

async fn open_bench(path: PathBuf) -> Result<(), String> {
    lmte_view::bench::set_enabled(true);
    let w = first_window().await?;
    record_paints(&w)?;
    // Let the empty window settle first.
    sleep(Duration::from_millis(500)).await;
    // Main-thread heartbeat: the longest gap between ticks is the longest
    // stall anything on the main thread caused.
    let beats: Rc<RefCell<Vec<Instant>>> = Rc::default();
    let b = beats.clone();
    let heartbeat = glib::timeout_add_local(Duration::from_millis(5), move || {
        b.borrow_mut().push(Instant::now());
        glib::ControlFlow::Continue
    });
    let c0 = thread_cpu_ms();
    let t0 = Instant::now();
    lmte_view::bench::take_timeline();
    let tab = open(&w, path).await?;
    let shown = Instant::now();
    // When what is on screen had its tags, and its colours and pads too.
    type At = Rc<std::cell::Cell<Option<(Instant, f64)>>>;
    let (tagged, formatted): (At, At) = Default::default();
    {
        let (tab, tagged, formatted) = (tab.clone(), tagged.clone(), formatted.clone());
        glib::timeout_add_local(Duration::from_millis(1), move || {
            let (tags, all) = tab.view().visible_progress();
            let now = Instant::now();
            if tags && tagged.get().is_none() {
                tagged.set(Some((now, thread_cpu_ms() - c0)));
            }
            if all {
                formatted.set(Some((now, thread_cpu_ms() - c0)));
            }
            if all || now - t0 > Duration::from_secs(60) {
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
    let first = wait_paint_after(shown, Duration::from_secs(30))
        .await
        .ok_or("no frame after opening")?;
    let first_cpu = thread_cpu_ms() - c0;
    let mode = tab.view().mode();
    let settled = if mode == lmte_view::ViewMode::Formatted {
        wait_settled(&tab, Duration::from_secs(60)).await
    } else {
        None
    };
    let settled_cpu = thread_cpu_ms() - c0;
    let work = lmte_view::bench::take_timeline();
    // Some time for GTK's background line validation after the paint.
    sleep(Duration::from_secs(2)).await;
    let stall = {
        let b = beats.borrow();
        let mut longest = Duration::ZERO;
        let mut prev = t0;
        for x in b.iter().filter(|x| **x >= t0) {
            longest = longest.max(*x - prev);
            prev = *x;
        }
        longest
    };
    let at = |x: &At| {
        x.get()
            .map_or("-".into(), |s| format!("{:.1}", ms(s.0 - t0)))
    };
    let at_cpu = |x: &At| x.get().map_or("-".into(), |s| format!("{:.1}", s.1));
    say(&format!(
        "open chars={} lines={} mode={mode:?} forced={:?} load_ms={:.1} first_paint_ms={:.1} visible_tagged_ms={} visible_formatted_ms={} settled_ms={} longest_stall_ms={:.1} renderer={}",
        tab.view().buffer().char_count(),
        tab.view().buffer().line_count(),
        tab.view().forced(),
        ms(shown - t0),
        ms(first - t0),
        at(&tagged),
        at(&formatted),
        settled.map_or("-".into(), |s| format!("{:.1}", ms(s - t0))),
        ms(stall),
        crate::trace::renderer_name(w.win.upcast_ref())
    ));
    say(&format!(
        "open_cpu first_paint_ms={first_cpu:.1} visible_tagged_ms={} visible_formatted_ms={} settled_ms={}",
        at_cpu(&tagged),
        at_cpu(&formatted),
        settled.map_or("-".into(), |_| format!("{settled_cpu:.1}"))
    ));
    let mut line = String::new();
    for kind in ["slices", "near post", "post"] {
        let v: Vec<f64> = (work.iter().filter(|w| w.0 == kind))
            .map(|w| ms(w.2))
            .collect();
        let over = v.iter().filter(|d| **d > 8.5).count();
        let _ = write!(line, " {} over_8_5={over}", stat_line(kind, &v));
    }
    say(&format!("open_work{line}"));
    // Jumps: middle and end of the document.
    let adj = tab.scroller().vadjustment();
    for (name, frac) in [("middle", 0.5), ("end", 1.0)] {
        beats.borrow_mut().clear();
        let t = Instant::now();
        adj.set_value((adj.upper() - adj.page_size()) * frac);
        let p = wait_paint_after(t, Duration::from_secs(10)).await;
        sleep(Duration::from_millis(500)).await;
        let stall = longest_gap(&beats.borrow(), t);
        say(&format!(
            "jump to={name} frame_ms={} longest_stall_ms={:.1}",
            p.map_or("none".into(), |p| format!("{:.1}", ms(p - t))),
            ms(stall)
        ));
    }
    // Smooth scrolling: 40 px per frame for 2 s from the top, through the
    // view's frame clock (as kinetic scrolling does). Frame intervals over
    // 25 ms are dropped frames at 60 Hz.
    adj.set_value(0.0);
    sleep(Duration::from_millis(500)).await;
    let (intervals, ticks) = smooth_scroll(&tab, 40.0, Duration::from_secs(2)).await;
    let dropped = intervals.iter().filter(|&&d| d > 25.0).count();
    say(&format!(
        "scroll {} frames={ticks} dropped={dropped}",
        stat_line("interval_ms", &intervals)
    ));
    // Typing at the top.
    place(&tab, 0);
    sleep(Duration::from_millis(500)).await;
    beats.borrow_mut().clear();
    let mut frames = Vec::new();
    let mut keys = Vec::new();
    let start = Instant::now();
    for i in 0..30u32 {
        sleep_until(start + KEY_INTERVAL * i).await;
        let (k0, k1) = keystroke(&tab, "x");
        keys.push(ms(k1 - k0));
        if let Some(p) = wait_paint_after(k1, Duration::from_millis(30)).await {
            frames.push(ms(p - k0));
        }
    }
    sleep(Duration::from_millis(300)).await;
    let stall = longest_gap(&beats.borrow(), start);
    heartbeat.remove();
    say(&format!(
        "type {} {} longest_stall_ms={:.1}",
        stat_line("frame_ms", &frames),
        stat_line("key_ms", &keys),
        ms(stall)
    ));
    Ok(())
}

/// Scrolls the tab's view by `step` pixels on every frame clock tick for
/// `length`; returns the intervals between painted frames (ms) and the tick
/// count.
async fn smooth_scroll(tab: &Tab, step: f64, length: Duration) -> (Vec<f64>, usize) {
    let adj = tab.scroller().vadjustment();
    let start = Instant::now();
    let ticks = Rc::new(std::cell::Cell::new(0usize));
    let t = ticks.clone();
    let a = adj.clone();
    let _tick = tab.view().add_tick_callback(move |_, _| {
        t.set(t.get() + 1);
        let next = (a.value() + step).min(a.upper() - a.page_size());
        a.set_value(next);
        if start.elapsed() < length {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
    sleep(length + Duration::from_millis(100)).await;
    let paints: Vec<Instant> =
        PAINTS.with(|p| p.borrow().iter().copied().filter(|x| *x >= start).collect());
    let intervals = paints.windows(2).map(|w| ms(w[1] - w[0])).collect();
    (intervals, ticks.get())
}

fn longest_gap(beats: &[Instant], from: Instant) -> Duration {
    let mut longest = Duration::ZERO;
    let mut prev = from;
    for x in beats.iter().filter(|x| **x >= from) {
        longest = longest.max(*x - prev);
        prev = *x;
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        let (p50, p95, max, n) = stats(&v);
        assert_eq!((p50, p95, max, n), (50.0, 95.0, 100.0, 100));
        let (p50, p95, max, n) = stats(&[3.0, 1.0, 2.0]);
        assert_eq!((p50, p95, max, n), (2.0, 3.0, 3.0, 3));
        assert_eq!(stats(&[7.5]).0, 7.5);
        assert!(stats(&[]).0.is_nan());
    }

    #[test]
    fn places_are_found_in_an_agent_document() {
        let chunk = "# Title\n\nSome paragraph text that is long enough.\n\n| A | B |\n|---|---|\n| cell one | two |\n\n```rust\nfn main() {}\n```\n\n";
        let text = chunk.repeat(4);
        let p = find_places(&text).expect("places");
        let line_end = |needle: &str, from: usize| {
            let byte = text[from..].find(needle).unwrap() + from + needle.len();
            text[..byte].chars().count()
        };
        assert_eq!(p.top, line_end("long enough.", 0));
        let half = text.len() / 2;
        assert!(p.middle > text[..half].chars().count());
        assert_eq!(p.middle, line_end("long enough.", half));
        // Two characters into "cell one".
        let cell = text[half..].find("| cell one").unwrap() + half + 2;
        assert_eq!(p.table, text[..cell].chars().count() + 2);
        assert_eq!(&text[cell..cell + 2], "ce");
        assert_eq!(p.code, line_end("fn main() {}", half));
    }

    #[test]
    fn places_count_characters_not_bytes() {
        let chunk = "Ünïcödé paragraph with plenty of letters.\n\n| é | b |\n|---|---|\n| ññ x | y |\n\n~~~\nlet é = 1;\n~~~\n";
        let text = chunk.repeat(3);
        let p = find_places(&text).unwrap();
        let chars: Vec<char> = text.chars().collect();
        assert_eq!(chars[p.top - 1], '.');
        assert_eq!(chars[p.table - 2..p.table].iter().collect::<String>(), "ññ");
        assert_eq!(chars[p.code - 1], ';');
    }

    /// A line inside a fenced code block is never a paragraph place, even
    /// when it reads like prose (the 1 MB fixture's middle place was the
    /// `export SERVICE=billing` line of a bash block).
    #[test]
    fn code_lines_are_not_paragraph_places() {
        let head = "Opening paragraph that is long enough here.\n\n";
        let code = "```bash\nexport SERVICE=billing and some more words\n```\n\n";
        let tail =
            "Real paragraph after the code, long enough.\n\n| A | B |\n|---|---|\n| one | two |\n";
        // Short lines (no paragraph) up to past the middle, then the code.
        let text = format!("{head}{}{code}{tail}", "x\n".repeat(200));
        let p = find_places(&text).expect("places");
        let byte = text.find("long enough.\n\n|").unwrap() + "long enough.".len();
        assert_eq!(p.middle, text[..byte].chars().count());
        // The code place is still the first code line after the middle.
        let byte = text.find("more words").unwrap() + "more words".len();
        assert_eq!(p.code, text[..byte].chars().count());
    }

    #[test]
    fn only_a_faded_out_overlay_scrollbar_is_quiet() {
        // A classic scrollbar never animates.
        assert!(scrollbar_quiet(false, 1.0));
        // An overlay indicator is quiet only once it has faded out.
        assert!(scrollbar_quiet(true, 0.0));
        assert!(!scrollbar_quiet(true, 0.02));
        assert!(!scrollbar_quiet(true, 1.0));
    }

    #[test]
    fn keystroke_jitter_stays_inside_one_frame() {
        let mut j = Jitter::new(7);
        let v: Vec<Duration> = (0..2000).map(|_| j.below(KEY_JITTER)).collect();
        assert!(v.iter().all(|d| *d < KEY_JITTER));
        // Spread over the frame: every quarter of it is hit.
        for q in 0..4 {
            let lo = KEY_JITTER.mul_f64(f64::from(q) / 4.0);
            let hi = KEY_JITTER.mul_f64(f64::from(q + 1) / 4.0);
            assert!(
                v.iter().filter(|d| **d >= lo && **d < hi).count() > 300,
                "quarter {q}"
            );
        }
        // Keystrokes stay in order: the shift is under the key interval.
        assert!(KEY_JITTER < KEY_INTERVAL);
        let mut a = Jitter::new(3);
        let mut b = Jitter::new(3);
        assert_eq!(a.below(KEY_JITTER), b.below(KEY_JITTER), "seeded");
    }

    #[test]
    fn explicit_offsets_go_bottom_up_without_duplicates() {
        let got = parse_offsets(" 2, 9,2 ,0", "0123456789").unwrap();
        let want = [("at-9", 9), ("at-2", 2), ("at-0", 0)].map(|(n, o)| (n.to_string(), o));
        assert_eq!(got, want);
        // The end of the text is a place.
        assert_eq!(parse_offsets("10", "0123456789").unwrap()[0].1, 10);
    }

    #[test]
    fn explicit_offsets_count_characters() {
        assert_eq!(parse_offsets("3", "éüñ").unwrap()[0].1, 3);
        assert!(parse_offsets("4", "éüñ").is_err(), "6 bytes, 3 characters");
    }

    #[test]
    fn bad_offsets_are_refused() {
        for spec in ["", " ", ",", "1,,2", "x", "-1", "1.5", "11"] {
            assert!(parse_offsets(spec, "0123456789").is_err(), "{spec:?}");
        }
        // Not between a CR and its LF; before and after it is fine.
        assert!(parse_offsets("2", "a\r\nb").is_err());
        assert!(parse_offsets("1,3", "a\r\nb").is_ok());
        assert!(parse_offsets("2", "a\rb").is_ok());
    }

    #[test]
    fn no_places_without_a_table_or_code() {
        let text = "A paragraph that is long enough to count.\n".repeat(10);
        assert_eq!(find_places(&text), None);
    }
}
