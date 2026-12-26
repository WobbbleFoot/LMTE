//! Table alignment (design doc: "Tables").
//!
//! Each column is padded up to its widest cell with letter-spacing pad tags on
//! one anchor character per cell: the space before the cell's closing pipe, or
//! the previous pipe when the cell text touches its closing pipe. Letter
//! spacing on a character moves everything after it (measured on GTK 4.24), so
//! a pad on the anchor moves the closing pipe right by the pad. Pads are never
//! negative and are rounded to whole device pixels. Pad tags come from a
//! refcounted per-buffer pool of at most 512; when it is full, a table that
//! needs a new value is shown unaligned. Natural positions are measured with
//! cursor locations (the current pads subtracted), padded, then measured once
//! more and corrected.
//!
//! While the caret types in a table its widths are held; the table re-pads
//! when the caret leaves the cell or after 300 ms without typing. With word
//! wrap on, a table wider than the column is shown as monospace source that
//! wraps (pipes shown, no pads, no grid).

use crate::ViewMode;
use crate::engine::{OverlayWindow, TableMode, TableState};
use crate::highlight::{MAX_BLOCK, Pass};
use crate::imp::MarkdownView;
use crate::tags::TagKind;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;
use lmte_model::{Align, CharRange, TableSpan};
use std::time::{Duration, Instant};

const HOLD: Duration = Duration::from_millis(300);
/// A post pass that finds nothing to do still stops after this long.
const POST_HARD_STOP: Duration = Duration::from_millis(20);
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(150);

/// One row's measured closing-pipe positions (natural, without pads), by column.
pub(crate) type Naturals = Vec<Option<f64>>;

/// Column targets: `x[i]` is where every row's closing pipe of column `i` goes.
/// Each column is as wide as its widest cell, measured from the previous pipe.
pub(crate) fn column_targets(rows: &[Naturals]) -> Vec<f64> {
    let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut x = Vec::with_capacity(ncols);
    for i in 0..ncols {
        let w = if i == 0 {
            rows.iter()
                .filter_map(|r| r.first().copied().flatten())
                .fold(f64::MIN, f64::max)
        } else {
            rows.iter()
                .filter_map(|r| match (r.get(i - 1), r.get(i)) {
                    (Some(Some(a)), Some(Some(b))) => Some(b - a),
                    _ => None,
                })
                .fold(f64::MIN, f64::max)
        };
        if w == f64::MIN {
            break;
        }
        x.push(if i == 0 { w } else { x[i - 1] + w.max(0.0) });
    }
    x
}

/// Pads for one row, in px rounded to device pixels: `pads[i]` moves the
/// closing pipe of column `i` (and everything after it) right. Never negative.
pub(crate) fn row_pads(natural: &Naturals, targets: &[f64], scale: f64) -> Vec<f64> {
    let mut out = vec![0.0; natural.len()];
    let mut shift = 0.0;
    for (i, n) in natural.iter().enumerate() {
        let (Some(n), Some(&t)) = (n, targets.get(i)) else {
            continue;
        };
        let p = round_device(t - (n + shift), scale).max(0.0);
        out[i] = p;
        shift += p;
    }
    out
}

pub(crate) fn round_device(px: f64, scale: f64) -> f64 {
    let s = scale.max(1.0);
    (px * s).round() / s
}

pub(crate) fn px_to_units(px: f64) -> i32 {
    (px * f64::from(gtk::pango::SCALE)).round() as i32
}

pub(crate) fn units_to_px(u: i32) -> f64 {
    f64::from(u) / f64::from(gtk::pango::SCALE)
}

/// Pango drops the leading half of the letter spacing of a line's first run
/// (`adjust_line_letter_spacing`), so a pad on the line's first character
/// moves what follows by half its value: such pads are doubled.
fn factor(anchor: usize, line_start: usize) -> i32 {
    if anchor == line_start { 2 } else { 1 }
}

/// How far a pad of `units` on `anchor` moves the characters after it, px.
fn effect_px(anchor: usize, units: i32, line_start: usize) -> f64 {
    units_to_px(units) / f64::from(factor(anchor, line_start))
}

/// The first pipe of a row at or after `at` (they are in order).
fn pipe_from(row: &lmte_model::TableRowSpan, at: usize) -> Option<usize> {
    let i = row.pipes.partition_point(|&p| p < at);
    row.pipes.get(i).copied()
}

fn has_pipe(row: &lmte_model::TableRowSpan, at: usize) -> bool {
    row.pipes.binary_search(&at).is_ok()
}

/// For each cell of a row: (closing pipe offset, anchor offset) or `None` when
/// the cell has no closing pipe.
fn row_anchors(row: &lmte_model::TableRowSpan) -> Vec<Option<(usize, usize)>> {
    let mut out = Vec::with_capacity(row.cells.len());
    let mut prev_pipe: Option<usize> = row
        .pipes
        .first()
        .copied()
        .filter(|&p| row.cells.first().is_none_or(|c| p < c.start));
    for cell in &row.cells {
        let close = pipe_from(row, cell.end);
        match close {
            Some(p) => {
                let space_before = p > cell.end && p > 0 && !has_pipe(row, p - 1);
                let anchor = if space_before {
                    p - 1
                } else if let Some(pp) = prev_pipe {
                    pp
                } else {
                    p.saturating_sub(1)
                };
                out.push(Some((p, anchor)));
                prev_pipe = Some(p);
            }
            None => out.push(None),
        }
    }
    out
}

/// The anchor in front of cell `i`'s text: the space after its opening pipe,
/// when there is one and the cell has text. A pad there moves the text (and
/// the closing pipe) right, which is how right-aligned and centred columns
/// (`--:`, `:-:`) are drawn.
fn lead_anchor(row: &lmte_model::TableRowSpan, i: usize) -> Option<usize> {
    let cell = row.cells.get(i)?;
    if cell.is_empty() {
        return None;
    }
    let before = row.pipes.partition_point(|&p| p < cell.start);
    let open = row.pipes[..before].last().copied()?;
    (open + 1 < cell.start && !has_pipe(row, open + 1)).then_some(open + 1)
}

/// How a cell's pad `p` (px) is split between the space before its text and
/// the anchor after it, by the column's alignment: (before, after).
pub(crate) fn split_pad(p: f64, align: Align, has_lead: bool, scale: f64) -> (f64, f64) {
    if !has_lead {
        return (0.0, p);
    }
    match align {
        Align::Right => (p, 0.0),
        Align::Center => {
            let before = round_device(p / 2.0, scale);
            (before, p - before)
        }
        Align::Left | Align::None => (0.0, p),
    }
}

impl MarkdownView {
    /// A new parse result arrived: tables and code blocks are re-checked.
    pub(crate) fn on_new_document(&self) {
        self.schedule_post();
    }

    /// An edit touched a padded table (found when the fixup maps the table
    /// states): hold its widths while the caret types in it.
    pub(crate) fn restart_hold_timer(&self) {
        if let Some(id) = self.hold_src.take() {
            id.remove();
        }
        let w = self.obj().downgrade();
        let id = glib::timeout_add_local_once(HOLD, move || {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                let _ = imp.hold_src.take();
                crate::bench::dispatch("hold", || {
                    let mut eng = imp.eng.borrow_mut();
                    if let Some((t, _)) = eng.hold.take()
                        && !t.is_empty()
                    {
                        eng.post_stale_in(t);
                    }
                    drop(eng);
                    imp.schedule_post();
                });
            }
        });
        *self.hold_src.borrow_mut() = Some(id);
        let mut eng = self.eng.borrow_mut();
        if eng.hold.is_none() {
            // The cell is found in the next fixup, where the document is current.
            eng.hold = Some((0..0, 0..0));
        }
    }

    /// Fixup: find the held cell after an edit; release it when the caret
    /// leaves the cell (the table then re-pads).
    pub(crate) fn check_hold(&self) {
        let caret = self.caret();
        let held = self.eng.borrow().hold.clone();
        let Some((table, cell)) = held else {
            return;
        };
        if table.is_empty() {
            let found = {
                let eng = self.eng.borrow();
                eng.doc.as_ref().and_then(|doc| {
                    // The table at the caret, found through its block.
                    doc.table_at(caret)
                        .and_then(|ti| doc.table(ti))
                        .and_then(|t| {
                            let row = t
                                .rows
                                .iter()
                                .find(|r| r.line.start <= caret && caret <= r.line.end)?;
                            // From after the opening pipe through the closing pipe.
                            let lo = row
                                .pipes
                                .iter()
                                .copied()
                                .filter(|&p| p < caret)
                                .max()
                                .map_or(row.line.start, |p| p + 1);
                            let hi = row
                                .pipes
                                .iter()
                                .copied()
                                .filter(|&p| p >= caret)
                                .min()
                                .unwrap_or(row.line.end);
                            Some((t.range.clone(), lo..hi + 1))
                        })
                })
            };
            self.eng.borrow_mut().hold = found;
            return;
        }
        if !(cell.start <= caret && caret < cell.end) {
            {
                let mut eng = self.eng.borrow_mut();
                eng.hold = None;
                eng.post_stale_in(table.clone());
            }
            if let Some(id) = self.hold_src.take() {
                id.remove();
            }
            self.schedule_post();
        }
    }

    /// After a width change with word wrap on: every table pads again once.
    /// Each stored hash is reset, so each table stops being current until it
    /// is padded; a global "re-pad everything" flag cleared only at the end of
    /// a pass restarted every pass that ran out of budget from the first table
    /// and never finished once a document had more tables than one pass pads.
    pub(crate) fn repad_after_resize(&self) {
        let mut eng = self.eng.borrow_mut();
        for t in eng.tables.settled() {
            t.hash = lmte_model::BlockSpan::NO_HASH;
        }
        eng.post_window = OverlayWindow::Full;
        drop(eng);
        self.schedule_post();
    }

    pub(crate) fn schedule_resize_repad(&self) {
        if self.mode.get() != ViewMode::Formatted {
            return;
        }
        if let Some(id) = self.resize_src.take() {
            id.remove();
        }
        let w = self.obj().downgrade();
        let id = glib::timeout_add_local_once(RESIZE_DEBOUNCE, move || {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                let _ = imp.resize_src.take();
                crate::bench::dispatch("resize", || imp.repad_after_resize());
            }
        });
        *self.resize_src.borrow_mut() = Some(id);
    }

    /// Zoom, font, theme or scale changed: clear the pad pool and re-pad.
    pub(crate) fn invalidate_pads(&self) {
        let b = self.buffer();
        let pads = self.with_tags(|t| t.pad_tags());
        self.applying.set(true);
        for (_, tag) in pads {
            b.remove_tag(&tag, &b.start_iter(), &b.end_iter());
        }
        self.applying.set(false);
        self.with_tags(|t| t.drop_all_pads());
        {
            let mut eng = self.eng.borrow_mut();
            eng.tables.clear();
            eng.dropped_pads.clear();
            eng.source_tables.clear();
            eng.post_window = OverlayWindow::Full;
        }
        self.reveal_stale.set(true);
        self.overlays_stale_in(None);
        self.schedule_fixup();
        self.schedule_post();
    }

    /// Fixup: counts of pad tags whose anchors were deleted, and unused tags.
    pub(crate) fn release_pads(&self) {
        let dropped = std::mem::take(&mut self.eng.borrow_mut().dropped_pads);
        if dropped.is_empty() {
            return;
        }
        self.with_tags(|t| {
            for u in dropped {
                t.pad_count_add(u, -1);
            }
            t.drop_unused_pads();
        });
    }

    /// Idle work after decoration: code highlighting and table pads near the
    /// viewport. Returns true when work remains. The budget is checked before
    /// every block and table once this pass did some work; a pass that finds
    /// nothing to do runs to its end (a table whose state is current costs a
    /// binary search and no text is read, so thousands of padded tables take
    /// well under a millisecond) but never past [`POST_HARD_STOP`]. A large
    /// code block is worked on in steps that keep to the budget themselves
    /// ([`crate::hl_inc`]); a small one waits for the next pass when it
    /// would not fit the time left.
    pub(crate) fn run_post(&self, budget: Duration) -> bool {
        if self.mode.get() != ViewMode::Formatted || self.eng.borrow().has_work() {
            return false;
        }
        self.near_post.set(false);
        let t0 = Instant::now();
        self.eng.borrow_mut().ensure_current();
        crate::prof::time("post: stale tables", || self.drop_stale_tables());
        crate::prof::time("post: stale highlights", || self.drop_stale_highlights());
        // Before any highlighting, so it never removes a new colour.
        let (stripped, more) = crate::prof::time("post: strip", || self.strip_highlights(t0));
        if more {
            return true;
        }
        let vis = self.visible_range();
        let span = vis.end.saturating_sub(vis.start).max(4096);
        let window = vis.start.saturating_sub(span)..vis.end + span;
        // Code blocks.
        let blocks: Vec<(CharRange, Option<String>)> = {
            let eng = self.eng.borrow();
            eng.doc.as_ref().map_or_else(Vec::new, |d| {
                d.code_blocks_overlapping(window.start, window.end)
                    .into_iter()
                    .map(|c| (c.content, c.lang))
                    .collect()
            })
        };
        let hard = budget.max(POST_HARD_STOP);
        let mut did = stripped;
        let over = |did: bool| {
            let t = t0.elapsed();
            (did && t >= budget) || t >= hard
        };
        for (content, lang) in blocks {
            if over(did) {
                return true;
            }
            let Some(lang) = lang.filter(|_| content.len() <= MAX_BLOCK) else {
                continue;
            };
            let _hl = crate::prof::Scope::new("highlight");
            if content.len() > crate::hl_inc::large() {
                let (d, more) = self.highlight_large(&content, &lang, t0, did);
                if more {
                    return true;
                }
                did = d;
            } else {
                let left = did.then(|| budget.saturating_sub(t0.elapsed()));
                match self.highlight_block(&content, &lang, left) {
                    Pass::Current => {}
                    Pass::Did => did = true,
                    Pass::Later => return true,
                }
            }
        }
        if self.release_large_scratch(t0) {
            return true;
        }
        // Tables: those near the viewport first, then the rest outward from
        // it. Every table is padded in the end, because one that never was
        // keeps its no-wrap rows, and a wide one far down the document would
        // give the whole view a horizontal scrollbar with word wrap on. A
        // pass that runs out of budget resumes where it stopped, unless the
        // document or the window changed (or `schedule_post` restarted it).
        let order = crate::prof::time("post: table order", || self.table_order(&window));
        let key = {
            let eng = self.eng.borrow();
            (eng.doc_gen, eng.log.seq(), window)
        };
        let from = match &self.eng.borrow().pad_resume {
            Some((k, next)) if *k == key => *next,
            _ => 0,
        };
        for (i, &ti) in order.iter().enumerate().skip(from) {
            if over(did) {
                self.eng.borrow_mut().pad_resume = Some((key, i));
                return true;
            }
            did |= crate::prof::time("pad_table", || self.pad_table_if_needed(ti));
        }
        let mut eng = self.eng.borrow_mut();
        eng.pad_resume = None;
        // Every table the window named is current: until a parse result,
        // an edit or a width, font or pool change names more, a pass looks
        // at none.
        eng.post_window = OverlayWindow::Clean;
        false
    }

    /// [`Self::run_post`] for the text near the screen only, while tag work is
    /// left elsewhere: a long document otherwise shows its first screen
    /// without colours and with ragged tables until all of it has its tags.
    /// Nearest the screen first; the complete pass still looks at everything
    /// and finds this done.
    pub(crate) fn post_near(&self, budget: Duration) {
        /// A table is measured in one go: none is begun after this much of
        /// the budget.
        const TABLE: u32 = 2;
        let t0 = Instant::now();
        self.eng.borrow_mut().ensure_current();
        self.drop_stale_tables();
        self.drop_stale_highlights();
        let (mut did, more) = self.strip_highlights(t0);
        if more {
            return;
        }
        let vis = self.visible_range();
        let away =
            |r: &CharRange| (r.start.saturating_sub(vis.end)).max(vis.start.saturating_sub(r.end));
        enum Work {
            Code(CharRange, String),
            Table(usize),
        }
        let near = self.eng.borrow().near.clone();
        let mut work: Vec<(usize, Work)> = Vec::new();
        {
            let eng = self.eng.borrow();
            let Some(doc) = eng.doc.as_ref() else {
                self.near_post.set(false);
                return;
            };
            // One large block at a time has its place kept: of several, the
            // first is coloured here.
            let mut large = false;
            for c in doc.code_blocks_overlapping(near.start, near.end) {
                let Some(lang) = c.lang.filter(|_| c.content.len() <= MAX_BLOCK) else {
                    continue;
                };
                let is_large = c.content.len() > crate::hl_inc::large();
                if is_large && std::mem::replace(&mut large, true) {
                    continue;
                }
                if !c.content.is_empty() && !eng.coloured(&c.content, near.end) {
                    work.push((away(&c.content), Work::Code(c.content, lang)));
                }
            }
            for i in doc.tables_overlapping(near.start, near.end) {
                if let Some(t) = doc.table_range(i)
                    && near.start <= t.start
                    && t.end <= near.end
                    && eng.table_state(&t).is_none()
                    && !eng.source_tables.contains(&i)
                {
                    work.push((away(&t), Work::Table(i)));
                }
            }
        }
        work.sort_by_key(|(d, _)| *d);
        for (_, w) in work {
            let used = t0.elapsed();
            if did && used >= budget {
                return;
            }
            match w {
                Work::Code(content, lang) if content.len() > crate::hl_inc::large() => {
                    let (d, more) = self.highlight_large(&content, &lang, t0, did);
                    if more {
                        return;
                    }
                    did = d;
                }
                Work::Code(content, lang) => {
                    let left = did.then(|| budget.saturating_sub(used));
                    match self.highlight_block(&content, &lang, left) {
                        Pass::Current => {}
                        Pass::Did => did = true,
                        Pass::Later => return,
                    }
                }
                Work::Table(i) => {
                    if did && used >= budget / TABLE {
                        return;
                    }
                    did |= self.pad_table_if_needed(i);
                }
            }
        }
        self.near_post.set(false);
    }

    /// The tables the post pass looks at (every table after a width, font
    /// or theme change; otherwise those in blocks parse results changed or
    /// edits touched since the last complete pass), nearest to `window`
    /// first.
    fn table_order(&self, window: &CharRange) -> Vec<usize> {
        let mut eng = self.eng.borrow_mut();
        // A pad freed since the last pass can make room for a table that
        // the full pool left unaligned, wherever it is.
        let pool = self.with_tags(|t| t.pad_pool_len());
        if pool < eng.pool_seen {
            eng.post_window = OverlayWindow::Full;
        }
        eng.pool_seen = pool;
        let Some(d) = eng.doc.as_ref() else {
            return Vec::new();
        };
        let distance = |t: &CharRange| {
            if t.end <= window.start {
                window.start - t.end
            } else {
                t.start.saturating_sub(window.end)
            }
        };
        let mut order: Vec<(usize, usize)> = match eng.post_tables() {
            None => d
                .table_ranges()
                .map(|(i, t, _)| (distance(&t), i))
                .collect(),
            Some(v) => v
                .into_iter()
                .filter_map(|i| d.table_range(i).map(|t| (distance(&t), i)))
                .collect(),
        };
        order.sort_unstable();
        order.into_iter().map(|(_, i)| i).collect()
    }

    /// Removes pads of tables that no longer exist (or changed range). Only
    /// a new document or an edit can make a state stale, so a pass with
    /// neither since the last check skips it, and only the states in the
    /// post window (the blocks those changed) are looked at.
    fn drop_stale_tables(&self) {
        let stale: Vec<TableState> = {
            let mut eng = self.eng.borrow_mut();
            let key = (eng.doc_gen, eng.log.seq());
            if eng.stale_tables_checked == Some(key) {
                return;
            }
            eng.stale_tables_checked = Some(key);
            let regions: Option<Vec<CharRange>> = match &eng.post_window {
                OverlayWindow::Full => None,
                OverlayWindow::Clean => Some(Vec::new()),
                OverlayWindow::Regions(_, v) => Some(v.clone()),
            };
            // A state is current when the document has a table with exactly
            // its range.
            let current = |eng: &crate::engine::Engine, r: &CharRange| {
                eng.doc.as_ref().is_some_and(|d| {
                    d.table_at(r.start)
                        .and_then(|i| d.table_range(i))
                        .is_some_and(|t| t == *r)
                })
            };
            match regions {
                None => {
                    let (keep, stale): (Vec<TableState>, Vec<TableState>) =
                        std::mem::take(eng.tables.settled())
                            .into_iter()
                            .partition(|t| current(&eng, &t.range));
                    *eng.tables.settled() = keep;
                    stale
                }
                Some(regions) => {
                    let mut gone: Vec<usize> = Vec::new();
                    for r in &regions {
                        let mut i = eng.tables.partition_point(|t| t.end < r.start);
                        while i < eng.tables.len() && eng.tables.range(i).start <= r.end {
                            if !current(&eng, &eng.tables.range(i)) {
                                gone.push(i);
                            }
                            i += 1;
                        }
                    }
                    gone.sort_unstable();
                    gone.dedup();
                    let mut stale = Vec::with_capacity(gone.len());
                    if !gone.is_empty() {
                        let v = eng.tables.settled();
                        for &i in gone.iter().rev() {
                            stale.push(v.remove(i));
                        }
                    }
                    stale
                }
            }
        };
        for t in stale {
            self.set_anchors(&t.anchors, &[]);
        }
    }

    /// What a table's pad state is keyed on (with its range): the table's
    /// source text. Not the block hash: the edit mapping and the reveal reset
    /// it to `NO_HASH` for reasons that do not move a column, and padding a
    /// wide table changes the reveal itself (it leaves source mode to
    /// measure), so a table keyed on it never looked current again and was
    /// padded over and over. Width, zoom, font, theme and scale changes force
    /// a re-pad on their own paths (the resize re-pad resets the stored
    /// hashes, `invalidate_pads` drops the states).
    fn table_hash(&self, t: &TableSpan) -> u64 {
        crate::prof::time("table_hash", || self.table_hash_now(t))
    }

    fn table_hash_now(&self, t: &TableSpan) -> u64 {
        use std::hash::{Hash, Hasher};
        let b = self.buffer();
        if t.range.end > b.char_count().max(0) as usize || t.range.is_empty() {
            return lmte_model::BlockSpan::NO_HASH;
        }
        let text = b.slice(
            &b.iter_at_offset(t.range.start as i32),
            &b.iter_at_offset(t.range.end as i32),
            true,
        );
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.as_str().hash(&mut h);
        // The rows, cells and pipes the pads were computed from, relative to
        // the table's start: a table padded from a document mapped through
        // edits (before their parse result came) can have other cells than
        // the parse of the same text, and must not look current then.
        let rel = |o: usize| o.wrapping_sub(t.range.start);
        for row in &t.rows {
            (row.delimiter, rel(row.line.start), rel(row.line.end)).hash(&mut h);
            for c in &row.cells {
                (rel(c.start), rel(c.end)).hash(&mut h);
            }
            row.pipes
                .iter()
                .map(|&p| rel(p))
                .for_each(|p| p.hash(&mut h));
            u8::MAX.hash(&mut h);
        }
        match h.finish() {
            lmte_model::BlockSpan::NO_HASH => 1,
            x => x,
        }
    }

    /// Pads table `ti` unless its state is current. Returns true when it did
    /// work. A state stays current until an edit touches its table (then the
    /// table's text is hashed once more: an edit and its undo leave it
    /// current), a resize resets its hash, or the pad pool it was missing
    /// room in shrinks.
    fn pad_table_if_needed(&self, ti: usize) -> bool {
        let range = match self
            .eng
            .borrow()
            .doc
            .as_ref()
            .and_then(|d| d.table_range(ti))
        {
            Some(t) if !t.is_empty() => t,
            _ => return false,
        };
        if let Some((held, _)) = self.eng.borrow().hold.as_ref()
            && (held.is_empty() || *held == range)
        {
            return false;
        }
        let state = {
            let mut eng = self.eng.borrow_mut();
            eng.table_state(&range).map(|i| {
                let t = &eng.tables.settled()[i];
                (i, t.hash, t.edited, t.mode, t.pool_len)
            })
        };

        // An unaligned table (the pool was full) is tried again only once the
        // pool has shrunk since: retrying whenever any slot is free would pad
        // it again on every pass when it needs more values than are free.
        let pool_ok = |mode: TableMode, pool_len: usize| {
            mode != TableMode::Unaligned || self.with_tags(|t| t.pad_pool_len()) >= pool_len
        };
        let mut hash = None;
        if let Some((i, h, edited, mode, pool_len)) = state
            && h != lmte_model::BlockSpan::NO_HASH
        {
            if !edited && pool_ok(mode, pool_len) {
                return false;
            }
            if edited {
                let table = self.eng.borrow().doc.as_ref().and_then(|d| d.table(ti));
                let Some(table) = table else {
                    return false;
                };
                let now = self.table_hash(&table);
                if now == h {
                    self.eng.borrow_mut().tables.settled()[i].edited = false;
                    if pool_ok(mode, pool_len) {
                        return false;
                    }
                }
                hash = Some(now);
            }
        }
        let Some(table) = self.eng.borrow().doc.as_ref().and_then(|d| d.table(ti)) else {
            return false;
        };
        let hash = hash.unwrap_or_else(|| self.table_hash(&table));
        self.pad_table(ti, &table, hash);
        true
    }

    /// Applies `want` in place of `have` (both sorted (offset, units)), updating
    /// the pool counts. Returns false when the pool had no room for a value.
    fn set_anchors(&self, have: &[(usize, i32)], want: &[(usize, i32)]) -> bool {
        let b = self.buffer();
        let len = b.char_count().max(0) as usize;
        debug_assert!(have.is_sorted() && want.is_sorted());
        let mut ok = true;
        let mut tags = self.tags.borrow_mut();
        let tags = tags.as_mut().expect("tags");
        self.applying.set(true);
        for &(off, units) in have {
            if want.binary_search(&(off, units)).is_ok() || off >= len {
                if off >= len {
                    tags.pad_count_add(units, -1);
                }
                continue;
            }
            if let Some(tag) = tags.existing(TagKind::Pad(units)) {
                b.remove_tag(
                    &tag,
                    &b.iter_at_offset(off as i32),
                    &b.iter_at_offset(off as i32 + 1),
                );
            }
            tags.pad_count_add(units, -1);
        }
        for &(off, units) in want {
            if have.binary_search(&(off, units)).is_ok() || off >= len {
                continue;
            }
            match tags.pad_tag(units) {
                Some(tag) => {
                    b.apply_tag(
                        &tag,
                        &b.iter_at_offset(off as i32),
                        &b.iter_at_offset(off as i32 + 1),
                    );
                    tags.pad_count_add(units, 1);
                }
                None => ok = false,
            }
        }
        self.applying.set(false);
        tags.drop_unused_pads();
        ok
    }

    /// The natural closing-pipe positions, with the pads `anchors` (sorted) on.
    fn measure(&self, table: &TableSpan, anchors: &[(usize, i32)]) -> Vec<Naturals> {
        let obj = self.obj();
        let b = self.buffer();
        let mut rows = Vec::with_capacity(table.rows.len());
        for row in &table.rows {
            let mut nat: Naturals = Vec::with_capacity(row.cells.len());
            if row.delimiter {
                // The `|---|` row is shrunk and drawn over: it sets no column
                // width and gets no pads (at full size, when the caret
                // reveals it, pads computed for its shrunk text would push
                // its pipes past the table).
                nat.resize(row_anchors(row).len(), None);
                rows.push(nat);
                continue;
            }
            // The row's pads up to the pipe looked at (pipes are in order).
            let first = anchors.partition_point(|(o, _)| *o < row.line.start);
            let mut pads = anchors[first..].iter().peekable();
            let mut before = 0.0;
            for slot in row_anchors(row) {
                let Some((pipe, _)) = slot else {
                    nat.push(None);
                    continue;
                };
                let (rect, _) = obj.cursor_locations(Some(&b.iter_at_offset(pipe as i32)));
                while let Some((o, u)) = pads.next_if(|(o, _)| *o < pipe) {
                    before += effect_px(*o, *u, row.line.start);
                }
                nat.push(Some(f64::from(rect.x()) - before));
            }
            rows.push(nat);
        }
        rows
    }

    fn pad_table(&self, ti: usize, table: &TableSpan, hash: u64) {
        let old = {
            let mut eng = self.eng.borrow_mut();
            let pos = eng.table_state(&table.range);
            pos.map(|p| eng.tables.settled().remove(p))
        };
        let old_anchors = old.as_ref().map(|s| s.anchors.clone()).unwrap_or_default();
        if table.oversized {
            self.set_anchors(&old_anchors, &[]);
            self.store_table(table, hash, TableMode::Source, Vec::new());
            return;
        }
        // Measure in normal mode: leave source mode first.
        let was_source = self.eng.borrow_mut().source_tables.remove(&ti);
        if was_source {
            self.reveal_stale.set(true);
            self.overlays_stale_in(Some(table.range.clone()));
            self.update_reveal();
            self.update_overlays();
        }
        let scale = self.device_scale();
        let naturals = crate::prof::time("pad: measure", || self.measure(table, &old_anchors));
        let targets = column_targets(&naturals);
        let obj = self.obj();
        let col_right = f64::from(obj.width() - obj.right_margin());
        let width = targets.last().copied().unwrap_or(0.0);
        let wrap = self.appearance.borrow().word_wrap;
        if wrap && obj.width() > 0 && width > col_right {
            self.set_anchors(&old_anchors, &[]);
            self.eng.borrow_mut().source_tables.insert(ti);
            self.reveal_stale.set(true);
            self.overlays_stale_in(Some(table.range.clone()));
            self.update_reveal();
            self.update_overlays();
            self.store_table(table, hash, TableMode::Source, Vec::new());
            return;
        }
        let mut want = self.anchors_for(table, &naturals, &targets, scale);
        if !crate::prof::time("pad: apply", || self.set_anchors(&old_anchors, &want)) {
            let fallback: Vec<(usize, i32)> = want.clone();
            self.set_anchors(&fallback, &[]);
            self.store_table(table, hash, TableMode::Unaligned, Vec::new());
            return;
        }
        // Correct what rounding or Pango's spacing distribution left over.
        let measured = crate::prof::time("pad: measure again", || self.measure(table, &[]));
        let mut fixed = want.clone();
        let mut new = Vec::new();
        let mut changed = false;
        for (r, row) in table.rows.iter().enumerate() {
            let slots = row_anchors(row);
            for (i, slot) in slots.iter().enumerate() {
                let (Some((_, after)), Some(&t), Some(Some(x))) =
                    (slot, targets.get(i), measured.get(r).and_then(|m| m.get(i)))
                else {
                    continue;
                };
                // A right-aligned cell is corrected in front of its text.
                let right = table.align.get(i) == Some(&Align::Right);
                let anchor = &match lead_anchor(row, i) {
                    Some(l) if right => l,
                    _ => *after,
                };
                let err = round_device(t - x, scale);
                if err.abs() < 1.0 / scale.max(1.0) {
                    continue;
                }
                let more = px_to_units(err) * factor(*anchor, row.line.start);
                match want.binary_search_by_key(anchor, |(o, _)| *o) {
                    Ok(p) => fixed[p].1 += more,
                    Err(_) => new.push((*anchor, more)),
                }
                changed = true;
                // Later columns of the row move with this one: re-measure next time.
                break;
            }
        }
        if changed {
            fixed.append(&mut new);
            fixed.retain(|(_, u)| *u > 0);
            fixed.sort_unstable();
            if !self.set_anchors(&want, &fixed) {
                self.set_anchors(&fixed, &[]);
                self.store_table(table, hash, TableMode::Unaligned, Vec::new());
                return;
            }
            want = fixed;
        }
        self.store_table(table, hash, TableMode::Aligned, want);
    }

    fn anchors_for(
        &self,
        table: &TableSpan,
        naturals: &[Naturals],
        targets: &[f64],
        scale: f64,
    ) -> Vec<(usize, i32)> {
        let mut want: Vec<(usize, i32)> = Vec::new();
        for (row, nat) in table.rows.iter().zip(naturals) {
            let pads = row_pads(nat, targets, scale);
            for (i, (slot, p)) in row_anchors(row).into_iter().zip(pads).enumerate() {
                let Some((_, after)) = slot else {
                    continue;
                };
                if p <= 0.0 {
                    continue;
                }
                let lead = lead_anchor(row, i);
                let align = table.align.get(i).copied().unwrap_or(Align::None);
                let (before, rest) = split_pad(p, align, lead.is_some(), scale);
                for (anchor, px) in [(lead, before), (Some(after), rest)] {
                    let Some(anchor) = anchor.filter(|_| px > 0.0) else {
                        continue;
                    };
                    let u = px_to_units(px) * factor(anchor, row.line.start);
                    want.push((anchor, u));
                }
            }
        }
        // Two cells can share an anchor: it gets both pads.
        want.sort_unstable();
        want.dedup_by(|b, a| {
            let same = a.0 == b.0;
            if same {
                a.1 += b.1;
            }
            same
        });
        want
    }

    fn store_table(
        &self,
        table: &TableSpan,
        hash: u64,
        mode: TableMode,
        anchors: Vec<(usize, i32)>,
    ) {
        let pool_len = self.with_tags(|t| t.pad_pool_len());
        let mut eng = self.eng.borrow_mut();
        eng.tables.insert(TableState {
            range: table.range.clone(),
            hash,
            mode,
            anchors,
            pool_len,
            edited: false,
        });
        drop(eng);
        self.obj().queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_take_the_widest_cell_per_column() {
        // Row natural closing-pipe x: header | a long cell | short.
        let rows = vec![
            vec![Some(50.0), Some(90.0), Some(120.0)],
            vec![Some(70.0), Some(100.0), Some(110.0)],
            vec![Some(40.0), Some(140.0), None],
        ];
        let t = column_targets(&rows);
        // Column 0: widest is 70. Column 1: widest cell is 140 - 40 = 100.
        // Column 2: widest is 120 - 90 = 30.
        assert_eq!(t, vec![70.0, 170.0, 200.0]);
    }

    #[test]
    fn pads_land_every_pipe_on_its_target_and_are_never_negative() {
        let rows = vec![
            vec![Some(50.0), Some(90.0), Some(120.0)],
            vec![Some(70.0), Some(100.0), Some(110.0)],
            vec![Some(40.0), Some(140.0), None],
        ];
        let t = column_targets(&rows);
        for r in &rows {
            let p = row_pads(r, &t, 1.0);
            assert!(p.iter().all(|&x| x >= 0.0));
            let mut shift = 0.0;
            for (i, n) in r.iter().enumerate() {
                if let Some(n) = n {
                    shift += p[i];
                    assert_eq!(n + shift, t[i], "row {r:?} col {i}");
                }
            }
        }
    }

    #[test]
    fn rounding_is_to_device_pixels_without_drift() {
        // Fractional naturals at scale 2: pads are multiples of 0.5 and each
        // pipe lands within half a device pixel of its target.
        let rows = vec![
            vec![Some(10.3), Some(20.6), Some(31.1)],
            vec![Some(12.9), Some(25.2), Some(33.3)],
        ];
        let t = column_targets(&rows);
        for r in &rows {
            let p = row_pads(r, &t, 2.0);
            let mut shift = 0.0;
            for (i, n) in r.iter().enumerate() {
                assert_eq!((p[i] * 2.0).fract(), 0.0);
                shift += p[i];
                assert!((n.expect("set") + shift - t[i]).abs() <= 0.25 + 1e-9);
            }
        }
        assert_eq!(round_device(1.26, 2.0), 1.5);
        assert_eq!(round_device(1.24, 1.0), 1.0);
    }

    #[test]
    fn pads_split_by_column_alignment() {
        assert_eq!(split_pad(10.0, Align::Right, true, 1.0), (10.0, 0.0));
        assert_eq!(split_pad(10.0, Align::Center, true, 1.0), (5.0, 5.0));
        assert_eq!(split_pad(7.0, Align::Center, true, 1.0), (4.0, 3.0));
        assert_eq!(split_pad(7.0, Align::Center, true, 2.0), (3.5, 3.5));
        assert_eq!(split_pad(10.0, Align::Left, true, 1.0), (0.0, 10.0));
        assert_eq!(split_pad(10.0, Align::None, true, 1.0), (0.0, 10.0));
        // No space in front of the text: everything after it.
        assert_eq!(split_pad(10.0, Align::Right, false, 1.0), (0.0, 10.0));
    }

    #[test]
    fn the_lead_anchor_is_the_space_after_the_opening_pipe() {
        use lmte_model::TableRowSpan;
        // "| ab | c|" offsets: 0 '|', 1 ' ', 2 'a', 3 'b', 4 ' ', 5 '|', 6 ' ', 7 'c', 8 '|'
        let row = TableRowSpan {
            line: 0..10,
            cells: vec![2..4, 7..8],
            pipes: vec![0, 5, 8],
            header: false,
            delimiter: false,
        };
        assert_eq!(lead_anchor(&row, 0), Some(1));
        assert_eq!(lead_anchor(&row, 1), Some(6));
        // "|ab|" (text touches the pipe) and an empty cell have none.
        let tight = TableRowSpan {
            line: 0..5,
            cells: vec![1..3, 4..4],
            pipes: vec![0, 3, 4],
            header: false,
            delimiter: false,
        };
        assert_eq!(lead_anchor(&tight, 0), None);
        assert_eq!(lead_anchor(&tight, 1), None);
    }

    #[test]
    fn anchors_prefer_the_space_before_the_pipe() {
        use lmte_model::TableRowSpan;
        // "| ab | c|" offsets: 0 '|', 1 ' ', 2 'a', 3 'b', 4 ' ', 5 '|', 6 ' ', 7 'c', 8 '|'
        let row = TableRowSpan {
            line: 0..10,
            cells: vec![2..4, 7..8],
            pipes: vec![0, 5, 8],
            header: false,
            delimiter: false,
        };
        let a = row_anchors(&row);
        assert_eq!(a, vec![Some((5, 4)), Some((8, 5))]);
        // A delimiter row "|---|---|": anchors are the previous pipes.
        let delim = TableRowSpan {
            line: 0..10,
            cells: vec![1..4, 5..8],
            pipes: vec![0, 4, 8],
            header: false,
            delimiter: true,
        };
        assert_eq!(row_anchors(&delim), vec![Some((4, 0)), Some((8, 4))]);
        // No leading pipe and no space: the last character is the anchor.
        let bare = TableRowSpan {
            line: 0..5,
            cells: vec![0..2, 3..4],
            pipes: vec![2],
            header: false,
            delimiter: false,
        };
        assert_eq!(row_anchors(&bare), vec![Some((2, 1)), None]);
    }
}
