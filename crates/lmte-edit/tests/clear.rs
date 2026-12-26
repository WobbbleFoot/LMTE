mod common;

use common::{Rng, check, run, run_changed, shape};
use lmte_edit::{Selection, clear_formatting};

fn clear(m: &str) -> String {
    run(m, clear_formatting)
}
fn unchanged(m: &str) {
    let (out, changed) = run_changed(m, clear_formatting);
    assert!(!changed, "expected no change for {m:?}, got {out:?}");
}

#[test]
fn inline_markers_in_selection() {
    assert_eq!(clear("a **«b»** c"), "a «b» c");
    assert_eq!(clear("«*a* **b** ~~c~~ `d` [e](u)»"), "«a b c d e»");
    assert_eq!(clear("x «__a__ _b_ ~c~» y"), "x «a b c» y");
    // Spans only partly selected lose their markers too.
    assert_eq!(clear("**ab«c** d»"), "ab«c d»");
}

#[test]
fn span_at_caret() {
    assert_eq!(clear("**b‸**"), "b‸");
    assert_eq!(clear("x **b**‸ y"), "x b‸ y");
    assert_eq!(clear("***x‸***"), "x‸");
    assert_eq!(clear("[a‸](u)"), "a‸");
    assert_eq!(clear("`co‸de`"), "co‸de");
    // Other spans on the line stay.
    assert_eq!(clear("**a** *b‸*"), "**a** b‸");
}

#[test]
fn links_keep_their_text() {
    assert_eq!(
        clear("«see [the **docs**](http://x \"t\") now»"),
        "«see the docs now»"
    );
    assert_eq!(clear("«[a][r]»\n\n[r]: /u"), "«a»\n\n[r]: /u");
    assert_eq!(clear("«[c][]»\n\n[c]: /u"), "«c»\n\n[c]: /u");
    assert_eq!(clear("«<http://x.y>»"), "«http://x.y»");
}

#[test]
fn images_are_left_alone() {
    unchanged("«![a *b*](p.png)»");
}

#[test]
fn code_span_content_stays_literal() {
    let out = clear("`*x*`‸");
    let t = out.replace('‸', "");
    assert_eq!(t, "\\*x\\*");
    assert_eq!(shape(&t), "*x*|");
    let t = clear("`` a`b ``‸").replace('‸', "");
    assert_eq!(t, "a\\`b");
    assert_eq!(shape(&t), "a`b|");
    let t = clear("x `[l](u) &amp; <b>`‸").replace('‸', "");
    assert_eq!(shape(&t), "x [l](u) &amp; <b>|");
    // At the start of a line, block syntax is escaped too.
    let t = clear("`# not a heading`‸").replace('‸', "");
    assert_eq!(shape(&t), "# not a heading|");
    let t = clear("`1. x`‸").replace('‸', "");
    assert_eq!(shape(&t), "1. x|");
}

#[test]
fn line_prefixes() {
    assert_eq!(clear("# «Title»"), "«Title»");
    assert_eq!(clear("## Title ##‸"), "Title‸");
    assert_eq!(clear("> - [ ] «task»"), "«task»");
    assert_eq!(clear("  1. item‸"), "item‸");
    assert_eq!(clear("«> a\n> > b»"), "«a\nb»");
    assert_eq!(clear("- # head‸"), "head‸");
}

#[test]
fn setext_underline_goes() {
    assert_eq!(clear("Foo‸\n==="), "Foo‸");
    assert_eq!(clear("Foo\n--‸-\nbar"), "Foo\n‸\nbar");
}

#[test]
fn callout_title_line_goes() {
    assert_eq!(clear("«> [!NOTE]\n> body»"), "«body»");
    assert_eq!(clear("> [!WARNING]\n> bo‸dy"), "> [!WARNING]\nbo‸dy");
}

#[test]
fn list_continuations_are_unindented() {
    assert_eq!(clear("«- a\n  b»"), "«a\nb»");
    assert_eq!(clear("1. a‸\n\n   more"), "a‸\n\nmore");
}

#[test]
fn code_blocks_tables_and_frontmatter_are_left_alone() {
    assert_eq!(clear("«**a**\n```\n**x**\n```»"), "«a\n```\n**x**\n```»");
    unchanged("«| **a** |\n|---|»");
    unchanged("«---\ntitle: **x**\n---»");
    unchanged("```\n# co‸de\n```");
    assert_eq!(
        clear("«> ```\n> **x**\n> ```\n> **y**»"),
        "«> ```\n> **x**\n> ```\ny»"
    );
}

#[test]
fn nothing_to_clear() {
    unchanged("plain‸ text");
    unchanged("‸");
    unchanged("«plain»");
}

#[test]
fn multibyte_and_crlf() {
    assert_eq!(clear("«# ä **ö**\r\n> ü»\r\n"), "«ä ö\r\nü»\r\n");
    assert_eq!(clear("日本 *語‸*"), "日本 語‸");
}

#[test]
fn random_documents_stay_valid() {
    let mut rng = Rng::new(5);
    const PIECES: &[&str] = &[
        "a", "ü", "日", " ", "\n", "\n", "\r\n", "*", "**", "_", "~~", "`", "``", "[", "](u)", "]",
        "<", ">", "# ", "- ", "1. ", "> ", "[ ] ", "```", "|", "---", "===", "\\", "&amp;", "![",
        "    ", "[!NOTE]",
    ];
    for _ in 0..4000 {
        let text: String = (0..rng.below(30)).map(|_| *rng.pick(PIECES)).collect();
        let len = text.chars().count();
        let sel = Selection {
            anchor: rng.below(len + 1),
            head: rng.below(len + 1),
        };
        let r = clear_formatting(&text, sel);
        check(&text, &r);
    }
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
        assert_eq!(clear(heading), want, "{heading:?}");
        let quoted = format!("> {heading}");
        let want = format!("{want}");
        assert_eq!(clear(&quoted), want, "{quoted:?}");
    }
    // Also when inline markers in front of the number go with the hashes.
    assert_eq!(clear("«## **1. Overview**»"), "«1\\. Overview»");
    assert_eq!(clear("«## **1.** Overview»"), "«1\\. Overview»");
    assert_eq!(clear("«## `1. x`»").replace(['«', '»'], ""), "1\\. x");
}
