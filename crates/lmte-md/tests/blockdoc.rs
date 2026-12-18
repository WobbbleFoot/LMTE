//! The block-relative document against the absolute one, on real parses.
//!
//! Seeded agent-style documents go through random edit sequences: typing,
//! deletions, pastes, Replace All (ascending replacements) and its undo
//! (descending). After every batch the block-relative document must resolve to
//! exactly what the absolute mapping gives (every item, every dirty range),
//! and two applied-tag models, one fed from each, must hold the same tags.
//! Every few batches a fresh parse of the current text replaces both
//! documents, mapped through the edits made since its snapshot, the way the
//! view takes a parse result.
//!
//! `LMTE_MD_BLOCKDOC_SEEDS` sets the number of documents (default 120).

mod common;

use common::Rng;
use lmte_md::{ParseOptions, parse};
use lmte_model::applied::AppliedModel;
use lmte_model::edit::Edit;
use lmte_model::{BlockDoc, CharRange, Document};

const PIECES: &[&str] = &[
    "# Plan\n\n",
    "## Tasks\n\n",
    "Some **bold** text, *em* and `code` with [a link](https://x.org/a) and www.ex.com.\n\n",
    "A plain paragraph that wraps across a few words of agent prose.\n\n",
    "- [ ] one task\n- [x] done task\n  1. nested `code`\n\n",
    "- item\n  - nested *item*\n    - deeper\n\n",
    "> [!WARNING]\n> Careful *here*.\n> > deeper\n\n",
    "> quote with **bold**\n\n",
    "| a | b |\n|:--|--:|\n| 1 | 2 |\n| long cell | x |\n\n",
    "```rust\nfn x() { let y = 1; }\n```\n\n",
    "***\n\n",
    "Setext\n------\n\n",
    "[ref]: https://r.example\n\n",
    "Text with \\*escape\\* and a hard  \nbreak.\n\n",
    "1. first\n2. second\n\n",
    "~~gone~~ and <https://auto.example> here.\n\n",
];

const INSERTS: &[&str] = &[
    "x", " ", "\n", "\n\n", "*", "**", "`", "[", "]", "(", ")", "#", "- ", "> ", "|", "---", "```",
    "word ", "é", "日本", "[ ] ", "\t",
];

const NEEDLES: &[&str] = &["bold", "code", "a", "e", "\n", "*", "|", "- ", "item", "> "];

fn seeds() -> u64 {
    std::env::var("LMTE_MD_BLOCKDOC_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120)
}

fn generate(r: &mut Rng) -> String {
    let mut s = String::new();
    if r.below(5) == 0 {
        s.push_str("---\ntitle: t\n---\n\n");
    }
    for _ in 0..1 + r.below(40) {
        s.push_str(PIECES[r.below(PIECES.len())]);
    }
    s
}

/// The text, as characters, and the edits that turn it into the next one.
struct Buf {
    chars: Vec<char>,
}

impl Buf {
    fn text(&self) -> String {
        self.chars.iter().collect()
    }

    fn apply(&mut self, e: &Edit, ins: &[char]) {
        self.chars.drain(e.offset..e.offset + e.removed);
        self.chars.splice(e.offset..e.offset, ins.iter().copied());
    }

    /// Starts of the non-overlapping occurrences of `needle`, left to right.
    fn find_all(&self, needle: &[char]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + needle.len() <= self.chars.len() {
            if self.chars[i..i + needle.len()] == *needle {
                out.push(i);
                i += needle.len();
            } else {
                i += 1;
            }
        }
        out
    }
}

/// One batch of edits, applied to `buf`. Replace All is a delete and an
/// insert per match in ascending order (as GtkSourceView does it); its undo
/// replays the inverse edits from the last match back to the first.
fn batch(r: &mut Rng, buf: &mut Buf) -> Vec<Edit> {
    let mut edits = Vec::new();
    let mut push = |buf: &mut Buf, e: Edit, ins: &[char]| {
        if e.removed > 0 || e.inserted > 0 {
            buf.apply(&e, ins);
            edits.push(e);
        }
    };
    match r.below(6) {
        0 | 1 => {
            // Typing at one place, with a backspace now and then.
            let mut at = r.below(buf.chars.len() + 1);
            for _ in 0..1 + r.below(8) {
                if r.below(5) == 0 && at > 0 {
                    at -= 1;
                    push(buf, Edit::delete(at, 1), &[]);
                } else {
                    let ins: Vec<char> = INSERTS[r.below(INSERTS.len())].chars().collect();
                    push(buf, Edit::insert(at, ins.len()), &ins);
                    at += ins.len();
                }
            }
        }
        2 => {
            // A selection deleted, maybe replaced by a paste.
            let n = buf.chars.len();
            let at = r.below(n + 1);
            let k = r.below((n - at).min(200) + 1);
            let ins: Vec<char> = if r.below(2) == 0 {
                PIECES[r.below(PIECES.len())].chars().collect()
            } else {
                Vec::new()
            };
            push(buf, Edit::delete(at, k), &[]);
            push(buf, Edit::insert(at, ins.len()), &ins);
        }
        3 | 4 => {
            // Replace All, then (sometimes) its undo.
            let needle: Vec<char> = NEEDLES[r.below(NEEDLES.len())].chars().collect();
            let with: Vec<char> = INSERTS[r.below(INSERTS.len())].chars().collect();
            let starts = buf.find_all(&needle);
            let mut done = Vec::new();
            let mut shift: isize = 0;
            for s in starts {
                let at = (s as isize + shift) as usize;
                push(buf, Edit::delete(at, needle.len()), &[]);
                push(buf, Edit::insert(at, with.len()), &with);
                done.push(at);
                shift += with.len() as isize - needle.len() as isize;
            }
            if r.below(2) == 0 {
                for &at in done.iter().rev() {
                    push(buf, Edit::delete(at, with.len()), &[]);
                    push(buf, Edit::insert(at, needle.len()), &needle);
                }
            }
        }
        _ => {
            // Scattered single edits.
            for _ in 0..1 + r.below(5) {
                let n = buf.chars.len();
                let at = r.below(n + 1);
                if r.below(2) == 0 && at < n {
                    let k = 1 + r.below((n - at).min(6));
                    push(buf, Edit::delete(at, k), &[]);
                } else {
                    let ins: Vec<char> = INSERTS[r.below(INSERTS.len())].chars().collect();
                    push(buf, Edit::insert(at, ins.len()), &ins);
                }
            }
        }
    }
    edits
}

fn apply_all(m: &mut AppliedModel, patches: &[lmte_model::applied::BlockPatch]) {
    for p in patches {
        m.record(&p.remove, &p.add);
    }
}

/// The parser keeps its contract: converting a parse needs no storage block
/// of its own and no renumbering, and resolves to the parse itself.
#[test]
fn parses_convert_exactly() {
    let mut r = Rng::new(0xB10C_0001);
    let mut split_cases = 0;
    for i in 0..seeds() * 4 {
        let src = generate(&mut r);
        let d = parse(&src, &options(i)).expect("parse");
        if i % 2 == 1 {
            let whole = parse(&src, &ParseOptions::default()).expect("parse");
            split_cases += usize::from(d.blocks.len() > whole.blocks.len());
        }
        let bd = BlockDoc::from_document(d.clone());
        assert_eq!(
            bd.storage_block_count(),
            d.blocks.len(),
            "case {i}: an item outside the parser's blocks in {src:?}"
        );
        assert_eq!(bd.to_document(), d, "case {i}: {src:?}");
    }
    assert!(
        split_cases > seeds() as usize / 4,
        "only {split_cases} documents had split lists"
    );
}

/// Odd cases store lists of more than 32 bytes one block per item, as long
/// lists are (`ParseOptions::split_list_bytes`), and other blocks of more
/// than 32 bytes as parts (`ParseOptions::split_block_bytes`).
fn options(case: u64) -> ParseOptions {
    if case % 2 == 1 {
        ParseOptions {
            split_list_bytes: 32,
            split_block_bytes: 32,
            ..Default::default()
        }
    } else {
        ParseOptions::default()
    }
}

/// `a == b`, failing with the first field that differs (whole documents
/// are too long to read in a failure message).
fn assert_same_doc(a: &Document, b: &Document, ctx: &str) {
    fn first<T: PartialEq + std::fmt::Debug>(name: &str, x: &[T], y: &[T], ctx: &str) {
        if let Some(i) = (0..x.len().max(y.len())).find(|&i| x.get(i) != y.get(i)) {
            panic!(
                "{ctx}: {name}[{i}] differs: {:?} vs {:?} (lengths {} and {})",
                x.get(i),
                y.get(i),
                x.len(),
                y.len()
            );
        }
    }
    first("spans", &a.spans, &b.spans, ctx);
    first("groups", &a.groups, &b.groups, ctx);
    first("decorations", &a.decorations, &b.decorations, ctx);
    first("links", &a.links, &b.links, ctx);
    first("tasks", &a.tasks, &b.tasks, ctx);
    first("code_blocks", &a.code_blocks, &b.code_blocks, ctx);
    first("tables", &a.tables, &b.tables, ctx);
    first("blocks", &a.blocks, &b.blocks, ctx);
    assert_eq!(a, b, "{ctx}");
}

#[test]
fn block_relative_mapping_equals_the_absolute_mapping() {
    for seed in 0..seeds() {
        let opts = options(seed);
        let mut r = Rng::new(0xD0C5_0000 + seed);
        let src = generate(&mut r);
        let mut buf = Buf {
            chars: src.chars().collect(),
        };
        let parsed: Document = parse(&src, &opts).expect("parse");
        let mut flat = parsed.clone();
        let mut blocks = BlockDoc::from_document(parsed);
        let mut m_flat = AppliedModel::new();
        let mut m_blocks = AppliedModel::new();
        let (mut d_flat, mut d_blocks): (Vec<CharRange>, Vec<CharRange>) = (vec![], vec![]);
        // The last snapshot and the edits made since, for "fresh parse" steps.
        let mut snapshot: Option<(String, Vec<Edit>)> = None;
        for step in 0..12 {
            let ctx = format!("seed {seed} step {step}");
            if snapshot.is_none() && r.below(3) == 0 {
                snapshot = Some((buf.text(), Vec::new()));
            }
            let edits = batch(&mut r, &mut buf);
            for e in &edits {
                m_flat.on_edit(e);
                m_blocks.on_edit(e);
            }
            if let Some((_, since)) = &mut snapshot {
                since.extend_from_slice(&edits);
            }
            // Map both documents and their dirty ranges.
            let em = lmte_model::edit::EditMap::new(&edits);
            for d in d_flat.iter_mut().chain(d_blocks.iter_mut()) {
                *d = em.shrink(d);
            }
            d_flat.extend(flat.map_through(&edits));
            d_blocks.extend(blocks.map_through(&edits));
            assert_eq!(blocks.to_document(), flat, "{ctx}: documents differ");
            assert_eq!(blocks.char_len(), buf.chars.len(), "{ctx}");
            // A fresh parse of a snapshot, mapped through the edits since.
            if r.below(3) == 0
                && let Some((text, since)) = snapshot.take()
            {
                let fresh = parse(&text, &opts).expect("parse");
                let mut f2 = fresh.clone();
                let mut b2 = BlockDoc::from_document(fresh);
                let df = f2.map_through(&since);
                let db = b2.map_through(&since);
                assert_eq!(db, df, "{ctx}: dirty of the fresh parse");
                assert_same_doc(
                    &b2.to_document(),
                    &f2,
                    &format!("{ctx}: fresh parse mapped"),
                );
                flat = f2;
                blocks = b2;
                d_flat = df;
                d_blocks = db;
            }
            let norm = |v: &mut Vec<CharRange>| {
                v.retain(|x| x.start < x.end);
                v.sort_by_key(|x| (x.start, x.end));
                let mut out: Vec<CharRange> = Vec::new();
                for x in v.drain(..) {
                    match out.last_mut() {
                        Some(l) if x.start <= l.end => l.end = l.end.max(x.end),
                        _ => out.push(x),
                    }
                }
                *v = out;
            };
            norm(&mut d_flat);
            norm(&mut d_blocks);
            assert_eq!(d_blocks, d_flat, "{ctx}: dirty ranges differ");
            // Windows first (as the slices do), then the whole document.
            for _ in 0..r.below(3) {
                let n = buf.chars.len();
                let a = r.below(n + 1);
                let w = a..(a + 1 + r.below(400)).min(n.max(a + 1));
                let p = m_flat.diff_in(&flat, &d_flat, &w);
                apply_all(&mut m_flat, &p);
                let p = m_blocks.diff_blocks_in(&blocks, &d_blocks, &w);
                apply_all(&mut m_blocks, &p);
            }
            let p = m_flat.diff(&flat, &d_flat);
            apply_all(&mut m_flat, &p);
            let p = m_blocks.diff_blocks(&blocks, &d_blocks);
            apply_all(&mut m_blocks, &p);
            assert_eq!(
                m_blocks.coverage(),
                m_flat.coverage(),
                "{ctx}: applied tags differ"
            );
            // Nothing is left to do for either.
            assert!(m_blocks.diff_blocks(&blocks, &d_blocks).is_empty(), "{ctx}");
        }
    }
}
