//! GTK tests. They need a display (the owner's Wayland session) and run on
//! one GTK thread through `gtk::test_synced` (GTK initialised once). Windows
//! are never presented; views are allocated by hand.

use crate::MarkdownView;
use crate::tags::TagKind;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;
use lmte_model::{CharRange, Role};
use std::time::{Duration, Instant};

mod core_bench;
mod edits;
mod frame_bench;
mod highlight;
mod interaction;
mod long_lines;
mod modes;
mod opening;
mod overlays;
mod rendering;
mod reparse;
mod review;
mod saved;

/// A fresh folder under the system temp folder, removed with everything in
/// it when dropped, also when the test panics (the folders of failed runs
/// were left in /tmp).
pub(crate) struct TempDir(std::path::PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            glib::monotonic_time()
        ));
        std::fs::create_dir_all(&p).expect("temp folder");
        TempDir(p)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn temp_dirs_are_removed_after_a_panic() {
    let mut seen = None;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let d = TempDir::new("lmte-view-guard");
        std::fs::write(d.path().join("f"), "x").unwrap();
        seen = Some(d.path().to_path_buf());
        panic!("a failing test");
    }));
    assert!(r.is_err());
    let p = seen.expect("created");
    assert!(!p.exists(), "{} was left behind", p.display());
}

/// Time this thread was on a CPU, which other processes change little.
pub(crate) fn cpu_time() -> Duration {
    // The kernel brings the figure up to date when the thread is scheduled.
    std::thread::yield_now();
    let s = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let ns = s.split(' ').next().and_then(|v| v.parse().ok());
    Duration::from_nanos(ns.unwrap_or(0))
}

/// Seeded xorshift64* generator.
pub(crate) struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.next() % den < num
    }
}

pub(crate) struct Fixture {
    pub win: gtk::Window,
    pub sw: gtk::ScrolledWindow,
    pub view: MarkdownView,
}

impl Fixture {
    pub fn new(text: &str) -> Self {
        Self::sized(text, 800, 600)
    }

    pub fn sized(text: &str, w: i32, h: i32) -> Self {
        let view = MarkdownView::new();
        let sw = gtk::ScrolledWindow::builder().child(&view).build();
        let win = gtk::Window::new();
        win.set_child(Some(&sw));
        let f = Fixture { win, sw, view };
        f.allocate(w, h);
        if !text.is_empty() {
            f.view.set_text(text);
        }
        f
    }

    pub fn allocate(&self, w: i32, h: i32) {
        let _ = self.sw.measure(gtk::Orientation::Horizontal, -1);
        let _ = self.sw.measure(gtk::Orientation::Vertical, w);
        self.sw.size_allocate(&gtk::Allocation::new(0, 0, w, h), -1);
    }

    pub fn buf(&self) -> gtk::TextBuffer {
        self.view.buffer()
    }

    pub fn imp(&self) -> &crate::imp::MarkdownView {
        self.view.imp()
    }

    pub fn text(&self) -> String {
        self.view.text()
    }

    pub fn wait_idle(&self) {
        wait_idle(&self.view, Duration::from_secs(120));
        // Let GTK lay out the changes.
        self.allocate(self.sw.width().max(800), self.sw.height().max(600));
    }

    pub fn place(&self, off: usize) {
        let b = self.buf();
        b.place_cursor(&b.iter_at_offset(off as i32));
    }

    pub fn offset_of(&self, needle: &str) -> usize {
        let t = self.text();
        let byte = t
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in text"));
        t[..byte].chars().count()
    }

    /// Ranges of an LMTE tag in the buffer, read with iter toggles.
    pub fn tag_ranges(&self, kind: TagKind) -> Vec<CharRange> {
        match self.imp().with_tags(|t| t.existing(kind)) {
            Some(tag) => tag_ranges(&self.buf(), &tag),
            None => Vec::new(),
        }
    }

    /// Every role tag's coverage, sorted by (role, start).
    pub fn buffer_roles(&self) -> Vec<(CharRange, Role)> {
        let tags = self.imp().with_tags(|t| t.all());
        let b = self.buf();
        let mut out = Vec::new();
        for (k, tag) in tags {
            if let TagKind::Role(r) = k {
                out.extend(tag_ranges(&b, &tag).into_iter().map(|x| (x, r)));
            }
        }
        out.sort_by_key(|(x, r)| (*r, x.start));
        out
    }

    pub fn model_roles(&self) -> Vec<(CharRange, Role)> {
        let mut v = self.imp().eng.borrow().model.coverage();
        v.sort_by_key(|(x, r)| (*r, x.start));
        v
    }

    fn overlay(&self, which: u8) -> Vec<CharRange> {
        let eng = self.imp().eng.borrow();
        let m = match which {
            0 => &eng.dim,
            1 => &eng.refused,
            2 => &eng.mono,
            _ => &eng.delim,
        };
        let mut v: Vec<CharRange> = m.coverage().into_iter().map(|(r, _)| r).collect();
        v.sort_by_key(|r| r.start);
        v
    }

    /// The applied-tag models equal the tags really in the buffer.
    pub fn assert_model_matches(&self, ctx: &str) {
        let bm = self.buffer_roles();
        let mm = self.model_roles();
        if bm != mm {
            let missing: Vec<_> = bm.iter().filter(|x| !mm.contains(x)).take(8).collect();
            let extra: Vec<_> = mm.iter().filter(|x| !bm.contains(x)).take(8).collect();
            panic!(
                "{ctx}: model differs from buffer.\n in buffer only: {missing:?}\n in model only: {extra:?}\n text: {:?}",
                self.text()
            );
        }
        for (i, kind) in [
            (0, TagKind::Dim),
            (1, TagKind::Refused),
            (2, TagKind::TableMono),
            (3, TagKind::DelimRow),
        ] {
            assert_eq!(
                self.tag_ranges(kind),
                self.overlay(i),
                "{ctx}: overlay {kind:?} differs from buffer"
            );
        }
    }

    /// Every LMTE tag as (name, ranges), highlight and pad tags excluded.
    /// Indent tags are named by their key, not their slot (slots depend on
    /// the order keys were first needed in).
    pub fn decoration(&self) -> Vec<(String, Vec<CharRange>)> {
        let tags = self.imp().with_tags(|t| t.all());
        let keys = self.imp().with_tags(|t| t.indent_keys());
        let b = self.buf();
        let mut out: Vec<(String, Vec<CharRange>)> = tags
            .into_iter()
            .filter(|(k, _)| !matches!(k, TagKind::Hl(_) | TagKind::Pad(_)))
            .map(|(k, t)| {
                let name = match k {
                    TagKind::Indent(slot) => keys
                        .iter()
                        .find(|(s, _)| *s == slot)
                        .map(|(_, key)| format!("lmte:indent:{key:?}"))
                        .unwrap_or_else(|| format!("lmte:indent:free:{slot}")),
                    _ => t.name().map(|n| n.to_string()).unwrap_or_default(),
                };
                (name, tag_ranges(&b, &t))
            })
            .filter(|(_, r)| !r.is_empty())
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Tags at one character.
    pub fn kinds_at(&self, off: usize) -> Vec<TagKind> {
        let b = self.buf();
        let it = b.iter_at_offset(off as i32);
        let tags = it.tags();
        self.imp()
            .with_tags(|t| tags.iter().filter_map(|x| t.kind_of(x)).collect())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.win.destroy();
    }
}

pub(crate) fn tag_ranges(b: &gtk::TextBuffer, tag: &gtk::TextTag) -> Vec<CharRange> {
    let mut out = Vec::new();
    let mut it = b.start_iter();
    let mut start = if it.has_tag(tag) { Some(0usize) } else { None };
    while it.forward_to_tag_toggle(Some(tag)) {
        let o = it.offset().max(0) as usize;
        if it.starts_tag(Some(tag)) {
            start = Some(o);
        } else if let Some(s) = start.take() {
            out.push(s..o);
        }
    }
    if let Some(s) = start {
        out.push(s..b.char_count().max(0) as usize);
    }
    out.retain(|r| r.start < r.end);
    out
}

/// Counts GLib criticals and warnings from GTK and its libraries while it
/// lives (they are still printed). LMTE must never cause one: under
/// `G_DEBUG=fatal-criticals` each would abort the app.
pub(crate) struct LogGuard {
    count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    handlers: Vec<(&'static str, glib::LogHandlerId)>,
}

impl LogGuard {
    pub fn new() -> Self {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handlers = Vec::new();
        for domain in [
            "Pango",
            "Gtk",
            "Gdk",
            "GLib",
            "GLib-GObject",
            "GtkSourceView",
        ] {
            let c = count.clone();
            let id = glib::log_set_handler(
                Some(domain),
                glib::LogLevels::LEVEL_CRITICAL | glib::LogLevels::LEVEL_WARNING,
                false,
                false,
                move |d, level, msg| {
                    c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    eprintln!("{} {level:?}: {msg}", d.unwrap_or("?"));
                },
            );
            handlers.push((domain, id));
        }
        LogGuard { count, handlers }
    }

    pub fn count(&self) -> usize {
        self.count.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        for (d, id) in self.handlers.drain(..) {
            glib::log_remove_handler(Some(d), id);
        }
    }
}

/// Runs pending main-loop work without waiting (idles at every priority,
/// timers that are due).
pub(crate) fn spin_now() {
    let c = glib::MainContext::default();
    let mut n = 0;
    while c.iteration(false) && n < 10_000 {
        n += 1;
    }
}

/// Runs the main loop for about `d`.
pub(crate) fn spin_for(d: Duration) {
    let c = glib::MainContext::default();
    let end = Instant::now() + d;
    while Instant::now() < end {
        if !c.iteration(false) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Runs `copy` and reads the clipboard back as text. A headless compositor
/// without a keyboard may take the selection back at any moment, which the read
/// reports as "no compatible format"; only then is it copied again.
pub(crate) fn copy_and_read(clip: &gtk::gdk::Clipboard, copy: impl Fn()) -> Option<String> {
    let mut last = None;
    for _ in 0..20 {
        copy();
        match glib::MainContext::default().block_on(clip.read_text_future()) {
            Ok(text) => return text.map(|t| t.to_string()),
            Err(e) if e.matches(gtk::gio::IOErrorEnum::NotSupported) => last = Some(e),
            Err(e) => panic!("clipboard read: {e}"),
        }
        spin_for(Duration::from_millis(20));
    }
    panic!("clipboard read: {last:?}");
}

pub(crate) fn wait_idle(v: &MarkdownView, limit: Duration) {
    let c = glib::MainContext::default();
    let end = Instant::now() + limit;
    let mut calm = 0;
    while Instant::now() < end {
        let busy = c.iteration(false);
        if !busy && v.imp().is_idle() {
            calm += 1;
            if calm > 3 {
                return;
            }
        } else {
            calm = 0;
        }
        if !busy {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    panic!("view did not become idle within {limit:?}");
}

/// An agent-style document exercising every construct.
pub(crate) fn sample_doc() -> String {
    r#"---
title: Plan
owner: agent
---

# LMTE plan

Some **bold**, *italic*, ~~gone~~ and `inline code` with a [link](https://example.com/a)
and a <https://example.org> autolink, a bare https://bare.example.net/x URL, and
an image ![alt text](img/pic.png). Escaped \*star\*.

## Tasks

- [ ] write the view
- [x] write the model
  - nested *item*
    - deeper item
1. first
2. second

> A quote with **bold**
> > nested quote

> [!NOTE]
> A callout body.

```rust
fn main() {
    let x = 1;
}
```

| Name | Value |
|------|------:|
| a    | 1     |
| long name | 22 |

---

Setext heading
--------------

Final paragraph with [refused](javascript:alert(1)) and [anchor](#tasks).
"#
    .to_string()
}
