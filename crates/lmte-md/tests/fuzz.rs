//! Seeded random inputs from a grammar of Markdown fragments: 20,000 documents, each
//! parsed without panicking and checked against every invariant in `common::check`,
//! plus determinism and an independent check of the character offsets.

mod common;

use common::{Rng, check};
use lmte_md::{ParseOptions, parse};
use lmte_model::{Document, LinkKind, Role};

/// Fragments chosen to collide: container markers, inline delimiters, links, tables,
/// fences, line endings and awkward Unicode (multi-byte, combining, NUL, separators).
const FRAGMENTS: &[&str] = &[
    "# ",
    "## ",
    "###### ",
    "####### ",
    " #",
    "#",
    "- ",
    "* ",
    "+ ",
    "1. ",
    "2) ",
    "10. ",
    "> ",
    ">",
    "> > ",
    "[!NOTE]",
    "[!TIP]\n",
    "[!warning]",
    "[!CAUTION] x",
    "[ ] ",
    "[x] ",
    "[X]",
    "```",
    "```rust\n",
    "~~~",
    "    ",
    "\t",
    "  ",
    " ",
    "---",
    "***",
    "___",
    "===",
    "|",
    "| a ",
    "|---|",
    "|:-:|",
    ":--",
    "--:",
    "**",
    "*",
    "__",
    "_",
    "~~",
    "~",
    "`",
    "``",
    "[",
    "]",
    "](",
    ")",
    "(",
    "<",
    ">",
    "![",
    "[^1]",
    "[^1]: https://f.example",
    "[r]",
    "[r]: https://r.example",
    "[r][]",
    "<https://a.example>",
    "<me@b.example>",
    "http://",
    "https://",
    "www.",
    "example.com",
    "/path_(x)",
    "?q=1&amp;",
    "&amp;",
    "&#x1F600;",
    "\\",
    "\\*",
    "\\\n",
    "  \n",
    "<b>",
    "</b>",
    "<div>\n",
    "</div>",
    "<!-- c -->",
    "$x$",
    "$$",
    "word",
    "Text ",
    "more text",
    "x",
    "é",
    "€",
    "😀",
    "e\u{301}",
    "日本語",
    "\u{2028}",
    "\u{2029}",
    "\0",
    "\u{7}",
    "\u{feff}",
    "\u{a0}",
    "\n",
    "\n",
    "\n",
    "\n\n",
    "\r\n",
    "\r",
    "\r\n\r\n",
    // Composite fragments, so tables, tasks and deep nesting actually occur.
    "\n| a | b |\n|---|:-:|\n| 1 | 2 |\n",
    "\n| h |\n|---|\n",
    "| x | y | z |\n",
    "\n|-|-|\n",
    "\n- [ ] task\n",
    "\n- [x] done\n  - [ ] sub\n",
    "\n> > > > > deep\n",
    "\n- - - - - - x\n",
    "\n> - > - > - q\n",
    "\n1. a\n   1. b\n      1. c\n         1. d\n",
    "\n```\ncode\n```\n",
    "\n> [!NOTE]\n> body\n",
    "\n---\n",
    "\n    indented\n",
];

/// `LMTE_MD_FUZZ_SEED` / `LMTE_MD_FUZZ_N` override the seed and the case count, for
/// longer local campaigns; the defaults are what CI runs.
fn knob(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn generate(r: &mut Rng) -> String {
    let n = 1 + r.below(60);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(FRAGMENTS[r.below(FRAGMENTS.len())]);
        if r.below(6) == 0 {
            s.push('\n');
        }
    }
    s
}

/// Checks offsets against the source independently of the parser's own conversion:
/// texts recovered by character offset must match what the constructs say they are.
fn offsets_agree(src: &str, d: &Document) {
    let chars: Vec<char> = src.chars().collect();
    let text = |r: &std::ops::Range<usize>| -> String { chars[r.start..r.end].iter().collect() };
    for s in &d.spans {
        let t = text(&s.range);
        match s.role {
            Role::CalloutTitle(k) => {
                assert!(
                    t.eq_ignore_ascii_case(k.title()),
                    "callout title {t:?} for {k:?} in {src:?}"
                );
            }
            Role::Heading(_) | Role::Quote(_) | Role::ListItem(_) | Role::Callout(_) => {}
            _ => {}
        }
    }
    for l in &d.links {
        let full = text(&l.full);
        match l.kind {
            LinkKind::Bare => {}
            LinkKind::Autolink => {
                assert!(
                    full.starts_with('<') && full.ends_with('>'),
                    "{full:?} in {src:?}"
                );
            }
            LinkKind::Inline | LinkKind::Reference => {
                assert!(full.starts_with('['), "{full:?} in {src:?}");
            }
        }
    }
    for t in &d.tables {
        for r in &t.rows {
            if r.delimiter {
                for c in &r.cells {
                    let cell = text(c);
                    assert!(
                        // pulldown-cmark also accepts a lone `:` as a delimiter cell.
                        cell.chars().all(|ch| matches!(ch, '-' | ':' | ' ' | '\t')),
                        "delimiter cell {cell:?} in {src:?}"
                    );
                }
            }
        }
    }
}

/// Random edits of realistic documents: fragments inserted, characters deleted.
#[test]
fn random_edits_of_agent_documents() {
    const BASE: &str = "---\ntitle: t\n---\n\n# Plan\n\nSome **bold** text with [a link](https://x.org) and www.ex.com.\n\n- [ ] one\n- [x] two\n  1. nested `code`\n\n> [!WARNING]\n> Careful *here*.\n> > deeper\n\n| a | b |\n|:--|--:|\n| 1 | 2 |\n\n```rust\nfn x() {}\n```\n\n***\n\n[ref]: https://r.example\n";
    let mut r = Rng::new(knob("LMTE_MD_FUZZ_SEED", 0xed17));
    for i in 0..knob("LMTE_MD_FUZZ_N", 5_000) as usize {
        let mut src: Vec<char> = BASE.chars().collect();
        for _ in 0..1 + r.below(6) {
            let at = r.below(src.len() + 1);
            if r.below(3) == 0 && !src.is_empty() {
                let n = (1 + r.below(8)).min(src.len() - at.min(src.len() - 1));
                let a = at.min(src.len() - 1);
                src.drain(a..(a + n).min(src.len()));
            } else {
                let frag: Vec<char> = FRAGMENTS[r.below(FRAGMENTS.len())].chars().collect();
                src.splice(at..at, frag);
            }
        }
        let src: String = src.into_iter().collect();
        let d = parse(&src, &ParseOptions::default())
            .unwrap_or_else(|_| panic!("parse panicked on edit case {i}: {src:?}"));
        check(&src, &d);
        offsets_agree(&src, &d);
    }
}

#[test]
fn twenty_thousand_random_documents() {
    let mut r = Rng::new(knob("LMTE_MD_FUZZ_SEED", 0x1d3a_5eed_cafe_f00d));
    let cases = knob("LMTE_MD_FUZZ_N", 20_000) as usize;
    let opts = ParseOptions::default();
    let tight = ParseOptions {
        max_depth: 3,
        max_table_rows: 2,
        max_table_cells: 4,
        // Lists of more than a few items are split into item blocks.
        split_list_bytes: 64,
        // Blocks too: parts of 8 to 64 bytes.
        split_block_bytes: 64,
    };
    let mut stats = [0usize; 6];
    for i in 0..cases {
        let src = generate(&mut r);
        let o = if i % 5 == 0 { &tight } else { &opts };
        let d = match parse(&src, o) {
            Ok(d) => d,
            Err(_) => panic!("parse panicked on case {i}: {src:?}"),
        };
        check(&src, &d);
        offsets_agree(&src, &d);
        if i % 10 == 0 {
            assert_eq!(
                parse(&src, o).ok().as_ref(),
                Some(&d),
                "nondeterministic: {src:?}"
            );
        }
        stats[0] += d.spans.len();
        stats[1] += d.links.len();
        stats[2] += d.tasks.len();
        stats[3] += d.tables.len();
        stats[4] += d.code_blocks.len();
        stats[5] += usize::from(d.depth_capped);
    }
    println!(
        "fuzz: {} spans, {} links, {} tasks, {} tables, {} code blocks, {} capped documents",
        stats[0], stats[1], stats[2], stats[3], stats[4], stats[5]
    );
    // The grammar must actually exercise the constructs.
    assert!(stats.iter().all(|&n| n > 0), "{stats:?}");
}

/// Random line-oriented documents: whole Markdown lines, mixed line endings.
#[test]
fn random_line_documents() {
    const LINES: &[&str] = &[
        "# Title",
        "Setext",
        "===",
        "---",
        "- item",
        "  - nested",
        "    - deeper",
        "1. one",
        "- [ ] task",
        "- [x] done",
        "> quote",
        "> > deep",
        "> [!NOTE]",
        "> - in quote",
        "```",
        "```js",
        "code();",
        "~~~",
        "| a | b |",
        "|---|:-:|",
        "| 1 | 2 |",
        "a | b",
        "",
        "**bold** *it* `code` [l](u) <https://x.y> www.w.com",
        "    indented",
        "<div>",
        "</div>",
        "[d]: https://d.example 'T'",
        "![i](p.png)",
        "***",
        "text\\",
        "plain words here",
        "> | t |",
        "> |---|",
        "- | t |",
        "  |---|",
        "e\u{301} 😀 日本",
        "\t- tab",
    ];
    const ENDS: &[&str] = &["\n", "\r\n", "\r"];
    let mut r = Rng::new(knob("LMTE_MD_FUZZ_SEED", 42));
    for i in 0..knob("LMTE_MD_FUZZ_N", 5_000) as usize {
        let mut src = String::new();
        if r.below(8) == 0 {
            src.push_str("---\nk: v\n---\n");
        }
        for _ in 0..r.below(40) {
            src.push_str(LINES[r.below(LINES.len())]);
            src.push_str(ENDS[r.below(ENDS.len())]);
        }
        let d = parse(&src, &ParseOptions::default())
            .unwrap_or_else(|_| panic!("parse panicked on line case {i}: {src:?}"));
        check(&src, &d);
        offsets_agree(&src, &d);
    }
}
