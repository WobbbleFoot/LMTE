//! Timing checks for the applied-tag model on a 1 MB document (about 20,000
//! blocks and 100,000 spans). They print their numbers and assert generous
//! bounds: in release builds `on_edit` < 1 ms and `diff` < 5 ms (medians, after
//! a one-character edit near the top); debug builds get 25x the bound so the
//! test still catches algorithmic blow-ups. A test over its bound is run again,
//! up to five times, and each time is judged by its best run: another program
//! taking the CPU slows some runs, a slower algorithm slows all of them.
//!
//! Run with numbers shown: `cargo test --release -p lmte-model --test perf -- --nocapture`.

use lmte_model::applied::{AppliedModel, BlockPatch};
use lmte_model::edit::Edit;
use lmte_model::{BlockSpan, CharRange, Document, Role, Span};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

const BLOCKS: usize = 20_000;
const BLOCK_LEN: usize = 50;

/// One block of the synthetic document: its text identity, its length and its
/// spans relative to its start.
#[derive(Clone)]
struct Block {
    text: u64,
    len: usize,
    spans: Vec<(CharRange, Role)>,
}

fn block(i: usize) -> Block {
    let spans = match i % 4 {
        0 => vec![
            (0..2, Role::Hidden),
            (2..10, Role::Strong),
            (10..12, Role::Hidden),
            (20..30, Role::Emphasis),
            (35..45, Role::Link),
        ],
        1 => vec![
            (0..BLOCK_LEN, Role::Heading((i % 6) as u8 + 1)),
            (0..2, Role::Hidden),
            (3..5, Role::Hidden),
            (5..12, Role::Strong),
            (12..14, Role::Hidden),
        ],
        2 => vec![
            (0..BLOCK_LEN, Role::ListItem(1)),
            (0..1, Role::Transparent),
            (2..4, Role::Hidden),
            (4..10, Role::Strong),
            (10..12, Role::Hidden),
        ],
        _ => vec![
            (0..BLOCK_LEN, Role::Quote(1)),
            (0..2, Role::Hidden),
            (4..5, Role::Hidden),
            (5..15, Role::Emphasis),
            (15..16, Role::Hidden),
        ],
    };
    Block {
        text: i as u64,
        len: BLOCK_LEN,
        spans,
    }
}

/// Lays the blocks out with one blank-line character between them.
fn layout(blocks: &[Block]) -> Document {
    let mut doc = Document::default();
    let mut at = 0;
    for b in blocks {
        let mut h = DefaultHasher::new();
        b.text.hash(&mut h);
        b.len.hash(&mut h);
        for (r, role) in &b.spans {
            r.start.hash(&mut h);
            r.end.hash(&mut h);
            role.hash(&mut h);
        }
        let mut spans: Vec<Span> = b
            .spans
            .iter()
            .map(|(r, role)| Span {
                range: at + r.start..at + r.end,
                role: *role,
                group: None,
            })
            .collect();
        spans.sort_by_key(|s| (s.range.start, s.range.end));
        doc.spans.extend(spans);
        doc.blocks.push(BlockSpan {
            range: at..at + b.len,
            hash: h.finish().max(1),
        });
        at += b.len + 1;
    }
    doc.char_len = at;
    doc
}

fn apply(m: &mut AppliedModel, patches: &[BlockPatch]) {
    for p in patches {
        m.record(&p.remove, &p.add);
    }
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

/// What was timed, how long it took, and its bound in a release build in ms.
type Timing = (&'static str, Duration, u64);

/// Runs `measure` until every timing has been within its bound once, at most
/// five times.
fn within_bounds(measure: impl Fn() -> Vec<Timing>) {
    let scale = if cfg!(debug_assertions) { 25 } else { 1 };
    let mut best = measure();
    let over = |b: &[Timing]| {
        b.iter()
            .any(|&(_, took, ms)| took >= Duration::from_millis(ms * scale))
    };
    for _ in 1..5 {
        if !over(&best) {
            return;
        }
        println!("over a bound, measuring again: {best:?}");
        for (b, new) in best.iter_mut().zip(measure()) {
            b.1 = b.1.min(new.1);
        }
    }
    assert!(!over(&best), "bounds x{scale}, best of 5 runs: {best:?}");
}

#[test]
fn one_character_edit_near_the_top_of_a_1mb_document() {
    within_bounds(|| {
        let mut blocks: Vec<Block> = (0..BLOCKS).map(block).collect();
        let doc = layout(&blocks);
        assert!(doc.char_len >= 1_000_000, "{}", doc.char_len);
        assert_eq!(doc.spans.len(), 5 * BLOCKS);

        let mut m = AppliedModel::new();
        let t = Instant::now();
        let patches = m.diff(&doc, &[]);
        let initial_diff = t.elapsed();
        assert_eq!(patches.len(), BLOCKS);
        let t = Instant::now();
        apply(&mut m, &patches);
        let initial_record = t.elapsed();
        let t = Instant::now();
        assert!(m.diff(&doc, &[]).is_empty());
        let clean_diff = t.elapsed();
        println!(
            "1 MB, {} blocks, {} spans: initial diff {initial_diff:?}, record all {initial_record:?}, \
         diff with nothing to do {clean_diff:?}",
            doc.blocks.len(),
            doc.spans.len()
        );

        let mut edit_times = Vec::new();
        let mut diff_times = Vec::new();
        let mut mapped_times = Vec::new();
        let mut doc = doc;
        for k in 0..25 {
            // Type one character inside block j's emphasis/strong text; the parser
            // then sees block j with a new inline-code span and new text.
            let j = 3 + 4 * k; // kind 3 (quote) blocks
            let start = doc.blocks[j].range.start;
            let e = Edit::insert(start + 8, 1);
            let t = Instant::now();
            m.on_edit(&e);
            edit_times.push(t.elapsed());

            // The old parse mapped through the edit (what the view does while the
            // next parse runs): at most the edited block is compared.
            let mut mapped = doc.clone();
            let dirty = mapped.map_through(&[e]);
            let t = Instant::now();
            let p = m.diff(&mapped, &dirty);
            mapped_times.push(t.elapsed());
            assert!(
                p.iter().all(|p| p.region == mapped.blocks[j].range),
                "{p:?}"
            );

            // The fresh parse.
            blocks[j].text += 1_000_000;
            blocks[j].len += 1;
            for (r, _) in &mut blocks[j].spans {
                if r.end > 8 {
                    r.end += 1;
                }
                if r.start > 8 {
                    r.start += 1;
                }
            }
            blocks[j].spans.push((40..44, Role::InlineCode));
            doc = layout(&blocks);
            let t = Instant::now();
            let p = m.diff(&doc, &[]);
            diff_times.push(t.elapsed());
            assert_eq!(p.len(), 1, "only the edited block changes: {p:?}");
            assert_eq!(p[0].region, doc.blocks[j].range);
            assert_eq!(
                p[0].add,
                vec![(
                    doc.blocks[j].range.start + 40..doc.blocks[j].range.start + 44,
                    Role::InlineCode
                )]
            );
            assert!(p[0].remove.is_empty());
            apply(&mut m, &p);
        }
        let (e, d, md) = (
            median(edit_times.clone()),
            median(diff_times.clone()),
            median(mapped_times.clone()),
        );
        println!(
            "on_edit median {e:?} (max {:?}); diff of fresh parse median {d:?} (max {:?}); \
         diff of mapped parse median {md:?} (max {:?})",
            edit_times.iter().max().unwrap(),
            diff_times.iter().max().unwrap(),
            mapped_times.iter().max().unwrap(),
        );
        // The final state is exactly the last document.
        assert!(m.diff(&doc, &[]).is_empty());
        vec![
            ("on_edit median", e, 1),
            ("diff median", d, 5),
            ("mapped diff median", md, 5),
        ]
    })
}

/// Decorating a freshly opened 1 MB file in slices with `diff_in`: the visible
/// region first, then 64 KB windows, each diffed and recorded on its own.
#[test]
fn initial_decoration_in_slices() {
    within_bounds(|| {
        let blocks: Vec<Block> = (0..BLOCKS).map(block).collect();
        let doc = layout(&blocks);
        let mut m = AppliedModel::new();
        let t = Instant::now();
        let p = m.diff_in(&doc, &[], &(0..6_000));
        let visible = t.elapsed();
        assert_eq!(p.len(), 6_000usize.div_ceil(BLOCK_LEN + 1));
        apply(&mut m, &p);
        let mut slices = Vec::new();
        let mut at = 6_000;
        while at < doc.char_len {
            let w = at..(at + 65_536).min(doc.char_len);
            let t = Instant::now();
            let p = m.diff_in(&doc, &[], &w);
            apply(&mut m, &p);
            slices.push(t.elapsed());
            at = w.end;
        }
        let t = Instant::now();
        assert!(m.diff(&doc, &[]).is_empty());
        let check = t.elapsed();
        let worst = *slices.iter().max().unwrap();
        println!(
            "visible region (6,000 chars) {visible:?}; {} slices of 64 KB, worst {worst:?} \
         (diff + record); full diff afterwards {check:?}",
            slices.len()
        );
        vec![("visible region", visible, 5), ("worst slice", worst, 8)]
    })
}

#[test]
fn map_through_a_few_edits_on_a_1mb_document() {
    within_bounds(|| {
        let blocks: Vec<Block> = (0..BLOCKS).map(block).collect();
        let doc = layout(&blocks);
        let edits = [
            Edit::insert(500, 1),
            Edit::insert(501, 1),
            Edit::delete(400, 3),
            Edit {
                offset: 600,
                removed: 2,
                inserted: 5,
            },
            Edit::insert(502, 1),
        ];
        let mut times = Vec::new();
        for _ in 0..9 {
            let mut d = doc.clone();
            let t = Instant::now();
            let dirty = d.map_through(&edits);
            times.push(t.elapsed());
            assert!(!dirty.is_empty());
            assert_eq!(d.char_len, doc.char_len + 3);
        }
        let t = median(times);
        println!("map_through 5 edits, 100,000 spans: median {t:?}");
        vec![("map_through median", t, 5)]
    })
}

/// Replace All of 4,000 scattered matches (a deletion and an insertion each,
/// in document order) and its undo (the inverse edits in reverse order) on a
/// 1 MB document: mirroring them in the applied model and mapping the
/// document through all of them must cost about one pass, not one pass per
/// edit (which took seconds).
#[test]
fn replace_all_and_its_undo_on_a_1mb_document() {
    within_bounds(|| {
        let blocks: Vec<Block> = (0..BLOCKS).map(block).collect();
        let doc = layout(&blocks);
        let mut m = AppliedModel::new();
        let first = m.diff(&doc, &[]);
        apply(&mut m, &first);
        // Every fifth block: replace 4 characters at 31..35 by 6.
        let mut edits = Vec::new();
        let mut shift = 0usize;
        for b in doc.blocks.iter().step_by(5) {
            let at = b.range.start + 31 + shift;
            edits.push(Edit::delete(at, 4));
            edits.push(Edit::insert(at, 6));
            shift += 2;
        }
        assert_eq!(edits.len(), 8_000);
        let undo: Vec<Edit> = edits
            .iter()
            .rev()
            .map(|e| Edit {
                offset: e.offset,
                removed: e.inserted,
                inserted: e.removed,
            })
            .collect();

        let t = Instant::now();
        for e in &edits {
            m.on_edit(e);
        }
        let mut mapped = doc.clone();
        let dirty = mapped.map_through(&edits);
        let patches = m.diff(&mapped, &dirty);
        let forward = t.elapsed();
        assert_eq!(mapped.char_len, doc.char_len + 8_000);
        assert_eq!(dirty.len(), 4_000, "one inserted range per match");
        // The edits only touched text between spans: nothing to re-tag.
        assert!(patches.is_empty(), "{:?}", &patches[..patches.len().min(3)]);

        let t = Instant::now();
        for e in &undo {
            m.on_edit(e);
        }
        let dirty = mapped.map_through(&undo);
        let patches = m.diff(&mapped, &dirty);
        let back = t.elapsed();
        assert_eq!(mapped.char_len, doc.char_len);
        assert!(patches.is_empty());
        println!(
            "Replace All, 4,000 matches (8,000 edits), 1 MB: on_edit + map + diff {forward:?}; \
         undo {back:?}"
        );
        vec![("Replace All", forward, 150), ("undo", back, 150)]
    })
}
