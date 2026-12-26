//! `MarkdownView`: the LMTE text area.
//!
//! A `sourceview5::View` subclass that owns its `sourceview5::Buffer` and draws
//! Formatted view with tags placed from `lmte-md` spans (design doc: "Rendering
//! model"). The buffer always holds the raw Markdown; markers are hidden with
//! the shrink tag, never `invisible`, and never removed from the buffer.
//!
//! The app shell talks to the view only through the public API below.

use gtk::glib;
use gtk4 as gtk;
use std::path::PathBuf;

pub use lmte_links::LinkTarget;

/// Self-test automation; only in builds with debug assertions.
#[cfg(debug_assertions)]
pub mod automation;
/// Release-safe benchmark instrumentation (off unless enabled).
pub mod bench;
mod buffer;
mod decor;
mod engine;
mod force;
mod highlight;
mod hl_inc;
mod imp;
mod interact;
mod layout;
mod mirror;
mod pipeline;
mod prof;
mod ranges;
mod slug;
mod tables;
mod tags;
mod tokens;
mod worker;

#[cfg(test)]
mod tests;

/// What the view is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ViewMode {
    /// Rendered Markdown (the default for .md, .markdown and .txt).
    #[default]
    Formatted,
    /// Raw Markdown in monospace with GtkSourceView's Markdown highlighting.
    Syntax,
    /// Raw text, no highlighting and no LMTE tags (huge files, very long lines).
    Plain,
}

/// Why the content forced a mode the user did not choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForceReason {
    /// Over the Formatted-view size limit (2 MB) → Syntax.
    TooLarge,
    /// A line over the long-line limit (10,000 chars) → Syntax.
    LongLine,
    /// Over the Plain-mode size limit (8 MB) or a line over 100,000 chars → Plain.
    Huge,
    /// A parse took longer than the budget (500 ms) → Syntax until reopened.
    SlowParse,
    /// The parser panicked → Syntax until reopened.
    ParserPanic,
}

impl ForceReason {
    pub fn describe(self) -> &'static str {
        match self {
            ForceReason::TooLarge => "Shown as Syntax: file is larger than 2 MB",
            ForceReason::LongLine => "Shown as Syntax: file has a very long line",
            ForceReason::Huge => {
                "Shown as plain text: file is very large or has an extremely long line"
            }
            ForceReason::SlowParse => "Shown as Syntax: formatting this file took too long",
            ForceReason::ParserPanic => "Shown as Syntax: the Markdown parser failed on this file",
        }
    }
}

/// Fonts, colours and wrapping, set by the app from Settings and the theme.
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub dark: bool,
    /// Document text family list, CSS/Pango style ("Noto Sans, sans-serif").
    pub body_family: String,
    /// Code and Syntax-view family list.
    pub mono_family: String,
    pub size_pt: f64,
    /// 1.0 = 100 %.
    pub zoom: f64,
    pub word_wrap: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            dark: false,
            body_family: "Noto Sans, Adwaita Sans, Cantarell, sans-serif".into(),
            // As the app's list (DECISIONS.md, 2026-12-17): fontconfig does
            // not match the patched Nerd Font builds to "JetBrains Mono", and
            // naming one maps its 10 MB file.
            mono_family: "JetBrains Mono, Noto Sans Mono, monospace".into(),
            size_pt: 11.0,
            zoom: 1.0,
            word_wrap: true,
        }
    }
}

glib::wrapper! {
    pub struct MarkdownView(ObjectSubclass<imp::MarkdownView>)
        @extends sourceview5::View, gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl Default for MarkdownView {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownView {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// The view's own buffer.
    pub fn source_buffer(&self) -> sourceview5::Buffer {
        imp::source_buffer(self)
    }

    /// Replaces the whole text (file open, session restore), clears undo history
    /// and decorates the visible region before the first paint.
    pub fn set_text(&self, text: &str) {
        imp::set_text(self, text)
    }

    /// The file now holds `text`, though the buffer may have changed since: the
    /// buffer is unmodified exactly when it holds `text`, now and after every
    /// undo or redo. (`set_modified(false)` notes the buffer's own text by itself.)
    pub fn note_saved_text(&self, text: &str) {
        imp::note_saved_text(self, text)
    }

    /// The raw buffer text.
    pub fn text(&self) -> String {
        imp::text(self)
    }

    /// The global Formatted/Syntax preference; a forced mode overrides it.
    pub fn set_prefer_formatted(&self, formatted: bool) {
        imp::set_prefer_formatted(self, formatted)
    }

    /// The mode actually shown.
    pub fn mode(&self) -> ViewMode {
        imp::mode(self)
    }

    /// The reason the content forces a mode, if it does.
    pub fn forced(&self) -> Option<ForceReason> {
        imp::forced(self)
    }

    pub fn set_appearance(&self, a: &Appearance) {
        imp::set_appearance(self, a)
    }

    /// Folder of the saved document, for relative links (`None` for unsaved).
    pub fn set_document_dir(&self, dir: Option<PathBuf>) {
        imp::set_document_dir(self, dir)
    }

    /// The line ending Enter, paste and drop insert ("\n", "\r\n" or "\r").
    pub fn set_line_ending(&self, eol: &'static str) {
        imp::set_line_ending(self, eol)
    }

    /// Ctrl+click, Ctrl+Enter or "Open link" on a link. The target is already
    /// classified; the app opens External with gio and LocalFile in a new tab,
    /// and does nothing for Refused (the view already showed the reason).
    pub fn connect_link_activated<F: Fn(&MarkdownView, &LinkTarget) + 'static>(&self, f: F) {
        imp::connect_link_activated(self, Box::new(f))
    }

    /// The shown mode or the forced reason changed.
    pub fn connect_mode_changed<F: Fn(&MarkdownView) + 'static>(&self, f: F) {
        imp::connect_mode_changed(self, Box::new(f))
    }

    /// Hover text of the link under the caret changed (`None` when not on a link);
    /// the status bar shows it.
    pub fn connect_caret_link<F: Fn(&MarkdownView, Option<String>) + 'static>(&self, f: F) {
        imp::connect_caret_link(self, Box::new(f))
    }

    /// Ctrl+Enter: open the link at the caret, or flip the task box on the
    /// caret's line. Returns true when something happened.
    pub fn activate_at_caret(&self) -> bool {
        imp::activate_at_caret(self)
    }

    /// Scroll to the heading matching `#fragment` (GitHub-style slug).
    pub fn scroll_to_anchor(&self, fragment: &str) -> bool {
        imp::scroll_to_anchor(self, fragment)
    }

    /// This view's id in [`bench::Formatted`] records.
    pub fn view_id(&self) -> u64 {
        imp::view_id(self)
    }

    /// The edit sequence number: it grows by one with every buffer edit
    /// (in Formatted view). A parse snapshot taken when this returned `n`
    /// includes every edit made before.
    pub fn edit_seq(&self) -> u64 {
        imp::edit_seq(self)
    }

    /// The snapshot sequence number of the newest parse result whose tag
    /// work has finished (`None` before the first one, and outside
    /// Formatted view).
    pub fn formatted_seq(&self) -> Option<u64> {
        imp::formatted_seq(self)
    }

    /// Formatted view with nothing left to do: no parse due or running, no
    /// tag, post or fixup work pending, and the shown formatting comes from
    /// a parse of exactly the current text.
    pub fn formatting_settled(&self) -> bool {
        imp::formatting_settled(self)
    }

    /// How far the formatting of what is on screen is (benchmarks): whether
    /// its text has all its tags, and whether its code is coloured and its
    /// tables are aligned too.
    pub fn visible_progress(&self) -> (bool, bool) {
        imp::visible_progress(self)
    }
}
