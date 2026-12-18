//! Drawn decorations (design doc: "How each construct renders"; DESIGN.md
//! "Spacing and layout"): painted in the view's `snapshot_layer` override for
//! visible lines only, in buffer coordinates. x positions come from cursor
//! locations (never `iter_location`, which is wrong after hidden text), y from
//! cursor locations and line y-ranges.
//!
//! Below the text: code, frontmatter, quote and callout backgrounds and the
//! quote/callout bars. Above the text: bullets, task boxes, rules and the
//! table grid.

use crate::engine::Engine;
use crate::imp::MarkdownView;
use crate::tokens;
use gtk::gdk::RGBA;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{graphene, gsk};
use gtk4 as gtk;
use lmte_model::{CharRange, DecorationKind, Role};

/// Geometry shared by drawing and hit testing.
pub(crate) struct Geo {
    pub tv: gtk::TextView,
    pub buf: gtk::TextBuffer,
    pub em: f32,
    pub zoom: f32,
    pub col_left: f32,
    pub right: f32,
}

impl Geo {
    /// Strong cursor rectangle at `off` (x, y, height).
    pub fn cursor(&self, off: usize) -> (f32, f32, f32) {
        let it = self.buf.iter_at_offset(off as i32);
        let (s, _) = self.tv.cursor_locations(Some(&it));
        (s.x() as f32, s.y() as f32, s.height().max(1) as f32)
    }

    /// Vertical extent of the buffer lines of `r`: top of its first line to the
    /// bottom of the line holding its last character.
    pub fn lines_y(&self, r: &CharRange) -> (f32, f32) {
        let first = self.buf.iter_at_offset(r.start as i32);
        let (y0, _) = self.tv.line_yrange(&first);
        let last_off = r.end.saturating_sub(1).max(r.start);
        let last = self.buf.iter_at_offset(last_off as i32);
        let (y1, h1) = self.tv.line_yrange(&last);
        (y0 as f32, (y1 + h1) as f32)
    }

    /// The task box drawn over a `[ ]` bracket: (x, y, side).
    pub fn task_box(&self, bracket: &CharRange) -> (f32, f32, f32) {
        let (x0, y, h) = self.cursor(bracket.start);
        let (x1, _, _) = self.cursor(bracket.end);
        let side = (0.9 * self.em).min(h).max(6.0);
        let cx = (x0 + x1) / 2.0;
        let cy = y + h / 2.0;
        (cx - side / 2.0, cy - side / 2.0, side)
    }
}

fn fill(snap: &gtk::Snapshot, c: &RGBA, x: f32, y: f32, w: f32, h: f32) {
    if w > 0.0 && h > 0.0 {
        snap.append_color(c, &graphene::Rect::new(x, y, w, h));
    }
}

impl MarkdownView {
    pub(crate) fn geo(&self) -> Geo {
        let obj = self.obj();
        let a = self.appearance.borrow();
        let dpi = gtk::Settings::default()
            .map(|s| s.gtk_xft_dpi())
            .filter(|d| *d > 0)
            .map_or(96.0, |d| f64::from(d) / 1024.0);
        let zoom = a.zoom.clamp(0.1, 10.0);
        let em = (a.size_pt * zoom * dpi / 72.0) as f32;
        let vis = obj.visible_rect();
        let right = (vis.x() + vis.width().max(obj.width()) - obj.right_margin()) as f32;
        Geo {
            tv: obj.clone().upcast(),
            buf: obj.buffer(),
            em,
            zoom: zoom as f32,
            col_left: obj.left_margin() as f32,
            right,
        }
    }

    pub(crate) fn draw_layer(&self, layer: gtk::TextViewLayer, snap: &gtk::Snapshot) {
        let Ok(mut eng) = self.eng.try_borrow_mut() else {
            return;
        };
        if eng.doc_lag() > crate::engine::BULK_MAP {
            // A burst of edits: the document is mapped in its own dispatch
            // right after this frame; one frame goes without decorations.
            return;
        }
        eng.ensure_current();
        if eng.doc.is_none() {
            return;
        }
        let g = self.geo();
        let vis = g.tv.visible_rect();
        let (top, _) = g.tv.line_at_y(vis.y());
        let (mut bot, _) = g.tv.line_at_y(vis.y() + vis.height());
        bot.forward_line();
        let range = top.offset().max(0) as usize..bot.offset().max(0) as usize + 1;
        let dark = self.appearance.borrow().dark;
        let pal = tokens::palette(dark);
        match layer {
            gtk::TextViewLayer::BelowText => {
                let tags = self.tags.borrow();
                let Some(tags) = tags.as_ref() else {
                    return;
                };
                draw_below(&eng, tags, &g, &range, &pal, dark, snap)
            }
            _ => draw_above(&eng, &g, &range, &pal, snap),
        }
    }
}

/// Decorations of the current document intersecting `range` (found through
/// the blocks that hold them).
fn visible_decorations(eng: &Engine, range: &CharRange) -> Vec<lmte_model::Decoration> {
    let doc = eng.doc.as_ref().expect("checked by caller");
    doc.decorations_overlapping(range.start, range.end)
}

/// Width (px) of the container's indentation drawn left of the code on the
/// code line starting at `line`: a code line inside a list item carries an
/// indent tag ([`crate::layout::IndentKey::code`]) whose hanging indent is
/// that width. 0 for code outside containers.
pub(crate) fn code_lead_px(eng: &Engine, tags: &crate::tags::Tags, line: usize) -> i32 {
    let Some(doc) = eng.doc.as_ref() else {
        return 0;
    };
    doc.extras_overlapping(line, line + 1)
        .into_iter()
        .find_map(|(_, tag)| match eng.layout_keys.get(tag as usize) {
            Some(crate::layout::LayoutKey::Indent(k)) if k.code.is_some() => tags
                .slot_of(k)
                .and_then(|slot| tags.existing(crate::tags::TagKind::Indent(slot)))
                .map(|t| -t.indent()),
            _ => None,
        })
        .unwrap_or(0)
}

/// A quote's depth (`None`: a callout), its bar colour and its background.
type BarKind = (Option<u8>, RGBA, RGBA);

fn draw_below(
    eng: &Engine,
    tags: &crate::tags::Tags,
    g: &Geo,
    range: &CharRange,
    pal: &tokens::Palette,
    dark: bool,
    snap: &gtk::Snapshot,
) {
    let z = g.zoom;
    // Code and frontmatter backgrounds, from 12 px left of the text to the
    // column's right edge. Inside a list item the code's own text starts
    // after the item's indentation on the line.
    for sp in eng.spans_in(range) {
        if !matches!(sp.role, Role::CodeBlock | Role::Frontmatter) || sp.range.is_empty() {
            continue;
        }
        let (x, _, _) = g.cursor(sp.range.start);
        let lead = if sp.role == Role::CodeBlock {
            code_lead_px(eng, tags, sp.range.start) as f32
        } else {
            0.0
        };
        let left = (x + lead - 12.0 * z).max(g.col_left);
        let (y0, y1) = g.lines_y(&sp.range);
        fill(snap, &pal.code_bg, left, y0, g.right - left, y1 - y0);
    }
    let mut found: Vec<(CharRange, BarKind)> = Vec::new();
    for d in visible_decorations(eng, range) {
        match d.kind {
            DecorationKind::QuoteBar { depth } => {
                found.push((d.range.clone(), (Some(depth), pal.line, pal.quote_bg)));
            }
            DecorationKind::CalloutBar { kind } => {
                let (c, t) = tokens::callout(kind, dark);
                found.push((d.range.clone(), (None, c, t)));
            }
            _ => {}
        }
    }
    let found = join_pieces(found);
    let shapes: Vec<(CharRange, Option<u8>)> =
        found.iter().map(|(r, (d, _, _))| (r.clone(), *d)).collect();
    let depths = bar_depths(&shapes);
    let mut bars: Vec<(f32, f32, f32, RGBA)> = Vec::new();
    for ((r, (_, bar, bg)), depth) in found.into_iter().zip(depths) {
        let (y0, y1) = g.lines_y(&r);
        let start = g.col_left + 16.0 * z * f32::from(depth.saturating_sub(1));
        fill(snap, &bg, start, y0, g.right - start, y1 - y0);
        bars.push((start + 6.0 * z, y0, y1, bar));
    }
    for (x, y0, y1, c) in bars {
        fill(snap, &c, x, y0, (3.0 * z).max(1.0), y1 - y0);
    }
}

/// The pieces of one bar as one range each. A quote or callout over 16 KiB
/// is stored in parts, with one piece of its bar per part, and two
/// rectangles that meet on a fractional device pixel (scale 1.25 or 1.5)
/// leave a lighter or darker line where their antialiased edges overlap.
/// Pieces of the same kind (`K`: depth and colours) where one ends and the
/// next starts are joined. Outer bars come first (by start, longer first;
/// stored order for equal ranges), as [`bar_depths`] and the drawing order
/// of the backgrounds expect. When an inner bar of the same kind ends where
/// its outer bar's next piece starts, the longer piece there goes on the
/// outer bar (the one that started first).
pub(crate) fn join_pieces<K: PartialEq>(mut pieces: Vec<(CharRange, K)>) -> Vec<(CharRange, K)> {
    pieces.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
    let mut out: Vec<(CharRange, K)> = Vec::with_capacity(pieces.len());
    for (r, k) in pieces {
        match out.iter_mut().find(|(o, ok)| o.end == r.start && *ok == k) {
            Some(o) => o.0.end = r.end,
            None => out.push((r, k)),
        }
    }
    out
}

/// Depth of each quote or callout bar: a quote's own, or for a callout
/// (`None`) one more than the bars around it (a callout nested in a quote is
/// drawn one level in, like a nested quote).
pub(crate) fn bar_depths(bars: &[(CharRange, Option<u8>)]) -> Vec<u8> {
    let mut order: Vec<usize> = (0..bars.len()).collect();
    // Outer bars first: by start, longer first.
    order.sort_by_key(|&i| (bars[i].0.start, std::cmp::Reverse(bars[i].0.end)));
    let mut out = vec![1u8; bars.len()];
    // (end, depth) of the bars around the current one, innermost last.
    let mut stack: Vec<(usize, u8)> = Vec::new();
    for i in order {
        let (r, given) = &bars[i];
        while stack.last().is_some_and(|&(e, _)| e < r.end) {
            stack.pop();
        }
        let around = stack.last().map_or(0, |&(_, d)| d);
        let depth = given.unwrap_or(around.saturating_add(1)).max(1);
        out[i] = depth;
        stack.push((r.end, depth));
    }
    out
}

fn revealed_at(eng: &Engine, r: &CharRange) -> bool {
    eng.any_revealed(r.start, r.end)
}

fn draw_above(
    eng: &Engine,
    g: &Geo,
    range: &CharRange,
    pal: &tokens::Palette,
    snap: &gtk::Snapshot,
) {
    let doc = eng.doc.as_ref().expect("checked by caller");
    for d in visible_decorations(eng, range) {
        match d.kind {
            DecorationKind::Bullet { depth } => {
                if d.range.is_empty() || revealed_at(eng, &d.range) {
                    continue;
                }
                let (x0, y, h) = g.cursor(d.range.start);
                let (x1, _, _) = g.cursor(d.range.end);
                let cx = (x0 + x1) / 2.0;
                let cy = y + h / 2.0;
                let dia = (0.32 * g.em).max(3.0);
                let r = dia / 2.0;
                let rect = graphene::Rect::new(cx - r, cy - r, dia, dia);
                match depth {
                    1 => {
                        snap.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, r));
                        snap.append_color(&pal.text, &rect);
                        snap.pop();
                    }
                    2 => {
                        let w = (dia / 4.0).max(1.0);
                        snap.append_border(
                            &gsk::RoundedRect::from_rect(rect, r),
                            &[w; 4],
                            &[pal.text; 4],
                        );
                    }
                    _ => {
                        let s = dia * 0.85;
                        fill(snap, &pal.text, cx - s / 2.0, cy - s / 2.0, s, s);
                    }
                }
            }
            DecorationKind::TaskBox { .. } => {
                if d.range.len() != 3 {
                    continue;
                }
                let mid = g.buf.iter_at_offset(d.range.start as i32 + 1).char();
                let checked = matches!(mid, 'x' | 'X');
                let (x, y, side) = g.task_box(&d.range);
                let rect = graphene::Rect::new(x, y, side, side);
                let rr = gsk::RoundedRect::from_rect(rect, 3.0 * g.zoom.min(2.0));
                if checked {
                    snap.push_rounded_clip(&rr);
                    snap.append_color(&pal.accent, &rect);
                    snap.pop();
                    let pb = gsk::PathBuilder::new();
                    pb.move_to(x + side * 0.24, y + side * 0.52);
                    pb.line_to(x + side * 0.43, y + side * 0.70);
                    pb.line_to(x + side * 0.77, y + side * 0.31);
                    let stroke = gsk::Stroke::new((side * 0.13).max(1.4));
                    stroke.set_line_cap(gsk::LineCap::Round);
                    stroke.set_line_join(gsk::LineJoin::Round);
                    snap.append_stroke(&pb.to_path(), &stroke, &pal.check);
                } else {
                    snap.push_rounded_clip(&rr);
                    snap.append_color(&pal.surface, &rect);
                    snap.pop();
                    snap.append_border(&rr, &[1.5; 4], &[pal.line; 4]);
                }
            }
            DecorationKind::Rule => {
                if revealed_at(eng, &d.range) {
                    continue;
                }
                let first = g.buf.iter_at_offset(d.range.start as i32);
                let (y, h) = g.tv.line_yrange(&first);
                let cy = y as f32 + h as f32 / 2.0;
                fill(
                    snap,
                    &pal.line,
                    g.col_left,
                    cy.floor(),
                    g.right - g.col_left,
                    1.0,
                );
            }
            DecorationKind::TableGrid { table } => {
                if eng.source_tables.contains(&table) {
                    continue;
                }
                let rows = doc.table_rows_in(table, range.start, range.end);
                draw_grid(eng, g, &rows, pal, snap);
            }
            _ => {}
        }
    }
}

/// `rows`: the table's rows that intersect the visible range.
fn draw_grid(
    eng: &Engine,
    g: &Geo,
    rows: &[lmte_model::TableRowSpan],
    pal: &tokens::Palette,
    snap: &gtk::Snapshot,
) {
    let rows: Vec<&lmte_model::TableRowSpan> = rows.iter().filter(|r| !r.line.is_empty()).collect();
    if rows.is_empty() {
        return;
    }
    // Pipe centres per row, and the table's horizontal extent.
    let mut left = f32::MAX;
    let mut right = f32::MIN;
    let mut per_row = Vec::with_capacity(rows.len());
    for r in &rows {
        let xs: Vec<f32> = r
            .pipes
            .iter()
            .map(|&p| {
                let (a, _, _) = g.cursor(p);
                let (b, _, _) = g.cursor(p + 1);
                ((a + b) / 2.0).floor()
            })
            .collect();
        let first_x = r
            .cells
            .first()
            .map(|c| g.cursor(c.start).0)
            .unwrap_or(f32::MAX);
        let last_x = r
            .cells
            .last()
            .map(|c| g.cursor(c.end).0)
            .unwrap_or(f32::MIN);
        // The delimiter row is not padded, so it does not set the extent.
        if !r.delimiter || rows.len() == 1 {
            left = left
                .min(xs.first().copied().unwrap_or(first_x))
                .min(first_x);
            right = right.max(xs.last().copied().unwrap_or(last_x)).max(last_x);
        }
        let (y0, y1) = g.lines_y(&r.line);
        per_row.push((xs, y0, y1, r.delimiter, revealed_at(eng, &r.line)));
    }
    if left >= right {
        return;
    }
    let c = &pal.line;
    let n = per_row.len();
    for (i, (_, y0, y1, delim, revealed)) in per_row.iter().enumerate() {
        if !*revealed {
            for &x in column_lines(&per_row, i) {
                fill(snap, c, x, *y0, 1.0, y1 - y0);
            }
        }
        let prev_delim = i > 0 && per_row[i - 1].3;
        if *delim {
            let cy = ((y0 + y1) / 2.0).floor();
            fill(snap, c, left, cy, right - left + 1.0, 1.0);
        } else if !prev_delim {
            fill(snap, c, left, y0.floor(), right - left + 1.0, 1.0);
        }
        if i + 1 == n && !*delim {
            fill(snap, c, left, (y1 - 1.0).floor(), right - left + 1.0, 1.0);
        }
    }
}

/// The x positions of the column lines to draw on row `i` of `rows`
/// (pipe centres, y range, delimiter flag, revealed flag). A GFM delimiter
/// row is never padded, so its own pipes do not sit on the columns: it takes
/// the lines of the row above it, or of the row below when the row above is
/// not among `rows`.
pub(crate) fn column_lines<Y, Z>(rows: &[(Vec<f32>, Y, Z, bool, bool)], i: usize) -> &[f32] {
    let own = &rows[i].0;
    if !rows[i].3 {
        return own;
    }
    let neighbour = |j: usize| rows.get(j).filter(|r| !r.3).map(|r| r.0.as_slice());
    i.checked_sub(1)
        .and_then(neighbour)
        .or_else(|| neighbour(i + 1))
        .unwrap_or(own)
}

#[cfg(test)]
mod grid_tests {
    use super::{bar_depths, column_lines, join_pieces};

    /// Review finding 2026-12-18: the pieces of a bar stored in parts were
    /// drawn as separate rectangles, and at 1.25x and 1.5x every part edge
    /// showed a 1-pixel line across the bar and its background. Touching
    /// pieces of the same kind are one bar, nested depths unchanged.
    #[test]
    fn pieces_of_one_bar_are_drawn_as_one() {
        // A quote cut at 10 and 20, with a callout inside it cut at 20 (as
        // lmte-md stores them: each part has the outer piece first).
        let pieces = vec![
            (0..10, 'q'),
            (10..20, 'q'),
            (12..20, 'c'),
            (20..30, 'q'),
            (20..26, 'c'),
        ];
        assert_eq!(join_pieces(pieces), vec![(0..30, 'q'), (12..26, 'c')]);
        // A callout inside a callout of the same kind that ends at a part
        // edge, and one that goes on across it.
        assert_eq!(
            join_pieces(vec![(30..45, 'n'), (32..45, 'n'), (45..60, 'n')]),
            vec![(30..60, 'n'), (32..45, 'n')]
        );
        assert_eq!(
            join_pieces(vec![
                (30..45, 'n'),
                (32..45, 'n'),
                (45..60, 'n'),
                (45..50, 'n')
            ]),
            vec![(30..60, 'n'), (32..50, 'n')]
        );
        // Different kinds, or a gap, stay apart.
        assert_eq!(
            join_pieces(vec![(0..10, 'q'), (10..20, 'c'), (21..30, 'q')]),
            vec![(0..10, 'q'), (10..20, 'c'), (21..30, 'q')]
        );
        // The depths of the joined bars are those of the whole blocks.
        let split = vec![
            (0..10, Some(1)),
            (0..10, None),
            (10..20, Some(1)),
            (10..20, None),
            (30..35, None),
            (35..40, None),
            (30..60, None),
            (45..50, Some(2)),
            (50..60, Some(2)),
        ];
        let whole = vec![
            (0..20, Some(1)),
            (0..20, None),
            (30..40, None),
            (30..60, None),
            (45..60, Some(2)),
        ];
        let joined = join_pieces(split);
        let mut expected = join_pieces(whole.clone());
        assert_eq!(joined, expected);
        let shapes = |v: &[(std::ops::Range<usize>, Option<u8>)]| v.to_vec();
        expected.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
        assert_eq!(bar_depths(&shapes(&joined)), bar_depths(&shapes(&expected)));
        assert_eq!(bar_depths(&shapes(&joined)), vec![1, 2, 1, 2, 2]);
    }

    #[test]
    fn a_callout_bar_is_one_level_inside_the_bars_around_it() {
        // > > [!NOTE] (the outer quote has the callout's lines), a top-level
        // callout, and a quote nested in a callout.
        let bars = vec![
            (0..20, Some(1)),
            (0..20, None),
            (30..40, None),
            (30..60, None),
            (45..60, Some(2)),
        ];
        assert_eq!(bar_depths(&bars), vec![1, 2, 2, 1, 2]);
    }

    fn row(xs: &[f32], delim: bool) -> (Vec<f32>, f32, f32, bool, bool) {
        (xs.to_vec(), 0.0, 10.0, delim, false)
    }

    #[test]
    fn a_delimiter_row_uses_the_header_columns() {
        let rows = vec![
            row(&[0.0, 120.0, 200.0], false),
            row(&[0.0, 40.0, 80.0], true),
            row(&[0.0, 120.0, 200.0], false),
        ];
        assert_eq!(column_lines(&rows, 0), &[0.0, 120.0, 200.0]);
        assert_eq!(column_lines(&rows, 1), &[0.0, 120.0, 200.0]);
        assert_eq!(column_lines(&rows, 2), &[0.0, 120.0, 200.0]);
    }

    #[test]
    fn a_delimiter_row_at_the_top_of_the_view_uses_the_row_below() {
        let rows = vec![row(&[0.0, 40.0], true), row(&[0.0, 90.0], false)];
        assert_eq!(column_lines(&rows, 0), &[0.0, 90.0]);
        // Alone, it keeps its own pipes.
        let alone = vec![row(&[0.0, 40.0], true)];
        assert_eq!(column_lines(&alone, 0), &[0.0, 40.0]);
    }
}
