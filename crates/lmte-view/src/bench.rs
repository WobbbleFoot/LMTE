//! Release-safe instrumentation for the app's environment-gated benchmarks
//! (`LMTE_BENCH_TYPING` and `LMTE_BENCH_OPEN`, see the app's `bench`
//! module). Off unless [`set_enabled`] turned it on: every hook then costs
//! one thread-local flag check.
//!
//! - [`take_longest`]: the longest main-loop dispatch of LMTE's own work
//!   (the pre-redraw fixup, the parse debounce, a parse result arriving,
//!   tag slices, post work such as code highlighting and table padding,
//!   timers) since the last call. GTK's own work in the same dispatch is not
//!   in it, except where LMTE calls into GTK (applying tags).
//! - [`take_frame_work`]: LMTE's drawing time inside GTK's frames (the
//!   `snapshot_layer` decorations) since the last call, summed.
//! - [`take_formatted`]: each time a parse result's tag work (slices and the
//!   post work after them) finished: the view, the edit sequence number of
//!   the result's snapshot ([`crate::MarkdownView::edit_seq`] counts the
//!   same way) and when.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static LONGEST: Cell<Option<(&'static str, Duration)>> = const { Cell::new(None) };
    static FRAME_WORK: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static FORMATTED: RefCell<Vec<Formatted>> = const { RefCell::new(Vec::new()) };
    static TIMELINE: RefCell<Vec<(&'static str, Instant, Duration)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// Tests: the time on a CPU of each [`dispatch`].
    static CPU: RefCell<Vec<Duration>> = const { RefCell::new(Vec::new()) };
}

/// Tests: the CPU time of each dispatch since the last call. A busy machine
/// stretches it far less than the wall-clock time.
#[cfg(test)]
pub(crate) fn take_cpu() -> Vec<Duration> {
    CPU.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// One parse result whose tag work finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Formatted {
    /// [`crate::MarkdownView::view_id`] of the view.
    pub view: u64,
    /// Edit sequence number of the parsed snapshot: the formatting shown
    /// includes every edit made before [`crate::MarkdownView::edit_seq`]
    /// returned this number.
    pub seq: u64,
    pub at: Instant,
}

/// Turns the instrumentation on or off (main thread) and clears it.
pub fn set_enabled(on: bool) {
    ON.with(|c| c.set(on));
    crate::prof::reset();
    LONGEST.with(|c| c.set(None));
    FRAME_WORK.with(|c| c.set(Duration::ZERO));
    FORMATTED.with(|c| c.borrow_mut().clear());
    TIMELINE.with(|c| c.borrow_mut().clear());
}

pub fn enabled() -> bool {
    ON.with(Cell::get)
}

/// Runs one main-loop dispatch of LMTE work, timing it when enabled.
#[inline]
pub(crate) fn dispatch<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    if !enabled() {
        return f();
    }
    #[cfg(test)]
    let cpu = crate::tests::cpu_time();
    let t = Instant::now();
    let r = f();
    note_dispatch(name, t.elapsed());
    #[cfg(test)]
    CPU.with(|c| {
        c.borrow_mut()
            .push(crate::tests::cpu_time().saturating_sub(cpu))
    });
    r
}

/// Times the rest of a scope as one dispatch (when enabled).
pub(crate) struct Timer {
    name: &'static str,
    start: Option<Instant>,
}

impl Timer {
    pub(crate) fn new(name: &'static str) -> Self {
        Self {
            name,
            start: enabled().then(Instant::now),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(t) = self.start {
            note_dispatch(self.name, t.elapsed());
        }
    }
}

/// Records a dispatch measured elsewhere.
pub(crate) fn note_dispatch(name: &'static str, d: Duration) {
    TIMELINE.with(|t| {
        let mut t = t.borrow_mut();
        if t.len() < 100_000 {
            t.push((name, Instant::now() - d, d));
        }
    });
    LONGEST.with(|c| {
        if c.get().is_none_or(|(_, m)| d > m) {
            c.set(Some((name, d)));
        }
    });
}

/// Times LMTE drawing inside a GTK frame, when enabled.
#[inline]
pub(crate) fn frame_work<R>(f: impl FnOnce() -> R) -> R {
    if !enabled() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let d = t.elapsed();
    FRAME_WORK.with(|c| c.set(c.get() + d));
    r
}

/// A parse result's tag work finished (when enabled).
pub(crate) fn note_formatted(view: u64, seq: u64) {
    if !enabled() {
        return;
    }
    FORMATTED.with(|c| {
        c.borrow_mut().push(Formatted {
            view,
            seq,
            at: Instant::now(),
        })
    });
}

/// The longest LMTE dispatch since the last call (name and duration).
pub fn take_longest() -> Option<(&'static str, Duration)> {
    LONGEST.with(|c| c.take())
}

/// LMTE drawing time inside GTK frames since the last call.
pub fn take_frame_work() -> Duration {
    FRAME_WORK.with(|c| c.replace(Duration::ZERO))
}

/// Per-phase totals of the pipeline (`name total calls max`, one line per
/// phase) since the last call; resets them.
pub fn take_phase_report() -> String {
    let r = crate::prof::report();
    crate::prof::reset();
    r
}

/// Every LMTE dispatch since the last call: (name, start, duration), in
/// order of their end. The worker's parse is in it too, as `parse(worker)`
/// and `extra(worker)` (they ran off the main thread).
pub fn take_timeline() -> Vec<(&'static str, Instant, Duration)> {
    TIMELINE.with(|t| std::mem::take(&mut *t.borrow_mut()))
}

/// Notes the worker's timings when its result arrives: (started, parsed,
/// finished). The parse and the rest (link classification, line layout) go
/// into the timeline as `parse(worker)` and `extra(worker)`.
pub(crate) fn note_worker(times: (Instant, Instant, Instant)) {
    if !enabled() {
        return;
    }
    let (a, b, c) = times;
    TIMELINE.with(|t| {
        let mut t = t.borrow_mut();
        if t.len() < 100_000 {
            t.push(("parse(worker)", a, b - a));
            t.push(("extra(worker)", b, c - b));
        }
    });
}

/// Results whose tag work finished since the last call, oldest first.
pub fn take_formatted() -> Vec<Formatted> {
    FORMATTED.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_records_nothing_and_on_keeps_the_longest() {
        set_enabled(false);
        dispatch("a", || std::thread::sleep(Duration::from_millis(2)));
        note_formatted(1, 5);
        assert_eq!(take_longest(), None);
        assert!(take_formatted().is_empty());

        set_enabled(true);
        dispatch("short", || {});
        dispatch("long", || std::thread::sleep(Duration::from_millis(3)));
        dispatch("short", || {});
        let (name, d) = take_longest().expect("recorded");
        assert_eq!(name, "long");
        assert!(d >= Duration::from_millis(3));
        // Taking resets.
        assert_eq!(take_longest(), None);

        frame_work(|| std::thread::sleep(Duration::from_millis(1)));
        frame_work(|| std::thread::sleep(Duration::from_millis(1)));
        assert!(take_frame_work() >= Duration::from_millis(2));
        assert_eq!(take_frame_work(), Duration::ZERO);

        note_formatted(7, 3);
        note_formatted(7, 9);
        let f = take_formatted();
        assert_eq!(
            f.iter().map(|x| (x.view, x.seq)).collect::<Vec<_>>(),
            [(7, 3), (7, 9)]
        );
        assert!(f[0].at <= f[1].at);
        assert!(take_formatted().is_empty());
        set_enabled(false);
    }

    #[test]
    fn dispatch_returns_the_closure_value_either_way() {
        set_enabled(false);
        assert_eq!(dispatch("x", || 41 + 1), 42);
        set_enabled(true);
        assert_eq!(dispatch("x", || "y"), "y");
        set_enabled(false);
    }
}
