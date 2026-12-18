//! Test helpers: a marker notation for text plus selection, result checks,
//! a seeded RNG and a pulldown-cmark event dump.
//!
//! Notation: `‸` is a caret; `«` is the selection anchor and `»` its head
//! (`»…«` is a backwards selection). Markers never occur in test documents.

#![allow(dead_code)]

use lmte_edit::{EditResult, Selection};
use pulldown_cmark::{Event, Options, Parser, Tag};

pub fn parse(marked: &str) -> (String, Selection) {
    let mut text = String::new();
    let (mut anchor, mut head, mut caret) = (None, None, None);
    let mut n = 0;
    for c in marked.chars() {
        match c {
            '«' => anchor = Some(n),
            '»' => head = Some(n),
            '‸' => caret = Some(n),
            _ => {
                text.push(c);
                n += 1;
            }
        }
    }
    let sel = match (anchor, head, caret) {
        (Some(a), Some(h), None) => Selection { anchor: a, head: h },
        (None, None, Some(c)) => Selection::caret(c),
        _ => panic!("need one caret or one «…» pair in {marked:?}"),
    };
    (text, sel)
}

pub fn render(text: &str, sel: Selection) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    for i in 0..=chars.len() {
        if sel.is_empty() {
            if i == sel.anchor {
                out.push('‸');
            }
        } else {
            if i == sel.anchor {
                out.push('«');
            }
            if i == sel.head {
                out.push('»');
            }
        }
        if let Some(c) = chars.get(i) {
            out.push(*c);
        }
    }
    out
}

/// Checks the result's invariants against `text`.
pub fn check(text: &str, res: &EditResult) {
    let len = text.chars().count();
    let mut last_end: Option<usize> = None;
    for r in &res.replacements {
        assert!(r.range.start <= r.range.end, "inverted range in {res:?}");
        assert!(r.range.end <= len, "range past end ({len}) in {res:?}");
        if let Some(e) = last_end {
            assert!(
                r.range.start > e,
                "replacements not sorted / overlapping / touching: {res:?}"
            );
        }
        let old: String = text
            .chars()
            .skip(r.range.start)
            .take(r.range.len())
            .collect();
        assert_ne!(old, r.text, "no-op replacement in {res:?}");
        last_end = Some(r.range.end);
    }
    if res.replacements.is_empty() {
        assert!(res.selection.is_none(), "selection without edits: {res:?}");
    }
    let new_len = res.apply(text).chars().count();
    if let Some(s) = res.selection {
        assert!(
            s.anchor <= new_len && s.head <= new_len,
            "selection {s:?} past end {new_len}"
        );
    }
}

/// Runs `f` on a marked document and renders the outcome the same way. A
/// result with no replacements renders the input unchanged.
pub fn run(marked: &str, f: impl Fn(&str, Selection) -> EditResult) -> String {
    let (text, sel) = parse(marked);
    let res = f(&text, sel);
    check(&text, &res);
    let out = res.apply(&text);
    render(&out, res.selection.unwrap_or(sel))
}

/// Same, but also returns whether anything changed.
pub fn run_changed(marked: &str, f: impl Fn(&str, Selection) -> EditResult) -> (String, bool) {
    let (text, sel) = parse(marked);
    let res = f(&text, sel);
    check(&text, &res);
    let changed = !res.replacements.is_empty();
    (
        render(&res.apply(&text), res.selection.unwrap_or(sel)),
        changed,
    )
}

pub fn options() -> Options {
    let mut o = Options::empty();
    o.insert(Options::ENABLE_TABLES);
    o.insert(Options::ENABLE_STRIKETHROUGH);
    o.insert(Options::ENABLE_TASKLISTS);
    o.insert(Options::ENABLE_GFM);
    o.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    o
}

/// Compact rendering of the inline structure: `S(...)` strong, `E(...)`
/// emphasis, `D(...)` strikethrough, `C(...)` code, `L(...)` link, text as is;
/// blocks separated by `|`.
pub fn shape(text: &str) -> String {
    let mut out = String::new();
    for ev in Parser::new_ext(text, options()) {
        match ev {
            Event::Start(Tag::Strong) => out.push_str("S("),
            Event::Start(Tag::Emphasis) => out.push_str("E("),
            Event::Start(Tag::Strikethrough) => out.push_str("D("),
            Event::Start(Tag::Link { .. }) => out.push_str("L("),
            Event::End(pulldown_cmark::TagEnd::Strong)
            | Event::End(pulldown_cmark::TagEnd::Emphasis)
            | Event::End(pulldown_cmark::TagEnd::Strikethrough)
            | Event::End(pulldown_cmark::TagEnd::Link) => out.push(')'),
            Event::End(pulldown_cmark::TagEnd::Paragraph)
            | Event::End(pulldown_cmark::TagEnd::Heading(_))
            | Event::End(pulldown_cmark::TagEnd::TableCell)
            | Event::End(pulldown_cmark::TagEnd::Item) => out.push('|'),
            Event::Text(t) => out.push_str(&t),
            Event::Code(t) => {
                out.push_str("C(");
                out.push_str(&t);
                out.push(')');
            }
            Event::SoftBreak => out.push(' '),
            _ => {}
        }
    }
    out
}

/// Small seeded xorshift64* generator.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.next() % den < num
    }
}
