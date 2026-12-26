//! Golden tests: one per construct, plus line endings, Unicode and nesting.
//!
//! Each expectation lists every span (`Role start..end gN "covered text"`), then the
//! reveal groups by renumbered id, decorations, side tables and blocks, all in
//! character offsets. Group numbers follow first use in the sorted spans.

mod common;

use common::{golden, golden_with};
use lmte_md::ParseOptions;

/// ATX: `#` run + space Hidden, closing `#`s Hidden, Heading(n) on the line; an empty heading hides its `#`.
#[test]
fn atx_heading_markers_and_closing_sequence() {
    golden(
        "# Title #\n## Two\n###### Six ###\n#\n",
        r#######"
        Hidden 0..2 g0 "# "
        Heading(1) 0..10 "# Title #\n"
        Hidden 7..9 g0 " #"
        Hidden 10..13 g1 "## "
        Heading(2) 10..17 "## Two\n"
        Hidden 17..24 g2 "###### "
        Heading(6) 17..32 "###### Six ###\n"
        Hidden 27..31 g2 " ###"
        Hidden 32..33 g3 "#"
        Heading(1) 32..34 "#\n"
        group g0 0..9
        group g1 10..16
        group g2 17..31
        group g3 32..33
        block 0..10
        block 10..17
        block 17..32
        block 32..34
        "#######,
    );
}

/// Setext: text lines get Heading(n); the underline line is Hidden including its line break; the group covers the whole heading.
#[test]
fn setext_heading_underline_collapses() {
    golden(
        "Title\nmore\n===\n\nSub\n---\n",
        r#"
        Heading(1) 0..11 "Title\nmore\n"
        Hidden 11..15 g0 "===\n"
        Heading(2) 16..20 "Sub\n"
        Hidden 20..24 g1 "---\n"
        group g0 0..14
        group g1 16..23
        block 0..15
        block 16..24
        "#,
    );
}

/// Setext text may start with `#` when that is not an ATX opener (`#1`, `#tag`): the `#` stays visible text.
#[test]
fn setext_heading_text_starting_with_hash() {
    golden(
        "#1 priority\n===\n\n#tag\n---\n",
        r##"
        Heading(1) 0..12 "#1 priority\n"
        Hidden 12..16 g0 "===\n"
        Heading(2) 17..22 "#tag\n"
        Hidden 22..26 g1 "---\n"
        group g0 0..15
        group g1 17..25
        block 0..16
        block 17..26
        "##,
    );
}

/// Markers Hidden with one group per construct (trigger = whole construct); the role covers the content only.
#[test]
fn strong_emphasis_strikethrough() {
    golden(
        "**b** *e* __u__ _i_ ~~s~~ ~t~ ***x***\n",
        r#"
        Hidden 0..2 g0 "**"
        Strong 2..3 "b"
        Hidden 3..5 g0 "**"
        Hidden 6..7 g1 "*"
        Emphasis 7..8 "e"
        Hidden 8..9 g1 "*"
        Hidden 10..12 g2 "__"
        Strong 12..13 "u"
        Hidden 13..15 g2 "__"
        Hidden 16..17 g3 "_"
        Emphasis 17..18 "i"
        Hidden 18..19 g3 "_"
        Hidden 20..22 g4 "~~"
        Strikethrough 22..23 "s"
        Hidden 23..25 g4 "~~"
        Hidden 26..27 g5 "~"
        Strikethrough 27..28 "t"
        Hidden 28..29 g5 "~"
        Hidden 30..31 g6 "*"
        Hidden 31..33 g7 "**"
        Emphasis 31..36 "**x**"
        Strong 33..34 "x"
        Hidden 34..36 g7 "**"
        Hidden 36..37 g6 "*"
        group g0 0..5
        group g1 6..9
        group g2 10..15
        group g3 16..19
        group g4 20..25
        group g5 26..29
        group g6 30..37
        group g7 31..36
        block 0..38
        "#,
    );
}

/// Backtick runs Hidden; InlineCode on everything between them.
#[test]
fn inline_code_backticks() {
    golden(
        "a `c` b ``x ` y`` c\n",
        r#"
        Hidden 2..3 g0 "`"
        InlineCode 3..4 "c"
        Hidden 4..5 g0 "`"
        Hidden 8..10 g1 "``"
        InlineCode 10..15 "x ` y"
        Hidden 15..17 g1 "``"
        group g0 2..5
        group g1 8..17
        block 0..20
        "#,
    );
}

/// `[` and `](dest "title")` Hidden; Link on the text; LinkSpan with dest.
#[test]
fn inline_links_with_titles() {
    golden(
        "[text](https://x.org \"T\") [a](<b c> \'q\')\n",
        r#"
        Hidden 0..1 g0 "["
        Link 1..5 "text"
        Hidden 5..25 g0 "](https://x.org \"T\")"
        Hidden 26..27 g1 "["
        Link 27..28 "a"
        Hidden 28..40 g1 "](<b c> 'q')"
        group g0 0..25
        group g1 26..40
        link Inline text 1..5 full 0..25 "https://x.org"
        link Inline text 27..28 full 26..40 "b c"
        block 0..41
        "#,
    );
}

/// Full, collapsed and shortcut references hide their brackets and `[ref]`; definitions are Muted blocks of their own.
#[test]
fn reference_links_and_definitions() {
    golden(
        "[t][r] [c][] [r]\n\n[r]: https://r.org \"Title\"\n[c]: /c\n",
        r#"
        Hidden 0..1 g0 "["
        Link 1..2 "t"
        Hidden 2..6 g0 "][r]"
        Hidden 7..8 g1 "["
        Link 8..9 "c"
        Hidden 9..12 g1 "][]"
        Hidden 13..14 g2 "["
        Link 14..15 "r"
        Hidden 15..16 g2 "]"
        Muted 18..44 "[r]: https://r.org \"Title\""
        Muted 45..52 "[c]: /c"
        group g0 0..6
        group g1 7..12
        group g2 13..16
        link Reference text 1..2 full 0..6 "https://r.org"
        link Reference text 8..9 full 7..12 "/c"
        link Reference text 14..15 full 13..16 "https://r.org"
        block 0..17
        block 18..45
        block 45..53
        "#,
    );
}

/// `<` and `>` Hidden; email autolinks get a mailto: destination.
#[test]
fn angle_autolinks_and_email() {
    golden(
        "<https://x.org> <me@x.org>\n",
        r#"
        Hidden 0..1 g0 "<"
        Link 1..14 "https://x.org"
        Hidden 14..15 g0 ">"
        Hidden 16..17 g1 "<"
        Link 17..25 "me@x.org"
        Hidden 25..26 g1 ">"
        group g0 0..15
        group g1 16..26
        link Autolink text 1..14 full 0..15 "https://x.org"
        link Autolink text 17..25 full 16..26 "mailto:me@x.org"
        block 0..27
        "#,
    );
}

/// Trailing punctuation trimmed, parentheses balanced, www. gets http://.
#[test]
fn bare_urls_are_linkified() {
    golden(
        "see www.ex.com/a. and https://x.org/p_(q)) then http://localhost:8080/x\n",
        r#"
        Link 4..16 "www.ex.com/a"
        Link 22..41 "https://x.org/p_(q)"
        Link 48..71 "http://localhost:8080/x"
        link Bare text 4..16 full 4..16 "http://www.ex.com/a"
        link Bare text 22..41 full 22..41 "https://x.org/p_(q)"
        link Bare text 48..71 full 48..71 "http://localhost:8080/x"
        block 0..72
        "#,
    );
}

/// Bare URLs are never found inside code spans, code blocks, link text or image alt.
#[test]
fn no_linkify_in_code_link_text_or_alt() {
    golden(
        "`www.a.com` [www.b.com](x) ![www.c.com](y)\n\n```\nwww.d.com\n```\n",
        r#"
        Hidden 0..1 g0 "`"
        InlineCode 1..10 "www.a.com"
        Hidden 10..11 g0 "`"
        Hidden 12..13 g1 "["
        Link 13..22 "www.b.com"
        Hidden 22..26 g1 "](x)"
        Hidden 27..29 g2 "!["
        ImageAlt 29..38 "www.c.com"
        Hidden 38..39 g2 "]"
        ImagePath 39..42 "(y)"
        Hidden 44..48 g3 "```\n"
        CodeBlock 48..58 "www.d.com\n"
        Hidden 58..62 g3 "```\n"
        group g0 0..11
        group g1 12..26
        group g2 27..42
        group g3 44..61
        link Inline text 13..22 full 12..26 "x"
        code 48..58 -
        block 0..43
        block 44..62
        "#,
    );
}

/// `![` and `]` Hidden, ImageAlt on the alt, `(path)` / `[ref]` visible as ImagePath, collapsed `[]` Hidden.
#[test]
fn images_inline_reference_collapsed_shortcut() {
    golden(
        "![alt *e*](a.png \"t\") ![r][img] ![s][] ![img]\n\n[img]: /i.png\n[s]: /s.png\n",
        r#"
        Hidden 0..2 g0 "!["
        ImageAlt 2..9 "alt *e*"
        Hidden 6..7 g1 "*"
        Emphasis 7..8 "e"
        Hidden 8..9 g1 "*"
        Hidden 9..10 g0 "]"
        ImagePath 10..21 "(a.png \"t\")"
        Hidden 22..24 g2 "!["
        ImageAlt 24..25 "r"
        Hidden 25..26 g2 "]"
        ImagePath 26..31 "[img]"
        Hidden 32..34 g3 "!["
        ImageAlt 34..35 "s"
        Hidden 35..36 g3 "]"
        Hidden 36..38 g3 "[]"
        Hidden 39..41 g4 "!["
        ImageAlt 41..44 "img"
        Hidden 44..45 g4 "]"
        Muted 47..60 "[img]: /i.png"
        Muted 61..72 "[s]: /s.png"
        group g0 0..21
        group g1 6..9
        group g2 22..31
        group g3 32..38
        group g4 39..45
        block 0..46
        block 47..61
        block 61..73
        "#,
    );
}

/// Each escaping backslash is Hidden; its group covers the backslash and the escaped character.
#[test]
fn backslash_escapes() {
    golden(
        "\\*no\\* \\# \\[x\\] a\\\\b\n",
        r#"
        Hidden 0..1 g0 "\\"
        Hidden 4..5 g1 "\\"
        Hidden 7..8 g2 "\\"
        Hidden 10..11 g3 "\\"
        Hidden 13..14 g4 "\\"
        Hidden 17..18 g5 "\\"
        group g0 0..2
        group g1 4..6
        group g2 7..9
        group g3 10..12
        group g4 13..15
        group g5 17..19
        block 0..21
        "#,
    );
}

/// The backslash of a hard break is Hidden; a two-space break produces nothing.
#[test]
fn hard_line_breaks() {
    golden(
        "a\\\nb  \nc\n",
        r#"
        Hidden 1..2 g0 "\\"
        group g0 1..2
        block 0..9
        "#,
    );
}

/// HTML blocks and inline HTML produce no spans at all.
#[test]
fn raw_html_is_literal() {
    golden(
        "<div>\n**x**\n</div>\n\na <b>b</b> &amp; c\n",
        r#"
        block 0..19
        block 20..39
        "#,
    );
}

/// Bullet character Transparent with the line group, Bullet decoration over it, ListItem lines.
#[test]
fn bullet_lists() {
    golden(
        "- a\n* b\n+ c\n",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..4 "- a\n"
        Transparent 4..5 g1 "*"
        ListItem(1) 4..8 "* b\n"
        Transparent 8..9 g2 "+"
        ListItem(1) 8..12 "+ c\n"
        group g0 0..3
        group g1 4..7
        group g2 8..11
        deco Bullet(1) 0..1
        deco Bullet(1) 4..5
        deco Bullet(1) 8..9
        block 0..4
        block 4..8
        block 8..12
        "#,
    );
}

/// Ordered numbers are Muted (no group).
#[test]
fn ordered_lists() {
    golden(
        "1. a\n2. b\n\n7) c\n",
        r#"
        Muted 0..2 "1."
        ListItem(1) 0..10 "1. a\n2. b\n"
        Muted 5..7 "2."
        Muted 11..13 "7)"
        ListItem(1) 11..16 "7) c\n"
        block 0..10
        block 11..16
        "#,
    );
}

/// ListItem(depth) for the innermost item on each line; Bullet depth follows.
#[test]
fn nested_lists() {
    golden(
        "- a\n  - b\n    - c\n",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..4 "- a\n"
        ListItem(2) 4..10 "  - b\n"
        Transparent 6..7 g1 "-"
        ListItem(3) 10..18 "    - c\n"
        Transparent 14..15 g2 "-"
        group g0 0..3
        group g1 4..9
        group g2 10..17
        deco Bullet(1) 0..1
        deco Bullet(2) 6..7
        deco Bullet(3) 14..15
        block 0..18
        "#,
    );
}

/// List marker Hidden, bracket Transparent + TaskBox + TaskSpan.
#[test]
fn task_items() {
    golden(
        "- [ ] todo\n- [x] done\n1. [X] ordered\n",
        r#"
        Hidden 0..2 g0 "- "
        ListItem(1) 0..22 "- [ ] todo\n- [x] done\n"
        Transparent 2..5 g0 "[ ]"
        Hidden 11..13 g1 "- "
        Transparent 13..16 g1 "[x]"
        Hidden 22..25 g2 "1. "
        ListItem(1) 22..37 "1. [X] ordered\n"
        Transparent 25..28 g2 "[X]"
        group g0 0..10
        group g1 11..21
        group g2 22..36
        deco TaskBox(#0) 2..5
        deco TaskBox(#1) 13..16
        deco TaskBox(#2) 25..28
        task 2..5 unchecked
        task 13..16 checked
        task 25..28 checked
        block 0..22
        block 22..37
        "#,
    );
}

/// Every `>` plus its space Hidden per line; Quote(depth) lines; one QuoteBar per quote.
#[test]
fn blockquotes() {
    golden(
        "> a\n> > b\n>\n> c\n",
        r#"
        Hidden 0..2 g0 "> "
        Quote(1) 0..4 "> a\n"
        Hidden 4..6 g1 "> "
        Quote(2) 4..10 "> > b\n"
        Hidden 6..8 g1 "> "
        Hidden 10..11 g2 ">"
        Quote(1) 10..16 ">\n> c\n"
        Hidden 12..14 g3 "> "
        group g0 0..3
        group g1 4..9
        group g2 10..11
        group g3 12..15
        deco QuoteBar(1) 0..16
        deco QuoteBar(2) 4..10
        block 0..16
        "#,
    );
}

/// Callout lines, `[!` and `]` Hidden, CalloutTitle on the type word, CalloutBar.
#[test]
fn callout() {
    golden(
        "> [!TIP]\n> Use it.\n",
        r#"
        Hidden 0..2 g0 "> "
        Callout(Tip) 0..19 "> [!TIP]\n> Use it.\n"
        Hidden 2..4 g0 "[!"
        CalloutTitle(Tip) 4..7 "TIP"
        Hidden 7..8 g0 "]"
        Hidden 9..11 g1 "> "
        group g0 0..8
        group g1 9..18
        deco CalloutBar(Tip) 0..19
        block 0..19
        "#,
    );
}

/// Fence lines fully Hidden including the line break, group = whole block, CodeBlock on content, lang lowercased first word.
#[test]
fn fenced_code_blocks() {
    golden(
        "```Rust title\nfn x() {}\n```\n~~~\ntilde\n~~~\n",
        r#"
        Hidden 0..14 g0 "```Rust title\n"
        CodeBlock 14..24 "fn x() {}\n"
        Hidden 24..28 g0 "```\n"
        Hidden 28..32 g1 "~~~\n"
        CodeBlock 32..38 "tilde\n"
        Hidden 38..42 g1 "~~~\n"
        group g0 0..27
        group g1 28..41
        code 14..24 rust
        code 32..38 -
        block 0..28
        block 28..42
        "#,
    );
}

/// Mermaid is an ordinary fenced block with lang `mermaid`.
#[test]
fn mermaid_is_a_code_block() {
    golden(
        "```mermaid\ngraph TD\n```\n",
        r#"
        Hidden 0..11 g0 "```mermaid\n"
        CodeBlock 11..20 "graph TD\n"
        Hidden 20..24 g0 "```\n"
        group g0 0..23
        code 11..20 mermaid
        block 0..24
        "#,
    );
}

/// An unclosed fence runs to the end; only the opening fence is Hidden.
#[test]
fn unclosed_fence() {
    golden(
        "```py\nx = 1\n",
        r#"
        Hidden 0..6 g0 "```py\n"
        CodeBlock 6..12 "x = 1\n"
        group g0 0..11
        code 6..12 py
        block 0..12
        "#,
    );
}

/// Indented code: CodeBlock on its lines, nothing hidden.
#[test]
fn indented_code() {
    golden(
        "    a\n\n    b\n",
        r#"
        CodeBlock 0..13 "    a\n\n    b\n"
        code 4..13 -
        block 0..13
        "#,
    );
}

/// `---` lines Hidden with their line breaks, Frontmatter on the content, Document.frontmatter set.
#[test]
fn frontmatter() {
    golden(
        "---\na: 1\nb: 2\n---\n# H\n",
        r##"
        Hidden 0..4 g0 "---\n"
        Frontmatter 4..14 "a: 1\nb: 2\n"
        Hidden 14..18 g0 "---\n"
        Hidden 18..20 g1 "# "
        Heading(1) 18..22 "# H\n"
        group g0 0..17
        group g1 18..21
        frontmatter 0..18
        block 0..18
        block 18..22
        "##,
    );
}

/// Rule characters Transparent, HorizontalRule line, Rule decoration.
#[test]
fn horizontal_rules() {
    golden(
        "***\n- - -\n___\n",
        r#"
        Transparent 0..3 g0 "***"
        HorizontalRule 0..4 "***\n"
        Transparent 4..9 g1 "- - -"
        HorizontalRule 4..10 "- - -\n"
        Transparent 10..13 g2 "___"
        HorizontalRule 10..14 "___\n"
        group g0 0..3
        group g1 4..9
        group g2 10..13
        deco Rule 0..4
        deco Rule 4..10
        deco Rule 10..14
        block 0..4
        block 4..10
        block 10..14
        "#,
    );
}

/// Pipes Transparent per row line, delimiter row Transparent, TableHeader cells, TableGrid, TableSpan rows.
#[test]
fn table_basic() {
    golden(
        "| a | b |\n|:-|-:|\n| 1 | 2 |\n",
        r#"
        Transparent 0..1 g0 "|"
        TableRow 0..28 "| a | b |\n|:-|-:|\n| 1 | 2 |\n"
        TableHeader 2..3 "a"
        Transparent 4..5 g0 "|"
        TableHeader 6..7 "b"
        Transparent 8..9 g0 "|"
        Transparent 10..17 g1 "|:-|-:|"
        Transparent 18..19 g2 "|"
        Transparent 22..23 g2 "|"
        Transparent 26..27 g2 "|"
        group g0 0..9
        group g1 10..17
        group g2 18..27
        deco TableGrid(#0) 0..28
        table 0..28 [Left,Right]
          row header 0..10 cells [2..3 6..7] pipes [0 4 8]
          row delim 10..18 cells [11..13 14..16] pipes [10 13 16]
          row body 18..28 cells [20..21 24..25] pipes [18 22 26]
        block 0..28
        "#,
    );
}

/// `[^1]` is not a link even with a matching definition, and that definition is not Muted.
#[test]
fn footnotes_and_math_stay_plain() {
    golden(
        "a[^1] $x$\n\n[^1]: https://x\n",
        r#"
        block 0..10
        block 11..27
        "#,
    );
}

/// CRLF: whole-line spans include `\r\n`; markers never include the `\r`.
#[test]
fn crlf_line_endings() {
    golden(
        "# H\r\n\r\n> q\r\n> **b**\r\n\r\n```\r\nc\r\n```\r\n- [ ] t\r\n",
        r##"
        Hidden 0..2 g0 "# "
        Heading(1) 0..5 "# H\r\n"
        Hidden 7..9 g1 "> "
        Quote(1) 7..21 "> q\r\n> **b**\r\n"
        Hidden 12..14 g2 "> "
        Hidden 14..16 g3 "**"
        Strong 16..17 "b"
        Hidden 17..19 g3 "**"
        Hidden 23..28 g4 "```\r\n"
        CodeBlock 28..31 "c\r\n"
        Hidden 31..36 g4 "```\r\n"
        Hidden 36..38 g5 "- "
        ListItem(1) 36..45 "- [ ] t\r\n"
        Transparent 38..41 g5 "[ ]"
        group g0 0..3
        group g1 7..10
        group g2 12..19
        group g3 14..19
        group g4 23..34
        group g5 36..43
        deco QuoteBar(1) 7..21
        deco TaskBox(#0) 38..41
        task 38..41 unchecked
        code 28..31 -
        block 0..5
        block 7..21
        block 23..36
        block 36..45
        "##,
    );
}

/// A lone CR ends a line like LF.
#[test]
fn lone_cr_line_endings() {
    golden(
        "# H\r- a\r  - b\r\r| x |\r|---|\r| 1 |\r",
        r##"
        Hidden 0..2 g0 "# "
        Heading(1) 0..4 "# H\r"
        Transparent 4..5 g1 "-"
        ListItem(1) 4..8 "- a\r"
        ListItem(2) 8..14 "  - b\r"
        Transparent 10..11 g2 "-"
        Transparent 15..16 g3 "|"
        TableRow 15..33 "| x |\r|---|\r| 1 |\r"
        TableHeader 17..18 "x"
        Transparent 19..20 g3 "|"
        Transparent 21..26 g4 "|---|"
        Transparent 27..28 g5 "|"
        Transparent 31..32 g5 "|"
        group g0 0..3
        group g1 4..7
        group g2 8..13
        group g3 15..20
        group g4 21..26
        group g5 27..32
        deco Bullet(1) 4..5
        deco Bullet(2) 10..11
        deco TableGrid(#0) 15..33
        table 15..33 [None]
          row header 15..21 cells [17..18] pipes [15 19]
          row delim 21..27 cells [22..25] pipes [21 25]
          row body 27..33 cells [29..30] pipes [27 31]
        block 0..4
        block 4..14
        block 15..33
        "##,
    );
}

/// U+2028/U+2029 are not CommonMark line ends; block roles still cover whole GTK lines.
#[test]
fn unicode_line_and_paragraph_separators() {
    golden(
        "a\u{2028}**b**\u{2029}c\n\n# h\u{2029}i\n",
        r##"
        Hidden 2..4 g0 "**"
        Strong 4..5 "b"
        Hidden 5..7 g0 "**"
        Hidden 11..13 g1 "# "
        Heading(1) 11..17 "# h\u{2029}i\n"
        group g0 2..7
        group g1 11..16
        block 0..10
        block 11..17
        "##,
    );
}

/// A tab after `>` or `#` is hidden with the marker; a tab indents code.
#[test]
fn tabs_after_markers() {
    golden(
        "-\tone\n\n>\tq\n\n#\tH\n\n\tcode\n",
        r##"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..6 "-\tone\n"
        Hidden 7..9 g1 ">\t"
        Quote(1) 7..11 ">\tq\n"
        Hidden 12..14 g2 "#\t"
        Heading(1) 12..16 "#\tH\n"
        CodeBlock 17..23 "\tcode\n"
        group g0 0..5
        group g1 7..10
        group g2 12..15
        deco Bullet(1) 0..1
        deco QuoteBar(1) 7..11
        code 18..23 -
        block 0..6
        block 7..11
        block 12..16
        block 17..23
        "##,
    );
}

/// Offsets count Unicode scalar values: a combining mark is its own character, an emoji is one.
#[test]
fn combining_characters_and_emoji() {
    golden(
        "# Caf\u{e9} e\u{301} \u{1f600}\n\n**\u{1f600}\u{1f600}** [\u{e9}](https://\u{e9}.fr/\u{1f600}) `\u{1f600}`\n",
        r##"
        Hidden 0..2 g0 "# "
        Heading(1) 0..12 "# Café e\u{301} 😀\n"
        Hidden 13..15 g1 "**"
        Strong 15..17 "😀😀"
        Hidden 17..19 g1 "**"
        Hidden 20..21 g2 "["
        Link 21..22 "é"
        Hidden 22..39 g2 "](https://é.fr/😀)"
        Hidden 40..41 g3 "`"
        InlineCode 41..42 "😀"
        Hidden 42..43 g3 "`"
        group g0 0..11
        group g1 13..19
        group g2 20..39
        group g3 40..43
        link Inline text 21..22 full 20..39 "https://é.fr/😀"
        block 0..12
        block 13..44
        "##,
    );
}

/// Mixed nesting: quote markers on every line, list roles per item, fence lines fully hidden.
#[test]
fn quote_containing_list_containing_code() {
    golden(
        "> - item\n>   1. sub\n>      ```sh\n>      ls\n>      ```\n> - two\n",
        r#"
        Hidden 0..2 g0 "> "
        ListItem(1) 0..9 "> - item\n"
        Quote(1) 0..62 "> - item\n>   1. sub\n>      ```sh\n>      ls\n>      ```\n> - two\n"
        Transparent 2..3 g0 "-"
        Hidden 9..11 g1 "> "
        ListItem(2) 9..54 ">   1. sub\n>      ```sh\n>      ls\n>      ```\n"
        Muted 13..15 "1."
        Hidden 20..22 g2 "> "
        Hidden 22..33 g3 "     ```sh\n"
        Hidden 33..35 g4 "> "
        CodeBlock 33..43 ">      ls\n"
        Hidden 43..45 g5 "> "
        Hidden 45..54 g3 "     ```\n"
        Hidden 54..56 g6 "> "
        ListItem(1) 54..62 "> - two\n"
        Transparent 56..57 g6 "-"
        group g0 0..8
        group g1 9..19
        group g2 20..32
        group g3 20..53
        group g4 33..42
        group g5 43..53
        group g6 54..61
        deco QuoteBar(1) 0..62
        deco Bullet(1) 2..3
        deco Bullet(1) 56..57
        code 40..43 sh
        block 0..62
        "#,
    );
}

/// A callout holding inline styles, a task, a nested quote and a table.
#[test]
fn callout_with_nested_content() {
    golden(
        "> [!IMPORTANT]\n> Read **this**:\n> - [ ] check\n> > inner\n>\n> | a |\n> |---|\n> | 1 |\n",
        r#"
        Hidden 0..2 g0 "> "
        Callout(Important) 0..46 "> [!IMPORTANT]\n> Read **this**:\n> - [ ] check\n"
        Hidden 2..4 g0 "[!"
        CalloutTitle(Important) 4..13 "IMPORTANT"
        Hidden 13..14 g0 "]"
        Hidden 15..17 g1 "> "
        Hidden 22..24 g2 "**"
        Strong 24..28 "this"
        Hidden 28..30 g2 "**"
        Hidden 32..34 g3 "> "
        ListItem(1) 32..46 "> - [ ] check\n"
        Hidden 34..36 g3 "- "
        Transparent 36..39 g3 "[ ]"
        Hidden 46..48 g4 "> "
        Quote(2) 46..56 "> > inner\n"
        Hidden 48..50 g4 "> "
        Hidden 56..57 g5 ">"
        Callout(Important) 56..82 ">\n> | a |\n> |---|\n> | 1 |\n"
        Hidden 58..60 g6 "> "
        TableRow 58..82 "> | a |\n> |---|\n> | 1 |\n"
        Transparent 60..61 g6 "|"
        TableHeader 62..63 "a"
        Transparent 64..65 g6 "|"
        Hidden 66..68 g7 "> "
        Transparent 68..73 g7 "|---|"
        Hidden 74..76 g8 "> "
        Transparent 76..77 g8 "|"
        Transparent 80..81 g8 "|"
        group g0 0..14
        group g1 15..31
        group g2 22..30
        group g3 32..45
        group g4 46..55
        group g5 56..57
        group g6 58..65
        group g7 66..73
        group g8 74..81
        deco CalloutBar(Important) 0..82
        deco TaskBox(#0) 36..39
        deco QuoteBar(2) 46..56
        deco TableGrid(#0) 58..82
        task 36..39 unchecked
        table 58..82 [None]
          row header 58..66 cells [62..63] pipes [60 64]
          row delim 66..74 cells [69..72] pipes [68 72]
          row body 74..82 cells [78..79] pipes [76 80]
        block 0..82
        "#,
    );
}

/// A fence that opens on the item's first line keeps the bullet.
#[test]
fn fence_on_list_item_line() {
    golden(
        "- ```\n  x\n  ```\n",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..16 "- ```\n  x\n  ```\n"
        Hidden 1..6 g1 " ```\n"
        CodeBlock 6..10 "  x\n"
        Hidden 10..16 g1 "  ```\n"
        group g0 0..5
        group g1 0..15
        deco Bullet(1) 0..1
        code 8..10 -
        block 0..16
        "#,
    );
}

/// Empty link text, an image inside a link, a `]` in code inside link text, links in headings.
#[test]
fn link_edge_cases() {
    golden(
        "[](x) [![i](a.png)](https://y) [a `]` b](z) # [h](u)\n\n## [In *head*](h \"t\")\n",
        r###"
        Hidden 0..1 g0 "["
        Hidden 1..5 g0 "](x)"
        Hidden 6..7 g1 "["
        Hidden 7..9 g2 "!["
        Link 7..18 "![i](a.png)"
        ImageAlt 9..10 "i"
        Hidden 10..11 g2 "]"
        ImagePath 11..18 "(a.png)"
        Hidden 18..30 g1 "](https://y)"
        Hidden 31..32 g3 "["
        Link 32..39 "a `]` b"
        Hidden 34..35 g4 "`"
        InlineCode 35..36 "]"
        Hidden 36..37 g4 "`"
        Hidden 39..43 g3 "](z)"
        Hidden 46..47 g5 "["
        Link 47..48 "h"
        Hidden 48..52 g5 "](u)"
        Hidden 54..57 g6 "## "
        Heading(2) 54..76 "## [In *head*](h \"t\")\n"
        Hidden 57..58 g7 "["
        Link 58..67 "In *head*"
        Hidden 61..62 g8 "*"
        Emphasis 62..66 "head"
        Hidden 66..67 g8 "*"
        Hidden 67..75 g7 "](h \"t\")"
        group g0 0..5
        group g1 6..30
        group g2 7..18
        group g3 31..43
        group g4 34..37
        group g5 46..52
        group g6 54..75
        group g7 57..75
        group g8 61..67
        link Inline text 1..1 full 0..5 "x"
        link Inline text 7..18 full 6..30 "https://y"
        link Inline text 32..39 full 31..43 "z"
        link Inline text 47..48 full 46..52 "u"
        link Inline text 58..67 full 57..75 "h"
        block 0..53
        block 54..76
        "###,
    );
}

/// Only a YAML block at offset 0 is frontmatter. A later `---` directly above
/// text is a rule, and what follows it is formatted.
#[test]
fn rule_directly_above_text_is_a_rule() {
    golden(
        "p\n\n---\n## H\n- **b**\n\n```\nc\n```\n---\n",
        r###"
        Transparent 3..6 g0 "---"
        HorizontalRule 3..7 "---\n"
        Hidden 7..10 g1 "## "
        Heading(2) 7..12 "## H\n"
        Transparent 12..13 g2 "-"
        ListItem(1) 12..20 "- **b**\n"
        Hidden 14..16 g3 "**"
        Strong 16..17 "b"
        Hidden 17..19 g3 "**"
        Hidden 21..25 g4 "```\n"
        CodeBlock 25..27 "c\n"
        Hidden 27..31 g4 "```\n"
        Transparent 31..34 g5 "---"
        HorizontalRule 31..35 "---\n"
        group g0 3..6
        group g1 7..11
        group g2 12..19
        group g3 14..19
        group g4 21..30
        group g5 31..34
        deco Rule 3..7
        deco Bullet(1) 12..13
        deco Rule 31..35
        code 25..27 -
        block 0..2
        block 3..7
        block 7..12
        block 12..20
        block 21..31
        block 31..35
        "###,
    );
}

/// The same between frontmatter and a reference definition: offsets count
/// from the start of the file.
#[test]
fn rules_after_frontmatter() {
    golden(
        "---\na: 1\n---\n---\n[ü][r]\n\n---\n[r]: /u\n---\n",
        r#"
        Hidden 0..4 g0 "---\n"
        Frontmatter 4..9 "a: 1\n"
        Hidden 9..13 g0 "---\n"
        Transparent 13..16 g1 "---"
        HorizontalRule 13..17 "---\n"
        Hidden 17..18 g2 "["
        Link 18..19 "ü"
        Hidden 19..23 g2 "][r]"
        Transparent 25..28 g3 "---"
        HorizontalRule 25..29 "---\n"
        Muted 29..36 "[r]: /u"
        Transparent 37..40 g4 "---"
        HorizontalRule 37..41 "---\n"
        group g0 0..12
        group g1 13..16
        group g2 17..23
        group g3 25..28
        group g4 37..40
        deco Rule 13..17
        deco Rule 25..29
        deco Rule 37..41
        link Reference text 18..19 full 17..23 "/u"
        frontmatter 0..13
        block 0..13
        block 13..17
        block 17..24
        block 25..29
        block 29..37
        block 37..41
        "#,
    );
}

/// `\|` in a table cell is a pipe: its backslash is hidden, inside code too.
/// Outside a table, code shows its backslashes.
#[test]
fn escaped_pipe_in_table_code() {
    golden(
        "| a |\n|---|\n| `x \\| y` \\| z |\n\n`p \\| q`\n",
        r###"
        Transparent 0..1 g0 "|"
        TableRow 0..30 "| a |\n|---|\n| `x \\| y` \\| z |\n"
        TableHeader 2..3 "a"
        Transparent 4..5 g0 "|"
        Transparent 6..11 g1 "|---|"
        Transparent 12..13 g2 "|"
        Hidden 14..15 g3 "`"
        InlineCode 15..21 "x \\| y"
        Hidden 17..18 g3 "\\"
        Hidden 21..22 g3 "`"
        Hidden 23..24 g4 "\\"
        Transparent 28..29 g2 "|"
        Hidden 31..32 g5 "`"
        InlineCode 32..38 "p \\| q"
        Hidden 38..39 g5 "`"
        group g0 0..5
        group g1 6..11
        group g2 12..29
        group g3 14..22
        group g4 23..25
        group g5 31..39
        deco TableGrid(#0) 0..30
        table 0..30 [None]
        row header 0..6 cells [2..3] pipes [0 4]
        row delim 6..12 cells [7..10] pipes [6 10]
        row body 12..30 cells [14..27] pipes [12 28]
        block 0..30
        block 31..40
        "###,
    );
}

/// Table rows inside a list item.
#[test]
fn table_inside_list_item() {
    golden(
        "- | a |\n  |---|\n  | 1 |\n",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..24 "- | a |\n  |---|\n  | 1 |\n"
        TableRow 0..24 "- | a |\n  |---|\n  | 1 |\n"
        Transparent 2..3 g0 "|"
        TableHeader 4..5 "a"
        Transparent 6..7 g0 "|"
        Transparent 10..15 g1 "|---|"
        Transparent 18..19 g2 "|"
        Transparent 22..23 g2 "|"
        group g0 0..7
        group g1 8..15
        group g2 16..23
        deco Bullet(1) 0..1
        deco TableGrid(#0) 0..24
        table 0..24 [None]
          row header 0..8 cells [4..5] pipes [2 6]
          row delim 8..16 cells [11..14] pipes [10 14]
          row body 16..24 cells [20..21] pipes [18 22]
        block 0..24
        "#,
    );
}

/// Over the row cap: oversized, no TableGrid, no transparent pipes (styled source).
#[test]
fn table_over_row_cap_is_oversized() {
    golden_with(
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n",
        &ParseOptions {
            max_table_rows: 2,
            ..Default::default()
        },
        r#"
        TableRow 0..40 "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n"
        TableHeader 2..3 "a"
        TableHeader 6..7 "b"
        table 0..40 [None,None] oversized
          row header 0..10 cells [2..3 6..7] pipes [0 4 8]
          row delim 10..20 cells [11..14 15..18] pipes [10 14 18]
          row body 20..30 cells [22..23 26..27] pipes [20 24 28]
          row body 30..40 cells [32..33 36..37] pipes [30 34 38]
        block 0..40
        "#,
    );
}

/// Over the cell cap: oversized.
#[test]
fn table_over_cell_cap_is_oversized() {
    golden_with(
        "| a | b |\n|---|---|\n| 1 | 2 |\n",
        &ParseOptions {
            max_table_cells: 3,
            ..Default::default()
        },
        r#"
        TableRow 0..30 "| a | b |\n|---|---|\n| 1 | 2 |\n"
        TableHeader 2..3 "a"
        TableHeader 6..7 "b"
        table 0..30 [None,None] oversized
          row header 0..10 cells [2..3 6..7] pipes [0 4 8]
          row delim 10..20 cells [11..14 15..18] pipes [10 14 18]
          row body 20..30 cells [22..23 26..27] pipes [20 24 28]
        block 0..30
        "#,
    );
}

/// Exactly at the caps is still aligned.
#[test]
fn table_at_caps_is_not_oversized() {
    golden_with(
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n",
        &ParseOptions {
            max_table_rows: 3,
            max_table_cells: 6,
            ..Default::default()
        },
        r#"
        Transparent 0..1 g0 "|"
        TableRow 0..40 "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n"
        TableHeader 2..3 "a"
        Transparent 4..5 g0 "|"
        TableHeader 6..7 "b"
        Transparent 8..9 g0 "|"
        Transparent 10..19 g1 "|---|---|"
        Transparent 20..21 g2 "|"
        Transparent 24..25 g2 "|"
        Transparent 28..29 g2 "|"
        Transparent 30..31 g3 "|"
        Transparent 34..35 g3 "|"
        Transparent 38..39 g3 "|"
        group g0 0..9
        group g1 10..19
        group g2 20..29
        group g3 30..39
        deco TableGrid(#0) 0..40
        table 0..40 [None,None]
          row header 0..10 cells [2..3 6..7] pipes [0 4 8]
          row delim 10..20 cells [11..14 15..18] pipes [10 14 18]
          row body 20..30 cells [22..23 26..27] pipes [20 24 28]
          row body 30..40 cells [32..33 36..37] pipes [30 34 38]
        block 0..40
        "#,
    );
}

/// Containers past max_depth get no spans of their own; their lines keep the enclosing roles.
#[test]
fn nesting_beyond_cap_renders_plain() {
    golden_with(
        "- a\n  - b\n    - c **x**\n  - d\n\n> > > deep `c`\n> > two\n\n> - > - q [l](u)\n",
        &ParseOptions {
            max_depth: 2,
            ..Default::default()
        },
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..4 "- a\n"
        ListItem(2) 4..30 "  - b\n    - c **x**\n  - d\n"
        Transparent 6..7 g1 "-"
        Transparent 26..27 g2 "-"
        Hidden 31..33 g3 "> "
        Quote(2) 31..54 "> > > deep `c`\n> > two\n"
        Hidden 33..35 g3 "> "
        Hidden 46..48 g4 "> "
        Hidden 48..50 g4 "> "
        Hidden 55..57 g5 "> "
        Quote(1) 55..72 "> - > - q [l](u)\n"
        ListItem(1) 55..72 "> - > - q [l](u)\n"
        Transparent 57..58 g5 "-"
        group g0 0..3
        group g1 4..9
        group g2 24..29
        group g3 31..45
        group g4 46..53
        group g5 55..71
        deco Bullet(1) 0..1
        deco Bullet(2) 6..7
        deco Bullet(2) 26..27
        deco QuoteBar(1) 31..54
        deco QuoteBar(2) 31..54
        deco QuoteBar(1) 55..72
        deco Bullet(1) 57..58
        depth_capped
        block 0..30
        block 31..54
        block 55..72
        "#,
    );
}

/// max_depth 0: no container is rendered.
#[test]
fn cap_zero_renders_every_container_plain() {
    golden_with(
        "> q\n\n- a\n\n# h\n",
        &ParseOptions {
            max_depth: 0,
            ..Default::default()
        },
        r##"
        Hidden 10..12 g0 "# "
        Heading(1) 10..14 "# h\n"
        group g0 10..13
        depth_capped
        block 0..4
        block 5..9
        block 10..14
        "##,
    );
}

// ----- regressions found by the fuzz tests -----

/// pulldown-cmark ends this list after the next line's indentation; that line still
/// belongs to the paragraph, whose emphasis spans the line break.
#[test]
fn list_range_ending_inside_next_line_indentation() {
    golden(
        "-\n _\u{301}\n$_",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..2 "-\n"
        Hidden 3..4 g1 "_"
        Emphasis 4..7 "\u{301}\n$"
        Hidden 7..8 g1 "_"
        group g0 0..1
        group g1 3..8
        deco Bullet(1) 0..1
        block 0..2
        block 2..8
        "#,
    );
}

/// A tab after the list marker: the task bracket is exactly `[x]`, the tab is part of
/// the hidden marker. The indentation before the marker stays visible text.
#[test]
fn tab_before_task_bracket() {
    golden(
        "  * \t[x] \n-\t[ ] y\n",
        r#"
        ListItem(1) 0..10 "  * \t[x] \n"
        Hidden 2..5 g0 "* \t"
        Transparent 5..8 g0 "[x]"
        Hidden 10..12 g1 "-\t"
        ListItem(1) 10..18 "-\t[ ] y\n"
        Transparent 12..15 g1 "[ ]"
        group g0 0..9
        group g1 10..17
        deco TaskBox(#0) 5..8
        deco TaskBox(#1) 12..15
        task 5..8 checked
        task 12..15 unchecked
        block 0..10
        block 10..18
        "#,
    );
}

/// An unclosed fence whose last line is blank is not closed by that line.
#[test]
fn unclosed_fence_ending_in_a_blank_line() {
    golden(
        "~~~x\ncode\n ",
        r#"
        Hidden 0..5 g0 "~~~x\n"
        CodeBlock 5..10 "code\n"
        group g0 0..9
        code 5..10 x
        block 0..10
        "#,
    );
}

/// pulldown-cmark accepts a lone `:` as a delimiter cell (left aligned).
#[test]
fn lone_colon_delimiter_cell() {
    golden(
        "| a | b |\n|---|:\n| 1 | 2 |\n",
        r#"
        Transparent 0..1 g0 "|"
        TableRow 0..27 "| a | b |\n|---|:\n| 1 | 2 |\n"
        TableHeader 2..3 "a"
        Transparent 4..5 g0 "|"
        TableHeader 6..7 "b"
        Transparent 8..9 g0 "|"
        Transparent 10..16 g1 "|---|:"
        Transparent 17..18 g2 "|"
        Transparent 21..22 g2 "|"
        Transparent 25..26 g2 "|"
        group g0 0..9
        group g1 10..16
        group g2 17..26
        deco TableGrid(#0) 0..27
        table 0..27 [None,Left]
          row header 0..10 cells [2..3 6..7] pipes [0 4 8]
          row delim 10..17 cells [11..14 15..16] pipes [10 14]
          row body 17..27 cells [19..20 23..24] pipes [17 21 25]
        block 0..27
        "#,
    );
}

/// An item nested deeper than its parent's content column: pulldown-cmark's item
/// range starts in the indentation before the marker (and, after a tab, at the line
/// break before it). The marker is still found: the bullet is Transparent with a
/// Bullet decoration, a task's marker is Hidden, and the indentation stays visible.
#[test]
fn item_nested_deeper_than_its_parents_content() {
    golden(
        "- [x] done\n    - four\n",
        r#"
        Hidden 0..2 g0 "- "
        ListItem(1) 0..11 "- [x] done\n"
        Transparent 2..5 g0 "[x]"
        ListItem(2) 11..22 "    - four\n"
        Transparent 15..16 g1 "-"
        group g0 0..10
        group g1 11..21
        deco TaskBox(#0) 2..5
        deco Bullet(2) 15..16
        task 2..5 checked
        block 0..22
        "#,
    );
    golden(
        "- a\n    - [ ] t\n",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..4 "- a\n"
        ListItem(2) 4..16 "    - [ ] t\n"
        Hidden 8..10 g1 "- "
        Transparent 10..13 g1 "[ ]"
        group g0 0..3
        group g1 4..15
        deco Bullet(1) 0..1
        deco TaskBox(#0) 10..13
        task 10..13 unchecked
        block 0..16
        "#,
    );
    // A top-level item indented by two spaces.
    golden(
        "  * b\n",
        r#"
        ListItem(1) 0..6 "  * b\n"
        Transparent 2..3 g0 "*"
        group g0 0..5
        deco Bullet(1) 2..3
        block 0..6
        "#,
    );
    golden(
        "- a\n\t- tab\n",
        r#"
        Transparent 0..1 g0 "-"
        ListItem(1) 0..4 "- a\n"
        ListItem(2) 4..11 "\t- tab\n"
        Transparent 5..6 g1 "-"
        group g0 0..3
        group g1 4..10
        deco Bullet(1) 0..1
        deco Bullet(2) 5..6
        block 0..11
        "#,
    );
    golden(
        "> - a\n>     - b\n",
        r#"
        Hidden 0..2 g0 "> "
        ListItem(1) 0..6 "> - a\n"
        Quote(1) 0..16 "> - a\n>     - b\n"
        Transparent 2..3 g0 "-"
        Hidden 6..8 g1 "> "
        ListItem(2) 6..16 ">     - b\n"
        Transparent 12..13 g1 "-"
        group g0 0..5
        group g1 6..15
        deco QuoteBar(1) 0..16
        deco Bullet(1) 2..3
        deco Bullet(2) 12..13
        block 0..16
        "#,
    );
}
