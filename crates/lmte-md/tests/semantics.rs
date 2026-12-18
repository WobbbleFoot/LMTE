//! Targeted behaviour: callout kinds, heading levels, reveal triggers as the view
//! uses them, side-table lookups and block hashing.

mod common;

use common::doc;
use lmte_md::{ParseOptions, ParsePanicked, find_bare_urls, parse};
use lmte_model::{CalloutKind, Document, Role};

/// `(start, end)` of the spans with `role`.
fn spans_with(d: &Document, role: Role) -> Vec<(usize, usize)> {
    d.spans
        .iter()
        .filter(|s| s.role == role)
        .map(|s| (s.range.start, s.range.end))
        .collect()
}

#[test]
fn every_callout_kind_any_case() {
    for (word, kind) in [
        ("NOTE", CalloutKind::Note),
        ("tip", CalloutKind::Tip),
        ("Important", CalloutKind::Important),
        ("WARNING", CalloutKind::Warning),
        ("caution", CalloutKind::Caution),
    ] {
        let src = format!("> [!{word}]\n> body\n");
        let d = doc(&src);
        assert_eq!(
            spans_with(&d, Role::Callout(kind)),
            [(0, src.len())],
            "{word}"
        );
        assert_eq!(
            spans_with(&d, Role::CalloutTitle(kind)),
            [(4, 4 + word.len())]
        );
    }
    // Not a callout: unknown type, or text after the marker.
    for src in ["> [!NOTES]\n> x\n", "> [!NOTE] title\n> x\n", "[!NOTE]\n"] {
        let d = doc(src);
        assert!(
            !d.spans
                .iter()
                .any(|s| matches!(s.role, Role::Callout(_) | Role::CalloutTitle(_))),
            "{src:?}"
        );
    }
}

#[test]
fn heading_levels_and_non_headings() {
    for n in 1..=6u8 {
        let src = format!("{} h\n", "#".repeat(n as usize));
        assert_eq!(spans_with(&doc(&src), Role::Heading(n)), [(0, src.len())]);
    }
    for src in [
        "####### seven\n",
        "#hashtag\n",
        "\\# escaped\n",
        "    # code\n",
    ] {
        let d = doc(src);
        assert!(
            !d.spans.iter().any(|s| matches!(s.role, Role::Heading(_))),
            "{src:?}"
        );
    }
}

#[test]
fn reveal_triggers_follow_the_caret_rules() {
    // Block markers reveal for the caret's line, not the next one.
    let src = "# Title\nnext\n";
    let d = doc(src);
    let hash = d
        .spans
        .iter()
        .find(|s| s.role == Role::Hidden)
        .expect("hidden #");
    let g = hash.group.expect("group");
    for caret in [0, 3, 7] {
        assert!(d.groups_at(caret).any(|x| x == g), "caret {caret}");
    }
    assert!(!d.groups_at(8).any(|x| x == g), "start of the next line");

    // Inline markers reveal while the caret touches the construct.
    let src = "a **bold** b";
    let d = doc(src);
    let g = d
        .spans
        .iter()
        .find(|s| s.role == Role::Hidden)
        .and_then(|s| s.group)
        .expect("g");
    assert!(!d.groups_at(1).any(|x| x == g));
    for caret in 2..=10 {
        assert!(d.groups_at(caret).any(|x| x == g), "caret {caret}");
    }
    assert!(!d.groups_at(11).any(|x| x == g));

    // Fence lines reveal anywhere in the block, including its last line's end.
    let src = "```\ncode\n```\nafter\n";
    let d = doc(src);
    let g = d
        .spans
        .iter()
        .find(|s| s.role == Role::Hidden)
        .and_then(|s| s.group)
        .expect("g");
    for caret in [0, 4, 8, 12] {
        assert!(d.groups_at(caret).any(|x| x == g), "caret {caret}");
    }
    assert!(!d.groups_at(13).any(|x| x == g));
}

#[test]
fn every_hidden_line_collapses_only_when_whole() {
    // Fence and frontmatter lines are hidden together with their line break.
    let src = "---\nk: v\n---\n```\nx\n```\n";
    let d = doc(src);
    let hidden = spans_with(&d, Role::Hidden);
    assert_eq!(hidden, [(0, 4), (9, 13), (13, 17), (19, 23)]);
    // A closing fence on the last line without a line break is hidden up to the end.
    let d = doc("```\nx\n```");
    assert_eq!(spans_with(&d, Role::Hidden), [(0, 4), (6, 9)]);
}

#[test]
fn side_table_lookups() {
    let src = "- [ ] one [two](https://t.org)\n- [x] three\n";
    let d = doc(src);
    assert_eq!(d.task_at(2).map(|(i, _)| i), Some(0));
    assert_eq!(d.task_at(4).map(|(i, t)| (i, t.checked)), Some((0, false)));
    assert_eq!(d.task_at(5), None);
    assert_eq!(d.task_at(33).map(|(i, t)| (i, t.checked)), Some((1, true)));
    let link = d.link_at(11).expect("link");
    assert_eq!(link.dest, "https://t.org");
    assert_eq!(link.text, 11..14);
    assert!(d.link_at(9).is_none());
}

#[test]
fn block_hashes_are_relative_and_change_with_content() {
    let base = "# A\n\n- [ ] task\n\n| a |\n|---|\n| 1 |\n\n```rs\nx\n```\n";
    let d1 = doc(base);
    // Moving every block down: identical hashes.
    let moved = format!("Intro paragraph.\n\n{base}");
    let d2 = doc(&moved);
    let h1: Vec<u64> = d1.blocks.iter().map(|b| b.hash).collect();
    let h2: Vec<u64> = d2.blocks.iter().skip(1).map(|b| b.hash).collect();
    assert_eq!(h1, h2);
    // Moving by multi-byte text changes byte offsets but not character-relative ones.
    let moved = format!("😀 é\n\n{base}");
    let h3: Vec<u64> = doc(&moved).blocks.iter().skip(1).map(|b| b.hash).collect();
    assert_eq!(h1, h3);
    // A changed block changes only its own hash.
    let toggled = base.replace("[ ]", "[x]");
    let d4 = doc(&toggled);
    let changed: Vec<usize> = (0..d1.blocks.len())
        .filter(|&i| d1.blocks[i].hash != d4.blocks[i].hash)
        .collect();
    assert_eq!(changed, [1]);
    // A span change without a text change (a definition elsewhere) is detected too.
    let a = doc("[x][r]\n\n[r]: /one\n");
    let b = doc("[x][r]\n\n[r]: /two\n");
    assert_ne!(a.blocks[0].hash, b.blocks[0].hash);
    let a = doc("[x][r]\n");
    let b = doc("[x][r]\n\n[r]: /one\n");
    assert_ne!(
        a.blocks[0].hash, b.blocks[0].hash,
        "reference resolved by a later definition"
    );
}

#[test]
fn blocks_cover_top_level_constructs_only() {
    let src = "# H\n\n\npara\nline\n\n- a\n- b\n\n\n> q\n";
    let d = doc(src);
    let ranges: Vec<_> = d.blocks.iter().map(|b| b.range.clone()).collect();
    assert_eq!(ranges, [0..4, 6..16, 17..25, 27..31]);
}

#[test]
fn empty_and_whitespace_documents() {
    for src in ["", "\n", "\r\n", "   ", "\n\n\n", "\t\n \n"] {
        let d = parse(src, &ParseOptions::default()).expect("no panic");
        common::check(src, &d);
        assert!(d.spans.is_empty(), "{src:?}");
        assert_eq!(d.char_len, src.chars().count());
    }
}

#[test]
fn default_options_and_error_type() {
    let o = ParseOptions::default();
    assert_eq!(
        (o.max_depth, o.max_table_rows, o.max_table_cells),
        (32, 2_000, 20_000)
    );
    assert_eq!(ParsePanicked, ParsePanicked);
}

#[test]
fn find_bare_urls_is_plain_text_only() {
    // The public finder works on a run of text and knows nothing of Markdown: a
    // backtick is an ordinary URL character and `](x)` balances its parentheses.
    let t = "`https://a.org` [https://b.org](x)";
    let r: Vec<&str> = find_bare_urls(t).into_iter().map(|r| &t[r]).collect();
    assert_eq!(r, ["https://a.org`", "https://b.org](x)"]);
}

#[test]
fn depth_cap_counts_quotes_and_lists_together() {
    let opts = ParseOptions {
        max_depth: 4,
        ..Default::default()
    };
    // quote, list, quote, list = 4 containers: all rendered.
    let d = common::doc_with("> - > - x\n", &opts);
    assert!(!d.depth_capped);
    assert_eq!(spans_with(&d, Role::Hidden).len(), 2);
    // A fifth container is plain text.
    let d = common::doc_with("> - > - > x\n", &opts);
    assert!(d.depth_capped);
    assert_eq!(spans_with(&d, Role::Hidden).len(), 2);
}

#[test]
fn role_depths_clamp_at_the_role_cap() {
    let src: String = (0..12)
        .map(|i| format!("{}- d{i}\n", "  ".repeat(i)))
        .collect();
    let d = doc(&src);
    let depths: Vec<u8> = d
        .spans
        .iter()
        .filter_map(|s| match s.role {
            Role::ListItem(n) => Some(n),
            _ => None,
        })
        .collect();
    assert_eq!(depths, [1, 2, 3, 4, 5, 6, 7, 8]);
    let src = format!("{} q\n", ">".repeat(12));
    let d = doc(&src);
    assert_eq!(spans_with(&d, Role::Quote(8)), [(0, src.len())]);
}

#[test]
fn setext_headings_whose_text_starts_with_a_hash() {
    // (source, offset of the '#' that is heading text, underline)
    for (src, hash_at, underline) in [
        ("#1 priority\n===\n", 0, "==="),
        ("#tag\n---\n", 0, "---"),
        ("####### seven\n===\n", 0, "==="),
        ("#a\nb\n===\n", 0, "==="),
        ("-  #a\n   ---\n", 3, "---"),
        ("> #| x |\n>===\n", 2, "==="),
        ("#hashtag\n===", 0, "==="),
    ] {
        let d = doc(src);
        let covered = |role: Role, i: usize| {
            d.spans
                .iter()
                .any(|s| s.role == role && s.range.start <= i && i < s.range.end)
        };
        assert!(
            !covered(Role::Hidden, hash_at),
            "{src:?}: '#' is heading text"
        );
        let u = src.rfind(underline).unwrap();
        for i in u..u + underline.len() {
            assert!(covered(Role::Hidden, i), "{src:?}: underline offset {i}");
        }
        let level = if underline.starts_with('=') { 1 } else { 2 };
        assert!(covered(Role::Heading(level), hash_at), "{src:?}");
        assert!(
            !covered(Role::Heading(level), u),
            "{src:?}: underline is no heading text"
        );
    }
    // ATX headings are unchanged, including in containers.
    for (src, hidden_to) in [("# a\n", 2), ("> # a\n", 4), ("- # a\n", 4)] {
        let d = doc(src);
        let start = src.find('#').unwrap();
        for i in start..hidden_to {
            assert!(
                d.spans
                    .iter()
                    .any(|s| s.role == Role::Hidden && s.range.start <= i && i < s.range.end),
                "{src:?}: offset {i}"
            );
        }
    }
}
