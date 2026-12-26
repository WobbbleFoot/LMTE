//! Heading dropdown, List dropdown and the line half of Clear formatting.

use crate::doc::{ContKind, Doc, LeafKind, LineKind, Prefix, parse_atx, skip_ws};
use crate::text::{Bias, CharIndex, Edits, is_blank};
use crate::{EditResult, ListKind, Selection};
use pulldown_cmark::{Event, Tag};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

fn sel_bytes(text: &str, idx: &CharIndex, sel: Selection) -> (usize, usize) {
    let r = sel.range();
    (idx.byte_of(text, r.start), idx.byte_of(text, r.end))
}

/// Byte offsets where an ATX heading of each level starts in `text`.
fn atx_starts(text: &str) -> Vec<(usize, u8)> {
    let mut v: Vec<(usize, u8)> = crate::doc::events(text)
        .filter_map(|(ev, r)| match ev {
            Event::Start(Tag::Heading { level, .. }) => Some((r.start, level as u8)),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}

/// Removes a setext underline so the heading text becomes a paragraph, or (with
/// `join_to_atx`) so it can carry an ATX prefix on its first line.
fn drop_underline(
    doc: &Doc,
    text_lines: &Range<usize>,
    underline: usize,
    to_atx: bool,
    edits: &mut Edits,
) {
    let last_text = text_lines.end - 1;
    let u = doc.lines[underline];
    let next_blank = underline + 1 >= doc.lines.len() || {
        let n = underline + 1;
        doc.line_kind(n) == LineKind::Blank || doc.lines[n].start == doc.lines[n].end
    };
    if !to_atx && !next_blank {
        // Keep an empty line so the text does not merge with the next paragraph.
        let p = doc.prefix(underline);
        let mut keep = p.end;
        while keep > u.start && matches!(doc.text.as_bytes()[keep - 1], b' ' | b'\t') {
            keep -= 1;
        }
        edits.delete(keep..u.content_end);
    } else {
        edits.delete(doc.lines[last_text].content_end..u.content_end);
    }
}

/// Joins the text lines of a multi-line setext heading with single spaces.
fn join_setext_lines(doc: &Doc, text_lines: &Range<usize>, edits: &mut Edits) {
    let b = doc.text.as_bytes();
    for li in text_lines.start + 1..text_lines.end {
        let prev = doc.lines[li - 1];
        let mut from = prev.content_end;
        while from > prev.start && matches!(b[from - 1], b' ' | b'\t') {
            from -= 1;
        }
        let p = doc.prefix(li);
        let to = skip_ws(b, p.end, doc.lines[li].content_end);
        edits.replace(from..to, " ");
    }
}

/// Lines of the setext heading whose leaf is `leaf`: (text lines, underline line).
fn setext_lines(doc: &Doc, leaf: usize) -> (Range<usize>, usize) {
    let r = &doc.leaves[leaf].range;
    let first = doc.line_of(r.start);
    let underline = doc.line_of(r.end - 1);
    (first..underline, underline)
}

pub(crate) fn set_heading(text: &str, sel: Selection, level: u8) -> EditResult {
    let level = level.min(6) as usize;
    let idx = CharIndex::new(text);
    let (s, e) = sel_bytes(text, &idx, sel);
    let doc = Doc::parse(text);
    let caret_only = s == e;
    let hashes = "#".repeat(level);
    // Per line group: its edits and, for level > 0, where the new `#` run starts.
    let mut groups: Vec<(Edits, Option<usize>)> = Vec::new();
    let mut seen_setext: HashSet<usize> = HashSet::new();
    let mut bared = Vec::new();
    for li in doc.touched_lines(s, e) {
        let kind = doc.line_kind(li);
        let line = doc.lines[li];
        let mut ed = Edits::new();
        let mut anchor = None;
        match kind {
            LineKind::Blank => {
                if !(caret_only && level > 0) {
                    continue;
                }
                let at = doc.prefix(li).end;
                ed.insert(at, format!("{hashes} "));
                anchor = Some(at);
            }
            LineKind::Para => {
                if level == 0 {
                    continue;
                }
                let p = doc.prefix(li);
                let start = text_after_task(&doc, li, &p);
                let ws_end = skip_ws(text.as_bytes(), start, line.content_end);
                ed.replace(start..ws_end, format!("{hashes} "));
                anchor = Some(start);
            }
            LineKind::Atx => {
                let p = doc.prefix(li);
                let Some(atx) = parse_atx(text, p.end, line.content_end) else {
                    continue;
                };
                if level == 0 {
                    ed.delete(atx.hashes.start..atx.text_start);
                    if let Some(c) = atx.closing {
                        ed.delete(c.start.max(atx.text_start)..c.end);
                    }
                    bared.push(atx.text_start..line.content_end);
                } else {
                    if atx.level == level {
                        continue;
                    }
                    ed.replace(atx.hashes.clone(), hashes.clone());
                    if atx.text_start == atx.hashes.end && atx.text_start < line.content_end {
                        ed.insert(atx.hashes.end, " ");
                    }
                    anchor = Some(atx.hashes.start);
                }
            }
            LineKind::SetextText | LineKind::SetextUnderline => {
                let Some(leaf) = doc.leaf_at_line(li) else {
                    continue;
                };
                if !seen_setext.insert(leaf) {
                    continue;
                }
                let (text_lines, underline) = setext_lines(&doc, leaf);
                if text_lines.is_empty() {
                    continue;
                }
                if level == 0 {
                    drop_underline(&doc, &text_lines, underline, false, &mut ed);
                } else {
                    let first = text_lines.start;
                    let p = doc.prefix(first);
                    let start = p.end;
                    let ws_end = skip_ws(text.as_bytes(), start, doc.lines[first].content_end);
                    ed.replace(start..ws_end, format!("{hashes} "));
                    join_setext_lines(&doc, &text_lines, &mut ed);
                    drop_underline(&doc, &text_lines, underline, true, &mut ed);
                    anchor = Some(start);
                }
            }
            LineKind::Verbatim | LineKind::Table | LineKind::Rule | LineKind::Other => continue,
        }
        if !ed.is_empty() {
            groups.push((ed, anchor));
        }
    }
    if groups.is_empty() {
        return EditResult::default();
    }
    // Verify: every line that should be a heading is one, of the right level,
    // in the edited text. Lines where the prefix is not valid (a task item, for
    // example) are left unchanged.
    let mut all = Edits::new();
    for (ed, _) in &groups {
        all.extend(ed.clone());
    }
    let edits = if level > 0 {
        let new_text = all.apply(text);
        let starts = atx_starts(&new_text);
        let bm = all.byte_mapper();
        let mut kept = Edits::new();
        for (ed, anchor) in groups {
            let Some(a) = anchor else {
                kept.extend(ed);
                continue;
            };
            let at = bm.map(a, Bias::Left);
            if starts
                .binary_search_by(|&(p, _)| p.cmp(&at))
                .is_ok_and(|i| starts[i].1 as usize == level)
            {
                kept.extend(ed);
            }
        }
        kept
    } else {
        escape_block_starts(text, &bared, &mut all);
        all
    };
    edits.finish(text, &idx, |m| Some(m.map_selection(sel)))
}

/// Start of a line's text after its prefix, skipping a task box.
fn text_after_task(doc: &Doc, li: usize, p: &Prefix) -> usize {
    let line = doc.lines[li];
    if let Some(item) = p.marker_item(doc)
        && let Some(task) = &doc.containers[item].task
        && task.start >= p.end
        && task.end <= line.content_end
    {
        return skip_ws(doc.text.as_bytes(), task.end, line.content_end);
    }
    p.end
}

/// What toggle_list works on: a list item (through its marker line or any of
/// its text lines) or a line outside lists.
enum Unit {
    Item(usize),
    Line { li: usize, at: usize },
}

fn item_chain(doc: &Doc, item: usize) -> Vec<usize> {
    let mut v = Vec::new();
    let mut cur = doc.containers[item].parent;
    while let Some(c) = cur {
        v.push(c);
        cur = doc.containers[c].parent;
    }
    v.reverse();
    v
}

fn is_item(doc: &Doc, c: usize) -> bool {
    matches!(doc.containers[c].kind, ContKind::Item { .. })
}

fn item_kind(doc: &Doc, c: usize) -> Option<ListKind> {
    match doc.containers[c].kind {
        ContKind::Item { ordered: true } => Some(ListKind::Numbered),
        ContKind::Item { ordered: false } => Some(ListKind::Bulleted),
        ContKind::Quote => None,
    }
}

/// The item a non-marker line continues, when that item is the innermost
/// container on the line.
fn continued_item(doc: &Doc, p: &Prefix) -> Option<usize> {
    let &inner = p.open.last()?;
    is_item(doc, inner).then_some(inner)
}

/// The lines after the first line of each item in `items`, each once, in order.
fn continuation_lines(doc: &Doc, items: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut ranges: Vec<(usize, usize)> = items
        .map(|i| {
            (
                doc.containers[i].first_line + 1,
                doc.containers[i].last_line,
            )
        })
        .filter(|(a, b)| a <= b)
        .collect();
    ranges.sort_unstable();
    let mut out = Vec::new();
    let mut next = 0;
    for (a, b) in ranges {
        for li in a.max(next)..=b {
            out.push(li);
        }
        next = next.max(b + 1);
    }
    out
}

/// Removes the continuation indentation of every item in `items` (items whose
/// markers are being removed). Each line's prefix is computed once.
fn strip_continuations(
    doc: &Doc,
    items: &HashSet<usize>,
    done: &mut HashSet<(usize, usize)>,
    edits: &mut Edits,
) {
    for li in continuation_lines(doc, items.iter().copied()) {
        let p = doc.prefix(li);
        for piece in &p.pieces {
            if !piece.first
                && items.contains(&piece.owner)
                && done.insert((piece.range.start, piece.range.end))
            {
                edits.delete(piece.range.clone());
            }
        }
    }
}

/// Moves the continuation lines of each item in `deltas` by its delta in
/// columns (its marker changed width).
fn shift_continuations(doc: &Doc, deltas: &HashMap<usize, isize>, edits: &mut Edits) {
    let b = doc.text.as_bytes();
    for li in continuation_lines(doc, deltas.keys().copied()) {
        let p = doc.prefix(li);
        for piece in &p.pieces {
            let Some(&delta) = deltas.get(&piece.owner) else {
                continue;
            };
            if delta == 0
                || piece.first
                || !piece.full
                || is_blank(&doc.text[piece.range.end..doc.lines[li].content_end])
            {
                continue;
            }
            let r = piece.range.clone();
            if delta > 0 {
                edits.insert(r.end, " ".repeat(delta as usize));
            } else {
                let n = (-delta) as usize;
                let spaces = b[r.clone()]
                    .iter()
                    .rev()
                    .take_while(|&&x| x == b' ')
                    .count();
                if spaces >= n {
                    edits.delete(r.end - n..r.end);
                } else {
                    let width = doc.containers[piece.owner]
                        .item
                        .as_ref()
                        .map_or(0, |i| i.width);
                    edits.replace(r, " ".repeat(width.saturating_sub(n)));
                }
            }
        }
    }
}

pub(crate) fn toggle_list(text: &str, sel: Selection, kind: ListKind) -> EditResult {
    let idx = CharIndex::new(text);
    let (s, e) = sel_bytes(text, &idx, sel);
    let doc = Doc::parse(text);
    let caret_only = s == e;
    let mut units: Vec<(Unit, Vec<usize>)> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for li in doc.touched_lines(s, e) {
        let p = doc.prefix(li);
        let line_kind = doc.line_kind(li);
        let textual = matches!(line_kind, LineKind::Para | LineKind::Atx);
        // A line belongs to the item whose marker it carries, or to the item
        // it continues (indented or lazy).
        let owner = p
            .marker_item(&doc)
            .or_else(|| continued_item(&doc, &p).filter(|_| textual));
        if let Some(item) = owner {
            if seen.insert(item) {
                units.push((Unit::Item(item), item_chain(&doc, item)));
            }
            continue;
        }
        if !(textual || (line_kind == LineKind::Blank && caret_only)) {
            continue;
        }
        let line = doc.lines[li];
        let at = if is_blank(&text[p.end..line.content_end]) {
            p.end
        } else {
            skip_ws(text.as_bytes(), p.end, line.content_end)
        };
        let chain: Vec<usize> = match p.pieces.last() {
            Some(piece) => {
                let mut v = Vec::new();
                let mut cur = Some(piece.owner);
                while let Some(c) = cur {
                    v.push(c);
                    cur = doc.containers[c].parent;
                }
                v.reverse();
                v
            }
            None => Vec::new(),
        };
        units.push((Unit::Line { li, at }, chain));
    }
    if units.is_empty() {
        return EditResult::default();
    }
    let mut edits = Edits::new();
    let all_kind = units
        .iter()
        .all(|(u, _)| matches!(u, Unit::Item(i) if item_kind(&doc, *i) == Some(kind)));
    if all_kind {
        let mut done = HashSet::new();
        let mut removed = HashSet::new();
        for (u, _) in &units {
            let Unit::Item(item) = u else { continue };
            let first = doc.containers[*item].first_line;
            if let Some(piece) = doc.prefix(first).piece_of(*item)
                && done.insert((piece.range.start, piece.range.end))
            {
                edits.delete(piece.range.clone());
            }
            removed.insert(*item);
        }
        strip_continuations(&doc, &removed, &mut done, &mut edits);
        return edits.finish(text, &idx, |m| Some(m.map_selection(sel)));
    }
    // Add mode.
    let mut deltas: HashMap<usize, isize> = HashMap::new();
    // Numbering: one counter per nesting level (keyed by the container chain).
    let mut levels: Vec<(Vec<usize>, u64, u8)> = Vec::new();
    for (unit, chain) in &units {
        let marker = match kind {
            ListKind::Bulleted => None,
            ListKind::Numbered => {
                while levels.last().is_some_and(|(k, _, _)| !chain.starts_with(k)) {
                    levels.pop();
                }
                if let Some(top) = levels.last_mut()
                    && top.0 == *chain
                {
                    top.1 += 1;
                } else {
                    let (start, delim) = start_number(&doc, unit, chain);
                    levels.push((chain.clone(), start, delim));
                }
                let (_, n, d) = levels.last().expect("level");
                Some(format!("{n}{}", *d as char))
            }
        };
        let new_marker = marker.unwrap_or_else(|| "-".to_string());
        match *unit {
            Unit::Item(item) => {
                let Some(info) = &doc.containers[item].item else {
                    continue;
                };
                let old = &text[info.marker.clone()];
                let same_bullet =
                    kind == ListKind::Bulleted && item_kind(&doc, item) == Some(ListKind::Bulleted);
                if same_bullet || old == new_marker {
                    continue;
                }
                edits.replace(info.marker.clone(), new_marker.clone());
                deltas.insert(item, new_marker.len() as isize - old.len() as isize);
            }
            Unit::Line { at, .. } => {
                edits.insert(at, format!("{new_marker} "));
            }
        }
    }
    // Indentation first, so it lands before a marker inserted at the same offset.
    let mut out = Edits::new();
    shift_continuations(&doc, &deltas, &mut out);
    out.extend(edits);
    out.finish(text, &idx, |m| Some(m.map_selection(sel)))
}

/// First number (and delimiter) for a new numbering level starting at line `li`.
fn start_number(doc: &Doc, unit: &Unit, chain: &[usize]) -> (u64, u8) {
    let li = match *unit {
        Unit::Item(item) => {
            if item_kind(doc, item) == Some(ListKind::Numbered)
                && let Some(info) = &doc.containers[item].item
            {
                return (info.number.unwrap_or(1), info.delim);
            }
            doc.containers[item].first_line
        }
        Unit::Line { li, .. } => li,
    };
    // Continue an ordered list that ends right above this line.
    let mut prev = li;
    while prev > 0 {
        prev -= 1;
        if doc.line_kind(prev) != LineKind::Blank {
            break;
        }
    }
    if prev < li && doc.line_kind(prev) != LineKind::Blank {
        let p = doc.prefix(prev);
        for &c in p.open.iter().rev() {
            if item_kind(doc, c) == Some(ListKind::Numbered)
                && item_chain(doc, c) == chain
                && let Some(info) = &doc.containers[c].item
            {
                return (info.number.unwrap_or(0) + 1, info.delim);
            }
        }
    }
    (1, b'.')
}

/// Line half of Clear formatting.
pub(crate) fn clear_lines(doc: &Doc, s: usize, e: usize, edits: &mut Edits) {
    let text = doc.text;
    let mut done: HashSet<(usize, usize)> = HashSet::new();
    let mut seen_setext: HashSet<usize> = HashSet::new();
    let mut removed: HashSet<usize> = HashSet::new();
    let mut bared = Vec::new();
    for li in doc.touched_lines(s, e) {
        let kind = doc.line_kind(li);
        if matches!(kind, LineKind::Verbatim | LineKind::Table) {
            continue;
        }
        let line = doc.lines[li];
        let p = doc.prefix(li);
        // A callout title line (`> [!NOTE]`) goes away with its quote prefix.
        if !p.pieces.is_empty() && is_callout_title(&text[p.end..line.content_end]) {
            let start = line.start;
            let end = line.end;
            if done.insert((start, end)) {
                edits.delete(start..end);
            }
            continue;
        }
        let mut removed_items = Vec::new();
        for piece in &p.pieces {
            if done.insert((piece.range.start, piece.range.end)) {
                edits.delete(piece.range.clone());
            }
            if piece.first && is_item(doc, piece.owner) {
                removed_items.push(piece.owner);
            }
        }
        // Task box of an item starting on this line.
        if let Some(item) = p.marker_item(doc)
            && let Some(task) = &doc.containers[item].task
            && task.start >= p.end
            && task.end <= line.content_end
            && is_blank(&text[p.end..task.start])
        {
            let end = skip_ws(text.as_bytes(), task.end, line.content_end);
            if done.insert((p.end, end)) {
                edits.delete(p.end..end);
            }
        }
        removed.extend(removed_items);
        match kind {
            LineKind::Atx => {
                if let Some(atx) = parse_atx(text, p.end, line.content_end) {
                    edits.delete(atx.hashes.start..atx.text_start);
                    if let Some(c) = atx.closing {
                        edits.delete(c.start.max(atx.text_start)..c.end);
                    }
                    bared.push(atx.text_start..line.content_end);
                }
            }
            LineKind::SetextText | LineKind::SetextUnderline => {
                if let Some(leaf) = doc.leaf_at_line(li)
                    && seen_setext.insert(leaf)
                    && matches!(
                        doc.leaves[leaf].kind,
                        LeafKind::Heading { setext: true, .. }
                    )
                {
                    let (text_lines, underline) = setext_lines(doc, leaf);
                    if !text_lines.is_empty() {
                        drop_underline(doc, &text_lines, underline, false, edits);
                    }
                }
            }
            _ => {}
        }
    }
    strip_continuations(doc, &removed, &mut done, edits);
    escape_block_starts(text, &bared, edits);
}

/// Keeps heading text that lost its `#` a paragraph: where what `edits` leaves
/// of one of the ranges in `bared` (heading text to line end, in order) would
/// start a list, quote, rule, fence or heading, a backslash goes in.
fn escape_block_starts(text: &str, bared: &[Range<usize>], edits: &mut Edits) {
    if bared.is_empty() {
        return;
    }
    let done = edits.normalized();
    let mut escapes = Edits::new();
    for line in bared {
        // The line after the edits, and where each piece of it comes from
        // (`None`: written by an edit).
        let mut left = String::new();
        let mut pieces: Vec<(usize, Option<usize>)> = Vec::new();
        let mut pos = line.start;
        let from = done.partition_point(|e| e.range.end <= line.start);
        for e in &done[from..] {
            if e.range.start >= line.end {
                break;
            }
            if pos < e.range.start {
                pieces.push((left.len(), Some(pos)));
                left.push_str(&text[pos..e.range.start]);
            }
            pieces.push((left.len(), None));
            left.push_str(&e.text);
            pos = pos.max(e.range.end);
        }
        if pos < line.end {
            pieces.push((left.len(), Some(pos)));
            left.push_str(&text[pos..line.end]);
        }
        let Some(at) = block_start(&left) else {
            continue;
        };
        let piece = pieces.partition_point(|&(p, _)| p <= at) - 1;
        if let (p, Some(source)) = pieces[piece] {
            escapes.insert(source + at - p, "\\");
        }
    }
    edits.extend(escapes);
}

/// If `line` would not start a paragraph (or would underline the one above),
/// the byte offset where a backslash makes it text.
fn block_start(line: &str) -> Option<usize> {
    let t = line.trim_start_matches([' ', '\t']);
    let at = line.len() - t.len();
    let t = t.trim_end_matches([' ', '\t']);
    let first = t.chars().next()?;
    let run = t.len() - t.trim_start_matches(first).len();
    let rest = &t[run..];
    let spaced = rest.is_empty() || rest.starts_with([' ', '\t']);
    let rule =
        || t.chars().all(|c| c == first || c == ' ' || c == '\t') && t.matches(first).count() >= 3;
    let hit = match first {
        '>' => true,
        '#' => run <= 6 && spaced,
        '-' => (run == 1 && spaced) || rest.is_empty() || rule(),
        '*' => (run == 1 && spaced) || rule(),
        '+' => run == 1 && spaced,
        '_' => rule(),
        '=' => rest.is_empty(),
        '~' => run >= 3,
        '`' => run >= 3 && !rest.contains('`'),
        '0'..='9' => {
            let digits = t.bytes().take_while(u8::is_ascii_digit).count();
            let after = &t[digits..];
            let list = digits <= 9
                && after
                    .strip_prefix(['.', ')'])
                    .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']));
            return list.then_some(at + digits);
        }
        _ => false,
    };
    hit.then_some(at)
}

fn is_callout_title(s: &str) -> bool {
    let t = s.trim_end_matches([' ', '\t']);
    let Some(inner) = t.strip_prefix("[!").and_then(|r| r.strip_suffix(']')) else {
        return false;
    };
    matches!(
        inner.to_ascii_uppercase().as_str(),
        "NOTE" | "TIP" | "IMPORTANT" | "WARNING" | "CAUTION"
    )
}
