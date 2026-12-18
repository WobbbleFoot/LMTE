//! Bold / Italic / Strikethrough and the inline half of Clear formatting.

use crate::doc::{Doc, LineKind, Node, NodeKind, Region};
use crate::text::{
    Bias, CharIndex, Edits, escaping_backslash_before, is_punct, next_char, prev_char,
};
use crate::{EditResult, InlineStyle, Selection};
use pulldown_cmark::{Event, Parser, Tag};
use std::ops::Range;

fn marker(style: InlineStyle) -> &'static str {
    match style {
        InlineStyle::Bold => "**",
        InlineStyle::Italic => "*",
        InlineStyle::Strikethrough => "~~",
    }
}

fn is_style(n: &Node, style: InlineStyle) -> bool {
    matches!(
        (&n.kind, style),
        (NodeKind::Strong, InlineStyle::Bold)
            | (NodeKind::Emph, InlineStyle::Italic)
            | (NodeKind::Strike, InlineStyle::Strikethrough)
    )
}

pub(crate) fn toggle_inline(text: &str, sel: Selection, style: InlineStyle) -> EditResult {
    let idx = CharIndex::new(text);
    let r = sel.range();
    let s = idx.byte_of(text, r.start);
    let e = idx.byte_of(text, r.end);
    let doc = Doc::parse(text);
    if s == e {
        caret_toggle(&doc, &idx, s, style)
    } else {
        selection_toggle(&doc, &idx, s, e, sel, style)
    }
}

/// First and last non-whitespace content character of `reg` inside `s..e`.
fn content_bounds(text: &str, reg: &Region, s: usize, e: usize) -> Option<(usize, usize)> {
    let mut a = None;
    let mut b = None;
    for seg in &reg.segs {
        let lo = seg.range.start.max(s);
        let hi = seg.range.end.min(e);
        if lo >= hi {
            continue;
        }
        for (i, c) in text[lo..hi].char_indices() {
            if !c.is_whitespace() {
                if a.is_none() {
                    a = Some(lo + i);
                }
                b = Some(lo + i + c.len_utf8());
            }
        }
    }
    Some((a?, b?))
}

/// The selection lies inside an atomic construct (code span, raw HTML,
/// autolink, image) without covering all of its content.
fn inside_atomic(doc: &Doc, reg: &Region, a: usize, b: usize) -> bool {
    reg.nodes.iter().any(|&ni| {
        let n = &doc.nodes[ni];
        if !n.is_atomic() || n.in_image {
            return false;
        }
        let content = match n.kind {
            NodeKind::Code | NodeKind::Html => n.full.clone(),
            _ => n.inner_or_empty(),
        };
        n.full.start <= a && b <= n.full.end && !(a <= content.start && b >= content.end)
    })
}

fn delete_markers(edits: &mut Edits, n: &Node) {
    edits.delete(n.open());
    edits.delete(n.close());
}

struct Wrap {
    a: usize,
    b: usize,
    merged: Vec<usize>,
}

fn selection_toggle(
    doc: &Doc,
    idx: &CharIndex,
    s: usize,
    e: usize,
    sel: Selection,
    style: InlineStyle,
) -> EditResult {
    let text = doc.text;
    let mut cands = Vec::new();
    for ri in doc.regions_in(s, e) {
        let reg = &doc.regions[ri];
        let Some((a, b)) = content_bounds(text, reg, s, e) else {
            continue;
        };
        if inside_atomic(doc, reg, a, b) {
            continue;
        }
        let within: Vec<usize> = reg
            .nodes
            .iter()
            .copied()
            .filter(|&ni| {
                let n = &doc.nodes[ni];
                !n.in_image && is_style(n, style) && n.full.start <= a && b <= n.full.end
            })
            .collect();
        cands.push((ri, a, b, within));
    }
    if cands.is_empty() {
        return EditResult::default();
    }
    let mut edits = Edits::new();
    if cands.iter().all(|c| !c.3.is_empty()) {
        // Toggle off: every selected block already has the style.
        for (_, _, _, within) in &cands {
            for &ni in within {
                delete_markers(&mut edits, &doc.nodes[ni]);
            }
        }
        return edits.finish(text, idx, |m| Some(m.map_selection(sel)));
    }
    let m = marker(style);
    let mut wraps: Vec<Wrap> = Vec::new();
    for (ri, a, b, within) in &cands {
        if !within.is_empty() {
            continue;
        }
        if let Some(w) = compute_wrap(doc, *ri, *a, *b, style) {
            wraps.push(w);
        }
    }
    // Build, verify with a fresh parse, and drop blocks whose markers would
    // not produce the style (flanking rules can defeat any placement).
    let build = |wraps: &[Wrap]| {
        let mut ed = Edits::new();
        for w in wraps {
            for &ni in &w.merged {
                delete_markers(&mut ed, &doc.nodes[ni]);
            }
            ed.insert(w.a, m);
            ed.insert(w.b, m);
        }
        ed
    };
    let ed = build(&wraps);
    if ed.is_empty() {
        return EditResult::default();
    }
    let new_text = ed.apply(text);
    let (spans, texts) = rendered(&new_text, style);
    let bm = ed.byte_mapper();
    let ok: Vec<Wrap> = wraps
        .into_iter()
        .filter(|w| {
            let open = bm.map(w.a, Bias::Left)..bm.map(w.a, Bias::Right);
            let close = bm.map(w.b, Bias::Left)..bm.map(w.b, Bias::Right);
            let content = open.end..close.start;
            // Spans are in document order; the covering one starts at or before `content`.
            let n = spans.partition_point(|s| s.start <= content.start);
            let styled = spans[..n]
                .iter()
                .rev()
                .take(64)
                .any(|s| content.end <= s.end);
            let literal = |r: &Range<usize>| {
                let i = texts.partition_point(|t| t.end <= r.start);
                texts.get(i).is_some_and(|t| t.start < r.end)
            };
            styled && !literal(&open) && !literal(&close)
        })
        .collect();
    if ok.is_empty() {
        return EditResult::default();
    }
    edits = build(&ok);
    edits.finish(text, idx, |mp| Some(mp.map_selection(sel)))
}

/// Ranges of every span of `style` in `text`, and of every text event
/// (sorted, disjoint), from a fresh parse.
fn rendered(text: &str, style: InlineStyle) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let mut spans = Vec::new();
    let mut texts = Vec::new();
    for (ev, r) in Parser::new_ext(text, crate::doc::options()).into_offset_iter() {
        match (ev, style) {
            (Event::Start(Tag::Strong), InlineStyle::Bold)
            | (Event::Start(Tag::Emphasis), InlineStyle::Italic)
            | (Event::Start(Tag::Strikethrough), InlineStyle::Strikethrough) => spans.push(r),
            (Event::Text(_), _) => texts.push(r),
            _ => {}
        }
    }
    texts.sort_by_key(|r| r.start);
    (spans, texts)
}

/// Grows `a..b` until markers placed at its ends nest properly with every
/// other construct, merges same-style spans it overlaps or touches, and moves
/// the ends so the markers can open and close.
fn compute_wrap(
    doc: &Doc,
    ri: usize,
    mut a: usize,
    mut b: usize,
    style: InlineStyle,
) -> Option<Wrap> {
    let text = doc.text;
    let reg = &doc.regions[ri];
    let lo = reg.segs.first()?.range.start.min(reg.block.start);
    let hi = reg.block.end;
    let mut merged: Vec<usize> = Vec::new();
    for _ in 0..64 {
        let before = (a, b, merged.len());
        for seg in &reg.segs {
            if seg.atomic {
                if seg.range.start < a && a < seg.range.end {
                    a = seg.range.start;
                }
                if seg.range.start < b && b < seg.range.end {
                    b = seg.range.end;
                }
            }
        }
        for &ni in &reg.nodes {
            let n = &doc.nodes[ni];
            if n.in_image {
                continue;
            }
            let (fs, fe) = (n.full.start, n.full.end);
            if is_style(n, style) {
                if fs <= b && fe >= a {
                    if !merged.contains(&ni) {
                        merged.push(ni);
                    }
                    a = a.min(fs);
                    b = b.max(fe);
                }
                continue;
            }
            if n.is_atomic() {
                if fs < a && a < fe {
                    a = fs;
                }
                if fs < b && b < fe {
                    b = fe;
                }
                continue;
            }
            let inner = n.inner_or_empty();
            let inside = inner.start <= a && b <= inner.end;
            let covers = a <= fs && fe <= b;
            let disjoint = b <= fs || a >= fe;
            if !(inside || covers || disjoint) {
                a = a.min(fs);
                b = b.max(fe);
            }
        }
        // A literal backslash right before a marker would escape it.
        if escaping_backslash_before(text, a) {
            a -= 1;
        }
        if escaping_backslash_before(text, b) && b - 1 > a {
            b -= 1;
        }
        // Flanking: the opener must be able to open, the closer to close.
        if !can_open(text, a) {
            while a > lo {
                match prev_char(text, a) {
                    Some(c) if !c.is_whitespace() && !is_punct(c) => a -= c.len_utf8(),
                    _ => break,
                }
            }
        }
        if !can_close(text, b) {
            while b < hi {
                match next_char(text, b) {
                    Some(c) if !c.is_whitespace() && !is_punct(c) => b += c.len_utf8(),
                    _ => break,
                }
            }
        }
        if (a, b, merged.len()) == before {
            break;
        }
    }
    (a < b).then_some(Wrap { a, b, merged })
}

fn can_open(text: &str, a: usize) -> bool {
    match next_char(text, a) {
        None => false,
        Some(n) if n.is_whitespace() => false,
        Some(n) if !is_punct(n) => true,
        Some(_) => prev_char(text, a).is_none_or(|p| p.is_whitespace() || is_punct(p)),
    }
}

fn can_close(text: &str, b: usize) -> bool {
    match prev_char(text, b) {
        None => false,
        Some(p) if p.is_whitespace() => false,
        Some(p) if !is_punct(p) => true,
        Some(_) => next_char(text, b).is_none_or(|n| n.is_whitespace() || is_punct(n)),
    }
}

fn caret_toggle(doc: &Doc, idx: &CharIndex, p: usize, style: InlineStyle) -> EditResult {
    let text = doc.text;
    let li = doc.line_of(p);
    let kind = doc.line_kind(li);
    let m = marker(style);
    // An empty marker pair around the caret: remove it. On a line of its own
    // the pair parses as a rule (`****`) or a fence (`~~~~`), so this comes
    // before the line checks; it never applies inside a code span, or on a
    // code line that is not where the block starts.
    let block_starts_here = doc
        .leaf_at_line(li)
        .is_some_and(|l| doc.line_of(doc.leaves[l].range.start) == li);
    // Not part of real syntax: inside a code span, or between the characters
    // of an existing span's marker (`**b*‸*`).
    let in_syntax = doc.regions_in(p, p).any(|ri| {
        doc.regions[ri].nodes.iter().any(|&ni| {
            let n = &doc.nodes[ni];
            let inside = |r: Range<usize>| r.start < p && p < r.end;
            (n.kind == NodeKind::Code && inside(n.full.clone()))
                || inside(n.open())
                || inside(n.close())
        })
    });
    if empty_pair_at(text, p, style)
        && !in_syntax
        && (!matches!(kind, LineKind::Verbatim | LineKind::Rule) || block_starts_here)
    {
        let mut edits = Edits::new();
        edits.delete(p - m.len()..p + m.len());
        return edits.finish(text, idx, |mp| {
            Some(Selection::caret(mp.map(idx.char_of(text, p), Bias::Left)))
        });
    }
    // A line holding only empty marker pairs (`**‸**` parses as a rule) still
    // takes another pair.
    let pairs_only = {
        let line = doc.lines[li];
        let start = doc.prefix(li).end;
        let content = &text[start..line.content_end];
        let b = text.as_bytes();
        let l = b[start..p.max(start)]
            .iter()
            .rev()
            .take_while(|&&x| x == b'*' || x == b'~')
            .count();
        let r = b[p.min(line.content_end)..line.content_end]
            .iter()
            .take_while(|&&x| x == b'*' || x == b'~')
            .count();
        !content.is_empty() && p >= start && l == r && l + r == content.len() && block_starts_here
    };
    if !pairs_only
        && matches!(
            kind,
            LineKind::Verbatim | LineKind::Rule | LineKind::SetextUnderline | LineKind::Other
        )
    {
        return EditResult::default();
    }
    // Out of the line's syntax prefix (`> `, `- `, `[ ] `, `# `) into its text.
    let mut p = p.max(doc.text_start(li));
    let regions: Vec<usize> = doc.regions_in(p, p).collect();
    let nodes = || {
        regions
            .iter()
            .flat_map(|&ri| doc.regions[ri].nodes.iter().copied())
            .map(|ni| (ni, &doc.nodes[ni]))
    };
    // Inside code (or another construct a marker would break): do nothing.
    for (_, n) in nodes() {
        let strictly_inside = n.full.start < p && p < n.full.end;
        if !strictly_inside {
            continue;
        }
        if n.is_atomic() || n.in_image {
            return EditResult::default();
        }
        let inner = n.inner_or_empty();
        let in_markers = p < inner.start || p > inner.end;
        if in_markers && !is_style(n, style) {
            return EditResult::default();
        }
    }
    for &ri in &regions {
        for seg in &doc.regions[ri].segs {
            if seg.atomic && seg.range.start < p && p < seg.range.end {
                p = seg.range.start;
            }
        }
    }
    if escaping_backslash_before(text, p)
        && text
            .as_bytes()
            .get(p)
            .is_some_and(|c| c.is_ascii_punctuation())
    {
        p -= 1;
    }
    let mut edits = Edits::new();
    // Inside (or touching) a span of the style: remove its markers.
    let containing: Vec<&Node> = nodes()
        .filter(|(_, n)| !n.in_image && is_style(n, style) && n.full.start < p && p < n.full.end)
        .map(|(_, n)| n)
        .collect();
    let touching: Vec<&Node> = nodes()
        .filter(|(_, n)| {
            !n.in_image && is_style(n, style) && (n.full.start == p || n.full.end == p)
        })
        .map(|(_, n)| n)
        .collect();
    let remove = if containing.is_empty() {
        touching
    } else {
        containing
    };
    if !remove.is_empty() {
        for n in remove {
            delete_markers(&mut edits, n);
        }
        let caret = idx.char_of(text, p);
        return edits.finish(text, idx, |mp| {
            Some(Selection::caret(mp.map(caret, Bias::Right)))
        });
    }
    if kind == LineKind::Table
        && !regions.iter().any(|&ri| {
            doc.regions[ri].cell
                && doc.regions[ri].block.start <= p
                && p <= doc.regions[ri].block.end
        })
    {
        return EditResult::default();
    }
    // Right after a task box with no space (`- [x]`): keep the box a box.
    let pfx = doc.prefix(li);
    let after_box = pfx.marker_item(doc).is_some_and(|item| {
        doc.containers[item]
            .task
            .as_ref()
            .is_some_and(|t| t.end == p && t.start >= pfx.end)
    });
    let lead = if after_box { " " } else { "" };
    edits.insert(p, format!("{lead}{m}"));
    edits.insert(p, m);
    let caret = idx.char_of(text, p);
    let ml = lead.len() + m.len();
    edits.finish(text, idx, |mp| {
        Some(Selection::caret(mp.map(caret, Bias::Left) + ml))
    })
}

/// The caret sits between an opening and a closing marker with nothing between.
fn empty_pair_at(text: &str, p: usize, style: InlineStyle) -> bool {
    let c = match style {
        InlineStyle::Strikethrough => b'~',
        _ => b'*',
    };
    let b = text.as_bytes();
    let l = b[..p].iter().rev().take_while(|&&x| x == c).count();
    let r = b[p..].iter().take_while(|&&x| x == c).count();
    if l != r || (l > 0 && escaping_backslash_before(text, p - l)) {
        return false;
    }
    match style {
        InlineStyle::Bold => l == 2 || l == 3,
        InlineStyle::Italic => l == 1 || l == 3,
        InlineStyle::Strikethrough => l == 2,
    }
}

/// Inline part of Clear formatting: markers of bold, italic, strikethrough,
/// code spans and links that overlap `s..e` (or contain the caret), outside
/// tables and images.
pub(crate) fn clear_inline(doc: &Doc, s: usize, e: usize, edits: &mut Edits) {
    for ri in doc.regions_in(s, e) {
        let reg = &doc.regions[ri];
        if reg.cell || doc.in_table(reg.block.start) {
            continue;
        }
        for &ni in &reg.nodes {
            let n = &doc.nodes[ni];
            if n.in_image || n.kind == NodeKind::Image || n.kind == NodeKind::Html {
                continue;
            }
            let hit = if s == e {
                n.full.start <= s && s <= n.full.end
            } else {
                n.full.start < e && n.full.end > s
            };
            if !hit {
                continue;
            }
            if n.kind == NodeKind::Code {
                clear_code(doc, n.full.clone(), edits);
                continue;
            }
            delete_markers(edits, n);
        }
    }
}

/// Unwraps a code span, escaping what would otherwise become Markdown.
fn clear_code(doc: &Doc, full: Range<usize>, edits: &mut Edits) {
    let text = doc.text;
    let b = text.as_bytes();
    let n = b[full.start..full.end]
        .iter()
        .take_while(|&&x| x == b'`')
        .count();
    if n * 2 > full.len() {
        return;
    }
    let mut cs = full.start + n;
    let mut ce = full.end - n;
    let inner = &text[cs..ce];
    let strip = inner.len() >= 2
        && inner.starts_with([' ', '\n', '\r'])
        && inner.ends_with([' ', '\n', '\r'])
        && !inner.chars().all(|c| c == ' ');
    if strip {
        cs += 1;
        ce -= 1;
    }
    let li = doc.line_of(full.start);
    let at_line_start = doc.text_start(li) == full.start;
    let content = &text[cs..ce];
    edits.delete(full.start..cs);
    // A code span across lines holds container prefixes of the next lines,
    // which the line pass may delete: leave its content as it is.
    if !content.contains(['\n', '\r']) {
        let escaped = escape_literal(content, at_line_start);
        if escaped != content {
            edits.replace(cs..ce, escaped);
        }
    }
    edits.delete(ce..full.end);
}

/// Backslash-escapes characters that have inline meaning, plus a leading
/// character that would start a block at the beginning of a line.
fn escape_literal(s: &str, at_line_start: bool) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for (i, c) in s.char_indices() {
        let special = matches!(c, '*' | '_' | '~' | '`' | '[' | ']' | '<')
            || (c == '\\'
                && s[i + 1..]
                    .chars()
                    .next()
                    .is_none_or(|n| n.is_ascii_punctuation()))
            || (c == '&' && looks_like_entity(&s[i..]))
            || (i == 0 && at_line_start && matches!(c, '#' | '>' | '-' | '+' | '='));
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    if at_line_start {
        // `1.` / `1)` at the start of a line would begin a list.
        let digits = out.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && matches!(out.as_bytes().get(digits), Some(b'.') | Some(b')')) {
            out.insert(digits, '\\');
        }
    }
    out
}

/// `&name;`, `&#123;` or `&#x1F;` at the start of `s`.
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
