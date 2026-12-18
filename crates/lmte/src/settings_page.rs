//! The Settings page, shown inside the window in place of the text area.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use gtk4 as gtk;

use lmte_session::{Settings, Theme};

use crate::app::shell;
use crate::text;

pub struct SettingsPage {
    pub root: gtk::ScrolledWindow,
    pub back: gtk::Button,
    theme: gtk::DropDown,
    font: gtk::FontDialogButton,
    font_reset: gtk::Button,
    size: gtk::SpinButton,
    wrap: gtk::Switch,
    formatting: gtk::Switch,
    restore: gtk::Switch,
    /// Set while widgets are updated from Settings, so no change is written back.
    syncing: Cell<bool>,
}

/// Order of the theme dropdown.
const THEMES: [(Theme, &str); 3] = [
    (Theme::Light, "Light"),
    (Theme::Dark, "Dark"),
    (Theme::System, "System"),
];

fn row(title: &str, hint: Option<&str>, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    labels.set_hexpand(true);
    labels.set_valign(gtk::Align::Center);
    let t = gtk::Label::builder().label(title).xalign(0.0).build();
    labels.append(&t);
    if let Some(hint) = hint {
        let h = gtk::Label::builder()
            .label(hint)
            .xalign(0.0)
            .wrap(true)
            .build();
        h.add_css_class("lmte-settings-hint");
        labels.append(&h);
    }
    control.set_valign(gtk::Align::Center);
    control
        .upcast_ref::<gtk::Widget>()
        .update_relation(&[gtk::accessible::Relation::LabelledBy(&[t.upcast_ref()])]);
    let r = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    r.add_css_class("lmte-settings-row");
    r.append(&labels);
    r.append(control);
    r
}

fn group(title: &str) -> gtk::Label {
    let l = gtk::Label::builder().label(title).xalign(0.0).build();
    l.add_css_class("lmte-settings-group");
    l.set_accessible_role(gtk::AccessibleRole::Heading);
    l
}

impl SettingsPage {
    pub fn new() -> Rc<Self> {
        let back = gtk::Button::with_mnemonic("_Back");
        back.set_tooltip_text(Some("Back to the document (Escape)"));
        let title = gtk::Label::builder().label("Settings").xalign(0.0).build();
        title.add_css_class("lmte-settings-title");
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        header.append(&back);
        header.append(&title);

        let theme = gtk::DropDown::from_strings(&THEMES.map(|(_, n)| n));
        let font_dialog = gtk::FontDialog::builder()
            .title("Document font")
            .modal(true)
            .build();
        let font = gtk::FontDialogButton::new(Some(font_dialog));
        font.set_level(gtk::FontLevel::Family);
        font.set_use_font(true);
        let font_reset = gtk::Button::with_label("Default");
        font_reset.set_tooltip_text(Some("Use the default document font"));
        let font_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        font_box.append(&font);
        font_box.append(&font_reset);
        let size = gtk::SpinButton::with_range(
            Settings::MIN_FONT_SIZE_PT,
            Settings::MAX_FONT_SIZE_PT,
            1.0,
        );
        size.set_digits(0);
        size.set_numeric(true);
        let wrap = gtk::Switch::new();
        let formatting = gtk::Switch::new();
        let restore = gtk::Switch::new();

        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.set_margin_top(24);
        body.set_margin_bottom(24);
        body.set_margin_start(32);
        body.set_margin_end(32);
        body.set_halign(gtk::Align::Center);
        body.set_size_request(480, -1);
        body.append(&header);
        body.append(&group("Appearance"));
        body.append(&row(
            "Theme",
            Some("System follows the desktop's light or dark style when it reports one"),
            &theme,
        ));
        body.append(&group("Text"));
        body.append(&row(
            "Font",
            Some("Used for document text in Formatted view"),
            &font_box,
        ));
        body.append(&row("Font size", Some("Zoom scales it per tab"), &size));
        body.append(&row("Word wrap", None, &wrap));
        body.append(&row(
            "Formatting",
            Some("Off shows the raw Markdown in every tab and hides the formatting controls"),
            &formatting,
        ));
        body.append(&group("Session"));
        body.append(&row(
            "Restore tabs on launch",
            Some("Reopens your windows and tabs, including unsaved text, without asking at quit"),
            &restore,
        ));

        let root = gtk::ScrolledWindow::builder()
            .child(&body)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        root.add_css_class("lmte-settings");

        let page = Rc::new(Self {
            root,
            back,
            theme,
            font,
            font_reset,
            size,
            wrap,
            formatting,
            restore,
            syncing: Cell::new(false),
        });
        page.connect();
        page
    }

    fn connect(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.theme.connect_selected_notify(move |d| {
            let Some(p) = w.upgrade() else { return };
            if p.syncing.get() {
                return;
            }
            let theme = THEMES
                .get(d.selected() as usize)
                .map(|(t, _)| *t)
                .unwrap_or(Theme::System);
            shell().update_settings(|s| s.theme = theme);
        });
        let w = Rc::downgrade(self);
        self.font.connect_font_desc_notify(move |b| {
            let Some(p) = w.upgrade() else { return };
            if p.syncing.get() {
                return;
            }
            let family = b
                .font_desc()
                .and_then(|d| d.family())
                .map(|f| f.to_string())
                .filter(|f| !f.trim().is_empty());
            shell().update_settings(|s| s.font_family = family);
        });
        let w = Rc::downgrade(self);
        self.font_reset.connect_clicked(move |_| {
            if w.upgrade().is_some() {
                shell().update_settings(|s| s.font_family = None);
            }
        });
        let w = Rc::downgrade(self);
        self.size.connect_value_changed(move |s| {
            let Some(p) = w.upgrade() else { return };
            if p.syncing.get() {
                return;
            }
            let v = s.value();
            shell().update_settings(|st| st.font_size_pt = v);
        });
        let switch = |sw: &gtk::Switch, apply: fn(&mut Settings, bool)| {
            let w = Rc::downgrade(self);
            sw.connect_active_notify(move |sw| {
                let Some(p) = w.upgrade() else { return };
                if p.syncing.get() {
                    return;
                }
                let on = sw.is_active();
                shell().update_settings(|s| apply(s, on));
            });
        };
        switch(&self.wrap, |s, on| s.word_wrap = on);
        switch(&self.formatting, |s, on| s.formatting = on);
        switch(&self.restore, |s, on| s.session_restore = on);

        let keys = gtk::EventControllerKey::new();
        let back = self.back.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                back.emit_clicked();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.root.add_controller(keys);
    }

    /// Shows `s` in the widgets.
    pub fn sync(&self, s: &Settings) {
        self.syncing.set(true);
        let theme_index = THEMES.iter().position(|(t, _)| *t == s.theme).unwrap_or(2);
        self.theme.set_selected(theme_index as u32);
        let family = s
            .font_family
            .clone()
            .unwrap_or_else(|| first_family(text::DEFAULT_BODY_FAMILY));
        let mut desc = pango::FontDescription::new();
        desc.set_family(&family);
        self.font.set_font_desc(&desc);
        self.font_reset.set_sensitive(s.font_family.is_some());
        self.size.set_value(s.font_size_pt);
        self.wrap.set_active(s.word_wrap);
        self.formatting.set_active(s.formatting);
        self.restore.set_active(s.session_restore);
        self.syncing.set(false);
    }

    pub fn focus_first(&self) {
        self.back.grab_focus();
    }

    /// Self-test: picks `theme` in the dropdown, as a user would.
    #[cfg(debug_assertions)]
    pub fn automation_select_theme(&self, theme: Theme) {
        if let Some(i) = THEMES.iter().position(|(t, _)| *t == theme) {
            self.theme.set_selected(i as u32);
        }
    }
}

/// "Noto Sans, Adwaita Sans" -> "Noto Sans".
fn first_family(list: &str) -> String {
    list.split(',').next().unwrap_or("").trim().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn first_family_of_a_list() {
        assert_eq!(
            super::first_family("Noto Sans, Adwaita Sans, sans-serif"),
            "Noto Sans"
        );
        assert_eq!(super::first_family("Literata"), "Literata");
        assert_eq!(super::first_family(""), "");
    }
}
