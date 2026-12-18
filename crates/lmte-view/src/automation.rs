//! Debug-only automation for LMTE's self-test (`LMTE_SELFTEST` in the app).
//!
//! GTK 4 has no public way to synthesize key or pointer events, so these
//! functions call what the event handlers call, with the same arguments:
//!
//! - typing goes through the buffer the way GtkTextView's input-method commit
//!   does (delete the selection, insert interactively, one user action);
//! - Enter opens the line-ending conversion window first, exactly as the
//!   view's capture-phase key handler does for a real Return key;
//! - clicks are hit-tested from widget coordinates and handed to the view's
//!   own press and release handlers (the ones its `GtkGestureClick` calls).
//!
//! The module exists only in builds with debug assertions; release builds
//! contain none of it.

use crate::MarkdownView;
use crate::ViewMode;
use gtk::gdk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;

/// No parse, re-tag slice, fixup or timer is pending.
pub fn is_idle(v: &MarkdownView) -> bool {
    v.imp().is_idle()
}

/// Types `text` at the caret like an input-method commit. Line breaks in
/// `text` go through [`enter`], so they get the document's line ending.
pub fn type_text(v: &MarkdownView, text: &str) {
    let mut first = true;
    for part in text.split('\n') {
        if !first {
            enter(v);
        }
        first = false;
        if !part.is_empty() {
            commit(v, part);
        }
    }
}

fn commit(v: &MarkdownView, text: &str) {
    let b = v.buffer();
    let editable = v.is_editable();
    b.begin_user_action();
    b.delete_selection(true, editable);
    b.insert_interactive_at_cursor(text, editable);
    b.end_user_action();
    v.scroll_mark_onscreen(&b.get_insert());
}

/// The Enter key: the view opens its conversion window, then GtkTextView
/// commits "\n".
pub fn enter(v: &MarkdownView) {
    v.imp().lmte_buffer().open_conversion_for_event();
    commit(v, "\n");
}

/// Widget coordinates of the middle of the character at `offset`, or `None`
/// when `offset` is at or past the end of its line.
pub fn char_point(v: &MarkdownView, offset: usize) -> Option<(f64, f64)> {
    let b = v.buffer();
    let n = b.char_count().max(0) as usize;
    if offset >= n {
        return None;
    }
    let it = b.iter_at_offset(offset as i32);
    if it.ends_line() {
        return None;
    }
    let tv: &gtk::TextView = v.upcast_ref();
    let (a, _) = tv.cursor_locations(Some(&it));
    let (c, _) = tv.cursor_locations(Some(&b.iter_at_offset(offset as i32 + 1)));
    let bx = if c.y() == a.y() {
        (a.x() + c.x()) / 2
    } else {
        a.x() + 1
    };
    let by = a.y() + a.height() / 2;
    let (x, y) = tv.buffer_to_window_coords(gtk::TextWindowType::Widget, bx, by);
    Some((f64::from(x), f64::from(y)))
}

/// Widget coordinates of the middle of the task box drawn over the bracket
/// that starts at `bracket_start`.
pub fn task_box_point(v: &MarkdownView, bracket_start: usize) -> (f64, f64) {
    let g = v.imp().geo();
    let (x, y, side) = g.task_box(&(bracket_start..bracket_start + 3));
    let tv: &gtk::TextView = v.upcast_ref();
    let (wx, wy) = tv.buffer_to_window_coords(
        gtk::TextWindowType::Widget,
        (x + side / 2.0) as i32,
        (y + side / 2.0) as i32,
    );
    (f64::from(wx), f64::from(wy))
}

/// A primary-button click at widget point (x, y), optionally with Ctrl held.
/// Returns true when the view claimed the press (a link with Ctrl, a task
/// box without). An unclaimed click places the caret there, as GtkTextView
/// would.
pub fn click_at(v: &MarkdownView, x: f64, y: f64, ctrl: bool) -> bool {
    let state = if ctrl {
        gdk::ModifierType::CONTROL_MASK
    } else {
        gdk::ModifierType::empty()
    };
    let imp = v.imp();
    if imp.on_press(gdk::BUTTON_PRIMARY, state, 1, x, y) {
        imp.on_release(x, y);
        return true;
    }
    let tv: &gtk::TextView = v.upcast_ref();
    let (bx, by) = tv.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
    if let Some(it) = tv.iter_at_location(bx, by) {
        v.buffer().place_cursor(&it);
    }
    false
}

/// The tooltip text the view would show with the pointer at widget point
/// (x, y): the same lookup its `query-tooltip` handler runs.
pub fn tooltip_at(v: &MarkdownView, x: f64, y: f64) -> Option<String> {
    let imp = v.imp();
    if imp.mode.get() != ViewMode::Formatted {
        return None;
    }
    let l = imp.link_at_point(x, y)?;
    let (_, target) = imp.link_at_offset(l.text.start, false)?;
    Some(lmte_links::hover_text(&target))
}

/// Names of the LMTE tags on the character at `offset` (`lmte:` prefix
/// dropped), sorted.
pub fn tags_at(v: &MarkdownView, offset: usize) -> Vec<String> {
    let b = v.buffer();
    let it = b.iter_at_offset(offset as i32);
    let mut names: Vec<String> = it
        .tags()
        .iter()
        .filter_map(|t| t.name())
        .filter_map(|n| n.strip_prefix("lmte:").map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// Every tag on the character at `offset` (LMTE's and GtkSourceView's), with
/// its priority and the foreground it sets, highest priority first.
pub fn tag_details(v: &MarkdownView, offset: usize) -> Vec<String> {
    let b = v.buffer();
    let it = b.iter_at_offset(offset as i32);
    let mut tags = it.tags();
    tags.sort_by_key(|t| std::cmp::Reverse(t.priority()));
    tags.iter()
        .map(|t| {
            let fg = if t.is_foreground_set() {
                t.foreground_rgba()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "set".into())
            } else {
                "-".into()
            };
            format!(
                "{}(p{} fg={fg} scale={})",
                t.name()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "?".into()),
                t.priority(),
                if t.is_scale_set() {
                    format!("{:.2}", t.scale())
                } else {
                    "-".into()
                }
            )
        })
        .collect()
}

/// The view's CSS node name, classes and its own stylesheet.
pub fn css_info(v: &MarkdownView) -> String {
    format!(
        "name={:?} classes={:?} css={:?}",
        v.css_name(),
        v.css_classes(),
        v.imp().css_text()
    )
}

/// The buffer's GtkSourceView style scheme id, if any.
pub fn style_scheme(v: &MarkdownView) -> Option<String> {
    use sourceview5::prelude::*;
    v.source_buffer().style_scheme().map(|s| s.id().to_string())
}

/// Engine state for diagnostics: revealed spans, active groups, source
/// tables, padded tables, pending diff work.
pub fn engine_info(v: &MarkdownView) -> String {
    let e = v.imp().eng.borrow();
    let revealed: Vec<lmte_model::Span> = e
        .doc
        .as_ref()
        .map_or_else(Vec::new, |d| d.shelved().collect());
    let rev: Vec<String> = revealed
        .iter()
        .take(6)
        .map(|s| format!("{:?}{:?}", s.role, s.range))
        .collect();
    format!(
        "revealed={} [{}] active={:?} source_tables={} padded={} items={} queue={} full_diff={} dirty={}",
        revealed.len(),
        rev.join(" "),
        e.active,
        e.source_tables.len(),
        e.tables.len(),
        e.items.len(),
        e.queue.len(),
        e.full_diff,
        e.doc_dirty.len()
    )
}

/// Counters for diagnostics: (parse results applied, stray tags cleared,
/// reveal changes).
pub fn counters(v: &MarkdownView) -> (u64, u64, u64) {
    v.imp().counters.get()
}
