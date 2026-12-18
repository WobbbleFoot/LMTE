//! A model of the tags LMTE has actually applied to the buffer, and the diff
//! between it and a newly parsed [`Document`].
//!
//! GTK semantics: a tag's coverage is a set of characters (applying a tag twice
//! over overlapping ranges merges). So the model stores, per [`Role`], a sorted
//! set of disjoint intervals in current buffer coordinates. Edits move intervals
//! exactly the way GTK moves tags ([`crate::edit::GTK_GRAVITY`]): an insertion
//! strictly inside an interval grows it, boundary insertions do not, deletions
//! shrink or remove.
//!
//! Hidden-marker reveal is NOT part of this model: the view swaps `Hidden` for its
//! dimmed reveal tag on caret moves and records that through [`AppliedModel::record`]
//! like any other change.
//!
//! # How `diff` stays fast
//!
//! The model keeps a list of *regions* (the top-level blocks and the gaps
//! between them, from the documents it was diffed against), mapped through
//! every edit. Each region remembers its block hash and how far the applied
//! coverage inside it is from that block's coverage, counted in (character,
//! role) pairs and kept exact by [`AppliedModel::record`]. An edit that changes
//! a region's characters forgets the region; an edit before it only moves it.
//! [`AppliedModel::diff`] skips a block of the new document without looking at
//! its spans when a region with the same range and hash sits at distance zero.
//! A gap is skipped the same way when neither side has coverage in it.
//!
//! This relies on the parser's contract for [`crate::BlockSpan::hash`]: two
//! blocks with the same hash have the same text and the same spans relative to
//! their start. A block is compared span by span instead when its hash is
//! [`crate::BlockSpan::NO_HASH`], when a dirty range touches it, or when a span
//! crosses its boundary (then its hash does not describe all of its coverage).

use crate::edit::{Edit, GTK_GRAVITY, map_range_shrink, normalize_ranges};
use crate::{BlockDoc, BlockSpan, CharRange, Document, Role, Span};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// Tag changes for one top-level block (or one stray range), in current
/// buffer coordinates. Applying `remove` then `add` turns the old coverage into
/// the new one. The view may split a patch at line boundaries into slices; each
/// slice must apply its removals and additions together.
///
/// Items are sorted by start, lie inside `region`, and are minimal: `remove`
/// only names characters that have the role now, `add` only characters that do
/// not. For one role, the items of a patch never overlap or touch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockPatch {
    /// The region this patch covers.
    pub region: CharRange,
    pub remove: Vec<(CharRange, Role)>,
    pub add: Vec<(CharRange, Role)>,
}

impl BlockPatch {
    pub fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.add.is_empty()
    }
}

/// See module docs.
///
/// `diff` takes `&self` but updates an internal cache (behind a mutex, so the
/// model stays `Send + Sync`); the cache never changes what any method returns,
/// only how fast `diff` is.
#[derive(Debug)]
pub struct AppliedModel {
    roles: BTreeMap<Role, RoleSet>,
    cache: Mutex<Cache>,
    /// Maximum intervals per chunk of a role's set.
    chunk_cap: usize,
}

impl Default for AppliedModel {
    fn default() -> Self {
        AppliedModel {
            roles: BTreeMap::new(),
            cache: Mutex::new(Cache::default()),
            chunk_cap: CHUNK_CAP,
        }
    }
}

impl Clone for AppliedModel {
    fn clone(&self) -> Self {
        AppliedModel {
            roles: self.roles.clone(),
            cache: Mutex::new(self.cache_ref().clone()),
            chunk_cap: self.chunk_cap,
        }
    }
}

impl AppliedModel {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_chunk_cap(cap: usize) -> Self {
        assert!(cap >= 2);
        AppliedModel {
            chunk_cap: cap,
            ..Self::default()
        }
    }

    fn cache_ref(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Mirror a buffer edit (call for every insert and delete, in order).
    pub fn on_edit(&mut self, e: &Edit) {
        let (a, k, n) = (e.offset, e.removed, e.inserted);
        if k == 0 && n == 0 {
            return;
        }
        let cap = self.chunk_cap;
        for set in self.roles.values_mut() {
            set.apply_edit(a, k, n, cap);
        }
        self.roles.retain(|_, s| !s.is_empty());
        self.cache
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .on_edit(e);
    }

    /// Patches that turn the applied coverage into `new`'s coverage.
    /// `new` must already be mapped to current coordinates
    /// ([`Document::map_through`]); coverage inside any of `dirty` is left alone
    /// (neither removed nor added) so existing tags there stay until the next parse.
    /// Blocks whose coverage is unchanged produce no patch. Patches are returned in
    /// document order.
    ///
    /// Overlapping spans of one role mean their union. Every character is
    /// covered: patches for the gaps between blocks, for text past the last
    /// block and for coverage past `new.char_len` are returned too (as stray
    /// regions). Spans need not lie inside blocks, and may be unsorted.
    pub fn diff(&self, new: &Document, dirty: &[CharRange]) -> Vec<BlockPatch> {
        self.diff_impl(new, dirty, None)
    }

    /// [`diff`](Self::diff) restricted to the regions (blocks, and the gaps
    /// between them) that intersect `range`, so a large document can be
    /// decorated in slices, visible region first. A region is patched whole, so
    /// patches can reach outside `range`; nothing outside those regions is
    /// compared or patched. An empty `range` yields nothing.
    pub fn diff_in(
        &self,
        new: &Document,
        dirty: &[CharRange],
        range: &CharRange,
    ) -> Vec<BlockPatch> {
        if range.start >= range.end {
            return Vec::new();
        }
        self.diff_impl(new, dirty, Some(range))
    }

    /// [`diff`](Self::diff) for a block-relative document: the same coverage
    /// comes out. Its regions are its storage blocks (an unhashed one for each
    /// block an edit cut) and the gaps between them; no span lies outside its
    /// block, so planning needs no pass over the spans.
    pub fn diff_blocks(&self, new: &BlockDoc, dirty: &[CharRange]) -> Vec<BlockPatch> {
        self.diff_blocks_impl(new, dirty, None)
    }

    /// [`diff_in`](Self::diff_in) for a block-relative document. It costs the
    /// blocks that meet `range` (found by binary search), whatever the size
    /// of the document.
    pub fn diff_blocks_in(
        &self,
        new: &BlockDoc,
        dirty: &[CharRange],
        range: &CharRange,
    ) -> Vec<BlockPatch> {
        if range.start >= range.end {
            return Vec::new();
        }
        self.diff_blocks_impl(new, dirty, Some(range))
    }

    fn model_end(&self) -> usize {
        self.roles
            .values()
            .map(RoleSet::last_end)
            .max()
            .unwrap_or(0)
    }

    fn diff_blocks_impl(
        &self,
        new: &BlockDoc,
        dirty: &[CharRange],
        window: Option<&CharRange>,
    ) -> Vec<BlockPatch> {
        let dirty = normalize_ranges(dirty.to_vec());
        let min_end = new.char_len().max(self.model_end());
        let regions = plan_blocks(new, min_end, window);
        self.run_regions(&regions, window, &dirty, Src::Blocks(new))
    }

    fn diff_impl(
        &self,
        new: &Document,
        dirty: &[CharRange],
        window: Option<&CharRange>,
    ) -> Vec<BlockPatch> {
        let dirty = normalize_ranges(dirty.to_vec());
        let min_end = new.char_len.max(self.model_end());
        // A window only needs its own regions: plan just those when the
        // document allows it (sorted spans, ordered blocks), so a caret move
        // or a slice costs one read-only pass over the spans, not a plan of
        // the whole document.
        let local = window.and_then(|w| Plan::window(&new.blocks, &new.spans, min_end, w));
        let spans: Cow<'_, [Span]> =
            if local.is_some() || new.spans.is_sorted_by_key(|s| s.range.start) {
                Cow::Borrowed(&new.spans)
            } else {
                let mut v = new.spans.clone();
                v.sort_by_key(|s| s.range.start);
                Cow::Owned(v)
            };
        let plan = match local {
            Some(p) => p,
            None => Plan::new(&new.blocks, &spans, min_end),
        };
        self.run_regions(
            &plan.regions,
            window,
            &dirty,
            Src::Flat {
                spans: &spans,
                crossers: &plan.crossers,
            },
        )
    }

    /// Diffs the regions of a plan (only those meeting `window`, if given)
    /// against the applied coverage, skipping regions the cache vouches for.
    fn run_regions(
        &self,
        all_regions: &[Region],
        window: Option<&CharRange>,
        dirty: &[CharRange],
        src: Src<'_>,
    ) -> Vec<BlockPatch> {
        let regions = match window {
            None => all_regions,
            Some(w) => {
                let r0 = all_regions.partition_point(|r| r.end <= w.start);
                let r1 = all_regions.partition_point(|r| r.start < w.end);
                &all_regions[r0..r1.max(r0)]
            }
        };
        // The span of text whose cache entries this call replaces. Entries
        // outside it stay: they describe the model, not any one document.
        let (p_start, p_end) = match (window, regions.first(), regions.last()) {
            (None, _, _) => (0, usize::MAX),
            (Some(_), Some(f), Some(l)) => (f.start, l.end),
            _ => return Vec::new(),
        };

        let mut guard = self.cache_ref();
        let cache = &mut *guard;
        let keep_lo = cache.partition(|_, e| e <= p_start);
        let keep_hi = cache.partition(|s, _| s < p_end).max(keep_lo);
        // The entries replaced below carry no pending shift.
        cache.settle_before(keep_hi);
        let Cache {
            segs: all_segs,
            infos,
            exact_regions: last_exact,
            step_at,
            ..
        } = cache;
        // The entries for this span of text, replaced in place below.
        let candidates = &all_segs[keep_lo..keep_hi];
        let mut segs = Vec::with_capacity(candidates.len() + 4);
        let mut oi = 0;
        let mut exact_regions = 0;
        let mut patches = Vec::new();
        let mut ex = Exact::new(&self.roles, src, dirty);

        for reg in regions {
            let is_dirty = intersects(dirty, reg.start, reg.end);
            let key = reg.key.filter(|_| !is_dirty);
            if let Some(key) = key {
                while oi < candidates.len() && candidates[oi].start < reg.start {
                    oi += 1;
                }
                if let Some(&g) = candidates.get(oi)
                    && g.start == reg.start
                    && g.end == reg.end
                    && g.info != DEAD
                    && infos[g.info].key == key
                    && infos[g.info].distance == 0
                {
                    segs.push(g);
                    oi += 1;
                    continue;
                }
            }
            exact_regions += 1;
            let out = ex.region(reg, is_dirty, key.is_some());
            if let Some(key) = key {
                infos.push(SegInfo {
                    key,
                    distance: out.distance,
                    target: out.target,
                });
                segs.push(Seg {
                    start: reg.start,
                    end: reg.end,
                    info: infos.len() - 1,
                });
            }
            if let Some(p) = out.patch {
                patches.push(p);
            }
        }
        let added = segs.len();
        all_segs.splice(keep_lo..keep_hi, segs);
        // The pending shift starts after the entries it applied to before.
        *step_at = (*step_at + added).saturating_sub(keep_hi - keep_lo);
        if infos.len() > 2 * all_segs.len() + 1024 {
            // Drop the entries of forgotten regions.
            let mut kept = Vec::with_capacity(all_segs.len());
            for g in all_segs.iter_mut() {
                if g.info != DEAD {
                    kept.push(std::mem::take(&mut infos[g.info]));
                    g.info = kept.len() - 1;
                }
            }
            *infos = kept;
        }
        *last_exact = exact_regions;
        patches
    }

    /// Record tag changes the view actually made (a whole patch, a slice of one,
    /// stray-tag clean-up, reveal swaps, the hiding-tag strip on new text).
    /// Removals are applied first, then additions; empty ranges are ignored.
    pub fn record(&mut self, removed: &[(CharRange, Role)], added: &[(CharRange, Role)]) {
        let cap = self.chunk_cap;
        let cache = self.cache.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut flips = Vec::new();
        for (role, items) in group_by_role(removed) {
            let Some(set) = self.roles.get_mut(&role) else {
                continue;
            };
            flips.clear();
            set.subtract(&items, cap, &mut flips);
            cache.on_flips(role, &flips, true);
            if set.is_empty() {
                self.roles.remove(&role);
            }
        }
        for (role, items) in group_by_role(added) {
            flips.clear();
            self.roles
                .entry(role)
                .or_default()
                .add(&items, cap, &mut flips);
            cache.on_flips(role, &flips, false);
        }
    }

    /// Forget everything (buffer replaced or tags cleared wholesale).
    pub fn clear(&mut self) {
        self.roles.clear();
        *self.cache.get_mut().unwrap_or_else(PoisonError::into_inner) = Cache::default();
    }

    /// Current coverage as (range, role) pairs: disjoint per role, sorted by
    /// (role, start). Used by tests to compare against the buffer's real tags.
    pub fn coverage(&self) -> Vec<(CharRange, Role)> {
        let mut out = Vec::new();
        for (&role, set) in &self.roles {
            out.extend(set.iter().map(|(s, e)| (s..e, role)));
        }
        out
    }

    /// Coverage of `role` intersected with `range`.
    pub fn coverage_in(&self, role: Role, range: &CharRange) -> Vec<CharRange> {
        let mut out = Vec::new();
        let Some(set) = self.roles.get(&role) else {
            return out;
        };
        if range.start >= range.end {
            return out;
        }
        let mut cur = Cursor::default();
        set.seek(&mut cur, range.start);
        while let Some((s, e)) = set.at(cur) {
            if s >= range.end {
                break;
            }
            out.push(s.max(range.start)..e.min(range.end));
            set.step(&mut cur);
        }
        out
    }

    /// [`coverage_in`](Self::coverage_in) for many ranges at once, sorted by
    /// start: one forward sweep over the role's intervals, so thousands of
    /// ranges (the text a Replace All inserted) cost one pass, not one
    /// search each. Returns `(index into ranges, covered part)` pairs.
    pub fn coverage_in_sorted(&self, role: Role, ranges: &[CharRange]) -> Vec<(usize, CharRange)> {
        let mut out = Vec::new();
        let Some(set) = self.roles.get(&role) else {
            return out;
        };
        debug_assert!(ranges.is_sorted_by_key(|r| r.start));
        let mut cur = Cursor::default();
        for (i, range) in ranges.iter().enumerate() {
            if range.start >= range.end {
                continue;
            }
            set.seek(&mut cur, range.start);
            let mut c = cur;
            while let Some((s, e)) = set.at(c) {
                if s >= range.end {
                    break;
                }
                out.push((i, s.max(range.start)..e.min(range.end)));
                set.step(&mut c);
            }
        }
        out
    }

    /// Number of intervals (of every role) that meet `range`: besides the
    /// target's spans, what a diff of `range` compares. Costs the chunks of
    /// intervals in `range`, not their intervals.
    pub fn count_in(&self, range: &CharRange) -> usize {
        if range.start >= range.end {
            return 0;
        }
        let mut n = 0;
        for set in self.roles.values() {
            let mut a = Cursor::default();
            set.seek(&mut a, range.start);
            let mut b = a;
            set.seek(&mut b, range.end);
            // [a, b): intervals ending in (start, end]; b itself if it starts
            // before the end.
            let mut k: usize = (a.0..b.0).map(|ci| set.chunks[ci].ivs.len()).sum();
            k = k + b.1 - a.1;
            if set.at(b).is_some_and(|(s, _)| s < range.end) {
                k += 1;
            }
            n += k;
        }
        n
    }

    /// True when no role covers any character.
    pub fn is_empty(&self) -> bool {
        self.roles.is_empty()
    }

    /// (roles, chunks, intervals, cached regions, forgotten regions), for
    /// diagnostics.
    #[doc(hidden)]
    pub fn shape(&self) -> (usize, usize, usize, usize, usize) {
        let chunks = self.roles.values().map(|s| s.chunks.len()).sum();
        let ivs = self
            .roles
            .values()
            .map(|s| s.chunks.iter().map(|c| c.ivs.len()).sum::<usize>())
            .sum();
        let c = self.cache_ref();
        let dead = c.segs.iter().filter(|g| g.info == DEAD).count();
        (self.roles.len(), chunks, ivs, c.segs.len(), dead)
    }
}

// ---------------------------------------------------------------------------
// Interval sets
// ---------------------------------------------------------------------------

/// Half-open interval `(start, end)`; `start < end` in every stored set.
type Iv = (usize, usize);

const CHUNK_CAP: usize = 256;

/// A signed shift `+add - sub` (one of them is zero).
#[derive(Clone, Copy, Debug)]
struct Delta {
    add: usize,
    sub: usize,
}

impl Delta {
    const ZERO: Delta = Delta { add: 0, sub: 0 };

    fn new(add: usize, sub: usize) -> Self {
        if add >= sub {
            Delta {
                add: add - sub,
                sub: 0,
            }
        } else {
            Delta {
                add: 0,
                sub: sub - add,
            }
        }
    }

    fn is_zero(self) -> bool {
        self.add == 0 && self.sub == 0
    }

    fn apply(self, x: usize) -> usize {
        x + self.add - self.sub
    }
}

/// A run of intervals stored relative to `base`, so shifting a whole chunk is O(1).
#[derive(Clone, Debug)]
struct Chunk {
    base: usize,
    /// The last interval's end, relative to `base`: binary searches over the
    /// chunks read only the chunk list, not every chunk's intervals (an edit
    /// then touches a few cache lines per role, not one per probe).
    end: usize,
    /// Relative to `base`; never empty; the first starts at 0.
    ivs: Vec<Iv>,
}

impl Chunk {
    fn new(abs: &[Iv]) -> Self {
        let base = abs[0].0;
        Chunk {
            base,
            end: abs[abs.len() - 1].1 - base,
            ivs: abs.iter().map(|&(s, e)| (s - base, e - base)).collect(),
        }
    }
    /// Refreshes `end` after the intervals changed.
    fn note_end(&mut self) {
        self.end = self.ivs[self.ivs.len() - 1].1;
    }
    fn get(&self, i: usize) -> Iv {
        let (s, e) = self.ivs[i];
        (self.base + s, self.base + e)
    }
}

/// Position in a [`RoleSet`]: (chunk, index in chunk). Normalised so that the
/// index is valid, or the chunk index equals the chunk count (end).
#[derive(Clone, Copy, Debug, Default)]
struct Cursor(usize, usize);

/// Sorted, disjoint, non-touching intervals of one role, in chunks. Chunks
/// from `step_at` on carry one pending shift of their base (two's
/// complement), so an edit moves every chunk after it at the cost of the
/// chunks between the shift's old and new place: O(1) for typing at one spot.
#[derive(Clone, Debug, Default)]
struct RoleSet {
    chunks: Vec<Chunk>,
    step_at: usize,
    step: usize,
}

impl RoleSet {
    fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// The base of chunk `ci`, pending shift included.
    #[inline]
    fn base(&self, ci: usize) -> usize {
        if ci >= self.step_at {
            self.chunks[ci].base.wrapping_add(self.step)
        } else {
            self.chunks[ci].base
        }
    }

    #[inline]
    fn chunk_first(&self, ci: usize) -> usize {
        debug_assert_eq!(self.chunks[ci].ivs[0].0, 0);
        self.base(ci)
    }

    #[inline]
    fn chunk_last_end(&self, ci: usize) -> usize {
        debug_assert_eq!(
            self.chunks[ci].end,
            self.chunks[ci].ivs[self.chunks[ci].ivs.len() - 1].1
        );
        self.base(ci) + self.chunks[ci].end
    }

    /// Number of chunks `ci` from `from` on with `pred(ci)` (true on a prefix).
    fn chunk_partition(&self, from: usize, pred: impl Fn(usize) -> bool) -> usize {
        let (mut lo, mut hi) = (from, self.chunks.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if pred(mid) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo - from
    }

    /// Moves the pending shift so that it applies from chunk `k` on.
    fn move_step(&mut self, k: usize) {
        let k = k.min(self.chunks.len());
        if self.step != 0 {
            let d = self.step;
            if k > self.step_at {
                for c in &mut self.chunks[self.step_at..k] {
                    c.base = c.base.wrapping_add(d);
                }
            } else {
                for c in &mut self.chunks[k..self.step_at] {
                    c.base = c.base.wrapping_sub(d);
                }
            }
        }
        self.step_at = k;
        if k == self.chunks.len() {
            self.step = 0;
        }
    }

    /// No chunk below `k` carries the pending shift afterwards.
    fn settle_before(&mut self, k: usize) {
        if self.step_at < k {
            self.move_step(k);
        }
    }

    /// Replaces chunks `range` (which carry no pending shift) by `pieces`.
    fn replace_chunks(&mut self, range: std::ops::Range<usize>, pieces: Vec<Chunk>) {
        debug_assert!(self.step == 0 || self.step_at >= range.end);
        let (removed, added) = (range.len(), pieces.len());
        self.chunks.splice(range.clone(), pieces);
        if self.step_at >= range.end {
            self.step_at = self.step_at + added - removed;
        }
    }

    fn last_end(&self) -> usize {
        match self.chunks.len() {
            0 => 0,
            n => self.chunk_last_end(n - 1),
        }
    }

    fn iter(&self) -> impl Iterator<Item = Iv> + '_ {
        (0..self.chunks.len()).flat_map(move |ci| {
            let b = self.base(ci);
            self.chunks[ci]
                .ivs
                .iter()
                .map(move |&(s, e)| (b + s, b + e))
        })
    }

    fn at(&self, c: Cursor) -> Option<Iv> {
        self.chunks.get(c.0).map(|ch| {
            let b = self.base(c.0);
            let (s, e) = ch.ivs[c.1];
            (b + s, b + e)
        })
    }

    fn step(&self, c: &mut Cursor) {
        c.1 += 1;
        if c.1 == self.chunks[c.0].ivs.len() {
            c.0 += 1;
            c.1 = 0;
        }
    }

    /// Moves `c` forward to the first interval whose end is after `x`.
    fn seek(&self, c: &mut Cursor, x: usize) {
        for _ in 0..4 {
            match self.at(*c) {
                Some((_, e)) if e <= x => self.step(c),
                _ => return,
            }
        }
        let ci = c.0 + self.chunk_partition(c.0, |ci| self.chunk_last_end(ci) <= x);
        if ci == self.chunks.len() {
            *c = Cursor(ci, 0);
            return;
        }
        let ch = &self.chunks[ci];
        let b = self.base(ci);
        let from = if ci == c.0 { c.1 } else { 0 };
        let ii = from + ch.ivs[from..].partition_point(|&(_, e)| b + e <= x);
        *c = Cursor(ci, ii);
    }

    /// Replaces the intervals that intersect or touch `[lo, hi]` with what `f`
    /// writes (given them, in absolute offsets) and shifts every interval that
    /// starts after `hi` by `d`. `f`'s output must stay clear of (not touch) the
    /// intervals outside the window after the shift.
    fn splice(
        &mut self,
        lo: usize,
        hi: usize,
        d: Delta,
        cap: usize,
        f: impl FnOnce(&[Iv], &mut Vec<Iv>),
    ) {
        let total = self.chunks.len();
        let mut ci = self.chunk_partition(0, |c| self.chunk_last_end(c) < lo);
        let mut cj = ci + self.chunk_partition(ci, |c| self.chunk_first(c) <= hi);
        // Everything below reads or rewrites chunks up to two past the
        // window (neighbours it absorbs): those carry no pending shift.
        self.settle_before((cj + 3).min(total));
        if cj == ci + 1 {
            self.splice_in_chunk(ci, lo, hi, d, cap, f);
            return;
        }
        let mut f = Some(f);
        let mut produced = None;
        if ci == cj {
            // Nothing in the window: maybe insert, then shift what follows.
            let mut out = Vec::new();
            if let Some(f) = f.take() {
                f(&[], &mut out);
            }
            if out.is_empty() {
                self.shift_from(ci, d);
                return;
            }
            // Common when decorating in document order: append to the chunk
            // before, which ends before `lo`.
            if ci > 0 && self.chunks[ci - 1].ivs.len() + out.len() <= cap {
                let c = &mut self.chunks[ci - 1];
                let base = c.base;
                c.ivs.extend(out.iter().map(|&(s, e)| (s - base, e - base)));
                c.note_end();
                self.shift_from(ci, d);
                return;
            }
            produced = Some(out);
        }
        let group: usize = self.chunks[ci..cj].iter().map(|c| c.ivs.len()).sum();
        if group * 4 < cap {
            // Absorb the neighbours so chunks do not fragment.
            ci = ci.saturating_sub(1);
            cj = (cj + 1).min(total);
        }
        let mut out = Vec::with_capacity(group + 8);
        let mut window = Vec::new();
        let mut after = Vec::new();
        for c in &self.chunks[ci..cj] {
            for i in 0..c.ivs.len() {
                let iv = c.get(i);
                if iv.1 < lo {
                    out.push(iv);
                } else if iv.0 > hi {
                    after.push((d.apply(iv.0), d.apply(iv.1)));
                } else {
                    window.push(iv);
                }
            }
        }
        match (produced, f.take()) {
            (Some(p), _) => out.extend(p),
            (None, Some(f)) => f(&window, &mut out),
            (None, None) => unreachable!("splice callback used twice"),
        }
        out.extend(after);
        if out.len() * 4 < cap && (ci > 0 || cj < total) {
            // A small result absorbs its neighbours too.
            let mut merged = Vec::with_capacity(out.len() + 2 * cap);
            if ci > 0 {
                ci -= 1;
                let c = &self.chunks[ci];
                merged.extend((0..c.ivs.len()).map(|i| c.get(i)));
            }
            merged.append(&mut out);
            if cj < total {
                let c = &self.chunks[cj];
                merged.extend((0..c.ivs.len()).map(|i| {
                    let (s, e) = c.get(i);
                    (d.apply(s), d.apply(e))
                }));
                cj += 1;
            }
            out = merged;
        }
        let pieces = rechunk(&out, cap);
        let next = ci + pieces.len();
        self.replace_chunks(ci..cj, pieces);
        self.shift_from(next, d);
    }

    /// [`RoleSet::splice`] when the window lies in chunk `ci` alone: edits the
    /// chunk in place, then rebalances it.
    fn splice_in_chunk(
        &mut self,
        ci: usize,
        lo: usize,
        hi: usize,
        d: Delta,
        cap: usize,
        f: impl FnOnce(&[Iv], &mut Vec<Iv>),
    ) {
        let c = &mut self.chunks[ci];
        let base = c.base;
        let wlo = c.ivs.partition_point(|&(_, e)| base + e < lo);
        let whi = wlo + c.ivs[wlo..].partition_point(|&(s, _)| base + s <= hi);
        let window: Vec<Iv> = c.ivs[wlo..whi]
            .iter()
            .map(|&(s, e)| (base + s, base + e))
            .collect();
        // No allocation for the common edit between two intervals.
        let mut out = Vec::new();
        f(&window, &mut out);
        if c.ivs.len() - window.len() + out.len() == 0 {
            self.replace_chunks(ci..ci + 1, Vec::new());
            self.shift_from(ci, d);
            return;
        }
        // Offsets stay relative to the chunk's first start; everything kept or
        // written lies at or after it (see `splice`'s contract).
        let new_base = match (wlo, out.first()) {
            (0, Some(&(s, _))) => s,
            (0, None) => d.apply(base + c.ivs[whi].0),
            _ => base,
        };
        if new_base != base || !d.is_zero() {
            for iv in &mut c.ivs[whi..] {
                *iv = (
                    d.apply(base + iv.0) - new_base,
                    d.apply(base + iv.1) - new_base,
                );
            }
        }
        c.ivs.splice(
            wlo..whi,
            out.iter().map(|&(s, e)| (s - new_base, e - new_base)),
        );
        c.base = new_base;
        c.note_end();
        self.shift_from(ci + 1, d);
        self.rebalance(ci, cap);
    }

    /// Splits chunk `ci` when it is over capacity; merges it with a neighbour
    /// when it is under a quarter full.
    fn rebalance(&mut self, ci: usize, cap: usize) {
        let n = self.chunks[ci].ivs.len();
        let (lo, hi) = if n > cap {
            (ci, ci + 1)
        } else if n * 4 < cap && self.chunks.len() > 1 {
            if ci > 0 { (ci - 1, ci + 1) } else { (0, 2) }
        } else {
            return;
        };
        self.settle_before(hi);
        let flat: Vec<Iv> = self.chunks[lo..hi]
            .iter()
            .flat_map(|c| (0..c.ivs.len()).map(move |i| c.get(i)))
            .collect();
        let pieces = rechunk(&flat, cap);
        self.replace_chunks(lo..hi, pieces);
    }

    /// Shifts every chunk from `from` on by `d` (lazily).
    fn shift_from(&mut self, from: usize, d: Delta) {
        if d.is_zero() || from >= self.chunks.len() {
            return;
        }
        self.move_step(from);
        self.step = self.step.wrapping_add(d.add).wrapping_sub(d.sub);
    }

    /// GTK's tag movement: delete `[a, a + k)`, then insert `n` characters at `a`.
    fn apply_edit(&mut self, a: usize, k: usize, n: usize, cap: usize) {
        let b = a.saturating_add(k);
        self.splice(a, b, Delta::new(n, k), cap, |w, out| {
            let (Some(first), Some(last)) = (w.first(), w.last()) else {
                return;
            };
            // Every interval of the window contains or touches `a` once the
            // deletion is done, so together they are one interval.
            let s = first.0.min(a);
            let t = last.1.max(b) - (b - a);
            if s >= t {
                return;
            }
            out.push(if s < a && a < t {
                (s, t + n)
            } else if a <= s {
                (s + n, t + n)
            } else {
                (s, t)
            });
        });
    }

    /// Adds `items` (sorted, merged); appends the characters that were not
    /// covered before to `flips`.
    fn add(&mut self, items: &[Iv], cap: usize, flips: &mut Vec<Iv>) {
        let (Some(first), Some(last)) = (items.first(), items.last()) else {
            return;
        };
        self.splice(first.0, last.1, Delta::ZERO, cap, |w, out| {
            difference(items, w, |iv| flips.push(iv));
            union_into(w, items, out);
        });
    }

    /// Removes `items` (sorted, merged); appends the characters that were
    /// covered before to `flips`.
    fn subtract(&mut self, items: &[Iv], cap: usize, flips: &mut Vec<Iv>) {
        let (Some(first), Some(last)) = (items.first(), items.last()) else {
            return;
        };
        self.splice(first.0, last.1, Delta::ZERO, cap, |w, out| {
            intersection(w, items, |iv| flips.push(iv));
            difference(w, items, |iv| out.push(iv));
        });
    }
}

/// Cuts `flat` into chunks: one if it fits, otherwise half-full chunks of
/// near-equal size (so later insertions have room and no chunk is tiny).
fn rechunk(flat: &[Iv], cap: usize) -> Vec<Chunk> {
    if flat.is_empty() {
        return Vec::new();
    }
    if flat.len() <= cap {
        return vec![Chunk::new(flat)];
    }
    let pieces = flat.len().div_ceil((cap / 2).max(1));
    let (size, extra) = (flat.len() / pieces, flat.len() % pieces);
    let mut out = Vec::with_capacity(pieces);
    let mut at = 0;
    for i in 0..pieces {
        let n = size + usize::from(i < extra);
        out.push(Chunk::new(&flat[at..at + n]));
        at += n;
    }
    out
}

/// Calls `out` with each maximal piece of `a` not covered by `b`
/// (both sorted and disjoint).
fn difference(a: &[Iv], b: &[Iv], mut out: impl FnMut(Iv)) {
    let mut j = 0;
    for &(s0, e) in a {
        let mut s = s0;
        while j < b.len() && b[j].1 <= s {
            j += 1;
        }
        let mut k = j;
        while s < e {
            match b.get(k) {
                Some(&(bs, be)) if bs < e => {
                    if bs > s {
                        out((s, bs));
                    }
                    s = s.max(be);
                    k += 1;
                }
                _ => {
                    out((s, e));
                    break;
                }
            }
        }
    }
}

/// Calls `out` with each non-empty intersection of `a` and `b`
/// (both sorted and disjoint), in order.
fn intersection(a: &[Iv], b: &[Iv], mut out: impl FnMut(Iv)) {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let s = a[i].0.max(b[j].0);
        let e = a[i].1.min(b[j].1);
        if s < e {
            out((s, e));
        }
        if a[i].1 <= b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// Appends the union of `a` and `b` (both sorted and disjoint), merged so that
/// no two output intervals overlap or touch.
fn union_into(a: &[Iv], b: &[Iv], out: &mut Vec<Iv>) {
    let start = out.len();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        let next = if j == b.len() || (i < a.len() && a[i].0 <= b[j].0) {
            i += 1;
            a[i - 1]
        } else {
            j += 1;
            b[j - 1]
        };
        let merge = out.len() > start && out.last().is_some_and(|l| next.0 <= l.1);
        match out.last_mut() {
            Some(last) if merge => last.1 = last.1.max(next.1),
            _ => out.push(next),
        }
    }
}

fn overlap(a: Iv, b: Iv) -> usize {
    a.1.min(b.1).saturating_sub(a.0.max(b.0))
}

/// Groups `(range, role)` items by role, each sorted and merged; drops empty ranges.
fn group_by_role(items: &[(CharRange, Role)]) -> BTreeMap<Role, Vec<Iv>> {
    let mut by: BTreeMap<Role, Vec<Iv>> = BTreeMap::new();
    for (r, role) in items {
        if r.start < r.end {
            by.entry(*role).or_default().push((r.start, r.end));
        }
    }
    for v in by.values_mut() {
        v.sort_unstable();
        v.dedup_by(|next, prev| {
            let merge = next.0 <= prev.1;
            if merge {
                prev.1 = prev.1.max(next.1);
            }
            merge
        });
    }
    by
}

/// True when some range of `dirty` (normalised) intersects `[s, e)`.
fn intersects(dirty: &[CharRange], s: usize, e: usize) -> bool {
    let i = dirty.partition_point(|d| d.end <= s);
    dirty.get(i).is_some_and(|d| d.start < e)
}

/// Calls `out` with the pieces of `iv` outside `dirty` (normalised).
fn outside_dirty(dirty: &[CharRange], iv: Iv, mut out: impl FnMut(Iv)) {
    let mut s = iv.0;
    let mut i = dirty.partition_point(|d| d.end <= s);
    while s < iv.1 {
        match dirty.get(i) {
            Some(d) if d.start < iv.1 => {
                if d.start > s {
                    out((s, d.start));
                }
                s = s.max(d.end);
                i += 1;
            }
            _ => {
                out((s, iv.1));
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Region cache
// ---------------------------------------------------------------------------

/// What a region's coverage is supposed to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Key {
    /// A gap: no coverage at all.
    #[default]
    Empty,
    /// The coverage of a self-contained block with this hash.
    Block(u64),
}

#[derive(Clone, Copy, Debug)]
struct Seg {
    start: usize,
    end: usize,
    info: usize,
}

#[derive(Clone, Debug, Default)]
struct SegInfo {
    key: Key,
    /// |applied ∆ target| inside the region, in (character, role) pairs.
    distance: i64,
    /// The target coverage, relative to the region start, sorted by (role, start).
    target: Vec<(Role, Iv)>,
}

impl SegInfo {
    /// Characters of `p` (relative) that the target gives `role`.
    fn target_overlap(&self, role: Role, p: Iv) -> usize {
        let t = &self.target;
        let lo = t.partition_point(|x| x.0 < role);
        let hi = lo + t[lo..].partition_point(|x| x.0 == role);
        let rs = &t[lo..hi];
        let mut i = rs.partition_point(|x| x.1.1 <= p.0);
        let mut n = 0;
        while i < rs.len() && rs[i].1.0 < p.1 {
            n += overlap(rs[i].1, p);
            i += 1;
        }
        n
    }
}

/// `Seg::info` of a region an edit forgot.
const DEAD: usize = usize::MAX;

#[derive(Clone, Debug, Default)]
struct Cache {
    /// Sorted by start, disjoint. Entries from `step_at` on carry a pending
    /// shift of `step` (two's complement): an edit moves every region after
    /// it, and moving the shift costs only the entries between its old and
    /// new place, so typing at one spot costs O(log regions) per keystroke.
    segs: Vec<Seg>,
    step_at: usize,
    step: usize,
    infos: Vec<SegInfo>,
    /// Regions the last diff compared span by span (for tests).
    exact_regions: usize,
}

impl Cache {
    #[inline]
    fn at(&self, i: usize) -> (usize, usize) {
        let g = self.segs[i];
        if i >= self.step_at {
            (
                g.start.wrapping_add(self.step),
                g.end.wrapping_add(self.step),
            )
        } else {
            (g.start, g.end)
        }
    }

    /// Number of entries `i` with `pred(start, end)`, for a predicate true on a prefix.
    fn partition(&self, pred: impl Fn(usize, usize) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.segs.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (s, e) = self.at(mid);
            if pred(s, e) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Moves the pending shift so that it applies from `k` on: entries
    /// between the old and the new place are updated.
    fn move_step(&mut self, k: usize) {
        let k = k.min(self.segs.len());
        if self.step == 0 {
            self.step_at = k;
            return;
        }
        let d = self.step;
        if k > self.step_at {
            for g in &mut self.segs[self.step_at..k] {
                g.start = g.start.wrapping_add(d);
                g.end = g.end.wrapping_add(d);
            }
        } else {
            for g in &mut self.segs[k..self.step_at] {
                g.start = g.start.wrapping_sub(d);
                g.end = g.end.wrapping_sub(d);
            }
        }
        self.step_at = k;
        if k == self.segs.len() {
            // No entry carries it any more: the next edit starts afresh
            // instead of moving it back over every entry.
            self.step = 0;
        }
    }

    /// No entry below `k` carries the pending shift afterwards.
    fn settle_before(&mut self, k: usize) {
        if self.step_at < k {
            self.move_step(k);
        }
    }

    /// GTK's edit (delete `[a, b)`, then insert at `a`) moves regions: one
    /// that ends at or before `a` stays, one that starts at or after `b`
    /// moves, any other is forgotten (for an insertion, `b == a`: forgotten
    /// when `a` is strictly inside). A forgotten region keeps a place, mapped
    /// like a tag, so the entries stay sorted until a diff replaces it.
    fn on_edit(&mut self, e: &Edit) {
        if self.segs.is_empty() {
            return;
        }
        let a = e.offset;
        let b = a.saturating_add(e.removed);
        let i0 = self.partition(|_, end| end <= a);
        let i1 = self.partition(|s, _| s < b).max(i0);
        if i1 > i0 {
            self.settle_before(i1);
            for g in &mut self.segs[i0..i1] {
                let r = map_range_shrink(&(g.start..g.end), e, GTK_GRAVITY);
                *g = Seg {
                    start: r.start,
                    end: r.end,
                    info: DEAD,
                };
            }
        }
        let d = e.inserted.wrapping_sub(e.removed);
        if d != 0 && i1 < self.segs.len() {
            self.move_step(i1);
            self.step = self.step.wrapping_add(d);
        }
    }

    /// Keeps distances exact: `flips` are the characters of `role` whose state
    /// actually changed (removed when `removal`, added otherwise).
    fn on_flips(&mut self, role: Role, flips: &[Iv], removal: bool) {
        for &(s, e) in flips {
            let mut i = self.partition(|_, end| end <= s);
            while i < self.segs.len() {
                let (gs, ge) = self.at(i);
                if gs >= e {
                    break;
                }
                let info = self.segs[i].info;
                i += 1;
                if info == DEAD {
                    continue;
                }
                let p = (s.max(gs), e.min(ge));
                let info = &mut self.infos[info];
                let inter = info.target_overlap(role, (p.0 - gs, p.1 - gs)) as i64;
                let len = (p.1 - p.0) as i64;
                info.distance += if removal {
                    2 * inter - len
                } else {
                    len - 2 * inter
                };
                debug_assert!(info.distance >= 0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Diff
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Region {
    start: usize,
    end: usize,
    /// Cache key when the region's coverage is fully described by it.
    key: Option<Key>,
    /// The storage block of a block document's region ([`NO_BLOCK`] for gaps
    /// and for flat documents).
    blk: usize,
}

const NO_BLOCK: usize = usize::MAX;

/// The new document cut into regions (blocks and the gaps between them,
/// covering `0..end`), plus the spans that cross region boundaries.
struct Plan {
    regions: Vec<Region>,
    /// Indices of spans that end after the end of the region they start in.
    crossers: Vec<usize>,
}

impl Plan {
    fn new(blocks: &[BlockSpan], spans: &[Span], min_end: usize) -> Self {
        let mut regions = Vec::with_capacity(blocks.len() * 2 + 1);
        let mut is_block = Vec::with_capacity(blocks.len() * 2 + 1);
        let mut cursor = 0;
        for b in blocks {
            let r = &b.range;
            if r.start < cursor || r.start >= r.end {
                continue; // overlapping or empty: its text is handled as stray
            }
            if r.start > cursor {
                regions.push(Region {
                    start: cursor,
                    end: r.start,
                    key: Some(Key::Empty),
                    blk: NO_BLOCK,
                });
                is_block.push(false);
            }
            let key = (b.hash != BlockSpan::NO_HASH).then_some(Key::Block(b.hash));
            regions.push(Region {
                start: r.start,
                end: r.end,
                key,
                blk: NO_BLOCK,
            });
            is_block.push(true);
            cursor = r.end;
        }
        // Open tail; trimmed once the spans are known.
        regions.push(Region {
            start: cursor,
            end: usize::MAX,
            key: Some(Key::Empty),
            blk: NO_BLOCK,
        });
        is_block.push(false);

        // A region is described by its key only when no span crosses its
        // boundary, and a gap only when no span touches it at all.
        let mut crossers = Vec::new();
        let mut frontier = 0;
        let mut ri = 0;
        for (idx, sp) in spans.iter().enumerate() {
            let (s, e) = (sp.range.start, sp.range.end);
            if s >= e {
                continue;
            }
            while regions[ri].end <= s {
                ri += 1;
                if frontier > regions[ri].start {
                    regions[ri].key = None;
                }
            }
            let r = &mut regions[ri];
            if !is_block[ri] || e > r.end {
                r.key = None;
            }
            if e > r.end {
                crossers.push(idx);
            }
            frontier = frontier.max(e);
        }
        for r in &mut regions[ri + 1..] {
            if frontier > r.start {
                r.key = None;
            }
        }
        let end = min_end.max(frontier).max(cursor);
        let tail = regions.len() - 1;
        if end > regions[tail].start {
            regions[tail].end = end;
        } else {
            regions.pop();
        }
        Plan { regions, crossers }
    }
}

impl Plan {
    /// The regions of [`Plan::new`] that meet `w` (same bounds and keys) and
    /// the crossers they need (spans that cross a boundary of one of them, or
    /// reach into them from before), without planning the rest of the
    /// document. Blocks are found by binary search; the spans take one
    /// read-only pass, which also checks that they are sorted by start.
    /// `None` when the spans are not sorted or the blocks overlap or are out
    /// of order; then only the whole-document plan is exact.
    fn window(blocks: &[BlockSpan], spans: &[Span], min_end: usize, w: &CharRange) -> Option<Plan> {
        let ordered = blocks.iter().all(|b| b.range.start <= b.range.end)
            && blocks
                .windows(2)
                .all(|p| p[0].range.end <= p[1].range.start);
        if !ordered || w.start >= w.end {
            return None;
        }
        // Plan::new skips empty blocks; its cursor is the end of the last
        // non-empty block so far.
        let nonempty = |b: &BlockSpan| b.range.start < b.range.end;
        let first = blocks.partition_point(|b| b.range.end <= w.start);
        let mut cursor = blocks[..first]
            .iter()
            .rev()
            .find(|b| nonempty(b))
            .map_or(0, |b| b.range.end);
        let mut regions = Vec::new();
        let mut is_block = Vec::new();
        let mut tail = false;
        for b in blocks[first..].iter().filter(|b| nonempty(b)) {
            let r = &b.range;
            if r.start > cursor && r.start > w.start && cursor < w.end {
                regions.push(Region {
                    start: cursor,
                    end: r.start,
                    key: Some(Key::Empty),
                    blk: NO_BLOCK,
                });
                is_block.push(false);
            }
            if r.start >= w.end {
                break;
            }
            regions.push(Region {
                start: r.start,
                end: r.end,
                key: (b.hash != BlockSpan::NO_HASH).then_some(Key::Block(b.hash)),
                blk: NO_BLOCK,
            });
            is_block.push(true);
            cursor = r.end;
        }
        let last_block_end = blocks
            .iter()
            .rev()
            .find(|b| nonempty(b))
            .map_or(0, |b| b.range.end);
        if cursor == last_block_end && cursor < w.end {
            // The open tail after the last block; trimmed below.
            regions.push(Region {
                start: cursor,
                end: usize::MAX,
                key: Some(Key::Empty),
                blk: NO_BLOCK,
            });
            is_block.push(false);
            tail = true;
        }
        let Some(r0) = regions.first().map(|r| r.start) else {
            return Some(Plan {
                regions,
                crossers: Vec::new(),
            });
        };

        // One pass: sortedness, the frontier before the window, the spans
        // reaching into it, and the end of the furthest span (for the tail).
        let mut crossers = Vec::new();
        let (mut prev, mut frontier, mut furthest) = (0, 0, 0);
        for (i, sp) in spans.iter().enumerate() {
            let (s, e) = (sp.range.start, sp.range.end);
            if s < prev {
                return None;
            }
            prev = s;
            if s < e {
                furthest = furthest.max(e);
                if s < r0 {
                    frontier = frontier.max(e);
                    if e > r0 {
                        crossers.push(i);
                    }
                }
            }
        }

        // Plan::new's rules over the window's regions only.
        let from = spans.partition_point(|sp| sp.range.start < r0);
        let mut ri = 0;
        if frontier > regions[0].start {
            regions[0].key = None;
        }
        for (idx, sp) in spans.iter().enumerate().skip(from) {
            let (s, e) = (sp.range.start, sp.range.end);
            if s >= e {
                continue;
            }
            while ri < regions.len() && regions[ri].end <= s {
                ri += 1;
                if ri < regions.len() && frontier > regions[ri].start {
                    regions[ri].key = None;
                }
            }
            if ri == regions.len() {
                break;
            }
            let r = &mut regions[ri];
            if !is_block[ri] || e > r.end {
                r.key = None;
            }
            if e > r.end {
                crossers.push(idx);
            }
            frontier = frontier.max(e);
        }
        for r in regions.iter_mut().skip(ri + 1) {
            if frontier > r.start {
                r.key = None;
            }
        }
        if tail {
            let end = min_end.max(furthest).max(cursor);
            let t = regions.len() - 1;
            if end > regions[t].start {
                regions[t].end = end;
            } else {
                regions.pop();
            }
        }
        Some(Plan { regions, crossers })
    }
}

struct RegionDiff {
    patch: Option<BlockPatch>,
    target: Vec<(Role, Iv)>,
    distance: i64,
}

/// Where a region's target spans come from.
#[derive(Clone, Copy)]
enum Src<'a> {
    /// A flat document: its spans (sorted by start) and the ones that cross a
    /// region boundary.
    Flat {
        spans: &'a [Span],
        crossers: &'a [usize],
    },
    /// A block document: a block region's spans are its storage block's.
    Blocks(&'a BlockDoc),
}

/// The regions of a block document (its non-empty storage blocks and the
/// gaps between its storage blocks, empty ones included, covering `0..` the
/// larger of `min_end` and the last block's end), or only those around
/// `window`. No span lies outside its storage block, so a block region is
/// described by its hash (when it has one) and a gap by being empty.
fn plan_blocks(doc: &BlockDoc, min_end: usize, window: Option<&CharRange>) -> Vec<Region> {
    let n = doc.storage_block_count();
    let (mut j, mut cursor) = match window {
        None => (0, 0),
        Some(w) => {
            let j = doc.first_ending_after(w.start);
            // Block ends never decrease: the one before is the furthest.
            (j, if j > 0 { doc.storage(j - 1).1 } else { 0 })
        }
    };
    let mut regions = Vec::new();
    let mut exhausted = true;
    while j < n {
        let (s, e, h) = doc.storage(j);
        if s > cursor && window.is_none_or(|w| s > w.start && cursor < w.end) {
            regions.push(Region {
                start: cursor,
                end: s,
                key: Some(Key::Empty),
                blk: NO_BLOCK,
            });
        }
        if window.is_some_and(|w| s >= w.end) {
            exhausted = false;
            break;
        }
        if s < e {
            regions.push(Region {
                start: s,
                end: e,
                key: (h != BlockSpan::NO_HASH).then_some(Key::Block(h)),
                blk: j,
            });
        }
        cursor = cursor.max(e);
        j += 1;
    }
    let end = min_end.max(cursor);
    if exhausted && end > cursor && window.is_none_or(|w| cursor < w.end) {
        regions.push(Region {
            start: cursor,
            end,
            key: Some(Key::Empty),
            blk: NO_BLOCK,
        });
    }
    regions
}

/// Exact, span-by-span comparison of regions visited in document order.
struct Exact<'a> {
    src: Src<'a>,
    next_crosser: usize,
    active: Vec<usize>,
    span_from: usize,
    roles: Vec<(Role, &'a RoleSet, Cursor)>,
    dirty: &'a [CharRange],
    pieces: Vec<(Role, Iv)>,
    current: Vec<(Role, Iv)>,
}

impl<'a> Exact<'a> {
    fn new(roles: &'a BTreeMap<Role, RoleSet>, src: Src<'a>, dirty: &'a [CharRange]) -> Self {
        Exact {
            src,
            next_crosser: 0,
            active: Vec::new(),
            span_from: 0,
            roles: roles
                .iter()
                .map(|(&r, s)| (r, s, Cursor::default()))
                .collect(),
            dirty,
            pieces: Vec::new(),
            current: Vec::new(),
        }
    }

    fn region(&mut self, reg: &Region, is_dirty: bool, want_target: bool) -> RegionDiff {
        let (qs, qe) = (reg.start, reg.end);
        self.pieces.clear();
        match self.src {
            Src::Flat { spans, crossers } => {
                // Spans starting here, plus spans reaching in from before.
                let lo = self.span_from
                    + spans[self.span_from..].partition_point(|s| s.range.start < qs);
                let hi = lo + spans[lo..].partition_point(|s| s.range.start < qe);
                self.span_from = hi;
                for sp in &spans[lo..hi] {
                    if sp.range.start < sp.range.end {
                        self.pieces
                            .push((sp.role, (sp.range.start, sp.range.end.min(qe))));
                    }
                }
                while let Some(&i) = crossers.get(self.next_crosser) {
                    if spans[i].range.start >= qs {
                        break;
                    }
                    self.active.push(i);
                    self.next_crosser += 1;
                }
                self.active.retain(|&i| spans[i].range.end > qs);
                for &i in &self.active {
                    let sp = &spans[i];
                    self.pieces.push((sp.role, (qs, sp.range.end.min(qe))));
                }
            }
            Src::Blocks(doc) => {
                if reg.blk != NO_BLOCK {
                    let base = doc.storage(reg.blk).0;
                    for sp in doc.rel_spans(reg.blk) {
                        let (s, e) = (base + sp.range.start, base + sp.range.end);
                        if s < e {
                            self.pieces.push((sp.role, (s.max(qs), e.min(qe))));
                        }
                    }
                }
            }
        }
        self.pieces.sort_unstable();
        let mut target: Vec<(Role, Iv)> = Vec::with_capacity(self.pieces.len());
        for &(role, iv) in &self.pieces {
            match target.last_mut() {
                Some((r, last)) if *r == role && iv.0 <= last.1 => last.1 = last.1.max(iv.1),
                _ => target.push((role, iv)),
            }
        }

        // Applied coverage.
        self.current.clear();
        for (role, set, cur) in &mut self.roles {
            set.seek(cur, qs);
            let mut c = *cur;
            while let Some((s, e)) = set.at(c) {
                if s >= qe {
                    break;
                }
                self.current.push((*role, (s.max(qs), e.min(qe))));
                set.step(&mut c);
            }
        }

        // Per role: remove = applied - target, add = target - applied.
        let mut remove = Vec::new();
        let mut add = Vec::new();
        let mut distance: i64 = 0;
        let (cur, tgt) = (&self.current, &target);
        let (mut i, mut j) = (0, 0);
        let mut ca: Vec<Iv> = Vec::new();
        let mut ta: Vec<Iv> = Vec::new();
        while i < cur.len() || j < tgt.len() {
            let role = match (cur.get(i), tgt.get(j)) {
                (Some(a), Some(b)) => a.0.min(b.0),
                (Some(a), None) => a.0,
                (None, Some(b)) => b.0,
                (None, None) => unreachable!(),
            };
            ca.clear();
            while i < cur.len() && cur[i].0 == role {
                ca.push(cur[i].1);
                i += 1;
            }
            ta.clear();
            while j < tgt.len() && tgt[j].0 == role {
                ta.push(tgt[j].1);
                j += 1;
            }
            let dirty = self.dirty;
            let mut emit = |list: &mut Vec<(CharRange, Role)>, iv: Iv| {
                distance += (iv.1 - iv.0) as i64;
                if is_dirty {
                    outside_dirty(dirty, iv, |p| list.push((p.0..p.1, role)));
                } else {
                    list.push((iv.0..iv.1, role));
                }
            };
            difference(&ca, &ta, |iv| emit(&mut remove, iv));
            difference(&ta, &ca, |iv| emit(&mut add, iv));
        }
        let key = |x: &(CharRange, Role)| (x.0.start, x.0.end, x.1);
        remove.sort_unstable_by_key(key);
        add.sort_unstable_by_key(key);
        let patch = (!remove.is_empty() || !add.is_empty()).then_some(BlockPatch {
            region: qs..qe,
            remove,
            add,
        });
        let target = if want_target {
            target
                .into_iter()
                .map(|(r, (s, e))| (r, (s - qs, e - qs)))
                .collect()
        } else {
            Vec::new()
        };
        RegionDiff {
            patch,
            target,
            distance,
        }
    }
}

#[cfg(test)]
mod tests;
