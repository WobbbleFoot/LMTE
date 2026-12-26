//! Formatting-control edits as pure source transformations.
//!
//! Every function takes the whole text and a selection in character offsets and
//! returns the replacements to apply (as one undo step) plus the new selection.
//! The GTK app applies them with `begin_user_action` / `end_user_action`.
//!
//! Each function parses the text with pulldown-cmark (the options LMTE renders
//! with) to find the spans it edits. Results never touch code spans, code
//! blocks or frontmatter, and an [`EditResult`] with no replacements means
//! "nothing to do" (its `selection` is then `None`: leave the selection as is).

mod blocks;
mod doc;
mod inline;
mod link;
mod table;
mod text;

pub use table::{MAX_TABLE_COLS, MAX_TABLE_ROWS};

use lmte_model::CharRange;

/// Selection in character offsets. `anchor == head` is a caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(at: usize) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }
    pub fn range(&self) -> CharRange {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// Replace the characters in `range` (pre-edit coordinates) with `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replace {
    pub range: CharRange,
    pub text: String,
}

/// Replacements are non-overlapping and sorted by `range.start`; apply them
/// from last to first so earlier offsets stay valid.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EditResult {
    pub replacements: Vec<Replace>,
    /// Selection after all replacements, in post-edit coordinates.
    pub selection: Option<Selection>,
}

impl EditResult {
    /// True when there is nothing to apply.
    pub fn is_empty(&self) -> bool {
        self.replacements.is_empty()
    }

    /// `text` with the replacements applied (convenience for tests and callers
    /// that work on strings rather than a GtkTextBuffer). Replacements must be
    /// sorted and non-overlapping, as this crate returns them; offsets past the
    /// end of `text` are clamped.
    pub fn apply(&self, text: &str) -> String {
        let mut points = Vec::with_capacity(self.replacements.len() * 2);
        for r in &self.replacements {
            points.push(r.range.start);
            points.push(r.range.end.max(r.range.start));
        }
        let bytes = chars_to_bytes(text, &points);
        let extra: usize = self.replacements.iter().map(|r| r.text.len()).sum();
        let mut out = String::with_capacity(text.len() + extra);
        let mut copied = 0;
        for (i, r) in self.replacements.iter().enumerate() {
            let s = bytes[2 * i].max(copied);
            let e = bytes[2 * i + 1].max(s);
            out.push_str(&text[copied..s]);
            out.push_str(&r.text);
            copied = e;
        }
        out.push_str(&text[copied..]);
        out
    }
}

/// Byte offsets of the char offsets `points` in one pass; offsets past the end
/// map to `text.len()`.
fn chars_to_bytes(text: &str, points: &[usize]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by_key(|&i| points[i]);
    let mut out = vec![text.len(); points.len()];
    let mut it = text.char_indices().map(|(b, _)| b).enumerate().peekable();
    for i in order {
        let target = points[i];
        while it.peek().is_some_and(|&(c, _)| c < target) {
            it.next();
        }
        if let Some(&(c, b)) = it.peek()
            && c == target
        {
            out[i] = b;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyle {
    Bold,
    Italic,
    Strikethrough,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    Bulleted,
    Numbered,
}

/// Bold / Italic / Strikethrough toggle (design: "Formatting controls").
///
/// - Selection inside one span of the style (markers may be included): the
///   span's markers are removed. With several blocks selected this happens only
///   when every block's selected text already has the style; otherwise every
///   block without it is wrapped.
/// - Otherwise the selection minus surrounding whitespace is wrapped in `**`,
///   `*` or `~~`, block by block (paragraphs, headings, list items, table
///   cells). Same-style spans it overlaps or touches merge into one span; the
///   ends move outward when needed so the markers nest with links, code spans
///   and other emphasis and can open and close. A block where no placement
///   renders is left unchanged.
/// - Caret inside or touching a span of the style: its markers are removed.
///   Caret between an empty marker pair: the pair is removed. Otherwise an
///   empty pair is inserted with the caret between.
/// - Inside a code span or code block nothing happens.
pub fn toggle_inline(text: &str, sel: Selection, style: InlineStyle) -> EditResult {
    inline::toggle_inline(text, sel, style)
}

/// Heading dropdown. `level` 0 = Paragraph, 1..=6 = heading level (larger
/// values are treated as 6).
///
/// Every touched line keeps its container prefix (`> `, list markers) and gets
/// its `#` prefix replaced, added or (level 0) removed together with a closing
/// sequence. A setext heading becomes ATX (level 0 removes its underline). A
/// line where the new prefix would not make a heading of that level, such as
/// a task item, is left unchanged. Code, tables, rules and frontmatter are
/// never changed.
pub fn set_heading(text: &str, sel: Selection, level: u8) -> EditResult {
    blocks::set_heading(text, sel, level)
}

/// List dropdown.
///
/// Works on the list items the selection touches (through their marker line
/// or any continuation line, indented or lazy) and on touched lines outside
/// lists. If all of them are items of `kind`, their markers are removed (task
/// boxes stay; the items' continuation indentation goes). Otherwise items of
/// the other kind get `- ` or a number, lines outside lists get a marker after
/// their quote prefix and indentation, and numbers run `1. `, `2. `, … per
/// nesting level (continuing an ordered list right above, keeping an existing
/// start number). Task boxes are kept, and continuation lines and nested items
/// move with their item when its marker changes width. Code, tables, rules
/// and frontmatter lines are never changed.
pub fn toggle_list(text: &str, sel: Selection, kind: ListKind) -> EditResult {
    blocks::toggle_list(text, sel, kind)
}

/// The link at the caret, for the Link dialog: (full range, text, url).
///
/// The text is the link text as written (Markdown included); the url is the
/// destination after CommonMark unescaping. Bare `https://` / `www.` URLs
/// count as links (`www.` gets `http://`). A caret right after a link counts.
pub fn link_at(text: &str, caret: usize) -> Option<(CharRange, String, String)> {
    link::link_at(text, caret)
}

/// Inserts `[label](url)` replacing the selection, or replaces the link at the
/// caret when `existing` is given.
///
/// Brackets in the label are escaped, except in code spans, images and raw
/// HTML; the unchanged text of an existing link is kept as written. A url with spaces or parentheses is
/// written as `<url>`. Line breaks in either become spaces. An empty label uses
/// the url. Replacing a reference link with an unchanged url keeps the
/// reference; a title is kept. The caret ends up after the link.
pub fn insert_link(
    text: &str,
    sel: Selection,
    label: &str,
    url: &str,
    existing: Option<CharRange>,
) -> EditResult {
    link::insert_link(text, sel, label, url, existing)
}

/// Inserts an empty table after the caret's line. `eol` is the document's line ending.
///
/// `rows` counts the header row; `rows` and `cols` are clamped to
/// 1..=[`MAX_TABLE_ROWS`] and 1..=[`MAX_TABLE_COLS`]. Blank lines are added
/// around the table where needed. Inside a code block, frontmatter, raw HTML
/// or a table, the table goes after that block. The first header cell's text
/// ("Column 1") is selected.
pub fn insert_table(text: &str, caret: usize, rows: usize, cols: usize, eol: &str) -> EditResult {
    table::insert_table(text, caret, rows, cols, eol)
}

/// Clear formatting (inline markers in the selection, heading/list/quote prefixes on touched lines).
///
/// Inline: bold, italic, strikethrough, code spans (content escaped so it stays
/// literal) and link syntax (keeping the link text) for spans overlapping the
/// selection or containing the caret. Lines: quote markers, list markers, task
/// boxes, continuation indentation, ATX markers, setext underlines and callout
/// title lines. Code blocks, tables, frontmatter and images are left alone.
pub fn clear_formatting(text: &str, sel: Selection) -> EditResult {
    let idx = text::CharIndex::new(text);
    let r = sel.range();
    let s = idx.byte_of(text, r.start);
    let e = idx.byte_of(text, r.end);
    let doc = doc::Doc::parse(text);
    let mut edits = text::Edits::new();
    inline::clear_inline(&doc, s, e, &mut edits);
    blocks::clear_lines(&doc, s, e, &mut edits);
    edits.finish(text, &idx, |m| Some(m.map_selection(sel)))
}

/// Flips `[ ]` ↔ `[x]` when `bracket` still holds a task box; `None` otherwise.
///
/// `[x]` and `[X]` both become `[ ]`. The selection is left alone (`None`).
pub fn toggle_task(text: &str, bracket: CharRange) -> Option<EditResult> {
    if bracket.end != bracket.start + 3 {
        return None;
    }
    let mut it = text.chars().skip(bracket.start);
    let (a, m, b) = (it.next()?, it.next()?, it.next()?);
    if a != '[' || b != ']' {
        return None;
    }
    let flipped = match m {
        ' ' => "x",
        'x' | 'X' => " ",
        _ => return None,
    };
    Some(EditResult {
        replacements: vec![Replace {
            range: bracket.start + 1..bracket.start + 2,
            text: flipped.to_string(),
        }],
        selection: None,
    })
}
