//! Parse and re-tag pipeline (design doc: "Parse and re-tag pipeline").
//!
//! - Edits arm a debounce: 50 ms after the last edit, at most 60 ms after the
//!   first unprocessed one (owner decision, 2026-12-18; the design doc's cap
//!   was 150 ms). It starts a parse of a text copy on a worker; one
//!   parse runs at a time and edits made meanwhile are coalesced into the next.
//! - A result is mapped through the edits made since its snapshot, diffed with
//!   the applied-tag model and applied in idle slices of at most 8 ms, visible
//!   region first, split at line boundaries; each slice removes and adds
//!   together and records what it did in the model.
//! - A high-priority idle (before GTK's redraw) strips hiding tags from new
//!   text, clears LMTE tags GTK copied on its own, swaps Hidden and Dim for the
//!   caret's groups and refreshes the overlay tags. Tags never change inside a
//!   buffer signal handler or during snapshot.

use crate::engine::{Engine, Item, Layer, OverlayWindow};
use crate::force;
use crate::imp::MarkdownView;
use crate::tags::TagKind;
use crate::worker::{self, Job, Outcome};
use crate::{ForceReason, ViewMode};
use gtk::glib;
use gtk::subclass::prelude::*;
use gtk4 as gtk;
use lmte_model::applied::{AppliedModel, BlockPatch};
use lmte_model::{CharRange, Document, Role};
use sourceview5::prelude::*;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(crate) const DEBOUNCE: Duration = Duration::from_millis(50);
/// While typing goes on, a parse starts at most this long after the first
/// edit it has not seen: formatting lags nonstop typing by under 100 ms.
pub(crate) const DEBOUNCE_CAP: Duration = Duration::from_millis(60);
pub(crate) const SLICE: Duration = Duration::from_millis(8);
/// Overlay diffs with more changes than this are applied in slices.
const OVERLAY_NOW: usize = 1000;
/// Priority of tag slices and post work: after GTK's redraw (120) but before
/// GtkTextView's own layout validation (125), which would otherwise hold
/// decoration back until a large buffer is laid out in full.
fn work_priority() -> glib::Priority {
    glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + 24)
}
/// How long opening a file waits for the parse before painting undecorated.
/// `wait` in the whole milliseconds a GLib timeout takes, rounded up.
/// glib-rs truncates (`as_millis`), so a wait under 1 ms became a 0 ms
/// timeout that fired at once, found the parse not due yet and re-armed
/// itself: dozens of dispatches spinning for up to 1 ms before each parse.
pub(crate) fn timer_wait(wait: Duration) -> Duration {
    Duration::from_millis(u64::try_from(wait.as_micros().div_ceil(1000)).unwrap_or(u64::MAX))
}

pub(crate) const OPEN_WAIT: Duration = Duration::from_millis(120);
/// The most text taken to be on one screen when the work is ordered.
const WINDOW_MAX: usize = 16 * 1024;
/// Budget for decorating the visible region before the first paint.
const OPEN_SLICE: Duration = Duration::from_millis(40);

impl MarkdownView {
    // ------------------------------------------------------------ scheduling

    pub(crate) fn schedule_fixup(&self) {
        if self.fixup_src.borrow().is_some() {
            return;
        }
        let w = self.obj().downgrade();
        let id = glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                let _ = imp.fixup_src.take();
                crate::bench::dispatch("fixup", || imp.fixup());
            }
            glib::ControlFlow::Break
        });
        *self.fixup_src.borrow_mut() = Some(id);
    }

    /// Arms the parse debounce. Each edit only moves the due time; the one
    /// timer re-arms itself when it fires early, so a burst of thousands of
    /// edits creates no timer churn.
    pub(crate) fn schedule_parse(&self) {
        if self.mode.get() != ViewMode::Formatted {
            return;
        }
        let now = Instant::now();
        let first = self.first_unprocessed.get().unwrap_or(now);
        self.first_unprocessed.set(Some(first));
        let due = (now + DEBOUNCE).min(first + DEBOUNCE_CAP);
        self.parse_due.set(Some(due));
        if self.debounce.borrow().is_none() {
            self.arm_debounce(due.saturating_duration_since(now));
        }
    }

    pub(crate) fn arm_debounce(&self, wait: Duration) {
        let w = self.obj().downgrade();
        let id = glib::timeout_add_local_once(timer_wait(wait), move || {
            let Some(v) = w.upgrade() else { return };
            let imp = v.imp();
            let _ = imp.debounce.take();
            crate::bench::dispatch("debounce", || {
                crate::prof::time("debounce", || imp.debounce_fired())
            });
        });
        *self.debounce.borrow_mut() = Some(id);
    }

    fn debounce_fired(&self) {
        let now = Instant::now();
        if let Some(due) = self.parse_due.get()
            && due > now
        {
            self.arm_debounce(due - now);
            return;
        }
        self.parse_due.set(None);
        self.first_unprocessed.set(None);
        if self.inflight.borrow().is_some() {
            self.want_parse.set(true);
        } else {
            self.start_parse(None);
        }
    }

    pub(crate) fn schedule_slices(&self) {
        if self.slice_src.borrow().is_some() {
            return;
        }
        let w = self.obj().downgrade();
        let id = glib::idle_add_local_full(work_priority(), move || {
            let Some(v) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let imp = v.imp();
            let more = if imp.near_post_due() {
                crate::bench::dispatch("near post", || imp.post_near(SLICE));
                true
            } else {
                crate::bench::dispatch("slices", || imp.run_slices(SLICE))
            };
            if more {
                glib::ControlFlow::Continue
            } else {
                let _ = imp.slice_src.take();
                imp.schedule_post();
                glib::ControlFlow::Break
            }
        });
        *self.slice_src.borrow_mut() = Some(id);
    }

    pub(crate) fn schedule_post(&self) {
        // Something may need padding again: the next pass starts nearest.
        self.eng.borrow_mut().pad_resume = None;
        if self.post_src.borrow().is_some() || self.mode.get() != ViewMode::Formatted {
            return;
        }
        let w = self.obj().downgrade();
        let id = glib::idle_add_local_full(work_priority(), move || {
            let Some(v) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let imp = v.imp();
            let more = crate::bench::dispatch("post", || {
                crate::prof::time("run_post", || imp.run_post(SLICE))
            });
            if more {
                glib::ControlFlow::Continue
            } else {
                let _ = imp.post_src.take();
                imp.note_formatted();
                glib::ControlFlow::Break
            }
        });
        *self.post_src.borrow_mut() = Some(id);
    }

    /// Post work stopped: when no tag work is left either, the formatting
    /// shown is that of the current document's snapshot.
    fn note_formatted(&self) {
        let mut eng = self.eng.borrow_mut();
        if eng.doc.is_none() || eng.has_work() || eng.has_overlay_work() {
            return;
        }
        let seq = eng.doc_snapshot;
        eng.formatted = Some(seq);
        drop(eng);
        crate::bench::note_formatted(self.id.get(), seq);
    }

    /// Formatted view with nothing left to do, showing a parse of exactly
    /// the current text (release builds too, unlike `is_idle`).
    pub(crate) fn formatting_settled(&self) -> bool {
        if self.mode.get() != ViewMode::Formatted
            || self.fixup_src.borrow().is_some()
            || self.slice_src.borrow().is_some()
            || self.post_src.borrow().is_some()
            || self.debounce.borrow().is_some()
            || self.inflight.borrow().is_some()
            || self.hold_src.borrow().is_some()
            || self.resize_src.borrow().is_some()
            || self.map_src.borrow().is_some()
            || self.want_parse.get()
        {
            return false;
        }
        let eng = self.eng.borrow();
        eng.doc.is_some()
            && !eng.has_work()
            && !eng.has_overlay_work()
            && eng.doc_snapshot == eng.log.seq()
            && eng.formatted == Some(eng.doc_snapshot)
    }

    /// How far the formatting of what is on screen is (benchmarks, tests):
    /// (its text has all its tags, it is also coloured and its tables are
    /// aligned). Reads only.
    pub(crate) fn visible_progress(&self) -> (bool, bool) {
        if self.mode.get() != ViewMode::Formatted
            || self.fixup_src.borrow().is_some()
            || self.reveal_stale.get()
            || self.overlays_stale.get()
        {
            return (false, false);
        }
        let vis = self.visible_range();
        let meets = |r: &CharRange| r.start < vis.end && r.end > vis.start;
        let eng = self.eng.borrow();
        let Some(doc) = eng.doc.as_ref() else {
            return (false, false);
        };
        if eng.doc_seq != eng.log.seq()
            || eng.aux_seq != eng.log.seq()
            || eng.full_diff
            || eng.queue.iter().any(meets)
            || eng.items.iter().any(|it| meets(&it.range))
            || eng.unstripped.iter().any(|(r, _)| meets(r))
            || eng.overlay_items.iter().any(|(_, it)| meets(&it.range))
        {
            return (false, false);
        }
        let coloured = doc
            .code_blocks_overlapping(vis.start, vis.end)
            .into_iter()
            .filter(|c| {
                c.lang.is_some()
                    && !c.content.is_empty()
                    && c.content.len() <= crate::highlight::MAX_BLOCK
            })
            .all(|c| eng.coloured(&c.content, vis.end));
        let aligned = doc
            .tables_overlapping(vis.start, vis.end)
            .into_iter()
            .filter_map(|i| doc.table_range(i))
            .all(|t| t.is_empty() || eng.table_state(&t).is_some());
        (true, coloured && aligned)
    }

    fn cancel(&self, slot: &std::cell::RefCell<Option<glib::SourceId>>) {
        if let Some(id) = slot.take() {
            id.remove();
        }
    }

    /// True when nothing is scheduled or running (tests and the self-test
    /// wait for this).
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn is_idle(&self) -> bool {
        self.fixup_src.borrow().is_none()
            && self.slice_src.borrow().is_none()
            && self.post_src.borrow().is_none()
            && self.debounce.borrow().is_none()
            && self.inflight.borrow().is_none()
            && self.hold_src.borrow().is_none()
            && self.resize_src.borrow().is_none()
            && self.map_src.borrow().is_none()
            && !self.want_parse.get()
            && !self.eng.borrow().has_work()
            && !self.eng.borrow().has_overlay_work()
    }

    // ------------------------------------------------------------ parsing

    pub(crate) fn start_parse(&self, wait: Option<Duration>) {
        if self.mode.get() != ViewMode::Formatted || self.inflight.borrow().is_some() {
            if self.inflight.borrow().is_some() {
                self.want_parse.set(true);
            }
            return;
        }
        let b = self.buffer();
        let text = crate::prof::time("snapshot_text", || self.snapshot_text(&b));
        let (seq, base, source) = {
            let mut eng = self.eng.borrow_mut();
            // The source tables' ranges as of the snapshot: the worker shelves
            // their markers in the new document.
            eng.ensure_current();
            let source: Vec<CharRange> = eng.doc.as_ref().map_or_else(Vec::new, |d| {
                eng.source_tables
                    .iter()
                    .filter_map(|&i| d.table_range(i))
                    .collect()
            });
            let seq = eng.log.seq();
            eng.inflight_seq = Some(seq);
            (seq, eng.parse_base(), source)
        };
        let dir = self.doc_dir.borrow().clone();
        let Some(job) = worker::spawn(
            self.id.get(),
            seq,
            self.generation.get(),
            text,
            dir,
            base,
            source,
        ) else {
            // No thread: try again on the next edit or debounce.
            self.eng.borrow_mut().inflight_seq = None;
            return;
        };
        *self.inflight.borrow_mut() = Some(job.clone());
        self.cancel(&self.budget_src);
        let w = self.obj().downgrade();
        let watched = job.clone();
        let id = glib::timeout_add_local_once(
            force::parse_budget() + Duration::from_millis(50),
            move || {
                let Some(v) = w.upgrade() else { return };
                let imp = v.imp();
                let _ = imp.budget_src.take();
                let _t = crate::bench::Timer::new("budget");
                let current = imp
                    .inflight
                    .borrow()
                    .as_ref()
                    .is_some_and(|j| j.id == watched.id);
                if current && !watched.done.load(Ordering::Acquire) {
                    // Still running past the budget: drop it and show Syntax.
                    imp.inflight.take();
                    imp.eng.borrow_mut().inflight_seq = None;
                    imp.force_sticky(ForceReason::SlowParse);
                }
            },
        );
        *self.budget_src.borrow_mut() = Some(id);
        if let Some(limit) = wait
            && let Some(outcome) = crate::prof::time("sync_wait", || job.wait(limit))
        {
            self.finish_job(&job, outcome, OPEN_SLICE);
        }
    }

    /// The buffer text from the mirror; rebuilt from the buffer if its length
    /// ever disagrees (never expected).
    pub(crate) fn snapshot_text(&self, b: &gtk::TextBuffer) -> String {
        {
            let m = self.mirror.borrow();
            if m.chars() == b.char_count().max(0) as usize {
                return m.text();
            }
        }
        debug_assert!(false, "text mirror out of step with the buffer");
        let text = b.text(&b.start_iter(), &b.end_iter(), true).to_string();
        *self.mirror.borrow_mut() = crate::mirror::Mirror::new(&text);
        text
    }

    pub(crate) fn on_parse_done(&self, job_id: u64) {
        let job = match self.inflight.borrow().as_ref() {
            Some(j) if j.id == job_id => j.clone(),
            _ => return,
        };
        if let Some(outcome) = job.take() {
            self.finish_job(&job, outcome, SLICE);
        }
    }

    fn finish_job(&self, job: &Arc<Job>, outcome: Outcome, first_slice: Duration) {
        self.inflight.take();
        self.cancel(&self.budget_src);
        self.eng.borrow_mut().inflight_seq = None;
        if job.generation != self.generation.get() || self.mode.get() != ViewMode::Formatted {
            self.after_parse();
            return;
        }
        let Some(doc) = outcome.doc else {
            self.force_sticky(ForceReason::ParserPanic);
            return;
        };
        if outcome.elapsed > force::parse_budget() {
            self.force_sticky(ForceReason::SlowParse);
            return;
        }
        crate::prof::add("parse(worker)", outcome.elapsed);
        crate::bench::note_worker(outcome.times);
        let near = self.work_window();
        let cold = {
            let mut eng = self.eng.borrow_mut();
            let cold = eng.model.is_empty() || eng.has_diff_work();
            let hint = crate::engine::ResultHint {
                blocks: outcome.blocks,
                changed: outcome.changed,
                base_seq: job.base_seq,
                shelved: outcome.shelved,
            };
            let changed = crate::prof::time("take_result", || {
                eng.take_result_with(doc, job.seq, outcome.targets, outcome.layout, Some(hint))
            });
            let len = eng.doc.as_ref().map_or(0, |d| d.char_len());
            if cold {
                eng.overlay_window = OverlayWindow::Full;
                eng.queue_all(len, near);
            } else {
                if changed > eng.small_change() {
                    eng.overlay_window = OverlayWindow::Full;
                }
                // Only where the result can differ from the tags applied:
                // the changed blocks and the dirty ranges, visible part
                // first, so the work follows the change, not the document.
                eng.queue_regions(&near);
            }
            cold
        };
        self.reveal_stale.set(true);
        self.overlays_stale.set(true);
        let (r, st, rv) = self.counters.get();
        self.counters.set((r + 1, st, rv));
        self.on_new_document();
        self.near_post.set(self.near_post.get() || cold);
        if first_slice > SLICE {
            // Opening: decorate the visible region, and no more, before the
            // first paint.
            self.update_reveal();
            self.update_overlays();
            if self.run_slices_for(first_slice, true) {
                self.schedule_slices();
            } else {
                self.schedule_post();
            }
            self.notify_caret_link();
        } else {
            // Spread the work: reveal and overlays in the pre-redraw idle,
            // the diff and tags in slices.
            self.schedule_fixup();
            self.schedule_slices();
        }
        self.after_parse();
    }

    fn after_parse(&self) {
        if self.want_parse.replace(false) {
            self.start_parse(None);
        }
    }

    // ------------------------------------------------------------ modes

    pub(crate) fn force_sticky(&self, r: ForceReason) {
        self.sticky.set(Some(r));
        self.update_mode();
    }

    /// Applies the mode the content and preference call for, if it changed.
    pub(crate) fn update_mode(&self) {
        self.mode_pending.set(false);
        let reason = force::reason(&self.content_stats(), self.sticky.get());
        let mode = force::mode_for(reason, self.prefer_formatted.get());
        let old_mode = self.mode.get();
        let old_reason = self.forced.get();
        if mode == old_mode && reason == old_reason {
            return;
        }
        self.forced.set(reason);
        if mode != old_mode {
            self.mode.set(mode);
            self.enter_mode(mode, old_mode);
        }
        let cbs: Vec<_> = self.mode_cbs.borrow().clone();
        let obj = self.obj();
        for cb in cbs {
            cb(&obj);
        }
    }

    fn enter_mode(&self, mode: ViewMode, old: ViewMode) {
        let b = self.lmte_buffer();
        for slot in [
            &self.debounce,
            &self.slice_src,
            &self.post_src,
            &self.budget_src,
            &self.hold_src,
            &self.map_src,
        ] {
            self.cancel(slot);
        }
        self.inflight.take();
        self.near_post.set(false);
        self.want_parse.set(false);
        self.first_unprocessed.set(None);
        self.parse_due.set(None);
        if old == ViewMode::Formatted {
            self.strip_all();
        }
        self.eng.borrow_mut().reset();
        if mode != ViewMode::Formatted {
            // No post pass will give its memory back.
            self.scratch.borrow_mut().large = None;
        }
        match mode {
            ViewMode::Formatted | ViewMode::Plain => {
                b.set_language(None);
                b.set_highlight_syntax(false);
            }
            ViewMode::Syntax => {
                let lang = sourceview5::LanguageManager::default().language("markdown");
                b.set_language(lang.as_ref());
                b.set_highlight_syntax(true);
            }
        }
        self.apply_scheme();
        self.update_css();
        let w = self.last_width.get();
        self.last_width.set(0);
        self.update_column(w);
        self.restyle_tags();
        if mode == ViewMode::Formatted {
            self.start_parse(Some(OPEN_WAIT));
        }
    }

    /// Removes every LMTE tag from the buffer.
    pub(crate) fn strip_all(&self) {
        let b = self.buffer();
        let (s, e) = (b.start_iter(), b.end_iter());
        self.applying.set(true);
        let all = self.with_tags(|t| t.all());
        for (_, tag) in all {
            b.remove_tag(&tag, &s, &e);
        }
        self.applying.set(false);
        self.with_tags(|t| {
            t.drop_all_pads();
        });
    }

    pub(crate) fn replace_text(&self, text: &str) {
        self.generation.set(self.generation.get() + 1);
        for slot in [
            &self.debounce,
            &self.slice_src,
            &self.post_src,
            &self.budget_src,
            &self.hold_src,
            &self.map_src,
        ] {
            self.cancel(slot);
        }
        self.inflight.take();
        self.near_post.set(false);
        self.want_parse.set(false);
        self.first_unprocessed.set(None);
        self.parse_due.set(None);
        let b = self.lmte_buffer();
        self.suspend.set(true);
        b.begin_irreversible_action();
        b.set_text(text);
        b.end_irreversible_action();
        b.place_cursor(&b.start_iter());
        self.suspend.set(false);
        self.eng.borrow_mut().reset();
        self.with_tags(|t| t.drop_all_pads());
        self.stats.set(force::ContentStats::from_text(text));
        self.stats_stale.set(false);
        self.edits_unsettled.set(0);
        *self.mirror.borrow_mut() = crate::mirror::Mirror::new(text);
        self.sticky.set(None);
        // The new text has no tags at all: the no-hyphens tag goes on it in
        // the fixup, before the first paint.
        self.hyphens_stale.set(true);
        self.schedule_fixup();
        self.opening.set(true);
        let before = self.mode.get();
        self.update_mode();
        if before == ViewMode::Formatted && self.mode.get() == ViewMode::Formatted {
            self.start_parse(Some(OPEN_WAIT));
        }
        self.opening.set(false);
    }

    // ------------------------------------------------------------ slices

    /// The buffer range on screen (the top of the text when not laid out yet).
    pub(crate) fn visible_range(&self) -> CharRange {
        let obj = self.obj();
        let b = self.buffer();
        let len = b.char_count().max(0) as usize;
        let r = obj.visible_rect();
        // (Before the first layout GTK takes every line to be at 0, and names
        // the last one.)
        let top = if r.y() <= 0 {
            b.start_iter()
        } else {
            obj.line_at_y(r.y()).0
        };
        if r.height() < 2 || !obj.is_mapped() {
            let s = top.offset().max(0) as usize;
            return s..(s + WINDOW_MAX).min(len);
        }
        let (mut bot, _) = obj.line_at_y(r.y() + r.height());
        if !bot.ends_line() {
            bot.forward_to_line_end();
        }
        let s = top.offset().max(0) as usize;
        let e = (bot.offset().max(0) as usize + 1).min(len);
        s..e.max(s)
    }

    /// The text whose tag work is done first: what is on screen and a screen
    /// on either side of it; the top while a text is being opened (its lines
    /// have no heights yet, which put all of it "on screen"). It decides the
    /// order of the work only.
    pub(crate) fn work_window(&self) -> CharRange {
        let len = self.buffer().char_count().max(0) as usize;
        if self.opening.get() {
            return 0..WINDOW_MAX.min(len);
        }
        let vis = self.on_screen();
        let screen = vis.len();
        vis.start.saturating_sub(screen)..(vis.end + screen).min(len)
    }

    /// The visible range, but at most [`WINDOW_MAX`] of it: lines GTK has
    /// not laid out yet count 0 px.
    fn on_screen(&self) -> CharRange {
        let vis = self.visible_range();
        vis.start..vis.end.min(vis.start + WINDOW_MAX)
    }

    /// Puts the work for what is on screen first, unless it is already. The
    /// pending work must be in current coordinates.
    fn keep_near_first(&self) {
        let vis = self.on_screen();
        let near = self.eng.borrow().near.clone();
        if vis.start < near.start || vis.end > near.end {
            let w = self.work_window();
            let _t = crate::prof::Scope::new("prioritize");
            self.eng.borrow_mut().prioritize(&w);
            self.near_post.set(true);
        }
    }

    /// The text near the screen has its tags, and its colours and pads are
    /// not to wait for the tags of all the rest.
    pub(crate) fn near_post_due(&self) -> bool {
        if !self.near_post.get() || self.mode.get() != ViewMode::Formatted {
            return false;
        }
        let eng = self.eng.borrow();
        eng.unstripped.is_empty() && !eng.near_main_work() && !eng.near_overlay_work()
    }

    pub(crate) fn on_scrolled(&self) {
        crate::bench::dispatch("scrolled", || {
            crate::prof::time("on_scrolled", || self.on_scrolled_now())
        });
    }

    fn on_scrolled_now(&self) {
        if self.mode.get() != ViewMode::Formatted {
            return;
        }
        if !self.eng.borrow().unstripped.is_empty() {
            // Before the frame that shows it.
            self.strip_pending(Some(self.strip_window()), SLICE);
        }
        self.eng.borrow_mut().catch_up();
        self.keep_near_first();
        let more = {
            let eng = self.eng.borrow();
            eng.has_work() || eng.has_overlay_work()
        };
        if more {
            self.schedule_slices();
        } else {
            self.schedule_post();
        }
    }

    /// Runs tag work for up to `budget`: near the screen first (the role
    /// tags, then the overlays), then the same everywhere else. Returns true
    /// when work remains.
    pub(crate) fn run_slices(&self, budget: Duration) -> bool {
        self.run_slices_for(budget, false)
    }

    /// [`Self::run_slices`]; `near`: only what is near the screen.
    pub(crate) fn run_slices_for(&self, budget: Duration, near: bool) -> bool {
        if self.mode.get() != ViewMode::Formatted {
            return false;
        }
        let t0 = Instant::now();
        let b = self.buffer();
        // Pending items and queue in current coordinates (no edit can happen
        // while this runs).
        self.eng.borrow_mut().catch_up();
        if !self.eng.borrow().unstripped.is_empty() {
            crate::prof::time("strip_pending", || self.strip_pending(None, budget));
            if t0.elapsed() >= budget {
                return self.eng.borrow().has_work() || self.eng.borrow().has_overlay_work();
            }
        }
        self.keep_near_first();
        loop {
            let (need_diff, queued, main, overlay_next) = {
                let e = self.eng.borrow();
                let main = e.has_diff_work();
                let near_main = e.near_main_work();
                let near_overlay = e.near_overlay_work();
                if near && !near_main && !near_overlay {
                    return main || e.has_overlay_work();
                }
                (
                    e.items.is_empty(),
                    !e.queue.is_empty(),
                    main,
                    e.has_overlay_work() && !near_main && (near_overlay || !main),
                )
            };
            if overlay_next {
                crate::prof::time("apply_overlay_items", || {
                    self.apply_overlay_items(&b, t0, budget, main || near)
                });
            } else if need_diff && self.eng.borrow().full_diff {
                let mut eng = self.eng.borrow_mut();
                eng.full_diff = false;
                eng.ensure_current();
                let patches = crate::prof::time("diff(full)", || match eng.doc.as_ref() {
                    Some(doc) => eng.model.diff_blocks(doc, &eng.doc_dirty),
                    None => Vec::new(),
                });
                eng.load_items(patches);
                eng.items_from_full = true;
            } else if need_diff && queued {
                let mut eng = self.eng.borrow_mut();
                crate::prof::time("ensure_current", || eng.ensure_current());
                let Some(r) = eng.queue.pop_front() else {
                    return false;
                };
                let (r, cost) = crate::prof::time("fit_chunk", || eng.fit_chunk(r));
                // About 0.1 µs per span or interval: a diff that would not
                // fit in what is left of this slice waits for the next one.
                let used = t0.elapsed();
                if used > Duration::ZERO
                    && used + Duration::from_nanos(cost as u64 * 100) > budget
                    && used > budget / 4
                {
                    eng.queue.push_front(r);
                    return true;
                }
                let patches = crate::prof::time("diff_in(slice)", || match eng.doc.as_ref() {
                    Some(doc) => eng.model.diff_blocks_in(doc, &eng.doc_dirty, &r),
                    None => Vec::new(),
                });
                eng.load_items(patches);
            } else if !need_diff {
                crate::prof::time("apply_items", || self.apply_items(&b, t0, budget));
            } else {
                return false;
            }
            if t0.elapsed() >= budget {
                let eng = self.eng.borrow();
                return eng.has_work() || eng.has_overlay_work();
            }
        }
    }

    /// Applies queued overlay items until the budget is used; `near`: only
    /// those near the screen, which are at the front.
    fn apply_overlay_items(&self, b: &gtk::TextBuffer, t0: Instant, budget: Duration, near: bool) {
        let mut eng = self.eng.borrow_mut();
        let mut tags = self.tags.borrow_mut();
        let tags = tags.as_mut().expect("tags");
        let mut done: Vec<(Layer, Item)> = Vec::new();
        self.applying.set(true);
        while !near || eng.near_overlay_work() {
            let Some((layer, it)) = eng.overlay_items.pop_front() else {
                break;
            };
            let tag = tags.get(layer.kind(it.role));
            let s = b.iter_at_offset(it.range.start as i32);
            let e = b.iter_at_offset(it.range.end as i32);
            if it.add {
                b.apply_tag(&tag, &s, &e);
            } else {
                b.remove_tag(&tag, &s, &e);
            }
            done.push((layer, it));
            if done.len().is_multiple_of(32) && t0.elapsed() >= budget {
                break;
            }
        }
        self.applying.set(false);
        for layer in Layer::ALL {
            let (mut removed, mut added) = (Vec::new(), Vec::new());
            for (l, it) in &done {
                if *l == layer {
                    let pair = (it.range.clone(), it.role);
                    if it.add {
                        added.push(pair);
                    } else {
                        removed.push(pair);
                    }
                }
            }
            if !removed.is_empty() || !added.is_empty() {
                layer.model(&mut eng).record(&removed, &added);
            }
        }
    }

    /// Applies pending items until the budget is used, stopping only at a line
    /// boundary that no applied item crosses.
    fn apply_items(&self, b: &gtk::TextBuffer, t0: Instant, budget: Duration) {
        let mut eng = self.eng.borrow_mut();
        let mut tags = self.tags.borrow_mut();
        let tags = tags.as_mut().expect("tags");
        let mut removed: Vec<(CharRange, Role)> = Vec::new();
        let mut added: Vec<(CharRange, Role)> = Vec::new();
        let mut reach = 0usize;
        let mut last_line = -1;
        self.applying.set(true);
        while let Some(it) = eng.items.front() {
            let line = b.iter_at_offset(it.range.start as i32).line();
            if last_line >= 0 && line != last_line && t0.elapsed() >= budget {
                let ls = b
                    .iter_at_line(line)
                    .map_or(0, |i| i.offset().max(0) as usize);
                if reach <= ls {
                    break;
                }
            }
            last_line = line;
            let Item { add, range, role } = eng.items.pop_front().expect("front exists");
            let tag = tags.role(role);
            let s = b.iter_at_offset(range.start as i32);
            let e = b.iter_at_offset(range.end as i32);
            if add {
                b.apply_tag(&tag, &s, &e);
                added.push((range.clone(), role));
            } else {
                b.remove_tag(&tag, &s, &e);
                removed.push((range.clone(), role));
            }
            reach = reach.max(range.end);
        }
        self.applying.set(false);
        eng.model.record(&removed, &added);
        if eng.items.is_empty() {
            eng.items_region = None;
        }
    }

    /// Applies whole patches now (reveal changes and overlays): small by design.
    fn apply_now(
        &self,
        model: impl FnOnce(&mut Engine) -> &mut AppliedModel,
        patches: Vec<BlockPatch>,
        tag_for: impl Fn(&mut crate::tags::Tags, Role) -> gtk::TextTag,
    ) {
        if patches.is_empty() {
            return;
        }
        let b = self.buffer();
        let mut removed = Vec::new();
        let mut added = Vec::new();
        {
            let mut tags = self.tags.borrow_mut();
            let tags = tags.as_mut().expect("tags");
            self.applying.set(true);
            for p in &patches {
                for (r, role) in &p.remove {
                    let t = tag_for(tags, *role);
                    b.remove_tag(
                        &t,
                        &b.iter_at_offset(r.start as i32),
                        &b.iter_at_offset(r.end as i32),
                    );
                    removed.push((r.clone(), *role));
                }
                for (r, role) in &p.add {
                    let t = tag_for(tags, *role);
                    b.apply_tag(
                        &t,
                        &b.iter_at_offset(r.start as i32),
                        &b.iter_at_offset(r.end as i32),
                    );
                    added.push((r.clone(), *role));
                }
            }
            self.applying.set(false);
        }
        let mut eng = self.eng.borrow_mut();
        model(&mut eng).record(&removed, &added);
    }

    // ------------------------------------------------------------ fixup

    /// The pre-redraw idle: everything that must be right in the next frame.
    pub(crate) fn fixup(&self) {
        self.edits_unsettled.set(0);
        if self.stats_stale.get() {
            // After a burst: the stats from one scan, then the forcing rules.
            crate::prof::time("content_stats", || self.check_forcing());
        }
        if self.mode_pending.get() {
            self.update_mode();
        }
        if self.restyle_pending.replace(false) {
            self.restyle_tags();
        }
        self.apply_no_hyphens();
        crate::prof::time("catch_up", || self.eng.borrow_mut().catch_up());
        self.clear_strays();
        if self.mode.get() != ViewMode::Formatted {
            self.eng.borrow_mut().inserted.clear();
            return;
        }
        crate::prof::time("strip_inserted", || self.strip_inserted());
        if std::mem::take(&mut self.eng.borrow_mut().table_edited) {
            self.restart_hold_timer();
        }
        self.release_pads();
        if self.eng.borrow().doc_lag() > crate::engine::BULK_MAP {
            // Mapping thousands of edits is its own dispatch, after this one.
            self.schedule_map();
            return;
        }
        self.after_mapping();
    }

    /// The fixup's work that needs the document current.
    fn after_mapping(&self) {
        crate::prof::time("ensure_current(fixup)", || {
            self.eng.borrow_mut().ensure_current()
        });
        self.after_map_rest();
    }

    /// [`Self::after_mapping`] without the mapping.
    fn after_map_rest(&self) {
        crate::prof::time("update_reveal", || self.update_reveal());
        crate::prof::time("update_overlays", || self.update_overlays());
        self.check_hold();
        crate::prof::time("caret_link", || self.notify_caret_link());
    }

    /// Runs [`Self::after_mapping`] right after the next redraw. When the
    /// mapping itself took half a slice (thousands of edits), the reveal
    /// and overlay refresh get a dispatch of their own right after it, so
    /// neither passes the 8 ms budget.
    fn schedule_map(&self) {
        self.schedule_map_step(true);
    }

    fn schedule_map_step(&self, map: bool) {
        if self.map_src.borrow().is_some() {
            return;
        }
        let w = self.obj().downgrade();
        let prio = glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + 21);
        let id = glib::idle_add_local_full(prio, move || {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                let _ = imp.map_src.take();
                if imp.mode.get() == ViewMode::Formatted {
                    let split =
                        crate::bench::dispatch(if map { "map" } else { "map rest" }, || {
                            if !map {
                                imp.after_map_rest();
                                return false;
                            }
                            let t = Instant::now();
                            crate::prof::time("ensure_current(map)", || {
                                imp.eng.borrow_mut().ensure_current()
                            });
                            if t.elapsed() >= SLICE / 2 {
                                return true;
                            }
                            imp.after_map_rest();
                            false
                        });
                    if split {
                        imp.schedule_map_step(false);
                    }
                    v.queue_draw();
                }
            }
            glib::ControlFlow::Break
        });
        *self.map_src.borrow_mut() = Some(id);
    }

    /// Puts the no-hyphens tag on text that lacks it. Text inserted strictly
    /// inside the tag inherits it, so only insertions at the buffer's edges
    /// (and a replaced text) leave gaps; finding them is a few toggle steps.
    fn apply_no_hyphens(&self) {
        if !self.hyphens_stale.replace(false) {
            return;
        }
        let b = self.buffer();
        if b.char_count() == 0 {
            return;
        }
        let tag = self.with_tags(|t| t.get(TagKind::NoHyphens));
        let mut gaps = Vec::new();
        let mut it = b.start_iter();
        while !it.is_end() {
            if it.has_tag(&tag) {
                if !it.forward_to_tag_toggle(Some(&tag)) {
                    break;
                }
                continue;
            }
            let s = it.offset();
            if !it.forward_to_tag_toggle(Some(&tag)) {
                it = b.end_iter();
            }
            gaps.push((s, it.offset()));
        }
        self.applying.set(true);
        for (s, e) in gaps {
            b.apply_tag(&tag, &b.iter_at_offset(s), &b.iter_at_offset(e));
        }
        self.applying.set(false);
    }

    /// Removes hiding and drawing tags from every inserted range. The
    /// applied-tag models mirror GTK exactly (strays are recorded when GTK
    /// copies a tag, and cleared just before this), so they say where a
    /// hiding tag reached new text: a lookup per range, no buffer walk, so a
    /// burst of thousands of insertions (Replace All) stays cheap. Pads only
    /// ever cover single anchor characters, so no insertion inherits one.
    fn strip_inserted(&self) {
        let mut ranges = std::mem::take(&mut self.eng.borrow_mut().inserted);
        if ranges.is_empty() {
            return;
        }
        // Sorted and merged: one sweep per model (a burst inserts thousands).
        crate::ranges::normalize(&mut ranges);
        let mut found: Vec<(CharRange, TagKind)> = Vec::new();
        {
            let eng = self.eng.borrow();
            let layers = [
                (TagKind::Role(Role::Hidden), &eng.model, Role::Hidden),
                (
                    TagKind::Role(Role::Transparent),
                    &eng.model,
                    Role::Transparent,
                ),
                (TagKind::Dim, &eng.dim, Role::Hidden),
                (TagKind::DelimRow, &eng.delim, Role::TableRow),
            ];
            for (kind, model, role) in &layers {
                found.extend(
                    model
                        .coverage_in_sorted(*role, &ranges)
                        .into_iter()
                        .map(|(_, x)| (x, *kind)),
                );
            }
        }
        let b = self.buffer();
        // Pads: two neighbouring anchors with the same pad value form one
        // GTK range, and text typed between them inherits it. Only text
        // typed inside a padded table can, so only that is walked.
        {
            let eng = self.eng.borrow();
            let tags = self.tags.borrow();
            let tags = tags.as_ref().expect("tags");
            for r in &ranges {
                let i = eng.tables.partition_point(|t| t.end < r.start);
                let in_table = i < eng.tables.len()
                    && eng.tables.range(i).start <= r.end
                    && eng.tables.has_anchors(i);
                if !in_table {
                    continue;
                }
                let s = b.iter_at_offset(r.start as i32);
                let mut on: Vec<gtk::TextTag> = s.tags();
                let mut it = s;
                while it.forward_to_tag_toggle(None::<&gtk::TextTag>)
                    && (it.offset().max(0) as usize) < r.end
                {
                    on.extend(it.toggled_tags(true));
                }
                for t in on {
                    if let Some(kind @ TagKind::Pad(_)) = tags.kind_of(&t)
                        && !found.contains(&(r.clone(), kind))
                    {
                        found.push((r.clone(), kind));
                    }
                }
            }
        }
        if found.is_empty() {
            return;
        }
        // On screen (and a margin around it) now, before the frame; the rest
        // in the tag slices, nearest first, and on a scroll before the frame
        // shows it: a Replace All inherits thousands (each `remove_tag`
        // costs GTK microseconds), and no frame shows text the parse has
        // not hidden as hidden.
        let near = self.strip_window();
        let (now, later): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|(r, _)| r.start < near.end && r.end > near.start);
        self.remove_found(now);
        if !later.is_empty() {
            let mut eng = self.eng.borrow_mut();
            eng.unstripped.extend(later);
            eng.unstripped.sort_by_key(|(r, _)| (r.start, r.end));
            drop(eng);
            self.schedule_slices();
        }
    }

    /// Where inherited hiding tags are stripped at once: the visible
    /// region and a screen's worth of text on either side.
    fn strip_window(&self) -> CharRange {
        let vis = self.visible_range();
        let span = vis.end.saturating_sub(vis.start).max(4096);
        vis.start.saturating_sub(span)..vis.end + span
    }

    /// Removes the inherited tags `found` from the buffer and records it.
    fn remove_found(&self, found: Vec<(CharRange, TagKind)>) {
        if found.is_empty() {
            return;
        }
        let b = self.buffer();
        {
            let tags = self.tags.borrow();
            let tags = tags.as_ref().expect("tags");
            self.applying.set(true);
            for (r, kind) in &found {
                if let Some(t) = tags.existing(*kind) {
                    b.remove_tag(
                        &t,
                        &b.iter_at_offset(r.start as i32),
                        &b.iter_at_offset(r.end as i32),
                    );
                }
            }
            self.applying.set(false);
        }
        record_removed(&mut self.eng.borrow_mut(), found);
    }

    /// Strips pending inherited tags ([`Engine::unstripped`]) in `near`,
    /// or, without a window, for up to `budget` (nearest the screen first).
    pub(crate) fn strip_pending(&self, near: Option<CharRange>, budget: Duration) {
        let t0 = Instant::now();
        loop {
            let batch: Vec<(CharRange, TagKind)> = {
                let mut eng = self.eng.borrow_mut();
                eng.catch_up();
                if eng.unstripped.is_empty() {
                    return;
                }
                match &near {
                    Some(w) => {
                        let (now, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut eng.unstripped)
                            .into_iter()
                            .partition(|(r, _)| r.start < w.end && r.end > w.start);
                        eng.unstripped = rest;
                        now
                    }
                    None => {
                        // The ones nearest the screen first.
                        let vis = self.visible_range();
                        let at = eng.unstripped.partition_point(|(r, _)| r.end <= vis.start);
                        let n = 16.min(eng.unstripped.len());
                        let from = at.min(eng.unstripped.len() - n);
                        eng.unstripped.drain(from..from + n).collect()
                    }
                }
            };
            self.remove_found(batch);
            // Stop a batch (16 removals, well under 0.5 ms) before the
            // budget, so the slice never passes it.
            if near.is_some() || t0.elapsed() + Duration::from_micros(500) >= budget {
                return;
            }
        }
    }

    /// Clears LMTE tags that GTK applied on its own (insert_range from paste,
    /// drag and drop, undo) and records the removal.
    fn clear_strays(&self) {
        let strays = std::mem::take(&mut self.eng.borrow_mut().strays);
        if strays.is_empty() {
            return;
        }
        let (r, st, rv) = self.counters.get();
        self.counters.set((r, st + strays.len() as u64, rv));
        let b = self.buffer();
        let formatted = self.mode.get() == ViewMode::Formatted;
        let mut removed: Vec<(CharRange, TagKind)> = Vec::new();
        {
            let tags = self.tags.borrow();
            let tags = tags.as_ref().expect("tags");
            self.applying.set(true);
            for (r, kind) in strays {
                let Some(tag) = tags.existing(kind) else {
                    continue;
                };
                let end = r.end.min(b.char_count().max(0) as usize);
                if r.start >= end {
                    continue;
                }
                b.remove_tag(
                    &tag,
                    &b.iter_at_offset(r.start as i32),
                    &b.iter_at_offset(end as i32),
                );
                removed.push((r.start..end, kind));
            }
            self.applying.set(false);
        }
        if formatted {
            let mut eng = self.eng.borrow_mut();
            eng.catch_up();
            for (r, kind) in &removed {
                if matches!(kind, TagKind::Hl(_)) {
                    eng.lose_highlight(r);
                }
            }
            record_removed(&mut eng, removed);
            drop(eng);
            self.overlays_stale_in(None);
            // The text is dirty; the parse the edit scheduled re-tags it.
            self.schedule_parse();
        }
    }

    /// Swaps Hidden/Transparent and Dim for the groups at the caret.
    pub(crate) fn update_reveal(&self) {
        if !self.reveal_stale.replace(false) {
            return;
        }
        let caret = self.caret();
        let changed = {
            let mut eng = self.eng.borrow_mut();
            eng.ensure_current();
            let Some(doc) = eng.doc.as_ref() else {
                return;
            };
            let mut active: Vec<_> = crate::prof::time("groups_at", || doc.groups_at(caret));
            active.sort_unstable();
            crate::prof::time("set_reveal", || eng.set_reveal(active))
        };
        let Some(changed) = changed else {
            return;
        };
        let (r, st, rv) = self.counters.get();
        self.counters.set((r, st, rv + 1));
        self.eng.borrow_mut().invalidate_items();
        let patches = {
            let mut eng = self.eng.borrow_mut();
            let regions = eng.reveal_regions(&changed);
            let patches = crate::prof::time("diff_in(reveal)", || match eng.doc.as_ref() {
                Some(doc) => regions
                    .iter()
                    .flat_map(|range| eng.model.diff_blocks_in(doc, &eng.doc_dirty, range))
                    .collect(),
                None => Vec::new(),
            });
            // The overlays that follow the reveal are refreshed there only.
            let seq = eng.log.seq();
            match &mut eng.reveal_changed {
                Some((s, v)) if *s == seq => v.extend(regions),
                slot => *slot = Some((seq, regions)),
            }
            patches
        };
        self.apply_now(|e| &mut e.model, patches, |t, role| t.role(role));
        self.dim_stale.set(true);
        if self.eng.borrow().has_work() {
            self.schedule_slices();
        }
        self.obj().queue_draw();
    }

    /// The overlay layers need a re-diff in `r` (`None`: everywhere): a
    /// table changed mode, stray tags were cleared.
    pub(crate) fn overlays_stale_in(&self, r: Option<CharRange>) {
        self.overlays_stale.set(true);
        let mut eng = self.eng.borrow_mut();
        eng.catch_up();
        let now = eng.log.seq();
        eng.overlay_window = match (std::mem::take(&mut eng.overlay_window), r) {
            (OverlayWindow::Clean, Some(r)) => OverlayWindow::Regions(now, vec![r]),
            (OverlayWindow::Regions(s, mut v), Some(r)) if s == now => {
                v.push(r);
                crate::ranges::normalize(&mut v);
                OverlayWindow::Regions(s, v)
            }
            _ => OverlayWindow::Full,
        };
    }

    /// Re-diffs the overlay layers against their targets. Every layer after
    /// a new document or a table mode change, only Dim and the delimiter
    /// rows after a reveal change; each only where its target can have
    /// changed (the blocks a parse result changed, the table that changed
    /// mode, the regions the reveal re-diffed), or everywhere when that is
    /// not known or too large. Edits need none: each layer's model and its
    /// target move through an edit together.
    pub(crate) fn update_overlays(&self) {
        /// More windows than this, or more characters in them: everywhere.
        const MAX_WINDOWS: usize = 16;
        /// Past this many indent slots in use, the layout layer is re-diffed
        /// everywhere, which frees the slots nothing needs any more.
        const SLOT_GC: usize = 192;
        let all = self.overlays_stale.replace(false);
        let dim = self.dim_stale.replace(false) || all;
        let (window, reveal) = {
            let mut eng = self.eng.borrow_mut();
            // The windows in current coordinates.
            eng.catch_up();
            let seq = eng.log.seq();
            let small = eng.small_change();
            let window = match std::mem::take(&mut eng.overlay_window) {
                OverlayWindow::Regions(s, v)
                    if s == seq
                        && v.len() <= MAX_WINDOWS
                        && v.iter().map(|r| r.len()).sum::<usize>() <= small =>
                {
                    Some(v)
                }
                _ => None,
            };
            // A reveal change since the last edit: its regions.
            let reveal = match eng.reveal_changed.take() {
                Some((s, mut v)) if s == seq => {
                    crate::ranges::normalize(&mut v);
                    Some(v)
                }
                _ => None,
            };
            (window, reveal)
        };
        if !dim {
            return;
        }
        let layers: &[Layer] = if all {
            &[
                Layer::Dim,
                Layer::Refused,
                Layer::Mono,
                Layer::Delim,
                Layer::Layout,
            ]
        } else {
            &[Layer::Dim, Layer::Delim]
        };
        let mut queued = false;
        for &layer in layers {
            let follows_reveal = matches!(layer, Layer::Dim | Layer::Delim);
            // Where this layer's target can have changed (`None`: anywhere).
            let regions: Option<Vec<CharRange>> = if all {
                window.as_ref().map(|w| {
                    let mut v = w.clone();
                    if follows_reveal && let Some(r) = &reveal {
                        v.extend(r.iter().cloned());
                        crate::ranges::normalize(&mut v);
                    }
                    v
                })
            } else {
                reveal.clone()
            };
            let patches = {
                let mut eng = self.eng.borrow_mut();
                eng.ensure_current();
                if eng.doc.is_none() {
                    return;
                }
                let slots_full =
                    layer == Layer::Layout && self.with_tags(|t| t.indent_keys().len()) > SLOT_GC;
                // Queued changes elsewhere stay right; there, they are
                // superseded.
                let regions = regions.filter(|v| {
                    let queued = |r: &CharRange| {
                        (eng.overlay_items.iter()).any(|(l, it)| {
                            *l == layer && it.range.start <= r.end && it.range.end >= r.start
                        })
                    };
                    !slots_full && !v.iter().any(queued)
                });
                if let Some(regions) = regions {
                    let dirty = eng.doc_dirty.clone();
                    let mut patches = Vec::new();
                    for r in &regions {
                        let target = crate::prof::time("overlay window: target", || match layer {
                            Layer::Dim => eng.dim_target_in(r),
                            Layer::Refused => eng.refused_target_in(r),
                            Layer::Mono => eng.mono_target_in(r),
                            Layer::Delim => eng.delim_target_in(r),
                            Layer::Layout => self.with_tags(|t| eng.layout_target_in(t, r)),
                        });
                        patches.extend(crate::prof::time("overlay window: diff", || {
                            layer.model(&mut eng).diff_in(&target, &dirty, r)
                        }));
                    }
                    patches
                } else {
                    // Queued changes of this layer are superseded by this diff.
                    eng.overlay_items.retain(|(l, _)| *l != layer);
                    let target: Document = crate::prof::time(layer.target_name(), || match layer {
                        Layer::Dim => eng.dim_target(),
                        Layer::Refused => eng.refused_target(),
                        Layer::Mono => eng.mono_target(),
                        Layer::Delim => eng.delim_target(),
                        Layer::Layout => self.with_tags(|t| eng.layout_target(t)),
                    });
                    let dirty = eng.doc_dirty.clone();
                    crate::prof::time(layer.diff_name(), || {
                        layer.model(&mut eng).diff(&target, &dirty)
                    })
                }
            };
            let n: usize = patches.iter().map(|p| p.add.len() + p.remove.len()).sum();
            let now = self.eng.borrow().overlay_tune.unwrap_or(OVERLAY_NOW);
            if n > now && layer != Layer::Dim {
                self.eng.borrow_mut().load_overlay(layer, patches);
                queued = true;
                continue;
            }
            crate::prof::time(layer.apply_name(), || {
                self.apply_now(
                    |e| layer.model(e),
                    patches,
                    |t, role| t.get(layer.kind(role)),
                )
            });
        }
        if queued {
            let near = self.work_window();
            self.eng.borrow_mut().prioritize(&near);
            self.schedule_slices();
        }
    }

    // ------------------------------------------------------------ caret link

    pub(crate) fn notify_caret_link(&self) {
        self.update_actions();
        let text = if self.mode.get() == ViewMode::Formatted {
            self.link_at_offset(self.caret(), true)
                .map(|(_, target)| lmte_links::hover_text(&target))
        } else {
            None
        };
        if *self.caret_link.borrow() == text {
            return;
        }
        *self.caret_link.borrow_mut() = text.clone();
        let cbs: Vec<_> = self.caret_link_cbs.borrow().clone();
        let obj = self.obj();
        for cb in cbs {
            cb(&obj, text.clone());
        }
    }
}

/// Records tags LMTE removed from the buffer in the models that track them:
/// one record per tag kind (a burst strips thousands of ranges).
fn record_removed(eng: &mut Engine, removed: Vec<(CharRange, TagKind)>) {
    let mut by_kind: std::collections::HashMap<TagKind, Vec<CharRange>> =
        std::collections::HashMap::new();
    for (r, kind) in removed {
        by_kind.entry(kind).or_default().push(r);
    }
    for (kind, ranges) in by_kind {
        if let Some((model, role)) = eng.model_for(kind) {
            let items: Vec<(CharRange, Role)> = ranges.into_iter().map(|r| (r, role)).collect();
            model.record(&items, &[]);
        }
    }
}
