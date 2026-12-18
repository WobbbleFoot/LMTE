//! Applying `lmte_edit` results to a view's buffer as one user action.

use gtk::prelude::*;
use gtk4 as gtk;

use lmte_edit::{EditResult, Replace, Selection};
use lmte_view::MarkdownView;

use crate::text::gtk_offset;

/// The replacements in the order they are applied: last to first, so the
/// pre-edit offsets of the ones still to come stay valid.
pub fn apply_order(result: &EditResult) -> impl Iterator<Item = &Replace> {
    result.replacements.iter().rev()
}

/// The view's selection in characters: anchor = selection bound, head = caret.
pub fn selection(view: &MarkdownView) -> Selection {
    let buf = view.source_buffer();
    let head = buf.iter_at_mark(&buf.get_insert()).offset();
    let anchor = buf.iter_at_mark(&buf.selection_bound()).offset();
    Selection {
        anchor: usize::try_from(anchor).unwrap_or(0),
        head: usize::try_from(head).unwrap_or(0),
    }
}

/// The selected text (empty for a caret).
pub fn selected_text(view: &MarkdownView) -> String {
    let buf = view.source_buffer();
    match buf.selection_bounds() {
        Some((s, e)) => buf.text(&s, &e, true).to_string(),
        None => String::new(),
    }
}

/// Applies `result` as one undo step, then sets the selection it names.
/// Returns false when there was nothing to apply.
pub fn apply(view: &MarkdownView, result: &EditResult) -> bool {
    if result.is_empty() {
        return false;
    }
    let buf = view.source_buffer();
    buf.begin_user_action();
    for r in apply_order(result) {
        let mut start = buf.iter_at_offset(gtk_offset(r.range.start));
        let mut end = buf.iter_at_offset(gtk_offset(r.range.end.max(r.range.start)));
        if start.offset() != end.offset() {
            buf.delete(&mut start, &mut end);
        }
        if !r.text.is_empty() {
            buf.insert(&mut start, &r.text);
        }
    }
    buf.end_user_action();
    if let Some(sel) = result.selection {
        let head = buf.iter_at_offset(gtk_offset(sel.head));
        let anchor = buf.iter_at_offset(gtk_offset(sel.anchor));
        buf.select_range(&head, &anchor);
    }
    view.scroll_mark_onscreen(&buf.get_insert());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::XorShift;
    use lmte_edit::{InlineStyle, ListKind};

    /// What GtkTextBuffer does with the same calls, on a char vector.
    fn apply_like_buffer(text: &str, result: &EditResult) -> String {
        let mut chars: Vec<char> = text.chars().collect();
        for r in apply_order(result) {
            let s = r.range.start.min(chars.len());
            let e = r.range.end.max(r.range.start).min(chars.len());
            chars.splice(s..e, r.text.chars());
        }
        chars.into_iter().collect()
    }

    #[test]
    fn last_to_first_matches_the_reference_application() {
        let alphabet = [
            "a", "b", " ", "\n", "\r\n", "**", "*", "~~", "`", "# ", "- ", "1. ", "> ", "[x](y)",
            "é", "😀", "|", "---\n", "```\n", "_",
        ];
        let mut rng = XorShift(0xD1B5_4A32_D192_ED03);
        let mut multi = 0;
        for _ in 0..3000 {
            let len = rng.below(30);
            let text: String = (0..len)
                .map(|_| alphabet[rng.below(alphabet.len())])
                .collect();
            let n = text.chars().count();
            let a = rng.below(n + 1);
            let b = rng.below(n + 1);
            let sel = Selection { anchor: a, head: b };
            let result = match rng.below(7) {
                0 => lmte_edit::toggle_inline(&text, sel, InlineStyle::Bold),
                1 => lmte_edit::toggle_inline(&text, sel, InlineStyle::Italic),
                2 => lmte_edit::toggle_inline(&text, sel, InlineStyle::Strikethrough),
                3 => lmte_edit::set_heading(&text, sel, (rng.below(7)) as u8),
                4 => lmte_edit::toggle_list(&text, sel, ListKind::Bulleted),
                5 => lmte_edit::toggle_list(&text, sel, ListKind::Numbered),
                _ => lmte_edit::clear_formatting(&text, sel),
            };
            if result.replacements.len() > 1 {
                multi += 1;
            }
            assert_eq!(
                apply_like_buffer(&text, &result),
                result.apply(&text),
                "text {text:?} sel {sel:?} result {result:?}"
            );
        }
        // The property is only meaningful with multi-replacement results.
        assert!(multi > 100, "only {multi} multi-replacement cases");
    }

    #[test]
    fn first_to_last_would_be_wrong() {
        // Two replacements where order matters: wrap "b" and "d" in "abcde".
        let text = "a b c d e";
        let result = EditResult {
            replacements: vec![
                Replace {
                    range: 2..3,
                    text: "**b**".into(),
                },
                Replace {
                    range: 6..7,
                    text: "**d**".into(),
                },
            ],
            selection: None,
        };
        assert_eq!(apply_like_buffer(text, &result), "a **b** c **d** e");
        let mut chars: Vec<char> = text.chars().collect();
        for r in &result.replacements {
            chars.splice(r.range.clone(), r.text.chars());
        }
        let forward: String = chars.into_iter().collect();
        assert_ne!(forward, "a **b** c **d** e");
    }
}
