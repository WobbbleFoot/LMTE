mod common;

use common::{Rng, check, run, run_changed};
use lmte_edit::{Selection, set_heading};
use pulldown_cmark::{Event, Parser, Tag};

fn h(level: u8, m: &str) -> String {
    run(m, |t, s| set_heading(t, s, level))
}

fn unchanged(level: u8, m: &str) {
    let (out, changed) = run_changed(m, |t, s| set_heading(t, s, level));
    assert!(!changed, "expected no change for {m:?}, got {out:?}");
}

/// (start of heading range, level) for every heading pulldown-cmark sees.
fn headings(text: &str) -> Vec<(usize, u8)> {
    Parser::new_ext(text, common::options())
        .into_offset_iter()
        .filter_map(|(e, r)| match e {
            Event::Start(Tag::Heading { level, .. }) => Some((r.start, level as u8)),
            _ => None,
        })
        .collect()
}

#[test]
fn paragraph_to_heading_and_back() {
    assert_eq!(h(1, "fo‸o"), "# fo‸o");
    assert_eq!(h(2, "fo‸o"), "## fo‸o");
    assert_eq!(h(6, "fo‸o"), "###### fo‸o");
    assert_eq!(h(0, "# fo‸o"), "fo‸o");
    assert_eq!(h(0, "###### fo‸o"), "fo‸o");
    unchanged(0, "fo‸o");
}

#[test]
fn level_above_six_is_six() {
    assert_eq!(h(9, "fo‸o"), "###### fo‸o");
}

#[test]
fn replaces_existing_level() {
    assert_eq!(h(2, "# fo‸o"), "## fo‸o");
    assert_eq!(h(1, "### fo‸o"), "# fo‸o");
    unchanged(2, "## fo‸o");
    assert_eq!(h(3, "  ## indented‸"), "  ### indented‸");
}

#[test]
fn closing_sequence() {
    assert_eq!(h(0, "## foo ##‸"), "foo‸");
    assert_eq!(h(1, "## foo ##‸"), "# foo ##‸");
    assert_eq!(h(0, "# foo \\#‸"), "foo \\#‸");
}

#[test]
fn empty_headings() {
    assert_eq!(h(0, "#‸"), "‸");
    assert_eq!(h(2, "#‸"), "##‸");
    assert_eq!(h(1, "‸"), "# ‸");
    unchanged(0, "‸");
    assert_eq!(h(2, "foo\n\n‸"), "foo\n\n## ‸");
    assert_eq!(h(1, "foo\n‸\nbar"), "foo\n# ‸\nbar");
}

#[test]
fn caret_at_line_start_and_end() {
    assert_eq!(h(1, "‸foo"), "# ‸foo");
    assert_eq!(h(1, "foo‸"), "# foo‸");
    assert_eq!(h(1, "a\n‸foo\nb"), "a\n# ‸foo\nb");
}

#[test]
fn setext_becomes_atx() {
    assert_eq!(h(2, "Fo‸o\n===\n\nbar"), "## Fo‸o\n\nbar");
    assert_eq!(h(1, "Fo‸o\n---"), "# Fo‸o");
    assert_eq!(h(1, "Foo\n--‸-\nbar"), "# Foo‸\nbar");
    assert_eq!(
        h(3, "Line one‸\nline two\n---\n"),
        "### Line one‸ line two\n"
    );
    // Multi-line setext inside a quote.
    assert_eq!(h(1, "> A‸\n> b\n> ===\n"), "> # A‸ b\n");
}

#[test]
fn setext_to_paragraph() {
    assert_eq!(h(0, "Fo‸o\n===\n\nbar"), "Fo‸o\n\nbar");
    // The next line would join the paragraph: keep a blank line.
    assert_eq!(h(0, "Fo‸o\n---\nbar"), "Fo‸o\n\nbar");
    assert_eq!(h(0, "Fo‸o\n==="), "Fo‸o");
    assert_eq!(h(0, "> Fo‸o\n> ===\n> bar"), "> Fo‸o\n>\n> bar");
}

#[test]
fn keeps_quote_prefix() {
    assert_eq!(h(1, "> fo‸o"), "> # fo‸o");
    assert_eq!(h(2, "> > fo‸o"), "> > ## fo‸o");
    assert_eq!(h(0, "> # fo‸o"), "> fo‸o");
    assert_eq!(h(1, "> foo\n> ba‸r"), "> foo\n> # ba‸r");
}

#[test]
fn list_items_keep_their_marker() {
    // `- # text` is a heading inside a list item in CommonMark.
    let out = h(1, "- fo‸o");
    assert_eq!(out, "- # fo‸o");
    let t = out.replace('‸', "");
    assert_eq!(headings(&t), vec![(2, 1)]);
    assert_eq!(h(2, "1. fo‸o"), "1. ## fo‸o");
    assert_eq!(h(0, "- # fo‸o"), "- fo‸o");
    assert_eq!(h(1, "- a\n  ‸b"), "- a\n  # ‸b");
    assert_eq!(h(1, "> - fo‸o"), "> - # fo‸o");
}

#[test]
fn task_items_are_left_unchanged() {
    // `- [ ] # x` is not a heading, `- # [ ] x` loses the task: leave it.
    unchanged(1, "- [ ] fo‸o");
    unchanged(2, "- [x] fo‸o");
    // Other lines of the selection still change.
    assert_eq!(h(1, "«a\n- [ ] b»"), "# «a\n- [ ] b»");
}

#[test]
fn several_lines() {
    assert_eq!(h(3, "«a\nb\n\nc»"), "### «a\n### b\n\n### c»");
    assert_eq!(h(0, "«# a\n## b»"), "«a\nb»");
    // A selection ending at the start of a line does not touch that line.
    assert_eq!(h(1, "«foo\n»bar"), "# «foo\n»bar");
}

#[test]
fn leaves_code_tables_rules_and_frontmatter() {
    assert_eq!(
        h(1, "«foo\n```\ncode\n```\nbar»"),
        "# «foo\n```\ncode\n```\n# bar»"
    );
    unchanged(1, "```\nco‸de\n```");
    unchanged(1, "| a‸ | b |\n|---|---|");
    unchanged(1, "--‸-");
    unchanged(1, "---\ntitle‸: x\n---\n");
    unchanged(1, "[r]: /u‸rl");
    unchanged(1, "> [!NOTE]‸\n> body");
    assert_eq!(h(1, "> [!NOTE]\n> bo‸dy"), "> [!NOTE]\n> # bo‸dy");
}

#[test]
fn indented_continuation_line() {
    assert_eq!(h(1, "foo\n      ba‸r"), "foo\n# ba‸r");
}

#[test]
fn multibyte_and_crlf() {
    assert_eq!(h(1, "héllo wörld‸"), "# héllo wörld‸");
    assert_eq!(h(2, "日本‸語"), "## 日本‸語");
    assert_eq!(h(1, "«a\r\nb»\r\n"), "# «a\r\n# b»\r\n");
    assert_eq!(h(0, "Fo‸o\r\n===\r\nbar"), "Fo‸o\r\n\r\nbar");
    assert_eq!(h(1, "Fo‸o\r\n===\r\nbar"), "# Fo‸o\r\nbar");
    assert_eq!(h(1, "ä\rö‸\r"), "ä\r# ö‸\r");
}

#[test]
fn selection_is_mapped() {
    assert_eq!(h(1, "«foo»"), "# «foo»");
    assert_eq!(h(1, "»foo«"), "# »foo«");
    assert_eq!(h(0, "«# foo»"), "«foo»");
}

#[test]
fn random_documents_stay_valid() {
    let mut rng = Rng::new(7);
    const PIECES: &[&str] = &[
        "a", "ü", "日", " ", "\n", "\n", "\r\n", "# ", "## ", "===", "---", "- ", "1. ", "> ",
        "[ ] ", "```", "|", "*", "`", "    ", "\t",
    ];
    for _ in 0..3000 {
        let text: String = (0..rng.below(30)).map(|_| *rng.pick(PIECES)).collect();
        let len = text.chars().count();
        let sel = Selection {
            anchor: rng.below(len + 1),
            head: rng.below(len + 1),
        };
        for level in 0..=7 {
            let r = set_heading(&text, sel, level);
            check(&text, &r);
        }
    }
}

#[test]
fn headings_are_real_headings() {
    // For plain paragraphs, every touched line becomes a heading of the level.
    let mut rng = Rng::new(99);
    for _ in 0..500 {
        let n = 1 + rng.below(5);
        let lines: Vec<String> = (0..n)
            .map(|_| ["foo", "bär", "日本", "x y"][rng.below(4)].to_string())
            .collect();
        let text = lines.join(if rng.chance(1, 2) { "\n" } else { "\r\n" });
        let level = 1 + rng.below(6) as u8;
        let len = text.chars().count();
        let r = set_heading(
            &text,
            Selection {
                anchor: 0,
                head: len,
            },
            level,
        );
        check(&text, &r);
        let out = r.apply(&text);
        let hs = headings(&out);
        assert_eq!(hs.len(), n, "{out:?}");
        assert!(hs.iter().all(|&(_, l)| l == level));
        // And back to paragraphs.
        let len2 = out.chars().count();
        let back = set_heading(
            &out,
            Selection {
                anchor: 0,
                head: len2,
            },
            0,
        )
        .apply(&out);
        assert_eq!(back, text);
    }
}

/// Text between two `---` rules is Markdown; only a block at the start of the
/// document is frontmatter.
#[test]
fn text_between_rules_can_change_but_frontmatter_cannot() {
    assert_eq!(
        h(2, "p\n\n---\nfo‸o\n\n---\n"),
        "p\n\n---\n## fo‸o\n\n---\n"
    );
    assert_eq!(
        h(0, "p\n\n---\n## H‸\nx\n\n---\n"),
        "p\n\n---\nH‸\nx\n\n---\n"
    );
    unchanged(1, "---\nk: ‸v\n---\n# H\n");
    unchanged(1, "---\nk: ‸v\n---");
    assert_eq!(
        h(1, "---\nk: v\n---\n---\nü‸\n\n---\n"),
        "---\nk: v\n---\n---\n# ü‸\n\n---\n"
    );
}

/// Text that would start a block without its `#` gets a backslash.
#[test]
fn heading_text_stays_text() {
    for (heading, want) in [
        ("## 1. Overview‸", "1\\. Overview‸"),
        ("## 12) x‸", "12\\) x‸"),
        ("### - x‸", "\\- x‸"),
        ("# + x‸", "\\+ x‸"),
        ("# * x‸", "\\* x‸"),
        ("# -‸", "\\-‸"),
        ("# > x‸", "\\> x‸"),
        ("# # x‸", "\\# x‸"),
        ("# --- #‸", "\\---‸"),
        ("# * * *‸", "\\* * *‸"),
        ("# ===‸", "\\===‸"),
        ("# ~~~ x‸", "\\~~~ x‸"),
        ("# ```rust‸", "\\```rust‸"),
        // Nothing to escape.
        ("# 1.5 x‸", "1.5 x‸"),
        ("# 1234567890. x‸", "1234567890. x‸"),
        ("# -5 x‸", "-5 x‸"),
        ("# #tag‸", "#tag‸"),
        ("# --x‸", "--x‸"),
        ("# = x‸", "= x‸"),
    ] {
        assert_eq!(h(0, heading), want, "{heading:?}");
        let quoted = format!("> {heading}");
        let want = format!("> {want}");
        assert_eq!(h(0, &quoted), want, "{quoted:?}");
    }
}
