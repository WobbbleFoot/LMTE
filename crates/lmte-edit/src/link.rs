//! Link dialog support: finding the link at the caret and writing `[text](url)`.

use crate::doc::{Doc, Node, NodeKind};
use crate::text::{Bias, CharIndex, Edits, escaping_backslash_before};
use crate::{EditResult, Selection};
use lmte_model::CharRange;
use pulldown_cmark::LinkType;
use std::ops::Range;

pub(crate) fn link_at(text: &str, caret: usize) -> Option<(CharRange, String, String)> {
    let idx = CharIndex::new(text);
    let p = idx.byte_of(text, caret);
    let doc = Doc::parse(text);
    let links = doc
        .nodes
        .iter()
        .filter(|n| !n.in_image && matches!(n.kind, NodeKind::Link { .. }));
    let mut best = None;
    for n in links {
        if n.full.start <= p && p < n.full.end {
            best = Some(n);
            break;
        }
        if n.full.end == p && best.is_none() {
            best = Some(n);
        }
    }
    let to_chars = |r: Range<usize>| idx.char_of(text, r.start)..idx.char_of(text, r.end);
    if let Some(n) = best {
        let NodeKind::Link { ty, dest, .. } = &n.kind else {
            unreachable!()
        };
        let label = source_of(text, n).map_or(String::new(), |i| text[i].to_string());
        let url = if *ty == LinkType::Email && !dest.to_ascii_lowercase().starts_with("mailto:") {
            format!("mailto:{dest}")
        } else {
            dest.clone()
        };
        return Some((to_chars(n.full.clone()), label, url));
    }
    let (r, url) = bare_url_at(&doc, p)?;
    let label = text[r.clone()].to_string();
    Some((to_chars(r), label, url))
}

/// The text of link `n` as written. The parser's first piece of it starts after
/// an escaping backslash.
fn source_of(text: &str, n: &Node) -> Option<Range<usize>> {
    let mut r = n.inner.clone()?;
    if escaping_backslash_before(text, r.start) {
        r.start -= 1;
    }
    Some(r)
}

/// A bare `http://`, `https://` or `www.` URL around byte `p`, outside code,
/// links and raw HTML (a simplified form of GFM's extended autolinks).
fn bare_url_at(doc: &Doc, p: usize) -> Option<(Range<usize>, String)> {
    let text = doc.text;
    let ri = doc.regions_in(p, p).find(|&ri| {
        doc.regions[ri]
            .segs
            .iter()
            .any(|s| !s.atomic && s.range.start <= p && p <= s.range.end)
    })?;
    let reg = &doc.regions[ri];
    let stop = |c: char| c.is_whitespace() || c == '<' || c == '>';
    let lo = reg.block.start;
    let hi = reg.block.end.min(text.len());
    let mut a = p;
    while a > lo {
        let c = text[..a].chars().next_back()?;
        if stop(c) {
            break;
        }
        a -= c.len_utf8();
    }
    let mut b = p;
    while b < hi {
        let c = text[b..].chars().next()?;
        if stop(c) {
            break;
        }
        b += c.len_utf8();
    }
    let token = &text[a..b];
    let lower = token.to_ascii_lowercase();
    let mut start = None;
    for pat in ["https://", "http://", "www."] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(pat) {
            let at = from + i;
            let ok_before =
                at == 0 || matches!(token.as_bytes()[at - 1], b'*' | b'_' | b'~' | b'(');
            if ok_before && start.is_none_or(|s| at < s) {
                start = Some(at);
            }
            from = at + pat.len();
        }
    }
    let us = a + start?;
    let mut ue = b;
    // Trailing punctuation and unbalanced closing parentheses are not part of it.
    loop {
        let s = &text[us..ue];
        let Some(last) = s.chars().next_back() else {
            break;
        };
        if matches!(
            last,
            '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"' | ';'
        ) {
            ue -= last.len_utf8();
            continue;
        }
        if last == ')' && s.matches(')').count() > s.matches('(').count() {
            ue -= 1;
            continue;
        }
        break;
    }
    let url_text = &text[us..ue];
    let lower = url_text.to_ascii_lowercase();
    let host_start = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        4
    };
    if url_text.len() <= host_start
        || !url_text[host_start..].starts_with(|c: char| c.is_alphanumeric())
    {
        return None;
    }
    if !(us <= p && p <= ue) {
        return None;
    }
    // Not inside any inline construct (links, code, raw HTML).
    if reg
        .nodes
        .iter()
        .any(|&ni| doc.nodes[ni].full.start < ue && us < doc.nodes[ni].full.end)
    {
        return None;
    }
    let url = if lower.starts_with("www.") {
        format!("http://{url_text}")
    } else {
        url_text.to_string()
    };
    Some((us..ue, url))
}

/// A CommonMark autolink URI: a 2-32 character scheme, `:`, then no spaces,
/// controls, `<` or `>`.
fn is_autolink_uri(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    (2..=32).contains(&scheme.len())
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        && !rest
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>')
}

fn one_line(s: &str) -> String {
    s.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// Link text with brackets escaped and no trailing escaping backslash. Brackets
/// in code spans, images and raw HTML are part of those and stay.
fn escape_label(label: &str) -> String {
    let atoms = if label.contains(['[', ']']) {
        atoms(label)
    } else {
        Vec::new()
    };
    let mut out = String::with_capacity(label.len() + 4);
    for (i, c) in label.char_indices() {
        if (c == '[' || c == ']')
            && !atoms.iter().any(|a| a.contains(&i))
            && !escaping_backslash_before(&out, out.len())
        {
            out.push('\\');
        }
        out.push(c);
    }
    if escaping_backslash_before(&out, out.len()) {
        out.push('\\');
    }
    out
}

/// Code spans, images and raw HTML in a one-line link text.
fn atoms(label: &str) -> Vec<Range<usize>> {
    // A letter in front keeps it a paragraph whatever it starts with.
    let line = format!("x{label}");
    Doc::parse(&line)
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, NodeKind::Code | NodeKind::Image | NodeKind::Html))
        .map(|n| n.full.start - 1..n.full.end - 1)
        .collect()
}

/// A link destination: bare when CommonMark allows it, else `<...>`.
fn format_dest(url: &str) -> String {
    let angle = url.starts_with('<')
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '(' || c == ')');
    let mut out = String::with_capacity(url.len() + 4);
    for (i, c) in url.char_indices() {
        let rest = &url[i + c.len_utf8()..];
        let escape = match c {
            '\\' => rest.chars().next().is_none_or(|n| n.is_ascii_punctuation()),
            '<' | '>' => angle,
            '&' => looks_like_entity(&url[i..]),
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(c);
    }
    if angle { format!("<{out}>") } else { out }
}

fn format_title(title: &str) -> String {
    let mut out = String::from("\"");
    for (i, c) in title.char_indices() {
        let rest = &title[i + c.len_utf8()..];
        if c == '"' || (c == '\\' && rest.chars().next().is_none_or(|n| n.is_ascii_punctuation())) {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn looks_like_entity(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 1;
    if b.get(i) == Some(&b'#') {
        i += 1;
        if matches!(b.get(i), Some(b'x') | Some(b'X')) {
            i += 1;
        }
    }
    let start = i;
    while i < b.len() && b[i].is_ascii_alphanumeric() && i - start < 32 {
        i += 1;
    }
    i > start && b.get(i) == Some(&b';')
}

pub(crate) fn insert_link(
    text: &str,
    sel: Selection,
    label: &str,
    url: &str,
    existing: Option<CharRange>,
) -> EditResult {
    let idx = CharIndex::new(text);
    let range = existing.clone().unwrap_or_else(|| sel.range());
    let len = idx.len_chars();
    let (cs, ce) = (
        range.start.min(len),
        range.end.min(len).max(range.start.min(len)),
    );
    let s = idx.byte_of(text, cs);
    let e = idx.byte_of(text, ce);
    let url = one_line(url).trim().to_string();
    let mut label = one_line(label);
    if label.trim().is_empty() {
        label = url.clone();
    }
    if label.is_empty() && url.is_empty() {
        return EditResult::default();
    }
    let doc = existing.as_ref().map(|_| Doc::parse(text));
    let node = doc.as_ref().and_then(|d| {
        d.nodes
            .iter()
            .find(|n| !n.in_image && n.full == (s..e) && matches!(n.kind, NodeKind::Link { .. }))
    });
    // An unchanged text stays exactly as written: it already works as link text.
    let source = node
        .filter(|n| !n.is_atomic())
        .and_then(|n| source_of(text, n))
        .map(|i| &text[i])
        .filter(|old| one_line(old) == label);
    let label_source = source.map_or_else(|| escape_label(&label), str::to_string);
    let new = match node.map(|n| &n.kind) {
        Some(NodeKind::Link { ty, dest, id, .. })
            if matches!(
                ty,
                LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut
            ) && *dest == url =>
        {
            format!("[{label_source}][{id}]")
        }
        Some(NodeKind::Link {
            ty: LinkType::Autolink,
            ..
        }) if label == url && is_autolink_uri(&url) => {
            format!("<{url}>")
        }
        Some(NodeKind::Link { title, .. }) if !title.is_empty() => {
            format!(
                "[{label_source}]({} {})",
                format_dest(&url),
                format_title(title)
            )
        }
        _ => format!("[{label_source}]({})", format_dest(&url)),
    };
    let mut edits = Edits::new();
    edits.replace(s..e, new);
    edits.finish(text, &idx, |m| {
        Some(Selection::caret(m.map(ce, Bias::Right)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_escape_brackets_once() {
        assert_eq!(escape_label("a]b"), "a\\]b");
        assert_eq!(escape_label("a\\]b"), "a\\]b");
        assert_eq!(escape_label("[x]"), "\\[x\\]");
        assert_eq!(escape_label("end\\"), "end\\\\");
        assert_eq!(escape_label("end\\\\"), "end\\\\");
    }

    #[test]
    fn destinations() {
        assert_eq!(format_dest("https://a.b/c"), "https://a.b/c");
        assert_eq!(format_dest("a b"), "<a b>");
        assert_eq!(format_dest("x(1)"), "<x(1)>");
        assert_eq!(format_dest("a b<c>"), "<a b\\<c\\>>");
        assert_eq!(format_dest("C:\\dir"), "C:\\dir");
        assert_eq!(format_dest("a\\*"), "a\\\\*");
        assert_eq!(format_dest("q?a=1&amp;b"), "q?a=1\\&amp;b");
        assert_eq!(format_dest(""), "");
    }
}
