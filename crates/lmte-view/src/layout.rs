//! Line layout that the block roles cannot express on their own (DESIGN.md
//! "Spacing and layout"). GTK takes a paragraph's left margin and indent from
//! the highest-priority tag that sets them; it never adds them up. So:
//!
//! - A list item inside a quote or callout: the ListItem tag outranks the
//!   Quote and Callout tags and would drop their 16 px per level. Its hanging
//!   indent must also match the item's own marker ("1. ", "10. ", a task box,
//!   four-space nesting), or wrapped lines start left of the item text. Each
//!   item gets an [`IndentKey`]: container depth, list depth and the visible
//!   text before its content, measured in the document font when styled.
//! - A callout nested in a quote: the Callout tag's margin is one level; the
//!   nested lines get a container-margin tag for their depth.
//! - A code block inside a list item, quote or callout: the CodeBlock tag's
//!   12 px inset is from the column's edge, and inside a list item the
//!   ListItem tag outranks it. Its lines get an [`IndentKey`] with
//!   [`IndentKey::code`] set: the code starts 12 px right of the container's
//!   text (the item's text in a list), and the container's own indentation
//!   on the line (the item's content column, measured in the code font) is
//!   drawn left of that.
//! - Task brackets: `[ ]`, `[x]` and `[X]` differ in width in a proportional
//!   font, so text after a checked box would sit right of text after an empty
//!   one. The middle character gets a letter-spacing pad up to the widest.
//!
//! The items are computed on the parse worker from the snapshot text and its
//! document, then mapped through later edits with the document.

use lmte_model::{CharRange, DecorationKind, Document, MAX_ROLE_DEPTH, Role};

/// What a list item's margin and hanging indent depend on: where its
/// marker goes and the visible text between the line start and the item's
/// text, in the pieces GTK shapes as separate runs (each piece carries
/// different tags), so measuring them one by one gives the view's widths.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct IndentKey {
    /// Quote and callout levels around the item.
    pub container: u8,
    /// List nesting level, 1-based.
    pub depth: u8,
    /// The visible characters before the marker (tabs as four spaces).
    pub lead: String,
    /// The visible marker (`-`, `0.` with digits as `0`; empty for a task,
    /// whose marker is hidden).
    pub marker: String,
    /// The visible spaces after the marker.
    pub gap: String,
    /// A task bracket (drawn over, every one as wide as the widest) and the
    /// spaces after it.
    pub task: Option<String>,
    /// A code line inside the container (and the item, when `depth` > 0):
    /// the visible indentation before the code that belongs to the container,
    /// tabs as four spaces. The other fields describe the item around it.
    pub code: Option<String>,
}

impl IndentKey {
    /// The key the ListItem tag itself is styled for: a "- " item indented
    /// two spaces per level, outside any quote.
    pub fn plain(depth: u8) -> Self {
        let depth = depth.max(1);
        IndentKey {
            container: 0,
            depth,
            lead: "  ".repeat(usize::from(depth) - 1),
            marker: "-".into(),
            gap: " ".into(),
            task: None,
            code: None,
        }
    }

    /// The key of a code line inside quotes and callouts only.
    pub fn quoted_code(container: u8) -> Self {
        IndentKey {
            container,
            depth: 0,
            lead: String::new(),
            marker: String::new(),
            gap: String::new(),
            task: None,
            code: Some(String::new()),
        }
    }
}

/// One layout overlay item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LayoutKey {
    /// Lines of a list item (whole lines).
    Indent(IndentKey),
    /// Lines of a callout nested this deep in quotes and callouts (whole lines).
    Container(u8),
    /// The middle character of a task bracket: 0, 1, 2 for ' ', 'x', 'X'.
    TaskPad(u8),
}

struct Bar {
    range: CharRange,
    callout: bool,
}

/// `items` as tagged ranges and the distinct keys the tags index (items of
/// one list mostly share a key).
pub(crate) fn to_extras(
    items: Vec<(CharRange, LayoutKey)>,
) -> (Vec<(CharRange, u32)>, Vec<LayoutKey>) {
    let mut keys: Vec<LayoutKey> = Vec::new();
    let mut index: std::collections::HashMap<LayoutKey, u32> = std::collections::HashMap::new();
    let extras = items
        .into_iter()
        .map(|(r, k)| {
            let tag = *index.entry(k).or_insert_with_key(|k| {
                keys.push(k.clone());
                (keys.len() - 1) as u32
            });
            (r, tag)
        })
        .collect();
    (extras, keys)
}

/// Layout items of `doc`, parsed from `text`, sorted by (start, end), cut
/// at block ends (see [`split_at_blocks`]).
pub(crate) fn compute(text: &str, doc: &Document) -> Vec<(CharRange, LayoutKey)> {
    split_at_blocks(compute_with(text, doc, true), &doc.blocks)
}

/// Cuts every item that runs past the end of a block there. Lines with the
/// same key merge into one item, also across two touching blocks (the items
/// of a long list are one block each, and two lists can touch); an item
/// crossing blocks makes the block-relative document merge them into one
/// block without a hash, which every parse then compares and re-diffs
/// whole. The cut items draw the same: GTK merges adjacent ranges of a tag.
fn split_at_blocks(
    items: Vec<(CharRange, LayoutKey)>,
    blocks: &[lmte_model::BlockSpan],
) -> Vec<(CharRange, LayoutKey)> {
    let crosses = |r: &CharRange| {
        let i = blocks.partition_point(|b| b.range.end <= r.start);
        i < blocks.len() && blocks[i].range.end < r.end
    };
    if !items.iter().any(|(r, _)| crosses(r)) {
        return items;
    }
    let mut out = Vec::with_capacity(items.len() + 16);
    for (r, k) in items {
        let mut start = r.start;
        let mut i = blocks.partition_point(|b| b.range.end <= start);
        while i < blocks.len() && blocks[i].range.end < r.end {
            let cut = blocks[i].range.end;
            if cut > start {
                out.push((start..cut, k.clone()));
                start = cut;
            }
            i += 1;
        }
        out.push((start..r.end, k));
    }
    out.sort_by_key(|(r, _)| (r.start, r.end));
    out
}

/// [`compute`]; `jump` skips the text outside lists and quotes (false walks
/// every line: the reference the tests compare against).
fn compute_with(text: &str, doc: &Document, jump: bool) -> Vec<(CharRange, LayoutKey)> {
    let mut bars: Vec<Bar> = doc
        .decorations
        .iter()
        .filter_map(|d| match d.kind {
            DecorationKind::QuoteBar { .. } => Some(Bar {
                range: d.range.clone(),
                callout: false,
            }),
            DecorationKind::CalloutBar { .. } => Some(Bar {
                range: d.range.clone(),
                callout: true,
            }),
            _ => None,
        })
        .filter(|b| !b.range.is_empty())
        .collect();
    // Outer bars first when two start on the same line.
    bars.sort_by_key(|b| (b.range.start, std::cmp::Reverse(b.range.end)));
    let lists: Vec<(CharRange, u8)> = doc
        .spans
        .iter()
        .filter_map(|s| match s.role {
            Role::ListItem(d) if !s.range.is_empty() => Some((s.range.clone(), d)),
            _ => None,
        })
        .collect();
    let code: Vec<CharRange> = doc
        .spans
        .iter()
        .filter(|s| s.role == Role::CodeBlock && !s.range.is_empty())
        .map(|s| s.range.clone())
        .collect();
    if bars.is_empty() && lists.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<(CharRange, LayoutKey)> = Vec::new();
    // Active bars (their ends), innermost last, and whether each is a callout.
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let (mut bi, mut li, mut ci, mut si) = (0, 0, 0, 0);
    // The last item key per list depth, for continuation lines, and the
    // column (characters from the line start) its content starts at.
    let mut last: Vec<Option<IndentKey>> = vec![None; usize::from(MAX_ROLE_DEPTH) + 1];
    let mut last_col: Vec<usize> = vec![0; usize::from(MAX_ROLE_DEPTH) + 1];
    let end_of_lists = lists.last().map_or(0, |l| l.0.end);
    let end_of_bars = bars.iter().map(|b| b.range.end).max().unwrap_or(0);
    let stop = end_of_lists.max(end_of_bars);

    let bytes = text.as_bytes();
    let (mut ls, mut ls_b) = (0usize, 0usize);
    while ls_b < bytes.len() && ls < stop {
        // Outside every list and bar: jump to the next one (they start at
        // line starts), so the cost follows the lists and quotes, not the
        // document.
        while stack.last().is_some_and(|&(e, _)| e <= ls) {
            stack.pop();
        }
        while li < lists.len() && lists[li].0.end <= ls {
            li += 1;
        }
        let in_bar = !stack.is_empty() || bars.get(bi).is_some_and(|b| b.range.start <= ls);
        let in_list = lists.get(li).is_some_and(|l| l.0.start <= ls);
        if jump && !in_bar && !in_list {
            let next_bar = bars.get(bi).map_or(usize::MAX, |b| b.range.start);
            let next_list = lists.get(li).map_or(usize::MAX, |l| l.0.start);
            let target = next_bar.min(next_list);
            if target == usize::MAX || target >= stop {
                break;
            }
            ls_b = skip_chars(bytes, ls_b, target - ls);
            ls = target;
            continue;
        }
        // The line: [ls_b, le_b) without its break, next line at nl_b.
        let (le_b, chars) = line_end(bytes, ls_b);
        let le = ls + chars;
        let (nl_b, next) = match bytes.get(le_b) {
            Some(b'\r') if bytes.get(le_b + 1) == Some(&b'\n') => (le_b + 2, le + 2),
            Some(_) => (le_b + 1, le + 1),
            None => (le_b, le),
        };

        while bi < bars.len() && bars[bi].range.start <= ls {
            stack.push((bars[bi].range.end, bars[bi].callout));
            bi += 1;
        }
        while stack.last().is_some_and(|&(e, _)| e <= ls) {
            stack.pop();
        }
        while li < lists.len() && lists[li].0.end <= ls {
            li += 1;
        }
        while ci < code.len() && code[ci].end <= ls {
            ci += 1;
        }
        si += doc.spans[si..].partition_point(|s| s.range.start < ls);
        let container = (stack.len().min(usize::from(MAX_ROLE_DEPTH))) as u8;
        let list = lists.get(li).filter(|l| l.0.start <= ls).map(|l| l.1);
        let line = ls..next;
        let in_code = code.get(ci).is_some_and(|c| c.start <= ls);

        if in_code && (list.is_some() || container > 0) {
            // A code line: 12 px right of its container's text.
            let key = match list {
                Some(depth) => {
                    let d = usize::from(depth.min(MAX_ROLE_DEPTH));
                    let mut key = last[d].clone().unwrap_or_else(|| IndentKey::plain(depth));
                    key.container = container;
                    let line_text = &text[ls_b..le_b];
                    key.code = Some(code_lead(line_text, ls, &doc.spans[si..], last_col[d]));
                    key
                }
                None => IndentKey::quoted_code(container),
            };
            push_line(&mut out, line, LayoutKey::Indent(key));
        } else if let Some(depth) = list {
            let d = usize::from(depth.min(MAX_ROLE_DEPTH));
            let spans = &doc.spans[si..];
            let line_text = &text[ls_b..le_b];
            match item_line(line_text, ls, spans) {
                Some(item) => {
                    let key = IndentKey {
                        container,
                        depth,
                        lead: item.lead,
                        marker: item.marker,
                        gap: item.gap,
                        task: item.task_gap,
                        code: None,
                    };
                    if let Some((at, v)) = item.task {
                        out.push((at..at + 1, LayoutKey::TaskPad(v)));
                    }
                    last[d] = Some(key.clone());
                    last_col[d] = item.content_col;
                    push_line(&mut out, line, LayoutKey::Indent(key));
                }
                None => {
                    // A continuation line keeps its item's indent.
                    let mut key = last[d].clone().unwrap_or_else(|| IndentKey::plain(depth));
                    key.container = container;
                    push_line(&mut out, line, LayoutKey::Indent(key));
                }
            }
        } else if let Some(&(_, true)) = stack.last()
            && container >= 2
            && !in_code
        {
            push_line(&mut out, line, LayoutKey::Container(container));
        }
        ls = next;
        ls_b = nl_b;
    }
    // Plain items need no overlay: the ListItem tag is styled for them.
    out.retain(
        |(_, k)| !matches!(k, LayoutKey::Indent(key) if *key == IndentKey::plain(key.depth)),
    );
    out.sort_by_key(|(r, _)| (r.start, r.end));
    out
}

/// Eight bytes of `s` from `b` as one word, if there are eight.
fn word(s: &[u8], b: usize) -> Option<u64> {
    s.get(b..b + 8)
        .map(|w| u64::from_le_bytes(w.try_into().expect("eight bytes")))
}

const HIGH: u64 = 0x8080_8080_8080_8080;
const LOW: u64 = 0x0101_0101_0101_0101;

/// True when the word has a byte equal to `x` (no false positives once no
/// byte has its high bit set).
fn has_byte(w: u64, x: u8) -> bool {
    let v = w ^ (LOW * u64::from(x));
    v.wrapping_sub(LOW) & !v & HIGH != 0
}

/// The byte offset `n` characters after byte offset `b` (a character
/// boundary) of the UTF-8 text `s`; eight ASCII bytes at a time.
fn skip_chars(s: &[u8], mut b: usize, mut n: usize) -> usize {
    while n > 0 && b < s.len() {
        if n >= 8
            && let Some(w) = word(s, b)
            && w & HIGH == 0
        {
            b += 8;
            n -= 8;
            continue;
        }
        b += 1;
        while b < s.len() && s[b] & 0xC0 == 0x80 {
            b += 1;
        }
        n -= 1;
    }
    b
}

/// The end of the line starting at byte `b` (its first `\n` or `\r`, or the
/// text's end) and its length in characters.
fn line_end(s: &[u8], mut b: usize) -> (usize, usize) {
    let mut chars = 0;
    loop {
        if let Some(w) = word(s, b)
            && w & HIGH == 0
            && !has_byte(w, b'\n')
            && !has_byte(w, b'\r')
        {
            b += 8;
            chars += 8;
            continue;
        }
        match s.get(b) {
            None | Some(b'\n' | b'\r') => return (b, chars),
            Some(&c) => {
                if c & 0xC0 != 0x80 {
                    chars += 1;
                }
                b += 1;
            }
        }
    }
}

/// Appends a whole line, merged with the previous one when it has the same key.
fn push_line(out: &mut Vec<(CharRange, LayoutKey)>, line: CharRange, key: LayoutKey) {
    // TaskPad items of this line may sit after the previous line's range.
    let prev = out
        .iter_mut()
        .rev()
        .take(2)
        .find(|(_, k)| !matches!(k, LayoutKey::TaskPad(_)));
    if let Some((r, k)) = prev
        && *k == key
        && r.end == line.start
    {
        r.end = line.end;
        return;
    }
    out.push((line, key));
}

struct ItemLine {
    lead: String,
    marker: String,
    gap: String,
    /// Characters from the line start to the item's content (after the
    /// marker and the spaces after it): the item's content column.
    content_col: usize,
    /// The spaces after a task bracket.
    task_gap: Option<String>,
    /// The bracket's middle character and its pad variant.
    task: Option<(usize, u8)>,
}

/// The visible indentation of a code line in a list item that belongs to the
/// item: the line's leading spaces, tabs and `>` markers up to the item's
/// content column `col` (characters from the line start), hidden characters
/// left out, tabs as four spaces. `spans` starts at the first span starting
/// at or after `ls`.
fn code_lead(line: &str, ls: usize, spans: &[lmte_model::Span], col: usize) -> String {
    let line_end = ls + line.chars().count();
    let hidden: Vec<CharRange> = spans
        .iter()
        .take_while(|s| s.range.start < line_end)
        .filter(|s| s.role == Role::Hidden)
        .map(|s| s.range.clone())
        .collect();
    let mut out = String::new();
    for (i, ch) in line.chars().enumerate().take(col) {
        if !matches!(ch, ' ' | '\t' | '>') {
            break;
        }
        if hidden.iter().any(|r| r.start <= ls + i && ls + i < r.end) {
            continue;
        }
        match ch {
            '\t' => out.push_str("    "),
            ' ' => out.push(' '),
            // A visible `>` (never expected: quote markers are hidden).
            c => out.push(c),
        }
    }
    out
}

/// The marker line of a list item, or `None` for a continuation line.
/// `spans` starts at the first span starting at or after `ls`.
fn item_line(line: &str, ls: usize, spans: &[lmte_model::Span]) -> Option<ItemLine> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let line_end = ls + n;
    let on_line: Vec<&lmte_model::Span> = spans
        .iter()
        .take_while(|s| s.range.start < line_end)
        .filter(|s| matches!(s.role, Role::Hidden | Role::Transparent | Role::Muted))
        .collect();
    let hidden = |i: usize| {
        on_line
            .iter()
            .any(|s| s.role == Role::Hidden && s.range.start <= ls + i && ls + i < s.range.end)
    };
    let ws = |i: usize| i >= n || chars[i] == ' ' || chars[i] == '\t';
    let mut m = 0;
    while m < n && matches!(chars[m], ' ' | '\t' | '>') {
        m += 1;
    }
    if m >= n {
        return None;
    }
    // A bullet marker; an ordered one only when the parser gave its number
    // a span (a continuation line may start with "1999. was").
    let marker_end = if matches!(chars[m], '-' | '+' | '*') && ws(m + 1) {
        m + 1
    } else {
        let mut j = m;
        while j < n && chars[j].is_ascii_digit() && j - m < 9 {
            j += 1;
        }
        let marked = on_line.iter().any(|s| s.range.start == ls + m);
        if marked && j > m && j < n && matches!(chars[j], '.' | ')') && ws(j + 1) {
            j + 1
        } else {
            return None;
        }
    };
    let mut q = marker_end;
    while q < n && matches!(chars[q], ' ' | '\t') {
        q += 1;
    }
    let mut task = None;
    let mut content = q;
    if q + 2 < n && chars[q] == '[' && chars[q + 2] == ']' && ws(q + 3) {
        let v = match chars[q + 1] {
            ' ' => Some(0),
            'x' => Some(1),
            'X' => Some(2),
            _ => None,
        };
        let is_box = on_line
            .iter()
            .any(|s| s.role == Role::Transparent && s.range == (ls + q..ls + q + 3));
        if let (Some(v), true) = (v, is_box) {
            task = Some((ls + q + 1, v));
            content = q + 3;
            while content < n && matches!(chars[content], ' ' | '\t') {
                content += 1;
            }
        }
    }
    let visible = |from: usize, to: usize| {
        let mut s = String::new();
        let to = to.min(n);
        for (i, &ch) in chars.iter().enumerate().take(to).skip(from) {
            if !hidden(i) {
                match ch {
                    '\t' => s.push_str("    "),
                    c if c.is_ascii_digit() => s.push('0'),
                    c => s.push(c),
                }
            }
        }
        s
    };
    Some(ItemLine {
        lead: visible(0, m),
        marker: visible(m, marker_end),
        gap: visible(marker_end, q),
        content_col: q,
        task_gap: task.map(|_| visible(q + 3, content)),
        task,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(text: &str) -> Vec<(CharRange, LayoutKey)> {
        let doc = lmte_md::parse(text, &lmte_md::ParseOptions::default()).expect("parses");
        compute(text, &doc)
    }

    /// The block-relative document of `text` with its layout items, as the
    /// worker builds it.
    fn block_doc(text: &str, opts: &lmte_md::ParseOptions) -> lmte_model::BlockDoc {
        let doc = lmte_md::parse(text, opts).expect("parses");
        let (extras, _) = to_extras(compute(text, &doc));
        lmte_model::BlockDoc::with_extras(doc, extras)
    }

    /// Two touching task lists share an indent key, so their lines merge
    /// into one item; it is cut at the first list's end, and both blocks
    /// keep their hashes. So do the item blocks of a long list.
    #[test]
    fn items_are_cut_at_block_ends() {
        let t = "Intro.\n\n- [ ] a\n+ [ ] b\n+ [ ] c\n\nEnd.\n";
        let doc = lmte_md::parse(t, &lmte_md::ParseOptions::default()).unwrap();
        let first_end = doc.blocks[1].range.end;
        let items = layout(t);
        assert!(
            items
                .iter()
                .all(|(r, _)| !(r.start < first_end && first_end < r.end)),
            "an item crosses the end of the first list: {items:?}"
        );
        let merged = compute_with(t, &doc, true);
        assert!(
            merged.len() < items.len(),
            "the lines did merge across lists"
        );
        let bd = block_doc(t, &lmte_md::ParseOptions::default());
        assert_eq!(bd.blocks().count(), bd.storage_block_count());
        assert_eq!(bd.blocks().count(), doc.blocks.len());
        // A long list, one block per item: none merged back.
        let list: String = (0..300)
            .map(|i| format!("- [ ] task {i} with words\n"))
            .collect();
        let t = format!("Intro.\n\n{list}\nEnd.\n");
        let opts = lmte_md::ParseOptions {
            split_list_bytes: 1024,
            ..Default::default()
        };
        let bd = block_doc(&t, &opts);
        assert_eq!(bd.blocks().count(), 302);
        assert_eq!(bd.storage_block_count(), 302);
    }

    fn indent(container: u8, depth: u8, lead: &str, marker: &str, task: Option<&str>) -> LayoutKey {
        LayoutKey::Indent(IndentKey {
            container,
            depth,
            lead: lead.into(),
            marker: marker.into(),
            gap: if task.is_some() { "" } else { " " }.into(),
            task: task.map(Into::into),
            code: None,
        })
    }

    fn code_in(item: &LayoutKey, lead: &str) -> LayoutKey {
        let LayoutKey::Indent(k) = item else {
            panic!("not an indent key: {item:?}")
        };
        LayoutKey::Indent(IndentKey {
            code: Some(lead.into()),
            ..k.clone()
        })
    }

    #[test]
    fn code_lines_in_lists_and_quotes_get_the_container_indent() {
        let t = "- item\n\n  ```\n  code\n    deeper\n\n  ```\n\n> ```\n> quoted\n> ```\n\n\
                 > - qitem\n>\n>   ```sh\n>   ls\n>   ```\n\n- [ ] task\n\n      indented\n\n\
                 ```\ntop\n```\n";
        let got = layout(t);
        let line = |s: &str| {
            let a = t.find(s).expect("in text");
            let z = a + t[a..].find('\n').expect("line end") + 1;
            let a = t[..a].rfind('\n').map_or(0, |n| n + 1);
            a..z
        };
        let item = indent(0, 1, "", "-", None);
        // The fenced lines of the item: the item's two columns of
        // indentation belong to it, the rest to the code; a blank code line
        // has none.
        let code = line("  code");
        let deeper = line("    deeper");
        let blank = deeper.end..deeper.end + 1;
        assert!(
            got.contains(&(code.start..deeper.end, code_in(&item, "  "))),
            "{got:?}"
        );
        assert!(got.contains(&(blank, code_in(&item, ""))), "{got:?}");
        // In a quote: the hidden "> " has no width.
        assert!(
            got.contains(&(
                line("> quoted"),
                LayoutKey::Indent(IndentKey::quoted_code(1))
            )),
            "{got:?}"
        );
        // An item in a quote: container depth 1, the item's indentation.
        let q = indent(1, 1, "", "-", None);
        assert!(
            got.contains(&(line(">   ls"), code_in(&q, "  "))),
            "{got:?}"
        );
        // Indented code in a task item: the item's content column is 2; the
        // other four spaces mark the indented code and belong to it.
        let task = indent(0, 1, "", "", Some(" "));
        assert!(
            got.contains(&(line("      indented"), code_in(&task, "  "))),
            "{got:?}"
        );
        // Code outside any container needs no overlay.
        assert!(!got.iter().any(|(r, _)| *r == line("top")), "{got:?}");
    }

    #[test]
    fn a_code_line_that_looks_like_an_item_is_still_code() {
        let t = "- item\n\n  ```\n  - not an item\n  1. nor this\n  ```\n";
        let got = layout(t);
        let item = indent(0, 1, "", "-", None);
        let a = t.find("  - not").expect("in text");
        let z = t
            .find("  ```\n")
            .map(|_| t.rfind("  ```").expect("fence"))
            .expect("fence");
        assert!(got.contains(&(a..z, code_in(&item, "  "))), "{got:?}");
    }

    /// Skipping the text outside lists and quotes changes nothing.
    #[test]
    fn jumping_over_plain_text_gives_the_same_items() {
        let fixture = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spikes/fixtures/large-1mb.md"
        ))
        .expect("fixture");
        let mut texts = vec![
            fixture,
            crate::tests::sample_doc(),
            "para\n\n- a\n\ntext é ü\r\n> q\r\n> - b\r\n\r\nend\n".to_string(),
            "x\ry\r- a\r  - b\r\r> q\r".to_string(),
        ];
        // Random mixes of the constructs, non-ASCII text and line endings.
        let pieces = [
            "plain words ",
            "ünïcödé ",
            "- item\n",
            "  - nested\n",
            "> quote\n",
            "> - qi\n",
            "1. one\n",
            "- [ ] task\n",
            "\n",
            "\r\n",
            "```\ncode\n```\n",
            "> [!NOTE]\n",
            "> > deep\n",
            "    indented\n",
            "  ```\n  lcode\n  ```\n",
            "#  head\n",
        ];
        let mut rng = crate::tests::Rng::new(7);
        for _ in 0..300 {
            let mut t = String::new();
            for _ in 0..rng.below(40) {
                t.push_str(pieces[rng.below(pieces.len())]);
            }
            texts.push(t);
        }
        for t in &texts {
            let doc = lmte_md::parse(t, &lmte_md::ParseOptions::default()).expect("parses");
            assert_eq!(
                compute_with(t, &doc, true),
                compute_with(t, &doc, false),
                "{t:?}"
            );
        }
    }

    /// The word-at-a-time scans agree with byte-by-byte ones.
    #[test]
    fn line_scans_agree_with_naive_ones() {
        let alphabet = [
            "a", "b ", "é", "€", "𝄞", "\n", "\r", "\r\n", "        ", "x\ny",
        ];
        let mut rng = crate::tests::Rng::new(11);
        for _ in 0..2000 {
            let mut t = String::new();
            for _ in 0..rng.below(60) {
                t.push_str(alphabet[rng.below(alphabet.len())]);
            }
            let b = t.as_bytes();
            let starts: Vec<usize> = (0..=b.len()).filter(|&i| t.is_char_boundary(i)).collect();
            let from = starts[rng.below(starts.len())];
            // line_end: the first CR or LF at or after `from`.
            let end = t[from..].find(['\n', '\r']).map_or(t.len(), |i| from + i);
            assert_eq!(
                line_end(b, from),
                (end, t[from..end].chars().count()),
                "{t:?} from {from}"
            );
            // skip_chars: n characters further.
            let left = t[from..].chars().count();
            let n = rng.below(left + 1);
            let want = t[from..]
                .char_indices()
                .nth(n)
                .map_or(t.len(), |(i, _)| from + i);
            assert_eq!(skip_chars(b, from, n), want, "{t:?} from {from} skip {n}");
        }
    }

    #[test]
    fn plain_bullets_need_no_overlay() {
        assert_eq!(layout("- a\n- b\n  - nested\n    - deeper\n"), vec![]);
    }

    #[test]
    fn ordered_task_and_four_space_items_get_their_own_indent() {
        let t = "1. one\n10. ten\n- [ ] todo\n- [x] done\n    - four\n";
        let got = layout(t);
        let line = |s: &str| {
            let a = t.find(s).expect("in text");
            let z = a + t[a..].find('\n').expect("line end") + 1;
            a..z
        };
        let box_at = |s: &str| t.find(s).expect("in text") + 1;
        assert_eq!(
            got,
            vec![
                (line("1. one"), indent(0, 1, "", "0.", None)),
                (line("10. ten"), indent(0, 1, "", "00.", None)),
                // Lines with the same key merge.
                (
                    line("- [ ] todo").start..line("- [x] done").end,
                    indent(0, 1, "", "", Some(" "))
                ),
                (
                    box_at("[ ] todo")..box_at("[ ] todo") + 1,
                    LayoutKey::TaskPad(0)
                ),
                (
                    box_at("[x] done")..box_at("[x] done") + 1,
                    LayoutKey::TaskPad(1)
                ),
                (line("    - four"), indent(0, 2, "    ", "-", None)),
            ]
        );
    }

    #[test]
    fn items_in_quotes_and_callouts_carry_the_container_depth() {
        let t = "> - in quote\n>   continued\n\n> [!NOTE]\n> - in callout\n\n> > [!TIP]\n> > tip body\n";
        let got = layout(t);
        let line = |s: &str| {
            let a = t.find(s).expect("in text");
            let z = a + t[a..].find('\n').expect("line end") + 1;
            a..z
        };
        let q = line("> - in quote");
        let cont = line(">   continued");
        assert!(
            got.contains(&(q.start..cont.end, indent(1, 1, "", "-", None))),
            "{got:?}"
        );
        assert!(got.contains(&(line("> - in callout"), indent(1, 1, "", "-", None))));
        let nested = line("> > [!TIP]").start..line("> > tip body").end;
        assert!(got.contains(&(nested, LayoutKey::Container(2))), "{got:?}");
    }
}
