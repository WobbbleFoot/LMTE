use super::*;
use crate::edit::{GTK_GRAVITY, edits_touch, map_range_shrink};
use crate::testkit::{ROLES, RefBuf, Rng, covered};
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};

fn span(range: CharRange, role: Role) -> Span {
    Span {
        range,
        role,
        group: None,
    }
}

fn model_with(items: &[(CharRange, Role)]) -> AppliedModel {
    let mut m = AppliedModel::new();
    m.record(&[], items);
    m
}

fn exact_regions(m: &AppliedModel) -> usize {
    m.cache_ref().exact_regions
}

// ----- on_edit: GTK's rule ------------------------------------------------

#[test]
fn insertion_strictly_inside_extends_boundaries_do_not() {
    let mut m = model_with(&[(3..7, Role::Strong)]);
    m.on_edit(&Edit::insert(5, 2));
    assert_eq!(m.coverage(), vec![(3..9, Role::Strong)]);
    m.on_edit(&Edit::insert(3, 1));
    assert_eq!(m.coverage(), vec![(4..10, Role::Strong)]);
    m.on_edit(&Edit::insert(10, 1));
    assert_eq!(m.coverage(), vec![(4..10, Role::Strong)]);
    m.on_edit(&Edit::insert(0, 3));
    assert_eq!(m.coverage(), vec![(7..13, Role::Strong)]);
}

#[test]
fn deletions_shrink_merge_and_remove() {
    let mut m = model_with(&[
        (2..5, Role::Strong),
        (8..10, Role::Strong),
        (12..14, Role::Emphasis),
    ]);
    // Deleting the gap joins the two Strong intervals into one.
    m.on_edit(&Edit::delete(5, 3));
    assert_eq!(
        m.coverage(),
        vec![(2..7, Role::Strong), (9..11, Role::Emphasis)]
    );
    // Now an insertion at the old seam is strictly inside: GTK extends.
    m.on_edit(&Edit::insert(5, 1));
    assert_eq!(
        m.coverage(),
        vec![(2..8, Role::Strong), (10..12, Role::Emphasis)]
    );
    // Deleting a whole interval removes the role.
    m.on_edit(&Edit::delete(9, 4));
    assert_eq!(m.coverage(), vec![(2..8, Role::Strong)]);
    // Partial overlap trims.
    m.on_edit(&Edit::delete(0, 4));
    assert_eq!(m.coverage(), vec![(0..4, Role::Strong)]);
    m.on_edit(&Edit::delete(0, 10));
    assert!(m.coverage().is_empty());
    assert!(m.is_empty());
}

#[test]
fn replace_is_delete_then_insert() {
    // Replacing the first character: the new one lands at the start, untagged.
    let mut m = model_with(&[(3..7, Role::Strong)]);
    m.on_edit(&Edit {
        offset: 3,
        removed: 1,
        inserted: 1,
    });
    assert_eq!(m.coverage(), vec![(4..7, Role::Strong)]);
    // Replacing inside keeps the tag on the new text.
    m.on_edit(&Edit {
        offset: 5,
        removed: 1,
        inserted: 3,
    });
    assert_eq!(m.coverage(), vec![(4..9, Role::Strong)]);
    // Replacing a gap between two intervals joins them and the new text inherits.
    let mut m = model_with(&[(0..2, Role::Link), (4..6, Role::Link)]);
    m.on_edit(&Edit {
        offset: 2,
        removed: 2,
        inserted: 1,
    });
    assert_eq!(m.coverage(), vec![(0..5, Role::Link)]);
}

#[test]
fn record_merges_and_splits() {
    let mut m = AppliedModel::new();
    m.record(
        &[],
        &[
            (0..3, Role::Hidden),
            (3..5, Role::Hidden),
            (8..9, Role::Hidden),
        ],
    );
    assert_eq!(
        m.coverage(),
        vec![(0..5, Role::Hidden), (8..9, Role::Hidden)]
    );
    m.record(&[(2..3, Role::Hidden)], &[]);
    assert_eq!(
        m.coverage(),
        vec![
            (0..2, Role::Hidden),
            (3..5, Role::Hidden),
            (8..9, Role::Hidden)
        ]
    );
    // Removals first, then additions.
    m.record(&[(0..9, Role::Hidden)], &[(4..6, Role::Hidden)]);
    assert_eq!(m.coverage(), vec![(4..6, Role::Hidden)]);
    // Empty and inverted ranges are ignored; unknown roles are fine to remove.
    #[allow(clippy::reversed_empty_ranges)]
    m.record(
        &[(1..1, Role::Strong), (5..2, Role::Hidden)],
        &[(7..7, Role::Link)],
    );
    assert_eq!(m.coverage(), vec![(4..6, Role::Hidden)]);
}

#[test]
fn coverage_is_sorted_by_role_then_start() {
    let m = model_with(&[
        (5..6, Role::Emphasis),
        (0..1, Role::Strong),
        (2..3, Role::Emphasis),
    ]);
    assert_eq!(
        m.coverage(),
        vec![
            (0..1, Role::Strong),
            (2..3, Role::Emphasis),
            (5..6, Role::Emphasis)
        ]
    );
    assert_eq!(m.coverage_in(Role::Emphasis, &(0..10)), vec![2..3, 5..6]);
    assert_eq!(m.coverage_in(Role::Emphasis, &(2..3)), vec![2..3]);
    assert_eq!(
        m.coverage_in(Role::Emphasis, &(3..5)),
        Vec::<CharRange>::new()
    );
    assert_eq!(
        m.coverage_in(Role::Emphasis, &(2..2)),
        Vec::<CharRange>::new()
    );
    let m = model_with(&[(0..10, Role::Quote(1))]);
    assert_eq!(m.coverage_in(Role::Quote(1), &(4..6)), vec![4..6]);
    assert!(m.coverage_in(Role::Quote(2), &(0..10)).is_empty());
}

#[test]
fn model_keeps_its_auto_traits() {
    fn check<T: Send + Sync + Clone + Default + std::fmt::Debug>() {}
    check::<AppliedModel>();
    check::<BlockPatch>();
}

#[test]
fn diff_in_patches_only_the_regions_it_is_asked_about() {
    let doc = blocks_doc(10, |_| 0);
    let mut m = AppliedModel::new();
    // Characters 30..40 lie in block 2 (22..32) and block 3 (33..43) and the gap between.
    let p = m.diff_in(&doc, &[], &(30..40));
    assert_eq!(
        p.iter().map(|p| p.region.clone()).collect::<Vec<_>>(),
        vec![22..32, 33..43]
    );
    apply_all(&mut m, &p);
    assert!(m.diff_in(&doc, &[], &(30..40)).is_empty());
    assert_eq!(exact_regions(&m), 0);
    assert!(m.diff_in(&doc, &[], &(35..35)).is_empty());
    // The rest is still to do, and what was done is skipped.
    let rest = m.diff(&doc, &[]);
    assert_eq!(rest.len(), 8);
    // 10 blocks, 9 gaps between them and 1 after them, minus the 3 done.
    assert_eq!(exact_regions(&m), 20 - 3);
}

#[test]
fn clear_and_clone() {
    let mut m = model_with(&[(0..4, Role::Strong)]);
    let c = m.clone();
    m.clear();
    assert!(m.coverage().is_empty());
    assert_eq!(c.coverage(), vec![(0..4, Role::Strong)]);
}

// ----- diff -------------------------------------------------------------------

fn doc_of(spans: Vec<Span>, blocks: Vec<BlockSpan>, char_len: usize) -> Document {
    Document {
        spans,
        blocks,
        char_len,
        ..Document::default()
    }
}

#[test]
fn diff_from_empty_adds_the_union_of_spans() {
    let m = AppliedModel::new();
    let doc = doc_of(
        vec![
            span(0..4, Role::Strong),
            span(2..6, Role::Strong),
            span(8..9, Role::Hidden),
        ],
        vec![BlockSpan {
            range: 0..10,
            hash: 7,
        }],
        12,
    );
    let p = m.diff(&doc, &[]);
    assert_eq!(
        p,
        vec![BlockPatch {
            region: 0..10,
            remove: vec![],
            add: vec![(0..6, Role::Strong), (8..9, Role::Hidden)],
        }]
    );
}

#[test]
fn diff_is_minimal_and_respects_dirty() {
    let m = model_with(&[(0..10, Role::Strong), (20..25, Role::Link)]);
    let doc = doc_of(
        vec![span(2..8, Role::Strong), span(30..31, Role::Link)],
        vec![],
        40,
    );
    let p = m.diff(&doc, &[]);
    assert_eq!(
        p,
        vec![BlockPatch {
            region: 0..40,
            remove: vec![
                (0..2, Role::Strong),
                (8..10, Role::Strong),
                (20..25, Role::Link)
            ],
            add: vec![(30..31, Role::Link)],
        }]
    );
    let p = m.diff(&doc, &[1..3, 21..22, 30..30]);
    assert_eq!(
        p,
        vec![BlockPatch {
            region: 0..40,
            remove: vec![
                (0..1, Role::Strong),
                (8..10, Role::Strong),
                (20..21, Role::Link),
                (22..25, Role::Link)
            ],
            add: vec![(30..31, Role::Link)],
        }]
    );
}

#[test]
fn diff_covers_gaps_and_text_past_the_document() {
    // Stale tags in a gap and past char_len are removed.
    let m = model_with(&[(11..12, Role::Strong), (50..55, Role::Hidden)]);
    let doc = doc_of(
        vec![span(0..2, Role::Strong)],
        vec![BlockSpan {
            range: 0..10,
            hash: 1,
        }],
        20,
    );
    let p = m.diff(&doc, &[]);
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].region, 0..10);
    assert_eq!(p[0].add, vec![(0..2, Role::Strong)]);
    assert_eq!(p[1].region, 10..55);
    assert_eq!(
        p[1].remove,
        vec![(11..12, Role::Strong), (50..55, Role::Hidden)]
    );
}

/// A document of `n` blocks of 10 characters with one-character gaps.
fn blocks_doc(n: usize, variant: impl Fn(usize) -> u64) -> Document {
    let mut spans = Vec::new();
    let mut blocks = Vec::new();
    for i in 0..n {
        let s = i * 11;
        let v = variant(i);
        spans.push(span(s..s + 2, Role::Hidden));
        spans.push(span(s + 2..s + 6 + v as usize % 3, Role::Strong));
        spans.push(span(s..s + 10, Role::ListItem(1)));
        blocks.push(BlockSpan {
            range: s..s + 10,
            hash: 1000 + i as u64 * 31 + v,
        });
    }
    doc_of(spans, blocks, n * 11)
}

fn apply_all(m: &mut AppliedModel, patches: &[BlockPatch]) {
    for p in patches {
        m.record(&p.remove, &p.add);
    }
}

#[test]
fn unchanged_blocks_are_skipped_after_recording() {
    let doc = blocks_doc(100, |_| 0);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    assert_eq!(p.len(), 100);
    // 100 blocks, 99 gaps between them, and the last character after them.
    assert_eq!(exact_regions(&m), 200);
    apply_all(&mut m, &p);
    assert!(m.diff(&doc, &[]).is_empty());
    assert_eq!(exact_regions(&m), 0);

    // One character typed in block 10: the parser sees a changed block 10 and
    // every later block one character to the right.
    m.on_edit(&Edit::insert(10 * 11 + 3, 1));
    let mut moved = blocks_doc(100, |i| u64::from(i == 10));
    moved.char_len += 1;
    for b in &mut moved.blocks[10..] {
        b.range = b.range.start + usize::from(b.range.start > 110)..b.range.end + 1;
    }
    for s in &mut moved.spans {
        if s.range.start > 113 {
            s.range = s.range.start + 1..s.range.end + 1;
        } else if s.range.end > 113 {
            s.range.end += 1;
        }
    }
    let p = m.diff(&moved, &[]);
    assert_eq!(exact_regions(&m), 1);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].region, 110..121);
    apply_all(&mut m, &p);
    assert!(m.diff(&moved, &[]).is_empty());
    assert_eq!(exact_regions(&m), 0);
}

#[test]
fn mapped_document_with_dirty_typing_compares_one_block() {
    let doc = blocks_doc(50, |_| 0);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    apply_all(&mut m, &p);
    assert!(m.diff(&doc, &[]).is_empty());
    let e = Edit::insert(5 * 11 + 4, 2);
    m.on_edit(&e);
    let mut mapped = doc.clone();
    let dirty = mapped.map_through(&[e]);
    assert_eq!(dirty, vec![59..61]);
    assert_eq!(mapped.blocks[5].hash, BlockSpan::NO_HASH);
    // GTK extended Strong and ListItem over the typed text exactly as the
    // mapping did, so there is nothing to do.
    assert!(m.diff(&mapped, &dirty).is_empty());
    assert_eq!(exact_regions(&m), 1);
}

#[test]
fn partial_application_is_not_trusted() {
    let doc = blocks_doc(3, |_| 0);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    // Record only half of block 1's patch.
    m.record(&[], &p[0].add);
    m.record(&[], &p[1].add[..1]);
    m.record(&[], &p[2].add);
    let p2 = m.diff(&doc, &[]);
    assert_eq!(exact_regions(&m), 1);
    assert_eq!(p2.len(), 1);
    assert_eq!(p2[0].region, 11..21);
    assert_eq!(p2[0].add.len(), p[1].add.len() - 1);
}

#[test]
fn reveal_swap_round_trip_keeps_the_cache() {
    let doc = blocks_doc(4, |_| 0);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    apply_all(&mut m, &p);
    assert!(m.diff(&doc, &[]).is_empty());
    // The view un-hides block 2's marker, then hides it again.
    m.record(&[(22..24, Role::Hidden)], &[]);
    m.record(&[], &[(22..24, Role::Hidden)]);
    assert!(m.diff(&doc, &[]).is_empty());
    assert_eq!(exact_regions(&m), 0);
    // While it is revealed, the diff proposes to hide it again.
    m.record(&[(22..24, Role::Hidden)], &[]);
    let p = m.diff(&doc, &[]);
    assert_eq!(exact_regions(&m), 1);
    assert_eq!(
        p,
        vec![BlockPatch {
            region: 22..32,
            remove: vec![],
            add: vec![(22..24, Role::Hidden)],
        }]
    );
}

#[test]
fn spans_crossing_blocks_are_never_skipped() {
    let mut doc = blocks_doc(4, |_| 0);
    doc.spans.push(span(15..30, Role::Quote(1)));
    doc.spans.sort_by_key(|s| s.range.start);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    apply_all(&mut m, &p);
    assert!(m.diff(&doc, &[]).is_empty());
    // Blocks 1 and 2 and the gap between them are crossed; the rest is skipped.
    assert_eq!(exact_regions(&m), 3);
    // Changing only the crossing span (block hashes unchanged) is still seen.
    let mut doc2 = doc.clone();
    for s in &mut doc2.spans {
        if s.role == Role::Quote(1) {
            s.range = 15..25;
        }
    }
    let p = m.diff(&doc2, &[]);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].remove, vec![(25..30, Role::Quote(1))]);
}

#[test]
fn stray_text_and_unhashed_blocks_are_compared() {
    let mut doc = blocks_doc(3, |_| 0);
    doc.blocks[1].hash = BlockSpan::NO_HASH;
    doc.spans.push(span(10..11, Role::Muted));
    doc.spans.sort_by_key(|s| s.range.start);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    apply_all(&mut m, &p);
    assert!(m.diff(&doc, &[]).is_empty());
    // The gap holding the stray span and the unhashed block.
    assert_eq!(exact_regions(&m), 2);
}

#[test]
fn unsorted_spans_and_overlapping_blocks_are_handled() {
    let doc = doc_of(
        vec![
            span(8..9, Role::Strong),
            span(0..3, Role::Strong),
            span(2..5, Role::Strong),
        ],
        vec![
            BlockSpan {
                range: 0..6,
                hash: 1,
            },
            BlockSpan {
                range: 4..9,
                hash: 2,
            },
            BlockSpan {
                range: 9..9,
                hash: 3,
            },
        ],
        10,
    );
    let m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    let added: Vec<_> = p.iter().flat_map(|p| p.add.clone()).collect();
    assert_eq!(added, vec![(0..5, Role::Strong), (8..9, Role::Strong)]);
}

/// Found by the randomized test: a span crossing a block's start shrinks into
/// the block when its outside part is deleted, without the deletion touching
/// the block. The mapped block must not be cached under its old hash.
#[test]
fn a_crossing_span_that_shrinks_into_a_block_does_not_poison_the_cache() {
    let doc = doc_of(
        vec![span(0..2, Role::Link)],
        vec![BlockSpan {
            range: 1..2,
            hash: 42, // describes "no spans inside" (the parser's view)
        }],
        2,
    );
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    apply_all(&mut m, &p);
    let e = Edit::delete(0, 1);
    m.on_edit(&e);
    let mut mapped = doc.clone();
    let dirty = mapped.map_through(&[e]);
    assert!(dirty.is_empty());
    assert_eq!(mapped.spans[0].range, 0..1);
    assert_eq!(mapped.blocks[0].hash, BlockSpan::NO_HASH);
    assert!(m.diff(&mapped, &dirty).is_empty());
    // A later parse of the same block text with its real spans (none): the
    // stale Link must be removed, not skipped.
    let fresh = doc_of(
        vec![],
        vec![BlockSpan {
            range: 0..1,
            hash: 42,
        }],
        1,
    );
    let p = m.diff(&fresh, &[]);
    assert_eq!(
        p,
        vec![BlockPatch {
            region: 0..1,
            remove: vec![(0..1, Role::Link)],
            add: vec![],
        }]
    );
}

#[test]
fn a_moved_block_with_a_changed_length_is_not_skipped() {
    let doc = blocks_doc(3, |_| 0);
    let mut m = AppliedModel::new();
    let p = m.diff(&doc, &[]);
    apply_all(&mut m, &p);
    // Same hash, but the block at 11.. is now one character shorter: never trust it.
    let mut doc2 = doc.clone();
    doc2.blocks[1].range = 11..20;
    m.diff(&doc2, &[]);
    assert_eq!(exact_regions(&m), 2);
}

// ----- randomized comparison with the per-character reference ----------------

/// A block of the simulated parser, in current coordinates.
#[derive(Clone, Debug)]
struct TBlock {
    range: CharRange,
    /// Relative spans; regenerated when `stale`.
    spans: Vec<(Role, CharRange)>,
    stale: bool,
    unhashed: bool,
}

fn block_hash(len: usize, spans: &[(Role, CharRange)]) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    len.hash(&mut h);
    let mut s: Vec<_> = spans.to_vec();
    s.sort_by_key(|(r, x)| (*r, x.start, x.end));
    for (r, x) in &s {
        r.hash(&mut h);
        x.start.hash(&mut h);
        x.end.hash(&mut h);
    }
    h.finish().max(1)
}

fn random_block_spans(rng: &mut Rng, len: usize) -> Vec<(Role, CharRange)> {
    (0..rng.below(5))
        .map(|_| {
            let allow_empty = rng.chance(1, 10);
            (*rng.pick(&ROLES), rng.range(len, len, allow_empty))
        })
        .collect()
}

/// A simulated parser: blocks move with edits; blocks an edit touched get new
/// spans at the next parse; the hash describes the block's spans and length.
struct Parser {
    blocks: Vec<TBlock>,
}

impl Parser {
    fn new() -> Self {
        Parser { blocks: Vec::new() }
    }

    fn partition(&mut self, rng: &mut Rng, len: usize) {
        self.blocks.clear();
        let mut c = 0;
        loop {
            c += rng.below(3);
            if c >= len {
                break;
            }
            let l = rng.between(1, 14).min(len - c);
            self.blocks.push(TBlock {
                range: c..c + l,
                spans: Vec::new(),
                stale: true,
                unhashed: false,
            });
            c += l;
        }
    }

    fn on_edit(&mut self, e: &Edit) {
        for b in &mut self.blocks {
            if edits_touch(&b.range, std::slice::from_ref(e), GTK_GRAVITY) {
                b.stale = true;
            }
            b.range = map_range_shrink(&b.range, e, GTK_GRAVITY);
        }
        self.blocks.retain(|b| !b.range.is_empty());
    }

    fn parse(&mut self, rng: &mut Rng, len: usize) -> Document {
        if self.blocks.is_empty() || rng.chance(1, 10) {
            self.partition(rng, len);
        }
        for b in &mut self.blocks {
            if b.stale || rng.chance(1, 25) {
                b.spans = random_block_spans(rng, b.range.len());
                b.stale = false;
            }
            b.unhashed = rng.chance(1, 30);
        }
        let mut doc = Document {
            char_len: len,
            ..Document::default()
        };
        for b in &self.blocks {
            for (role, r) in &b.spans {
                doc.spans
                    .push(span(b.range.start + r.start..b.range.start + r.end, *role));
            }
            doc.blocks.push(BlockSpan {
                range: b.range.clone(),
                hash: if b.unhashed {
                    BlockSpan::NO_HASH
                } else {
                    block_hash(b.range.len(), &b.spans)
                },
            });
        }
        if rng.chance(1, 6) {
            for _ in 0..rng.between(1, 2) {
                doc.spans
                    .push(span(rng.range(len, 20, false), *rng.pick(&ROLES)));
            }
        }
        // The parser's contract: a block's hash covers every span inside it
        // (a stray span that lands inside a block is one of its spans).
        for b in &mut doc.blocks {
            if b.hash == BlockSpan::NO_HASH {
                continue;
            }
            let inside: Vec<(Role, CharRange)> = doc
                .spans
                .iter()
                .filter(|s| b.range.start <= s.range.start && s.range.end <= b.range.end)
                .map(|s| {
                    (
                        s.role,
                        s.range.start - b.range.start..s.range.end - b.range.start,
                    )
                })
                .collect();
            b.hash = block_hash(b.range.len(), &inside);
        }
        doc.spans.sort_by_key(|s| (s.range.start, s.range.end));
        if rng.chance(1, 20) {
            let n = doc.spans.len();
            for i in 0..n {
                doc.spans.swap(i, rng.below(n));
            }
        }
        doc
    }
}

fn doc_chars(doc: &Document, len: usize) -> Vec<BTreeSet<Role>> {
    let mut v = vec![BTreeSet::new(); len];
    for s in &doc.spans {
        for c in &mut v[s.range.start.min(len)..s.range.end.min(len)] {
            c.insert(s.role);
        }
    }
    v
}

/// The regions `diff` cuts `doc` into: (range, is a block, hash), covering
/// `0..end` and every span.
fn test_regions(doc: &Document, end: usize) -> Vec<(CharRange, bool, u64)> {
    let mut regions: Vec<(CharRange, bool, u64)> = Vec::new();
    let mut c = 0;
    for b in &doc.blocks {
        if b.range.start < c || b.range.is_empty() {
            continue;
        }
        if b.range.start > c {
            regions.push((c..b.range.start, false, 0));
        }
        regions.push((b.range.clone(), true, b.hash));
        c = b.range.end;
    }
    let max_span = doc
        .spans
        .iter()
        .filter(|s| !s.range.is_empty())
        .map(|s| s.range.end)
        .max()
        .unwrap_or(0);
    let end = end.max(max_span).max(c);
    if end > c {
        regions.push((c..end, false, 0));
    }
    regions
}

/// The regions a diff over `window` (all when `None`) looks at.
fn regions_in(
    doc: &Document,
    end: usize,
    window: Option<&CharRange>,
) -> Vec<(CharRange, bool, u64)> {
    test_regions(doc, end)
        .into_iter()
        .filter(|(r, _, _)| window.is_none_or(|w| r.start < w.end && r.end > w.start))
        .collect()
}

/// Regions that the cache can never describe (the oracle for `exact_regions`
/// right after a full application): gaps with spans, blocks crossed by a span,
/// unhashed blocks, and everything a dirty range touches.
fn uncacheable_regions(
    doc: &Document,
    dirty: &[CharRange],
    end: usize,
    window: Option<&CharRange>,
) -> usize {
    regions_in(doc, end, window)
        .iter()
        .filter(|(r, is_block, hash)| {
            let touching = doc
                .spans
                .iter()
                .filter(|s| !s.range.is_empty() && s.range.start < r.end && s.range.end > r.start);
            let bad = if *is_block {
                *hash == BlockSpan::NO_HASH
                    || touching
                        .clone()
                        .any(|s| s.range.start < r.start || s.range.end > r.end)
            } else {
                touching.count() > 0
            };
            bad || dirty
                .iter()
                .any(|d| d.start < r.end && d.end > r.start && !d.is_empty())
        })
        .count()
}

/// Checks `patches` against the reference: exactly the minimal changes that
/// give `doc`'s coverage, outside `dirty`, inside `scope` (characters the diff
/// was asked about); nothing anywhere else.
fn check_patches(
    reference: &RefBuf<Role>,
    doc: &Document,
    dirty: &[CharRange],
    scope: &[CharRange],
    patches: &[BlockPatch],
    ctx: &str,
) {
    let len = reference.len();
    let want = doc_chars(doc, len);
    let d = covered(dirty, len);
    let in_scope = covered(scope, len);
    let mut prev_end = 0;
    let mut rem = vec![BTreeSet::new(); len];
    let mut add = vec![BTreeSet::new(); len];
    for p in patches {
        assert!(!p.is_empty(), "{ctx}: empty patch");
        assert!(
            p.region.start >= prev_end && p.region.start < p.region.end,
            "{ctx}: regions out of order: {patches:?}"
        );
        prev_end = p.region.end;
        for (list, acc) in [(&p.remove, &mut rem), (&p.add, &mut add)] {
            assert!(
                list.windows(2).all(|w| w[0].0.start <= w[1].0.start),
                "{ctx}"
            );
            let mut last_end: BTreeMap<Role, usize> = BTreeMap::new();
            for (r, role) in list {
                assert!(
                    r.start < r.end && p.region.start <= r.start && r.end <= p.region.end,
                    "{ctx}: item {r:?} outside {:?}",
                    p.region
                );
                assert!(r.end <= len, "{ctx}: item {r:?} past the buffer");
                if let Some(&e) = last_end.get(role) {
                    assert!(r.start > e, "{ctx}: items of {role:?} touch");
                }
                last_end.insert(*role, r.end);
                for c in r.clone() {
                    assert!(!d[c], "{ctx}: patch touches dirty position {c}");
                    assert!(acc[c].insert(*role), "{ctx}: duplicate item");
                }
            }
        }
    }
    let mut applied = reference.clone();
    for c in 0..len {
        let cur = &reference.chars[c];
        let (er, ea): (BTreeSet<Role>, BTreeSet<Role>) = if d[c] || !in_scope[c] {
            Default::default()
        } else {
            (
                cur.difference(&want[c]).copied().collect(),
                want[c].difference(cur).copied().collect(),
            )
        };
        assert_eq!(rem[c], er, "{ctx}: remove at {c}");
        assert_eq!(add[c], ea, "{ctx}: add at {c}");
        for r in &rem[c] {
            applied.chars[c].remove(r);
        }
        applied.chars[c].extend(add[c].iter().copied());
        if d[c] || !in_scope[c] {
            assert_eq!(&applied.chars[c], cur, "{ctx}: position {c} changed");
        } else {
            assert_eq!(applied.chars[c], want[c], "{ctx}: position {c}");
        }
    }
}

fn record_both(
    m: &mut AppliedModel,
    reference: &mut RefBuf<Role>,
    removed: &[(CharRange, Role)],
    added: &[(CharRange, Role)],
) {
    m.record(removed, added);
    for (r, role) in removed {
        if r.start < r.end {
            reference.remove(r, role);
        }
    }
    for (r, role) in added {
        if r.start < r.end {
            reference.add(r, role);
        }
    }
}

/// Splits a patch into slices at random cut points; each slice keeps its
/// removals and additions together.
fn slices(rng: &mut Rng, p: &BlockPatch) -> Vec<BlockPatch> {
    let mut cuts: Vec<usize> = (0..rng.below(3))
        .map(|_| rng.between(p.region.start, p.region.end))
        .collect();
    cuts.push(p.region.start);
    cuts.push(p.region.end);
    cuts.sort_unstable();
    cuts.dedup();
    let clip = |items: &[(CharRange, Role)], s: usize, e: usize| -> Vec<(CharRange, Role)> {
        items
            .iter()
            .filter_map(|(r, role)| {
                let (a, b) = (r.start.max(s), r.end.min(e));
                (a < b).then_some((a..b, *role))
            })
            .collect()
    };
    let mut out: Vec<BlockPatch> = cuts
        .windows(2)
        .map(|w| BlockPatch {
            region: w[0]..w[1],
            remove: clip(&p.remove, w[0], w[1]),
            add: clip(&p.add, w[0], w[1]),
        })
        .collect();
    if rng.chance(1, 3) {
        out.reverse();
    }
    out
}

fn assert_same(m: &AppliedModel, reference: &RefBuf<Role>, ctx: &str) {
    assert_eq!(m.coverage(), reference.intervals(), "{ctx}");
}

/// The regions `diff_blocks` cuts a block document into: its non-empty
/// storage blocks (key hash, or `NO_HASH`) and the gaps between all its
/// storage blocks, covering `0..end`.
fn block_regions_in(
    bd: &BlockDoc,
    end: usize,
    window: Option<&CharRange>,
) -> Vec<(CharRange, bool, u64)> {
    let mut out = Vec::new();
    let mut c = 0;
    for i in 0..bd.storage_block_count() {
        let (s, e, h) = bd.storage(i);
        if s > c {
            out.push((c..s, false, 0));
        }
        if s < e {
            out.push((s..e, true, h));
        }
        c = c.max(e);
    }
    if end.max(c) > c {
        out.push((c..end.max(c), false, 0));
    }
    out.retain(|(r, _, _)| window.is_none_or(|w| r.start < w.end && r.end > w.start));
    out
}

/// What the diff reads: a flat document, or the same document block-relative.
enum Target {
    Flat(Box<Document>),
    Blocks(Box<BlockDoc>),
}

impl Target {
    fn doc(&self) -> Document {
        match self {
            Target::Flat(d) => (**d).clone(),
            Target::Blocks(b) => b.to_document(),
        }
    }

    fn diff(
        &self,
        m: &AppliedModel,
        dirty: &[CharRange],
        w: Option<&CharRange>,
    ) -> Vec<BlockPatch> {
        match (self, w) {
            (Target::Flat(d), Some(w)) => m.diff_in(d, dirty, w),
            (Target::Flat(d), None) => m.diff(d, dirty),
            (Target::Blocks(b), Some(w)) => m.diff_blocks_in(b, dirty, w),
            (Target::Blocks(b), None) => m.diff_blocks(b, dirty),
        }
    }

    fn regions(&self, end: usize, w: Option<&CharRange>) -> Vec<(CharRange, bool, u64)> {
        match self {
            Target::Flat(d) => regions_in(d, end, w),
            Target::Blocks(b) => block_regions_in(b, end, w),
        }
    }

    fn uncacheable(&self, dirty: &[CharRange], end: usize, w: Option<&CharRange>) -> usize {
        match self {
            Target::Flat(d) => uncacheable_regions(d, dirty, end, w),
            Target::Blocks(b) => block_regions_in(b, end, w)
                .iter()
                .filter(|(r, is_block, h)| {
                    (*is_block && *h == BlockSpan::NO_HASH)
                        || dirty
                            .iter()
                            .any(|d| d.start < r.end && d.end > r.start && !d.is_empty())
                })
                .count(),
        }
    }
}

fn run_sequence_on(seed: u64, steps: usize, max_len: usize, trace: bool, blocks: bool) {
    let mut rng = Rng::new(seed);
    let mut m = match seed % 5 {
        0 => AppliedModel::new(),
        k => AppliedModel::with_chunk_cap([2, 3, 4, 8][k as usize - 1]),
    };
    let mut len = rng.below(max_len / 2 + 1);
    let mut reference = RefBuf::<Role>::new(len);
    let mut parser = Parser::new();
    // The last parse and the edits made since, for "mapped" diffs.
    let mut last: Option<(Document, Vec<Edit>)> = None;
    for step in 0..steps {
        let ctx = format!("seed {seed} step {step}");
        match rng.below(10) {
            // Edits.
            0..=3 => {
                let mut e = rng.edit(len);
                if len > max_len {
                    e.inserted = 0;
                }
                m.on_edit(&e);
                if trace {
                    eprintln!("{ctx} EDIT {e:?}");
                }
                reference.edit(&e);
                parser.on_edit(&e);
                if let Some((_, edits)) = &mut last {
                    edits.push(e);
                }
                len = reference.len();
            }
            // Tag changes made behind the diff's back.
            4 => {
                let mk = |rng: &mut Rng| -> Vec<(CharRange, Role)> {
                    (0..rng.below(3))
                        .map(|_| (rng.range(len, 12, true), *rng.pick(&ROLES)))
                        .collect()
                };
                let (r, a) = (mk(&mut rng), mk(&mut rng));
                if trace {
                    eprintln!("{ctx} RECORD -{r:?} +{a:?}");
                }
                record_both(&mut m, &mut reference, &r, &a);
                if rng.chance(1, 40) {
                    m.clear();
                    reference = RefBuf::new(len);
                }
            }
            // Diff and (maybe) apply.
            _ => {
                let (target, mut dirty) = match (&last, rng.below(3)) {
                    (Some((d, edits)), 0) if blocks => {
                        let mut b = BlockDoc::from_document(d.clone());
                        let dirty = b.map_through(edits);
                        (Target::Blocks(Box::new(b)), dirty)
                    }
                    (Some((d, edits)), 0) => {
                        let mut d = d.clone();
                        let dirty = d.map_through(edits);
                        (Target::Flat(Box::new(d)), dirty)
                    }
                    _ => {
                        let d = parser.parse(&mut rng, len);
                        last = Some((d.clone(), Vec::new()));
                        if blocks {
                            (
                                Target::Blocks(Box::new(BlockDoc::from_document(d))),
                                Vec::new(),
                            )
                        } else {
                            (Target::Flat(Box::new(d)), Vec::new())
                        }
                    }
                };
                let doc = target.doc();
                if rng.chance(1, 4) {
                    dirty.push(rng.range(len, 10, true));
                }
                let window = (len > 0 && rng.chance(1, 4)).then(|| rng.range(len, len, false));
                let before = m.coverage();
                let end_before = before.iter().map(|c| c.0.end).max().unwrap_or(0);
                let scope: Vec<CharRange> = target
                    .regions(doc.char_len.max(end_before), window.as_ref())
                    .into_iter()
                    .map(|r| r.0)
                    .collect();
                let patches = target.diff(&m, &dirty, window.as_ref());
                if trace {
                    eprintln!(
                        "{ctx} DIFF len={len}\n  model={before:?}\n  doc.spans={:?}\n  doc.blocks={:?}\n  dirty={dirty:?}\n  patches={patches:?}",
                        doc.spans
                            .iter()
                            .map(|s| (s.range.clone(), s.role))
                            .collect::<Vec<_>>(),
                        doc.blocks
                    );
                }
                assert_eq!(m.coverage(), before, "{ctx}: diff changed coverage");
                check_patches(
                    &reference,
                    &doc,
                    &normalize_ranges(dirty.clone()),
                    &scope,
                    &patches,
                    &ctx,
                );
                match rng.below(8) {
                    0 => {}
                    1 => {
                        // The user types before the queued slices run: the view
                        // maps them through the edit, drops what it cuts, applies
                        // the rest.
                        let e = rng.edit(len);
                        if trace {
                            eprintln!("{ctx} EDIT before applying {e:?}");
                        }
                        m.on_edit(&e);
                        reference.edit(&e);
                        parser.on_edit(&e);
                        if let Some((_, edits)) = &mut last {
                            edits.push(e);
                        }
                        len = reference.len();
                        let map = |items: &[(CharRange, Role)]| -> Vec<(CharRange, Role)> {
                            items
                                .iter()
                                .filter_map(|(r, role)| {
                                    crate::edit::map_range(r, &e, GTK_GRAVITY).map(|r| (r, *role))
                                })
                                .collect()
                        };
                        for p in &patches {
                            record_both(&mut m, &mut reference, &map(&p.remove), &map(&p.add));
                        }
                    }
                    2 => {
                        for p in &patches {
                            if rng.chance(1, 2) {
                                record_both(&mut m, &mut reference, &p.remove, &p.add);
                            }
                        }
                    }
                    k => {
                        for p in &patches {
                            if k == 3 {
                                for s in slices(&mut rng, p) {
                                    record_both(&mut m, &mut reference, &s.remove, &s.add);
                                }
                            } else {
                                record_both(&mut m, &mut reference, &p.remove, &p.add);
                            }
                        }
                        assert_same(&m, &reference, &ctx);
                        // Everything applied: a second diff has nothing to do and
                        // skips every region the cache can describe.
                        let again = target.diff(&m, &dirty, window.as_ref());
                        assert!(again.is_empty(), "{ctx}: second diff {again:?}");
                        let n = normalize_ranges(dirty.clone());
                        let model_end = m.coverage().iter().map(|c| c.0.end).max().unwrap_or(0);
                        assert_eq!(
                            exact_regions(&m),
                            target.uncacheable(&n, doc.char_len.max(model_end), window.as_ref()),
                            "{ctx}: cache missed"
                        );
                    }
                }
            }
        }
        assert_same(&m, &reference, &ctx);
        if rng.chance(1, 4) {
            let role = *rng.pick(&ROLES);
            let r = rng.range(len, len, true);
            let want: Vec<CharRange> = crate::testkit::runs(
                &(r.clone())
                    .filter(|&c| reference.chars[c].contains(&role))
                    .collect::<Vec<_>>(),
            );
            assert_eq!(m.coverage_in(role, &r), want, "{ctx}: coverage_in");
        }
    }
}

fn run_parallel(seeds: std::ops::Range<u64>, steps: usize, max_len: usize) {
    run_parallel_on(seeds, steps, max_len, false);
}

fn run_parallel_on(seeds: std::ops::Range<u64>, steps: usize, max_len: usize, blocks: bool) {
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16) as u64;
    std::thread::scope(|s| {
        for t in 0..threads {
            let seeds = seeds.clone();
            s.spawn(move || {
                for seed in seeds.filter(|x| x % threads == t) {
                    run_sequence_on(seed, steps, max_len, false, blocks);
                }
            });
        }
    });
}

/// Replays one seed of `random_sequences_match_the_reference` with a trace:
/// `SEED=123 cargo test -p lmte-model --lib debug_one_seed -- --ignored --nocapture`.
#[test]
#[ignore]
fn debug_one_seed() {
    let seed: u64 = std::env::var("SEED").map_or(0, |s| s.parse().expect("SEED"));
    run_sequence_on(seed, 30, 120, true, std::env::var_os("BLOCKS").is_some());
}

#[test]
fn random_sequences_match_the_reference() {
    // 12,000 seeded sequences of edits, stray records, diffs and applications.
    run_parallel(0..12_000, 30, 120);
}

#[test]
fn random_long_sequences_on_larger_buffers() {
    run_parallel(1_000_000..1_000_064, 150, 1_500);
}

/// The same sequences through the block-relative document: `diff_blocks`
/// and `diff_blocks_in` give exactly the minimal patches, and the cache skips
/// every region it can describe.
#[test]
fn block_documents_match_the_reference() {
    run_parallel_on(0..12_000, 30, 120, true);
    run_parallel_on(1_000_000..1_000_064, 150, 1_500, true);
}

/// Thousands of intervals of one role with the default chunk size, against a
/// per-character reference, through random edits and records.
#[test]
fn many_intervals_with_the_default_chunk_size() {
    for seed in 0..4 {
        let mut rng = Rng::new(500 + seed);
        let len = 20_000;
        let mut reference = RefBuf::<Role>::new(len);
        let mut items = Vec::new();
        let mut c = 0;
        while c < len - 10 {
            let s = c + rng.between(1, 4);
            let e = s + rng.between(1, 4);
            items.push((s..e, Role::Hidden));
            c = e;
        }
        let mut m = AppliedModel::new();
        record_both(&mut m, &mut reference, &[], &items);
        assert!(m.roles[&Role::Hidden].chunks.len() > 10);
        assert_same(&m, &reference, "initial");
        for step in 0..3_000 {
            let n = reference.len();
            if rng.chance(1, 3) {
                let r = (0..rng.below(6))
                    .map(|_| (rng.range(n, 300, true), Role::Hidden))
                    .collect::<Vec<_>>();
                let a = (0..rng.below(6))
                    .map(|_| (rng.range(n, 300, true), Role::Hidden))
                    .collect::<Vec<_>>();
                record_both(&mut m, &mut reference, &r, &a);
            } else {
                let mut e = rng.edit(n);
                if rng.chance(1, 50) {
                    e.removed = rng.below(n - e.offset + 1);
                }
                m.on_edit(&e);
                reference.edit(&e);
            }
            if step % 100 == 0 {
                assert_same(&m, &reference, &format!("seed {seed} step {step}"));
                // Chunks hold sorted, non-touching intervals and never fragment badly.
                let Some(set) = m.roles.get(&Role::Hidden) else {
                    continue;
                };
                let total: usize = set.chunks.iter().map(|c| c.ivs.len()).sum();
                assert!(
                    set.chunks.len() <= total / 16 + 4,
                    "{} chunks for {total}",
                    set.chunks.len()
                );
            }
        }
        assert_same(&m, &reference, "final");
    }
}

// ----- region cache: batched edits ------------------------------------------

/// The cache's edit rule applied one edit at a time (the reference).
fn eager_on_edit(segs: &mut Vec<Seg>, e: &Edit) {
    let (a, k, n) = (e.offset, e.removed, e.inserted);
    if k == 0 && n == 0 {
        return;
    }
    let b = a.saturating_add(k);
    let d = Delta::new(n, k);
    let from = segs.partition_point(|g| g.end <= a);
    let mut w = from;
    for i in from..segs.len() {
        let g = segs[i];
        let before = if k == 0 { a <= g.start } else { b <= g.start };
        if before {
            segs[w] = Seg {
                start: d.apply(g.start),
                end: d.apply(g.end),
                info: g.info,
            };
            w += 1;
        }
    }
    segs.truncate(w);
}

/// Random edits over a buffer of `len` characters: ascending (Replace All),
/// descending (its undo) or unordered, chosen by `kind`.
fn batch(rng: &mut Rng, len: usize, kind: usize, count: usize) -> Vec<Edit> {
    let mut out = Vec::new();
    let mut len = len;
    let (mut pos, mut bound) = (0, len);
    for _ in 0..count {
        let e = match kind {
            0 if pos <= len => {
                let offset = if rng.chance(1, 3) {
                    pos
                } else {
                    rng.between(pos, len)
                };
                let removed = rng.below((len - offset).min(6) + 1);
                Edit {
                    offset,
                    removed,
                    inserted: rng.below(5),
                }
            }
            1 => {
                let end = if rng.chance(1, 3) {
                    bound
                } else {
                    rng.below(bound + 1)
                };
                let removed = rng.below(end.min(6) + 1);
                Edit {
                    offset: end - removed,
                    removed,
                    inserted: rng.below(5),
                }
            }
            _ => rng.edit(len),
        };
        len = len - e.removed + e.inserted;
        pos = e.offset + e.inserted;
        bound = e.offset;
        out.push(e);
    }
    out
}

#[test]
fn batched_cache_edits_equal_one_at_a_time() {
    let mut rng = Rng::new(31);
    for iter in 0..3_000 {
        let len = rng.between(1, 200);
        // Random disjoint, non-empty regions, as diffs leave them.
        let mut segs = Vec::new();
        let mut at = rng.below(4);
        while at < len {
            let end = (at + rng.between(1, 12)).min(len);
            if rng.chance(3, 4) {
                segs.push(Seg {
                    start: at,
                    end,
                    info: segs.len(),
                });
            }
            at = end + rng.below(3);
        }
        let kind = iter % 3;
        let count = rng.between(1, 40);
        let edits = batch(&mut rng, len, kind, count);
        let mut want = segs.clone();
        for e in &edits {
            eager_on_edit(&mut want, e);
        }
        let mut cache = Cache {
            segs: segs.clone(),
            ..Cache::default()
        };
        for e in &edits {
            if e.removed > 0 || e.inserted > 0 {
                cache.on_edit(e);
            }
        }
        cache.settle_before(cache.segs.len());
        // Forgotten regions keep a place until a diff replaces them.
        let got: Vec<_> = cache
            .segs
            .iter()
            .filter(|g| g.info != DEAD)
            .map(|g| (g.start, g.end, g.info))
            .collect();
        assert!(cache.segs.windows(2).all(|w| w[0].end <= w[1].start));
        let want: Vec<_> = want.iter().map(|g| (g.start, g.end, g.info)).collect();
        assert_eq!(
            got, want,
            "iteration {iter} kind {kind}: {segs:?} {edits:?}"
        );
    }
}

/// A Replace All's worth of edits costs one pass over the regions, not one
/// pass per edit: with 20,000 regions and 20,000 edits the eager rule makes
/// 4e8 region moves.
#[test]
fn many_edits_between_diffs_stay_cheap() {
    let n = 20_000;
    let segs: Vec<Seg> = (0..n)
        .map(|i| Seg {
            start: i * 10,
            end: i * 10 + 8,
            info: i,
        })
        .collect();
    // Replace every region's 9th character (outside the regions) by two.
    let mut edits = Vec::new();
    for i in 0..n {
        let at = i * 11 + 8;
        edits.push(Edit::delete(at, 1));
        edits.push(Edit::insert(at, 2));
    }
    let mut cache = Cache {
        segs,
        ..Cache::default()
    };
    let t = std::time::Instant::now();
    for e in &edits {
        cache.on_edit(e);
    }
    cache.settle_before(cache.segs.len());
    let took = t.elapsed();
    assert_eq!(cache.segs.len(), n);
    assert_eq!((cache.segs[1].start, cache.segs[1].end), (11, 19));
    let bound = if cfg!(debug_assertions) { 2_000 } else { 100 };
    assert!(took.as_millis() < bound, "{took:?}");
}

// ----- windowed plan ----------------------------------------------------------

#[test]
fn window_plan_equals_the_whole_plan_cut_to_the_window() {
    let mut rng = Rng::new(41);
    let mut local = 0;
    for iter in 0..20_000 {
        let len = rng.below(80);
        // Ordered blocks with gaps, adjacent blocks and empty blocks.
        let mut blocks = Vec::new();
        let mut c = rng.below(3);
        while c < len && blocks.len() < 12 {
            let l = if rng.chance(1, 8) {
                0
            } else {
                rng.between(1, 10)
            };
            let e = (c + l).min(len);
            blocks.push(BlockSpan {
                range: c..e,
                hash: if rng.chance(1, 6) {
                    BlockSpan::NO_HASH
                } else {
                    rng.below(1000) as u64 + 1
                },
            });
            c = e + rng.below(3);
        }
        if rng.chance(1, 30) && blocks.len() > 1 {
            // Overlapping blocks: only the whole plan handles them.
            blocks[1].range.start = blocks[0].range.start;
        }
        let mut spans: Vec<Span> = (0..rng.below(14))
            .map(|_| {
                let long = rng.chance(1, 5);
                let empty = rng.chance(1, 8);
                let r = rng.range(len + 3, if long { 40 } else { 6 }, empty);
                span(r, *rng.pick(&ROLES))
            })
            .collect();
        spans.sort_by_key(|s| (s.range.start, s.range.end));
        if rng.chance(1, 30) && spans.len() > 1 {
            let last = spans.len() - 1;
            spans.swap(0, last);
        }
        let min_end = len + rng.below(4);
        let w = rng.range(len + 6, len + 6, false);
        if w.is_empty() {
            continue;
        }
        let full = Plan::new(&blocks, &spans, min_end);
        let Some(win) = Plan::window(&blocks, &spans, min_end, &w) else {
            let sorted = spans.is_sorted_by_key(|s| s.range.start);
            let ordered = blocks
                .windows(2)
                .all(|p| p[0].range.end <= p[1].range.start);
            assert!(
                !sorted || !ordered,
                "iteration {iter}: refused a plain document"
            );
            continue;
        };
        local += 1;
        let cut = |p: &Plan| -> Vec<(usize, usize, Option<Key>)> {
            p.regions
                .iter()
                .filter(|r| r.end > w.start && r.start < w.end)
                .map(|r| (r.start, r.end, r.key))
                .collect()
        };
        let want = cut(&full);
        assert_eq!(
            cut(&win),
            want,
            "iteration {iter}: {w:?} {blocks:?} {spans:?}"
        );
        // Crossers: those of the whole plan that start in the window's regions
        // or reach into them from before.
        if let (Some(&(r0, _, _)), Some(&(_, last, _))) = (want.first(), want.last()) {
            let want_x: Vec<usize> = full
                .crossers
                .iter()
                .copied()
                .filter(|&i| {
                    let r = &spans[i].range;
                    (r.start < r0 && r.end > r0) || (r0 <= r.start && r.start < last)
                })
                .collect();
            let got_x: Vec<usize> = win
                .crossers
                .iter()
                .copied()
                .filter(|&i| spans[i].range.start < last)
                .collect();
            assert_eq!(
                got_x, want_x,
                "iteration {iter}: {w:?} {blocks:?} {spans:?}"
            );
        }
    }
    assert!(local > 10_000, "{local}");
}
