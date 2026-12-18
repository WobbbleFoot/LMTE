use super::*;
use crate::edit::Edit;
use crate::testkit::Rng;
use crate::{Align, LinkKind, Role};

/// A document that keeps the parser's contract: blocks sorted and disjoint
/// (some touching), every item inside its block (empty items allowed, also
/// at a block's end), items in block order, indices in block order.
pub(crate) fn wellformed_doc(rng: &mut Rng, blocks: usize) -> (Document, Vec<(CharRange, u32)>) {
    let mut doc = Document::default();
    let mut extras = Vec::new();
    let mut at = rng.below(3);
    let roles = crate::testkit::ROLES;
    for bi in 0..blocks {
        let len = rng.between(1, 30);
        let (s, e) = (at, at + len);
        let inner = |rng: &mut Rng, max: usize, empty: bool| -> CharRange {
            let r = rng.range(len, max, empty);
            s + r.start..s + r.end
        };
        // Groups of this block.
        let g0 = doc.groups.len();
        for _ in 0..rng.below(4) {
            let empty = rng.chance(1, 5);
            doc.groups.push(RevealGroup {
                trigger: inner(rng, 12, empty),
            });
        }
        let ng = doc.groups.len() - g0;
        let mut spans: Vec<Span> = (0..rng.below(8))
            .map(|_| Span {
                range: inner(rng, 12, false),
                role: *rng.pick(&roles),
                group: (ng > 0 && rng.chance(1, 2)).then(|| (g0 + rng.below(ng)) as GroupId),
            })
            .collect();
        if rng.chance(1, 3) {
            spans.push(Span {
                range: s..e,
                role: Role::Quote(1),
                group: None,
            });
        }
        spans.sort_by_key(|sp| (sp.range.start, sp.range.end));
        doc.spans.extend(spans);
        let mut decos: Vec<Decoration> = Vec::new();
        if len >= 3 {
            for _ in 0..rng.below(3) {
                let t = s + rng.below(len - 2);
                decos.push(Decoration {
                    kind: DecorationKind::TaskBox {
                        task: doc.tasks.len(),
                    },
                    range: t..t + 3,
                });
                doc.tasks.push(TaskSpan {
                    bracket: t..t + 3,
                    checked: rng.chance(1, 2),
                });
            }
        }
        for _ in 0..rng.below(3) {
            decos.push(Decoration {
                kind: DecorationKind::Bullet { depth: 1 },
                range: inner(rng, 6, false),
            });
        }
        decos.sort_by_key(|d| (d.range.start, d.range.end));
        doc.decorations.extend(decos);
        let mut links: Vec<LinkSpan> = (0..rng.below(3))
            .map(|i| {
                let full = inner(rng, 14, false);
                let empty = rng.chance(1, 6);
                let t = rng.range(full.len(), full.len(), empty);
                LinkSpan {
                    text: full.start + t.start..full.start + t.end,
                    full,
                    dest: format!("{bi}-{i}"),
                    kind: LinkKind::Inline,
                }
            })
            .collect();
        links.sort_by_key(|l| (l.full.start, l.full.end));
        doc.links.extend(links);
        for i in 0..rng.below(3) {
            // Sometimes an empty content at the block's end.
            let content = if rng.chance(1, 4) {
                e..e
            } else {
                inner(rng, 20, true)
            };
            doc.code_blocks.push(CodeBlockSpan {
                content,
                lang: Some(i.to_string()),
            });
        }
        if rng.chance(1, 3) {
            let range = inner(rng, 40, false);
            let mut rows = Vec::new();
            let mut ls = range.start;
            while ls < range.end && rows.len() < 4 {
                let le = (ls + rng.between(1, 8)).min(range.end);
                let mut cells = Vec::new();
                let mut pipes = Vec::new();
                for _ in 0..rng.below(3) {
                    let c = rng.range(le - ls, 4, true);
                    cells.push(ls + c.start..ls + c.end);
                    pipes.push(ls + rng.below(le - ls));
                }
                if rng.chance(1, 5) {
                    cells.push(le..le);
                }
                rows.push(TableRowSpan {
                    line: ls..le,
                    cells,
                    pipes,
                    header: rows.is_empty(),
                    delimiter: rows.len() == 1,
                });
                ls = le;
            }
            doc.decorations.push(Decoration {
                kind: DecorationKind::TableGrid {
                    table: doc.tables.len(),
                },
                range: range.clone(),
            });
            doc.decorations
                .sort_by_key(|d| (d.range.start, d.range.end));
            doc.tables.push(TableSpan {
                range,
                align: vec![Align::Left],
                rows,
                oversized: rng.chance(1, 4),
            });
        }
        for k in 0..rng.below(3) {
            extras.push((inner(rng, 10, false), (bi * 10 + k) as u32));
        }
        doc.blocks.push(BlockSpan {
            range: s..e,
            hash: bi as u64 + 1,
        });
        at = e + rng.below(3);
    }
    doc.char_len = at + rng.below(3);
    if doc.blocks.first().is_some_and(|b| b.range.start == 0) && rng.chance(1, 3) {
        doc.frontmatter = Some(doc.blocks[0].range.clone());
    }
    extras.sort_by_key(|(r, _)| (r.start, r.end));
    (doc, extras)
}

/// Edits shaped like typing, Replace All (ascending) and its undo
/// (descending), or random.
fn edit_batch(rng: &mut Rng, len: &mut usize) -> Vec<Edit> {
    let mut edits = Vec::new();
    match rng.below(4) {
        0 => {
            // Typing: consecutive insertions, sometimes a backspace.
            let mut at = rng.below(*len + 1);
            for _ in 0..rng.between(1, 6) {
                if rng.chance(1, 4) && at > 0 {
                    at -= 1;
                    edits.push(Edit::delete(at, 1));
                    *len -= 1;
                } else {
                    edits.push(Edit::insert(at, 1));
                    at += 1;
                    *len += 1;
                }
            }
        }
        1 => {
            // Replace All: replacements in ascending order.
            let mut pos = 0;
            for _ in 0..rng.between(1, 12) {
                if pos >= *len {
                    break;
                }
                let at = rng.between(pos, *len);
                let removed = rng.below((*len - at).min(4) + 1);
                let inserted = rng.below(5);
                edits.push(Edit::delete(at, removed));
                edits.push(Edit::insert(at, inserted));
                *len = *len - removed + inserted;
                pos = at + inserted;
            }
        }
        2 => {
            // Its undo: replacements in descending order.
            let mut bound = *len;
            for _ in 0..rng.between(1, 12) {
                let end = rng.below(bound + 1);
                let removed = rng.below(end.min(4) + 1);
                let at = end - removed;
                let inserted = rng.below(5);
                edits.push(Edit::delete(at, removed));
                edits.push(Edit::insert(at, inserted));
                *len = *len - removed + inserted;
                bound = at;
            }
        }
        _ => {
            for _ in 0..rng.between(1, 5) {
                let e = rng.edit(*len);
                *len = *len - e.removed + e.inserted;
                edits.push(e);
            }
        }
    }
    edits.retain(|e| e.removed > 0 || e.inserted > 0);
    edits
}

/// `LMTE_BLOCK_SEEDS` multiplies the seed counts for longer local runs.
fn seeds(n: u64) -> std::ops::Range<u64> {
    let k: u64 = std::env::var("LMTE_BLOCK_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    0..n * k
}

fn resolved(bd: &BlockDoc) -> (Document, Vec<(CharRange, u32)>) {
    (bd.to_document(), bd.extras().collect())
}

/// The extras as the view mapped them before: `map_range`, dropped when cut.
fn map_extras(extras: &mut Vec<(CharRange, u32)>, edits: &[Edit]) -> Vec<CharRange> {
    let m = EditMap::new(edits);
    let mut dirty = Vec::new();
    extras.retain_mut(|(r, _)| match m.range(r) {
        Some(x) => {
            *r = x;
            true
        }
        None => {
            dirty.push(m.shrink(r));
            false
        }
    });
    dirty
}

#[test]
fn conversion_round_trips() {
    for seed in seeds(300) {
        let mut rng = Rng::new(seed);
        let (doc, extras) = {
            let n = rng.below(12);
            wellformed_doc(&mut rng, n)
        };
        let bd = BlockDoc::with_extras(doc.clone(), extras.clone());
        let (d, x) = resolved(&bd);
        assert_eq!(d, doc, "seed {seed}");
        assert_eq!(x, extras, "seed {seed}");
        assert_eq!(bd.span_count(), doc.spans.len());
    }
}

/// Spans of `bd`, shelved ones included, sorted by their whole key.
fn all_spans(bd: &BlockDoc) -> Vec<Span> {
    let mut v: Vec<Span> = bd.spans().chain(bd.shelved()).collect();
    v.sort_by_key(|s| (s.range.start, s.range.end, s.role, s.group));
    v
}

/// The block-relative mapping gives exactly what the absolute mapping gives:
/// every item, every dirty range, batch after batch. Shelved (revealed)
/// spans are mapped like the others.
#[test]
fn mapping_equals_the_absolute_mapping() {
    for seed in seeds(1500) {
        let mut rng = Rng::new(seed ^ 0xB10C);
        let (mut doc, mut extras) = {
            let n = rng.between(1, 14);
            wellformed_doc(&mut rng, n)
        };
        let mut bd = BlockDoc::with_extras(doc.clone(), extras.clone());
        let shelving = rng.chance(1, 2);
        if shelving {
            let lo = rng.below(doc.char_len + 1);
            let hi = lo + rng.below(40);
            bd.shelve(lo, hi, |s| s.role == Role::Hidden || s.role == Role::Strong);
        }
        let mut len = doc.char_len;
        for step in 0..rng.between(1, 8) {
            let edits = edit_batch(&mut rng, &mut len);
            let mut want_dirty = doc.map_through(&edits);
            want_dirty.extend(map_extras(&mut extras, &edits));
            let want_dirty = normalize_ranges(want_dirty);
            let got_dirty = bd.map_through(&edits);
            let (mut d, x) = resolved(&bd);
            if shelving {
                let mut want = doc.spans.clone();
                want.sort_by_key(|s| (s.range.start, s.range.end, s.role, s.group));
                assert_eq!(all_spans(&bd), want, "seed {seed} step {step}: spans");
                d.spans = doc.spans.clone();
            }
            assert_eq!(d, doc, "seed {seed} step {step}: {edits:?}");
            assert_eq!(x, extras, "seed {seed} step {step}: extras");
            assert_eq!(got_dirty, want_dirty, "seed {seed} step {step}: dirty");
            assert_eq!(bd.char_len(), len);
        }
    }
}

/// Edit by edit (the pre-redraw fixup maps every keystroke on its own), the
/// two mappings agree too.
#[test]
fn edit_by_edit_equals_the_absolute_mapping() {
    for seed in seeds(400) {
        let mut rng = Rng::new(seed ^ 0x5EED);
        let (mut doc, _) = {
            let n = rng.between(1, 10);
            wellformed_doc(&mut rng, n)
        };
        let mut bd = BlockDoc::from_document(doc.clone());
        let mut len = doc.char_len;
        for _ in 0..3 {
            let edits = edit_batch(&mut rng, &mut len);
            for e in &edits {
                let want = doc.map_through(std::slice::from_ref(e));
                let got = bd.map_through(std::slice::from_ref(e));
                assert_eq!(got, want, "seed {seed}: dirty after {e:?}");
                assert_eq!(bd.to_document(), doc, "seed {seed}: after {e:?}");
            }
        }
    }
}

/// The window queries agree with scans of the resolved document.
#[test]
fn queries_agree_with_scans() {
    for seed in seeds(400) {
        let mut rng = Rng::new(seed ^ 0x9E7);
        let (doc, extras) = {
            let n = rng.between(1, 10);
            wellformed_doc(&mut rng, n)
        };
        let mut bd = BlockDoc::with_extras(doc, extras);
        let mut len = bd.char_len();
        let edits = edit_batch(&mut rng, &mut len);
        bd.map_through(&edits);
        let d = bd.to_document();
        let all_extras: Vec<(CharRange, u32)> = bd.extras().collect();
        for x in 0..=len {
            let want: Vec<GroupId> = d
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.trigger.start <= x && x <= g.trigger.end)
                .map(|(i, _)| i as GroupId)
                .collect();
            assert_eq!(bd.groups_at(x), want, "seed {seed} groups at {x}");
            let lo = x.saturating_sub(rng.below(6));
            let hi = x + rng.below(6);
            let want: Vec<Span> = d
                .spans
                .iter()
                .filter(|s| lo <= s.range.start && s.range.start < hi)
                .cloned()
                .collect();
            assert_eq!(
                bd.spans_starting_in(lo, hi),
                want,
                "seed {seed} spans {lo}..{hi}"
            );
            let want: Vec<Decoration> = d
                .decorations
                .iter()
                .filter(|dd| dd.range.end > lo && dd.range.start < hi)
                .cloned()
                .collect();
            assert_eq!(
                bd.decorations_overlapping(lo, hi),
                want,
                "seed {seed} decos"
            );
            let want: Vec<(CharRange, u32)> = all_extras
                .iter()
                .filter(|(r, _)| r.end > lo && r.start < hi)
                .cloned()
                .collect();
            assert_eq!(
                bd.extras_overlapping(lo, hi),
                want,
                "seed {seed} extras {lo}..{hi}"
            );
            let want: Vec<(CharRange, &str)> = d
                .links
                .iter()
                .filter(|l| l.text.end > lo && l.text.start < hi)
                .map(|l| (l.text.clone(), l.dest.as_str()))
                .collect();
            assert_eq!(
                bd.link_texts_overlapping(lo, hi),
                want,
                "seed {seed} link texts {lo}..{hi}"
            );
            let want = d
                .links
                .iter()
                .find(|l| l.full.start <= x && x <= l.full.end)
                .cloned();
            assert_eq!(
                bd.link_near(x, |_, f| f.start <= x && x <= f.end),
                want,
                "seed {seed} link at {x}"
            );
            let want = d
                .tables
                .iter()
                .position(|t| !t.range.is_empty() && t.range.start <= x && x <= t.range.end);
            assert_eq!(bd.table_at(x), want, "seed {seed} table at {x}");
            let probe = lo..hi.max(lo);
            assert_eq!(
                bd.has_code_content(&probe),
                d.code_blocks.iter().any(|c| c.content == probe),
                "seed {seed} code content {probe:?}"
            );
        }
        // Every code block's content is found, wherever it lies.
        for c in &d.code_blocks {
            assert!(bd.has_code_content(&c.content), "seed {seed} {c:?}");
        }
    }
}

/// Spans taken out and put back (the reveal) come back in place.
#[test]
fn removed_spans_go_back_in_place() {
    for seed in seeds(300) {
        let mut rng = Rng::new(seed ^ 0x4E7);
        let (doc, extras) = {
            let n = rng.between(1, 10);
            wellformed_doc(&mut rng, n)
        };
        let mut bd = BlockDoc::with_extras(doc, extras);
        let before = bd.to_document();
        let lo = rng.below(bd.char_len() + 1);
        let hi = lo + rng.below(20);
        let taken = bd.shelve(lo, hi, |s| s.role == Role::Hidden || s.role == Role::Link);
        let d = bd.to_document();
        assert!(d.spans.iter().all(|s| !taken.contains(s)));
        assert_eq!(d.spans.len() + taken.len(), before.spans.len());
        assert_eq!(bd.shelved().count(), taken.len());
        let back = bd.unshelve(0, usize::MAX, |_| true);
        assert_eq!(back.len(), taken.len());
        assert_eq!(bd.shelf_count(), 0);
        // Spans with the same range may come back in another order.
        let key = |s: &Span| (s.range.start, s.range.end, s.role, s.group);
        let mut after = bd.to_document();
        let mut want = before.clone();
        after.spans.sort_by_key(key);
        want.spans.sort_by_key(key);
        assert_eq!(after, want, "seed {seed}");
    }
}

/// Documents outside the parser's contract still convert: every item keeps
/// its absolute offsets, and mapping them never panics.
#[test]
fn ill_formed_documents_get_storage_blocks() {
    for seed in seeds(300) {
        let mut rng = Rng::new(seed ^ 0x111);
        let len = rng.between(1, 80);
        let mut doc = Document {
            char_len: len,
            ..Document::default()
        };
        for _ in 0..rng.below(10) {
            doc.spans.push(Span {
                range: rng.range(len, 15, false),
                role: Role::Strong,
                group: None,
            });
        }
        doc.spans.sort_by_key(|s| (s.range.start, s.range.end));
        for i in 0..rng.below(4) {
            doc.blocks.push(BlockSpan {
                range: rng.range(len, 20, false),
                hash: i as u64 + 1,
            });
        }
        for _ in 0..rng.below(3) {
            doc.links.push(LinkSpan {
                text: rng.range(len, 5, true),
                full: rng.range(len, 9, false),
                dest: String::new(),
                kind: LinkKind::Bare,
            });
        }
        for _ in 0..rng.below(3) {
            doc.tasks.push(TaskSpan {
                bracket: if rng.chance(1, 3) {
                    0..0
                } else {
                    rng.range(len, 3, false)
                },
                checked: false,
            });
        }
        let mut bd = BlockDoc::from_document(doc.clone());
        let d = bd.to_document();
        let mut a = d.spans.clone();
        let mut b = doc.spans.clone();
        a.sort_by_key(|s| (s.range.start, s.range.end));
        b.sort_by_key(|s| (s.range.start, s.range.end));
        assert_eq!(a, b, "seed {seed}");
        assert_eq!(d.tasks.len(), doc.tasks.len());
        let mut l = len;
        let edits = edit_batch(&mut rng, &mut l);
        bd.map_through(&edits);
        assert_eq!(bd.char_len(), l);
    }
}

/// One keystroke maps only its own block: the other blocks' items are not
/// even looked at (their offsets are relative), whatever the document size.
#[test]
fn a_keystroke_maps_only_its_block() {
    let mut rng = Rng::new(77);
    let (doc, extras) = wellformed_doc(&mut rng, 4000);
    let mut bd = BlockDoc::with_extras(doc, extras);
    // The slots of the untouched blocks stay bit for bit as they were.
    let snapshot: Vec<Span> = bd.spans.clone();
    let mid = bd.blk.len() / 2;
    let at = bd.start(mid) + 1;
    bd.map_through(&[Edit::insert(at, 1)]);
    let touched = bd.span_slots(mid);
    for (i, (a, b)) in snapshot.iter().zip(&bd.spans).enumerate() {
        if !(touched.start..bd.span_cap(mid)).contains(&i) {
            assert_eq!(a, b, "span slot {i} outside the edited block changed");
        }
    }
}
