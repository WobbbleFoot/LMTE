//! Hostile and large input: deep nesting, huge tables, long runs of delimiter
//! characters and a 1 MB agent-style document. Every result must satisfy the
//! invariants in `common::check`; none may panic.
//!
//! Run `cargo test --release -p lmte-md --test hostile -- --nocapture` for the timings.

mod common;

use common::{Rng, check, doc, doc_with};
use lmte_md::{ParseOptions, parse};
use lmte_model::{DecorationKind, MAX_ROLE_DEPTH, Role};
use std::time::{Duration, Instant};

/// Debug builds are an order of magnitude slower; this only catches blow-ups
/// (quadratic behaviour), not small regressions.
const CEILING: Duration = Duration::from_secs(20);

fn timed(label: &str, src: &str) -> lmte_model::Document {
    let t = Instant::now();
    let d = parse(src, &ParseOptions::default()).expect("no panic");
    let el = t.elapsed();
    println!("{label}: {} bytes parsed in {el:?}", src.len());
    assert!(el < CEILING, "{label} took {el:?}");
    check(src, &d);
    d
}

fn max_role_depth(d: &lmte_model::Document) -> u8 {
    d.spans
        .iter()
        .filter_map(|s| match s.role {
            Role::Quote(n) | Role::ListItem(n) => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn thousand_level_nested_list() {
    let src: String = (0..1000)
        .map(|i| format!("{}- item {i}\n", "  ".repeat(i)))
        .collect();
    let d = timed("1000-level list (indented)", &src);
    assert!(d.depth_capped);
    assert!(max_role_depth(&d) <= MAX_ROLE_DEPTH);
    let bullets = d
        .decorations
        .iter()
        .filter(|x| matches!(x.kind, DecorationKind::Bullet { .. }))
        .count();
    assert_eq!(bullets, 32, "only the first max_depth levels get bullets");
    // Line 0 is depth 1; line 31 is depth 32 (clamped to 8); every deeper line keeps
    // the role of the deepest rendered item.
    assert!(
        d.spans
            .iter()
            .any(|s| s.role == Role::ListItem(MAX_ROLE_DEPTH))
    );
}

#[test]
fn thousand_level_nested_list_on_one_line() {
    let src = format!("{}x\n", "- ".repeat(1000));
    let d = timed("1000-level list (one line)", &src);
    assert!(d.depth_capped);
    let bullets = d
        .decorations
        .iter()
        .filter(|x| matches!(x.kind, DecorationKind::Bullet { .. }))
        .count();
    assert_eq!(bullets, 32);
}

#[test]
fn thousand_level_nested_blockquote() {
    let src = format!("{} deep\n", ">".repeat(1000));
    let d = timed("1000-level quote (one line)", &src);
    assert!(d.depth_capped);
    let hidden = d.spans.iter().filter(|s| s.role == Role::Hidden).count();
    assert_eq!(
        hidden, 32,
        "the first 32 `>` are hidden, the rest are plain text"
    );
    assert!(max_role_depth(&d) <= MAX_ROLE_DEPTH);

    let src: String = (1..=1000)
        .map(|i| format!("{} q{i}\n", ">".repeat(i)))
        .collect();
    let d = timed("1000-level quote (one level per line)", &src);
    assert!(d.depth_capped);
    assert!(max_role_depth(&d) <= MAX_ROLE_DEPTH);
    // One bar per rendered level. The 30 KB quote is stored in parts
    // (`ParseOptions::split_block_bytes`) and each part has its piece of
    // every bar crossing it: pieces that meet at a part boundary with the
    // same depth are one bar.
    let pieces: Vec<(usize, usize, u8)> = d
        .decorations
        .iter()
        .filter_map(|x| match x.kind {
            DecorationKind::QuoteBar { depth } => Some((x.range.start, x.range.end, depth)),
            _ => None,
        })
        .collect();
    assert!(d.blocks.len() > 1, "stored in parts");
    let mut joins = 0;
    for b in &d.blocks[1..] {
        let at = b.range.start;
        for depth in 1..=MAX_ROLE_DEPTH {
            let ending = pieces.iter().filter(|p| p.1 == at && p.2 == depth).count();
            let starting = pieces.iter().filter(|p| p.0 == at && p.2 == depth).count();
            joins += ending.min(starting);
        }
    }
    assert_eq!(pieces.len() - joins, 32);
}

#[test]
fn thousand_level_mixed_nesting() {
    let src: String = (0..1000)
        .map(|i| {
            let prefix: String = (0..i)
                .map(|k| if k % 2 == 0 { "> " } else { "- " })
                .collect();
            format!("{prefix}x {i}\n")
        })
        .collect();
    let d = timed("1000-level quote/list mix", &src);
    assert!(d.depth_capped);
    assert!(max_role_depth(&d) <= MAX_ROLE_DEPTH);
}

#[test]
fn ten_thousand_row_table_is_oversized() {
    let mut src = String::from("| a | b | c |\n|---|:-:|--:|\n");
    for i in 0..10_000 {
        src.push_str(&format!("| {i} | **b{i}** | [l](https://x.org/{i}) |\n"));
    }
    let d = timed("10,000-row table", &src);
    // Stored in parts (`ParseOptions::split_block_bytes`): one oversized
    // table per part, together the whole table.
    assert!(d.tables.len() > 1);
    assert_eq!(d.tables.len(), d.blocks.len());
    assert!(d.tables.iter().all(|t| t.oversized));
    assert_eq!(d.tables.iter().map(|t| t.rows.len()).sum::<usize>(), 10_002);
    assert_eq!(d.tables[0].range.start, 0);
    assert_eq!(d.tables.last().unwrap().range.end, d.char_len);
    for w in d.tables.windows(2) {
        assert_eq!(w[0].range.end, w[1].range.start);
    }
    assert!(
        !d.decorations
            .iter()
            .any(|x| matches!(x.kind, DecorationKind::TableGrid { .. }))
    );
    assert!(!d.spans.iter().any(|s| s.role == Role::Transparent));
    // Styled source: inline styles and links still apply.
    assert_eq!(d.links.len(), 10_000);
    assert!(d.spans.iter().any(|s| s.role == Role::Strong));
}

#[test]
fn table_just_under_the_caps_is_aligned() {
    let mut src = String::from("| a |\n|---|\n");
    for i in 0..1_999 {
        src.push_str(&format!("| {i} |\n"));
    }
    let d = timed("2,000-row table", &src);
    assert!(!d.tables[0].oversized);
    assert!(
        d.decorations
            .iter()
            .any(|x| matches!(x.kind, DecorationKind::TableGrid { table: 0 }))
    );
    // 10,001 columns: the header alone is under the 20,000-cell cap, one body row is over.
    let head = format!("{}|\n{}|\n", "| c ".repeat(10_001), "|---".repeat(10_001));
    let d = timed("10,001-column header", &head);
    assert!(!d.tables[0].oversized);
    let wide = format!("{head}{}|\n", "| 1 ".repeat(10_001));
    let d = timed("10,001-column table", &wide);
    assert!(d.tables[0].oversized, "over the cell cap");
}

#[test]
fn long_runs_of_delimiters() {
    for c in [
        '[', '*', '<', '`', ']', '_', '~', '>', '#', '|', '!', '(', '\\', '-',
    ] {
        let src: String = std::iter::repeat_n(c, 10_000).collect();
        timed(&format!("10,000 x {c:?}"), &src);
        let src: String = std::iter::repeat_n(format!("{c}a"), 10_000).collect();
        timed(&format!("10,000 x \"{c}a\""), &src);
    }
}

#[test]
fn deeply_nested_inline_constructs() {
    let src = format!("{}x{}\n", "*a ".repeat(5000), " b*".repeat(5000));
    timed("5,000 nested emphasis", &src);
    let src = format!("{}x{}\n", "[".repeat(5000), "](u)".repeat(5000));
    timed("5,000 nested link brackets", &src);
    let src = format!("{}x{}\n", "![".repeat(5000), "](u)".repeat(5000));
    timed("5,000 nested images", &src);
    let src = "`a` ".repeat(50_000);
    timed("50,000 code spans", &src);
    let src = "\\* ".repeat(50_000);
    timed("50,000 escapes", &src);
}

#[test]
fn many_small_blocks() {
    let src = "# h\n\n> q\n\n- a\n\n---\n\n".repeat(20_000);
    let d = timed("80,000 blocks", &src);
    assert_eq!(d.blocks.len(), 80_000);
}

#[test]
fn long_single_line_with_urls() {
    let src = "see https://example.com/path and www.example.org, ".repeat(5_000);
    let d = timed("250 KB single line", &src);
    assert_eq!(d.links.len(), 10_000);
}

#[test]
fn unclosed_constructs_everywhere() {
    let src = "```\n".repeat(5000) + &"---\n".repeat(5000) + &"> [!NOTE]\n".repeat(5000);
    timed("unclosed fences, rules, callouts", &src);
    let src = "| a |\n|---|\n".repeat(5000);
    timed("5,000 header-only tables", &src);
    let src = "[a]: <".repeat(10_000);
    timed("broken definitions", &src);
}

#[test]
fn control_characters_and_nul() {
    let src: String = (0u8..32)
        .map(|b| format!("# h{}\n- {}x\n", b as char, b as char))
        .collect::<String>()
        .repeat(100);
    timed("control characters", &src);
    let src = "a\0b **\0** `\0` [\0](\0)\n".repeat(1000);
    timed("NUL bytes", &src);
}

/// A realistic agent-written document: frontmatter, headings, prose with inline
/// styles and links, task lists, numbered steps with nested bullets, code, tables,
/// callouts, quotes and rules.
fn agent_document(target: usize, seed: u64) -> String {
    let words = [
        "parser",
        "span",
        "tag",
        "buffer",
        "view",
        "offset",
        "group",
        "reveal",
        "block",
        "table",
        "agent",
        "render",
        "caret",
        "line",
        "cache",
        "edit",
        "diff",
        "slice",
        "plan",
        "review",
        "café",
        "naïve",
        "über",
        "日本語",
        "😀",
    ];
    let mut r = Rng::new(seed);
    let w = |r: &mut Rng| words[r.below(words.len())];
    let mut s = String::from("---\ntitle: Agent plan\nowner: lmte\ntags: [md, gtk]\n---\n\n");
    let mut n = 0;
    while s.len() < target {
        n += 1;
        s.push_str(&format!("## {n}. {} and {}\n\n", w(&mut r), w(&mut r)));
        for _ in 0..2 {
            let mut p = Vec::new();
            for _ in 0..30 + r.below(30) {
                let x = w(&mut r);
                p.push(match r.below(40) {
                    0 | 1 => format!("**{x}**"),
                    2 => format!("*{x}*"),
                    3 => format!("`{x}()`"),
                    4 => format!("[{x}](https://docs.example.com/{n}/{x})"),
                    5 => format!("https://example.org/{x}?q={n}"),
                    6 => format!("~~{x}~~"),
                    7 => format!("[{x}][ref{}]", r.below(5)),
                    _ => x.to_string(),
                });
            }
            s.push_str(&p.join(" "));
            s.push_str("\n\n");
        }
        for _ in 0..5 {
            let mark = if r.below(2) == 0 { "[ ]" } else { "[x]" };
            s.push_str(&format!("- {mark} {} `{}`\n", w(&mut r), w(&mut r)));
        }
        s.push('\n');
        for i in 1..=3 {
            s.push_str(&format!(
                "{i}. step **{}**\n   - nested {}\n",
                w(&mut r),
                w(&mut r)
            ));
        }
        s.push_str("\n```rust\nfn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n```\n\n");
        s.push_str("| Name | Kind | Notes |\n|:-----|:----:|------:|\n");
        for i in 0..6 {
            s.push_str(&format!(
                "| `{}` | {} | see [doc](https://x.dev/{i}) |\n",
                w(&mut r),
                w(&mut r)
            ));
        }
        s.push_str(&format!(
            "\n> [!WARNING]\n> Keep the {} rule.\n\n> quoted *{}*\n> > nested\n\n---\n\n",
            w(&mut r),
            w(&mut r)
        ));
        if n % 10 == 0 {
            for k in 0..5 {
                s.push_str(&format!(
                    "[ref{k}]: https://refs.example.com/{k} \"Ref {k}\"\n"
                ));
            }
            s.push('\n');
        }
    }
    s
}

#[test]
fn one_megabyte_agent_document() {
    let src = agent_document(1_000_000, 0x5eed);
    assert!(src.len() >= 1_000_000);
    // Warm up, then take the best of a few runs (other processes share the machine).
    let opts = ParseOptions::default();
    let _ = parse(&src, &opts).expect("no panic");
    let mut best = Duration::MAX;
    let mut d = None;
    for _ in 0..3 {
        let t = Instant::now();
        let r = parse(&src, &opts).expect("no panic");
        best = best.min(t.elapsed());
        d = Some(r);
    }
    let d = d.expect("parsed");
    println!(
        "1 MB agent document: {} bytes, {} chars, best parse {best:?}; {} spans, {} groups, \
         {} decorations, {} links, {} tasks, {} code blocks, {} tables, {} blocks",
        src.len(),
        d.char_len,
        d.spans.len(),
        d.groups.len(),
        d.decorations.len(),
        d.links.len(),
        d.tasks.len(),
        d.code_blocks.len(),
        d.tables.len(),
        d.blocks.len()
    );
    assert!(best < CEILING);
    check(&src, &d);
    assert!(d.frontmatter.is_some());
    assert!(!d.depth_capped);
    assert!(d.tables.iter().all(|t| !t.oversized));
    assert!(
        d.code_blocks
            .iter()
            .all(|c| c.lang.as_deref() == Some("rust"))
    );
    // Parsing is deterministic.
    assert_eq!(parse(&src, &opts).expect("no panic"), d);
}

#[test]
fn hostile_results_are_identical_across_runs() {
    let src = format!("{}{}", ">".repeat(500), "- [ ] **x** ".repeat(500));
    assert_eq!(doc(&src), doc(&src));
    let opts = ParseOptions {
        max_depth: 3,
        max_table_rows: 1,
        max_table_cells: 1,
        split_list_bytes: 16,
        split_block_bytes: 16,
    };
    let d = doc_with("> > > > > x\n\n| a |\n|---|\n| 1 |\n", &opts);
    assert!(d.depth_capped);
    assert!(d.tables[0].oversized);
}

/// Rules that look like the start of a YAML block but never close one: with
/// pulldown-cmark's metadata blocks each scanned to the end of the file.
#[test]
fn many_unclosed_metadata_fences() {
    timed(
        "1 MB of `---<tab>` lines",
        &"---\t\n# x\n".repeat(1_000_000 / 9),
    );
    timed(
        "the same after a `---` opening",
        &format!("---\n{}", "k: v\n---\t\n".repeat(100_000)),
    );
}
