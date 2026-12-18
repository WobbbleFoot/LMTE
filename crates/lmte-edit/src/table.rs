//! Table dialog: inserts an empty GFM table after the caret's line.

use crate::doc::{Doc, LeafKind};
use crate::text::{CharIndex, Edits, is_blank};
use crate::{EditResult, Selection};

/// Most rows (header included) and columns the dialog can insert; the view
/// shows larger tables as unaligned source (design: "Tables").
pub const MAX_TABLE_ROWS: usize = 2_000;
pub const MAX_TABLE_COLS: usize = 64;

pub(crate) fn insert_table(
    text: &str,
    caret: usize,
    rows: usize,
    cols: usize,
    eol: &str,
) -> EditResult {
    let rows = rows.clamp(1, MAX_TABLE_ROWS);
    let cols = cols.clamp(1, MAX_TABLE_COLS);
    let eol = match eol {
        "\n" | "\r\n" | "\r" => eol,
        _ => "\n",
    };
    let idx = CharIndex::new(text);
    let p = idx.byte_of(text, caret);
    let doc = Doc::parse(text);
    let mut li = doc.line_of(p);
    // Never inside a code block, frontmatter, raw HTML or another table: after it.
    if let Some(l) = doc.leaf_at_line(li) {
        let leaf = &doc.leaves[l];
        if matches!(
            leaf.kind,
            LeafKind::Code | LeafKind::Html | LeafKind::Meta | LeafKind::Table
        ) {
            li = doc.line_of(leaf.range.end.saturating_sub(1).max(leaf.range.start));
        }
    }
    let line = doc.lines[li];
    let mut ins = String::new();
    let (at, prev_line) = if line.end > line.content_end {
        (line.end, Some(li))
    } else if line.start == line.content_end {
        (line.start, li.checked_sub(1))
    } else {
        ins.push_str(eol);
        (line.content_end, Some(li))
    };
    if let Some(pl) = prev_line
        && !is_blank(doc.line_text(pl))
    {
        ins.push_str(eol);
    }
    let header_offset = ins.len() + 2;
    let headers: Vec<String> = (1..=cols).map(|i| format!("Column {i}")).collect();
    let row = |cells: &mut dyn Iterator<Item = String>| -> String {
        let mut s = String::from("|");
        for c in cells {
            s.push(' ');
            s.push_str(&c);
            s.push_str(" |");
        }
        s
    };
    ins.push_str(&row(&mut headers.iter().cloned()));
    ins.push_str(eol);
    ins.push_str(&row(&mut headers.iter().map(|h| "-".repeat(h.len()))));
    ins.push_str(eol);
    for _ in 1..rows {
        ins.push_str(&row(&mut headers.iter().map(|h| " ".repeat(h.len()))));
        ins.push_str(eol);
    }
    // A blank line after the table when text follows directly.
    let next_nonblank = at < text.len() && {
        let nl = doc.line_of(at);
        !is_blank(doc.line_text(nl))
    };
    if next_nonblank {
        ins.push_str(eol);
    }
    let at_char = idx.char_of(text, at);
    let first = headers[0].len();
    let mut edits = Edits::new();
    edits.insert(at, ins);
    edits.finish(text, &idx, |_| {
        let start = at_char + header_offset;
        Some(Selection {
            anchor: start,
            head: start + first,
        })
    })
}
