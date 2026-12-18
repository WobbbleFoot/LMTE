mod common;

use common::{Rng, check, parse, render, run, run_changed, shape};
use lmte_edit::{InlineStyle, Selection, toggle_inline};

fn bold(m: &str) -> String {
    run(m, |t, s| toggle_inline(t, s, InlineStyle::Bold))
}
fn italic(m: &str) -> String {
    run(m, |t, s| toggle_inline(t, s, InlineStyle::Italic))
}
fn strike(m: &str) -> String {
    run(m, |t, s| toggle_inline(t, s, InlineStyle::Strikethrough))
}
fn unchanged(m: &str, style: InlineStyle) {
    let (out, changed) = run_changed(m, |t, s| toggle_inline(t, s, style));
    assert!(!changed, "expected no change for {m:?}, got {out:?}");
    assert_eq!(out, m);
}

// ----- wrapping a selection -----

#[test]
fn wraps_selection() {
    assert_eq!(bold("a «foo» b"), "a **«foo»** b");
    assert_eq!(italic("a «foo» b"), "a *«foo»* b");
    assert_eq!(strike("a «foo» b"), "a ~~«foo»~~ b");
}

#[test]
fn wraps_backwards_selection_and_keeps_direction() {
    assert_eq!(bold("a »foo« b"), "a **»foo«** b");
}

#[test]
fn trims_surrounding_whitespace() {
    assert_eq!(bold("a« foo »b"), "a« **foo** »b");
    assert_eq!(bold("«  foo\t»"), "«  **foo**\t»");
}

#[test]
fn whole_document_and_edges() {
    assert_eq!(bold("«foo»"), "**«foo»**");
    assert_eq!(bold("«foo» bar"), "**«foo»** bar");
    assert_eq!(bold("bar «foo»"), "bar **«foo»**");
}

#[test]
fn selection_of_only_whitespace_or_markers_does_nothing() {
    unchanged("a«   »b", InlineStyle::Bold);
    unchanged("«\n\n»", InlineStyle::Bold);
}

#[test]
fn intraword_wrap() {
    assert_eq!(bold("ab«c»de"), "ab**«c»**de");
    assert_eq!(strike("ab«c»de"), "ab~~«c»~~de");
    // `*` works inside words, so no widening is needed.
    let out = italic("ab«c»de");
    assert_eq!(out, "ab*«c»*de");
}

#[test]
fn punctuation_edges_widen_to_the_word() {
    // `a**"b"**c` would not render bold (flanking rules).
    let out = bold("a«\"b\"»c");
    let (t, _) = parse(&out);
    assert_eq!(t, "**a\"b\"c**");
    assert_eq!(shape(&t), "S(a\"b\"c)|");
    let out = italic("x «(y)»z");
    let (t, _) = parse(&out);
    assert_eq!(shape(&t), "x E((y)z)|");
}

#[test]
fn multibyte_text() {
    assert_eq!(bold("héllo «wörld» ✓"), "héllo **«wörld»** ✓");
    assert_eq!(bold("日本語«テキスト»です"), "日本語**«テキスト»**です");
    assert_eq!(italic("a «😀 ü» b"), "a *«😀 ü»* b");
    assert_eq!(bold("a **«wörld»** ✓"), "a «wörld» ✓");
    let (t, _) = parse(&bold("ä«ö»ü"));
    assert_eq!(shape(&t), "äS(ö)ü|");
}

#[test]
fn crlf_text() {
    assert_eq!(bold("«foo\r\n\r\nbar»"), "**«foo**\r\n\r\n**bar»**");
    assert_eq!(bold("**«foo**\r\n\r\n**bar»**"), "«foo\r\n\r\nbar»");
    assert_eq!(bold("a\r\nb «c»\r\n"), "a\r\nb **«c»**\r\n");
}

// ----- toggling off -----

#[test]
fn removes_markers_when_selection_inside_span() {
    assert_eq!(bold("a **«foo»** b"), "a «foo» b");
    assert_eq!(bold("a «**foo**» b"), "a «foo» b");
    assert_eq!(bold("a **f«o»o** b"), "a f«o»o b");
    assert_eq!(bold("a __«foo»__ b"), "a «foo» b");
    assert_eq!(italic("a _«foo»_ b"), "a «foo» b");
    assert_eq!(italic("a *«foo»* b"), "a «foo» b");
    assert_eq!(strike("a ~~«foo»~~ b"), "a «foo» b");
    assert_eq!(strike("a ~«foo»~ b"), "a «foo» b");
}

#[test]
fn nested_bold_italic() {
    assert_eq!(bold("***«bold italic»***"), "*«bold italic»*");
    assert_eq!(italic("***«bold italic»***"), "**«bold italic»**");
    assert_eq!(bold("«***bold italic***»"), "«*bold italic*»");
    let out = strike("***«bold italic»***");
    let (t, _) = parse(&out);
    assert_eq!(shape(&t), "E(S(D(bold italic)))|");
    // Adding italic to bold text and bold to italic text.
    let (t, _) = parse(&italic("**«x»**"));
    assert_eq!(t, "***x***");
    assert_eq!(shape(&t), "E(S(x))|");
    let (t, _) = parse(&bold("*«x»*"));
    assert_eq!(shape(&t), "E(S(x))|");
    let (t, _) = parse(&bold("«*x*»"));
    assert_eq!(shape(&t), "E(S(x))|");
    // Caret inside bold italic.
    assert_eq!(bold("***bo‸ld***"), "*bo‸ld*");
    assert_eq!(italic("***bo‸ld***"), "**bo‸ld**");
}

#[test]
fn bold_inside_italic_span() {
    let (t, _) = parse(&bold("*a «b» c*"));
    assert_eq!(t, "*a **b** c*");
    assert_eq!(shape(&t), "E(a S(b) c)|");
}

// ----- merging -----

#[test]
fn partial_overlap_merges() {
    assert_eq!(bold("a **b «c** d» e"), "a **b «c d»** e");
    assert_eq!(bold("a «b **c» d** e"), "a **«b c» d** e");
    assert_eq!(italic("a *b «c* d» e"), "a *b «c d»* e");
}

#[test]
fn selection_covering_spans_merges_them() {
    assert_eq!(bold("«a **b** c»"), "**«a b c»**");
    // The space between two bold words is not bold, so the whole selection
    // becomes one bold span.
    assert_eq!(bold("«**a** **b**»"), "**«a b»**");
    assert_eq!(bold("x «**a** y **b**» z"), "x **«a y b»** z");
}

#[test]
fn touching_span_merges() {
    assert_eq!(bold("**a**«b»"), "**a«b»**");
    assert_eq!(bold("«b»**a**"), "**«b»a**");
}

#[test]
fn partial_overlap_with_other_style_nests() {
    let (t, _) = parse(&bold("*a «b* c»"));
    assert_eq!(t, "***a b* c**");
    assert_eq!(shape(&t), "S(E(a b) c)|");
    let (t, _) = parse(&italic("**a «b** c»"));
    assert_eq!(shape(&t), "E(S(a b) c)|");
}

// ----- blocks -----

#[test]
fn several_paragraphs_block_by_block() {
    assert_eq!(bold("«foo\n\nbar»"), "**«foo**\n\n**bar»**");
    assert_eq!(bold("fo«o\n\nba»r"), "fo**«o**\n\n**ba»**r");
    // Already bold everywhere: toggles off everywhere.
    assert_eq!(bold("«**foo**\n\n**bar**»"), "«foo\n\nbar»");
    // Mixed: the plain block gets bold, the bold one stays.
    assert_eq!(bold("«**foo**\n\nbar»"), "«**foo**\n\n**bar»**");
}

#[test]
fn never_wraps_across_blank_line_or_block_boundary() {
    let (t, _) = parse(&bold("«# Title\npara\n- item\n> quote»"));
    assert_eq!(t, "# **Title**\n**para**\n- **item**\n> **quote**");
    assert_eq!(shape(&t), "S(Title)|S(para)|S(item)|S(quote)|");
}

#[test]
fn list_items_and_prefixes() {
    assert_eq!(bold("«- one\n- two»"), "«- **one**\n- **two»**");
    assert_eq!(bold("- [ ] «task»"), "- [ ] **«task»**");
    assert_eq!(bold("«- [ ] task»"), "«- [ ] **task»**");
    assert_eq!(bold("1. «a»\n2. b"), "1. **«a»**\n2. b");
}

#[test]
fn quote_paragraph_spans_lines() {
    let out = bold("> «foo\n> bar»");
    assert_eq!(out, "> **«foo\n> bar»**");
    let (t, _) = parse(&out);
    assert_eq!(shape(&t), "S(foo bar)|");
    // Starting the selection before the `> ` of a continuation line.
    assert_eq!(bold("> foo\n«> bar»"), "> foo\n«> **bar»**");
}

#[test]
fn table_cells_each_get_markers() {
    let out = bold("| «a | b» |\n|---|---|\n| c | d |\n");
    let (t, _) = parse(&out);
    assert_eq!(t, "| **a** | **b** |\n|---|---|\n| c | d |\n");
    assert_eq!(shape(&t), "S(a)|S(b)|c|d|");
}

#[test]
fn headings() {
    assert_eq!(bold("# «Title»"), "# **«Title»**");
    assert_eq!(bold("«Setext»\n==="), "**«Setext»**\n===");
}

// ----- code -----

#[test]
fn inside_code_does_nothing() {
    unchanged("`co«de»`", InlineStyle::Bold);
    unchanged("`co‸de`", InlineStyle::Bold);
    unchanged("```\nco‸de\n```", InlineStyle::Italic);
    unchanged("```\n«code»\n```", InlineStyle::Italic);
    unchanged("    in‸dented", InlineStyle::Bold);
    unchanged("---\nti‸tle: x\n---\n", InlineStyle::Bold);
    unchanged("<div>\n‸x\n</div>\n", InlineStyle::Bold);
}

#[test]
fn code_spans_are_never_split() {
    assert_eq!(bold("«foo `ba»r` baz"), "**«foo `ba»r`** baz");
    assert_eq!(bold("«`code`»"), "**«`code`»**");
    let (t, _) = parse(&bold("a `x«y` b» c"));
    assert_eq!(shape(&t), "a S(C(xy) b) c|");
}

#[test]
fn selection_across_code_block_wraps_paragraphs_only() {
    let out = bold("«a\n```\ncode\n```\nb»");
    let (t, _) = parse(&out);
    assert_eq!(t, "**a**\n```\ncode\n```\n**b**");
}

// ----- links and escapes -----

#[test]
fn links_nest_properly() {
    // Markers go around the visible link text, inside the brackets.
    assert_eq!(
        bold("see «[docs](http://x)» now"),
        "see «[**docs**](http://x)» now"
    );
    assert_eq!(
        bold("see «[docs](http://x) now»"),
        "see **«[docs](http://x) now»**"
    );
    assert_eq!(bold("[a «b» c](u)"), "[a **«b»** c](u)");
    let (t, _) = parse(&bold("see [do«cs](http://x) no»w"));
    assert_eq!(t, "see **[docs](http://x) no**w");
    assert_eq!(shape(&t), "see S(L(docs) no)w|");
    // Selection only inside the destination: no content, nothing to do.
    unchanged("[a](ht«tp://x»)", InlineStyle::Bold);
    unchanged("<http://«x».y>", InlineStyle::Bold);
}

#[test]
fn escapes_stay_intact() {
    let (t, _) = parse(&bold("a «\\*b\\*» c"));
    assert_eq!(shape(&t), "a S(*b*) c|");
    let (t, _) = parse(&bold("a\\«b» c"));
    assert_eq!(shape(&t), "S(a\\b) c|");
    let (t, _) = parse(&bold("x &a«mp; y» z"));
    assert_eq!(shape(&t), "x S(& y) z|");
}

#[test]
fn block_that_cannot_render_is_left_alone() {
    // `~~~x~~` at a line start would open a code fence: no strikethrough
    // placement exists, so nothing changes in that block.
    unchanged("«~x»", InlineStyle::Strikethrough);
}

// ----- caret -----

#[test]
fn caret_inserts_empty_pair() {
    assert_eq!(bold("a fo‸o b"), "a fo**‸**o b");
    assert_eq!(italic("a fo‸o b"), "a fo*‸*o b");
    assert_eq!(strike("a fo‸o b"), "a fo~~‸~~o b");
    assert_eq!(bold("‸"), "**‸**");
    assert_eq!(bold("‸foo"), "**‸**foo");
    assert_eq!(bold("foo‸"), "foo**‸**");
    assert_eq!(bold("foo\n\n‸"), "foo\n\n**‸**");
    assert_eq!(bold("ä‸ö"), "ä**‸**ö");
    assert_eq!(bold("a\r\n‸b"), "a\r\n**‸**b");
}

#[test]
fn caret_between_empty_pair_removes_it() {
    assert_eq!(bold("a fo**‸**o b"), "a fo‸o b");
    assert_eq!(italic("a fo*‸*o b"), "a fo‸o b");
    assert_eq!(strike("~~‸~~"), "‸");
    // Bold then italic, and the reverse.
    assert_eq!(italic("**‸**"), "***‸***");
    assert_eq!(bold("*‸*"), "***‸***");
    assert_eq!(bold("***‸***"), "*‸*");
    assert_eq!(italic("***‸***"), "**‸**");
    assert_eq!(strike("**‸**"), "**~~‸~~**");
    assert_eq!(bold("a\n\n**‸**\n\nb"), "a\n\n‸\n\nb");
    assert_eq!(strike("x\n~~‸~~"), "x\n‸");
    // A real fence or rule is not an empty pair.
    unchanged("```\ncode\n~~‸~~\n```", InlineStyle::Strikethrough);
    unchanged("~~~~\ncode\n~~‸~~", InlineStyle::Strikethrough);
}

#[test]
fn caret_inside_span_removes_it() {
    assert_eq!(bold("a **fo‸o** b"), "a fo‸o b");
    assert_eq!(bold("a **foo**‸ b"), "a foo‸ b");
    assert_eq!(bold("a ‸**foo** b"), "a ‸foo b");
    assert_eq!(bold("a *‸*foo** b"), "a ‸foo b");
    assert_eq!(italic("x *ä‸ö* y"), "x ä‸ö y");
}

#[test]
fn caret_snaps_out_of_line_prefix() {
    assert_eq!(bold("‸- item"), "- **‸**item");
    assert_eq!(bold("#‸ Title"), "# **‸**Title");
    assert_eq!(bold("‸> quote"), "> **‸**quote");
    assert_eq!(bold("- [ ‸] task"), "- [ ] **‸**task");
    assert_eq!(bold("- ‸"), "- **‸**");
    // An empty task item.
    assert_eq!(bold("- [ ] ‸"), "- [ ] **‸**");
    assert_eq!(bold("- [x]‸\n- b"), "- [x] **‸**\n- b");
}

#[test]
fn caret_where_markers_cannot_go() {
    unchanged("--‸-", InlineStyle::Bold);
    unchanged("Title\n==‸=", InlineStyle::Bold);
    unchanged("| a | b |\n|--‸-|---|", InlineStyle::Bold);
    unchanged("‸| a | b |\n|---|---|", InlineStyle::Bold);
    unchanged("[a](ht‸tp://x)", InlineStyle::Bold);
    unchanged("![al‸t](p.png)", InlineStyle::Bold);
    unchanged("[r]: /u‸rl", InlineStyle::Bold);
    // Between the two stars of a bold marker, italic would break it.
    unchanged("**b*‸*", InlineStyle::Italic);
    assert_eq!(bold("| a‸ | b |\n|---|---|"), "| a**‸** | b |\n|---|---|");
}

#[test]
fn caret_in_escape_or_entity_moves_before_it() {
    assert_eq!(bold("a \\‸* b"), "a **‸**\\* b");
    assert_eq!(bold("a &am‸p; b"), "a **‸**&amp; b");
}

// ----- round trips -----

fn words(rng: &mut Rng) -> Vec<String> {
    const W: &[&str] = &[
        "alpha",
        "beta",
        "gamma",
        "über",
        "naïve",
        "日本",
        "ok",
        "x",
        "Straße",
        "émoji😀",
        "42",
        "çà",
    ];
    (0..1 + rng.below(6))
        .map(|_| rng.pick(W).to_string())
        .collect()
}

#[test]
fn toggling_twice_returns_the_original_text() {
    let mut rng = Rng::new(0x5EED_1234);
    let styles = [
        InlineStyle::Bold,
        InlineStyle::Italic,
        InlineStyle::Strikethrough,
    ];
    for round in 0..3000 {
        // A document of 1-4 paragraphs or list items, LF or CRLF.
        let eol = if rng.chance(1, 3) { "\r\n" } else { "\n" };
        let n = 1 + rng.below(4);
        let mut blocks: Vec<Vec<String>> = Vec::new();
        let mut text = String::new();
        let mut word_pos: Vec<(usize, usize)> = Vec::new();
        for i in 0..n {
            if i > 0 {
                text.push_str(eol);
                text.push_str(eol);
            }
            let prefix = *rng.pick(&["", "", "- ", "> ", "# ", "1. "]);
            text.push_str(prefix);
            let ws = words(&mut rng);
            for (j, w) in ws.iter().enumerate() {
                if j > 0 {
                    text.push(' ');
                }
                let start = text.chars().count();
                text.push_str(w);
                word_pos.push((start, text.chars().count()));
            }
            blocks.push(ws);
        }
        // A simple selection: from the start of one word to the end of a later one,
        // or a caret inside a word.
        let i = rng.below(word_pos.len());
        let j = i + rng.below(word_pos.len() - i);
        let sel = if rng.chance(1, 5) {
            let (s, e) = word_pos[i];
            Selection::caret(s + rng.below(e - s + 1))
        } else if rng.chance(1, 2) {
            Selection {
                anchor: word_pos[i].0,
                head: word_pos[j].1,
            }
        } else {
            Selection {
                anchor: word_pos[j].1,
                head: word_pos[i].0,
            }
        };
        let style = *rng.pick(&styles);
        let once = toggle_inline(&text, sel, style);
        check(&text, &once);
        assert!(
            !once.replacements.is_empty(),
            "round {round}: nothing done for {:?}",
            render(&text, sel)
        );
        let mid = once.apply(&text);
        let sel2 = once.selection.expect("selection");
        let twice = toggle_inline(&mid, sel2, style);
        check(&mid, &twice);
        let back = twice.apply(&mid);
        assert_eq!(
            back,
            text,
            "round {round} {style:?}: {:?} -> {:?}",
            render(&text, sel),
            render(&mid, sel2)
        );
        // The style really renders after the first toggle (non-empty selections).
        if !sel.is_empty() {
            let marker = match style {
                InlineStyle::Bold => "S(",
                InlineStyle::Italic => "E(",
                InlineStyle::Strikethrough => "D(",
            };
            assert!(
                shape(&mid).contains(marker),
                "round {round}: {mid:?} does not render {style:?}"
            );
        }
    }
}

#[test]
fn never_panics_on_random_markdown() {
    let mut rng = Rng::new(42);
    const PIECES: &[&str] = &[
        "a",
        "b",
        "ü",
        "日",
        "😀",
        " ",
        " ",
        "\n",
        "\n",
        "\r\n",
        "\r",
        "*",
        "**",
        "_",
        "~",
        "~~",
        "`",
        "```",
        "[",
        "]",
        "(",
        ")",
        "<",
        ">",
        "#",
        "# ",
        "- ",
        "1. ",
        "> ",
        "|",
        "---",
        "\\",
        "&amp;",
        "[ ] ",
        "[x]",
        "!",
        "\t",
        "    ",
        "http://x.y",
        "www.a.b",
    ];
    let styles = [
        InlineStyle::Bold,
        InlineStyle::Italic,
        InlineStyle::Strikethrough,
    ];
    for _ in 0..4000 {
        let text: String = (0..rng.below(40)).map(|_| *rng.pick(PIECES)).collect();
        let len = text.chars().count();
        let a = rng.below(len + 1);
        let h = rng.below(len + 1);
        let sel = Selection { anchor: a, head: h };
        for st in styles {
            let r = toggle_inline(&text, sel, st);
            check(&text, &r);
        }
        // Offsets past the end are clamped.
        let r = toggle_inline(
            &text,
            Selection {
                anchor: len + 5,
                head: len + 9,
            },
            InlineStyle::Bold,
        );
        check(&text, &r);
    }
}
