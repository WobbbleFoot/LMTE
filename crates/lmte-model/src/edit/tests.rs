use super::*;
use crate::testkit::{RefBuf, Rng, covered, runs};
use crate::{
    Align, CodeBlockSpan, Decoration, DecorationKind, LinkKind, LinkSpan, RevealGroup, Role, Span,
    TableRowSpan, TableSpan, TaskSpan,
};

const G: Gravity = GTK_GRAVITY;

fn ed(offset: usize, removed: usize, inserted: usize) -> Edit {
    Edit {
        offset,
        removed,
        inserted,
    }
}

#[test]
fn gtk_boundary_insertions_do_not_extend() {
    let r = 3..7;
    assert_eq!(map_range(&r, &Edit::insert(3, 1), G), Some(4..8));
    assert_eq!(map_range(&r, &Edit::insert(5, 1), G), Some(3..8));
    assert_eq!(map_range(&r, &Edit::insert(7, 1), G), Some(3..7));
    assert_eq!(map_range(&r, &Edit::insert(9, 1), G), Some(3..7));
    assert_eq!(map_range(&r, &Edit::insert(0, 2), G), Some(5..9));
}

#[test]
fn deletions() {
    let r = 3..7;
    assert_eq!(map_range(&r, &Edit::delete(0, 3), G), Some(0..4));
    assert_eq!(map_range(&r, &Edit::delete(4, 2), G), Some(3..5));
    assert_eq!(map_range(&r, &Edit::delete(7, 2), G), Some(3..7));
    assert_eq!(map_range(&r, &Edit::delete(3, 1), G), Some(3..6));
    assert_eq!(map_range(&r, &Edit::delete(6, 1), G), Some(3..6));
    assert_eq!(map_range(&r, &Edit::delete(2, 2), G), None);
    assert_eq!(map_range(&r, &Edit::delete(6, 3), G), None);
    assert_eq!(map_range(&r, &Edit::delete(3, 4), G), None);
    assert_eq!(map_range(&r, &Edit::delete(1, 9), G), None);
}

#[test]
fn replace_edits_delete_then_insert() {
    let r = 3..7;
    // Replacing the first character: the new one lands at the start boundary.
    assert_eq!(map_range(&r, &ed(3, 1, 1), G), Some(4..7));
    // Replacing the last character: the new one lands at the end boundary.
    assert_eq!(map_range(&r, &ed(6, 1, 1), G), Some(3..6));
    // Replacing inside: shrink, then grow.
    assert_eq!(map_range(&r, &ed(4, 2, 3), G), Some(3..8));
    // Replacing the whole range cuts it, whatever is inserted.
    assert_eq!(map_range(&r, &ed(3, 4, 2), G), None);
    assert_eq!(map_range(&r, &ed(3, 4, 0), G), None);
    // Replacing text that ends at the start shifts it.
    assert_eq!(map_range(&r, &ed(2, 1, 5), G), Some(7..11));
    assert_eq!(map_range(&r, &ed(0, 3, 1), G), Some(1..5));
    // Replacing text that starts at the end leaves it.
    assert_eq!(map_range(&r, &ed(7, 2, 1), G), Some(3..7));
    // Overlapping a boundary still cuts.
    assert_eq!(map_range(&r, &ed(2, 2, 2), G), None);
    assert_eq!(map_range(&r, &ed(6, 2, 2), G), None);
    // A no-op edit.
    assert_eq!(map_range(&r, &ed(5, 0, 0), G), Some(3..7));
}

#[test]
fn shrink_never_cuts() {
    let r = 3..7;
    assert_eq!(map_range_shrink(&r, &Edit::delete(1, 3), G), 1..4);
    assert_eq!(map_range_shrink(&r, &Edit::delete(5, 4), G), 3..5);
    assert!(map_range_shrink(&r, &Edit::delete(2, 6), G).is_empty());
    assert_eq!(map_range_shrink(&r, &ed(1, 3, 2), G), 3..6);
    assert_eq!(map_range_shrink(&r, &ed(5, 4, 2), G), 3..5);
}

#[test]
fn empty_ranges_are_points() {
    let r = 5..5;
    assert_eq!(map_range(&r, &Edit::insert(5, 2), G), Some(7..7));
    assert_eq!(map_range(&r, &Edit::insert(4, 2), G), Some(7..7));
    assert_eq!(map_range(&r, &Edit::insert(6, 2), G), Some(5..5));
    assert_eq!(map_range(&r, &Edit::delete(4, 2), G), None);
    assert_eq!(map_range(&r, &Edit::delete(5, 2), G), Some(5..5));
    assert_eq!(map_range(&r, &Edit::delete(3, 2), G), Some(3..3));
    assert_eq!(map_range(&r, &ed(5, 2, 1), G), Some(6..6));
}

#[test]
fn other_gravities() {
    let both = Gravity {
        start_extends: true,
        end_extends: true,
    };
    assert_eq!(map_range(&(3..7), &Edit::insert(3, 2), both), Some(3..9));
    assert_eq!(map_range(&(3..7), &Edit::insert(7, 2), both), Some(3..9));
    assert_eq!(map_range(&(3..7), &ed(3, 1, 2), both), Some(3..8));
    let end_only = Gravity {
        start_extends: false,
        end_extends: true,
    };
    assert_eq!(
        map_range(&(3..7), &Edit::insert(3, 2), end_only),
        Some(5..9)
    );
    assert_eq!(
        map_range(&(3..7), &Edit::insert(7, 2), end_only),
        Some(3..9)
    );
}

#[test]
fn edit_log_since_and_prune() {
    let mut log = EditLog::new();
    let snap = log.seq();
    log.push(Edit::insert(0, 1));
    log.push(Edit::insert(1, 1));
    assert_eq!(log.since(snap).len(), 2);
    assert_eq!(log.since(snap + 1), vec![Edit::insert(1, 1)]);
    assert!(log.since(snap + 2).is_empty());
    log.prune_before(snap + 1);
    assert_eq!(log.len(), 1);
    assert_eq!(log.since(snap), vec![Edit::insert(1, 1)]);
    log.prune_before(snap + 5);
    assert!(log.is_empty());
    assert_eq!(log.push(Edit::delete(0, 1)), snap + 2);
}

#[test]
fn offsets_through_edits() {
    assert_eq!(map_offset(5, &Edit::insert(5, 2)), Some(7));
    assert_eq!(map_offset(5, &Edit::insert(6, 2)), Some(5));
    assert_eq!(map_offset(5, &Edit::delete(5, 1)), None);
    assert_eq!(map_offset(5, &Edit::delete(2, 2)), Some(3));
    assert_eq!(map_offset(5, &Edit::delete(2, 3)), Some(2));
    assert_eq!(map_offset(5, &ed(5, 1, 3)), None);
    assert_eq!(map_offset(5, &ed(3, 2, 4)), Some(7));
    assert_eq!(map_offset(5, &ed(6, 2, 4)), Some(5));
    assert_eq!(
        map_offset_through(5, &[Edit::insert(0, 1), Edit::delete(0, 2)]),
        Some(4)
    );
    assert_eq!(
        map_offset_through(5, &[Edit::insert(0, 1), Edit::delete(6, 1)]),
        None
    );
}

/// Single-range reference: tag the range, run the edit through the
/// per-character model, and compare with the cut rule and the mapped range.
#[test]
fn map_range_matches_per_character_reference() {
    let mut rng = Rng::new(1);
    for _ in 0..20_000 {
        let len = rng.between(1, 16);
        let r = rng.range(len, len, false);
        let e = rng.edit(len);
        let mut buf = RefBuf::<u8>::new(len);
        buf.add(&r, &0);
        buf.edit(&e);
        let pos = buf.positions(&0);
        let (a, b) = (e.offset, e.offset + e.removed);
        let inside = |x: usize| a < x && x < b;
        let cut =
            e.removed > 0 && (inside(r.start) || inside(r.end) || (a <= r.start && r.end <= b));
        let got = map_range(&r, &e, G);
        let shrink = map_range_shrink(&r, &e, G);
        let want_shrink = runs(&pos);
        assert!(want_shrink.len() <= 1, "{r:?} {e:?}");
        match want_shrink.first() {
            Some(w) => assert_eq!(&shrink, w, "{r:?} {e:?}"),
            None => assert!(shrink.is_empty(), "{r:?} {e:?}"),
        }
        if cut {
            assert_eq!(got, None, "{r:?} {e:?}");
        } else {
            assert_eq!(got, Some(shrink.clone()), "{r:?} {e:?}");
            assert!(!shrink.is_empty());
        }
        // edits_touch: some character deleted, or text inserted inside.
        let deleted_some = e.removed > 0 && a < r.end && b > r.start;
        let inserted_inside = pos.len() + (r.end.min(b).saturating_sub(r.start.max(a))) > r.len();
        assert_eq!(
            edits_touch(&r, &[e], G),
            deleted_some || inserted_inside,
            "{r:?} {e:?}"
        );
    }
}

#[test]
fn mapper_fast_paths_agree_with_the_slow_path() {
    let mut rng = Rng::new(2);
    for _ in 0..3_000 {
        let mut len = rng.below(60);
        let mut edits = Vec::new();
        for _ in 0..rng.between(1, 5) {
            let e = rng.edit(len);
            len = len - e.removed + e.inserted;
            edits.push(e);
        }
        let m = Mapper::new(&edits);
        let start_len = edits
            .iter()
            .rev()
            .fold(len, |l, e| l + e.removed - e.inserted);
        for _ in 0..20 {
            let r = rng.range(start_len, start_len, true);
            assert_eq!(
                m.range(&r),
                map_range_through(&r, &edits, G),
                "{r:?} {edits:?}"
            );
            assert_eq!(m.shrink(&r), map_range_shrink_through(&r, &edits, G));
            assert_eq!(m.touched(&r), edits_touch(&r, &edits, G), "{r:?} {edits:?}");
            assert_eq!(m.point(r.start), map_offset_through(r.start, &edits));
        }
    }
}

/// Edit lists the way Replace All (ascending), its undo (descending) and a
/// mix of both make them, over a buffer of `len` characters. Returns the
/// edits and the final length.
fn patterned_edits(rng: &mut Rng, len: usize, kind: usize, count: usize) -> (Vec<Edit>, usize) {
    let mut edits = Vec::new();
    let mut len = len;
    let mut segment = kind;
    let mut left = count;
    while left > 0 {
        let n = if kind == 2 {
            rng.between(1, left.min(8))
        } else {
            left
        };
        if kind == 2 {
            segment = rng.below(3);
        }
        match segment {
            0 => {
                // Ascending: each edit at or after the end of the last insertion.
                let mut pos = 0;
                for _ in 0..n {
                    let offset = if rng.chance(1, 3) {
                        pos
                    } else {
                        rng.between(pos, len)
                    };
                    let removed = rng.below((len - offset).min(5) + 1);
                    let inserted = if rng.chance(1, 3) { 0 } else { rng.below(5) };
                    edits.push(ed(offset, removed, inserted));
                    // Sometimes Replace All's shape: the deletion, then the insertion.
                    len = len - removed + inserted;
                    pos = offset + inserted;
                    if pos > len {
                        break;
                    }
                }
            }
            1 => {
                // Descending: each edit ends at or before the last one's offset.
                let mut bound = len;
                for _ in 0..n {
                    let end = if rng.chance(1, 3) {
                        bound
                    } else {
                        rng.below(bound + 1)
                    };
                    let removed = rng.below(end.min(5) + 1);
                    let offset = end - removed;
                    let inserted = if rng.chance(1, 3) { 0 } else { rng.below(5) };
                    edits.push(ed(offset, removed, inserted));
                    len = len - removed + inserted;
                    bound = offset;
                }
            }
            _ => {
                for _ in 0..n {
                    let e = rng.edit(len);
                    len = len - e.removed + e.inserted;
                    edits.push(e);
                }
            }
        }
        left -= n.min(left);
    }
    (edits, len)
}

#[test]
fn ordered_edit_lists_form_one_run() {
    let mut rng = Rng::new(21);
    for kind in 0..2 {
        for _ in 0..200 {
            let (edits, _) = patterned_edits(&mut rng, 80, kind, 40);
            assert_eq!(split_runs(&edits).len(), 1, "kind {kind}: {edits:?}");
        }
    }
    // Replace All of "ab" by "XYZ" in "ab ab ab", and its undo.
    let replace = [
        ed(0, 2, 0),
        ed(0, 0, 3),
        ed(4, 2, 0),
        ed(4, 0, 3),
        ed(8, 2, 0),
        ed(8, 0, 3),
    ];
    assert_eq!(split_runs(&replace).len(), 1);
    let undo: Vec<Edit> = replace
        .iter()
        .rev()
        .map(|e| ed(e.offset, e.inserted, e.removed))
        .collect();
    assert_eq!(split_runs(&undo).len(), 1);
    let runs = split_runs(&undo);
    assert!(!runs[0].ascending);
}

#[test]
fn edit_map_matches_the_sequential_functions_on_long_lists() {
    let mut rng = Rng::new(22);
    for iter in 0..1_500 {
        let start_len = rng.below(120);
        let kind = iter % 3;
        let count = rng.between(1, 60);
        let (edits, _) = patterned_edits(&mut rng, start_len, kind, count);
        let m = EditMap::new(&edits);
        let mut probes: Vec<CharRange> = (0..30)
            .map(|_| rng.range(start_len, start_len.min(12), true))
            .collect();
        // Ranges and points at every edit boundary, in input coordinates.
        for run in split_runs(&edits) {
            for (&a, &b) in run.starts.iter().zip(&run.ends) {
                for x in [a.saturating_sub(1), a, b, b + 1] {
                    let x = x.min(start_len);
                    probes.push(x..x);
                    probes.push(x..(x + 1).min(start_len));
                    probes.push(x.saturating_sub(2)..x);
                }
            }
        }
        for r in probes {
            let ctx = || format!("iteration {iter} kind {kind} {r:?} {edits:?}");
            assert_eq!(m.range(&r), map_range_through(&r, &edits, G), "{}", ctx());
            assert_eq!(
                m.shrink(&r),
                map_range_shrink_through(&r, &edits, G),
                "{}",
                ctx()
            );
            assert_eq!(m.touched(&r), edits_touch(&r, &edits, G), "{}", ctx());
            assert_eq!(
                m.point(r.start),
                map_offset_through(r.start, &edits),
                "{}",
                ctx()
            );
        }
        let want: Vec<CharRange> = edits
            .iter()
            .enumerate()
            .filter(|(_, e)| e.inserted > 0)
            .map(|(i, e)| {
                map_range_shrink_through(&(e.offset..e.offset + e.inserted), &edits[i + 1..], G)
            })
            .collect();
        assert_eq!(m.inserted(), want, "iteration {iter} {edits:?}");
    }
}

#[test]
fn map_document_matches_the_reference_on_long_ordered_lists() {
    let mut rng = Rng::new(23);
    for iter in 0..600 {
        let len = rng.below(90);
        let doc = random_doc(&mut rng, len);
        let count = rng.between(2, 30);
        let (edits, _) = patterned_edits(&mut rng, len, iter % 3, count);
        let (mut want, want_dirty) = expected_mapping(&doc, &edits);
        let mut got = doc.clone();
        let dirty = got.map_through(&edits);
        assert_eq!(got.groups.len(), want.groups.len());
        for (g, w) in got.groups.iter().zip(&mut want.groups) {
            if w.trigger.is_empty() {
                assert!(g.trigger.is_empty(), "iteration {iter}: {g:?}");
                w.trigger = g.trigger.clone();
            }
        }
        assert_eq!(got, want, "iteration {iter}, edits {edits:?}");
        assert_eq!(dirty, want_dirty, "iteration {iter}, edits {edits:?}");
        check_coverage_outside_dirty(&doc, &got, &edits, &dirty);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tag {
    Span(usize),
    Group(usize),
    Deco(usize),
    LinkText(usize),
    LinkFull(usize),
    Task(usize),
    Code(usize),
    Table(usize),
    Row(usize, usize),
    Cell(usize, usize, usize),
    Pipe(usize, usize, usize),
    Block(usize),
    Front,
    Inserted,
}

fn random_doc(rng: &mut Rng, len: usize) -> Document {
    let mut doc = Document {
        char_len: len,
        ..Document::default()
    };
    if len == 0 {
        return doc;
    }
    let roles = crate::testkit::ROLES;
    for i in 0..rng.below(10) {
        doc.spans.push(Span {
            range: rng.range(len, 12, false),
            role: *rng.pick(&roles),
            group: Some(i as u32),
        });
    }
    doc.spans.sort_by_key(|s| (s.range.start, s.range.end));
    for _ in 0..rng.below(4) {
        doc.groups.push(RevealGroup {
            trigger: rng.range(len, 12, false),
        });
    }
    for i in 0..rng.below(4) {
        doc.decorations.push(Decoration {
            kind: DecorationKind::TaskBox { task: i },
            range: rng.range(len, 6, false),
        });
    }
    for i in 0..rng.below(3) {
        let full = rng.range(len, 14, false);
        let t = rng.range(full.len(), full.len(), false);
        doc.links.push(LinkSpan {
            text: full.start + t.start..full.start + t.end,
            full,
            dest: i.to_string(),
            kind: LinkKind::Inline,
        });
    }
    if len >= 3 {
        for _ in 0..rng.below(3) {
            let s = rng.below(len - 2);
            doc.tasks.push(TaskSpan {
                bracket: s..s + 3,
                checked: rng.chance(1, 2),
            });
        }
    }
    for i in 0..rng.below(3) {
        doc.code_blocks.push(CodeBlockSpan {
            content: rng.range(len, 20, false),
            lang: Some(i.to_string()),
        });
    }
    for _ in 0..rng.below(3) {
        let range = rng.range(len, 40, false);
        let mut rows = Vec::new();
        for _ in 0..rng.below(4) {
            let l = rng.range(range.len(), 15, false);
            let line = range.start + l.start..range.start + l.end;
            let mut cells = Vec::new();
            let mut pipes = Vec::new();
            for _ in 0..rng.below(3) {
                let c = rng.range(line.len(), 5, false);
                cells.push(line.start + c.start..line.start + c.end);
                pipes.push(line.start + rng.below(line.len()));
            }
            rows.push(TableRowSpan {
                line,
                cells,
                pipes,
                header: false,
                delimiter: false,
            });
        }
        doc.tables.push(TableSpan {
            range,
            align: vec![Align::None],
            rows,
            oversized: false,
        });
    }
    for i in 0..rng.below(5) {
        doc.blocks.push(BlockSpan {
            range: rng.range(len, 20, false),
            hash: i as u64 + 1,
        });
    }
    if rng.chance(1, 3) {
        doc.frontmatter = Some(rng.range(len, 10, false));
    }
    doc
}

/// Runs `doc` through `edits` in the per-character reference and builds the
/// document and dirty ranges that `map_document` must return.
fn expected_mapping(doc: &Document, edits: &[Edit]) -> (Document, Vec<CharRange>) {
    let mut buf = RefBuf::<Tag>::new(doc.char_len);
    let mut ranges: Vec<(Tag, CharRange)> = Vec::new();
    for s in &doc.spans {
        ranges.push((Tag::Span(s.group.unwrap() as usize), s.range.clone()));
    }
    for (i, g) in doc.groups.iter().enumerate() {
        ranges.push((Tag::Group(i), g.trigger.clone()));
    }
    for (i, d) in doc.decorations.iter().enumerate() {
        ranges.push((Tag::Deco(i), d.range.clone()));
    }
    for (i, l) in doc.links.iter().enumerate() {
        ranges.push((Tag::LinkText(i), l.text.clone()));
        ranges.push((Tag::LinkFull(i), l.full.clone()));
    }
    for (i, t) in doc.tasks.iter().enumerate() {
        ranges.push((Tag::Task(i), t.bracket.clone()));
    }
    for (i, c) in doc.code_blocks.iter().enumerate() {
        ranges.push((Tag::Code(i), c.content.clone()));
    }
    for (i, t) in doc.tables.iter().enumerate() {
        ranges.push((Tag::Table(i), t.range.clone()));
        for (j, row) in t.rows.iter().enumerate() {
            ranges.push((Tag::Row(i, j), row.line.clone()));
            for (k, c) in row.cells.iter().enumerate() {
                ranges.push((Tag::Cell(i, j, k), c.clone()));
            }
            for (k, &p) in row.pipes.iter().enumerate() {
                ranges.push((Tag::Pipe(i, j, k), p..p + 1));
            }
        }
    }
    for (i, b) in doc.blocks.iter().enumerate() {
        ranges.push((Tag::Block(i), b.range.clone()));
    }
    if let Some(f) = &doc.frontmatter {
        ranges.push((Tag::Front, f.clone()));
    }
    for (t, r) in &ranges {
        buf.add(r, t);
    }

    // The cut rule and the "touched" rule, evaluated on each item's current
    // extent at each step: an edit is a deletion, then an insertion.
    let mut cut: std::collections::BTreeSet<Tag> = Default::default();
    let mut touched_set: std::collections::BTreeSet<Tag> = Default::default();
    let extent_now = |buf: &RefBuf<Tag>, t: &Tag| -> Option<(usize, usize)> {
        let pos = buf.positions(t);
        Some((*pos.first()?, *pos.last()? + 1))
    };
    for e in edits {
        let (a, b) = (e.offset, e.offset + e.removed);
        if e.removed > 0 {
            for (t, _) in &ranges {
                let Some((s, tt)) = extent_now(&buf, t) else {
                    continue;
                };
                let inside = |x: usize| a < x && x < b;
                if inside(s) || inside(tt) || (a <= s && tt <= b) {
                    cut.insert(t.clone());
                }
                if a < tt && b > s {
                    touched_set.insert(t.clone());
                }
            }
            buf.edit(&Edit::delete(a, e.removed));
        }
        if e.inserted > 0 {
            for (t, _) in &ranges {
                if let Some((s, tt)) = extent_now(&buf, t)
                    && s < a
                    && a < tt
                {
                    touched_set.insert(t.clone());
                }
            }
            buf.edit(&Edit::insert(a, e.inserted));
            buf.add(&(a..a + e.inserted), &Tag::Inserted);
        }
    }

    let extent = |t: &Tag| -> CharRange {
        let r = runs(&buf.positions(t));
        assert!(r.len() <= 1, "{t:?} not contiguous");
        r.first().cloned().unwrap_or(0..0)
    };
    let mut dirty: Vec<CharRange> = runs(&buf.positions(&Tag::Inserted));
    let drop = |t: &Tag, dirty: &mut Vec<CharRange>| {
        dirty.push(extent(t));
    };
    let touched = |t: &Tag, _orig_len: usize| -> bool { touched_set.contains(t) };

    let mut out = doc.clone();
    out.spans.clear();
    for s in &doc.spans {
        let t = Tag::Span(s.group.unwrap() as usize);
        if cut.contains(&t) {
            drop(&t, &mut dirty);
        } else {
            out.spans.push(Span {
                range: extent(&t),
                ..s.clone()
            });
        }
    }
    out.spans.sort_by_key(|s| (s.range.start, s.range.end));
    for (i, g) in out.groups.iter_mut().enumerate() {
        g.trigger = extent(&Tag::Group(i));
    }
    out.decorations.clear();
    for (i, d) in doc.decorations.iter().enumerate() {
        let t = Tag::Deco(i);
        if cut.contains(&t) {
            drop(&t, &mut dirty);
        } else {
            out.decorations.push(Decoration {
                range: extent(&t),
                ..d.clone()
            });
        }
    }
    out.links.clear();
    for (i, l) in doc.links.iter().enumerate() {
        let (tt, tf) = (Tag::LinkText(i), Tag::LinkFull(i));
        if cut.contains(&tt) || cut.contains(&tf) {
            drop(&tt, &mut dirty);
            drop(&tf, &mut dirty);
        } else {
            out.links.push(LinkSpan {
                text: extent(&tt),
                full: extent(&tf),
                ..l.clone()
            });
        }
    }
    for (i, task) in out.tasks.iter_mut().enumerate() {
        let t = Tag::Task(i);
        if cut.contains(&t) || touched(&t, 3) {
            drop(&t, &mut dirty);
            task.bracket = 0..0;
        } else {
            task.bracket = extent(&t);
        }
    }
    out.code_blocks.clear();
    for (i, c) in doc.code_blocks.iter().enumerate() {
        let t = Tag::Code(i);
        if cut.contains(&t) {
            drop(&t, &mut dirty);
        } else {
            out.code_blocks.push(CodeBlockSpan {
                content: extent(&t),
                ..c.clone()
            });
        }
    }
    for (i, tbl) in out.tables.iter_mut().enumerate() {
        let t = Tag::Table(i);
        if cut.contains(&t) {
            drop(&t, &mut dirty);
            tbl.range = 0..0;
            tbl.rows.clear();
            continue;
        }
        tbl.range = extent(&t);
        let old_rows = std::mem::take(&mut tbl.rows);
        for (j, row) in old_rows.into_iter().enumerate() {
            let rt = Tag::Row(i, j);
            let cells_ok = (0..row.cells.len()).all(|k| !cut.contains(&Tag::Cell(i, j, k)));
            let pipes_ok =
                (0..row.pipes.len()).all(|k| !buf.positions(&Tag::Pipe(i, j, k)).is_empty());
            if cut.contains(&rt) || !cells_ok || !pipes_ok {
                drop(&rt, &mut dirty);
                continue;
            }
            tbl.rows.push(TableRowSpan {
                line: extent(&rt),
                cells: (0..row.cells.len())
                    .map(|k| extent(&Tag::Cell(i, j, k)))
                    .collect(),
                pipes: (0..row.pipes.len())
                    .map(|k| buf.positions(&Tag::Pipe(i, j, k))[0])
                    .collect(),
                ..row
            });
        }
    }
    out.blocks.clear();
    for (i, b) in doc.blocks.iter().enumerate() {
        let t = Tag::Block(i);
        if cut.contains(&t) {
            drop(&t, &mut dirty);
        } else {
            let inside = |x: usize, s: &Span| s.range.start < x && x < s.range.end;
            let crossed = doc
                .spans
                .iter()
                .any(|s| inside(b.range.start, s) || inside(b.range.end, s));
            out.blocks.push(BlockSpan {
                range: extent(&t),
                hash: if crossed || touched(&t, b.range.len()) {
                    BlockSpan::NO_HASH
                } else {
                    b.hash
                },
            });
        }
    }
    if doc.frontmatter.is_some() {
        if cut.contains(&Tag::Front) {
            drop(&Tag::Front, &mut dirty);
            out.frontmatter = None;
        } else {
            out.frontmatter = Some(extent(&Tag::Front));
        }
    }
    out.char_len = buf.len();
    (out, normalize_ranges(dirty))
}

/// Compares the per-role coverage of mapped spans with GTK's treatment of the
/// original tags, outside the dirty ranges.
fn check_coverage_outside_dirty(
    orig: &Document,
    mapped: &Document,
    edits: &[Edit],
    dirty: &[CharRange],
) {
    let mut gtk = RefBuf::<Role>::new(orig.char_len);
    for s in &orig.spans {
        gtk.add(&s.range, &s.role);
    }
    for e in edits {
        gtk.edit(e);
    }
    let mut ours = RefBuf::<Role>::new(gtk.len());
    for s in &mapped.spans {
        ours.add(&s.range, &s.role);
    }
    let d = covered(dirty, gtk.len());
    for (p, &is_dirty) in d.iter().enumerate().take(gtk.len()) {
        if !is_dirty {
            assert_eq!(
                gtk.chars[p], ours.chars[p],
                "position {p} outside dirty {dirty:?}, edits {edits:?}"
            );
        }
    }
}

#[test]
fn map_document_matches_per_character_reference() {
    let mut rng = Rng::new(3);
    for iter in 0..4_000 {
        let len = rng.below(70);
        let doc = random_doc(&mut rng, len);
        let mut edits = Vec::new();
        let mut cur = len;
        for _ in 0..rng.between(1, 5) {
            let e = rng.edit(cur);
            cur = cur - e.removed + e.inserted;
            edits.push(e);
        }
        let (mut want, want_dirty) = expected_mapping(&doc, &edits);
        let mut got = doc.clone();
        let dirty = got.map_through(&edits);
        // A trigger whose text was all deleted is an empty point; where that
        // point sits is not specified.
        assert_eq!(got.groups.len(), want.groups.len());
        for (g, w) in got.groups.iter().zip(&mut want.groups) {
            if w.trigger.is_empty() {
                assert!(g.trigger.is_empty(), "iteration {iter}: {g:?}");
                w.trigger = g.trigger.clone();
            }
        }
        assert_eq!(got, want, "iteration {iter}, edits {edits:?}\n{doc:#?}");
        assert_eq!(dirty, want_dirty, "iteration {iter}, edits {edits:?}");
        check_coverage_outside_dirty(&doc, &got, &edits, &dirty);
        // Spans stay sorted by (start, end).
        assert!(
            got.spans
                .windows(2)
                .all(|w| (w[0].range.start, w[0].range.end) <= (w[1].range.start, w[1].range.end))
        );
    }
}

#[test]
fn map_document_without_edits_changes_nothing() {
    let mut rng = Rng::new(4);
    let doc = random_doc(&mut rng, 50);
    let mut d = doc.clone();
    assert!(d.map_through(&[]).is_empty());
    assert_eq!(d, doc);
}

#[test]
fn dirty_ranges_are_in_current_coordinates() {
    let mut doc = Document {
        char_len: 20,
        ..Document::default()
    };
    doc.spans.push(Span {
        range: 10..15,
        role: Role::Strong,
        group: None,
    });
    // Type 2 characters at 3, then 4 at 0: the first insertion is now at 7..9.
    let dirty = doc.map_through(&[Edit::insert(3, 2), Edit::insert(0, 4)]);
    assert_eq!(dirty, vec![0..4, 7..9]);
    assert_eq!(doc.spans[0].range, 16..21);
    assert_eq!(doc.char_len, 26);

    // A cut span: its surviving characters are dirty, where they are now.
    let mut doc = Document {
        char_len: 20,
        ..Document::default()
    };
    doc.spans.push(Span {
        range: 10..15,
        role: Role::Strong,
        group: None,
    });
    let dirty = doc.map_through(&[Edit::delete(8, 4), Edit::insert(0, 1)]);
    assert!(doc.spans.is_empty());
    assert_eq!(dirty, vec![0..1, 9..12]);
}

#[test]
fn blocks_changed_by_an_edit_lose_their_hash() {
    let mut doc = Document {
        char_len: 30,
        ..Document::default()
    };
    for (i, r) in [0..10, 10..20, 20..30].into_iter().enumerate() {
        doc.blocks.push(BlockSpan {
            range: r,
            hash: 100 + i as u64,
        });
    }
    // Insert at the boundary between blocks 0 and 1, delete inside block 2.
    doc.map_through(&[Edit::insert(10, 1), Edit::delete(25, 1)]);
    assert_eq!(
        doc.blocks,
        vec![
            BlockSpan {
                range: 0..10,
                hash: 100
            },
            BlockSpan {
                range: 11..21,
                hash: 101
            },
            BlockSpan {
                range: 21..30,
                hash: BlockSpan::NO_HASH
            },
        ]
    );
}

#[test]
#[allow(clippy::single_range_in_vec_init)] // a list of one cell range
fn tasks_and_tables_keep_their_indices() {
    let mut doc = Document {
        char_len: 40,
        ..Document::default()
    };
    doc.tasks.push(TaskSpan {
        bracket: 2..5,
        checked: false,
    });
    doc.tasks.push(TaskSpan {
        bracket: 10..13,
        checked: true,
    });
    doc.tables.push(TableSpan {
        range: 20..30,
        align: vec![Align::Left],
        rows: vec![TableRowSpan {
            line: 20..30,
            cells: vec![22..24],
            pipes: vec![20, 25, 29],
            header: true,
            delimiter: false,
        }],
        oversized: false,
    });
    // Type inside the first box, delete the middle pipe of the table row.
    let dirty = doc.map_through(&[Edit::insert(3, 1), Edit::delete(26, 1)]);
    assert_eq!(doc.tasks.len(), 2);
    assert_eq!(doc.tasks[0].bracket, 0..0);
    assert_eq!(doc.tasks[1].bracket, 11..14);
    assert_eq!(doc.tables.len(), 1);
    assert_eq!(doc.tables[0].range, 21..30);
    assert!(doc.tables[0].rows.is_empty());
    assert_eq!(dirty, vec![2..6, 21..30]);
}
