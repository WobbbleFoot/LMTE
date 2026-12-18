//! Alerts and the small Link, Table and Go to line dialogs.

use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4 as gtk;

use lmte_links::LinkTarget;

/// Shows an alert and returns the index of the chosen button; dismissing it
/// (Escape, closing the parent) returns `cancel`.
pub async fn choose(
    parent: &gtk::Window,
    message: &str,
    detail: &str,
    buttons: &[&str],
    cancel: i32,
    default: i32,
) -> i32 {
    let dialog = gtk::AlertDialog::builder()
        .modal(true)
        .message(message)
        .detail(detail)
        .build();
    dialog.set_buttons(buttons);
    dialog.set_cancel_button(cancel);
    dialog.set_default_button(default);
    dialog.choose_future(Some(parent)).await.unwrap_or(cancel)
}

/// An error message with a Close button, not awaited.
pub fn error(parent: &gtk::Window, message: &str, detail: &str) {
    let parent = parent.clone();
    let message = message.to_owned();
    let detail = detail.to_owned();
    glib::spawn_future_local(async move {
        choose(&parent, &message, &detail, &["Close"], 0, 0).await;
    });
}

/// A modal window with a grid body and Cancel / primary buttons.
struct Form {
    window: gtk::Window,
    grid: gtk::Grid,
    extra: gtk::Box,
    primary: gtk::Button,
}

fn form(parent: &gtk::Window, title: &str, primary_label: &str) -> Form {
    let window = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .resizable(false)
        .title(title)
        .build();
    window.add_css_class("lmte-dialog");

    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(12)
        .build();
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let cancel = gtk::Button::with_label("Cancel");
    let primary = gtk::Button::with_label(primary_label);
    primary.add_css_class("suggested-action");
    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::End)
        .margin_top(8)
        .build();
    buttons.append(&cancel);
    buttons.append(&primary);

    // Compositors that draw no titlebar for dialogs (Hyprland) would hide
    // the window title, so the body repeats it.
    let heading = gtk::Label::builder().label(title).xalign(0.0).build();
    heading.add_css_class("lmte-dialog-title");
    heading.set_accessible_role(gtk::AccessibleRole::Heading);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    body.add_css_class("lmte-dialog-body");
    body.append(&heading);
    body.append(&grid);
    body.append(&extra);
    body.append(&buttons);
    window.set_child(Some(&body));
    window.set_default_widget(Some(&primary));

    let w = window.clone();
    cancel.connect_clicked(move |_| w.close());
    let keys = gtk::EventControllerKey::new();
    let w = window.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            w.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(keys);

    Form {
        window,
        grid,
        extra,
        primary,
    }
}

fn label(text: &str, mnemonic_for: &impl IsA<gtk::Widget>) -> gtk::Label {
    let l = gtk::Label::with_mnemonic(text);
    l.set_xalign(0.0);
    l.set_mnemonic_widget(Some(mnemonic_for));
    l
}

/// The Link dialog. `on_ok(label, url)` runs when the user inserts.
pub fn link(
    parent: &gtk::Window,
    text: &str,
    url: &str,
    editing: bool,
    doc_dir: Option<PathBuf>,
    on_ok: impl Fn(String, String) + 'static,
) {
    let f = form(
        parent,
        if editing { "Edit link" } else { "Insert link" },
        if editing { "Update" } else { "Insert" },
    );
    let text_entry = gtk::Entry::builder()
        .text(text)
        .activates_default(true)
        .width_chars(36)
        .build();
    let url_entry = gtk::Entry::builder()
        .text(url)
        .activates_default(true)
        .placeholder_text("https://example.org")
        .width_chars(36)
        .build();
    f.grid.attach(&label("_Text", &text_entry), 0, 0, 1, 1);
    f.grid.attach(&text_entry, 1, 0, 1, 1);
    f.grid.attach(&label("_URL", &url_entry), 0, 1, 1, 1);
    f.grid.attach(&url_entry, 1, 1, 1, 1);
    let warning = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(48)
        .visible(false)
        .build();
    warning.add_css_class("lmte-dialog-warning");
    f.extra.append(&warning);

    let refresh = {
        let warning = warning.clone();
        let url_entry = url_entry.clone();
        let primary = f.primary.clone();
        move || {
            let url = url_entry.text();
            let url = url.trim();
            primary.set_sensitive(!url.is_empty());
            let note = match lmte_links::classify(url, doc_dir.as_deref()) {
                _ if url.is_empty() => None,
                LinkTarget::Refused { reason, .. } => Some(format!(
                    "This link will not open from LMTE: {}",
                    reason.describe()
                )),
                _ => None,
            };
            warning.set_visible(note.is_some());
            warning.set_text(note.as_deref().unwrap_or(""));
        }
    };
    refresh();
    let r = refresh.clone();
    url_entry.connect_changed(move |_| r());

    let on_ok = Rc::new(on_ok);
    let w = f.window.clone();
    let (te, ue) = (text_entry.clone(), url_entry.clone());
    f.primary.connect_clicked(move |_| {
        let url = ue.text().trim().to_owned();
        if url.is_empty() {
            return;
        }
        on_ok(te.text().to_string(), url);
        w.close();
    });
    f.window.present();
    if text.is_empty() && !url.is_empty() {
        text_entry.grab_focus();
    } else if url.is_empty() && !text.is_empty() {
        url_entry.grab_focus();
    } else {
        text_entry.grab_focus();
    }
}

/// The Table dialog. `on_ok(rows, cols)`; rows count the header row.
pub fn table(parent: &gtk::Window, on_ok: impl Fn(usize, usize) + 'static) {
    let f = form(parent, "Insert table", "Insert");
    let spin = |max: usize| {
        let s = gtk::SpinButton::with_range(1.0, max as f64, 1.0);
        s.set_value(3.0);
        s.set_digits(0);
        s.set_numeric(true);
        s.set_activates_default(true);
        s
    };
    let rows = spin(lmte_edit::MAX_TABLE_ROWS);
    let cols = spin(lmte_edit::MAX_TABLE_COLS);
    f.grid
        .attach(&label("_Rows (with header)", &rows), 0, 0, 1, 1);
    f.grid.attach(&rows, 1, 0, 1, 1);
    f.grid.attach(&label("_Columns", &cols), 0, 1, 1, 1);
    f.grid.attach(&cols, 1, 1, 1, 1);
    let w = f.window.clone();
    let (r, c) = (rows.clone(), cols.clone());
    f.primary.connect_clicked(move |_| {
        r.update();
        c.update();
        on_ok(
            r.value_as_int().max(1) as usize,
            c.value_as_int().max(1) as usize,
        );
        w.close();
    });
    f.window.present();
    rows.grab_focus();
}

/// Go to line. `on_ok(line)` with a 1-based line number in 1..=max.
pub fn goto_line(parent: &gtk::Window, current: u32, max: u32, on_ok: impl Fn(u32) + 'static) {
    let f = form(parent, "Go to line", "Go to");
    let max = max.max(1);
    let spin = gtk::SpinButton::with_range(1.0, f64::from(max), 1.0);
    spin.set_digits(0);
    spin.set_numeric(true);
    spin.set_value(f64::from(current.clamp(1, max)));
    spin.set_activates_default(true);
    spin.set_width_chars(10);
    f.grid.attach(
        &label(&format!("_Line number (1–{max})"), &spin),
        0,
        0,
        1,
        1,
    );
    f.grid.attach(&spin, 1, 0, 1, 1);
    let w = f.window.clone();
    let s = spin.clone();
    f.primary.connect_clicked(move |_| {
        s.update();
        let line = u32::try_from(s.value_as_int()).unwrap_or(1).clamp(1, max);
        on_ok(line);
        w.close();
    });
    f.window.present();
    spin.grab_focus();
}
