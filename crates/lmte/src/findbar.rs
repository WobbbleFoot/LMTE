//! The find and replace bar above the text area (GtkSourceView SearchContext).

use std::rc::Weak;

use gtk::glib;
use gtk4 as gtk;
use sourceview5::prelude::*;

use crate::tab::Tab;
use crate::window::Window;

pub struct FindBar {
    pub root: gtk::Box,
    pub find_entry: gtk::SearchEntry,
    pub replace_entry: gtk::Entry,
    replace_row: gtk::Box,
    replace_one: gtk::Button,
    replace_all: gtk::Button,
    case: gtk::CheckButton,
    count: gtk::Label,
    pub settings: sourceview5::SearchSettings,
}

impl FindBar {
    pub fn new() -> Self {
        let settings = sourceview5::SearchSettings::new();
        settings.set_wrap_around(true);
        settings.set_case_sensitive(false);

        let find_entry = gtk::SearchEntry::builder()
            .placeholder_text("Find")
            .hexpand(true)
            .build();
        find_entry.update_property(&[gtk::accessible::Property::Label("Find")]);
        let prev = gtk::Button::with_label("Previous");
        prev.set_tooltip_text(Some("Find previous (Shift+F3)"));
        prev.set_action_name(Some("win.find-previous"));
        let next = gtk::Button::with_label("Next");
        next.set_tooltip_text(Some("Find next (F3)"));
        next.set_action_name(Some("win.find-next"));
        let case = gtk::CheckButton::with_mnemonic("Match _case");
        let count = gtk::Label::new(None);
        count.add_css_class("lmte-find-count");
        count.set_width_chars(12);
        count.set_xalign(0.0);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.set_tooltip_text(Some("Close (Escape)"));
        close.update_property(&[gtk::accessible::Property::Label("Close find bar")]);

        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        find_row.append(&find_entry);
        find_row.append(&prev);
        find_row.append(&next);
        find_row.append(&case);
        find_row.append(&count);
        find_row.append(&close);

        let replace_entry = gtk::Entry::builder()
            .placeholder_text("Replace with")
            .hexpand(true)
            .build();
        replace_entry.update_property(&[gtk::accessible::Property::Label("Replace with")]);
        let replace_one = gtk::Button::with_mnemonic("_Replace");
        let replace_all = gtk::Button::with_mnemonic("Replace _all");
        let replace_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        replace_row.append(&replace_entry);
        replace_row.append(&replace_one);
        replace_row.append(&replace_all);

        // Plain visibility, no revealer: a hidden GtkRevealer without a
        // slide transition still reserves its child's height.
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("lmte-findbar");
        root.append(&find_row);
        root.append(&replace_row);
        root.set_visible(false);

        let bar = Self {
            root,
            find_entry,
            replace_entry,
            replace_row,
            replace_one,
            replace_all,
            case,
            count,
            settings,
        };
        bar.case
            .bind_property("active", &bar.settings, "case-sensitive")
            .sync_create()
            .build();
        close.set_action_name(Some("win.find-close"));
        bar
    }

    /// Wires the bar's widgets to the window.
    pub fn connect(&self, window: Weak<Window>) {
        let w = window.clone();
        self.find_entry.connect_search_changed(move |_| {
            if let Some(win) = w.upgrade() {
                win.find_bar().sync_text();
                win.find_refresh_count();
            }
        });
        let w = window.clone();
        self.find_entry.connect_activate(move |_| {
            if let Some(win) = w.upgrade() {
                win.find(true);
            }
        });
        let w = window.clone();
        self.find_entry.connect_next_match(move |_| {
            if let Some(win) = w.upgrade() {
                win.find(true);
            }
        });
        let w = window.clone();
        self.find_entry.connect_previous_match(move |_| {
            if let Some(win) = w.upgrade() {
                win.find(false);
            }
        });
        let w = window.clone();
        self.find_entry.connect_stop_search(move |_| {
            if let Some(win) = w.upgrade() {
                win.hide_find();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let w = window.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(win) = w.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gtk::gdk::Key::Escape => {
                    win.hide_find();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter
                    if state.contains(gtk::gdk::ModifierType::SHIFT_MASK) =>
                {
                    win.find(false);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.root.add_controller(keys);
        let w = window.clone();
        self.replace_entry.connect_activate(move |_| {
            if let Some(win) = w.upgrade() {
                win.replace_one();
            }
        });
        let w = window.clone();
        self.replace_one.connect_clicked(move |_| {
            if let Some(win) = w.upgrade() {
                win.replace_one();
            }
        });
        let w = window;
        self.replace_all.connect_clicked(move |_| {
            if let Some(win) = w.upgrade() {
                win.replace_all();
            }
        });
    }

    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    /// Searches for what the Find box holds now. The box reports a change
    /// only 150 ms after the last key, so Enter would look for the old text.
    pub fn sync_text(&self) {
        let text = self.find_entry.text();
        if self.settings.search_text().unwrap_or_default() != text {
            self.settings
                .set_search_text(Some(text.as_str()).filter(|t| !t.is_empty()));
        }
    }

    pub fn open(&self, replace: bool, prefill: Option<&str>) {
        self.replace_row.set_visible(replace);
        self.root.set_visible(true);
        if let Some(text) = prefill.filter(|t| !t.is_empty() && !t.contains(['\n', '\r'])) {
            self.find_entry.set_text(text);
        }
        self.sync_text();
        if replace && !self.find_entry.text().is_empty() {
            self.replace_entry.grab_focus();
        } else {
            self.find_entry.grab_focus();
            self.find_entry.select_region(0, -1);
        }
    }

    /// Self-test: what the match counter shows.
    #[cfg(debug_assertions)]
    pub fn count_text(&self) -> String {
        self.count.text().to_string()
    }

    pub fn close(&self) {
        self.root.set_visible(false);
    }

    /// Replace controls follow whether the tab can be edited.
    pub fn set_editable(&self, editable: bool) {
        self.replace_entry.set_sensitive(editable);
        self.replace_one.set_sensitive(editable);
        self.replace_all.set_sensitive(editable);
    }

    /// "3 of 12", "12 matches", "No results" or "" (empty search).
    pub fn set_count(&self, tab: &Tab, position: Option<i32>) {
        let Some(ctx) = tab.existing_search_context() else {
            self.count.set_text("");
            return;
        };
        let text = self.find_entry.text();
        let total = ctx.occurrences_count();
        self.count
            .set_text(&count_label(text.is_empty(), total, position));
    }
}

/// The match counter text. `total` is -1 while GtkSourceView is still counting.
pub fn count_label(empty_search: bool, total: i32, position: Option<i32>) -> String {
    if empty_search {
        return String::new();
    }
    match (total, position) {
        (t, _) if t < 0 => String::new(),
        (0, _) => "No results".to_owned(),
        (t, Some(p)) if p > 0 && p <= t => format!("{p} of {t}"),
        (1, _) => "1 match".to_owned(),
        (t, _) => format!("{t} matches"),
    }
}

#[cfg(test)]
mod tests {
    use super::count_label;

    #[test]
    fn counter_text() {
        assert_eq!(count_label(true, 5, Some(1)), "");
        assert_eq!(count_label(false, -1, None), "");
        assert_eq!(count_label(false, 0, None), "No results");
        assert_eq!(count_label(false, 0, Some(1)), "No results");
        assert_eq!(count_label(false, 1, None), "1 match");
        assert_eq!(count_label(false, 12, None), "12 matches");
        assert_eq!(count_label(false, 12, Some(3)), "3 of 12");
        assert_eq!(count_label(false, 12, Some(12)), "12 of 12");
        // A stale position (match edited away) falls back to the total.
        assert_eq!(count_label(false, 12, Some(13)), "12 matches");
        assert_eq!(count_label(false, 12, Some(0)), "12 matches");
        assert_eq!(count_label(false, 12, Some(-1)), "12 matches");
    }
}
