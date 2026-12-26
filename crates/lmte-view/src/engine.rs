//! The view's bookkeeping, without GTK: the edit log, the applied-tag models,
//! the current document mapped to buffer coordinates, dirty ranges, the reveal
//! state and the queue of pending tag work.
//!
//! Every buffer edit goes through [`Engine::on_edit`] (from the buffer's
//! insert-text / delete-range after-handlers). It mirrors the edit in every
//! applied-tag model (GTK moves tags the same way, [`GTK_GRAVITY`]) and logs
//! it. Everything else is mapped through the logged edits in one batch:
//! the pending work, inserted and stray ranges, footprints, highlight and
//! table state by [`Engine::catch_up`], the document by
//! [`Engine::ensure_current`]. So a burst of thousands of edits (Replace All,
//! its undo) costs one pass over each structure, not one per edit.
//!
//! The document is block-relative ([`BlockDoc`]): mapping an edit touches
//! the items of the blocks it hits and moves the blocks after it with one
//! lazily applied shift, so a keystroke costs the same in a 2 MB file as in
//! a 100 KB one. Its line-layout items travel inside it as extras, tagged
//! with an index into [`Engine::layout_keys`].

use crate::layout::LayoutKey;
use crate::ranges;
use crate::tags::{TagKind, Tags};
use lmte_links::LinkTarget;
use lmte_model::applied::{AppliedModel, BlockPatch};
use lmte_model::edit::{
    Edit, EditLog, EditMap, GTK_GRAVITY, edits_touch, map_offset, map_range_shrink,
    map_range_shrink_through,
};
use lmte_model::{BlockDoc, CharRange, DecorationKind, Document, GroupId, Role, Span};
use std::collections::{BTreeSet, HashMap, VecDeque};

/// Past this many edits since the document was last mapped (Replace All,
/// the undo of a large action), the pre-redraw fixup leaves the mapping to
/// a dispatch of its own instead of doing both at once.
pub(crate) const BULK_MAP: usize = 256;

/// Size of the chunks a large document is decorated in, in characters.
pub(crate) const CHUNK: usize = 128 * 1024;
/// A chunk is diffed in one call only if it holds at most this many spans
/// (the target's) and applied intervals (the model's), estimated from its
/// blocks; a denser one is cut in two at a block boundary until it does (or
/// is one block). The diff costs about 0.1 µs per span or interval on the
/// T480, so a chunk's diff stays near 2 ms and its slice under 8 ms on any
/// input; 128K characters of agent text hold about 10,000.
pub(crate) const DIFF_COST: usize = 20_000;
/// Over this many changed characters, a parse result also refreshes the
/// overlay layers everywhere.
pub(crate) const SMALL_CHANGE: usize = 64 * 1024;
/// Changed regions closer than this are diffed as one chunk (the unchanged
/// blocks between them are skipped by hash).
const REGION_GAP: usize = 8 * 1024;

fn meets(a: &CharRange, b: &CharRange) -> bool {
    a.start < b.end && a.end > b.start
}

/// One pending tag change of the main layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub add: bool,
    pub range: CharRange,
    pub role: Role,
}

/// A highlighted code block: where its highlight tags are.
#[derive(Clone, Debug)]
pub(crate) struct HlBlock {
    pub range: CharRange,
    /// Hash of a small block's text, language and theme, or
    /// [`HlBlock::OUTDATED`] once an edit touched it: an undo can bring the
    /// text back, but not its colours.
    pub key: u64,
    /// Set for a block highlighted in steps ([`crate::hl_inc`]).
    pub large: Option<Large>,
}

impl HlBlock {
    /// The key no text has.
    pub const OUTDATED: u64 = 0;

    /// The colours are to be looked at again.
    fn outdate(&mut self) {
        self.key = Self::OUTDATED;
        if let Some(l) = &mut self.large {
            l.done = false;
        }
    }
}

/// The state of a large code block's highlight.
#[derive(Clone, Debug)]
pub(crate) struct Large {
    pub lang: String,
    /// The colours are complete and no edit touched the block since.
    pub done: bool,
}

/// How a table is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableMode {
    /// Pads applied, grid drawn.
    Aligned,
    /// No pads (the pad pool is full): grid drawn per row.
    Unaligned,
    /// Wider than the column with word wrap on: monospace source, pipes shown.
    Source,
}

/// Padding state of one table, in current coordinates.
#[derive(Clone, Debug)]
pub(crate) struct TableState {
    pub range: CharRange,
    /// Hash of the table's source text when it was last padded.
    pub hash: u64,
    pub mode: TableMode,
    /// Pad anchors: (character offset, Pango units), sorted by offset.
    pub anchors: Vec<(usize, i32)>,
    /// Distinct pad values in the pool when this state was stored.
    pub pool_len: usize,
    /// An edit touched the table since `hash` was taken: its text must be
    /// hashed again before the state counts as current.
    pub edited: bool,
}

/// Table states sorted by range. Those from `step_at` on carry one pending
/// shift of their range and anchors (two's complement), so an edit maps the
/// states it touches and moves the rest at the cost of the states between the
/// shift's old and new place: a keystroke costs O(log tables), not every
/// table after it. Readers that walk or change the states take them settled.
#[derive(Clone, Debug, Default)]
pub(crate) struct TableStates {
    v: Vec<TableState>,
    step_at: usize,
    step: usize,
}

impl TableStates {
    fn shift(t: &mut TableState, d: usize) {
        t.range = t.range.start.wrapping_add(d)..t.range.end.wrapping_add(d);
        for (off, _) in &mut t.anchors {
            *off = off.wrapping_add(d);
        }
    }

    fn move_step(&mut self, k: usize) {
        let k = k.min(self.v.len());
        if self.step != 0 {
            let d = self.step;
            if k > self.step_at {
                for t in &mut self.v[self.step_at..k] {
                    Self::shift(t, d);
                }
            } else {
                for t in &mut self.v[k..self.step_at] {
                    Self::shift(t, d.wrapping_neg());
                }
            }
        }
        self.step_at = k;
        if k == self.v.len() {
            self.step = 0;
        }
    }

    /// The states with every pending shift applied.
    pub fn settled(&mut self) -> &mut Vec<TableState> {
        let n = self.v.len();
        self.move_step(n);
        &mut self.v
    }

    pub fn len(&self) -> usize {
        self.v.len()
    }

    /// A settled copy of the states (tests).
    #[cfg(test)]
    pub fn states(&self) -> Vec<TableState> {
        self.clone().settled().clone()
    }

    pub fn clear(&mut self) {
        *self = TableStates::default();
    }

    /// The range of state `i`.
    pub fn range(&self, i: usize) -> CharRange {
        let r = &self.v[i].range;
        if i >= self.step_at {
            r.start.wrapping_add(self.step)..r.end.wrapping_add(self.step)
        } else {
            r.clone()
        }
    }

    pub fn has_anchors(&self, i: usize) -> bool {
        !self.v[i].anchors.is_empty()
    }

    /// Number of states whose range satisfies `pred` (true on a prefix).
    pub fn partition_point(&self, pred: impl Fn(&CharRange) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.v.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if pred(&self.range(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// GTK's edit `e` through the states: the ones near it are mapped and
    /// checked (an edit at either end of a table counts: it changes its first
    /// or last row's text), the ones after it move. Anchors an edit deletes
    /// go to `dropped`. Returns true when an edit touched a table.
    fn on_edit(&mut self, e: &Edit, dropped: &mut Vec<i32>) -> bool {
        if self.v.is_empty() {
            return false;
        }
        let a = e.offset;
        let b = a.saturating_add(e.removed);
        // States whose `start - 1 ..= end + 1` meets `[a, b]`.
        let i0 = self.partition_point(|r| r.end + 1 < a);
        let mut i1 = i0 + {
            let (mut lo, mut hi) = (i0, self.v.len());
            while lo < hi {
                let mid = (lo + hi) / 2;
                if self.range(mid).start.saturating_sub(1) <= b {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo - i0
        };
        let mut edited = false;
        if i1 > i0 {
            if self.step_at < i1 {
                self.move_step(i1);
            }
            let one = std::slice::from_ref(e);
            for t in &mut self.v[i0..i1] {
                let near = t.range.start.saturating_sub(1)..t.range.end + 1;
                if edits_touch(&near, one, GTK_GRAVITY) {
                    t.edited = true;
                    edited = true;
                }
                t.range = map_range_shrink(&t.range, e, GTK_GRAVITY);
                let before = dropped.len();
                t.anchors
                    .retain_mut(|(off, units)| match map_offset(*off, e) {
                        Some(n) => {
                            *off = n;
                            true
                        }
                        None => {
                            dropped.push(*units);
                            false
                        }
                    });
                // A pad deleted with its anchor character does not come back
                // with an undo (GtkSourceView inserts plain text), so the
                // table's text hashing as before no longer means its pads
                // are current: it is padded again.
                if dropped.len() > before {
                    t.hash = lmte_model::BlockSpan::NO_HASH;
                }
            }
            // A state left without range and anchors is gone.
            let mut k = i0;
            let mut end = i1;
            while k < end {
                let t = &self.v[k];
                if t.range.start >= t.range.end && t.anchors.is_empty() {
                    self.v.remove(k);
                    end -= 1;
                    if self.step_at > k {
                        self.step_at -= 1;
                    }
                } else {
                    k += 1;
                }
            }
            i1 = end;
        }
        // The states after the edit move.
        let d = e.inserted.wrapping_sub(e.removed);
        if d != 0 && i1 < self.v.len() {
            self.move_step(i1);
            self.step = self.step.wrapping_add(d);
        }
        edited
    }

    /// The states meeting `regions` (sorted, in the states' coordinates)
    /// must have their table hashed again before they count as current.
    pub fn mark_edited_in(&mut self, regions: &[CharRange]) {
        for r in regions {
            let mut i = self.partition_point(|t| t.end < r.start);
            while i < self.v.len() && self.range(i).start <= r.end {
                self.v[i].edited = true;
                i += 1;
            }
        }
    }

    /// Inserts `t` in range order.
    pub fn insert(&mut self, t: TableState) {
        let v = self.settled();
        let at = v.partition_point(|s| (s.range.start, s.range.end) < (t.range.start, t.range.end));
        v.insert(at, t);
    }
}

#[derive(Default)]
pub(crate) struct Engine {
    pub log: EditLog,
    /// Role tags actually in the buffer.
    pub model: AppliedModel,
    /// The Dim tag (stored under `Role::Hidden`).
    pub dim: AppliedModel,
    /// The refused-link tag (stored under `Role::Link`).
    pub refused: AppliedModel,
    /// The table-source monospace tag (stored under `Role::TableRow`).
    pub mono: AppliedModel,
    /// The shrunk delimiter rows of drawn tables (stored under `Role::TableRow`).
    pub delim: AppliedModel,
    /// Line-layout tags (list indents inside containers, task-bracket pads),
    /// stored under slot roles ([`crate::tags::slot_role`]).
    pub layout: AppliedModel,
    /// Log sequence number the queue, items, inserted and stray ranges,
    /// footprints, highlight blocks, table states and hold are mapped to.
    pub aux_seq: u64,
    /// An edit touched a padded table since the fixup last looked (its
    /// widths are held while the caret types in it).
    pub table_edited: bool,

    /// The last parse result, mapped to current coordinates up to `doc_seq`.
    /// Spans of revealed groups are moved out into `revealed`. Its extras are
    /// the line-layout items.
    pub doc: Option<BlockDoc>,
    pub doc_seq: u64,
    /// Snapshot sequence number of the parse `doc` came from.
    pub doc_snapshot: u64,
    /// Snapshot sequence number of the newest result whose tag and post
    /// work finished.
    pub formatted: Option<u64>,
    /// Ranges where existing tags are left alone until the next parse.
    pub doc_dirty: Vec<CharRange>,
    /// Edit footprints since the document's snapshot (links and tasks inside
    /// one are not trusted until the next parse).
    pub touched: Vec<CharRange>,
    /// Keys of the document's line-layout items: an extra tagged `i` is an
    /// item with key `layout_keys[i]`.
    pub layout_keys: Vec<LayoutKey>,
    /// The revealed hiding spans live on the document's shelf
    /// ([`BlockDoc::shelve`]): out of its spans, mapped with their block. These
    /// are the ones the caret's groups reveal, sorted by [`span_key`]; the
    /// others belong to source tables.
    pub caret_revealed: Vec<Span>,
    /// Tables whose markers are on the shelf (`source_tables` as of the last
    /// reveal update).
    pub shelved_tables: BTreeSet<usize>,
    /// Groups revealed by the caret.
    pub active: Vec<GroupId>,
    /// The regions the last reveal change re-diffed, at log sequence number
    /// `.0`: the Dim and delimiter-row overlays are refreshed there only.
    pub reveal_changed: Option<(u64, Vec<CharRange>)>,
    /// Indices into `doc.tables` shown as monospace source.
    pub source_tables: BTreeSet<usize>,
    /// Where the overlay layers need a re-diff since they were last
    /// refreshed.
    pub overlay_window: OverlayWindow,
    pub targets: HashMap<String, LinkTarget>,
    /// Snapshot sequence number of the parse in flight.
    pub inflight_seq: Option<u64>,

    /// Ranges still to diff, in priority order.
    pub queue: VecDeque<CharRange>,
    /// Where the last parse result can differ from the tags applied: the
    /// blocks that changed, the dirty ranges of both documents and the
    /// links classified anew ([`Engine::take_result`]); only these are
    /// diffed.
    pub result_regions: Vec<CharRange>,
    /// A whole-document diff is due (a result with few changed blocks).
    pub full_diff: bool,
    /// The pending items came from a whole-document diff.
    pub items_from_full: bool,
    /// Test overrides of [`CHUNK`] and [`SMALL_CHANGE`].
    pub tune: Option<(usize, usize)>,
    /// Test override of [`DIFF_COST`].
    pub diff_tune: Option<usize>,
    /// Test override of the overlay changes applied at once (see
    /// `pipeline::OVERLAY_NOW`).
    pub overlay_tune: Option<usize>,
    /// Items of a diff being applied in slices, sorted by start.
    pub items: VecDeque<Item>,
    /// Overlay changes too many to apply at once (a new large document),
    /// applied in slices after the main items: visible ones first.
    pub overlay_items: VecDeque<(Layer, Item)>,
    /// The region the pending items came from.
    pub items_region: Option<CharRange>,
    /// The text whose work comes first ([`Engine::prioritize`]).
    pub near: CharRange,

    /// Inserted text not yet cleaned of hiding tags.
    pub inserted: Vec<CharRange>,
    /// Hiding tags inserted text inherited away from the screen, not
    /// removed yet (sorted by start): the tag slices remove them, and a
    /// scroll removes those it brings on screen first.
    pub unstripped: Vec<(CharRange, TagKind)>,
    /// LMTE tags GTK applied on its own (insert_range), to clear.
    pub strays: Vec<(CharRange, TagKind)>,

    pub hl_blocks: Vec<HlBlock>,
    /// What the large block's scratch buffer holds of the text.
    pub hl_built: Option<crate::hl_inc::Built>,
    /// Text whose highlight tags are to be removed.
    pub hl_strip: Vec<CharRange>,
    /// `(doc_gen, log sequence number)` of the last stale-highlight check.
    pub stale_hl_checked: Option<(u64, u64)>,
    /// Sorted by range start (tables never overlap).
    pub tables: TableStates,
    /// Pad units of anchors that edits deleted (their counts drop).
    pub dropped_pads: Vec<i32>,
    /// Where an interrupted table pass resumes: ((document generation, log
    /// sequence number, window), position in the nearest-first order).
    pub pad_resume: Option<((u64, u64, CharRange), usize)>,
    /// Distinct pad values in the pool at the last table pass.
    pub pool_seen: usize,
    /// Bumped by every parse result taken.
    pub doc_gen: u64,
    /// `(doc_gen, log sequence number)` of the last stale-table check: a
    /// table state can only go stale with a new document or an edit.
    pub stale_tables_checked: Option<(u64, u64)>,
    /// Where tables may need their pads checked (dropped as stale, padded
    /// again) since the last complete table pass: the blocks parse results
    /// changed and the places edits touched. `Full` after a width, font or
    /// theme change; `Clean` when nothing changed, so a pass after a parse
    /// result costs the changed tables, not every table.
    pub post_window: OverlayWindow,
    /// The blocks of the parse `doc` came from, in its snapshot's
    /// coordinates (`doc_snapshot`): the next parse is compared with them on
    /// the worker ([`crate::worker::Base`]).
    pub base_blocks: Option<std::sync::Arc<Vec<lmte_model::BlockSpan>>>,
    /// A table whose widths are held while the caret types in it:
    /// (table range, held cell including its closing pipe). An empty table
    /// range means "find the cell at the caret in the next fixup".
    pub hold: Option<(CharRange, CharRange)>,
}

impl Engine {
    /// Forgets everything (text replaced, or leaving Formatted view).
    pub fn reset(&mut self) {
        let (tune, overlay_tune, diff_tune) = (self.tune, self.overlay_tune, self.diff_tune);
        *self = Engine::default();
        self.tune = tune;
        self.overlay_tune = overlay_tune;
        self.diff_tune = diff_tune;
    }

    /// Text inserted where two highlighted ranges meet (a deletion joined
    /// them) took the colour on both sides of it, but lies in neither: it is
    /// to be stripped. Text inserted inside one is that block's.
    fn strip_between(&mut self, mut inserted: Vec<CharRange>) {
        ranges::normalize(&mut inserted);
        // Whether a highlighted range ends before it, and one starts after.
        let mut met = vec![(false, false); inserted.len()];
        for r in (self.hl_blocks.iter().map(|h| &h.range)).chain(&self.hl_strip) {
            if r.start < r.end {
                if let Ok(i) = inserted.binary_search_by_key(&r.end, |x| x.start) {
                    met[i].0 = true;
                }
                if let Ok(i) = inserted.binary_search_by_key(&r.start, |x| x.end) {
                    met[i].1 = true;
                }
            }
        }
        let between = inserted.into_iter().zip(met);
        self.hl_strip
            .extend(between.filter(|(_, m)| *m == (true, true)).map(|(r, _)| r));
    }

    /// The highlight tags on `r` are not what they were: a large block
    /// there is painted again.
    pub fn lose_highlight(&mut self, r: &CharRange) {
        if let Some(b) = &mut self.hl_built {
            b.lose(r);
        }
        for h in &mut self.hl_blocks {
            if h.range.start < r.end && h.range.end > r.start {
                h.outdate();
            }
        }
    }

    /// Every highlight tag is gone.
    pub fn forget_highlight(&mut self) {
        self.hl_blocks.clear();
        self.hl_built = None;
        self.hl_strip.clear();
    }

    /// Changes larger than this are diffed chunk by chunk.
    pub fn small_change(&self) -> usize {
        self.tune.map_or(SMALL_CHANGE, |t| t.1)
    }

    /// Mirrors one buffer edit. Only the applied-tag models move now (GTK
    /// moves its tags with every edit, and the models must agree at every
    /// moment); everything else is mapped in one batch by
    /// [`Engine::catch_up`], so a burst of edits (Replace All: thousands of
    /// them) costs O((items + edits) log edits) instead of O(items x edits).
    pub fn on_edit(&mut self, e: Edit) {
        self.log.push(e);
        self.model.on_edit(&e);
        self.dim.on_edit(&e);
        self.refused.on_edit(&e);
        self.mono.on_edit(&e);
        self.delim.on_edit(&e);
        self.layout.on_edit(&e);
    }

    /// The applied-tag model holding a tag of `kind`, and the role it is
    /// stored under. `None` for tags no model tracks (highlight, pads, the
    /// hyphenation tag).
    pub fn model_for(&mut self, kind: TagKind) -> Option<(&mut AppliedModel, Role)> {
        match kind {
            TagKind::Role(role) => Some((&mut self.model, role)),
            TagKind::Dim => Some((&mut self.dim, Role::Hidden)),
            TagKind::Refused => Some((&mut self.refused, Role::Link)),
            TagKind::TableMono => Some((&mut self.mono, Role::TableRow)),
            TagKind::DelimRow => Some((&mut self.delim, Role::TableRow)),
            TagKind::Indent(_) | TagKind::TaskPad(_) | TagKind::Container(_) => {
                crate::tags::layout_role(kind).map(|r| (&mut self.layout, r))
            }
            TagKind::Hl(_) | TagKind::Pad(_) | TagKind::NoHyphens => None,
        }
    }

    /// Maps the pending work, the inserted and stray ranges, the edit
    /// footprints, highlight and table state through the edits made since
    /// the last call. Call before reading or extending any of them.
    pub fn catch_up(&mut self) {
        if self.aux_seq == self.log.seq() {
            return;
        }
        let edits = self.log.since(self.aux_seq);
        let from = self.aux_seq;
        self.aux_seq = self.log.seq();
        if edits.is_empty() {
            return;
        }
        crate::prof::time("catch_up(mapped)", || self.catch_up_through(&edits, from));
    }

    fn catch_up_through(&mut self, edits: &[Edit], from: u64) {
        let m = EditMap::new(edits);
        // The overlay windows move with the text; one from another time
        // cannot be mapped.
        self.overlay_window = match std::mem::take(&mut self.overlay_window) {
            OverlayWindow::Regions(s, v) if s == from => {
                let mut v: Vec<CharRange> = v.iter().map(|r| m.shrink(r)).collect();
                ranges::normalize(&mut v);
                OverlayWindow::Regions(self.aux_seq, v)
            }
            OverlayWindow::Clean => OverlayWindow::Clean,
            _ => OverlayWindow::Full,
        };
        for r in &mut self.queue {
            *r = m.shrink(r);
        }
        self.queue.retain(|r| r.start < r.end);
        self.items.retain_mut(|it| match m.range(&it.range) {
            Some(x) if x.start < x.end => {
                it.range = x;
                true
            }
            _ => false,
        });
        self.overlay_items
            .retain_mut(|(_, it)| match m.range(&it.range) {
                Some(x) if x.start < x.end => {
                    it.range = x;
                    true
                }
                _ => false,
            });
        if let Some(r) = &mut self.items_region {
            *r = m.shrink(r);
        }
        self.near = m.shrink(&self.near);
        for r in &mut self.inserted {
            *r = m.shrink(r);
        }
        self.inserted.extend(m.inserted());
        self.inserted.retain(|r| r.start < r.end);
        for (r, _) in &mut self.strays {
            *r = m.shrink(r);
        }
        self.strays.retain(|(r, _)| r.start < r.end);
        for (r, _) in &mut self.unstripped {
            *r = m.shrink(r);
        }
        self.unstripped.retain(|(r, _)| r.start < r.end);
        self.unstripped.sort_by_key(|(r, _)| (r.start, r.end));
        let prints = footprints(edits);
        // Tables at or next to an edit are checked by the next post pass.
        let near: Vec<CharRange> = prints
            .iter()
            .map(|r| r.start.saturating_sub(1)..r.end + 1)
            .collect();
        self.post_window = match std::mem::take(&mut self.post_window) {
            OverlayWindow::Regions(s, v) if s == from => {
                let mut v: Vec<CharRange> = v.iter().map(|r| m.shrink(r)).collect();
                v.extend(near);
                ranges::normalize(&mut v);
                OverlayWindow::Regions(self.aux_seq, v)
            }
            OverlayWindow::Clean => {
                let mut v = near;
                ranges::normalize(&mut v);
                OverlayWindow::Regions(self.aux_seq, v)
            }
            _ => OverlayWindow::Full,
        };
        if self.doc.is_some() || self.inflight_seq.is_some() {
            for r in &mut self.touched {
                *r = m.shrink(r);
            }
            self.touched.extend(prints);
            normalize_touched(&mut self.touched);
        }
        let _h = crate::prof::Scope::new("catch_up: hl");
        for h in &mut self.hl_blocks {
            if m.touched(&(h.range.start.saturating_sub(1)..h.range.end + 1)) {
                h.outdate();
            }
            h.range = m.shrink(&h.range);
        }
        for r in &mut self.hl_strip {
            *r = m.shrink(r);
        }
        self.hl_strip.retain(|r| r.start < r.end);
        self.strip_between(m.inserted());
        if let Some(b) = &mut self.hl_built {
            for e in edits {
                b.on_edit(e);
            }
        }
        drop(_h);
        self.hl_blocks.retain(|h| h.range.start < h.range.end);
        let _t = crate::prof::Scope::new("catch_up: tables");
        let mut edited = false;
        for e in edits {
            edited |= self.tables.on_edit(e, &mut self.dropped_pads);
        }
        if edited {
            self.table_edited = true;
        }
        drop(_t);
        if let Some((t, c)) = &mut self.hold
            && t.start < t.end
        {
            *t = m.shrink(t);
            *c = m.shrink(c);
        }
        self.prune();
    }

    /// Maps the document (and everything derived from it) through the edits
    /// made since it was last mapped.
    pub fn ensure_current(&mut self) {
        self.catch_up();
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let edits = self.log.since(self.doc_seq);
        if edits.is_empty() {
            return;
        }
        let m = EditMap::new(&edits);
        for d in &mut self.doc_dirty {
            *d = m.shrink(d);
        }
        let new_dirty = crate::prof::time("map_through", || doc.map_through(&edits));
        self.doc_dirty.extend(new_dirty);
        // The shelf moved with the document (and reported what was cut).
        self.caret_revealed.retain_mut(|s| match m.range(&s.range) {
            Some(x) => {
                s.range = x;
                true
            }
            None => false,
        });
        ranges::normalize(&mut self.doc_dirty);
        self.doc_seq = self.log.seq();
        self.prune();
    }

    /// Edits since the document was last mapped (0 without a document).
    pub fn doc_lag(&self) -> usize {
        if self.doc.is_none() {
            return 0;
        }
        self.log.seq().saturating_sub(self.doc_seq) as usize
    }

    /// Forgets log entries no snapshot needs any more.
    pub fn prune(&mut self) {
        let mut keep = self.log.seq().min(self.aux_seq);
        if self.doc.is_some() {
            keep = keep.min(self.doc_seq);
            if self.base_blocks.is_some() {
                // The next parse job carries the edits since the snapshot.
                keep = keep.min(self.doc_snapshot);
            }
        }
        if let Some(s) = self.inflight_seq {
            keep = keep.min(s);
        }
        self.log.prune_before(keep);
    }

    /// The base the next parse job is compared with on the worker: the
    /// current document's parse blocks and the edits since its snapshot.
    pub fn parse_base(&self) -> Option<(u64, crate::worker::Base)> {
        let blocks = self.base_blocks.as_ref()?;
        if self.doc.is_none() || !self.log.has_since(self.doc_snapshot) {
            return None;
        }
        Some((
            self.doc_snapshot,
            crate::worker::Base {
                blocks: blocks.clone(),
                edits: self.log.since(self.doc_snapshot),
            },
        ))
    }

    /// Takes a parse result taken at snapshot `seq` as the current document.
    /// Returns how many characters lie in blocks that differ from the previous
    /// document (all of it when there was none).
    #[cfg(test)]
    pub fn take_result(
        &mut self,
        doc: BlockDoc,
        seq: u64,
        targets: HashMap<String, LinkTarget>,
        layout_keys: Vec<LayoutKey>,
    ) -> usize {
        self.take_result_with(doc, seq, targets, layout_keys, None)
    }

    /// [`Engine::take_result`] with what the worker found
    /// ([`ResultHint`]): where the result's blocks differ from those of the
    /// parse the current document came from. Then the blocks that changed
    /// are found without walking every block of both documents: those
    /// ranges mapped to now, plus the blocks either document has lost the
    /// hash of since ([`BlockDoc::unhashed_ranges`]), which is exactly what
    /// the walk finds.
    pub fn take_result_with(
        &mut self,
        mut doc: BlockDoc,
        seq: u64,
        targets: HashMap<String, LinkTarget>,
        layout_keys: Vec<LayoutKey>,
        hint: Option<ResultHint>,
    ) -> usize {
        let edits = self.log.since(seq);
        let mut dirty = crate::prof::time("take: map", || doc.map_through(&edits));
        ranges::normalize(&mut dirty);
        self.ensure_current();
        // Carry the source-table decisions over by range: each looked up in
        // the new document by its start, not by a walk over every table.
        let _src = crate::prof::Scope::new("take: source");
        let old_source: Vec<CharRange> = self.doc.as_ref().map_or_else(Vec::new, |d| {
            self.source_tables
                .iter()
                .filter_map(|&i| d.table_range(i))
                .collect()
        });
        self.source_tables = old_source
            .iter()
            .filter_map(|r| {
                doc.table_at(r.start)
                    .filter(|&i| doc.table_range(i).as_ref() == Some(r))
            })
            .collect();
        // Source tables show their markers: shelve those spans in the new
        // document now, the way the reveal pass would, so it finds nothing to
        // change there, and so their blocks compare equal across parses. The
        // worker shelved the ones that were source tables when the parse
        // started; only a table that entered or left source mode since (or
        // that an edit since changed) is done here.
        let pre: BTreeSet<usize> = hint
            .as_ref()
            .map(|h| h.shelved.iter().copied().collect())
            .unwrap_or_default();
        for &i in pre.difference(&self.source_tables) {
            if let Some(t) = doc.table_range(i).filter(|t| !t.is_empty()) {
                doc.unshelve(t.start, t.end, |s| is_source_reveal(s, &t));
                // Its hash was derived for source mode.
                doc.invalidate_hashes(&t);
            }
        }
        let todo: BTreeSet<usize> = self.source_tables.difference(&pre).copied().collect();
        shelve_source_reveals(&mut doc, &todo);
        drop(_src);
        let (blocks, worker_changed) = match hint {
            Some(h) => {
                let usable = self.doc.is_some() && h.base_seq == Some(self.doc_snapshot);
                (Some(h.blocks), h.changed.filter(|_| usable))
            }
            None => (None, None),
        };
        let (changed, mut regions) = match (&self.doc, worker_changed) {
            (None, _) => (
                doc.char_len().max(1),
                std::iter::once(0..doc.char_len()).collect(),
            ),
            (Some(old), Some(found)) => {
                let regions = crate::prof::time("changed: hint", || {
                    changed_by_hint(old, &doc, &found, &edits)
                });
                let n = regions.iter().map(|r| r.len()).sum::<usize>()
                    + dirty.iter().map(|d| d.len()).sum::<usize>();
                (n, regions)
            }
            (Some(old), None) => {
                let regions = crate::prof::time("changed: walk", || changed_regions(old, &doc));
                let n = regions.iter().map(|r| r.len()).sum::<usize>()
                    + dirty.iter().map(|d| d.len()).sum::<usize>();
                (n, regions)
            }
        };
        self.base_blocks = blocks;
        // The overlays change only in the blocks that changed and where
        // edits since the snapshot are (they are re-diffed there only, unless
        // a refresh of everything is due anyway). The previous document's
        // dirty ranges too: tags there were left alone, and text typed
        // between two blocks lies in no block of either document.
        regions.extend(dirty.iter().cloned());
        regions.extend(self.doc_dirty.iter().cloned());
        // Links whose classification changed without their text changing
        // (another document folder, a file that appeared or went away).
        regions.extend(crate::prof::time("take: links", || {
            reclassified_links(&self.targets, &targets, &doc)
        }));
        ranges::normalize(&mut regions);
        self.result_regions.clone_from(&regions);
        // A table padded after the edits, from the previous document mapped
        // through them, can have other rows and cells than this parse of the
        // same text (a cell emptied, a row cut): the states of tables in
        // the changed blocks are hashed again (text and cells) before they
        // count as current.
        self.catch_up();
        self.tables.mark_edited_in(&regions);
        let now = self.log.seq();
        self.post_window = match std::mem::take(&mut self.post_window) {
            OverlayWindow::Clean => OverlayWindow::Regions(now, regions.clone()),
            OverlayWindow::Regions(s, mut v) if s == now => {
                v.extend(regions.iter().cloned());
                ranges::normalize(&mut v);
                OverlayWindow::Regions(s, v)
            }
            _ => OverlayWindow::Full,
        };
        self.overlay_window = match std::mem::take(&mut self.overlay_window) {
            OverlayWindow::Clean => OverlayWindow::Regions(now, regions),
            OverlayWindow::Regions(s, mut v) if s == now => {
                v.extend(regions);
                ranges::normalize(&mut v);
                OverlayWindow::Regions(s, v)
            }
            _ => OverlayWindow::Full,
        };
        // Footprints of the edits the parse has not seen.
        let mut touched = footprints(&edits);
        normalize_touched(&mut touched);
        if let Some(old) = self.doc.replace(doc) {
            crate::prof::time("take: drop", || drop_elsewhere(old));
        }
        self.doc_gen += 1;
        self.doc_snapshot = seq;
        self.doc_seq = self.log.seq();
        self.doc_dirty = dirty;
        crate::prof::time("take: swap", || {
            self.layout_keys = layout_keys;
        });
        self.touched = touched;
        self.caret_revealed.clear();
        self.shelved_tables = self.source_tables.clone();
        self.active.clear();
        crate::prof::time("take: targets", || self.targets = targets);
        self.items.clear();
        self.items_region = None;
        self.full_diff = false;
        self.prune();
        changed
    }

    /// The index of the table state with exactly `range` (states are sorted
    /// by range).
    pub fn table_state(&self, range: &CharRange) -> Option<usize> {
        let i = self
            .tables
            .partition_point(|s| (s.start, s.end) < (range.start, range.end));
        (i < self.tables.len() && self.tables.range(i) == *range).then_some(i)
    }

    /// Tables in `r` need their pads checked by the next post pass.
    pub fn post_stale_in(&mut self, r: CharRange) {
        self.catch_up();
        let now = self.log.seq();
        self.post_window = match std::mem::take(&mut self.post_window) {
            OverlayWindow::Clean => OverlayWindow::Regions(now, vec![r]),
            OverlayWindow::Regions(s, mut v) if s == now => {
                v.push(r);
                ranges::normalize(&mut v);
                OverlayWindow::Regions(s, v)
            }
            _ => OverlayWindow::Full,
        };
    }

    /// The tables the post pass looks at: every table (`None`), or the
    /// indices of those meeting `post_window`'s regions.
    pub fn post_tables(&self) -> Option<Vec<usize>> {
        let doc = self.doc.as_ref()?;
        match &self.post_window {
            OverlayWindow::Full => None,
            OverlayWindow::Clean => Some(Vec::new()),
            OverlayWindow::Regions(_, v) => {
                let mut out: Vec<usize> = v
                    .iter()
                    .flat_map(|r| doc.tables_overlapping(r.start, r.end.max(r.start + 1)))
                    .collect();
                out.sort_unstable();
                out.dedup();
                Some(out)
            }
        }
    }

    /// Drops pending items (the target changed) and re-queues their region first.
    pub fn invalidate_items(&mut self) {
        if self.items_from_full && !self.items.is_empty() {
            self.full_diff = true;
            self.items_region = None;
        }
        self.items.clear();
        self.items_from_full = false;
        if let Some(r) = self.items_region.take()
            && r.start < r.end
        {
            self.queue.push_front(r);
            // (It can be far from the screen.)
            let near = self.near.clone();
            self.prioritize_queue(&near);
        }
    }

    /// Queues the whole document: `first` first, then chunks outward from it.
    pub fn queue_all(&mut self, len: usize, first: CharRange) {
        let chunk = self.tune.map_or(CHUNK, |t| t.0.max(1));
        let first = first.start.min(len)..first.end.min(len);
        let first = self.whole_blocks(&first);
        self.near = first.clone();
        self.queue.clear();
        if first.start < first.end {
            self.queue.push_back(first.clone());
        }
        let (mut up, mut down) = (first.start, first.end.max(first.start));
        while up > 0 || down < len {
            if down < len {
                let e = (down + chunk).min(len);
                self.queue.push_back(down..e);
                down = e;
            }
            if up > 0 {
                let s = up.saturating_sub(chunk);
                self.queue.push_back(s..up);
                up = s;
            }
        }
        if len == 0 {
            self.queue.push_back(0..0);
        }
    }

    /// Queues the last parse result's changed regions
    /// ([`Engine::result_regions`]): neighbours closer than [`REGION_GAP`]
    /// merged, cut into [`CHUNK`]s, the parts in `vis` first.
    pub fn queue_regions(&mut self, vis: &CharRange) {
        let chunk = self.tune.map_or(CHUNK, |t| t.0.max(1));
        self.queue.clear();
        let mut merged: Vec<CharRange> = Vec::new();
        for r in std::mem::take(&mut self.result_regions) {
            match merged.last_mut() {
                Some(l) if r.start <= l.end + REGION_GAP => l.end = l.end.max(r.end),
                _ => merged.push(r),
            }
        }
        for r in merged {
            let mut s = r.start;
            while s < r.end {
                let e = (s + chunk).min(r.end);
                self.queue.push_back(s..e);
                s = e;
            }
        }
        self.prioritize(vis);
    }

    /// The estimated cost of diffing `r`: the spans of the blocks meeting it
    /// and the applied intervals in it ([`DIFF_COST`]).
    pub fn diff_cost(&self, r: &CharRange) -> usize {
        let spans = self
            .doc
            .as_ref()
            .map_or(0, |d| d.span_count_in(r.start, r.end));
        spans + self.model.count_in(r)
    }

    /// Cuts `r` at block boundaries until its diff fits [`DIFF_COST`] (or
    /// it is one block): returns the part to diff now, with its cost, and
    /// queues the rest first.
    pub fn fit_chunk(&mut self, mut r: CharRange) -> (CharRange, usize) {
        let max = self.diff_tune.unwrap_or(DIFF_COST);
        let mut cost = self.diff_cost(&r);
        while cost > max {
            let Some(doc) = self.doc.as_ref() else { break };
            let mid = r.start + (r.end - r.start) / 2;
            let Some(cut) = doc.block_start_near(r.start, r.end, mid) else {
                break;
            };
            self.queue.push_front(cut..r.end);
            r = r.start..cut;
            cost = self.diff_cost(&r);
        }
        (r, cost)
    }

    /// Makes `near` the text whose work comes first: moves its part of the
    /// queue and of the overlay items to their front.
    pub fn prioritize(&mut self, near: &CharRange) {
        self.near = self.whole_blocks(near);
        let near = self.near.clone();
        self.prioritize_queue(&near);
        self.prioritize_overlays();
    }

    /// `r` with the blocks at its ends whole (a diff works on whole blocks,
    /// and a table is aligned as a whole), unless that makes it much longer.
    fn whole_blocks(&self, r: &CharRange) -> CharRange {
        /// Characters a block may add at either end.
        const MAX: usize = 8 * 1024;
        let Some(doc) = self.doc.as_ref().filter(|_| self.doc_seq == self.log.seq()) else {
            return r.clone();
        };
        let (lo, hi) = doc.block_bounds(r);
        let start = if r.start.saturating_sub(lo) <= MAX {
            lo
        } else {
            r.start
        };
        let end = if hi.saturating_sub(r.end) <= MAX {
            hi
        } else {
            r.end
        };
        start.min(r.start)..end.max(r.end)
    }

    /// Moves the overlay items that meet [`Engine::near`] before the others;
    /// both parts keep their order. The ranges of a layer's items with one
    /// role are disjoint, so the order does not change what they give.
    pub fn prioritize_overlays(&mut self) {
        let near = &self.near;
        let is_near = |(_, it): &(Layer, Item)| meets(&it.range, near);
        // Nothing to move in most calls: a walk that finds no near item
        // after a far one costs a fifth of a rebuild.
        let first_far = self.overlay_items.iter().position(|x| !is_near(x));
        let Some(first_far) = first_far else { return };
        if !self.overlay_items.range(first_far..).any(is_near) {
            return;
        }
        let (mut front, far): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.overlay_items)
            .into_iter()
            .partition(is_near);
        front.extend(far);
        self.overlay_items = front;
    }

    /// Tag work of the main layer waits in [`Engine::near`]. (The items of
    /// a patch can start before the text the patch was made for, so where
    /// they came from counts.)
    pub fn near_main_work(&self) -> bool {
        self.full_diff
            || (!self.items.is_empty()
                && self
                    .items_region
                    .as_ref()
                    .is_none_or(|r| meets(r, &self.near)))
            || self.queue.iter().any(|r| meets(r, &self.near))
    }

    /// Overlay work waits in [`Engine::near`].
    pub fn near_overlay_work(&self) -> bool {
        (self.overlay_items.front()).is_some_and(|(_, it)| meets(&it.range, &self.near))
    }

    /// The colours of the code block `content` are in place as far as `to`.
    pub fn coloured(&self, content: &CharRange, to: usize) -> bool {
        self.hl_blocks.iter().any(|h| {
            h.range == *content
                && match &h.large {
                    None => h.key != HlBlock::OUTDATED,
                    Some(l) if l.done => true,
                    Some(_) => self.hl_built.as_ref().is_some_and(|b| {
                        b.start == content.start && b.whole() && b.end >= to.min(content.end)
                    }),
                }
        })
    }

    fn prioritize_queue(&mut self, vis: &CharRange) {
        if vis.start >= vis.end || self.queue.is_empty() {
            return;
        }
        let mut front = Vec::new();
        let mut rest = VecDeque::with_capacity(self.queue.len() + 2);
        for r in self.queue.drain(..) {
            let s = r.start.max(vis.start);
            let e = r.end.min(vis.end);
            if s < e {
                front.push(s..e);
                if r.start < s {
                    rest.push_back(r.start..s);
                }
                if e < r.end {
                    rest.push_back(e..r.end);
                }
            } else {
                rest.push_back(r);
            }
        }
        front.sort_by_key(|r| r.start);
        for r in front.into_iter().rev() {
            rest.push_front(r);
        }
        self.queue = rest;
    }

    /// Turns diff patches into pending items (sorted by start).
    pub fn load_items(&mut self, patches: Vec<BlockPatch>) {
        let mut v: Vec<Item> = Vec::new();
        let mut region: Option<CharRange> = None;
        for p in patches {
            region = Some(match region {
                None => p.region.clone(),
                Some(r) => r.start.min(p.region.start)..r.end.max(p.region.end),
            });
            v.extend(p.remove.into_iter().map(|(range, role)| Item {
                add: false,
                range,
                role,
            }));
            v.extend(p.add.into_iter().map(|(range, role)| Item {
                add: true,
                range,
                role,
            }));
        }
        v.sort_by_key(|it| (it.range.start, it.range.end));
        self.items = v.into();
        self.items_region = region;
        self.items_from_full = false;
    }

    /// Diff work is pending: a new result cannot be diffed against the
    /// applied tags by its changed blocks only.
    pub fn has_diff_work(&self) -> bool {
        self.full_diff || !self.items.is_empty() || !self.queue.is_empty()
    }

    pub fn has_work(&self) -> bool {
        self.full_diff
            || !self.items.is_empty()
            || !self.queue.is_empty()
            || !self.unstripped.is_empty()
    }

    pub fn has_overlay_work(&self) -> bool {
        !self.overlay_items.is_empty()
    }

    /// Queues `patches` of `layer` for sliced application, in document order
    /// ([`Engine::prioritize`] then moves those near the screen first).
    pub fn load_overlay(&mut self, layer: Layer, patches: Vec<BlockPatch>) {
        let mut v: Vec<Item> = Vec::new();
        for p in patches {
            v.extend(p.remove.into_iter().map(|(range, role)| Item {
                add: false,
                range,
                role,
            }));
            v.extend(p.add.into_iter().map(|(range, role)| Item {
                add: true,
                range,
                role,
            }));
        }
        v.sort_by_key(|it| (it.range.start, it.range.end));
        self.overlay_items
            .extend(v.into_iter().map(|it| (layer, it)));
    }

    // ------------------------------------------------------------ reveal

    /// True when a revealed span overlaps `[lo, hi)`.
    pub fn any_revealed(&self, lo: usize, hi: usize) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|d| d.any_shelved_overlapping(lo, hi))
    }

    /// The spans the caret's groups `active` reveal: their hiding spans
    /// (task-box brackets stay drawn), sorted by [`span_key`]. Each group is
    /// looked up in the blocks around its trigger only.
    pub fn caret_want(&self, active: &[GroupId]) -> Vec<Span> {
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        // Task-box brackets stay drawn: a Transparent span with a TaskBox
        // decoration of the same range is never revealed.
        let is_box = |r: &CharRange| {
            doc.decorations_starting_in(r.start, r.start + 1)
                .iter()
                .any(|d| d.range == *r && matches!(d.kind, DecorationKind::TaskBox { .. }))
        };
        let mut out: Vec<Span> = Vec::new();
        for &g in active {
            let Some(grp) = doc.group(g) else {
                continue;
            };
            let (lo, hi) = doc.block_bounds(&grp.trigger);
            let mut pool = doc.spans_starting_in(lo, hi);
            pool.extend(doc.shelved_starting_in(lo, hi));
            for s in pool {
                if s.group != Some(g) {
                    continue;
                }
                let revealable = match s.role {
                    Role::Hidden => true,
                    Role::Transparent => !is_box(&s.range),
                    _ => false,
                };
                if revealable && s.range.start < s.range.end {
                    out.push(s);
                }
            }
        }
        out.sort_by_key(span_key);
        out.dedup_by(|a, b| span_key(a) == span_key(b));
        out
    }

    /// True when `s` is shown because its table is shown as source.
    fn source_reveals(&self, doc: &BlockDoc, s: &Span) -> bool {
        doc.table_at(s.range.start).is_some_and(|ti| {
            self.source_tables.contains(&ti)
                && doc.table_range(ti).is_some_and(|t| is_source_reveal(s, &t))
        })
    }

    /// Makes the shelf show what the caret's groups `active` and the source
    /// tables call for. Only the groups that changed and the tables that
    /// entered or left source mode are looked at, so a caret move costs its
    /// own blocks. Returns the ranges of the spans that moved (sorted,
    /// merged), if any did.
    pub fn set_reveal(&mut self, active: Vec<GroupId>) -> Option<Vec<CharRange>> {
        let want = self.caret_want(&active);
        self.active = active;
        let mut doc = self.doc.take()?;
        let mut changed: Vec<CharRange> = Vec::new();
        let want_keys: BTreeSet<_> = want.iter().map(span_key).collect();
        // Tables that left source mode, then those that entered it.
        let left: Vec<usize> = self
            .shelved_tables
            .difference(&self.source_tables)
            .copied()
            .collect();
        let entered: Vec<usize> = self
            .source_tables
            .difference(&self.shelved_tables)
            .copied()
            .collect();
        for ti in left {
            if let Some(t) = doc.table_range(ti).filter(|t| !t.is_empty()) {
                let back = doc.unshelve(t.start, t.end, |s| {
                    is_source_reveal(s, &t) && !want_keys.contains(&span_key(s))
                });
                changed.extend(back.into_iter().map(|s| s.range));
            }
        }
        for ti in entered {
            if let Some(t) = doc.table_range(ti).filter(|t| !t.is_empty()) {
                let out = doc.shelve(t.start, t.end, |s| is_source_reveal(s, &t));
                changed.extend(out.into_iter().map(|s| s.range));
            }
        }
        self.shelved_tables = self.source_tables.clone();
        // The caret's part: only what changed.
        let have = std::mem::take(&mut self.caret_revealed);
        let have_keys: BTreeSet<_> = have.iter().map(span_key).collect();
        for s in &have {
            if !want_keys.contains(&span_key(s)) && !self.source_reveals(&doc, s) {
                let k = span_key(s);
                let back = doc.unshelve(s.range.start, s.range.start, |x| span_key(x) == k);
                changed.extend(back.into_iter().map(|s| s.range));
            }
        }
        for s in &want {
            if !have_keys.contains(&span_key(s)) {
                let k = span_key(s);
                let out = doc.shelve(s.range.start, s.range.start, |x| span_key(x) == k);
                changed.extend(out.into_iter().map(|s| s.range));
            }
        }
        self.caret_revealed = want;
        changed.retain(|r| r.start < r.end);
        ranges::normalize(&mut changed);
        // Blocks whose spans changed no longer match their hash.
        for r in &changed {
            doc.invalidate_hashes(r);
        }
        self.doc = Some(doc);
        (!changed.is_empty()).then_some(changed)
    }

    /// The regions to re-diff after a reveal change: each changed range
    /// widened to whole blocks, merged; one covering range when there are
    /// many (each diff call has a fixed cost).
    pub fn reveal_regions(&self, changed: &[CharRange]) -> Vec<CharRange> {
        const MAX_REGIONS: usize = 16;
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let mut out: Vec<CharRange> = changed
            .iter()
            .map(|r| {
                let (lo, hi) = doc.block_bounds(r);
                lo..hi
            })
            .collect();
        ranges::normalize(&mut out);
        if out.len() > MAX_REGIONS {
            let lo = out.first().map_or(0, |r| r.start);
            let hi = out.last().map_or(0, |r| r.end);
            let covering: CharRange = lo..hi;
            return std::iter::once(covering).collect();
        }
        out
    }

    /// Dim target: the revealed spans as one-role spans.
    pub fn dim_target(&self) -> Document {
        let mut d = Document {
            char_len: self.doc.as_ref().map_or(0, |d| d.char_len()),
            ..Default::default()
        };
        if let Some(doc) = &self.doc {
            d.spans = doc
                .shelved()
                .map(|s| Span {
                    range: s.range,
                    role: Role::Hidden,
                    group: None,
                })
                .collect();
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// [`Engine::dim_target`] inside `r` only, as a document whose one
    /// (unhashed) block is `r`: diffed with `diff_in(.., r)` it touches
    /// nothing outside `r`.
    pub fn dim_target_in(&self, r: &CharRange) -> Document {
        let mut d = Document {
            char_len: self.doc.as_ref().map_or(0, |d| d.char_len()),
            blocks: vec![lmte_model::BlockSpan {
                range: r.clone(),
                hash: lmte_model::BlockSpan::NO_HASH,
            }],
            ..Default::default()
        };
        if let Some(doc) = &self.doc {
            d.spans = doc
                .shelved_overlapping(r.start, r.end)
                .into_iter()
                .map(|s| Span {
                    range: s.range.start.max(r.start)..s.range.end.min(r.end),
                    role: Role::Hidden,
                    group: None,
                })
                .collect();
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// [`Engine::delim_target`] inside `r` only (see [`Engine::dim_target_in`]).
    pub fn delim_target_in(&self, r: &CharRange) -> Document {
        let mut d = Document {
            char_len: self.doc.as_ref().map_or(0, |d| d.char_len()),
            blocks: vec![lmte_model::BlockSpan {
                range: r.clone(),
                hash: lmte_model::BlockSpan::NO_HASH,
            }],
            ..Default::default()
        };
        if let Some(doc) = &self.doc {
            for i in doc.tables_overlapping(r.start, r.end) {
                if self.source_tables.contains(&i) || doc.table_oversized(i).unwrap_or(true) {
                    continue;
                }
                for line in doc.delimiter_lines(i) {
                    let inside = line.start.max(r.start)..line.end.min(r.end);
                    if inside.start < inside.end
                        && doc.shelved_starting_in(line.start, line.end).is_empty()
                    {
                        d.spans.push(Span {
                            range: inside,
                            role: Role::TableRow,
                            group: None,
                        });
                    }
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// An empty target document whose one (unhashed) block is `r`: diffed
    /// with `diff_in(.., r)` it touches nothing outside `r`.
    fn target_in(&self, r: &CharRange) -> Document {
        Document {
            char_len: self.doc.as_ref().map_or(0, |d| d.char_len()),
            blocks: vec![lmte_model::BlockSpan {
                range: r.clone(),
                hash: lmte_model::BlockSpan::NO_HASH,
            }],
            ..Default::default()
        }
    }

    /// [`Engine::refused_target`] inside `r` only (see [`Engine::target_in`]).
    pub fn refused_target_in(&self, r: &CharRange) -> Document {
        let mut d = self.target_in(r);
        if let Some(doc) = &self.doc {
            for (text, dest) in doc.link_texts_overlapping(r.start, r.end) {
                if matches!(self.targets.get(dest), Some(LinkTarget::Refused { .. })) {
                    push_clipped(&mut d, &text, r, Role::Link);
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// [`Engine::mono_target`] inside `r` only (see [`Engine::target_in`]).
    pub fn mono_target_in(&self, r: &CharRange) -> Document {
        let mut d = self.target_in(r);
        if let Some(doc) = &self.doc {
            for i in doc.tables_overlapping(r.start, r.end) {
                let oversized = doc.table_oversized(i).unwrap_or(false);
                if let Some(range) = doc.table_range(i)
                    && (oversized || self.source_tables.contains(&i))
                {
                    push_clipped(&mut d, &range, r, Role::TableRow);
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// [`Engine::layout_target`] inside `r` only (see [`Engine::target_in`]),
    /// without freeing indent slots.
    pub fn layout_target_in(&self, tags: &mut Tags, r: &CharRange) -> Document {
        let mut d = self.target_in(r);
        if let Some(doc) = &self.doc {
            for (range, tag) in doc.extras_overlapping(r.start, r.end) {
                let Some(key) = self.layout_keys.get(tag as usize) else {
                    continue;
                };
                if let Some(role) = layout_kind_for(tags, key).and_then(crate::tags::layout_role) {
                    push_clipped(&mut d, &range, r, role);
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// Refused-link target: text of links that will not open.
    pub fn refused_target(&self) -> Document {
        let mut d = Document::default();
        if let Some(doc) = &self.doc {
            d.char_len = doc.char_len();
            for (text, dest) in doc.link_texts() {
                if matches!(self.targets.get(dest), Some(LinkTarget::Refused { .. })) {
                    d.spans.push(Span {
                        range: text,
                        role: Role::Link,
                        group: None,
                    });
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// Monospace-source target: rows of oversized and source tables.
    pub fn mono_target(&self) -> Document {
        let mut d = Document::default();
        if let Some(doc) = &self.doc {
            d.char_len = doc.char_len();
            for (i, range, oversized) in doc.table_ranges() {
                if oversized || self.source_tables.contains(&i) {
                    d.spans.push(Span {
                        range,
                        role: Role::TableRow,
                        group: None,
                    });
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// Delimiter-row target: the `|---|` lines of tables drawn as a grid
    /// (not oversized, not shown as source), except a row the caret reveals,
    /// whose markers must be readable at full size.
    pub fn delim_target(&self) -> Document {
        let mut d = Document::default();
        if let Some(doc) = &self.doc {
            d.char_len = doc.char_len();
            for (i, _, oversized) in doc.table_ranges() {
                if oversized || self.source_tables.contains(&i) {
                    continue;
                }
                for line in doc.delimiter_lines(i) {
                    if !line.is_empty() && doc.shelved_starting_in(line.start, line.end).is_empty()
                    {
                        d.spans.push(Span {
                            range: line,
                            role: Role::TableRow,
                            group: None,
                        });
                    }
                }
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// Layout target: the layout items as spans under their slot roles
    /// ([`crate::tags::layout_role`]). Indent slots no item needs and no
    /// character carries any more are freed first, so slots are reused.
    pub fn layout_target(&self, tags: &mut Tags) -> Document {
        let mut d = Document {
            char_len: self.doc.as_ref().map_or(0, |d| d.char_len()),
            ..Default::default()
        };
        let items: Vec<(CharRange, &LayoutKey)> = self.doc.as_ref().map_or_else(Vec::new, |doc| {
            doc.extras()
                .filter_map(|(r, tag)| self.layout_keys.get(tag as usize).map(|k| (r, k)))
                .collect()
        });
        let wanted: std::collections::HashSet<&crate::layout::IndentKey> = items
            .iter()
            .filter_map(|(_, k)| match k {
                LayoutKey::Indent(key) => Some(key),
                _ => None,
            })
            .collect();
        for (slot, key) in tags.indent_keys() {
            if !wanted.contains(&key)
                && self
                    .layout
                    .coverage_in(Role::ListItem(slot), &(0..usize::MAX))
                    .is_empty()
            {
                tags.free_indent_slot(slot);
            }
        }
        for (range, key) in items {
            let Some(kind) = layout_kind_for(tags, key) else {
                continue;
            };
            if let Some(role) = crate::tags::layout_role(kind) {
                d.spans.push(Span {
                    range,
                    role,
                    group: None,
                });
            }
        }
        d.spans.sort_by_key(|s| (s.range.start, s.range.end));
        d
    }

    /// Spans (from the document and the revealed set) whose range intersects
    /// `r`, found through the blocks so long documents are not scanned whole.
    pub fn spans_in(&self, r: &CharRange) -> Vec<Span> {
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let (lo, _) = doc.block_bounds(r);
        let hi = r.end.max(r.start + 1);
        let mut out: Vec<Span> = doc
            .spans_starting_in(lo, hi)
            .into_iter()
            .filter(|s| s.range.end > r.start)
            .collect();
        out.extend(doc.shelved_overlapping(r.start, hi));
        out
    }

    /// True when the document's links and tasks at `r` can be trusted.
    pub fn trusted(&self, r: &CharRange) -> bool {
        !ranges::footprint_inside(&self.touched, r) && !ranges::intersects(&self.doc_dirty, r)
    }
}

/// An overlay layer: its own applied-tag model and tag kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layer {
    Dim,
    Refused,
    Mono,
    Delim,
    Layout,
}

impl Layer {
    pub(crate) const ALL: [Layer; 5] = [
        Layer::Dim,
        Layer::Refused,
        Layer::Mono,
        Layer::Delim,
        Layer::Layout,
    ];

    pub(crate) fn target_name(self) -> &'static str {
        match self {
            Layer::Dim => "overlay target: dim",
            Layer::Refused => "overlay target: refused",
            Layer::Mono => "overlay target: mono",
            Layer::Delim => "overlay target: delim",
            Layer::Layout => "overlay target: layout",
        }
    }

    pub(crate) fn diff_name(self) -> &'static str {
        match self {
            Layer::Dim => "overlay diff: dim",
            Layer::Refused => "overlay diff: refused",
            Layer::Mono => "overlay diff: mono",
            Layer::Delim => "overlay diff: delim",
            Layer::Layout => "overlay diff: layout",
        }
    }

    pub(crate) fn apply_name(self) -> &'static str {
        match self {
            Layer::Dim => "overlay apply: dim",
            Layer::Refused => "overlay apply: refused",
            Layer::Mono => "overlay apply: mono",
            Layer::Delim => "overlay apply: delim",
            Layer::Layout => "overlay apply: layout",
        }
    }

    pub(crate) fn model(self, e: &mut Engine) -> &mut AppliedModel {
        match self {
            Layer::Dim => &mut e.dim,
            Layer::Refused => &mut e.refused,
            Layer::Mono => &mut e.mono,
            Layer::Delim => &mut e.delim,
            Layer::Layout => &mut e.layout,
        }
    }

    pub(crate) fn kind(self, role: Role) -> TagKind {
        match self {
            Layer::Dim => TagKind::Dim,
            Layer::Refused => TagKind::Refused,
            Layer::Mono => TagKind::TableMono,
            Layer::Delim => TagKind::DelimRow,
            Layer::Layout => crate::tags::layout_kind(role),
        }
    }
}

/// What the worker learned about a parse result (see
/// [`Engine::take_result_with`]).
pub(crate) struct ResultHint {
    /// The result's blocks in its snapshot's coordinates (the next base).
    pub blocks: std::sync::Arc<Vec<lmte_model::BlockSpan>>,
    /// Where they differ from the base's blocks (snapshot coordinates).
    pub changed: Option<Vec<CharRange>>,
    /// Snapshot sequence number of the base the job was compared with.
    pub base_seq: Option<u64>,
    /// Tables whose source-mode markers the worker shelved
    /// ([`shelve_source_ranges`]).
    pub shelved: Vec<usize>,
}

/// Where the overlay layers must be re-diffed against their targets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum OverlayWindow {
    /// Nowhere: they are current.
    #[default]
    Clean,
    /// In these ranges (sorted, merged), at log sequence number `.0`:
    /// parse results changed only the blocks there.
    Regions(u64, Vec<CharRange>),
    /// Everywhere.
    Full,
}

/// The tag kind a layout item with `key` gets (an indent slot allocated on
/// first use); `None` when every indent slot holds another key.
fn layout_kind_for(tags: &mut Tags, key: &LayoutKey) -> Option<TagKind> {
    match key {
        LayoutKey::Indent(k) => tags.indent_slot(k).map(TagKind::Indent),
        LayoutKey::Container(depth) => Some(TagKind::Container(*depth)),
        LayoutKey::TaskPad(v) => Some(TagKind::TaskPad(*v)),
    }
}

/// Adds `range` cut to `r` as a span of `role`, unless nothing is left.
fn push_clipped(d: &mut Document, range: &CharRange, r: &CharRange, role: Role) {
    let inside = range.start.max(r.start)..range.end.min(r.end);
    if inside.start < inside.end {
        d.spans.push(Span {
            range: inside,
            role,
            group: None,
        });
    }
}

/// Frees a large document on another thread: dropping 100,000 spans costs
/// the main thread milliseconds.
pub(crate) fn drop_elsewhere(doc: BlockDoc) {
    if doc.span_count() < 20_000 {
        return;
    }
    if let Err(e) = std::thread::Builder::new()
        .name("lmte-drop".into())
        .spawn(move || drop(doc))
    {
        // No thread: the closure (and the document) come back in the error
        // only on some platforms; either way it is dropped here.
        drop(e);
    }
}

pub(crate) fn span_key(s: &Span) -> (usize, usize, Role, Option<GroupId>) {
    (s.range.start, s.range.end, s.role, s.group)
}

/// The spans a source table reveals (its `Transparent` markers, the task
/// boxes' brackets included, as [`Engine::set_reveal`] shelves them).
fn is_source_reveal(s: &Span, t: &CharRange) -> bool {
    s.role == Role::Transparent
        && s.range.start >= t.start
        && s.range.start < t.end
        && s.range.end <= t.end
        && s.range.start < s.range.end
}

/// Shelves the spans that the source tables `source` reveal in `doc`. The
/// block holding a source table gets a hash derived from its parse hash and
/// the table's place in it: its spans now differ from what the parse hash
/// describes, and the same block with the same tables in source mode gets the
/// same hash again in the next parse, so the applied-tag model can skip it.
fn shelve_source_reveals(doc: &mut BlockDoc, source: &BTreeSet<usize>) {
    for &i in source {
        shelve_source_table(doc, i);
    }
}

fn shelve_source_table(doc: &mut BlockDoc, i: usize) {
    let Some(t) = doc.table_range(i).filter(|t| !t.is_empty()) else {
        return;
    };
    doc.shelve(t.start, t.end, |s| is_source_reveal(s, &t));
    doc.rehash_block_at(t.start, |b, h| {
        derive_hash(h, (t.start - b.start) as u64, (t.end - b.start) as u64)
    });
}

/// The worker's part of [`shelve_source_reveals`]: shelves the markers of
/// the tables of `doc` whose range is one of `ranges` (the view's source
/// tables when the parse started, in the snapshot's coordinates) and returns
/// their indices. With hundreds of tables in source mode this was most of
/// the main thread's work per parse result (0.84 ms on the 1 MB fixture).
pub(crate) fn shelve_source_ranges(doc: &mut BlockDoc, ranges: &[CharRange]) -> Vec<usize> {
    let mut out: Vec<usize> = ranges
        .iter()
        .filter_map(|r| {
            doc.table_at(r.start)
                .filter(|&i| doc.table_range(i).as_ref() == Some(r))
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    for &i in &out {
        shelve_source_table(doc, i);
    }
    out
}

/// [`changed_regions`] of `old` and `new` without walking their blocks:
/// `found`, where the worker found the parse blocks of `new` differ from those
/// of the parse `old` came from (in `new`'s snapshot coordinates), mapped
/// through `edits` (those since that snapshot), plus the blocks of either
/// document without a hash. Costs those ranges, not the documents.
pub(crate) fn changed_by_hint(
    old: &BlockDoc,
    new: &BlockDoc,
    found: &[CharRange],
    edits: &[Edit],
) -> Vec<CharRange> {
    let m = EditMap::new(edits);
    let mut v: Vec<CharRange> = found.iter().map(|r| m.shrink(r)).collect();
    v.extend(old.unhashed_ranges());
    v.extend(new.unhashed_ranges());
    ranges::normalize(&mut v);
    v
}

/// The blocks of `new` that `old` has no identical block for (same range and
/// hash, hash known), and the blocks of `old` that `new` has none for, as
/// sorted, merged ranges: where anything derived from the blocks can differ.
/// Storage blocks count too: they have no hash, so they always differ (the
/// remains of a cut block, two blocks merged around an item that crossed
/// them). Both lists are sorted: one merge walk each way. Each walk merges
/// only its own ranges (the second walk starts left of the first one's last
/// range); the final normalize merges the two.
pub(crate) fn changed_regions(old: &BlockDoc, new: &BlockDoc) -> Vec<CharRange> {
    fn unmatched(a: &BlockDoc, b: &BlockDoc, out: &mut Vec<CharRange>) {
        let first = out.len();
        let mut others = b
            .storage_blocks()
            .filter(|x| x.hash != lmte_model::BlockSpan::NO_HASH)
            .peekable();
        for x in a.storage_blocks() {
            while others
                .peek()
                .is_some_and(|o| (o.range.start, o.range.end) < (x.range.start, x.range.end))
            {
                others.next();
            }
            let same = x.hash != lmte_model::BlockSpan::NO_HASH
                && others
                    .peek()
                    .is_some_and(|o| o.range == x.range && o.hash == x.hash);
            if !same && !x.range.is_empty() {
                match out[first..].last_mut() {
                    Some(l) if l.end >= x.range.start => l.end = l.end.max(x.range.end),
                    _ => out.push(x.range.clone()),
                }
            }
        }
    }
    let mut out = Vec::new();
    unmatched(new, old, &mut out);
    unmatched(old, new, &mut out);
    ranges::normalize(&mut out);
    out
}

/// The text ranges in `doc` of links whose destination is refused in one of
/// `old` and `new` and not in the other: the Refused layer changes there
/// although no block did. Costs one lookup per destination; the links are
/// walked only when a classification changed.
pub(crate) fn reclassified_links(
    old: &HashMap<String, LinkTarget>,
    new: &HashMap<String, LinkTarget>,
    doc: &BlockDoc,
) -> Vec<CharRange> {
    let refused = |t: Option<&LinkTarget>| matches!(t, Some(LinkTarget::Refused { .. }));
    let changed: std::collections::HashSet<&str> = new
        .iter()
        .filter(|(dest, t)| old.contains_key(*dest) && refused(old.get(*dest)) != refused(Some(t)))
        .map(|(dest, _)| dest.as_str())
        .collect();
    if changed.is_empty() {
        return Vec::new();
    }
    doc.link_texts()
        .filter(|(_, dest)| changed.contains(dest))
        .map(|(text, _)| text)
        .collect()
}

/// A block hash mixed with one source table's relative range; never
/// [`lmte_model::BlockSpan::NO_HASH`].
fn derive_hash(h: u64, a: u64, z: u64) -> u64 {
    let mut x = h ^ 0x9E37_79B9_7F4A_7C15;
    for w in [a, z] {
        x = (x.rotate_left(23) ^ w).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 31;
    }
    if x == lmte_model::BlockSpan::NO_HASH {
        1
    } else {
        x
    }
}

/// Footprints of `edits` (oldest first) in the coordinates after the last:
/// each edit's inserted text (a point for a deletion), mapped through the
/// edits after it. Past [`PRECISE_FOOTPRINTS`] edits (Replace All, the undo
/// of a large action) one range covering every footprint stands in for them,
/// so the cost stays linear; links and tasks inside it are not trusted until
/// the next parse, which such a burst schedules anyway.
pub(crate) fn footprints(edits: &[Edit]) -> Vec<CharRange> {
    if edits.len() <= PRECISE_FOOTPRINTS {
        return edits
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let r = e.offset..e.offset + e.inserted;
                map_range_shrink_through(&r, &edits[i + 1..], GTK_GRAVITY)
            })
            .collect();
    }
    // [lo, hi]: covers every footprint so far, in current coordinates.
    let (mut lo, mut hi) = (usize::MAX, 0usize);
    for e in edits {
        let (a, b, n) = (e.offset, e.offset.saturating_add(e.removed), e.inserted);
        if lo <= hi {
            let at = |x: usize, end: bool| {
                if x < a {
                    x
                } else if x >= b {
                    x - (b - a) + n
                } else if end {
                    a + n
                } else {
                    a
                }
            };
            lo = at(lo, false);
            hi = at(hi, true);
        }
        lo = lo.min(a);
        hi = hi.max(a + n);
    }
    std::iter::once(lo..hi).collect()
}

/// Up to this many edits, footprints are kept one by one.
pub(crate) const PRECISE_FOOTPRINTS: usize = 16;

/// Sorts footprints, merges overlapping ranges and drops points that lie
/// inside a range (points at a range's edge stay: they are outside it).
fn normalize_touched(v: &mut Vec<CharRange>) {
    v.sort_unstable_by_key(|r| (r.start, r.end));
    v.dedup();
    let mut out: Vec<CharRange> = Vec::with_capacity(v.len());
    for r in v.drain(..) {
        match out.last_mut() {
            Some(last) if last.start < last.end && r.start < r.end && r.start <= last.end => {
                last.end = last.end.max(r.end);
            }
            Some(last) if last.start < last.end && r.start == r.end && r.start < last.end => {}
            _ => out.push(r),
        }
    }
    *v = out;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::single_range_in_vec_init)]
    use super::*;

    /// A random Markdown document of short blocks (lists, quotes, tables,
    /// code, paragraphs, references), some over a few dozen bytes so that a
    /// small `split_block_bytes` cuts them into parts.
    fn random_markdown(rng: &mut Rng) -> String {
        const PIECES: &[&str] = &[
            "# Title\n\n",
            "para **bold** and *it* text\nmore text here\n\n",
            "> quote line one\n> quote line two\n>\n> - item\n\n",
            "- a\n- b [link](https://x.org)\n  - c\n\n",
            "| a | b |\n|---|---|\n| 1 | 2 |\n\n",
            "```rust\nlet x = 1;\n```\n\n",
            "[ref]: https://example.com\n\nsee [ref] here\n\n",
            "> [!NOTE]\n> callout body\n\n",
            "plain words\nlazy\nlines\n\n",
        ];
        let mut s = String::new();
        for _ in 0..4 + rng.below(30) {
            s.push_str(PIECES[rng.below(PIECES.len())]);
        }
        s
    }

    /// Applies a random insertion or deletion to `text` and returns it.
    fn random_text_edit(rng: &mut Rng, text: &mut Vec<char>) -> Edit {
        const INS: &[&str] = &["x", " ", "\n", "*", "`", "|", "> ", "- ", "```\n", "\n\n"];
        let len = text.len();
        if len > 0 && rng.below(5) < 2 {
            let a = rng.below(len);
            let n = 1 + rng.below(8.min(len - a));
            text.drain(a..a + n);
            Edit::delete(a, n)
        } else {
            let a = rng.below(len + 1);
            let ins: Vec<char> = INS[rng.below(INS.len())].chars().collect();
            let n = ins.len();
            for (k, c) in ins.into_iter().enumerate() {
                text.insert(a + k, c);
            }
            Edit::insert(a, n)
        }
    }

    /// The worker's comparison of a parse with its base, mapped to now and
    /// joined with the unhashed blocks of both documents, finds exactly what
    /// walking every block of both documents finds, through edits before and
    /// after the snapshot, reveal changes and blocks cut into parts.
    #[test]
    fn changed_regions_from_the_worker_equal_the_walk() {
        let mut rng = Rng(0xC4A6);
        for case in 0..400 {
            let opts = lmte_md::ParseOptions {
                split_block_bytes: [usize::MAX, 24, 64][case % 3],
                split_list_bytes: [usize::MAX, 16][case % 2],
                ..Default::default()
            };
            let mut text: Vec<char> = random_markdown(&mut rng).chars().collect();
            let t0: String = text.iter().collect();
            let d0 = lmte_md::parse(&t0, &opts).expect("parse");
            let base_blocks = std::sync::Arc::new(d0.blocks.clone());
            let mut old = BlockDoc::from_document(d0);
            // Edits before the snapshot of the next parse.
            let mut before = Vec::new();
            for _ in 0..rng.below(6) {
                before.push(random_text_edit(&mut rng, &mut text));
            }
            let snap: String = text.iter().collect();
            // And after it.
            let mut after = Vec::new();
            for _ in 0..rng.below(4) {
                after.push(random_text_edit(&mut rng, &mut text));
            }
            let all: Vec<Edit> = before.iter().chain(&after).copied().collect();
            old.map_through(&all);
            // Reveal changes invalidate the hashes of their blocks.
            if rng.below(2) == 0 && old.char_len() > 0 {
                let x = rng.below(old.char_len());
                old.invalidate_hashes(&(x..x + 1));
            }
            let d1 = lmte_md::parse(&snap, &opts).expect("parse");
            let base = crate::worker::Base {
                blocks: base_blocks,
                edits: before.clone(),
            };
            let found = crate::worker::changed_since(&base, &d1.blocks);
            let mut new = BlockDoc::from_document(d1);
            new.map_through(&after);
            let walk = changed_regions(&old, &new);
            let hint = changed_by_hint(&old, &new, &found, &after);
            assert_eq!(hint, walk, "case {case}: {snap:?}");
        }
    }

    #[test]
    fn dense_chunks_are_cut_at_block_boundaries() {
        // A dense document: many small tables (pipes are spans).
        let mut text = String::new();
        for i in 0..300 {
            text.push_str(&format!(
                "| a{i} | b | c | d |\n|---|---|---|---|\n| 1 | 2 | 3 | 4 |\n\n"
            ));
        }
        let doc = lmte_md::parse(&text, &lmte_md::ParseOptions::default()).expect("parse");
        let len = doc.char_len;
        let mut e = Engine {
            doc: Some(BlockDoc::from_document(doc)),
            diff_tune: Some(400),
            ..Default::default()
        };
        e.queue_all(len, 0..100);
        let mut covered: Vec<CharRange> = Vec::new();
        let mut n = 0;
        while let Some(r) = e.queue.pop_front() {
            let (part, cost) = e.fit_chunk(r);
            let one_block = e
                .doc
                .as_ref()
                .unwrap()
                .block_start_near(part.start, part.end, part.start)
                .is_none();
            assert!(cost <= 400 || one_block, "{part:?} costs {cost}");
            covered.push(part);
            n += 1;
        }
        assert!(n > 10, "only {n} chunks");
        ranges::normalize(&mut covered);
        assert_eq!(covered, vec![0..len], "the chunks cover the document");
    }

    #[test]
    fn queue_covers_everything_outward() {
        let mut e = Engine::default();
        let len = CHUNK * 5 + 17;
        e.queue_all(len, CHUNK * 2..CHUNK * 2 + 100);
        assert_eq!(e.queue[0], CHUNK * 2..CHUNK * 2 + 100);
        let mut covered: Vec<CharRange> = e.queue.iter().cloned().collect();
        ranges::normalize(&mut covered);
        assert_eq!(covered, vec![0..len]);
        // Second and third entries are the neighbours of the first.
        assert_eq!(e.queue[1].start, CHUNK * 2 + 100);
        assert_eq!(e.queue[2].end, CHUNK * 2);
    }

    #[test]
    fn overlay_items_near_the_window_come_first_in_their_order() {
        let mut rng = Rng(0x0EA2);
        for _ in 0..200 {
            let mut e = Engine::default();
            let layers = [Layer::Mono, Layer::Delim, Layer::Layout];
            for _ in 0..rng.below(60) {
                let s = rng.below(1000);
                let it = Item {
                    add: rng.below(2) == 0,
                    range: s..s + 1 + rng.below(80),
                    role: Role::TableRow,
                };
                e.overlay_items.push_back((layers[rng.below(3)], it));
            }
            let before: Vec<_> = e.overlay_items.iter().cloned().collect();
            let a = rng.below(1000);
            let near = a..a + rng.below(300);
            e.prioritize(&near);
            let (mut want, far): (Vec<_>, Vec<_>) = before
                .into_iter()
                .partition(|(_, it)| meets(&it.range, &near));
            assert_eq!(e.near_overlay_work(), !want.is_empty());
            want.extend(far);
            assert!(e.overlay_items.iter().eq(want.iter()), "near {near:?}");
        }
    }

    #[test]
    fn prioritize_splits_and_moves() {
        let mut e = Engine {
            queue: vec![0..100, 100..200, 200..300].into(),
            ..Default::default()
        };
        e.prioritize(&(150..250));
        let q: Vec<CharRange> = e.queue.iter().cloned().collect();
        assert_eq!(q[..2], [150..200, 200..250]);
        let mut all = q.clone();
        ranges::normalize(&mut all);
        assert_eq!(all, vec![0..300]);
    }

    /// A caret move drops the pending items and queues their region again:
    /// the work near the screen stays first, and is known to be left.
    #[test]
    fn dropped_items_far_away_do_not_go_before_the_work_near_the_screen() {
        let mut e = Engine {
            items: vec![Item {
                add: true,
                range: 10..20,
                role: Role::Strong,
            }]
            .into(),
            items_region: Some(0..100),
            queue: vec![100..200, 200..300, 300..400].into(),
            ..Default::default()
        };
        e.prioritize(&(220..260));
        assert!(e.near_main_work());
        e.invalidate_items();
        assert!(e.near_main_work());
        assert_eq!(e.queue[0], 220..260);
        let mut all: Vec<CharRange> = e.queue.iter().cloned().collect();
        ranges::normalize(&mut all);
        assert_eq!(all, vec![0..400], "nothing is lost");
        // Also when something else queued work in front.
        e.queue.push_front(500..600);
        assert!(e.near_main_work());
    }

    #[test]
    fn pending_items_follow_edits() {
        let mut e = Engine {
            items: vec![
                Item {
                    add: true,
                    range: 10..20,
                    role: Role::Strong,
                },
                Item {
                    add: false,
                    range: 30..35,
                    role: Role::Hidden,
                },
            ]
            .into(),
            queue: vec![40..80].into(),
            ..Default::default()
        };
        // Insert 3 chars before everything.
        e.on_edit(Edit::insert(0, 3));
        e.catch_up();
        assert_eq!(e.items[0].range, 13..23);
        assert_eq!(e.items[1].range, 33..38);
        assert_eq!(e.queue[0], 43..83);
        // Delete across the second item's start: it is cut and dropped.
        e.on_edit(Edit::delete(30, 5));
        e.catch_up();
        assert_eq!(e.items.len(), 1);
        assert_eq!(e.items[0].range, 13..23);
        // Insert strictly inside the first item: it grows (GTK gravity).
        e.on_edit(Edit::insert(15, 2));
        e.catch_up();
        assert_eq!(e.items[0].range, 13..25);
        // Inserted ranges are tracked for the hiding-tag strip.
        assert_eq!(e.inserted, vec![0..3, 15..17]);
    }

    /// Seeded xorshift64*.
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            (x.wrapping_mul(0x2545_F491_4F6C_DD1D) % n.max(1) as u64) as usize
        }
    }

    fn sample_engine(rng: &mut Rng, len: usize) -> Engine {
        let r = |rng: &mut Rng| {
            let a = rng.below(len);
            a..(a + 1 + rng.below(30)).min(len)
        };
        let mut items: Vec<Item> = (0..40)
            .map(|i| Item {
                add: i % 2 == 0,
                range: r(rng),
                role: Role::Strong,
            })
            .collect();
        items.sort_by_key(|it| (it.range.start, it.range.end));
        let mut tables: Vec<TableState> = (0..6)
            .map(|_| {
                let range = r(rng);
                let anchors = (0..4)
                    .map(|k| (range.start + k, 1024 * (k as i32 + 1)))
                    .collect();
                TableState {
                    range,
                    hash: 7,
                    mode: TableMode::Aligned,
                    anchors,
                    pool_len: 0,
                    edited: false,
                }
            })
            .collect();
        tables.sort_by_key(|t| (t.range.start, t.range.end));
        Engine {
            queue: (0..8).map(|_| r(rng)).collect(),
            items: items.into(),
            overlay_items: (0..10)
                .map(|_| {
                    (
                        Layer::Layout,
                        Item {
                            add: true,
                            range: r(rng),
                            role: Role::ListItem(0),
                        },
                    )
                })
                .collect(),
            items_region: Some(r(rng)),
            inserted: vec![r(rng)],
            strays: (0..5)
                .map(|_| (r(rng), TagKind::Role(Role::Hidden)))
                .collect(),
            hl_blocks: (0..5)
                .map(|k| HlBlock {
                    range: r(rng),
                    key: k,
                    large: None,
                })
                .collect(),
            tables: TableStates {
                v: tables,
                ..Default::default()
            },
            hold: Some((r(rng), r(rng))),
            // Footprints are tracked only while a document or parse exists.
            inflight_seq: Some(0),
            ..Default::default()
        }
    }

    fn random_edit(rng: &mut Rng, len: &mut usize) -> Edit {
        let at = rng.below(*len + 1);
        let e = if rng.below(2) == 0 || *len == 0 {
            Edit::insert(at, 1 + rng.below(6))
        } else {
            let at = at.min(*len - 1);
            Edit::delete(at, (1 + rng.below(8)).min(*len - at))
        };
        *len = *len + e.inserted - e.removed;
        e
    }

    type Snapshot = (
        Vec<CharRange>,
        Vec<(bool, CharRange)>,
        Vec<CharRange>,
        Option<CharRange>,
        Vec<CharRange>,
        Vec<CharRange>,
        Vec<CharRange>,
        Vec<(CharRange, Vec<(usize, i32)>, bool)>,
        Vec<i32>,
        Option<(CharRange, CharRange)>,
    );

    fn snapshot(e: &Engine) -> Snapshot {
        (
            e.queue.iter().cloned().collect(),
            e.items.iter().map(|i| (i.add, i.range.clone())).collect(),
            e.overlay_items
                .iter()
                .map(|(_, i)| i.range.clone())
                .collect(),
            e.items_region.clone(),
            e.inserted.clone(),
            e.strays.iter().map(|(r, _)| r.clone()).collect(),
            e.hl_blocks.iter().map(|h| h.range.clone()).collect(),
            e.tables
                .clone()
                .settled()
                .iter()
                .map(|t| (t.range.clone(), t.anchors.clone(), t.edited))
                .collect(),
            {
                // Only the counts matter.
                let mut d = e.dropped_pads.clone();
                d.sort_unstable();
                d
            },
            // An empty table range means "find the cell again": its
            // position, and the cell's, no longer matter.
            e.hold
                .clone()
                .map(|(t, c)| if t.is_empty() { (0..0, 0..0) } else { (t, c) }),
        )
    }

    /// Mapping a burst of edits in one `catch_up` gives exactly what mapping
    /// them one by one gives (the per-edit behaviour this replaced), and the
    /// footprints of a long burst cover every precise footprint.
    #[test]
    fn one_catch_up_equals_one_per_edit() {
        for seed in 1..200u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let len0 = 200 + rng.below(200);
            let k = 1 + rng.below(if seed % 4 == 0 {
                60
            } else {
                PRECISE_FOOTPRINTS
            });
            let mut edits = Vec::new();
            let mut len = len0;
            for _ in 0..k {
                edits.push(random_edit(&mut rng, &mut len));
            }
            let mut build = Rng(seed);
            let mut one = sample_engine(&mut build, len0);
            let mut build = Rng(seed);
            let mut each = sample_engine(&mut build, len0);
            for &e in &edits {
                one.on_edit(e);
                each.on_edit(e);
                each.catch_up();
            }
            one.catch_up();
            assert_eq!(snapshot(&one), snapshot(&each), "seed {seed}, {k} edits");
            if k <= PRECISE_FOOTPRINTS {
                assert_eq!(one.touched, each.touched, "seed {seed} footprints");
            } else {
                for t in &each.touched {
                    assert!(
                        one.touched
                            .iter()
                            .any(|c| c.start <= t.start && t.end <= c.end),
                        "seed {seed}: footprint {t:?} not covered by {:?}",
                        one.touched
                    );
                }
            }
        }
    }

    /// The lazily shifted table states give what mapping every state
    /// through the whole batch gave (ranges, anchors, deleted anchors), and
    /// flag a table edited whenever that did.
    #[test]
    fn table_states_equal_the_batch_mapping() {
        for seed in 1..400u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut len = 300 + rng.below(300);
            let mut v: Vec<TableState> = Vec::new();
            let mut at = rng.below(10);
            while at + 5 < len {
                let l = 2 + rng.below(30);
                let range = at..(at + l).min(len);
                let anchors = (range.start..range.end)
                    .step_by(1 + rng.below(4))
                    .map(|o| (o, 1024 * (1 + rng.below(5) as i32)))
                    .collect();
                v.push(TableState {
                    range: range.clone(),
                    hash: 7,
                    mode: TableMode::Aligned,
                    anchors,
                    pool_len: 0,
                    edited: false,
                });
                at = range.end + rng.below(6);
            }
            let mut lazy = TableStates {
                v: v.clone(),
                ..Default::default()
            };
            let mut dropped_lazy = Vec::new();
            for _ in 0..1 + rng.below(4) {
                let k = 1 + rng.below(if seed % 3 == 0 { 40 } else { 6 });
                let edits: Vec<Edit> = (0..k).map(|_| random_edit(&mut rng, &mut len)).collect();
                // Reference: the old batch mapping.
                let m = EditMap::new(&edits);
                let mut dropped_ref = Vec::new();
                for t in &mut v {
                    let near = t.range.start.saturating_sub(1)..t.range.end + 1;
                    if m.touched(&near) {
                        t.edited = true;
                    }
                    t.range = m.shrink(&t.range);
                    t.anchors.retain_mut(|(off, units)| match m.point(*off) {
                        Some(n) => {
                            *off = n;
                            true
                        }
                        None => {
                            dropped_ref.push(*units);
                            false
                        }
                    });
                }
                v.retain(|t| t.range.start < t.range.end || !t.anchors.is_empty());
                let mut flagged = false;
                for e in &edits {
                    flagged |= lazy.on_edit(e, &mut dropped_lazy);
                }
                let got = lazy.states();
                let shape = |v: &[TableState]| {
                    v.iter()
                        .map(|t| (t.range.clone(), t.anchors.clone()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(shape(&got), shape(&v), "seed {seed}: {edits:?}");
                for (g, w) in got.iter().zip(&v) {
                    assert!(!w.edited || g.edited, "seed {seed}: edit flag lost");
                }
                if v.iter().any(|t| t.edited) {
                    assert!(flagged || got.iter().any(|t| t.edited), "seed {seed}");
                }
                let mut a = dropped_lazy.clone();
                let mut b = dropped_ref;
                a.sort_unstable();
                b.sort_unstable();
                dropped_lazy.clear();
                assert_eq!(a, b, "seed {seed}: dropped pads");
            }
        }
    }

    #[test]
    fn touched_points_and_ranges() {
        let mut v = vec![5..5, 3..8, 8..8, 2..2, 10..12, 11..14];
        normalize_touched(&mut v);
        assert_eq!(v, vec![2..2, 3..8, 8..8, 10..14]);
    }
}
