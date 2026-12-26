mod common;

use common::{Rng, check, parse, render};
use lmte_edit::{Selection, insert_link, link_at};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

/// `link_at` with the caret given by `‸`; returns (range, label, url).
fn at(m: &str) -> Option<(std::ops::Range<usize>, String, String)> {
    let (t, s) = parse(m);
    link_at(&t, s.head)
}

fn ins(m: &str, label: &str, url: &str) -> String {
    let (t, s) = parse(m);
    let r = insert_link(&t, s, label, url, None);
    check(&t, &r);
    render(&r.apply(&t), r.selection.unwrap_or(s))
}

/// Every link in `text`: (dest, title, text of its children).
fn links(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut cur: Option<(String, String, String)> = None;
    for ev in Parser::new_ext(text, common::options()) {
        match ev {
            Event::Start(Tag::Link {
                dest_url, title, ..
            }) => {
                cur = Some((dest_url.to_string(), title.to_string(), String::new()));
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some(c) = cur.as_mut() {
                    c.2.push_str(&t);
                }
            }
            Event::End(TagEnd::Link) => out.extend(cur.take()),
            _ => {}
        }
    }
    out
}

fn images(text: &str) -> usize {
    Parser::new_ext(text, common::options())
        .filter(|ev| matches!(ev, Event::Start(Tag::Image { .. })))
        .count()
}

/// Changing only the address keeps the link text as written.
#[test]
fn a_new_address_keeps_images_and_code_in_the_text() {
    for (label, dest) in [
        ("![CI](https://img.example/a.svg)", "https://ci.example"),
        ("`arr[0]`", "u"),
        ("a [b] <i title=\"[\">c</i>", "u"),
        // An escape at the very start is part of the text too.
        ("\\[1\\]", "u"),
        ("\\]", "u"),
        ("\\*a", "u"),
        ("\\\\", "u"),
    ] {
        let text = format!("x [{label}]({dest}) y");
        let (range, l, _) = link_at(&text, 3).unwrap();
        assert_eq!(l, label);
        let r = insert_link(&text, Selection::caret(3), &l, "https://new", Some(range));
        assert_eq!(r.apply(&text), format!("x [{label}](https://new) y"));
    }
}

#[test]
fn new_text_escapes_brackets_only_outside_code_and_images() {
    assert_eq!(ins("«`arr[0]`»", "`arr[0]`", "u"), "[`arr[0]`](u)‸");
    assert_eq!(
        ins("‸", "![a [b]](p.png) c] `d]` \\`e]", "u"),
        "[![a [b]](p.png) c\\] `d]` \\`e\\]](u)‸"
    );
    // Text that only looks like a definition or a block is still text.
    assert_eq!(ins("‸", "# [a]: `]`", "u"), "[# \\[a\\]: `]`](u)‸");
}

#[test]
fn finds_inline_link() {
    let want = Some((4..22, "docs".to_string(), "http://x.y".to_string()));
    assert_eq!(at("see [do‸cs](http://x.y) now"), want);
    assert_eq!(at("see ‸[docs](http://x.y) now"), want);
    assert_eq!(at("see [docs](http:‸//x.y) now"), want);
    // Right after the link still counts.
    assert_eq!(at("see [docs](http://x.y)‸ now"), want);
    assert_eq!(at("see‸ [docs](http://x.y) now"), None);
}

#[test]
fn link_text_is_source_and_url_is_unescaped() {
    assert_eq!(at("[**b**‸](u)"), Some((0..10, "**b**".into(), "u".into())));
    assert_eq!(at("[a‸](<x y>)"), Some((0..10, "a".into(), "x y".into())));
    assert_eq!(at("[a\\]b‸](u)"), Some((0..9, "a\\]b".into(), "u".into())));
    assert_eq!(at("[‸](u)"), Some((0..5, String::new(), "u".into())));
}

#[test]
fn reference_links() {
    assert_eq!(
        at("[a‸][r]\n\n[r]: /u"),
        Some((0..6, "a".into(), "/u".into()))
    );
    // Collapsed: the range includes the trailing `[]`.
    assert_eq!(
        at("[c‸][]\n\n[c]: /w"),
        Some((0..5, "c".into(), "/w".into()))
    );
    assert_eq!(
        at("x [c][]‸ y\n\n[c]: /w"),
        Some((2..7, "c".into(), "/w".into()))
    );
    assert_eq!(at("[b‸]\n\n[b]: /v"), Some((0..3, "b".into(), "/v".into())));
}

#[test]
fn autolinks_and_bare_urls() {
    assert_eq!(
        at("<http://x‸.y>"),
        Some((0..12, "http://x.y".into(), "http://x.y".into()))
    );
    assert_eq!(
        at("<a@b‸.co>"),
        Some((0..8, "a@b.co".into(), "mailto:a@b.co".into()))
    );
    assert_eq!(
        at("go to https://example.com/‸x. now"),
        Some((
            6..27,
            "https://example.com/x".into(),
            "https://example.com/x".into()
        ))
    );
    assert_eq!(
        at("(see www.exa‸mple.com)"),
        Some((
            5..20,
            "www.example.com".into(),
            "http://www.example.com".into()
        ))
    );
    assert_eq!(at("http://‸ x"), None);
    assert_eq!(at("not a ur‸l"), None);
}

#[test]
fn not_in_code_or_images() {
    assert_eq!(at("`[a](‸b)`"), None);
    assert_eq!(at("```\n[a](‸b)\n```"), None);
    assert_eq!(at("`http://x‸.y`"), None);
    assert_eq!(at("![a‸](p.png)"), None);
}

#[test]
fn multibyte_and_crlf() {
    assert_eq!(at("ü [ä‸](ö)"), Some((2..8, "ä".into(), "ö".into())));
    assert_eq!(
        at("a\r\nb [c‸](d)\r\n"),
        Some((5..11, "c".into(), "d".into()))
    );
    assert_eq!(link_at("", 0), None);
    assert_eq!(link_at("", 5), None);
    assert_eq!(at("‸"), None);
}

#[test]
fn inserts_link_over_selection() {
    assert_eq!(ins("a «sel» b", "sel", "http://x"), "a [sel](http://x)‸ b");
    assert_eq!(ins("a ‸b", "t", "u"), "a [t](u)‸b");
    assert_eq!(ins("‸", "t", "u"), "[t](u)‸");
    assert_eq!(ins("ä«ö»ü", "ö", "u"), "ä[ö](u)‸ü");
    assert_eq!(ins("a\r\n«b»\r\n", "b", "u"), "a\r\n[b](u)‸\r\n");
}

#[test]
fn escapes_label_and_url() {
    let (t, _) = parse(&ins("‸", "a]b [c", "http://x"));
    assert_eq!(t, "[a\\]b \\[c](http://x)");
    assert_eq!(
        links(&t),
        vec![("http://x".into(), String::new(), "a]b [c".into())]
    );
    let (t, _) = parse(&ins("‸", "l", "my file (1).md"));
    assert_eq!(t, "[l](<my file (1).md>)");
    assert_eq!(links(&t)[0].0, "my file (1).md");
    let (t, _) = parse(&ins("‸", "l", "a)b"));
    assert_eq!(links(&t)[0].0, "a)b");
    let (t, _) = parse(&ins("‸", "l", "x <y>"));
    assert_eq!(links(&t)[0].0, "x <y>");
    let (t, _) = parse(&ins("‸", "trailing\\", "u"));
    assert_eq!(links(&t)[0].2, "trailing\\");
}

#[test]
fn empty_label_uses_url_and_line_breaks_become_spaces() {
    let (t, _) = parse(&ins("‸", "", "http://x"));
    assert_eq!(t, "[http://x](http://x)");
    let (t, _) = parse(&ins("‸", "a\nb\r\nc", " http://x\n"));
    assert_eq!(t, "[a b c](http://x)");
    assert!(
        insert_link("ab", Selection::caret(1), "", "", None)
            .replacements
            .is_empty()
    );
    assert!(
        insert_link("ab", Selection::caret(1), " \n ", "", None)
            .replacements
            .is_empty()
    );
}

#[test]
fn replaces_existing_link() {
    let text = "see [old](u1) x";
    let r = insert_link(text, Selection::caret(6), "new", "u2", Some(4..13));
    check(text, &r);
    assert_eq!(
        render(&r.apply(text), r.selection.unwrap()),
        "see [new](u2)‸ x"
    );
    // A title is kept.
    let text = "[a](u \"T \\\"q\\\"\")";
    let (range, label, url) = link_at(text, 1).unwrap();
    assert_eq!((label.as_str(), url.as_str()), ("a", "u"));
    let r = insert_link(text, Selection::caret(1), "b", "v", Some(range));
    let out = r.apply(text);
    assert_eq!(
        links(&out),
        vec![("v".into(), "T \"q\"".into(), "b".into())]
    );
}

#[test]
fn replacing_reference_link_keeps_reference_when_url_unchanged() {
    let text = "[a][r]\n\n[r]: /u";
    let r = insert_link(text, Selection::caret(1), "b", "/u", Some(0..6));
    assert_eq!(r.apply(text), "[b][r]\n\n[r]: /u");
    let r = insert_link(text, Selection::caret(1), "b", "/other", Some(0..6));
    assert_eq!(r.apply(text), "[b](/other)\n\n[r]: /u");
    // Autolink stays an autolink when text and url are the same.
    let text = "<http://x.y>";
    let r = insert_link(
        text,
        Selection::caret(1),
        "http://z.y",
        "http://z.y",
        Some(0..12),
    );
    assert_eq!(r.apply(text), "<http://z.y>");
    // Without a scheme `<x.md>` would not be a link: use the inline form.
    let r = insert_link(text, Selection::caret(1), "x.md", "x.md", Some(0..12));
    assert_eq!(r.apply(text), "[x.md](x.md)");
    let r = insert_link(text, Selection::caret(1), "a b:c", "a b:c", Some(0..12));
    assert_eq!(links(&r.apply(text))[0].0, "a b:c");
}

#[test]
fn link_at_then_insert_round_trips() {
    for text in [
        "x [a\\]b](u) y",
        "x [**b**](<a b>) y",
        "[a][r]\n\n[r]: /u",
        "<http://x.y>",
        "[t](u \"title\")",
        "[ä](ö)",
        "[![CI](https://img.example/a.svg)](https://ci.example)",
        "[![CI][badge]](u)\n\n[badge]: /b.svg",
        "[`arr[0]`](u)",
        "[a [b] ![i\\]](p) `c[`](u)",
        "> [a\n> b [c]](u)",
        "<http://x.y/[a>",
    ] {
        let (range, label, url) = link_at(text, 1 + text.find('[').unwrap_or(1)).unwrap();
        let r = insert_link(
            text,
            Selection::caret(range.start),
            &label,
            &url,
            Some(range),
        );
        let out = r.apply(text);
        assert_eq!(links(&out), links(text), "{text:?} -> {out:?}");
        assert_eq!(images(&out), images(text), "{text:?} -> {out:?}");
    }
}

#[test]
fn random_labels_and_urls_survive_parsing() {
    let mut rng = Rng::new(2024);
    // The label is Markdown source (link_at returns it that way), so only
    // characters that render as themselves inside link text are used here.
    const L: &[&str] = &["a", "Z", "ü", "日本", " ", "[", "]", "😀", "1", "(", ")"];
    const U: &[&str] = &[
        "a", "/", ".", ":", " ", "(", ")", "<", ">", "\\", "ü", "?", "#", "%20", "&", "&amp;", "-",
        "_", "*", "\"",
    ];
    for _ in 0..2000 {
        let label: String = (0..1 + rng.below(8)).map(|_| *rng.pick(L)).collect();
        let url: String = (0..rng.below(10)).map(|_| *rng.pick(U)).collect();
        if label.trim().is_empty() {
            continue;
        }
        let text = "x ‸ y";
        let (t, s) = parse(text);
        let r = insert_link(&t, s, &label, &url, None);
        check(&t, &r);
        let out = r.apply(&t);
        let found = links(&out);
        assert_eq!(found.len(), 1, "{label:?} {url:?} -> {out:?}");
        assert_eq!(found[0].0, url.trim(), "url of {out:?}");
        assert_eq!(found[0].2, label, "label of {out:?}");
    }
}
