//! Edit log and range mapping with GTK's tag-gravity rule.
//!
//! Measured on GTK 4.24.2 (and the rule GtkTextBuffer has had since GTK 2):
//! text inserted **strictly inside** a tagged range gets the tag; text inserted
//! exactly at a range's start or end does **not**. `insert_range` copies the
//! source range's tags and emits `apply-tag`.
//!
//! An [`Edit`] that both removes and inserts means "delete, then insert at the
//! same offset", which is what GtkTextBuffer does for a replace. Every function
//! here maps such an edit exactly as the two steps in that order.

use crate::{BlockSpan, CharRange, Document, Span};
use std::borrow::Cow;
use std::collections::VecDeque;

/// One buffer change, in character offsets: at `offset`, `removed` characters
/// were deleted and then `inserted` characters were inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    pub offset: usize,
    pub removed: usize,
    pub inserted: usize,
}

impl Edit {
    pub fn insert(offset: usize, len: usize) -> Self {
        Edit {
            offset,
            removed: 0,
            inserted: len,
        }
    }
    pub fn delete(offset: usize, len: usize) -> Self {
        Edit {
            offset,
            removed: len,
            inserted: 0,
        }
    }
    /// The end of the removed range in pre-edit coordinates.
    pub fn removed_end(&self) -> usize {
        self.offset + self.removed
    }
}

/// How insertions at a range boundary behave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gravity {
    /// Insertion exactly at `range.start` extends the range.
    pub start_extends: bool,
    /// Insertion exactly at `range.end` extends the range.
    pub end_extends: bool,
}

/// GTK's rule (measured): boundary insertions never extend a tag.
pub const GTK_GRAVITY: Gravity = Gravity {
    start_extends: false,
    end_extends: false,
};

/// The deleted range `[a, b)` of `e` (saturating, so garbage never overflows).
fn deleted(e: &Edit) -> (usize, usize) {
    (e.offset, e.offset.saturating_add(e.removed))
}

/// Where a position goes when `[a, b)` is deleted; positions inside collapse to `a`.
fn clamp_deleted(x: usize, a: usize, b: usize) -> usize {
    if x <= a {
        x
    } else if x >= b {
        x - (b - a)
    } else {
        a
    }
}

/// True when `e` cuts `r`: its deleted range holds `r`'s start or end strictly
/// inside, or deletes the whole (non-empty) range. An empty range is a point; it
/// is cut only when that point lies strictly inside the deleted range.
fn cuts(r: &CharRange, e: &Edit) -> bool {
    if e.removed == 0 {
        return false;
    }
    let (s, t) = (r.start, r.end.max(r.start));
    let (a, b) = deleted(e);
    let inside = |x: usize| a < x && x < b;
    if s == t {
        inside(s)
    } else {
        inside(s) || inside(t) || (a <= s && t <= b)
    }
}

/// Maps `r` through one edit. Returns `None` when the edit cuts the range: a
/// deleted region contains the range's start or end strictly inside it, or the
/// range is deleted entirely. A deletion entirely inside the range shrinks it; an
/// insertion strictly inside grows it; boundary insertions follow `g`.
///
/// An edit that removes and inserts is the deletion followed by the insertion,
/// so replacing the first character of a range does not give the new character
/// the range (with [`GTK_GRAVITY`]), and replacing a whole range cuts it.
/// An empty range is a point that moves with the character after it.
pub fn map_range(r: &CharRange, e: &Edit, g: Gravity) -> Option<CharRange> {
    if cuts(r, e) {
        None
    } else {
        Some(map_range_shrink(r, e, g))
    }
}

/// Where a tag covering `r` ends up after `e`, the way GTK moves it: a deletion
/// shrinks the range (to empty if it deletes all of it) and never cuts it; an
/// insertion strictly inside grows it; boundary insertions follow `g`. Equals
/// [`map_range`] whenever that returns `Some`. An empty result's position is
/// meaningless.
pub fn map_range_shrink(r: &CharRange, e: &Edit, g: Gravity) -> CharRange {
    let (mut s, mut t) = (r.start, r.end.max(r.start));
    let a = e.offset;
    if e.removed > 0 {
        let (_, b) = deleted(e);
        s = clamp_deleted(s, a, b);
        t = clamp_deleted(t, a, b);
    }
    let n = e.inserted;
    if n > 0 {
        if s == t {
            // A point: it moves with the character after it.
            if a <= s {
                s += n;
                t += n;
            }
        } else if a < s || (a == s && !g.start_extends) {
            s += n;
            t += n;
        } else if a == s || a < t || (a == t && g.end_extends) {
            t += n;
        }
    }
    s..t
}

/// Maps `r` through `edits` in order.
pub fn map_range_through(r: &CharRange, edits: &[Edit], g: Gravity) -> Option<CharRange> {
    let mut cur = r.clone();
    for e in edits {
        cur = map_range(&cur, e, g)?;
    }
    Some(cur)
}

/// [`map_range_shrink`] through `edits` in order.
pub fn map_range_shrink_through(r: &CharRange, edits: &[Edit], g: Gravity) -> CharRange {
    let mut cur = r.clone();
    for e in edits {
        cur = map_range_shrink(&cur, e, g);
    }
    cur
}

/// Maps a single offset (a point, such as a caret or a pipe position).
/// Returns `None` when a deletion removed the character at that position.
/// Otherwise the result is where that character is now: an insertion exactly at
/// `x` pushes it right.
pub fn map_offset(x: usize, e: &Edit) -> Option<usize> {
    let (a, b) = deleted(e);
    if x < a {
        Some(x)
    } else if x < b {
        None
    } else {
        Some(x - e.removed + e.inserted)
    }
}

/// [`map_offset`] through `edits` in order.
pub fn map_offset_through(x: usize, edits: &[Edit]) -> Option<usize> {
    edits.iter().try_fold(x, map_offset)
}

/// True when some edit changed the characters of `r`: deleted at least one of
/// them, or inserted text strictly inside it (or at a boundary that `g` extends).
/// Edits before or after `r`, including insertions exactly at its ends with
/// [`GTK_GRAVITY`], only move it.
pub fn edits_touch(r: &CharRange, edits: &[Edit], g: Gravity) -> bool {
    let mut cur = r.clone();
    for e in edits {
        let (s, t) = (cur.start, cur.end.max(cur.start));
        let (a, b) = deleted(e);
        if e.removed > 0 && a < t && b > s {
            return true;
        }
        let (s2, t2) = (clamp_deleted(s, a, b), clamp_deleted(t, a, b));
        if e.inserted > 0
            && s2 < t2
            && ((s2 < a && a < t2) || (a == s2 && g.start_extends) || (a == t2 && g.end_extends))
        {
            return true;
        }
        cur = map_range_shrink(&cur, e, g);
    }
    false
}

/// Sorts `v`, merges overlapping and touching ranges and drops empty ones.
pub(crate) fn normalize_ranges(mut v: Vec<CharRange>) -> Vec<CharRange> {
    v.retain(|r| r.start < r.end);
    v.sort_unstable_by_key(|r| (r.start, r.end));
    let mut out: Vec<CharRange> = Vec::with_capacity(v.len());
    for r in v {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// A maximal stretch of an edit list whose edits are ordered and disjoint in
/// the stretch's input coordinates: ascending (each edit starts at or after
/// the end of the text the previous one inserted, as Replace All makes them)
/// or descending (each edit ends at or before the previous one's offset, as
/// undoing Replace All makes them). An item then interacts only with the
/// edits whose extent touches it; every edit left of it only shifts it and
/// every edit right of it leaves it alone (under [`GTK_GRAVITY`]), so mapping
/// costs a binary search plus the touching edits instead of the whole list.
#[derive(Debug)]
pub(crate) struct Run<'a> {
    pub(crate) edits: &'a [Edit],
    pub(crate) ascending: bool,
    /// Start and end of each edit's deleted range in the run's input coordinates.
    pub(crate) starts: Vec<usize>,
    pub(crate) ends: Vec<usize>,
    /// Ascending: `sums[i]` is the net size change of the edits before `i`.
    /// Descending: of the edits from `i` on. `sums.len() == edits.len() + 1`.
    sums: Vec<i128>,
}

fn net(e: &Edit) -> i128 {
    e.inserted as i128 - e.removed as i128
}

fn shift_by(x: usize, d: i128) -> usize {
    (x as i128 + d).max(0) as usize
}

/// A [`Run`] seen from the items of one stretch of text ([`Run::local`]):
/// the same mapping, each item's edits searched among the stretch's only.
pub(crate) struct Local<'r, 'a> {
    run: &'r Run<'a>,
    lim: (usize, usize),
}

impl Local<'_, '_> {
    pub(crate) fn range(&self, r: &CharRange) -> Option<CharRange> {
        self.run.range_in(self.lim, r)
    }

    pub(crate) fn shrink(&self, r: &CharRange) -> CharRange {
        self.run.shrink_in(self.lim, r)
    }

    pub(crate) fn touched(&self, r: &CharRange) -> bool {
        self.run.touched_in(self.lim, r)
    }

    pub(crate) fn point(&self, x: usize) -> Option<usize> {
        self.run.point_in(self.lim, x)
    }

    /// `(first start, last end, shift before, shift after)` of the
    /// stretch's edits, in the run's input coordinates: a position before
    /// the first start moves by the shift before, one after the last end by
    /// the shift after, and neither is touched. `None` without edits.
    pub(crate) fn span(&self) -> Option<(usize, usize, i128, i128)> {
        let (a, b) = self.lim;
        if a >= b {
            return None;
        }
        let r = self.run;
        let starts = &r.starts[a..b];
        let ends = &r.ends[a..b];
        let first = *starts.iter().min()?;
        let last = *ends.iter().max()?;
        Some(if r.ascending {
            (first, last, r.sums[a], r.sums[b])
        } else {
            (first, last, r.sums[b], r.sums[a])
        })
    }
}

/// Cuts `edits` into [`Run`]s, greedily and in order.
pub(crate) fn split_runs(edits: &[Edit]) -> Vec<Run<'_>> {
    let mut runs = Vec::new();
    let mut from = 0;
    while from < edits.len() {
        // None while every pair so far fits both directions (a deletion
        // followed by an insertion at the same offset).
        let mut dir: Option<bool> = None;
        let mut to = from + 1;
        while to < edits.len() {
            let (p, e) = (&edits[to - 1], &edits[to]);
            let asc = e.offset >= p.offset.saturating_add(p.inserted);
            let desc = e.offset.saturating_add(e.removed) <= p.offset;
            let fits = match dir {
                None if asc && desc => true,
                None => {
                    dir = if asc {
                        Some(true)
                    } else {
                        desc.then_some(false)
                    };
                    dir.is_some()
                }
                Some(true) => asc,
                Some(false) => desc,
            };
            if !fits {
                break;
            }
            to += 1;
        }
        runs.push(Run::new(&edits[from..to], dir.unwrap_or(true)));
        from = to;
    }
    runs
}

impl<'a> Run<'a> {
    fn new(edits: &'a [Edit], ascending: bool) -> Self {
        let m = edits.len();
        let mut starts = Vec::with_capacity(m);
        let mut ends = Vec::with_capacity(m);
        let mut sums = vec![0i128; m + 1];
        if ascending {
            for (i, e) in edits.iter().enumerate() {
                // The edits before this one all lie left of it: undo their shift.
                let s = shift_by(e.offset, -sums[i]);
                starts.push(s);
                ends.push(s.saturating_add(e.removed));
                sums[i + 1] = sums[i] + net(e);
            }
        } else {
            for e in edits {
                // The edits before this one all lie right of it: no shift.
                starts.push(e.offset);
                ends.push(e.offset.saturating_add(e.removed));
            }
            for i in (0..m).rev() {
                sums[i] = sums[i + 1] + net(&edits[i]);
            }
        }
        Run {
            edits,
            ascending,
            starts,
            ends,
            sums,
        }
    }

    /// The edits whose closed extent `[start, end]` meets `[s, t]` (a
    /// contiguous index range), and the shift the other edits apply: before
    /// them (ascending) or after them (descending).
    fn window(&self, s: usize, t: usize) -> (usize, usize, i128) {
        self.window_in((0, self.edits.len()), s, t)
    }

    /// [`Run::window`], searching only the edits `lim.0..lim.1`, which must
    /// hold every edit whose extent meets `[s, t]` ([`Run::local`]).
    fn window_in(&self, lim: (usize, usize), s: usize, t: usize) -> (usize, usize, i128) {
        let (a, b) = lim;
        if self.ascending {
            let i1 = a + self.ends[a..b].partition_point(|&e| e < s);
            let i2 = i1 + self.starts[i1..b].partition_point(|&x| x <= t);
            (i1, i2, self.sums[i1])
        } else {
            let i1 = a + self.starts[a..b].partition_point(|&x| x > t);
            let i2 = i1 + self.ends[i1..b].partition_point(|&e| e >= s);
            (i1, i2, self.sums[i2])
        }
    }

    /// The run as seen from the items of `[lo, hi]` (in the run's input
    /// coordinates): the edits whose extent meets it are found once, and
    /// each item mapped with [`Local`] searches only those, not the whole
    /// run (Replace All's thousands of edits).
    pub(crate) fn local(&self, lo: usize, hi: usize) -> Local<'_, 'a> {
        let (a, b, _) = self.window(lo, hi);
        Local {
            run: self,
            lim: (a, b),
        }
    }

    fn shift_range(r: CharRange, d: i128) -> CharRange {
        shift_by(r.start, d)..shift_by(r.end, d)
    }

    pub(crate) fn range(&self, r: &CharRange) -> Option<CharRange> {
        self.range_in((0, self.edits.len()), r)
    }

    fn range_in(&self, lim: (usize, usize), r: &CharRange) -> Option<CharRange> {
        let t = r.end.max(r.start);
        let (i1, i2, d) = self.window_in(lim, r.start, t);
        let mut cur = if self.ascending {
            shift_by(r.start, d)..shift_by(t, d)
        } else {
            r.start..t
        };
        for e in &self.edits[i1..i2] {
            cur = map_range(&cur, e, GTK_GRAVITY)?;
        }
        if !self.ascending {
            return Some(Self::shift_range(cur, d));
        }
        // See `shrink`: a point follows the character after it, which an
        // edit of the window may have replaced by one a later edit inserts at.
        if cur.is_empty() {
            for e in &self.edits[i2..] {
                if e.offset > cur.start {
                    break;
                }
                cur = map_range(&cur, e, GTK_GRAVITY)?;
            }
        }
        Some(cur)
    }

    pub(crate) fn shrink(&self, r: &CharRange) -> CharRange {
        self.shrink_in((0, self.edits.len()), r)
    }

    fn shrink_in(&self, lim: (usize, usize), r: &CharRange) -> CharRange {
        let t = r.end.max(r.start);
        let (i1, i2, d) = self.window_in(lim, r.start, t);
        if !self.ascending {
            let cur = self.edits[i1..i2]
                .iter()
                .fold(r.start..t, |c, e| map_range_shrink(&c, e, GTK_GRAVITY));
            return Self::shift_range(cur, d);
        }
        let mut cur = self.edits[i1..i2]
            .iter()
            .fold(shift_by(r.start, d)..shift_by(t, d), |c, e| {
                map_range_shrink(&c, e, GTK_GRAVITY)
            });
        // A point (an empty range, or one the touching edits deleted
        // entirely) moves with the character after it. When an edit of the
        // window deleted that character, the point follows the next one, and
        // a later edit of the run may insert exactly there. Later edits never
        // start before the point, so stop at the first one past it.
        if cur.is_empty() {
            for e in &self.edits[i2..] {
                if e.offset > cur.start {
                    break;
                }
                cur = map_range_shrink(&cur, e, GTK_GRAVITY);
            }
        }
        cur
    }

    pub(crate) fn touched(&self, r: &CharRange) -> bool {
        self.touched_in((0, self.edits.len()), r)
    }

    fn touched_in(&self, lim: (usize, usize), r: &CharRange) -> bool {
        let t = r.end.max(r.start);
        let (i1, i2, d) = self.window_in(lim, r.start, t);
        let cur = if self.ascending {
            shift_by(r.start, d)..shift_by(t, d)
        } else {
            r.start..t
        };
        edits_touch(&cur, &self.edits[i1..i2], GTK_GRAVITY)
    }

    pub(crate) fn point(&self, x: usize) -> Option<usize> {
        self.point_in((0, self.edits.len()), x)
    }

    fn point_in(&self, lim: (usize, usize), x: usize) -> Option<usize> {
        // A point whose character an edit deletes is gone, so unlike an empty
        // range it never follows another character.
        let (i1, i2, d) = self.window_in(lim, x, x);
        if self.ascending {
            self.edits[i1..i2]
                .iter()
                .try_fold(shift_by(x, d), map_offset)
        } else {
            let p = self.edits[i1..i2].iter().try_fold(x, map_offset)?;
            Some(shift_by(p, d))
        }
    }

    /// Where the text that edit `i` inserted (`r`, in the coordinates right
    /// after edit `i`) is at the end of this run. Later edits of an ascending
    /// run start at or after its end and leave it alone; later edits of a
    /// descending run end at or before its start and only shift it.
    pub(crate) fn inserted_after(&self, i: usize, r: CharRange) -> CharRange {
        if self.ascending {
            r
        } else {
            Self::shift_range(r, self.sums[i + 1])
        }
    }
}

/// Maps through a fixed edit list with [`GTK_GRAVITY`]: O(1) fast paths for
/// items far before or after every edit, and otherwise, per [`Run`], a
/// binary search plus the edits that touch the item.
struct Mapper<'a> {
    edits: &'a [Edit],
    runs: Vec<Run<'a>>,
    /// Every position below this is untouched by every edit.
    lo: usize,
    /// Every position above this is only shifted by every edit, by `delta` in total.
    hi: i128,
    delta: i128,
}

impl<'a> Mapper<'a> {
    fn new(edits: &'a [Edit]) -> Self {
        let mut lo = usize::MAX;
        let mut hi = i128::MIN;
        let mut delta: i128 = 0;
        for e in edits {
            let (a, b) = deleted(e);
            lo = lo.min(a);
            // Before this edit a position p sits at p + delta; it is only shifted
            // when it is strictly after the deleted range.
            hi = hi.max(b as i128 - delta);
            delta += e.inserted as i128 - e.removed as i128;
        }
        Mapper {
            edits,
            runs: split_runs(edits),
            lo,
            hi,
            delta,
        }
    }

    #[inline]
    fn shift(&self, x: usize) -> usize {
        (x as i128 + self.delta).max(0) as usize
    }

    /// `Some(range)` when a fast path applies.
    #[inline]
    fn fast(&self, r: &CharRange) -> Option<CharRange> {
        let t = r.end.max(r.start);
        if t < self.lo {
            Some(r.start..t)
        } else if r.start as i128 > self.hi {
            Some(self.shift(r.start)..self.shift(t))
        } else {
            None
        }
    }

    // The fast paths are what nearly every item takes; the slow paths stay
    // out of line so the per-item loops of `map_document` stay tight.

    #[inline]
    fn range(&self, r: &CharRange) -> Option<CharRange> {
        match self.fast(r) {
            Some(f) => Some(f),
            None => self.range_slow(r),
        }
    }

    #[inline(never)]
    fn range_slow(&self, r: &CharRange) -> Option<CharRange> {
        self.runs
            .iter()
            .try_fold(r.clone(), |cur, run| run.range(&cur))
    }

    #[inline]
    fn shrink(&self, r: &CharRange) -> CharRange {
        match self.fast(r) {
            Some(f) => f,
            None => self.shrink_slow(r),
        }
    }

    #[inline(never)]
    fn shrink_slow(&self, r: &CharRange) -> CharRange {
        self.runs
            .iter()
            .fold(r.clone(), |cur, run| run.shrink(&cur))
    }

    #[inline]
    fn touched(&self, r: &CharRange) -> bool {
        self.fast(r).is_none() && self.touched_slow(r)
    }

    #[inline(never)]
    fn touched_slow(&self, r: &CharRange) -> bool {
        let mut cur = r.clone();
        for run in &self.runs {
            if run.touched(&cur) {
                return true;
            }
            cur = run.shrink(&cur);
        }
        false
    }

    #[inline]
    fn point(&self, x: usize) -> Option<usize> {
        if x < self.lo {
            Some(x)
        } else if x as i128 > self.hi {
            Some(self.shift(x))
        } else {
            self.point_slow(x)
        }
    }

    #[inline(never)]
    fn point_slow(&self, x: usize) -> Option<usize> {
        self.runs.iter().try_fold(x, |p, run| run.point(p))
    }

    /// Maps `r` in place. When an edit cuts it, records where its characters
    /// are now in `dirty` and returns false (the caller drops the item).
    #[inline]
    fn keep(&self, r: &mut CharRange, dirty: &mut Vec<CharRange>) -> bool {
        // The fast paths in place: most items sit before or after every edit.
        let t = r.end.max(r.start);
        if t < self.lo {
            r.end = t;
            return true;
        }
        if r.start as i128 > self.hi {
            *r = self.shift(r.start)..self.shift(t);
            return true;
        }
        match self.range_slow(r) {
            Some(m) => {
                *r = m;
                true
            }
            None => {
                dirty.push(self.shrink(r));
                false
            }
        }
    }

    /// Where the text each edit inserted is now (for edits that inserted any).
    fn inserted(&self, out: &mut Vec<CharRange>) {
        for (ri, run) in self.runs.iter().enumerate() {
            for (i, e) in run.edits.iter().enumerate() {
                if e.inserted == 0 {
                    continue;
                }
                let r = run.inserted_after(i, e.offset..e.offset + e.inserted);
                out.push(
                    self.runs[ri + 1..]
                        .iter()
                        .fold(r, |cur, later| later.shrink(&cur)),
                );
            }
        }
    }
}

/// [`map_range`], [`map_range_shrink`], [`map_offset`] and [`edits_touch`]
/// through a fixed edit list with [`GTK_GRAVITY`], with the same results as the
/// `*_through` functions but without walking every edit for every range:
/// ranges far from every edit take O(1), others a binary search per ordered
/// stretch of the list plus the edits that touch them. Replace All's edits
/// (and their undo) form one such stretch, so mapping n ranges through k of
/// them costs O((n + k) log k) instead of O(n k).
pub struct EditMap<'a> {
    m: Mapper<'a>,
}

impl<'a> EditMap<'a> {
    pub fn new(edits: &'a [Edit]) -> Self {
        EditMap {
            m: Mapper::new(edits),
        }
    }

    /// The edits this map was built from.
    pub fn edits(&self) -> &'a [Edit] {
        self.m.edits
    }

    /// [`map_range_through`] with [`GTK_GRAVITY`].
    pub fn range(&self, r: &CharRange) -> Option<CharRange> {
        self.m.range(r)
    }

    /// [`map_range_shrink_through`] with [`GTK_GRAVITY`].
    pub fn shrink(&self, r: &CharRange) -> CharRange {
        self.m.shrink(r)
    }

    /// [`map_offset_through`].
    pub fn point(&self, x: usize) -> Option<usize> {
        self.m.point(x)
    }

    /// [`edits_touch`] with [`GTK_GRAVITY`].
    pub fn touched(&self, r: &CharRange) -> bool {
        self.m.touched(r)
    }

    /// Where the text each inserting edit inserted is after all the edits
    /// (the footprints of the edits), in edit order: edit `i`'s
    /// `offset..offset + inserted` mapped with [`map_range_shrink_through`]
    /// through the edits after it.
    pub fn inserted(&self) -> Vec<CharRange> {
        let mut out = Vec::new();
        self.m.inserted(&mut out);
        out
    }

    /// Net change in length over all the edits.
    pub fn delta(&self) -> i128 {
        self.m.delta
    }
}

/// For each block, whether some span crosses one of its boundaries (holds the
/// block's start or end strictly inside). Such a span can shrink into or out of
/// the block without an edit touching the block, so the block's hash would stop
/// describing its coverage.
fn crossed_blocks(spans: &[Span], blocks: &[BlockSpan]) -> Vec<bool> {
    let ordered = blocks.iter().all(|b| b.range.start <= b.range.end)
        && blocks
            .windows(2)
            .all(|w| w[0].range.end <= w[1].range.start);
    if !ordered || !spans.is_sorted_by_key(|s| s.range.start) {
        return crossed_blocks_sorting(spans, blocks);
    }
    // The block boundaries are already in order: one merge pass.
    let mut out = vec![false; blocks.len()];
    let (mut j, mut max_end) = (0, 0);
    for (i, b) in blocks.iter().enumerate() {
        for p in [b.range.start, b.range.end] {
            while j < spans.len() && spans[j].range.start < p {
                max_end = max_end.max(spans[j].range.end);
                j += 1;
            }
            if max_end > p {
                out[i] = true;
            }
        }
    }
    out
}

/// [`crossed_blocks`] for blocks or spans out of order.
fn crossed_blocks_sorting(spans: &[Span], blocks: &[BlockSpan]) -> Vec<bool> {
    let mut points: Vec<(usize, usize)> = Vec::with_capacity(blocks.len() * 2);
    for (i, b) in blocks.iter().enumerate() {
        points.push((b.range.start, i));
        points.push((b.range.end, i));
    }
    points.sort_unstable();
    let by_start: Cow<'_, [Span]> = if spans.is_sorted_by_key(|s| s.range.start) {
        Cow::Borrowed(spans)
    } else {
        let mut v = spans.to_vec();
        v.sort_by_key(|s| s.range.start);
        Cow::Owned(v)
    };
    let mut out = vec![false; blocks.len()];
    let (mut j, mut max_end) = (0, 0);
    for (p, i) in points {
        while j < by_start.len() && by_start[j].range.start < p {
            max_end = max_end.max(by_start[j].range.end);
            j += 1;
        }
        if max_end > p {
            out[i] = true;
        }
    }
    out
}

/// Maps every range in `doc` through `edits` with [`GTK_GRAVITY`]; see
/// [`Document::map_through`].
///
/// - Spans, decorations, links, code blocks, table rows and blocks that an edit
///   cuts are dropped. A link is dropped when its text or its full range is cut;
///   a table row when its line or a cell is cut or one of its pipes is deleted.
/// - Vectors that other items index into keep their length: a cut task becomes
///   the empty bracket `0..0` (so does a task whose three characters an edit
///   changed); a cut table becomes `0..0` with no rows; reveal groups are never
///   cut, their trigger shrinks with the text (see [`map_range_shrink`]).
/// - A block whose text an edit changed keeps its (mapped) range but gets
///   [`BlockSpan::NO_HASH`], because its hash no longer describes it. So does a
///   block that a span crosses (holds its start or end strictly inside): such a
///   span can shrink into the block without the block being touched.
/// - A cut frontmatter becomes `None`.
///
/// Returns the dirty ranges, in current coordinates, sorted, merged and
/// non-empty: every inserted text that still exists, and for every dropped or
/// invalidated item, where its surviving characters are now. Outside these
/// ranges, the coverage of the mapped spans equals what GTK did to the tags of
/// the unmapped spans.
pub fn map_document(doc: &mut Document, edits: &[Edit]) -> Vec<CharRange> {
    if edits.is_empty() {
        return Vec::new();
    }
    let m = Mapper::new(edits);
    let mut dirty = Vec::new();
    let crossed = crossed_blocks(&doc.spans, &doc.blocks);

    // Text inserted after the snapshot: the parse has not seen it.
    m.inserted(&mut dirty);

    doc.spans.retain_mut(|s| m.keep(&mut s.range, &mut dirty));
    // Mapping keeps starts in order, but two starts that a deletion collapses
    // onto one offset can leave their ends out of order.
    if !doc.spans.is_sorted_by_key(|s| (s.range.start, s.range.end)) {
        doc.spans.sort_by_key(|s| (s.range.start, s.range.end));
    }
    for grp in &mut doc.groups {
        // Triggers are not tags and other items refer to groups by index.
        grp.trigger = m.shrink(&grp.trigger);
    }
    doc.decorations
        .retain_mut(|d| m.keep(&mut d.range, &mut dirty));
    doc.links
        .retain_mut(|l| match (m.range(&l.text), m.range(&l.full)) {
            (Some(t), Some(f)) => {
                l.text = t;
                l.full = f;
                true
            }
            _ => {
                dirty.push(m.shrink(&l.full));
                dirty.push(m.shrink(&l.text));
                false
            }
        });
    for t in &mut doc.tasks {
        if t.bracket.is_empty() {
            t.bracket = 0..0;
            continue;
        }
        match m.range(&t.bracket) {
            Some(r) if !m.touched(&t.bracket) => t.bracket = r,
            _ => {
                dirty.push(m.shrink(&t.bracket));
                t.bracket = 0..0;
            }
        }
    }
    doc.code_blocks
        .retain_mut(|c| m.keep(&mut c.content, &mut dirty));
    for tbl in &mut doc.tables {
        if tbl.range.is_empty() || !m.keep(&mut tbl.range, &mut dirty) {
            tbl.range = 0..0;
            tbl.rows.clear();
            continue;
        }
        tbl.rows.retain_mut(|row| {
            // Cells and pipes are mapped in place; a row that loses any of
            // them is dropped whole, so a half-mapped row never survives.
            let line = m.range(&row.line);
            let kept = line.is_some()
                && row.cells.iter_mut().all(|c| match m.range(c) {
                    Some(x) => {
                        *c = x;
                        true
                    }
                    None => false,
                })
                && row.pipes.iter_mut().all(|p| match m.point(*p) {
                    Some(x) => {
                        *p = x;
                        true
                    }
                    None => false,
                });
            match line {
                Some(l) if kept => {
                    row.line = l;
                    true
                }
                _ => {
                    dirty.push(m.shrink(&row.line));
                    false
                }
            }
        });
    }
    let mut crossed = crossed.into_iter();
    doc.blocks.retain_mut(|b| {
        let old = b.range.clone();
        let was_crossed = crossed.next().unwrap_or(true);
        if !m.keep(&mut b.range, &mut dirty) {
            return false;
        }
        if was_crossed || m.touched(&old) {
            b.hash = BlockSpan::NO_HASH;
        }
        true
    });
    if let Some(mut f) = doc.frontmatter.take()
        && m.keep(&mut f, &mut dirty)
    {
        doc.frontmatter = Some(f);
    }
    doc.char_len = (doc.char_len as i128 + m.delta).max(0) as usize;
    normalize_ranges(dirty)
}

/// Records buffer edits with sequence numbers so a parse result taken at
/// snapshot `seq` can be mapped to the current buffer.
#[derive(Clone, Debug, Default)]
pub struct EditLog {
    next_seq: u64,
    /// (sequence number of the edit, edit), oldest first.
    entries: VecDeque<(u64, Edit)>,
    /// Edits older than this were forgotten.
    pruned_to: u64,
}

impl EditLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// The sequence number the next snapshot should carry: every edit with a
    /// number `>=` it happened after the snapshot.
    pub fn seq(&self) -> u64 {
        self.next_seq
    }

    /// Records an edit and returns its sequence number.
    pub fn push(&mut self, e: Edit) -> u64 {
        let s = self.next_seq;
        self.entries.push_back((s, e));
        self.next_seq += 1;
        s
    }

    /// Edits made at or after snapshot `seq`, oldest first.
    pub fn since(&self, seq: u64) -> Vec<Edit> {
        let i = self.entries.partition_point(|(s, _)| *s < seq);
        self.entries.range(i..).map(|(_, e)| *e).collect()
    }

    /// Forgets edits older than `seq` (no snapshot older than `seq` is pending).
    pub fn prune_before(&mut self, seq: u64) {
        while matches!(self.entries.front(), Some((s, _)) if *s < seq) {
            self.entries.pop_front();
        }
        self.pruned_to = self.pruned_to.max(seq.min(self.next_seq));
    }

    /// True when [`EditLog::since`]`(seq)` returns every edit made at or
    /// after `seq` (none of them was pruned).
    pub fn has_since(&self, seq: u64) -> bool {
        seq >= self.pruned_to
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests;
