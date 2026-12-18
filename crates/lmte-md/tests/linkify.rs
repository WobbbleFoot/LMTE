//! The bare-URL finder (`find_bare_urls`) against the GFM extended-autolink examples,
//! and its use inside `parse`.

mod common;

use common::doc;
use lmte_md::find_bare_urls;
use lmte_model::LinkKind;
use std::time::Instant;

fn urls(t: &str) -> Vec<&str> {
    find_bare_urls(t).into_iter().map(|r| &t[r]).collect()
}

#[test]
fn gfm_spec_www_examples() {
    assert_eq!(urls("www.commonmark.org"), ["www.commonmark.org"]);
    assert_eq!(
        urls("Visit www.commonmark.org/help for more information."),
        ["www.commonmark.org/help"]
    );
    assert_eq!(urls("Visit www.commonmark.org."), ["www.commonmark.org"]);
    assert_eq!(
        urls("Visit www.commonmark.org/a.b."),
        ["www.commonmark.org/a.b"]
    );
}

#[test]
fn gfm_spec_parenthesis_balancing() {
    assert_eq!(
        urls("www.google.com/search?q=Markup+(business)"),
        ["www.google.com/search?q=Markup+(business)"]
    );
    assert_eq!(
        urls("www.google.com/search?q=Markup+(business)))"),
        ["www.google.com/search?q=Markup+(business)"]
    );
    assert_eq!(
        urls("(www.google.com/search?q=Markup+(business))"),
        ["www.google.com/search?q=Markup+(business)"]
    );
    assert_eq!(
        urls("(www.google.com/search?q=Markup+(business)"),
        ["www.google.com/search?q=Markup+(business)"]
    );
    // Interior parentheses are never trimmed.
    assert_eq!(
        urls("www.google.com/search?q=(business))+ok"),
        ["www.google.com/search?q=(business))+ok"]
    );
    assert_eq!(
        urls("(Visit https://encrypted.google.com/search?q=Markup+(business))"),
        ["https://encrypted.google.com/search?q=Markup+(business)"]
    );
}

#[test]
fn gfm_spec_entities_and_angle_bracket() {
    assert_eq!(
        urls("www.google.com/search?q=commonmark&hl=en"),
        ["www.google.com/search?q=commonmark&hl=en"]
    );
    assert_eq!(
        urls("www.google.com/search?q=commonmark&hl;"),
        ["www.google.com/search?q=commonmark"]
    );
    assert_eq!(urls("www.commonmark.org/he<lp"), ["www.commonmark.org/he"]);
    // A plain trailing semicolon is punctuation.
    assert_eq!(urls("see https://a.com/x;"), ["https://a.com/x"]);
}

#[test]
fn gfm_spec_url_examples() {
    assert_eq!(urls("http://commonmark.org"), ["http://commonmark.org"]);
    // ftp:// and email autolinks are not linkified by LMTE.
    assert!(urls("Anonymous FTP is available at ftp://foo.bar.baz.").is_empty());
    assert!(urls("mail foo@bar.baz now").is_empty());
}

#[test]
fn underscores_in_last_two_domain_segments() {
    assert!(urls("www.xxx.yyy._zzz").is_empty());
    assert!(urls("www.xxx._yyy.zzz").is_empty());
    assert_eq!(urls("www._xxx.yyy.zzz"), ["www._xxx.yyy.zzz"]);
    assert!(urls("http://a_b.com").is_empty());
    assert_eq!(urls("http://a_b.c.com/x_y"), ["http://a_b.c.com/x_y"]);
    // A trailing underscore is punctuation, not part of the domain.
    assert_eq!(urls("www.a.com_"), ["www.a.com"]);
    assert!(urls("www.a.com_/path").is_empty());
}

#[test]
fn trailing_punctuation_is_trimmed() {
    for (t, want) in [
        ("https://a.com.", "https://a.com"),
        ("https://a.com,", "https://a.com"),
        ("https://a.com/x?!", "https://a.com/x"),
        ("https://a.com/x:", "https://a.com/x"),
        ("https://a.com/x*_~", "https://a.com/x"),
        ("\"https://a.com/x\"", "https://a.com/x"),
        ("'https://a.com/x'", "https://a.com/x"),
        ("https://a.com/x.y.", "https://a.com/x.y"),
    ] {
        assert_eq!(urls(t), [want], "{t:?}");
    }
}

#[test]
fn left_boundaries() {
    assert!(urls("xwww.a.com").is_empty());
    assert_eq!(urls("_www.a.com"), ["www.a.com"]);
    assert_eq!(urls("*www.a.com*"), ["www.a.com"]);
    assert_eq!(urls("~www.a.com"), ["www.a.com"]);
    assert_eq!(urls("(www.a.com)"), ["www.a.com"]);
    assert!(urls("-www.a.com").is_empty());
    assert!(urls("xhttps://a.com").is_empty());
    assert_eq!(urls("(https://a.com)"), ["https://a.com"]);
    assert_eq!(urls("1https://a.com"), ["https://a.com"]);
    assert_eq!(urls("a\u{a0}www.a.com"), ["www.a.com"]);
}

#[test]
fn schemes_and_domains() {
    assert_eq!(urls("HTTPS://A.COM/X"), ["HTTPS://A.COM/X"]);
    assert_eq!(urls("Http://a.com"), ["Http://a.com"]);
    assert!(urls("WWW.A.COM").is_empty());
    assert_eq!(urls("http://localhost:8080/x"), ["http://localhost:8080/x"]);
    assert!(urls("www.").is_empty());
    assert!(urls("www. a.com").is_empty());
    assert!(urls("www.-").is_empty());
    assert!(urls("http://").is_empty());
    assert!(urls("https:// a.com").is_empty());
    assert!(urls("http://[::1]/").is_empty());
    assert_eq!(urls("www.a"), ["www.a"]);
}

#[test]
fn unicode_and_terminators() {
    assert_eq!(
        urls("https://\u{e9}.fr/\u{1f600}!"),
        ["https://\u{e9}.fr/\u{1f600}"]
    );
    let t = "caf\u{e9} https://a.com/\u{e9} x";
    let r = find_bare_urls(t);
    assert_eq!(r.len(), 1);
    assert!(t.is_char_boundary(r[0].start) && t.is_char_boundary(r[0].end));
    assert_eq!(&t[r[0].clone()], "https://a.com/\u{e9}");
    assert_eq!(urls("https://a.com/x\u{7}y"), ["https://a.com/x"]);
    assert_eq!(urls("https://a.com\u{a0}x"), ["https://a.com"]);
    assert_eq!(urls("https://a.com\u{2028}x"), ["https://a.com"]);
    assert_eq!(urls("https://a.com\u{3000}x"), ["https://a.com"]);
    assert_eq!(urls("https://a.com\tx"), ["https://a.com"]);
}

#[test]
fn several_urls_and_byte_ranges() {
    let t = "\u{1f600} www.a.com and https://b.org/c, (http://d.net)";
    let r = find_bare_urls(t);
    let got: Vec<&str> = r.iter().map(|r| &t[r.clone()]).collect();
    assert_eq!(got, ["www.a.com", "https://b.org/c", "http://d.net"]);
    // Byte offsets, not characters: the emoji is 4 bytes.
    assert_eq!(r[0].start, 5);
}

#[test]
fn work_is_bounded_on_hostile_text() {
    let start = Instant::now();
    // Every candidate but the last has `_` in its last two segments; the last one is
    // `www.a_`, whose trailing `_` is punctuation.
    let a = "www.a_".repeat(170_000);
    let found = find_bare_urls(&a);
    assert_eq!(found.len(), 1);
    assert_eq!(&a[found[0].clone()], "www.a");
    assert_eq!(found[0].end, a.len() - 1);
    let b = format!(
        "{}https://a.com{}",
        "(".repeat(100_000),
        ")".repeat(100_000)
    );
    assert_eq!(urls(&b), ["https://a.com"]);
    let c = format!("https://a.com/{}", ")".repeat(200_000));
    assert_eq!(urls(&c), ["https://a.com/"]);
    let d = format!("https://{}.com", "a".repeat(500_000));
    assert!(find_bare_urls(&d).is_empty());
    // Rejected candidates must not rescan the rest of a space-free run.
    let f = "(www.a_?x".repeat(120_000);
    assert!(find_bare_urls(&f).is_empty());
    let g = "(www.a_b/".repeat(120_000);
    assert!(find_bare_urls(&g).is_empty());
    let h = format!("(www.a_{}x", "!".repeat(300_000));
    assert!(find_bare_urls(&h).is_empty());
    let i = format!("www.a_{}", "!".repeat(300_000));
    assert_eq!(urls(&i), ["www.a"]);
    let e = "http://a.b/x ".repeat(50_000);
    assert_eq!(find_bare_urls(&e).len(), 50_000);
    let elapsed = start.elapsed();
    println!("linkifier hostile inputs: {elapsed:?}");
    assert!(
        elapsed.as_secs() < 10,
        "linkifier is not linear: {elapsed:?}"
    );
}

#[test]
fn parse_linkifies_text_in_every_inline_context() {
    let src = "# see www.h.com\n\n- item https://l.org/x.\n\n| c |\n|---|\n|www.t.com|\n\n> quoted\n> www.q.com\n\n**www.b.com** and *https://e.org*\n";
    let d = doc(src);
    let bare: Vec<&str> = d
        .links
        .iter()
        .filter(|l| l.kind == LinkKind::Bare)
        .map(|l| l.dest.as_str())
        .collect();
    assert_eq!(
        bare,
        [
            "http://www.h.com",
            "https://l.org/x",
            "http://www.t.com",
            "http://www.q.com",
            "http://www.b.com",
            "https://e.org"
        ]
    );
}

#[test]
fn parse_never_linkifies_code_link_text_alt_html_or_frontmatter() {
    let src = "---\nurl: https://fm.org\n---\n\n`https://c.org` [https://t.org](x) ![https://a.org](y)\n\n    https://ind.org\n\n```\nhttps://f.org\n```\n\n<div>\nhttps://h.org\n</div>\n\n<span>https://s.org</span>\n";
    let d = doc(src);
    let bare: Vec<&str> = d
        .links
        .iter()
        .filter(|l| l.kind == LinkKind::Bare)
        .map(|l| l.dest.as_str())
        .collect();
    // Only the text inside the inline HTML span is ordinary Markdown text.
    assert_eq!(bare, ["https://s.org"]);
}

#[test]
fn parse_respects_word_boundaries_across_inline_events() {
    // The character before a text event comes from the source: `>` of inline HTML
    // is not a `www.` boundary, and a letter in the same run blocks a scheme.
    let d = doc("a<br>www.b.com and xhttps://c.com\n");
    assert!(d.links.is_empty(), "{:?}", d.links);
    // An emphasis closer is an allowed boundary for both forms.
    let d = doc("**a**www.b.com **a**https://c.com\n");
    let dests: Vec<&str> = d.links.iter().map(|l| l.dest.as_str()).collect();
    assert_eq!(dests, ["http://www.b.com", "https://c.com"]);
}
