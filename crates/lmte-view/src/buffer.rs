//! The view's buffer: a `sourceview5::Buffer` subclass whose only addition is
//! line-ending conversion for interactive insertions.
//!
//! Enter, paste and drop insert the document's line ending (design doc: Files,
//! "Line endings"). GTK inserts `\n` for Enter and the clipboard's text for a
//! paste, so the buffer's own `insert-text` handler (the class closure, which
//! runs after the user's "before" handlers and before every "after" handler)
//! rewrites the line breaks of the text while a conversion window is open. The
//! view opens the window on an Enter key press, on paste (Ctrl+V, the context
//! menu, middle click) and while a drag hovers over it; `paste-done` and an
//! idle close it. Programmatic insertions (file load, formatting controls,
//! undo and redo) are never converted.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;
use sourceview5::subclass::prelude::*;
use std::cell::Cell;

/// Rewrites every line break (`\r\n`, `\r`, `\n`) of `text` to `eol`.
/// Returns `None` when nothing changes.
pub(crate) fn convert_line_breaks(text: &str, eol: &str) -> Option<String> {
    let b = text.as_bytes();
    let mut needs = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\r' => {
                let crlf = b.get(i + 1) == Some(&b'\n');
                let found = if crlf { "\r\n" } else { "\r" };
                if found != eol {
                    needs = true;
                    break;
                }
                i += if crlf { 2 } else { 1 };
            }
            b'\n' => {
                if eol != "\n" {
                    needs = true;
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if !needs {
        return None;
    }
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str(eol);
            }
            '\n' => out.push_str(eol),
            c => out.push(c),
        }
    }
    Some(out)
}

pub(crate) mod imp {
    use super::*;

    pub struct LmteBuffer {
        pub eol: Cell<&'static str>,
        /// Open conversion windows (Enter, paste, drop); conversion runs while > 0.
        pub convert: Cell<u32>,
        pub in_undo: Cell<bool>,
        /// The caret or the selection moved during the undo or redo going on,
        /// and nobody was told ([`LmteBuffer::history_step`]).
        pub caret_held: Cell<bool>,
        /// Tests: undo and redo as GTK does them.
        #[cfg(test)]
        pub tell_all: Cell<bool>,
        /// (start offset, inserted chars, inserted bytes) of the last insertion.
        pub last_insert: Cell<(i32, i32, usize)>,
        /// The text the last insertion actually inserted (after conversion).
        pub last_text: std::cell::RefCell<String>,
    }

    impl Default for LmteBuffer {
        fn default() -> Self {
            Self {
                eol: Cell::new("\n"),
                convert: Cell::new(0),
                in_undo: Cell::new(false),
                caret_held: Cell::new(false),
                #[cfg(test)]
                tell_all: Cell::new(false),
                last_insert: Cell::new((0, 0, 0)),
                last_text: std::cell::RefCell::new(String::new()),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LmteBuffer {
        const NAME: &'static str = "LmteBuffer";
        type Type = super::LmteBuffer;
        type ParentType = sourceview5::Buffer;
    }

    impl ObjectImpl for LmteBuffer {
        fn constructed(&self) {
            self.parent_constructed();
            // Connected before any view is: it hears of a caret move first.
            self.obj().connect_mark_set(|b, _, mark| {
                let imp = b.imp();
                #[cfg(test)]
                if imp.tell_all.get() {
                    return;
                }
                if imp.in_undo.get() && (*mark == b.get_insert() || *mark == b.selection_bound()) {
                    imp.caret_held.set(true);
                    b.stop_signal_emission_by_name("mark-set");
                }
            });
        }
    }

    impl TextBufferImpl for LmteBuffer {
        fn insert_text(&self, iter: &mut gtk::TextIter, new_text: &str) {
            let start = iter.offset();
            let converted = if self.convert.get() > 0 && !self.in_undo.get() {
                convert_line_breaks(new_text, self.eol.get())
            } else {
                None
            };
            let text = converted.as_deref().unwrap_or(new_text);
            self.parent_insert_text(iter, text);
            self.last_insert
                .set((start, iter.offset() - start, text.len()));
            let mut last = self.last_text.borrow_mut();
            last.clear();
            last.push_str(text);
        }

        fn undo(&self) {
            self.obj().history_step(|| self.parent_undo());
        }

        fn redo(&self) {
            self.obj().history_step(|| self.parent_redo());
        }

        fn paste_done(&self, clipboard: &gtk::gdk::Clipboard) {
            self.parent_paste_done(clipboard);
            self.obj().close_conversion();
        }
    }

    impl BufferImpl for LmteBuffer {}
}

glib::wrapper! {
    pub struct LmteBuffer(ObjectSubclass<imp::LmteBuffer>)
        @extends sourceview5::Buffer, gtk::TextBuffer;
}

impl LmteBuffer {
    pub fn new() -> Self {
        glib::Object::builder().build()
    }

    /// Runs GTK's undo or redo, telling the views of the caret once, at its
    /// end. GTK puts the selection back after every edit of the step, and each
    /// time a view lays out the caret's line for the input method: undoing a
    /// Replace All of 5,323 matches spent 4 s on that and 0.3 s on its edits.
    fn history_step(&self, step: impl FnOnce()) {
        let imp = self.imp();
        imp.in_undo.set(true);
        step();
        imp.in_undo.set(false);
        if imp.caret_held.replace(false) {
            let at = |m: &gtk::TextMark| self.iter_at_mark(m);
            self.select_range(&at(&self.get_insert()), &at(&self.selection_bound()));
        }
    }

    pub fn set_eol(&self, eol: &'static str) {
        self.imp().eol.set(eol);
    }

    /// Opens a conversion window that closes on `paste-done`, or after
    /// `timeout` at the latest.
    pub fn open_conversion(&self, timeout: std::time::Duration) {
        let imp = self.imp();
        imp.convert.set(imp.convert.get() + 1);
        let weak = self.downgrade();
        glib::timeout_add_local_once(timeout, move || {
            if let Some(b) = weak.upgrade() {
                b.close_conversion();
            }
        });
    }

    /// Opens a conversion window for the insertions of the current event
    /// (an Enter key press): it closes at the next idle.
    pub fn open_conversion_for_event(&self) {
        let imp = self.imp();
        imp.convert.set(imp.convert.get() + 1);
        let weak = self.downgrade();
        glib::idle_add_local_full(glib::Priority::HIGH, move || {
            if let Some(b) = weak.upgrade() {
                b.close_conversion();
            }
            glib::ControlFlow::Break
        });
    }

    pub fn close_conversion(&self) {
        let imp = self.imp();
        imp.convert.set(imp.convert.get().saturating_sub(1));
    }

    pub fn last_insert(&self) -> (i32, i32, usize) {
        self.imp().last_insert.get()
    }

    /// Runs `f` with the text the last insertion inserted.
    pub fn with_last_text<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        f(&self.imp().last_text.borrow())
    }
}

impl Default for LmteBuffer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_every_break_kind() {
        assert_eq!(convert_line_breaks("a\nb", "\n"), None);
        assert_eq!(convert_line_breaks("a\r\nb", "\r\n"), None);
        assert_eq!(convert_line_breaks("plain", "\r\n"), None);
        assert_eq!(
            convert_line_breaks("a\nb\r\nc\rd", "\r\n").as_deref(),
            Some("a\r\nb\r\nc\r\nd")
        );
        assert_eq!(
            convert_line_breaks("a\r\nb\n", "\n").as_deref(),
            Some("a\nb\n")
        );
        assert_eq!(convert_line_breaks("\n\n", "\r").as_deref(), Some("\r\r"));
        assert_eq!(
            convert_line_breaks("é\r\n漢\n", "\r").as_deref(),
            Some("é\r漢\r")
        );
        // A text already in the document's ending is left alone.
        assert_eq!(convert_line_breaks("x\ry\r", "\r"), None);
    }
}
