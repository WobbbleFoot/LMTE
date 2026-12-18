//! The block-relative document: the form of a parse result that the view keeps
//! and maps through edits.
//!
//! [`Document`] stores every range in absolute character offsets, so an edit
//! near the top of a 1 MB file moves every span after it: mapping costs time in
//! proportion to the document. [`BlockDoc`] stores each item (span, reveal
//! group, decoration, link, task, code block, table, extra) **relative to the
//! start of the block that holds it**, and keeps the block starts in a list
//! whose tail can carry one pending shift. An edit then maps only the items of
//! the blocks it touches; every block after it moves by one lazily applied
//! shift, so typing at one place costs O(items of the block) per keystroke, and
//! a burst of k edits (Replace All, its undo) costs the touched blocks plus one
//! pass over the block starts.
//!
//! Every accessor returns absolute character offsets, exactly what
//! [`Document`] would hold. [`BlockDoc::to_document`] resolves the whole
//! document, and [`BlockDoc::map_through`] gives exactly what
//! [`Document::map_through`] gives (same items, same dirty ranges).
//!
//! # Storage blocks
//!
//! The blocks are the document's top-level blocks ([`Document::blocks`]). An
//! edit that cuts a block (the old mapping drops it) leaves a *storage block*
//! without a hash in its place, so the items that survive inside it still have a
//! home; [`BlockDoc::blocks`] lists only the real blocks. Storage blocks are
//! sorted, disjoint and non-empty when created; deletions can shrink them to
//! zero length. Every item lies inside its block (closed: an empty item may sit
//! at the block's end).
//!
//! Items that the parser's contract would never produce (outside every block,
//! or crossing a block boundary) get storage blocks of their own, without a
//! hash, when the document is converted.
//!
//! # Indices
//!
//! Reveal groups, tasks and tables are referred to by index (a span's group,
//! a task box's task, a table grid's table), so they keep their slots: a cut
//! task or table becomes the empty range `0..0` (a table also loses its rows),
//! as with [`Document::map_through`]. Spans, decorations, links, code blocks and
//! extras are dropped when an edit cuts them; each block keeps the survivors at
//! the front of its slots.

use crate::edit::{EditMap, Run, normalize_ranges, split_runs};
use crate::{
    BlockSpan, CharRange, CodeBlockSpan, Decoration, DecorationKind, Document, GroupId, LinkSpan,
    RevealGroup, Span, TableRowSpan, TableSpan, TaskSpan,
};

/// One storage block. `start` is stored; see [`BlockDoc::start`].
#[derive(Clone, Debug)]
struct Blk {
    start: usize,
    len: usize,
    /// Length of the closed extent of the block and its items, at least
    /// `len`: an empty item at the block's end moves past it when text is
    /// inserted there (it follows the character after it), and is still the
    /// block's to map. Extents of consecutive blocks never overlap.
    ext: usize,
    hash: u64,
    /// A top-level block of the parse that no edit has cut.
    real: bool,
    /// Listed in [`BlockDoc::unhashed`].
    noted: bool,
    /// First slot of each item kind; the live items of a removable kind are
    /// `x0..x0 + n`, its slots end at the next block's `x0`.
    span0: u32,
    nspan: u32,
    /// Shelved spans (taken out of the document while revealed) at the end
    /// of the block's span slots.
    nshelf: u32,
    deco0: u32,
    ndeco: u32,
    link0: u32,
    nlink: u32,
    code0: u32,
    ncode: u32,
    extra0: u32,
    nextra: u32,
    group0: u32,
    task0: u32,
    table0: u32,
}

/// See the module docs.
#[derive(Clone, Debug, Default)]
pub struct BlockDoc {
    blk: Vec<Blk>,
    /// Blocks from `step_at` on carry a pending shift of `step` (two's
    /// complement in a `usize`).
    step_at: usize,
    step: usize,
    spans: Vec<Span>,
    groups: Vec<RevealGroup>,
    decorations: Vec<Decoration>,
    links: Vec<LinkSpan>,
    tasks: Vec<TaskSpan>,
    code_blocks: Vec<CodeBlockSpan>,
    tables: Vec<TableSpan>,
    extras: Vec<(CharRange, u32)>,
    frontmatter: Option<CharRange>,
    depth_capped: bool,
    char_len: usize,
    /// Storage blocks that lost their hash since the conversion (an edit
    /// touched or cut them, [`BlockDoc::invalidate_hashes`]) or never had
    /// one, each once: [`BlockDoc::unhashed_ranges`] lists them without a
    /// pass over every block.
    unhashed: Vec<u32>,
}

fn add(r: &CharRange, d: usize) -> CharRange {
    r.start + d..r.end + d
}

fn sub(r: &CharRange, d: usize) -> CharRange {
    r.start - d..r.end - d
}

/// The closed extent `[start, end]` of a range (an empty range is a point).
fn extent(r: &CharRange) -> (usize, usize) {
    (r.start, r.end.max(r.start))
}

fn hull(a: (usize, usize), b: (usize, usize)) -> (usize, usize) {
    (a.0.min(b.0), a.1.max(b.1))
}

fn table_extent(t: &TableSpan) -> (usize, usize) {
    let mut e = extent(&t.range);
    for r in &t.rows {
        e = hull(e, extent(&r.line));
        for c in &r.cells {
            e = hull(e, extent(c));
        }
        for &p in &r.pipes {
            e = hull(e, (p, p + 1));
        }
    }
    e
}

fn shift_table(t: &TableSpan, d: usize, up: bool) -> TableSpan {
    let f = |x: usize| if up { x + d } else { x - d };
    let fr = |r: &CharRange| f(r.start)..f(r.end);
    TableSpan {
        range: fr(&t.range),
        align: t.align.clone(),
        rows: t
            .rows
            .iter()
            .map(|r| TableRowSpan {
                line: fr(&r.line),
                cells: r.cells.iter().map(fr).collect(),
                pipes: r.pipes.iter().map(|&p| f(p)).collect(),
                header: r.header,
                delimiter: r.delimiter,
            })
            .collect(),
        oversized: t.oversized,
    }
}

/// Where each item goes: the index of its block, per item, in array order.
struct Assign {
    spans: Vec<u32>,
    groups: Vec<u32>,
    decos: Vec<u32>,
    links: Vec<u32>,
    tasks: Vec<u32>,
    codes: Vec<u32>,
    tables: Vec<u32>,
    extras: Vec<u32>,
}

/// Finds the segment whose closed range contains `[s, e]`: the first one at
/// or after the previous item's segment (so items keep their order when a
/// point sits where two segments touch), else the first one at all. Items
/// mostly come in order, so the cursor usually answers without a search.
struct Finder<'a> {
    segs: &'a [(usize, usize)],
    at: usize,
}

impl Finder<'_> {
    fn find(&mut self, (s, e): (usize, usize)) -> Option<u32> {
        let segs = self.segs;
        let n = segs.len();
        let fits = |i: usize| i < n && segs[i].0 <= s && e <= segs[i].1;
        // Items in order: the previous item's segment or the next one.
        for k in [self.at, self.at + 1] {
            if fits(k) {
                self.at = k;
                return Some(k as u32);
            }
        }
        // The first segment that ends at or after `s`. A point at the
        // boundary of two touching segments belongs to the earlier one.
        let i = segs.partition_point(|g| g.1 < s);
        let from = i.max(self.at);
        for k in [from, from + 1, i, i + 1] {
            if fits(k) {
                self.at = k;
                return Some(k as u32);
            }
        }
        None
    }
}

impl BlockDoc {
    /// Converts a parse result. O(items) when the document keeps the parser's
    /// contract (blocks sorted and disjoint, every item inside a block, items
    /// in block order); anything else gets unhashed storage blocks and a sort.
    pub fn from_document(doc: Document) -> Self {
        Self::with_extras(doc, Vec::new())
    }

    /// [`BlockDoc::from_document`] with extra tagged ranges (the view's line
    /// layout items), mapped like decorations and listed by [`BlockDoc::extras`].
    pub fn with_extras(mut doc: Document, extras: Vec<(CharRange, u32)>) -> Self {
        // Real blocks: non-empty, in order, disjoint.
        let mut real: Vec<BlockSpan> = std::mem::take(&mut doc.blocks);
        real.retain(|b| b.range.start < b.range.end);
        if !real.windows(2).all(|w| w[0].range.end <= w[1].range.start) {
            real.sort_by_key(|b| (b.range.start, b.range.end));
            let mut kept: Vec<BlockSpan> = Vec::with_capacity(real.len());
            for b in real {
                if kept.last().is_none_or(|k| k.range.end <= b.range.start) {
                    kept.push(b);
                }
            }
            real = kept;
        }
        let mut segs: Vec<(usize, usize)> =
            real.iter().map(|b| (b.range.start, b.range.end)).collect();
        let mut seg_real: Vec<Option<u64>> = real.iter().map(|b| Some(b.hash)).collect();
        let assign = match Self::assign(&doc, &extras, &segs) {
            Ok(a) => a,
            Err(strays) => {
                (segs, seg_real) = Self::merge_strays(&real, strays);
                Self::assign(&doc, &extras, &segs).expect("every item fits a merged segment")
            }
        };
        let mut d = BlockDoc {
            frontmatter: doc.frontmatter.take(),
            depth_capped: doc.depth_capped,
            char_len: doc.char_len,
            ..BlockDoc::default()
        };
        d.build(doc, extras, &segs, &seg_real, assign);
        d
    }

    /// Block of every item, or the closed extents of the items that fit no
    /// segment.
    fn assign(
        doc: &Document,
        extras: &[(CharRange, u32)],
        segs: &[(usize, usize)],
    ) -> Result<Assign, Vec<(usize, usize)>> {
        let mut strays = Vec::new();
        let mut run = |extents: &mut dyn Iterator<Item = Option<(usize, usize)>>| -> Vec<u32> {
            let mut f = Finder { segs, at: 0 };
            let mut out = Vec::new();
            let mut last = 0u32;
            for e in extents {
                let b = match e {
                    // A dead task or table: any block keeps its slot.
                    None => last,
                    Some(x) => match f.find(x) {
                        Some(b) => b,
                        None => {
                            strays.push(x);
                            last
                        }
                    },
                };
                last = b;
                out.push(b);
            }
            out
        };
        let a = Assign {
            spans: run(&mut doc.spans.iter().map(|s| Some(extent(&s.range)))),
            groups: run(&mut doc.groups.iter().map(|g| Some(extent(&g.trigger)))),
            decos: run(&mut doc.decorations.iter().map(|d| Some(extent(&d.range)))),
            links: run(&mut doc
                .links
                .iter()
                .map(|l| Some(hull(extent(&l.full), extent(&l.text))))),
            tasks: run(&mut doc
                .tasks
                .iter()
                .map(|t| (!t.bracket.is_empty()).then(|| extent(&t.bracket)))),
            codes: run(&mut doc.code_blocks.iter().map(|c| Some(extent(&c.content)))),
            tables: run(&mut doc
                .tables
                .iter()
                .map(|t| (!t.range.is_empty()).then(|| table_extent(t)))),
            extras: run(&mut extras.iter().map(|(r, _)| Some(extent(r)))),
        };
        let any_items = !(a.spans.is_empty()
            && a.groups.is_empty()
            && a.decos.is_empty()
            && a.links.is_empty()
            && a.tasks.is_empty()
            && a.codes.is_empty()
            && a.tables.is_empty()
            && a.extras.is_empty());
        if segs.is_empty() && any_items && strays.is_empty() {
            // Only dead tasks or tables: they still need a block.
            strays.push((0, 0));
        }
        if strays.is_empty() {
            Ok(a)
        } else {
            Err(strays)
        }
    }

    /// Segments covering the real blocks and the stray item extents: a stray
    /// that overlaps blocks merges with them into one unhashed segment.
    fn merge_strays(
        real: &[BlockSpan],
        mut strays: Vec<(usize, usize)>,
    ) -> (Vec<(usize, usize)>, Vec<Option<u64>>) {
        strays.sort_unstable();
        let mut all: Vec<((usize, usize), Option<u64>)> = real
            .iter()
            .map(|b| ((b.range.start, b.range.end), Some(b.hash)))
            .chain(strays.into_iter().map(|e| (e, None)))
            .collect();
        all.sort_by_key(|(e, _)| *e);
        let mut segs: Vec<(usize, usize)> = Vec::new();
        let mut kind: Vec<Option<u64>> = Vec::new();
        for (e, h) in all {
            let joins = segs
                .last()
                .is_some_and(|l| e.0 < l.1 || (e.0 == l.1 && (e.0 == e.1 || l.0 == l.1)));
            if joins {
                let l = segs.last_mut().expect("checked");
                l.1 = l.1.max(e.1);
                *kind.last_mut().expect("parallel") = None;
            } else {
                segs.push(e);
                kind.push(h);
            }
        }
        (segs, kind)
    }

    fn build(
        &mut self,
        doc: Document,
        extras: Vec<(CharRange, u32)>,
        segs: &[(usize, usize)],
        seg_real: &[Option<u64>],
        a: Assign,
    ) {
        let Document {
            mut spans,
            groups,
            mut decorations,
            mut links,
            tasks,
            mut code_blocks,
            tables,
            ..
        } = doc;
        let mut extras = extras;
        // Freely movable kinds: put them in block order (a stable sort keeps
        // the order inside each block).
        fn order<T>(v: &mut Vec<T>, blocks: &[u32]) -> Vec<u32> {
            if blocks.is_sorted() {
                return blocks.to_vec();
            }
            let mut idx: Vec<usize> = (0..v.len()).collect();
            idx.sort_by_key(|&i| blocks[i]);
            let mut slots: Vec<Option<T>> = v.drain(..).map(Some).collect();
            v.extend(idx.iter().map(|&i| slots[i].take().expect("each once")));
            idx.iter().map(|&i| blocks[i]).collect()
        }
        let span_b = order(&mut spans, &a.spans);
        let deco_b = order(&mut decorations, &a.decos);
        let link_b = order(&mut links, &a.links);
        let code_b = order(&mut code_blocks, &a.codes);
        let extra_b = order(&mut extras, &a.extras);
        // Indexed kinds: a permutation, with the references renumbered.
        fn perm(blocks: &[u32]) -> Option<Vec<usize>> {
            if blocks.is_sorted() {
                return None;
            }
            let mut idx: Vec<usize> = (0..blocks.len()).collect();
            idx.sort_by_key(|&i| blocks[i]);
            Some(idx)
        }
        let renumber = |idx: &Option<Vec<usize>>| -> Option<Vec<usize>> {
            idx.as_ref().map(|idx| {
                let mut new_of = vec![0; idx.len()];
                for (new, &old) in idx.iter().enumerate() {
                    new_of[old] = new;
                }
                new_of
            })
        };
        let gp = perm(&a.groups);
        let tp = perm(&a.tasks);
        let bp = perm(&a.tables);
        let (g_new, t_new, b_new) = (renumber(&gp), renumber(&tp), renumber(&bp));
        fn apply<T>(v: Vec<T>, p: &Option<Vec<usize>>, blocks: &[u32]) -> (Vec<T>, Vec<u32>) {
            match p {
                None => (v, blocks.to_vec()),
                Some(idx) => {
                    let mut slots: Vec<Option<T>> = v.into_iter().map(Some).collect();
                    let items = idx
                        .iter()
                        .map(|&i| slots[i].take().expect("each once"))
                        .collect();
                    (items, idx.iter().map(|&i| blocks[i]).collect())
                }
            }
        }
        let (groups, group_b) = apply(groups, &gp, &a.groups);
        let (tasks, task_b) = apply(tasks, &tp, &a.tasks);
        let (tables, table_b) = apply(tables, &bp, &a.tables);
        if let Some(g_new) = &g_new {
            for s in &mut spans {
                if let Some(g) = &mut s.group
                    && let Some(&n) = g_new.get(*g as usize)
                {
                    *g = n as GroupId;
                }
            }
        }
        if t_new.is_some() || b_new.is_some() {
            for d in &mut decorations {
                match &mut d.kind {
                    DecorationKind::TaskBox { task } => {
                        if let Some(n) = t_new.as_ref().and_then(|v| v.get(*task)) {
                            *task = *n;
                        }
                    }
                    DecorationKind::TableGrid { table } => {
                        if let Some(n) = b_new.as_ref().and_then(|v| v.get(*table)) {
                            *table = *n;
                        }
                    }
                    _ => {}
                }
            }
        }

        // Block entries: the first item of each kind per block.
        let nb = segs.len();
        let firsts = |blocks: &[u32]| -> Vec<u32> {
            let mut out = vec![0u32; nb + 1];
            let mut i = 0usize;
            for (b, slot) in out.iter_mut().enumerate() {
                while i < blocks.len() && (blocks[i] as usize) < b {
                    i += 1;
                }
                *slot = i as u32;
            }
            out
        };
        let (fs, fg, fd, fl, ft, fc, fb, fe) = (
            firsts(&span_b),
            firsts(&group_b),
            firsts(&deco_b),
            firsts(&link_b),
            firsts(&task_b),
            firsts(&code_b),
            firsts(&table_b),
            firsts(&extra_b),
        );
        self.blk = (0..nb)
            .map(|b| Blk {
                start: segs[b].0,
                len: segs[b].1 - segs[b].0,
                ext: segs[b].1 - segs[b].0,
                hash: seg_real[b].unwrap_or(BlockSpan::NO_HASH),
                real: seg_real[b].is_some(),
                noted: false,
                span0: fs[b],
                nspan: fs[b + 1] - fs[b],
                nshelf: 0,
                deco0: fd[b],
                ndeco: fd[b + 1] - fd[b],
                link0: fl[b],
                nlink: fl[b + 1] - fl[b],
                code0: fc[b],
                ncode: fc[b + 1] - fc[b],
                extra0: fe[b],
                nextra: fe[b + 1] - fe[b],
                group0: fg[b],
                task0: ft[b],
                table0: fb[b],
            })
            .collect();

        for (b, h) in seg_real.iter().enumerate() {
            if h.is_none() {
                self.note_unhashed(b);
            }
        }
        // Offsets relative to the block start.
        let base = |b: u32| segs[b as usize].0;
        for (s, &b) in spans.iter_mut().zip(&span_b) {
            s.range = sub(&s.range, base(b));
        }
        let mut groups = groups;
        for (g, &b) in groups.iter_mut().zip(&group_b) {
            g.trigger = sub(&g.trigger, base(b));
        }
        for (d, &b) in decorations.iter_mut().zip(&deco_b) {
            d.range = sub(&d.range, base(b));
        }
        for (l, &b) in links.iter_mut().zip(&link_b) {
            l.text = sub(&l.text, base(b));
            l.full = sub(&l.full, base(b));
        }
        let mut tasks = tasks;
        for (t, &b) in tasks.iter_mut().zip(&task_b) {
            t.bracket = if t.bracket.is_empty() {
                0..0
            } else {
                sub(&t.bracket, base(b))
            };
        }
        for (c, &b) in code_blocks.iter_mut().zip(&code_b) {
            c.content = sub(&c.content, base(b));
        }
        let mut tables = tables;
        for (t, &b) in tables.iter_mut().zip(&table_b) {
            if t.range.is_empty() {
                t.range = 0..0;
                t.rows.clear();
                continue;
            }
            let d = base(b);
            t.range = sub(&t.range, d);
            for r in &mut t.rows {
                r.line = sub(&r.line, d);
                for c in &mut r.cells {
                    *c = sub(c, d);
                }
                for p in &mut r.pipes {
                    *p -= d;
                }
            }
        }
        for (e, &b) in extras.iter_mut().zip(&extra_b) {
            e.0 = sub(&e.0, base(b));
        }
        self.spans = spans;
        self.groups = groups;
        self.decorations = decorations;
        self.links = links;
        self.tasks = tasks;
        self.code_blocks = code_blocks;
        self.tables = tables;
        self.extras = extras;
    }

    // ------------------------------------------------------------ positions

    /// Absolute start of storage block `i`.
    #[inline]
    fn start(&self, i: usize) -> usize {
        if i >= self.step_at {
            self.blk[i].start.wrapping_add(self.step)
        } else {
            self.blk[i].start
        }
    }

    #[inline]
    fn end(&self, i: usize) -> usize {
        self.start(i) + self.blk[i].len
    }

    /// End of the closed extent of block `i` and its items.
    #[inline]
    fn reach(&self, i: usize) -> usize {
        self.start(i) + self.blk[i].ext
    }

    /// The first block whose extent reaches `x`.
    fn first_reaching(&self, x: usize) -> usize {
        let (mut lo, mut hi) = (0, self.blk.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.reach(mid) < x {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn set_start(&mut self, i: usize, v: usize) {
        self.blk[i].start = if i >= self.step_at {
            v.wrapping_sub(self.step)
        } else {
            v
        };
    }

    /// Adds `d` to the start of every block from `k` on. Moving the pending
    /// shift costs the blocks between its old and new place, so a run of
    /// edits at one spot costs O(1) each and an ordered burst one pass.
    fn shift_from(&mut self, k: usize, d: isize) {
        if d == 0 || k >= self.blk.len() {
            return;
        }
        if self.step == 0 {
            self.step_at = k;
        } else if k > self.step_at {
            let s = self.step;
            for b in &mut self.blk[self.step_at..k] {
                b.start = b.start.wrapping_add(s);
            }
            self.step_at = k;
        } else if k < self.step_at {
            let s = self.step;
            for b in &mut self.blk[k..self.step_at] {
                b.start = b.start.wrapping_sub(s);
            }
            self.step_at = k;
        }
        self.step = self.step.wrapping_add(d as usize);
    }

    /// Number of storage blocks `i` with `pred(start(i), end(i))`, for a
    /// predicate that is true on a prefix.
    fn partition(&self, pred: impl Fn(usize, usize) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.blk.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if pred(self.start(mid), self.end(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Storage blocks whose closed extent meets `[lo, hi]`.
    fn blocks_meeting(&self, lo: usize, hi: usize) -> std::ops::Range<usize> {
        let a = self.first_reaching(lo);
        let z = a + self.blk[a..]
            .iter()
            .enumerate()
            .take_while(|(k, _)| self.start(a + k) <= hi)
            .count();
        a..z
    }

    // ------------------------------------------------------------ slots

    fn span_slots(&self, b: usize) -> std::ops::Range<usize> {
        let x = &self.blk[b];
        x.span0 as usize..(x.span0 + x.nspan) as usize
    }

    fn shelf_slots(&self, b: usize) -> std::ops::Range<usize> {
        let cap = self.span_cap(b);
        cap - self.blk[b].nshelf as usize..cap
    }

    fn span_cap(&self, b: usize) -> usize {
        self.blk
            .get(b + 1)
            .map_or(self.spans.len(), |n| n.span0 as usize)
    }

    fn group_slots(&self, b: usize) -> std::ops::Range<usize> {
        let end = self
            .blk
            .get(b + 1)
            .map_or(self.groups.len(), |n| n.group0 as usize);
        self.blk[b].group0 as usize..end
    }

    fn task_slots(&self, b: usize) -> std::ops::Range<usize> {
        let end = self
            .blk
            .get(b + 1)
            .map_or(self.tasks.len(), |n| n.task0 as usize);
        self.blk[b].task0 as usize..end
    }

    fn table_slots(&self, b: usize) -> std::ops::Range<usize> {
        let end = self
            .blk
            .get(b + 1)
            .map_or(self.tables.len(), |n| n.table0 as usize);
        self.blk[b].table0 as usize..end
    }

    fn deco_slots(&self, b: usize) -> std::ops::Range<usize> {
        let x = &self.blk[b];
        x.deco0 as usize..(x.deco0 + x.ndeco) as usize
    }

    fn link_slots(&self, b: usize) -> std::ops::Range<usize> {
        let x = &self.blk[b];
        x.link0 as usize..(x.link0 + x.nlink) as usize
    }

    fn code_slots(&self, b: usize) -> std::ops::Range<usize> {
        let x = &self.blk[b];
        x.code0 as usize..(x.code0 + x.ncode) as usize
    }

    fn extra_slots(&self, b: usize) -> std::ops::Range<usize> {
        let x = &self.blk[b];
        x.extra0 as usize..(x.extra0 + x.nextra) as usize
    }

    /// The storage block holding item `i` of a kind whose first slots per
    /// block are `first(block)` (non-decreasing).
    fn owner(&self, i: usize, first: impl Fn(&Blk) -> u32) -> usize {
        self.blk
            .partition_point(|b| first(b) as usize <= i)
            .saturating_sub(1)
    }

    // ------------------------------------------------------------ whole document

    pub fn char_len(&self) -> usize {
        self.char_len
    }

    pub fn depth_capped(&self) -> bool {
        self.depth_capped
    }

    /// Frontmatter block, delimiters included.
    pub fn frontmatter(&self) -> Option<CharRange> {
        self.frontmatter.clone()
    }

    /// Resolves everything to absolute offsets: the [`Document`] this one
    /// stands for (real blocks only). O(document); for tests and rare uses.
    pub fn to_document(&self) -> Document {
        Document {
            spans: self.spans().collect(),
            groups: (0..self.groups.len())
                .map(|g| self.group(g as GroupId).expect("in range"))
                .collect(),
            decorations: self.decorations().collect(),
            links: self.links().collect(),
            tasks: (0..self.tasks.len())
                .map(|i| self.task(i).expect("in range"))
                .collect(),
            code_blocks: self.code_blocks().collect(),
            tables: (0..self.tables.len())
                .map(|i| self.table(i).expect("in range"))
                .collect(),
            blocks: self.blocks().collect(),
            frontmatter: self.frontmatter.clone(),
            depth_capped: self.depth_capped,
            char_len: self.char_len,
        }
    }

    /// Number of storage blocks (real blocks and the unhashed remains of cut ones).
    pub fn storage_block_count(&self) -> usize {
        self.blk.len()
    }

    /// The real top-level blocks, in order.
    pub fn blocks(&self) -> impl Iterator<Item = BlockSpan> + '_ {
        (0..self.blk.len())
            .filter(|&i| self.blk[i].real)
            .map(|i| BlockSpan {
                range: self.start(i)..self.end(i),
                hash: self.blk[i].hash,
            })
    }

    /// Every storage block in order: the real ones with their hash, the
    /// others (the remains of cut blocks, blocks merged around an item that
    /// crossed them) with [`BlockSpan::NO_HASH`], since nothing about their
    /// items can be told from a hash.
    pub fn storage_blocks(&self) -> impl Iterator<Item = BlockSpan> + '_ {
        (0..self.blk.len()).map(|i| BlockSpan {
            range: self.start(i)..self.end(i),
            hash: if self.blk[i].real {
                self.blk[i].hash
            } else {
                BlockSpan::NO_HASH
            },
        })
    }

    /// The real blocks that intersect `r` (half-open; `r` empty: none).
    pub fn blocks_in(&self, r: &CharRange) -> Vec<BlockSpan> {
        let a = self.partition(|_, e| e <= r.start);
        let mut out = Vec::new();
        for i in a..self.blk.len() {
            if self.start(i) >= r.end {
                break;
            }
            if self.blk[i].real && self.end(i) > r.start {
                out.push(BlockSpan {
                    range: self.start(i)..self.end(i),
                    hash: self.blk[i].hash,
                });
            }
        }
        out
    }

    /// Gives every real block that intersects `r` the hash
    /// [`BlockSpan::NO_HASH`] (its spans changed).
    pub fn invalidate_hashes(&mut self, r: &CharRange) {
        let a = self.partition(|_, e| e <= r.start);
        for i in a..self.blk.len() {
            if self.start(i) >= r.end {
                break;
            }
            self.blk[i].hash = BlockSpan::NO_HASH;
            self.note_unhashed(i);
        }
    }

    fn note_unhashed(&mut self, i: usize) {
        if !self.blk[i].noted {
            self.blk[i].noted = true;
            self.unhashed.push(i as u32);
        }
    }

    /// The ranges of the storage blocks without a hash (sorted, merged,
    /// non-empty): the ones that lost it since the conversion (an edit
    /// touched or cut them, [`BlockDoc::invalidate_hashes`]) and those that
    /// never had one. Costs those blocks, not the document: what changed
    /// between two parse results is where their block lists differ plus
    /// these ranges of either document.
    pub fn unhashed_ranges(&self) -> Vec<CharRange> {
        normalize_ranges(
            self.unhashed
                .iter()
                .map(|&i| i as usize)
                .filter(|&i| !self.blk[i].real || self.blk[i].hash == BlockSpan::NO_HASH)
                .map(|i| self.start(i)..self.end(i))
                .filter(|r| r.start < r.end)
                .collect(),
        )
    }

    /// Replaces the hash of the real block holding offset `x` (the first one
    /// whose range ends after `x` and starts at or before it), if it has one,
    /// with `f(range, hash)`.
    pub fn rehash_block_at(&mut self, x: usize, f: impl FnOnce(&CharRange, u64) -> u64) {
        let i = self.partition(|_, e| e <= x);
        if i < self.blk.len()
            && self.start(i) <= x
            && self.blk[i].real
            && self.blk[i].hash != BlockSpan::NO_HASH
        {
            let r = self.start(i)..self.end(i);
            self.blk[i].hash = f(&r, self.blk[i].hash);
        }
    }

    /// `(lo, hi)`: spans of a construct at `r` start at or after `lo` (the
    /// start of the storage block holding `r.start`, or of the block before
    /// it) and before `hi` (the end of the last block starting before
    /// `r.end`, at least `r.end`); `hi > r.start` always.
    pub fn block_bounds(&self, r: &CharRange) -> (usize, usize) {
        let i = self.partition(|s, _| s <= r.start);
        let lo = if i == 0 { 0 } else { self.start(i - 1) };
        let to = r.end.max(r.start + 1);
        let j = self.partition(|s, _| s < to);
        let hi = if j == 0 {
            r.end
        } else {
            self.end(j - 1).max(r.end)
        };
        (lo, hi.max(r.start + 1))
    }

    /// Number of spans (shelved ones included) of the storage blocks that
    /// meet `[lo, hi)`: what a diff of that range compares. Costs those
    /// blocks.
    pub fn span_count_in(&self, lo: usize, hi: usize) -> usize {
        if lo >= hi {
            return 0;
        }
        let a = self.partition(|_, e| e <= lo);
        let mut n = 0;
        for b in a..self.blk.len() {
            if self.start(b) >= hi {
                break;
            }
            n += (self.blk[b].nspan + self.blk[b].nshelf) as usize;
        }
        n
    }

    /// The start of a storage block strictly inside `(lo, hi)`, the one
    /// nearest `x`: where a range can be cut so that no block is in both
    /// halves.
    pub fn block_start_near(&self, lo: usize, hi: usize, x: usize) -> Option<usize> {
        let i = self.partition(|s, _| s <= x);
        let mut best: Option<usize> = None;
        for j in [i.checked_sub(1), Some(i)].into_iter().flatten() {
            if j < self.blk.len() {
                let s = self.start(j);
                if lo < s && s < hi && best.is_none_or(|b| s.abs_diff(x) < b.abs_diff(x)) {
                    best = Some(s);
                }
            }
        }
        if best.is_none() {
            // `x` sits in a block reaching past both ends of the search: the
            // nearest start on either side inside the range.
            let after = self.partition(|s, _| s <= lo);
            if after < self.blk.len() && self.start(after) < hi {
                best = Some(self.start(after));
            }
        }
        best
    }

    // ------------------------------------------------------------ spans

    /// Number of spans.
    pub fn span_count(&self) -> usize {
        (0..self.blk.len())
            .map(|b| self.blk[b].nspan as usize)
            .sum()
    }

    /// Every span, sorted by (start, end).
    pub fn spans(&self) -> impl Iterator<Item = Span> + '_ {
        (0..self.blk.len()).flat_map(move |b| self.block_spans_abs(b))
    }

    fn block_spans_abs(&self, b: usize) -> impl Iterator<Item = Span> + '_ {
        let base = self.start(b);
        self.spans[self.span_slots(b)].iter().map(move |s| Span {
            range: add(&s.range, base),
            role: s.role,
            group: s.group,
        })
    }

    /// Spans whose start lies in `[lo, hi)`, sorted by (start, end).
    pub fn spans_starting_in(&self, lo: usize, hi: usize) -> Vec<Span> {
        let mut out = Vec::new();
        if lo >= hi {
            return out;
        }
        let a = self.partition(|_, e| e < lo);
        for b in a..self.blk.len() {
            if self.start(b) >= hi {
                break;
            }
            out.extend(
                self.block_spans_abs(b)
                    .filter(|s| lo <= s.range.start && s.range.start < hi),
            );
        }
        out
    }

    /// Takes the spans whose start lies in `[lo, hi]` and that `take`
    /// selects out of the document onto its shelf (the view reveals them);
    /// returns them (absolute). Shelved spans are mapped with their block and
    /// listed by [`BlockDoc::shelved`], but are not among [`BlockDoc::spans`].
    pub fn shelve(&mut self, lo: usize, hi: usize, take: impl FnMut(&Span) -> bool) -> Vec<Span> {
        self.move_spans(lo, hi, take, true)
    }

    /// Puts shelved spans whose start lies in `[lo, hi]` and that `take`
    /// selects back among the document's spans; returns them (absolute).
    pub fn unshelve(&mut self, lo: usize, hi: usize, take: impl FnMut(&Span) -> bool) -> Vec<Span> {
        self.move_spans(lo, hi, take, false)
    }

    fn move_spans(
        &mut self,
        lo: usize,
        hi: usize,
        mut take: impl FnMut(&Span) -> bool,
        to_shelf: bool,
    ) -> Vec<Span> {
        let mut out = Vec::new();
        let a = self.first_reaching(lo);
        for b in a..self.blk.len() {
            let base = self.start(b);
            if base > hi {
                break;
            }
            let (from, to) = if to_shelf {
                (self.span_slots(b), self.shelf_slots(b))
            } else {
                (self.shelf_slots(b), self.span_slots(b))
            };
            let mut moved: Vec<Span> = Vec::new();
            let mut kept: Vec<Span> = Vec::with_capacity(from.len());
            for s in &self.spans[from.clone()] {
                let abs = Span {
                    range: add(&s.range, base),
                    role: s.role,
                    group: s.group,
                };
                if lo <= abs.range.start && abs.range.start <= hi && take(&abs) {
                    moved.push(s.clone());
                    out.push(abs);
                } else {
                    kept.push(s.clone());
                }
            }
            if moved.is_empty() {
                continue;
            }
            // Merged in by (start, end); moved spans go before equal ones.
            let mut merged: Vec<Span> = Vec::with_capacity(to.len() + moved.len());
            let mut it = moved.into_iter().peekable();
            for s in &self.spans[to] {
                while let Some(x) = it.peek() {
                    if (x.range.start, x.range.end) <= (s.range.start, s.range.end) {
                        merged.push(it.next().expect("peeked"));
                    } else {
                        break;
                    }
                }
                merged.push(s.clone());
            }
            merged.extend(it);
            let (live, shelf) = if to_shelf {
                (kept, merged)
            } else {
                (merged, kept)
            };
            let x0 = self.blk[b].span0 as usize;
            let cap = self.span_cap(b);
            self.spans[x0..x0 + live.len()].clone_from_slice(&live);
            self.spans[cap - shelf.len()..cap].clone_from_slice(&shelf);
            self.blk[b].nspan = live.len() as u32;
            self.blk[b].nshelf = shelf.len() as u32;
        }
        out
    }

    fn block_shelf_abs(&self, b: usize) -> impl Iterator<Item = Span> + '_ {
        let base = self.start(b);
        self.spans[self.shelf_slots(b)].iter().map(move |s| Span {
            range: add(&s.range, base),
            role: s.role,
            group: s.group,
        })
    }

    /// Every shelved span, sorted by (start, end).
    pub fn shelved(&self) -> impl Iterator<Item = Span> + '_ {
        (0..self.blk.len())
            .filter(move |&b| self.blk[b].nshelf > 0)
            .flat_map(move |b| self.block_shelf_abs(b))
    }

    pub fn shelf_count(&self) -> usize {
        (0..self.blk.len())
            .map(|b| self.blk[b].nshelf as usize)
            .sum()
    }

    /// Shelved spans whose start lies in `[lo, hi)`, sorted by (start, end).
    pub fn shelved_starting_in(&self, lo: usize, hi: usize) -> Vec<Span> {
        let mut out = Vec::new();
        if lo >= hi {
            return out;
        }
        for b in self.blocks_meeting(lo, hi) {
            if self.blk[b].nshelf > 0 {
                out.extend(
                    self.block_shelf_abs(b)
                        .filter(|s| lo <= s.range.start && s.range.start < hi),
                );
            }
        }
        out
    }

    /// Shelved spans that intersect `[lo, hi)`.
    pub fn shelved_overlapping(&self, lo: usize, hi: usize) -> Vec<Span> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(lo, hi) {
            if self.blk[b].nshelf > 0 {
                out.extend(
                    self.block_shelf_abs(b)
                        .filter(|s| s.range.end > lo && s.range.start < hi),
                );
            }
        }
        out
    }

    /// True when some shelved span intersects `[lo, hi)`.
    pub fn any_shelved_overlapping(&self, lo: usize, hi: usize) -> bool {
        self.blocks_meeting(lo, hi).any(|b| {
            self.blk[b].nshelf > 0
                && self
                    .block_shelf_abs(b)
                    .any(|s| s.range.end > lo && s.range.start < hi)
        })
    }

    // ------------------------------------------------------------ groups

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Reveal group `g`, its trigger in absolute offsets.
    pub fn group(&self, g: GroupId) -> Option<RevealGroup> {
        let g = g as usize;
        let rg = self.groups.get(g)?;
        let b = self.owner(g, |x| x.group0);
        Some(RevealGroup {
            trigger: add(&rg.trigger, self.start(b)),
        })
    }

    /// The reveal groups whose trigger contains or touches `caret`, in index order.
    pub fn groups_at(&self, caret: usize) -> Vec<GroupId> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(caret, caret) {
            let base = self.start(b);
            for g in self.group_slots(b) {
                let t = &self.groups[g].trigger;
                if t.start + base <= caret && caret <= t.end + base {
                    out.push(g as GroupId);
                }
            }
        }
        out
    }

    // ------------------------------------------------------------ decorations

    pub fn decorations(&self) -> impl Iterator<Item = Decoration> + '_ {
        (0..self.blk.len())
            .filter(move |&b| self.blk[b].ndeco > 0)
            .flat_map(move |b| self.block_decos(b))
    }

    fn block_decos(&self, b: usize) -> impl Iterator<Item = Decoration> + '_ {
        let base = self.start(b);
        self.decorations[self.deco_slots(b)]
            .iter()
            .map(move |d| Decoration {
                kind: d.kind.clone(),
                range: add(&d.range, base),
            })
    }

    /// Decorations that intersect `[lo, hi)`, in order.
    pub fn decorations_overlapping(&self, lo: usize, hi: usize) -> Vec<Decoration> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(lo, hi) {
            out.extend(
                self.block_decos(b)
                    .filter(|d| d.range.start < hi && d.range.end > lo),
            );
        }
        out
    }

    /// Decorations whose start lies in `[lo, hi)`, in order.
    pub fn decorations_starting_in(&self, lo: usize, hi: usize) -> Vec<Decoration> {
        let mut out = Vec::new();
        if lo >= hi {
            return out;
        }
        for b in self.blocks_meeting(lo, hi) {
            out.extend(
                self.block_decos(b)
                    .filter(|d| lo <= d.range.start && d.range.start < hi),
            );
        }
        out
    }

    // ------------------------------------------------------------ links

    pub fn links(&self) -> impl Iterator<Item = LinkSpan> + '_ {
        (0..self.blk.len())
            .filter(move |&b| self.blk[b].nlink > 0)
            .flat_map(move |b| {
                let base = self.start(b);
                self.links[self.link_slots(b)]
                    .iter()
                    .map(move |l| Self::link_abs(l, base))
            })
    }

    /// Text range and destination of every link, without copying destinations.
    pub fn link_texts(&self) -> impl Iterator<Item = (CharRange, &str)> + '_ {
        (0..self.blk.len())
            .filter(move |&b| self.blk[b].nlink > 0)
            .flat_map(move |b| {
                let base = self.start(b);
                self.links[self.link_slots(b)]
                    .iter()
                    .map(move |l| (add(&l.text, base), l.dest.as_str()))
            })
    }

    /// Text range and destination of the links whose text intersects
    /// `[lo, hi)`, in order, found through the blocks that hold them.
    pub fn link_texts_overlapping(&self, lo: usize, hi: usize) -> Vec<(CharRange, &str)> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(lo, hi) {
            let base = self.start(b);
            out.extend(
                self.links[self.link_slots(b)]
                    .iter()
                    .map(|l| (add(&l.text, base), l.dest.as_str()))
                    .filter(|(t, _)| t.end > lo && t.start < hi),
            );
        }
        out
    }

    fn link_abs(l: &LinkSpan, base: usize) -> LinkSpan {
        LinkSpan {
            text: add(&l.text, base),
            full: add(&l.full, base),
            dest: l.dest.clone(),
            kind: l.kind,
        }
    }

    pub fn link_count(&self) -> usize {
        (0..self.blk.len())
            .map(|b| self.blk[b].nlink as usize)
            .sum()
    }

    /// The first link (in document order) for which `hit(text, full)` holds,
    /// among the links of the blocks whose closed range holds `x`.
    pub fn link_near(
        &self,
        x: usize,
        hit: impl Fn(&CharRange, &CharRange) -> bool,
    ) -> Option<LinkSpan> {
        for b in self.blocks_meeting(x, x) {
            let base = self.start(b);
            for l in &self.links[self.link_slots(b)] {
                if hit(&add(&l.text, base), &add(&l.full, base)) {
                    return Some(Self::link_abs(l, base));
                }
            }
        }
        None
    }

    // ------------------------------------------------------------ tasks

    pub fn task_count(&self) -> usize {
        self.tasks.len()
    }

    /// Task `i`; a cut task has the bracket `0..0`.
    pub fn task(&self, i: usize) -> Option<TaskSpan> {
        let t = self.tasks.get(i)?;
        if t.bracket.is_empty() {
            return Some(TaskSpan {
                bracket: 0..0,
                checked: t.checked,
            });
        }
        let b = self.owner(i, |x| x.task0);
        Some(TaskSpan {
            bracket: add(&t.bracket, self.start(b)),
            checked: t.checked,
        })
    }

    // ------------------------------------------------------------ code blocks

    pub fn code_blocks(&self) -> impl Iterator<Item = CodeBlockSpan> + '_ {
        (0..self.blk.len())
            .filter(move |&b| self.blk[b].ncode > 0)
            .flat_map(move |b| self.block_codes(b))
    }

    fn block_codes(&self, b: usize) -> impl Iterator<Item = CodeBlockSpan> + '_ {
        let base = self.start(b);
        self.code_blocks[self.code_slots(b)]
            .iter()
            .map(move |c| CodeBlockSpan {
                content: add(&c.content, base),
                lang: c.lang.clone(),
            })
    }

    /// Whether some code block's content is exactly `r`. Looks only at the
    /// blocks around `r` and copies nothing (no language string).
    pub fn has_code_content(&self, r: &CharRange) -> bool {
        self.blocks_meeting(r.start, r.end).any(|b| {
            let base = self.start(b);
            self.code_blocks[self.code_slots(b)]
                .iter()
                .any(|c| add(&c.content, base) == *r)
        })
    }

    /// Code blocks whose content intersects `[lo, hi)`.
    pub fn code_blocks_overlapping(&self, lo: usize, hi: usize) -> Vec<CodeBlockSpan> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(lo, hi) {
            out.extend(
                self.block_codes(b)
                    .filter(|c| c.content.start < hi && c.content.end > lo),
            );
        }
        out
    }

    // ------------------------------------------------------------ tables

    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    /// Table `i`; a cut table has the range `0..0` and no rows.
    pub fn table(&self, i: usize) -> Option<TableSpan> {
        let t = self.tables.get(i)?;
        if t.range.is_empty() {
            return Some(TableSpan {
                range: 0..0,
                align: t.align.clone(),
                rows: Vec::new(),
                oversized: t.oversized,
            });
        }
        let b = self.owner(i, |x| x.table0);
        Some(shift_table(t, self.start(b), true))
    }

    /// Whether table `i` exceeded the size caps.
    pub fn table_oversized(&self, i: usize) -> Option<bool> {
        self.tables.get(i).map(|t| t.oversized)
    }

    /// The range of table `i` (`0..0` when cut).
    pub fn table_range(&self, i: usize) -> Option<CharRange> {
        let t = self.tables.get(i)?;
        if t.range.is_empty() {
            return Some(0..0);
        }
        let b = self.owner(i, |x| x.table0);
        Some(add(&t.range, self.start(b)))
    }

    /// `(index, range, oversized)` of every table that is not cut, in order.
    pub fn table_ranges(&self) -> impl Iterator<Item = (usize, CharRange, bool)> + '_ {
        (0..self.blk.len())
            .filter(move |&b| !self.table_slots(b).is_empty())
            .flat_map(move |b| {
                let base = self.start(b);
                self.table_slots(b).filter_map(move |i| {
                    let t = &self.tables[i];
                    (!t.range.is_empty()).then(|| (i, add(&t.range, base), t.oversized))
                })
            })
    }

    /// Lines of the delimiter rows of table `i`.
    pub fn delimiter_lines(&self, i: usize) -> Vec<CharRange> {
        let Some(t) = self.tables.get(i).filter(|t| !t.range.is_empty()) else {
            return Vec::new();
        };
        let base = self.start(self.owner(i, |x| x.table0));
        t.rows
            .iter()
            .filter(|r| r.delimiter)
            .map(|r| add(&r.line, base))
            .collect()
    }

    /// The rows of table `i` whose line intersects `[lo, hi)`.
    pub fn table_rows_in(&self, i: usize, lo: usize, hi: usize) -> Vec<TableRowSpan> {
        let Some(t) = self.tables.get(i).filter(|t| !t.range.is_empty()) else {
            return Vec::new();
        };
        let base = self.start(self.owner(i, |x| x.table0));
        let (lo, hi) = (lo.saturating_sub(base), hi.saturating_sub(base));
        t.rows
            .iter()
            .filter(|r| r.line.end > lo && r.line.start < hi)
            .map(|r| TableRowSpan {
                line: add(&r.line, base),
                cells: r.cells.iter().map(|c| add(c, base)).collect(),
                pipes: r.pipes.iter().map(|&p| p + base).collect(),
                header: r.header,
                delimiter: r.delimiter,
            })
            .collect()
    }

    /// Tables (not cut) whose range intersects `[lo, hi)`, in order.
    pub fn tables_overlapping(&self, lo: usize, hi: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(lo, hi) {
            let base = self.start(b);
            for i in self.table_slots(b) {
                let r = &self.tables[i].range;
                if !r.is_empty() && r.start + base < hi && r.end + base > lo {
                    out.push(i);
                }
            }
        }
        out
    }

    /// The first table (in order) whose closed range holds `x`.
    pub fn table_at(&self, x: usize) -> Option<usize> {
        for b in self.blocks_meeting(x, x) {
            let base = self.start(b);
            for i in self.table_slots(b) {
                let r = &self.tables[i].range;
                if !r.is_empty() && r.start + base <= x && x <= r.end + base {
                    return Some(i);
                }
            }
        }
        None
    }

    // ------------------------------------------------------------ extras

    /// The extra ranges and their tags, in order.
    pub fn extras(&self) -> impl Iterator<Item = (CharRange, u32)> + '_ {
        (0..self.blk.len())
            .filter(move |&b| self.blk[b].nextra > 0)
            .flat_map(move |b| {
                let base = self.start(b);
                self.extras[self.extra_slots(b)]
                    .iter()
                    .map(move |(r, t)| (add(r, base), *t))
            })
    }

    /// The extras whose range intersects `[lo, hi)`, in order, found through
    /// the blocks that hold them.
    pub fn extras_overlapping(&self, lo: usize, hi: usize) -> Vec<(CharRange, u32)> {
        let mut out = Vec::new();
        for b in self.blocks_meeting(lo, hi) {
            let base = self.start(b);
            out.extend(
                self.extras[self.extra_slots(b)]
                    .iter()
                    .map(|(r, t)| (add(r, base), *t))
                    .filter(|(r, _)| r.end > lo && r.start < hi),
            );
        }
        out
    }

    pub fn extra_count(&self) -> usize {
        (0..self.blk.len())
            .map(|b| self.blk[b].nextra as usize)
            .sum()
    }

    // ------------------------------------------------------------ for the applied model

    /// `(start, end, key hash)` of storage block `i`: the hash when the block
    /// is real and hashed, otherwise [`BlockSpan::NO_HASH`].
    pub(crate) fn storage(&self, i: usize) -> (usize, usize, u64) {
        let b = &self.blk[i];
        let h = if b.real { b.hash } else { BlockSpan::NO_HASH };
        (self.start(i), self.end(i), h)
    }

    /// The first storage block whose range ends after `x`.
    pub(crate) fn first_ending_after(&self, x: usize) -> usize {
        self.partition(|_, e| e <= x)
    }

    /// The spans of storage block `i`, relative to its start.
    pub(crate) fn rel_spans(&self, i: usize) -> &[Span] {
        &self.spans[self.span_slots(i)]
    }

    // ------------------------------------------------------------ mapping

    /// Maps the document through `edits` (oldest first) with
    /// [`crate::edit::GTK_GRAVITY`]: the same items and dirty ranges as
    /// [`Document::map_through`], in time proportional to the items of the
    /// blocks the edits touch (plus one pass over the block starts for a burst
    /// spread over the document).
    pub fn map_through(&mut self, edits: &[crate::edit::Edit]) -> Vec<CharRange> {
        if edits.is_empty() {
            return Vec::new();
        }
        let em = EditMap::new(edits);
        // Text inserted after the snapshot, in final coordinates.
        let mut dirty = em.inserted();
        // Cut items, in the coordinates after the run being mapped.
        let mut cut: Vec<CharRange> = Vec::new();
        let mut touched: Vec<usize> = Vec::new();
        for run in split_runs(edits) {
            for c in &mut cut {
                *c = run.shrink(c);
            }
            self.map_run(&run, &mut cut, &mut touched);
        }
        // Mapping keeps starts in order, but starts that a deletion collapses
        // onto one offset can leave their ends out of order. Sorted once at
        // the end (a stable sort, as the absolute mapping does), so spans that
        // only meet in the final coordinates keep their order.
        touched.sort_unstable();
        touched.dedup();
        for j in touched {
            for slots in [self.span_slots(j), self.shelf_slots(j)] {
                let live = &mut self.spans[slots];
                if !live.is_sorted_by_key(|s| (s.range.start, s.range.end)) {
                    live.sort_by_key(|s| (s.range.start, s.range.end));
                }
            }
        }
        dirty.append(&mut cut);
        if let Some(f) = self.frontmatter.take() {
            match em.range(&f) {
                Some(x) => self.frontmatter = Some(x),
                None => dirty.push(em.shrink(&f)),
            }
        }
        self.char_len = (self.char_len as i128 + em.delta()).max(0) as usize;
        normalize_ranges(dirty)
    }

    fn map_run(&mut self, run: &Run<'_>, cut: &mut Vec<CharRange>, all: &mut Vec<usize>) {
        let m = run.edits.len();
        let order: Vec<usize> = if run.ascending {
            (0..m).collect()
        } else {
            (0..m).rev().collect()
        };
        // Blocks an edit touches, and where the blocks after it start; all in
        // the run's input coordinates.
        let mut touched: Vec<usize> = Vec::new();
        let mut shifts: Vec<(usize, isize)> = Vec::with_capacity(m);
        // The edits come in text order (an ascending run forwards, a
        // descending one backwards), so each search starts where the last
        // one ended: a burst costs one pass over the blocks it spans, not a
        // binary search over every block per edit.
        let mut from = 0;
        for &i in &order {
            let (a, b) = (run.starts[i], run.ends[i]);
            let e = &run.edits[i];
            let lo = self.gallop(from, |k| self.reach(k) < a);
            from = lo;
            let hi = self.gallop(lo, |k| self.start(k) < b);
            for j in lo..hi {
                if touched.last() != Some(&j) {
                    touched.push(j);
                }
            }
            shifts.push((hi, e.inserted as isize - e.removed as isize));
        }
        touched.dedup();
        all.extend_from_slice(&touched);
        let mut placed: Vec<(usize, (CharRange, usize))> = Vec::with_capacity(touched.len());
        for &j in &touched {
            let r = self.map_block(j, run, cut);
            placed.push((j, r));
        }
        for (k, d) in shifts {
            self.shift_from(k, d);
        }
        for (j, (r, ext)) in placed {
            self.set_start(j, r.start);
            self.blk[j].len = r.len();
            self.blk[j].ext = ext.max(r.len());
        }
    }

    /// The first block index `k >= from` with `!pred(k)`, for a predicate
    /// true on a prefix of the blocks and on every block before `from`:
    /// galloping from `from`, so it costs the log of the distance.
    fn gallop(&self, from: usize, pred: impl Fn(usize) -> bool) -> usize {
        let n = self.blk.len();
        if from >= n || !pred(from) {
            return from.min(n);
        }
        // pred(lo) holds; find hi with !pred(hi) (or n).
        let (mut lo, mut step) = (from, 1usize);
        let mut hi = loop {
            let probe = lo.saturating_add(step);
            if probe >= n {
                break n;
            }
            if !pred(probe) {
                break probe;
            }
            lo = probe;
            step *= 2;
        };
        // pred(lo) and (hi == n or !pred(hi)): the first false is in (lo, hi].
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if pred(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    }

    /// Maps block `j` and its items through `run`; returns the block's new
    /// range (its start is not stored yet) and the relative end of its items'
    /// extent.
    fn map_block(
        &mut self,
        j: usize,
        run: &Run<'_>,
        cut: &mut Vec<CharRange>,
    ) -> (CharRange, usize) {
        let base = self.start(j);
        let old = base..base + self.blk[j].len;
        // Every item of the block lies in its closed extent: the edits that
        // can touch them are found once.
        let run = run.local(base, base + self.blk[j].ext);
        let range = if self.blk[j].real {
            match run.range(&old) {
                Some(r) => {
                    if run.touched(&old) {
                        self.blk[j].hash = BlockSpan::NO_HASH;
                        self.note_unhashed(j);
                    }
                    r
                }
                None => {
                    let r = run.shrink(&old);
                    cut.push(r.clone());
                    self.blk[j].real = false;
                    self.blk[j].hash = BlockSpan::NO_HASH;
                    self.note_unhashed(j);
                    r
                }
            }
        } else {
            run.shrink(&old)
        };
        let nb = range.start;
        let mut reach = 0usize;
        // An item wholly before the block's first edit or after its last one
        // only moves: one shift, no search (most items of a block a burst
        // touches once).
        let quick = run.span();
        let fast = |r: &CharRange| -> Option<CharRange> {
            let (first, last, before, after) = quick?;
            let (s, t) = (r.start + base, r.end.max(r.start) + base);
            let d = if t < first {
                before
            } else if s > last {
                after
            } else {
                return None;
            };
            let k = base as i128 + d - nb as i128;
            Some((r.start as i128 + k) as usize..(r.end as i128 + k) as usize)
        };
        // Through the run, absolute; back to relative to the new start.
        let keep = |r: &CharRange, cut: &mut Vec<CharRange>| -> Option<CharRange> {
            if let Some(x) = fast(r) {
                return Some(x);
            }
            let abs = add(r, base);
            match run.range(&abs) {
                Some(x) => Some(sub(&x, nb)),
                None => {
                    cut.push(run.shrink(&abs));
                    None
                }
            }
        };

        // Spans.
        let slots = self.span_slots(j);
        let mut w = slots.start;
        for i in slots.clone() {
            if let Some(x) = keep(&self.spans[i].range, cut) {
                reach = reach.max(x.end);
                self.spans[i].range = x;
                self.spans.swap(w, i);
                w += 1;
            }
        }
        self.blk[j].nspan = (w - slots.start) as u32;
        // Shelved spans, kept at the end of the slots.
        let shelf = self.shelf_slots(j);
        let mut w = shelf.end;
        for i in shelf.clone().rev() {
            if let Some(x) = keep(&self.spans[i].range, cut) {
                reach = reach.max(x.end);
                self.spans[i].range = x;
                w -= 1;
                self.spans.swap(w, i);
            }
        }
        self.blk[j].nshelf = (shelf.end - w) as u32;

        // Groups shrink with the text and are never cut.
        for g in self.group_slots(j) {
            let t = &mut self.groups[g].trigger;
            *t = fast(t).unwrap_or_else(|| sub(&run.shrink(&add(t, base)), nb));
            reach = reach.max(t.end.max(t.start));
        }

        // Decorations.
        let slots = self.deco_slots(j);
        let mut w = slots.start;
        for i in slots.clone() {
            if let Some(x) = keep(&self.decorations[i].range, cut) {
                reach = reach.max(x.end);
                self.decorations[i].range = x;
                self.decorations.swap(w, i);
                w += 1;
            }
        }
        self.blk[j].ndeco = (w - slots.start) as u32;

        // Links: both the text and the whole construct must survive.
        let slots = self.link_slots(j);
        let mut w = slots.start;
        for i in slots.clone() {
            let l = &self.links[i];
            if let (Some(t), Some(f)) = (fast(&l.text), fast(&l.full)) {
                let l = &mut self.links[i];
                l.text = t;
                l.full = f;
                reach = reach.max(l.text.end).max(l.full.end);
                self.links.swap(w, i);
                w += 1;
                continue;
            }
            let (t, f) = (add(&l.text, base), add(&l.full, base));
            match (run.range(&t), run.range(&f)) {
                (Some(t), Some(f)) => {
                    let l = &mut self.links[i];
                    l.text = sub(&t, nb);
                    l.full = sub(&f, nb);
                    reach = reach.max(l.text.end).max(l.full.end);
                    self.links.swap(w, i);
                    w += 1;
                }
                _ => {
                    cut.push(run.shrink(&f));
                    cut.push(run.shrink(&t));
                }
            }
        }
        self.blk[j].nlink = (w - slots.start) as u32;

        // Tasks: a task whose characters changed is cut too.
        for i in self.task_slots(j) {
            let t = &self.tasks[i].bracket;
            if t.is_empty() {
                continue;
            }
            let abs = add(t, base);
            let bracket = match run.range(&abs) {
                Some(r) if !run.touched(&abs) => sub(&r, nb),
                _ => {
                    cut.push(run.shrink(&abs));
                    0..0
                }
            };
            reach = reach.max(bracket.end);
            self.tasks[i].bracket = bracket;
        }

        // Code blocks.
        let slots = self.code_slots(j);
        let mut w = slots.start;
        for i in slots.clone() {
            if let Some(x) = keep(&self.code_blocks[i].content, cut) {
                reach = reach.max(x.end);
                self.code_blocks[i].content = x;
                self.code_blocks.swap(w, i);
                w += 1;
            }
        }
        self.blk[j].ncode = (w - slots.start) as u32;

        // Tables: a row that loses its line, a cell or a pipe is dropped whole.
        for i in self.table_slots(j) {
            let t = &mut self.tables[i];
            if t.range.is_empty() {
                continue;
            }
            let abs = add(&t.range, base);
            match run.range(&abs) {
                Some(x) => t.range = sub(&x, nb),
                None => {
                    cut.push(run.shrink(&abs));
                    t.range = 0..0;
                    t.rows.clear();
                    continue;
                }
            }
            t.rows.retain_mut(|row| {
                let line = add(&row.line, base);
                let l = run.range(&line);
                let kept = l.is_some()
                    && row
                        .cells
                        .iter_mut()
                        .all(|c| match run.range(&add(c, base)) {
                            Some(x) => {
                                *c = sub(&x, nb);
                                true
                            }
                            None => false,
                        })
                    && row.pipes.iter_mut().all(|p| match run.point(*p + base) {
                        Some(x) => {
                            *p = x - nb;
                            true
                        }
                        None => false,
                    });
                match l {
                    Some(l) if kept => {
                        row.line = sub(&l, nb);
                        true
                    }
                    _ => {
                        cut.push(run.shrink(&line));
                        false
                    }
                }
            });
        }

        // Extras.
        let slots = self.extra_slots(j);
        let mut w = slots.start;
        for i in slots.clone() {
            if let Some(x) = keep(&self.extras[i].0, cut) {
                reach = reach.max(x.end);
                self.extras[i].0 = x;
                self.extras.swap(w, i);
                w += 1;
            }
        }
        self.blk[j].nextra = (w - slots.start) as u32;
        for i in self.table_slots(j) {
            let t = &self.tables[i];
            if !t.range.is_empty() {
                reach = reach.max(table_extent(t).1);
            }
        }
        (range, reach)
    }
}

#[cfg(test)]
mod tests;
