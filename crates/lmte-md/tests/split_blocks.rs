//! Large blocks other than lists are stored as parts
//! (`ParseOptions::split_block_bytes`): a 1 MB quote, paragraph or oversized
//! table cut at line starts no item crosses, so a keystroke maps, hashes and
//! re-diffs the part it is in, not the block. Splitting changes where blocks
//! are, never what is drawn: quote and callout bars are cut into pieces and
//! oversized tables into one table per part, which draw the same.

mod common;

use common::{Rng, check, doc_with};
use lmte_md::ParseOptions;
use lmte_model::{CharRange, Decoration, Document, GroupId, TableSpan};
use std::collections::BTreeMap;

fn whole() -> ParseOptions {
    ParseOptions {
        split_block_bytes: usize::MAX,
        ..Default::default()
    }
}

fn group_key(d: &Document, g: Option<GroupId>) -> Option<(usize, usize)> {
    g.map(|g| {
        let t = &d.groups[g as usize].trigger;
        (t.start, t.end)
    })
}

fn merge(v: &mut Vec<CharRange>) {
    v.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<CharRange> = Vec::new();
    for r in v.drain(..) {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    *v = out;
}

/// Coverage per (role, group trigger).
type Coverage = BTreeMap<(String, Option<(usize, usize)>), Vec<CharRange>>;

/// Coverage per (role, group trigger): role runs cut at part boundaries
/// cover the same text.
fn coverage(d: &Document) -> Coverage {
    let mut m = Coverage::new();
    for s in &d.spans {
        m.entry((format!("{:?}", s.role), group_key(d, s.group)))
            .or_default()
            .push(s.range.clone());
    }
    for v in m.values_mut() {
        merge(v);
    }
    m
}

/// Decorations with the pieces of a bar that meet at a part boundary
/// joined again (a quote bar is drawn line by line: the pieces draw the
/// bar).
fn joined_decorations(d: &Document) -> Vec<Decoration> {
    let starts: std::collections::HashSet<usize> = d.blocks.iter().map(|b| b.range.start).collect();
    let mut out: Vec<Decoration> = Vec::new();
    let mut v = d.decorations.clone();
    // A grid by its table's place: tables cut into parts before it move
    // its number.
    for x in &mut v {
        if let lmte_model::DecorationKind::TableGrid { table } = &mut x.kind {
            *table = d.tables[*table].range.start;
        }
    }
    v.sort_by_key(|x| (x.range.start, x.range.end));
    for x in v {
        let bar = matches!(
            x.kind,
            lmte_model::DecorationKind::QuoteBar { .. }
                | lmte_model::DecorationKind::CalloutBar { .. }
        );
        if bar
            && starts.contains(&x.range.start)
            && let Some(prev) = out
                .iter_mut()
                .rev()
                .find(|p| p.kind == x.kind && p.range.end == x.range.start)
        {
            prev.range.end = x.range.end;
            continue;
        }
        out.push(x);
    }
    out.sort_by_key(|x| (x.range.start, x.range.end, format!("{:?}", x.kind)));
    out
}

/// Tables with consecutive oversized pieces joined (an oversized table is
/// drawn as monospace source, row by row).
fn joined_tables(d: &Document) -> Vec<TableSpan> {
    let mut out: Vec<TableSpan> = Vec::new();
    for t in &d.tables {
        if let Some(prev) = out.last_mut()
            && prev.oversized
            && t.oversized
            && prev.range.end == t.range.start
            && prev.align == t.align
            && !t.rows.first().is_some_and(|r| r.header)
        {
            prev.range.end = t.range.end;
            prev.rows.extend(t.rows.iter().cloned());
            continue;
        }
        out.push(t.clone());
    }
    out
}

fn assert_same_drawing(src: &str, a: &Document, b: &Document) {
    let (ca, cb) = (coverage(a), coverage(b));
    if ca != cb {
        let keys: std::collections::BTreeSet<_> = ca.keys().chain(cb.keys()).collect();
        let diff: Vec<String> = keys
            .into_iter()
            .filter(|k| ca.get(*k) != cb.get(*k))
            .map(|k| format!("{k:?}: parts {:?}, whole {:?}", ca.get(k), cb.get(k)))
            .collect();
        panic!("spans of {src:?} differ:\n  {}", diff.join("\n  "));
    }
    let triggers = |d: &Document| {
        let mut v: Vec<(usize, usize)> = d
            .groups
            .iter()
            .map(|g| (g.trigger.start, g.trigger.end))
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(triggers(a), triggers(b), "groups of {src:?}");
    assert_eq!(
        joined_decorations(a),
        joined_decorations(b),
        "decorations of {src:?}"
    );
    assert_eq!(a.links, b.links, "links of {src:?}");
    assert_eq!(a.tasks, b.tasks, "tasks of {src:?}");
    assert_eq!(a.code_blocks, b.code_blocks, "code blocks of {src:?}");
    assert_eq!(joined_tables(a), joined_tables(b), "tables of {src:?}");
    assert_eq!(a.frontmatter, b.frontmatter);
    assert_eq!(a.char_len, b.char_len);
}

const WORDS: &[&str] = &[
    "alpha",
    "**beta**",
    "*gamma*",
    "`delta`",
    "[link](https://example.com/x)",
    "parser",
    "render",
    "buffer",
    "~~old~~",
    "text",
    "line",
    "<https://auto.example>",
    "words",
];

fn words(r: &mut Rng, n: usize) -> String {
    (0..n)
        .map(|_| WORDS[r.below(WORDS.len())])
        .collect::<Vec<_>>()
        .join(" ")
}

fn big_quote(r: &mut Rng, bytes: usize) -> String {
    let mut s = String::new();
    while s.len() < bytes {
        match r.below(6) {
            0 => s.push_str(&format!("> - {}\n> - {}\n", words(r, 5), words(r, 6))),
            1 => s.push_str("> ```\n> let x = 1;\n> ```\n"),
            2 => s.push_str(&format!("> > nested {}\n", words(r, 4))),
            _ => s.push_str(&format!("> {}\n> {}\n", words(r, 9), words(r, 7))),
        }
        s.push_str(">\n");
    }
    s
}

fn big_paragraph(r: &mut Rng, bytes: usize) -> String {
    let mut s = String::new();
    while s.len() < bytes {
        s.push_str(&words(r, 10));
        s.push('\n');
    }
    s
}

fn big_table(r: &mut Rng, rows: usize) -> String {
    let mut s = String::from("| Name | Value | Notes |\n|------|------:|:-----:|\n");
    for i in 0..rows {
        s.push_str(&format!(
            "| item {i} | {} | {} |\n",
            r.below(100_000),
            words(r, 3)
        ));
    }
    s
}

fn big_callout(r: &mut Rng, bytes: usize) -> String {
    format!("> [!NOTE]\n{}", big_quote(r, bytes))
}

#[test]
fn large_blocks_are_stored_in_parts_and_draw_the_same() {
    let mut r = Rng::new(0xB10C_5000);
    let inputs = [
        ("quote", big_quote(&mut r, 200_000)),
        ("callout", big_callout(&mut r, 60_000)),
        ("paragraph", big_paragraph(&mut r, 200_000)),
        ("table", big_table(&mut r, 5_000)),
    ];
    for (name, src) in &inputs {
        let a = doc_with(src, &ParseOptions::default());
        let b = doc_with(src, &whole());
        assert_eq!(b.blocks.len(), 1, "{name}: one block when whole");
        assert!(
            a.blocks.len() > src.len() / 16_384,
            "{name}: {} parts",
            a.blocks.len()
        );
        // Parts cover the block line by line, touching, none longer than
        // the option allows past a line.
        assert_eq!(a.blocks[0].range.start, b.blocks[0].range.start);
        assert_eq!(a.blocks.last().unwrap().range.end, b.blocks[0].range.end);
        for w in a.blocks.windows(2) {
            assert_eq!(w[0].range.end, w[1].range.start, "{name}: parts touch");
        }
        assert_same_drawing(name, &a, &b);
    }
    // A table drawn as a grid is never cut; a code block is never cut.
    let small = big_table(&mut r, 1_000);
    assert!(small.len() > 16 * 1024);
    assert_eq!(doc_with(&small, &ParseOptions::default()).blocks.len(), 1);
    let code = format!("```\n{}```\n", "let x = compute(1, 2);\n".repeat(2_000));
    assert_eq!(doc_with(&code, &ParseOptions::default()).blocks.len(), 1);
}

/// A keystroke changes the part it is in and at most a few next to it
/// (a cut the edited line gains or loses moves the next ones until the cuts
/// fall on the same lines again; in 900 random one-character edits of 300 KB
/// blocks, 96 % changed one part and none more than eight): every other part
/// keeps its range and hash, so the view skips them when it compares parses.
#[test]
fn a_keystroke_changes_only_the_parts_near_it() {
    let mut r = Rng::new(0xB10C_5001);
    for src in [
        big_quote(&mut r, 120_000),
        big_paragraph(&mut r, 120_000),
        big_table(&mut r, 4_000),
    ] {
        let base = doc_with(&src, &ParseOptions::default());
        for k in 0..12 {
            // A place in the middle third, at a char boundary.
            let mut at = src.len() / 3 + r.below(src.len() / 3);
            while !src.is_char_boundary(at) {
                at += 1;
            }
            let mut edited = src.clone();
            edited.insert(at, if k % 2 == 0 { 'x' } else { ' ' });
            let d = doc_with(&edited, &ParseOptions::default());
            let at_char = src[..at].chars().count();
            // Old blocks mapped through the insertion of one character.
            let moved = |b: &lmte_model::BlockSpan| {
                let m = |x: usize| if x > at_char { x + 1 } else { x };
                (m(b.range.start), m(b.range.end), b.hash)
            };
            let old: std::collections::HashSet<_> = base.blocks.iter().map(moved).collect();
            let changed: Vec<&lmte_model::BlockSpan> = d
                .blocks
                .iter()
                .filter(|b| !old.contains(&(b.range.start, b.range.end, b.hash)))
                .collect();
            assert!(
                (1..=8).contains(&changed.len()),
                "{} parts changed of {}",
                changed.len(),
                d.blocks.len()
            );
            // All of them near the edit (parts are 2-16 KB).
            for b in &changed {
                let near =
                    b.range.start <= at_char + 64 * 1024 && at_char <= b.range.end + 64 * 1024;
                assert!(near, "part {:?} changed by an edit at {at_char}", b.range);
            }
        }
    }
}

const PIECES: &[&str] = &[
    "> a **b** c\n",
    "> > nested *it*\n",
    "> - item\n",
    "> - [ ] task `x`\n",
    ">\n",
    "> [!WARNING]\n",
    "> ```\n> code\n> ```\n",
    "> | a | b |\n> |---|---|\n> | 1 | 2 |\n",
    "lazy line\n",
    "plain words with [link](https://example.com) and <https://auto.example>\n",
    "*emphasis\nacross lines*\n",
    "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n",
    "| 5 | 6 |\n",
    "[ref]: https://example.com/ref\n",
    "see [ref] here\n",
    "Setext\n---\n",
    "```\nfenced\n```\n",
    "    indented code\n",
    "# Heading\n",
    "\n",
];

/// Random documents of every shape, cut into parts of a few bytes or kept
/// whole: the parse keeps its contract (every item inside its block, checked
/// by `common::check`) and draws the same.
#[test]
fn parts_draw_the_same() {
    let mut r = Rng::new(0xB10C_5002);
    for case in 0..3000 {
        let mut src = String::new();
        for _ in 0..1 + r.below(40) {
            src.push_str(PIECES[r.below(PIECES.len())]);
        }
        let bytes = [8, 16, 32, 200][case % 4];
        let opts = ParseOptions {
            split_block_bytes: bytes,
            max_table_rows: [1, 2, 2000][case % 3],
            ..Default::default()
        };
        let whole_opts = ParseOptions {
            split_block_bytes: usize::MAX,
            ..opts.clone()
        };
        let a = lmte_md::parse(&src, &opts).expect("parse");
        check(&src, &a);
        let b = lmte_md::parse(&src, &whole_opts).expect("parse");
        assert_same_drawing(&src, &a, &b);
        for w in a.blocks.windows(2) {
            assert!(w[0].range.end <= w[1].range.start, "blocks of {src:?}");
        }
    }
}
