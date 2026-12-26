//! An LMTE window (design doc "Window layout"): the tab strip as the
//! titlebar, the menu row with the formatting controls, the text area (or the
//! Settings page) and the status bar.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4 as gtk;

use lmte_edit::{InlineStyle, ListKind};
use lmte_view::ViewMode;

use crate::app::shell;
use crate::findbar::FindBar;
use crate::settings_page::SettingsPage;
use crate::shortcuts::{self, Cmd, Install, Param};
use crate::tab::{Prepared, Tab};
use crate::tabstrip::TabStrip;
use crate::{dialogs, editing, files, text};

pub const DEFAULT_WIDTH: i32 = 960;
pub const DEFAULT_HEIGHT: i32 = 680;

/// Focus regions cycled by F6 / Shift+F6.
const REGION_TABS: usize = 0;
const REGION_MENU: usize = 1;
const REGION_TEXT: usize = 2;
const REGION_STATUS: usize = 3;

struct StatusBar {
    root: gtk::Box,
    ln_col: gtk::Label,
    chars: gtk::Label,
    link: gtk::Label,
    toggle: gtk::Button,
    toggle_sep: gtk::Separator,
    zoom: gtk::Label,
    eol: gtk::Label,
    encoding: gtk::Label,
}

pub struct Window {
    pub win: gtk::ApplicationWindow,
    tabs: RefCell<Vec<Rc<Tab>>>,
    active: RefCell<Option<Rc<Tab>>>,
    titlebar: gtk::WindowHandle,
    strip: Rc<TabStrip>,
    pages: gtk::Stack,
    content: gtk::Stack,
    menu_row: gtk::CenterBox,
    format_box: gtk::Box,
    heading_button: gtk::MenuButton,
    list_button: gtk::MenuButton,
    settings_button: gtk::Button,
    status: StatusBar,
    find: FindBar,
    /// Built the first time Settings is shown (it holds a font chooser and
    /// costs about 5 ms of start-up on the T480).
    settings_page: RefCell<Option<Rc<SettingsPage>>>,
    /// Says that unsaved text cannot be kept; built when it first shows.
    alert: RefCell<Option<(gtk::Box, gtk::Label)>>,
    /// Set once the window may close without asking (its tabs were handled).
    pub closing: Cell<bool>,
    /// Set while [`Window::activate_restored`] activates a restored tab
    /// whose text is read after the first frame.
    defer_load: Cell<bool>,
    /// A status-bar refresh is queued ([`Window::queue_status`]).
    status_queued: Cell<Option<Refresh>>,
    /// Self-test: how often the status bar was refreshed.
    #[cfg(debug_assertions)]
    status_refreshes: Cell<u32>,
}

/// What the queued status-bar refresh covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Refresh {
    /// Ln and Col.
    Caret,
    Status,
}

/// An undo or redo of more edits than this starts the match count over.
const MANY_EDITS: u64 = 100;

/// Before GTK's layout and redraw (HIGH_IDLE + 10 and + 20), so the status
/// bar changes in the same frame as the text.
const STATUS_PRIORITY: glib::Priority = glib::Priority::HIGH_IDLE;

fn menu_model() -> gio::Menu {
    let bar = gio::Menu::new();
    for menu in shortcuts::MENUS {
        let m = gio::Menu::new();
        for &(_, label, items) in menu.submenus.iter().filter(|(at, _, _)| *at == 0) {
            let sub = gio::Menu::new();
            for it in items {
                sub.append_item(&menu_item(it));
            }
            let section = gio::Menu::new();
            section.append_submenu(Some(label), &sub);
            m.append_section(None, &section);
        }
        for section in menu.sections {
            let s = gio::Menu::new();
            for it in *section {
                s.append_item(&menu_item(it));
            }
            m.append_section(None, &s);
        }
        bar.append_submenu(Some(menu.label), &m);
    }
    bar
}

/// The menu bar's model with every menu still empty, and the menus to fill
/// them with ([`fill_menus`]). GtkPopoverMenuBar builds the widgets of
/// every item of every menu as soon as it gets a model, and each item then
/// watches its action as the window's actions are added; the items are
/// added after the first frame instead. With the Heading and List popovers
/// also built on first use, the first window is built in 5.1 ms instead of
/// 11.9 (T480, release, median of 10).
fn lazy_menu_model() -> (gio::Menu, Vec<(gio::Menu, gio::MenuModel)>) {
    let full = menu_model();
    let bar = gio::Menu::new();
    let mut pending = Vec::new();
    for i in 0..full.n_items() {
        let item = gio::MenuItem::from_model(&full, i);
        let Some(sub) = full.item_link(i, gio::MENU_LINK_SUBMENU) else {
            bar.append_item(&item);
            continue;
        };
        let empty = gio::Menu::new();
        item.set_submenu(Some(&empty));
        bar.append_item(&item);
        pending.push((empty, sub));
    }
    (bar, pending)
}

/// Copies every item of each full menu into its empty stand-in.
fn fill_menus(pending: &[(gio::Menu, gio::MenuModel)]) {
    for (empty, full) in pending {
        if empty.n_items() > 0 {
            continue;
        }
        for i in 0..full.n_items() {
            empty.append_item(&gio::MenuItem::from_model(full, i));
        }
    }
}

/// Fills the menus as soon as one of `bar`'s menus is about to show, if
/// that comes before the fill after the first frame: a menu is never shown
/// empty. Each menu of a GtkPopoverMenuBar is a popover the bar creates
/// with its model, and opening it shows it.
fn fill_on_first_show(bar: &gtk::PopoverMenuBar, pending: &Rc<Vec<(gio::Menu, gio::MenuModel)>>) {
    fn popovers(w: &gtk::Widget, out: &mut Vec<gtk::Popover>) {
        if let Some(p) = w.downcast_ref::<gtk::Popover>() {
            out.push(p.clone());
            return;
        }
        let mut c = w.first_child();
        while let Some(child) = c {
            popovers(&child, out);
            c = child.next_sibling();
        }
    }
    let mut found = Vec::new();
    popovers(bar.upcast_ref(), &mut found);
    for p in found {
        let pending = pending.clone();
        p.connect_show(move |_| fill_menus(&pending));
    }
}

/// Runs `f` once, after `win` has painted its first frame (or on the next
/// idle when it never paints, as an unmapped window in a test).
fn after_first_frame(win: &gtk::ApplicationWindow, f: impl FnOnce() + 'static) {
    let f = Rc::new(RefCell::new(Some(f)));
    let run = move || {
        if let Some(f) = f.borrow_mut().take() {
            f();
        }
    };
    let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
    let h = handler.clone();
    let r = run;
    let id = win.connect_map(move |w| {
        if let Some(id) = h.take() {
            w.disconnect(id);
        }
        let Some(clock) = w.frame_clock() else {
            glib::idle_add_local_once(r.clone());
            return;
        };
        let paint: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        let p = paint.clone();
        let r = r.clone();
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = p.take() {
                clock.disconnect(id);
            }
            // After the paint, not inside it.
            glib::idle_add_local_once(r.clone());
        });
        paint.set(Some(id));
    });
    handler.set(Some(id));
}

fn menu_item(it: &shortcuts::MenuItem) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(it.label), Some(it.action));
    if it.hide_when_disabled {
        item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    }
    if let Some(accel) = shortcuts::menu_accel_hint(it.action) {
        item.set_attribute_value("accel", Some(&accel.to_variant()));
    }
    item
}

/// The Settings gear (DESIGN.md "Chrome"), in order of preference; without
/// any of them in the installed icon theme the button shows "Settings".
///
/// The formatting controls stay glyphs and words (H, List, B, I, S, Link,
/// Table, Clear): the standard symbolic icons draw bold, italic and
/// strikethrough as a lowercase "a", and the link and clear-all icons are
/// not recognizable at 16 px, so a row of icons would read worse.
const ICON_SETTINGS: &[&str] = &[
    "emblem-system-symbolic",
    "preferences-system-symbolic",
    "applications-system-symbolic",
];

/// The first of `names` that `has` reports.
fn pick_icon(names: &[&'static str], has: impl Fn(&str) -> bool) -> Option<&'static str> {
    names.iter().copied().find(|n| has(n))
}

/// The first of `names` the default display's icon theme has.
fn themed_icon(names: &[&'static str]) -> Option<&'static str> {
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    pick_icon(names, |n| theme.has_icon(n))
}

fn flat_button(label_markup: &str, action: &str, tooltip_label: &str) -> gtk::Button {
    let label = gtk::Label::new(None);
    label.set_markup(label_markup);
    let b = gtk::Button::builder()
        .child(&label)
        .action_name(action)
        .tooltip_text(shortcuts::tooltip(tooltip_label, action))
        .focus_on_click(false)
        .build();
    b.update_property(&[gtk::accessible::Property::Label(tooltip_label)]);
    b
}

/// A menu button whose popover is built the first time it opens
/// (GtkMenuButton builds it as soon as it gets a model).
fn dropdown_button(label: &str, tooltip: &str, menu: &gio::Menu) -> gtk::MenuButton {
    let b = gtk::MenuButton::builder()
        .label(label)
        .tooltip_text(tooltip)
        .always_show_arrow(true)
        .build();
    let menu = menu.clone();
    b.set_create_popup_func(move |b| {
        if b.menu_model().is_none() {
            b.set_menu_model(Some(&menu));
        }
    });
    b.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    b
}

fn status_sep() -> gtk::Separator {
    gtk::Separator::new(gtk::Orientation::Vertical)
}

impl Window {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .title(text::APP_NAME)
            .show_menubar(false)
            .build();
        win.add_css_class("lmte");

        // Row 1: tab strip titlebar.
        let tab_strip = TabStrip::new();
        let new_tab = gtk::Button::builder()
            .label("+")
            .action_name("win.new-tab")
            .tooltip_text(shortcuts::tooltip("New tab", "win.new-tab"))
            .focus_on_click(false)
            .build();
        new_tab.add_css_class("lmte-newtab");
        new_tab.update_property(&[gtk::accessible::Property::Label("New tab")]);
        let drag_area = gtk::Box::builder().hexpand(true).build();
        let controls_start = gtk::WindowControls::new(gtk::PackType::Start);
        let controls_end = gtk::WindowControls::new(gtk::PackType::End);
        for c in [&controls_start, &controls_end] {
            c.bind_property("empty", c, "visible")
                .invert_boolean()
                .sync_create()
                .build();
        }
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        strip.append(&controls_start);
        strip.append(&tab_strip.root);
        strip.append(&new_tab);
        strip.append(&drag_area);
        strip.append(&controls_end);
        let titlebar = gtk::WindowHandle::new();
        titlebar.set_child(Some(&strip));
        titlebar.add_css_class("lmte-titlebar");
        win.set_titlebar(Some(&titlebar));

        crate::trace::phase("w:titlebar");
        // Row 2: menus, formatting controls, Settings.
        let (bar_model, pending_menus) = lazy_menu_model();
        let menubar = gtk::PopoverMenuBar::from_model(Some(&bar_model));
        let pending_menus = Rc::new(pending_menus);
        fill_on_first_show(&menubar, &pending_menus);
        crate::trace::phase("w:menubar");
        let heading_menu = gio::Menu::new();
        for (label, level) in shortcuts::HEADING_ITEMS {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some("win.heading"), Some(&level.to_variant()));
            heading_menu.append_item(&item);
        }
        let list_menu = gio::Menu::new();
        for (label, kind) in shortcuts::LIST_ITEMS {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some("win.list"), Some(&kind.to_variant()));
            list_menu.append_item(&item);
        }
        let heading_button = dropdown_button("H", "Heading", &heading_menu);
        let list_button = dropdown_button("List", "List", &list_menu);
        let format_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        format_box.add_css_class("lmte-format");
        format_box.append(&heading_button);
        format_box.append(&list_button);
        format_box.append(&flat_button("<b>B</b>", "win.bold", "Bold"));
        format_box.append(&flat_button("<i>I</i>", "win.italic", "Italic"));
        format_box.append(&flat_button(
            "<s>S</s>",
            "win.strikethrough",
            "Strikethrough",
        ));
        format_box.append(&flat_button("Link", "win.link", "Insert link"));
        format_box.append(&flat_button("Table", "win.table", "Insert table"));
        format_box.append(&flat_button(
            "Clear",
            "win.clear-formatting",
            "Clear formatting",
        ));
        let settings_button = gtk::Button::builder()
            .action_name("win.settings")
            .tooltip_text("Settings")
            .focus_on_click(false)
            .build();
        match themed_icon(ICON_SETTINGS) {
            Some(name) => settings_button.set_icon_name(name),
            None => settings_button.set_label("Settings"),
        }
        settings_button.update_property(&[gtk::accessible::Property::Label("Settings")]);
        settings_button.add_css_class("lmte-settings");
        let menu_row = gtk::CenterBox::new();
        menu_row.add_css_class("lmte-menurow");
        menu_row.set_start_widget(Some(&menubar));
        menu_row.set_center_widget(Some(&format_box));
        menu_row.set_end_widget(Some(&settings_button));

        crate::trace::phase("w:menus");
        // Row 3: find bar + tab pages, or the Settings page.
        let find = FindBar::new();
        let pages = gtk::Stack::new();
        pages.set_vexpand(true);
        pages.set_hhomogeneous(false);
        pages.set_vhomogeneous(false);
        let editor = gtk::Box::new(gtk::Orientation::Vertical, 0);
        editor.append(&find.root);
        editor.append(&pages);
        crate::trace::phase("w:find");
        let content = gtk::Stack::new();
        content.set_vexpand(true);
        content.add_named(&editor, Some("editor"));
        content.set_visible_child_name("editor");

        // Row 4: status bar.
        let label = |xalign: f32| {
            let l = gtk::Label::new(None);
            l.set_xalign(xalign);
            l
        };
        let ln_col = label(0.0);
        let chars = label(0.0);
        let link = label(0.0);
        link.set_hexpand(true);
        link.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let toggle = gtk::Button::builder()
            .label("Formatted")
            .action_name("app.formatted")
            .focus_on_click(false)
            .build();
        toggle.add_css_class("lmte-viewtoggle");
        let toggle_sep = status_sep();
        let zoom = label(0.5);
        let eol = label(0.5);
        let encoding = label(0.5);
        let status_root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_root.add_css_class("lmte-statusbar");
        status_root.append(&ln_col);
        status_root.append(&status_sep());
        status_root.append(&chars);
        status_root.append(&link);
        status_root.append(&toggle);
        status_root.append(&toggle_sep);
        status_root.append(&zoom);
        status_root.append(&status_sep());
        status_root.append(&eol);
        status_root.append(&status_sep());
        status_root.append(&encoding);
        let status = StatusBar {
            root: status_root,
            ln_col,
            chars,
            link,
            toggle,
            toggle_sep,
            zoom,
            eol,
            encoding,
        };

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&menu_row);
        root.append(&content);
        root.append(&status.root);
        win.set_child(Some(&root));

        let this = Rc::new(Self {
            win,
            tabs: RefCell::new(Vec::new()),
            active: RefCell::new(None),
            titlebar,
            strip: tab_strip,
            pages,
            content,
            menu_row,
            format_box,
            heading_button,
            list_button,
            settings_button,
            status,
            find,
            settings_page: RefCell::new(None),
            alert: RefCell::new(None),
            closing: Cell::new(false),
            defer_load: Cell::new(false),
            status_queued: Cell::new(None),
            #[cfg(debug_assertions)]
            status_refreshes: Cell::new(0),
        });
        this.install_actions();
        this.install_capture_shortcuts();
        this.connect_signals();
        after_first_frame(&this.win, move || fill_menus(&pending_menus));
        this
    }

    fn install_actions(self: &Rc<Self>) {
        for &(name, cmd) in shortcuts::WINDOW_COMMANDS {
            let ptype = match cmd.param() {
                Param::None => None,
                Param::Int32 => Some(glib::VariantTy::INT32),
                Param::Str => Some(glib::VariantTy::STRING),
            };
            let action = gio::SimpleAction::new(name, ptype);
            let w = Rc::downgrade(self);
            action.connect_activate(move |_, param| {
                if let Some(this) = w.upgrade() {
                    this.run(cmd, param);
                }
            });
            self.win.add_action(&action);
        }
    }

    fn install_capture_shortcuts(&self) {
        let controller = gtk::ShortcutController::new();
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        for b in shortcuts::BINDINGS
            .iter()
            .filter(|b| b.install == Install::Capture)
        {
            for accel in b.accels {
                if let Some(trigger) = gtk::ShortcutTrigger::parse_string(accel) {
                    controller.add_shortcut(gtk::Shortcut::new(
                        Some(trigger),
                        Some(gtk::NamedAction::new(b.action)),
                    ));
                }
            }
        }
        self.win.add_controller(controller);
    }

    fn connect_signals(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        self.win.connect_close_request(move |_| {
            let Some(this) = w.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if this.closing.get() {
                return glib::Propagation::Proceed;
            }
            shell().request_close_window(&this);
            glib::Propagation::Stop
        });
        let w = Rc::downgrade(self);
        self.win.connect_is_active_notify(move |win| {
            if win.is_active()
                && let Some(this) = w.upgrade()
            {
                shell().note_focused(&this);
            }
        });
        self.find.connect(Rc::downgrade(self));

        self.win.add_controller(self.file_drop_target());
    }

    /// Opens dropped files (local ones only) as tabs.
    ///
    /// The URI list is read as text: GTK's own file-list conversion makes a
    /// GFile of each URI, and GIO turns `file://otherhost/x` into the local
    /// `/x`. Only a drop that offers no URI list at all (the document portal
    /// of a sandboxed source) takes GTK's file list, whose paths are local.
    fn file_drop_target(self: &Rc<Self>) -> gtk::DropTargetAsync {
        let formats = PORTAL_FILES
            .iter()
            .fold(
                gdk::ContentFormatsBuilder::new().add_mime_type(URI_LIST),
                |b, m| b.add_mime_type(*m),
            )
            .build();
        let target = gtk::DropTargetAsync::new(Some(formats), gdk::DragAction::COPY);
        let w = Rc::downgrade(self);
        target.connect_drop(move |_, drop, _, _| {
            let Some(this) = w.upgrade() else {
                return false;
            };
            let drop = drop.clone();
            glib::spawn_future_local(async move {
                let action = match read_drop(&drop).await {
                    Ok((paths, refused)) => {
                        shell().open_checked(&this, paths, refused);
                        gdk::DragAction::COPY
                    }
                    Err(e) => {
                        dialogs::error(this.win.upcast_ref(), "Cannot open the dropped files", &e);
                        gdk::DragAction::empty()
                    }
                };
                drop.finish(action);
            });
            true
        });
        target
    }

    pub fn find_bar(&self) -> &FindBar {
        &self.find
    }

    pub fn tabs(&self) -> Vec<Rc<Tab>> {
        self.tabs.borrow().clone()
    }

    pub fn active_tab(&self) -> Option<Rc<Tab>> {
        self.active.borrow().clone()
    }

    pub fn active_index(&self) -> usize {
        let active = self.active.borrow();
        let tabs = self.tabs.borrow();
        active
            .as_ref()
            .and_then(|a| tabs.iter().position(|t| Rc::ptr_eq(t, a)))
            .unwrap_or(0)
    }

    pub fn has_tab(&self, tab: &Rc<Tab>) -> bool {
        self.tabs.borrow().iter().any(|t| Rc::ptr_eq(t, tab))
    }

    /// A new empty Untitled tab, appended and activated.
    pub fn new_untitled_tab(self: &Rc<Self>) -> Rc<Tab> {
        let tab = Tab::new(lmte_session::new_tab_id());
        self.add_tab(&tab, None);
        self.activate_tab(&tab);
        tab
    }

    /// The tab a file opens into: the active tab when it is blank, else a new one.
    pub fn tab_for_open(self: &Rc<Self>) -> Rc<Tab> {
        match self.active_tab() {
            Some(t) if t.is_blank() => t,
            _ => {
                let tab = Tab::new(lmte_session::new_tab_id());
                self.add_tab(&tab, None);
                tab
            }
        }
    }

    /// Adds `tab` at `index` (end when `None`) and wires its signals.
    pub fn add_tab(self: &Rc<Self>, tab: &Rc<Tab>, index: Option<usize>) {
        *tab.window.borrow_mut() = Rc::downgrade(self);
        {
            let mut tabs = self.tabs.borrow_mut();
            let index = index.unwrap_or(tabs.len()).min(tabs.len());
            let before = index.checked_sub(1).map(|i| tabs[i].item.clone());
            self.strip
                .tab_box
                .insert_child_after(&tab.item, before.as_ref());
            tabs.insert(index, tab.clone());
        }
        self.pages.add_child(&tab.page);
        self.wire_tab(tab);
        if tab.is_loaded() {
            self.view_built(tab);
        }
    }

    /// `tab`'s view exists (built with the tab, or when a restored tab was
    /// first shown): connect to it and apply the settings.
    pub fn view_built(self: &Rc<Self>, tab: &Rc<Tab>) {
        self.wire_view(tab);
        shell().configure_view(tab);
    }

    fn wire_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        // Switch on press (the sequence is not claimed, so a drag can follow).
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        click.connect_pressed(move |_, _, _, _| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                this.tab_clicked(&tab);
            }
        });
        tab.main.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        keys.connect_key_pressed(move |_, key, _, _| {
            let activate = matches!(
                key,
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space | gdk::Key::KP_Space
            );
            if activate && let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                this.tab_clicked(&tab);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        tab.main.add_controller(keys);
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        tab.close_button.connect_clicked(move |_| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                this.close_tab(tab);
            }
        });
        let middle = gtk::GestureClick::new();
        middle.set_button(gdk::BUTTON_MIDDLE);
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        middle.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                this.close_tab(tab);
            }
        });
        tab.item.add_controller(middle);

        // Reorder by dragging within the strip.
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::MOVE);
        let t = Rc::downgrade(tab);
        source.connect_prepare(move |_, _, _| t.upgrade().map(|t| t.drag_content()));
        let t = Rc::downgrade(tab);
        source.connect_drag_begin(move |s, _| {
            if let Some(tab) = t.upgrade() {
                s.set_icon(Some(&gtk::WidgetPaintable::new(Some(&tab.item))), 0, 0);
            }
        });
        tab.item.add_controller(source);
        let target = gtk::DropTarget::new(gtk::Box::static_type(), gdk::DragAction::MOVE);
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        target.connect_drop(move |_, value, x, _| {
            let (Some(this), Some(onto), Ok(item)) =
                (w.upgrade(), t.upgrade(), value.get::<gtk::Box>())
            else {
                return false;
            };
            let after = x > f64::from(onto.item.width()) / 2.0;
            this.move_tab_item(&item, &onto, after)
        });
        tab.item.add_controller(target);
    }

    /// The buffer's and view's signals, file drops on the text and
    /// Ctrl+scroll zoom.
    fn wire_view(self: &Rc<Self>, tab: &Rc<Tab>) {
        let buf = tab.buffer();
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        buf.connect_changed(move |_| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                tab.edits.set(tab.edits.get().wrapping_add(1));
                shell().tab_changed(&tab);
                if this.is_active(&tab) {
                    this.queue_status(Refresh::Status);
                }
            }
        });
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        buf.connect_modified_changed(move |_| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                tab.refresh_title();
                shell().tab_modified_changed(&tab);
                if this.is_active(&tab) {
                    this.update_title();
                }
            }
        });
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        buf.connect_cursor_position_notify(move |_| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade())
                && this.is_active(&tab)
            {
                this.queue_status(Refresh::Caret);
            }
        });
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        tab.view().connect_mode_changed(move |_| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                tab.mode_changed();
                if this.is_active(&tab) {
                    this.update_status();
                    this.update_actions();
                }
            }
        });
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        tab.view().connect_caret_link(move |_, hover| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                *tab.caret_link.borrow_mut() = hover;
                if this.is_active(&tab) {
                    this.update_link();
                }
            }
        });
        let (w, t) = (Rc::downgrade(self), Rc::downgrade(tab));
        tab.view().connect_link_activated(move |_, target| {
            if let (Some(this), Some(tab)) = (w.upgrade(), t.upgrade()) {
                shell().activate_link(&this, &tab, target);
            }
        });

        // Files dropped on the text open too (GtkTextView's own text drop
        // target may still take drops that also offer plain text).
        tab.view().add_controller(self.file_drop_target());

        // Ctrl+scroll zooms the tab, one 10 % step per wheel notch (smooth
        // touchpad deltas are added up first).
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        let pending = std::cell::Cell::new(0.0_f64);
        scroll.connect_scroll(move |c, _, dy| {
            if !c
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
            {
                pending.set(0.0);
                return glib::Propagation::Proceed;
            }
            let (steps, rest) = text::zoom_scroll_steps(pending.get() + dy);
            pending.set(rest);
            if let Some(this) = w.upgrade() {
                for _ in 0..steps.unsigned_abs() {
                    this.zoom(if steps < 0 {
                        text::Zoom::In
                    } else {
                        text::Zoom::Out
                    });
                }
            }
            glib::Propagation::Stop
        });
        tab.scroller().add_controller(scroll);
    }

    pub fn is_active(&self, tab: &Rc<Tab>) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|a| Rc::ptr_eq(a, tab))
    }

    /// A press on the tab in the strip: shows it, with the caret in its
    /// text. (GtkStack would give the focus back to the widget that had it
    /// before the Settings page, which can be another tab's hidden text.)
    pub fn tab_clicked(self: &Rc<Self>, tab: &Rc<Tab>) {
        self.activate_tab(tab);
        tab.focus_text();
    }

    pub fn activate_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        if !self.has_tab(tab) {
            return;
        }
        let old = self.active.replace(Some(tab.clone()));
        if let Some(old) = &old
            && !Rc::ptr_eq(old, tab)
        {
            old.item.remove_css_class("active");
            old.main
                .update_state(&[gtk::accessible::State::Selected(Some(false))]);
            if let Some(ctx) = old.existing_search_context() {
                ctx.set_highlight(false);
            }
        }
        tab.item.add_css_class("active");
        tab.main
            .update_state(&[gtk::accessible::State::Selected(Some(true))]);
        self.pages.set_visible_child(&tab.page);
        self.content.set_visible_child_name("editor");
        // After layout too: a tab added this frame has no position yet.
        self.strip.reveal(&tab.item);
        if tab.is_pending() && !self.defer_load.get() {
            let previous = old.filter(|o| !Rc::ptr_eq(o, tab));
            self.show_pending(tab, previous);
        }
        self.tab_shown(tab);
    }

    /// Session restore: shows `tab` as the active tab now and reads its text
    /// right after the window's first frame, as a file named on the command
    /// line is opened. Reading, parsing and laying out a restored 100 KB tab
    /// before the first frame took about 110 ms of start-up (ten-tab session:
    /// 218 ms to the first frame against about 105 ms for an empty window).
    /// A tab with a very long line asks then.
    pub fn activate_restored(self: &Rc<Self>, tab: &Rc<Tab>) {
        self.defer_load.set(true);
        self.activate_tab(tab);
        self.defer_load.set(false);
        if !tab.is_pending() {
            return;
        }
        let (w, t) = (Rc::downgrade(self), tab.clone());
        after_first_frame(&self.win, move || {
            let Some(w) = w.upgrade() else { return };
            if !w.has_tab(&t) || !w.is_active(&t) || !t.is_pending() || t.asking.get() {
                return;
            }
            w.show_pending(&t, None);
            w.tab_shown(&t);
            t.focus_text();
            crate::trace::event("restored-active");
        });
    }

    /// The find highlight, title, status bar and actions for the shown tab.
    fn tab_shown(&self, tab: &Rc<Tab>) {
        if self.find.is_open() && tab.is_loaded() {
            let ctx = tab.search_context(&self.find.settings);
            ctx.set_highlight(true);
            self.find.set_editable(tab.is_editable());
            self.find.set_count(tab, None);
        }
        self.update_title();
        self.update_status();
        self.update_actions();
    }

    /// A restored tab shown for the first time gets its text now (owner
    /// decision, 2026-12-18); one with a very long line asks first, and one
    /// whose text cannot be read closes with the reason.
    fn show_pending(self: &Rc<Self>, tab: &Rc<Tab>, previous: Option<Rc<Tab>>) {
        match tab.prepare_shown() {
            Prepared::Ready => {
                tab.view();
            }
            Prepared::LongLine(chars) => self.ask_long_line(tab, chars, previous),
            Prepared::Gone(why) => self.drop_unreadable(tab, why),
        }
    }

    /// "Open “name”?" for a restored tab with a very long line: Open anyway
    /// shows it, Cancel goes back to the tab shown before (the tab stays
    /// as restored and asks again next time).
    fn ask_long_line(self: &Rc<Self>, tab: &Rc<Tab>, chars: usize, previous: Option<Rc<Tab>>) {
        if tab.asking.replace(true) {
            return;
        }
        let (w, t) = (self.clone(), tab.clone());
        glib::spawn_future_local(async move {
            let (message, detail) = text::long_line_prompt(&t.title(), chars);
            let open = dialogs::choose(
                w.win.upcast_ref(),
                &message,
                &detail,
                &text::LONG_LINE_BUTTONS,
                0,
                1,
            )
            .await
                == 1;
            t.asking.set(false);
            // Saved (which loads it) or closed meanwhile.
            if !t.is_pending() || !w.has_tab(&t) {
                return;
            }
            if open {
                t.view();
                if w.is_active(&t) {
                    w.tab_shown(&t);
                    t.focus_text();
                }
            } else {
                t.forget_read();
                if w.is_active(&t) {
                    w.step_away_from(&t, previous);
                }
            }
        });
    }

    /// Shows a tab other than `tab`, which was not opened: the one shown
    /// before, else another tab that shows its text, else a new Untitled
    /// tab (never a tab that would ask again).
    fn step_away_from(self: &Rc<Self>, tab: &Rc<Tab>, previous: Option<Rc<Tab>>) {
        let shown = |t: &Rc<Tab>| t.is_loaded() && !Rc::ptr_eq(t, tab);
        let next = previous
            .filter(|p| self.has_tab(p) && shown(p))
            .or_else(|| self.tabs().into_iter().find(|t| shown(t)));
        let next = match next {
            Some(t) => {
                self.activate_tab(&t);
                t
            }
            None => {
                let t = self.new_untitled_tab();
                shell().write_session();
                t
            }
        };
        next.focus_text();
    }

    /// A restored tab whose text cannot be read any more closes, saying why
    /// (when it is shown, and when it would be saved).
    pub fn drop_unreadable(self: &Rc<Self>, tab: &Rc<Tab>, why: String) {
        let (w, t) = (self.clone(), tab.clone());
        // After the activation that found it.
        glib::idle_add_local_once(move || {
            if !w.has_tab(&t) || t.unreadable().is_none() {
                return;
            }
            dialogs::error(
                w.win.upcast_ref(),
                &format!("Cannot open “{}”", t.title()),
                &why,
            );
            // Its draft, if there is one, could not be read: it stays.
            t.draft_written.set(false);
            shell().forget_tab(&t);
            w.remove_tab(&t);
            if w.tabs.borrow().is_empty() {
                w.new_untitled_tab();
            }
            if let Some(t) = w.active_tab() {
                t.focus_text();
            }
            shell().write_session();
        });
    }

    /// Moves the tab whose strip item is `item` next to `onto`.
    fn move_tab_item(self: &Rc<Self>, item: &gtk::Box, onto: &Rc<Tab>, after: bool) -> bool {
        let moved = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(from) = tabs.iter().position(|t| &t.item == item) else {
                return false;
            };
            if Rc::ptr_eq(&tabs[from], onto) {
                return false;
            }
            let tab = tabs.remove(from);
            let at = tabs
                .iter()
                .position(|t| Rc::ptr_eq(t, onto))
                .unwrap_or(tabs.len());
            let at = if after { at + 1 } else { at };
            tabs.insert(at, tab.clone());
            let before = at.checked_sub(1).map(|i| tabs[i].item.clone());
            self.strip
                .tab_box
                .reorder_child_after(&tab.item, before.as_ref());
            tab
        };
        self.tab_clicked(&moved);
        shell().write_session();
        true
    }

    /// Removes `tab` without asking (its changes were handled).
    pub fn remove_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        let index = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(index) = tabs.iter().position(|t| Rc::ptr_eq(t, tab)) else {
                return;
            };
            tabs.remove(index);
            index
        };
        tab.cancel_timers();
        self.strip.tab_box.remove(&tab.item);
        self.pages.remove(&tab.page);
        if self.is_active(tab) {
            self.active.replace(None);
            let next = {
                let tabs = self.tabs.borrow();
                tabs.get(index.min(tabs.len().saturating_sub(1))).cloned()
            };
            if let Some(next) = next {
                self.activate_tab(&next);
            }
        }
    }

    /// Close tab: asks Save / Don't save / Cancel for unsaved changes.
    pub fn close_tab(self: &Rc<Self>, tab: Rc<Tab>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            if tab.is_modified() {
                let choice = dialogs::choose(
                    this.win.upcast_ref(),
                    &text::unsaved_tab_prompt(&tab.title()),
                    "Your changes will be lost if you don't save them.",
                    &["Save", "Don't save", "Cancel"],
                    2,
                    0,
                )
                .await;
                match choice {
                    0 => {
                        // Text typed while the file was written is not in
                        // it: the tab stays.
                        if !files::save(&this, &tab).await || tab.is_modified() {
                            return;
                        }
                    }
                    1 => {}
                    _ => return,
                }
            }
            if !this.has_tab(&tab) {
                return;
            }
            shell().forget_tab(&tab);
            this.remove_tab(&tab);
            if this.tabs.borrow().is_empty() {
                shell().close_empty_window(&this);
            } else {
                shell().write_session();
                if let Some(t) = this.active_tab() {
                    t.focus_text();
                }
            }
        });
    }

    /// Shows `message` above the text of every tab, or hides it (`None`).
    pub fn set_alert(&self, message: Option<&str>) {
        let mut alert = self.alert.borrow_mut();
        let Some(message) = message else {
            if let Some((bar, _)) = alert.as_ref() {
                bar.set_visible(false);
            }
            return;
        };
        let (bar, label) = alert.get_or_insert_with(|| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .hexpand(true)
                .build();
            let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            bar.add_css_class("lmte-notice");
            bar.set_accessible_role(gtk::AccessibleRole::Alert);
            bar.append(&label);
            if let Some(root) = self.win.child().and_downcast::<gtk::Box>() {
                root.insert_child_after(&bar, Some(&self.menu_row));
            }
            (bar, label)
        });
        label.set_text(message);
        bar.set_visible(true);
    }

    pub fn update_title(&self) {
        match self.active_tab() {
            Some(t) => self
                .win
                .set_title(Some(&text::window_title(&t.title(), t.is_modified()))),
            None => self.win.set_title(Some(text::APP_NAME)),
        }
    }

    fn update_caret(&self) {
        #[cfg(debug_assertions)]
        self.status_refreshes.set(self.status_refreshes.get() + 1);
        let Some(tab) = self.active_tab() else { return };
        let Some(view) = tab.loaded_view() else {
            self.status.ln_col.set_text("");
            return;
        };
        let buf = view.source_buffer();
        let iter = buf.iter_at_mark(&buf.get_insert());
        self.status
            .ln_col
            .set_text(&text::ln_col_label(iter.line(), iter.line_offset()));
    }

    fn update_link(&self) {
        let link = self
            .active_tab()
            .and_then(|t| t.caret_link.borrow().clone())
            .unwrap_or_default();
        self.status.link.set_text(&link);
        self.status
            .link
            .set_opacity(if link.is_empty() { 0.0 } else { 1.0 });
        self.status
            .link
            .set_tooltip_text(Some(&link).filter(|l| !l.is_empty()).map(|l| l.as_str()));
    }

    /// Refreshes the status bar once before the next frame, however many
    /// edits and caret moves come first: Replace All and its undo make
    /// thousands of each in one dispatch.
    fn queue_status(self: &Rc<Self>, what: Refresh) {
        let queued = self.status_queued.get();
        self.status_queued.set(queued.max(Some(what)));
        if queued.is_some() {
            return;
        }
        let w = Rc::downgrade(self);
        glib::idle_add_local_full(STATUS_PRIORITY, move || {
            if let Some(this) = w.upgrade() {
                crate::bench::status_refresh(|| match this.status_queued.take() {
                    Some(Refresh::Status) => this.update_status(),
                    Some(Refresh::Caret) => this.update_caret(),
                    None => {}
                });
            }
            glib::ControlFlow::Break
        });
    }

    /// Self-test: a status-bar refresh has not run yet.
    #[cfg(debug_assertions)]
    pub fn status_is_queued(&self) -> bool {
        self.status_queued.get().is_some()
    }

    /// Self-test: status-bar refreshes so far (every one sets Ln and Col).
    #[cfg(debug_assertions)]
    pub fn status_refreshes(&self) -> u32 {
        self.status_refreshes.get()
    }

    pub fn update_status(&self) {
        let Some(tab) = self.active_tab() else { return };
        self.update_caret();
        self.update_link();
        // A restored tab waiting for its long-line answer has no text yet.
        let Some(view) = tab.loaded_view().cloned() else {
            for l in [&self.status.chars, &self.status.eol, &self.status.encoding] {
                l.set_text("");
            }
            self.status.toggle.set_sensitive(false);
            return;
        };
        let buf = view.source_buffer();
        self.status.chars.set_text(&text::char_count_label(
            u64::try_from(buf.char_count()).unwrap_or(0),
        ));
        self.status.zoom.set_text(&text::zoom_label(tab.zoom.get()));
        self.status
            .eol
            .set_text(text::line_ending_label(tab.line_endings.get()));
        self.status.encoding.set_text(tab.encoding.get().label());
        let formatting = shell().settings().formatting;
        self.status.toggle.set_visible(formatting);
        self.status.toggle_sep.set_visible(formatting);
        let (label, tip) = match (view.mode(), view.forced()) {
            (mode, Some(reason)) => (mode_label(mode), reason.describe().to_owned()),
            (mode, None) => (
                mode_label(mode),
                "Switch between Formatted and Syntax view".to_owned(),
            ),
        };
        self.status.toggle.set_label(label);
        self.status.toggle.set_tooltip_text(Some(&tip));
        self.status.toggle.set_sensitive(view.forced().is_none());
        self.status
            .toggle
            .update_property(&[gtk::accessible::Property::Description(&tip)]);
    }

    /// Enables what applies to the active tab and the current view.
    pub fn update_actions(&self) {
        let settings = shell().settings().clone();
        let tab = self.active_tab();
        let view = tab.as_ref().and_then(|t| t.loaded_view().cloned());
        let editable = view.is_some() && tab.as_ref().is_some_and(|t| t.is_editable());
        let in_editor = self.content.visible_child_name().as_deref() == Some("editor");
        let formatted = settings.formatting
            && editable
            && in_editor
            && view.is_some_and(|v| v.mode() == ViewMode::Formatted);
        for &(name, cmd) in shortcuts::WINDOW_COMMANDS {
            let enabled = if cmd.is_formatting() {
                formatted
            } else {
                match cmd {
                    Cmd::Save | Cmd::SaveAs => editable,
                    Cmd::TimeDate => editable && in_editor,
                    _ => true,
                }
            };
            if let Some(a) = self
                .win
                .lookup_action(name)
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
            {
                a.set_enabled(enabled);
            }
        }
        self.heading_button.set_sensitive(formatted);
        self.list_button.set_sensitive(formatted);
        self.format_box.set_visible(settings.formatting);
        self.status.root.set_visible(settings.status_bar);
        self.find.set_editable(editable);
    }

    /// The Settings page, built and added to the window on first use. Its
    /// Back button (and Escape) runs `win.settings`, which hides it.
    fn settings_page(&self) -> Rc<SettingsPage> {
        if let Some(p) = self.settings_page.borrow().as_ref() {
            return p.clone();
        }
        let page = SettingsPage::new();
        page.back.set_action_name(Some("win.settings"));
        self.content.add_named(&page.root, Some("settings"));
        *self.settings_page.borrow_mut() = Some(page.clone());
        page
    }

    pub fn show_settings(&self, show: bool) {
        if show {
            let page = self.settings_page();
            page.sync(&shell().settings());
            self.content.set_visible_child_name("settings");
            page.focus_first();
        } else {
            self.content.set_visible_child_name("editor");
            if let Some(t) = self.active_tab() {
                t.focus_text();
            }
        }
        self.update_actions();
    }

    pub fn sync_settings_page(&self) {
        if self.content.visible_child_name().as_deref() == Some("settings") {
            self.settings_page().sync(&shell().settings());
        }
    }

    /// Self-test: the Settings page is showing.
    #[cfg(debug_assertions)]
    pub fn settings_shown(&self) -> bool {
        self.content.visible_child_name().as_deref() == Some("settings")
    }

    /// Self-test: the theme dropdown on the Settings page.
    #[cfg(debug_assertions)]
    pub fn automation_select_theme(&self, theme: lmte_session::Theme) {
        let page = self.settings_page();
        page.sync(&shell().settings());
        page.automation_select_theme(theme);
    }

    /// Self-test: the tab strip's scroll state and whether the active tab
    /// is entirely in view.
    #[cfg(debug_assertions)]
    pub fn automation_tabstrip(&self) -> String {
        let adj = self.strip.hadjustment();
        let active_visible = self
            .active_tab()
            .is_some_and(|t| self.strip.is_fully_visible(&t.item));
        format!(
            "tabs={} active={} active_visible={} arrows={} left_sensitive={} right_sensitive={} value={:.0} page={:.0} upper={:.0}",
            self.tabs.borrow().len(),
            self.active_index(),
            active_visible,
            self.strip.left.is_visible(),
            self.strip.left.is_sensitive(),
            self.strip.right.is_sensitive(),
            adj.value(),
            adj.page_size(),
            adj.upper(),
        )
    }

    /// Self-test: whether the Heading or List popover and the menu bar's
    /// menus are built; `open` pops the dropdown up first.
    #[cfg(debug_assertions)]
    pub fn automation_menus(&self, which: &str, open: bool) -> Result<String, String> {
        let b = match which {
            "heading" => &self.heading_button,
            "list" => &self.list_button,
            other => return Err(format!("no dropdown {other:?}")),
        };
        if open {
            b.popup();
        }
        let bar_items = self
            .menu_row
            .start_widget()
            .and_downcast::<gtk::PopoverMenuBar>()
            .and_then(|bar| bar.menu_model())
            .map(|m| {
                (0..m.n_items())
                    .filter_map(|i| m.item_link(i, gio::MENU_LINK_SUBMENU))
                    .map(|sub| sub.n_items())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // Item widgets GTK built for the menu bar's menus (with labels).
        fn labels(w: &gtk::Widget, out: &mut usize) {
            if w.type_().name() == "GtkModelButton" {
                *out += 1;
            }
            let mut c = w.first_child();
            while let Some(child) = c {
                labels(&child, out);
                c = child.next_sibling();
            }
        }
        let mut bar_buttons = 0;
        if let Some(bar) = self.menu_row.start_widget() {
            labels(&bar, &mut bar_buttons);
        }
        let state = format!(
            "{which}: model={} popover={} shown={} menubar_items={bar_items:?} menubar_buttons={bar_buttons}",
            b.menu_model().is_some(),
            b.popover().is_some(),
            b.popover().is_some_and(|p| p.is_visible())
        );
        if open {
            b.popdown();
        }
        Ok(state)
    }

    /// Self-test: the tab strip's arrows and wheel.
    #[cfg(debug_assertions)]
    pub fn automation_tabstrip_step(&self, forward: bool) {
        self.strip.step(forward);
    }

    /// Self-test: what the status bar shows, one `key=value` per item.
    #[cfg(debug_assertions)]
    pub fn automation_status(&self) -> String {
        let s = &self.status;
        format!(
            "visible={} lncol={:?} chars={:?} link={:?} toggle={:?} toggle_visible={} toggle_sensitive={} zoom={:?} eol={:?} encoding={:?} title={:?}",
            s.root.is_visible(),
            s.ln_col.text(),
            s.chars.text(),
            s.link.text(),
            s.toggle.label().unwrap_or_default(),
            s.toggle.is_visible(),
            s.toggle.is_sensitive(),
            s.zoom.text(),
            s.eol.text(),
            s.encoding.text(),
            self.win.title().unwrap_or_default(),
        )
    }

    fn run(self: &Rc<Self>, cmd: Cmd, param: Option<&glib::Variant>) {
        match cmd {
            Cmd::NewTab => {
                let tab = self.new_untitled_tab();
                tab.focus_text();
                shell().write_session();
            }
            Cmd::Open => files::open_dialog(self),
            Cmd::Save => {
                if let Some(tab) = self.active_tab() {
                    let this = self.clone();
                    glib::spawn_future_local(async move {
                        files::save(&this, &tab).await;
                    });
                }
            }
            Cmd::SaveAs => {
                if let Some(tab) = self.active_tab() {
                    let this = self.clone();
                    glib::spawn_future_local(async move {
                        files::save_as(&this, &tab).await;
                    });
                }
            }
            Cmd::SaveAll => {
                let tabs: Vec<Rc<Tab>> = self
                    .tabs()
                    .into_iter()
                    .filter(|t| t.is_modified() && t.is_editable())
                    .collect();
                let this = self.clone();
                glib::spawn_future_local(async move {
                    files::save_tabs(&this, &tabs).await;
                });
            }
            Cmd::CloseTab => {
                if let Some(tab) = self.active_tab() {
                    self.close_tab(tab);
                }
            }
            Cmd::CloseWindow => shell().request_close_window(self),
            Cmd::Undo => self.undo_redo("text.undo"),
            Cmd::Redo => self.undo_redo("text.redo"),
            Cmd::Cut => self.forward("clipboard.cut"),
            Cmd::Copy => self.forward("clipboard.copy"),
            Cmd::Paste => self.forward("clipboard.paste"),
            Cmd::SelectAll => self.forward("selection.select-all"),
            Cmd::Find => self.show_find(false),
            Cmd::Replace => self.show_find(true),
            Cmd::FindNext => self.find_or_open(true),
            Cmd::FindPrevious => self.find_or_open(false),
            Cmd::FindClose => self.hide_find(),
            Cmd::GotoLine => self.goto_line(),
            Cmd::TimeDate => self.insert_time_date(),
            Cmd::ZoomIn => self.zoom(text::Zoom::In),
            Cmd::ZoomOut => self.zoom(text::Zoom::Out),
            Cmd::ZoomReset => self.zoom(text::Zoom::Reset),
            Cmd::Heading => {
                let level = param.and_then(|p| p.get::<i32>()).unwrap_or(0).clamp(0, 6) as u8;
                self.format_edit(|t, s| lmte_edit::set_heading(t, s, level));
            }
            Cmd::List => {
                let kind = match param.and_then(|p| p.get::<String>()).as_deref() {
                    Some(shortcuts::LIST_NUMBERED) => ListKind::Numbered,
                    _ => ListKind::Bulleted,
                };
                self.format_edit(|t, s| lmte_edit::toggle_list(t, s, kind));
            }
            Cmd::Bold => self.format_edit(|t, s| lmte_edit::toggle_inline(t, s, InlineStyle::Bold)),
            Cmd::Italic => {
                self.format_edit(|t, s| lmte_edit::toggle_inline(t, s, InlineStyle::Italic))
            }
            Cmd::Strikethrough => {
                self.format_edit(|t, s| lmte_edit::toggle_inline(t, s, InlineStyle::Strikethrough))
            }
            Cmd::ClearFormatting => self.format_edit(lmte_edit::clear_formatting),
            Cmd::Link => self.link_dialog(),
            Cmd::Table => self.table_dialog(),
            Cmd::NextTab | Cmd::PreviousTab => {
                let next = {
                    let tabs = self.tabs.borrow();
                    let i = text::cycle(self.active_index(), tabs.len(), cmd == Cmd::NextTab);
                    tabs.get(i).cloned()
                };
                if let Some(t) = next {
                    self.activate_tab(&t);
                    t.focus_text();
                }
            }
            Cmd::NextRegion => self.cycle_region(true),
            Cmd::PreviousRegion => self.cycle_region(false),
            Cmd::ActivateAtCaret => {
                // From the text only: Ctrl+Enter in the find bar or on the
                // Settings page must not open the link at a caret the user
                // is not looking at.
                if let Some(t) = self.active_tab()
                    && self.text_has_focus(&t)
                    && let Some(v) = t.loaded_view()
                {
                    v.activate_at_caret();
                }
            }
            Cmd::Settings => {
                let showing = self.content.visible_child_name().as_deref() == Some("settings");
                self.show_settings(!showing);
            }
        }
    }

    /// Whether keyboard focus is in `tab`'s text view.
    fn text_has_focus(&self, tab: &Tab) -> bool {
        let Some(view) = tab.loaded_view() else {
            return false;
        };
        gtk::prelude::GtkWindowExt::focus(&self.win)
            .is_some_and(|f| f == *view.upcast_ref::<gtk::Widget>() || f.is_ancestor(view))
    }

    /// The active tab, when it shows its text (not a restored tab waiting
    /// for its long-line answer).
    fn active_loaded(&self) -> Option<Rc<Tab>> {
        self.active_tab().filter(|t| t.is_loaded())
    }

    /// Clipboard, undo and select-all go to the focused widget (the find
    /// entry, a settings field) and fall back to the text, but never to a
    /// text hidden behind the Settings page.
    fn forward(&self, action: &str) {
        if let Some(focus) = gtk::prelude::GtkWindowExt::focus(&self.win)
            && focus.activate_action(action, None).is_ok()
        {
            return;
        }
        if self.content.visible_child_name().as_deref() != Some("editor") {
            return;
        }
        if let Some(t) = self.active_loaded() {
            let _ = t.view().activate_action(action, None);
        }
    }

    fn format_edit(&self, edit: impl FnOnce(&str, lmte_edit::Selection) -> lmte_edit::EditResult) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if !tab.is_editable()
            || tab.view().mode() != ViewMode::Formatted
            || !shell().settings().formatting
        {
            return;
        }
        let text = tab.view().text();
        let result = edit(&text, editing::selection(tab.view()));
        editing::apply(tab.view(), &result);
        tab.view().grab_focus();
    }

    fn link_dialog(&self) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if !tab.is_editable() || tab.view().mode() != ViewMode::Formatted {
            return;
        }
        let text = tab.view().text();
        let sel = editing::selection(tab.view());
        let (existing, label, url) = if sel.is_empty() {
            match lmte_edit::link_at(&text, sel.head) {
                Some((range, label, url)) => (Some(range), label, url),
                None => (None, String::new(), String::new()),
            }
        } else {
            let selected = editing::selected_text(tab.view());
            if text::looks_like_url(&selected) {
                (None, String::new(), selected.trim().to_owned())
            } else {
                (None, selected, String::new())
            }
        };
        let doc_dir = tab.path().as_deref().and_then(crate::tab::document_dir);
        let edits = tab.edits.get();
        let t = Rc::downgrade(&tab);
        dialogs::link(
            self.win.upcast_ref(),
            &label,
            &url,
            existing.is_some(),
            doc_dir,
            move |label, url| {
                let Some(tab) = t.upgrade() else { return };
                if tab.edits.get() != edits {
                    return;
                }
                let text = tab.view().text();
                let r = lmte_edit::insert_link(&text, sel, &label, &url, existing.clone());
                editing::apply(tab.view(), &r);
                tab.view().grab_focus();
            },
        );
    }

    fn table_dialog(&self) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if !tab.is_editable() || tab.view().mode() != ViewMode::Formatted {
            return;
        }
        let edits = tab.edits.get();
        let t = Rc::downgrade(&tab);
        dialogs::table(self.win.upcast_ref(), move |rows, cols| {
            let Some(tab) = t.upgrade() else { return };
            if tab.edits.get() != edits {
                return;
            }
            let text = tab.view().text();
            let caret = editing::selection(tab.view()).head;
            let eol = tab.line_endings.get().insert.as_str();
            let r = lmte_edit::insert_table(&text, caret, rows, cols, eol);
            editing::apply(tab.view(), &r);
            tab.view().grab_focus();
        });
    }

    fn goto_line(&self) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        self.leave_settings();
        let buf = tab.buffer();
        let current = buf.iter_at_mark(&buf.get_insert()).line() + 1;
        let max = buf.line_count();
        let t = Rc::downgrade(&tab);
        dialogs::goto_line(
            self.win.upcast_ref(),
            u32::try_from(current).unwrap_or(1),
            u32::try_from(max).unwrap_or(1),
            move |line| {
                let Some(tab) = t.upgrade() else { return };
                let buf = tab.buffer();
                let line = i32::try_from(line.saturating_sub(1)).unwrap_or(0);
                if let Some(iter) = buf.iter_at_line(line) {
                    buf.place_cursor(&iter);
                    tab.view()
                        .scroll_to_mark(&buf.get_insert(), 0.0, true, 0.0, 0.3);
                }
                tab.view().grab_focus();
            },
        );
    }

    fn insert_time_date(&self) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if !tab.is_editable() {
            return;
        }
        let Some(stamp) = glib::DateTime::now_local()
            .ok()
            .and_then(|d| d.format("%X %x").ok())
        else {
            return;
        };
        let buf = tab.buffer();
        buf.begin_user_action();
        buf.delete_selection(true, true);
        buf.insert_at_cursor(&stamp);
        buf.end_user_action();
        tab.view().scroll_mark_onscreen(&buf.get_insert());
        tab.view().grab_focus();
    }

    pub fn zoom(&self, step: text::Zoom) {
        let Some(tab) = self.active_tab() else { return };
        let z = text::zoom_step(tab.zoom.get(), step);
        if z != tab.zoom.get() {
            tab.zoom.set(z);
            shell().configure_view(&tab);
        }
        self.update_status();
    }

    /// Before a command that acts on the text: shows it, when the Settings
    /// page covers it.
    fn leave_settings(&self) {
        if self.content.visible_child_name().as_deref() != Some("editor") {
            self.show_settings(false);
        }
    }

    fn show_find(&self, replace: bool) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        self.leave_settings();
        // Ctrl+H (or Ctrl+F) pressed in the bar keeps what was typed there.
        let typing = self.find.is_open()
            && gtk::prelude::GtkWindowExt::focus(&self.win)
                .is_some_and(|f| f.is_ancestor(&self.find.root));
        let selected = (!typing).then(|| editing::selected_text(tab.view()));
        self.find.open(replace, selected.as_deref());
        self.find.set_editable(tab.is_editable());
        tab.search_context(&self.find.settings).set_highlight(true);
        self.find.set_count(&tab, None);
    }

    /// Benchmarks and self-test: opens Find and Replace filled in.
    pub fn open_replace(&self, find: &str, with: &str) {
        self.show_find(true);
        self.find.open(true, Some(find));
        self.find.replace_entry.set_text(with);
    }

    pub fn hide_find(&self) {
        self.find.close();
        for t in self.tabs.borrow().iter() {
            t.drop_search_context();
        }
        if let Some(t) = self.active_tab() {
            t.focus_text();
        }
    }

    fn find_or_open(&self, forward: bool) {
        if self.find.find_entry.text().is_empty() {
            self.show_find(false);
        } else {
            self.leave_settings();
            self.find(forward);
        }
    }

    pub fn find_refresh_count(&self) {
        if let Some(tab) = self.active_loaded() {
            self.find.set_count(&tab, None);
        }
    }

    /// Selects the next (or previous) match from the caret and scrolls to it.
    pub fn find(&self, forward: bool) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if self.find.find_entry.text().is_empty() {
            return;
        }
        self.find.sync_text();
        let ctx = tab.search_context(&self.find.settings);
        let buf = tab.buffer();
        let (sel_start, sel_end) = buf.selection_bounds().unwrap_or_else(|| {
            let i = buf.iter_at_mark(&buf.get_insert());
            (i, i)
        });
        let found = if forward {
            ctx.forward(&sel_end)
        } else {
            ctx.backward(&sel_start)
        };
        if let Some((s, e, _wrapped)) = found {
            buf.select_range(&s, &e);
            tab.view()
                .scroll_to_mark(&buf.get_insert(), 0.1, false, 0.0, 0.0);
            let pos = ctx.occurrence_position(&s, &e);
            self.find.set_count(&tab, Some(pos));
        } else {
            self.find.set_count(&tab, None);
        }
    }

    pub fn replace_one(&self) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if !tab.is_editable() || self.find.find_entry.text().is_empty() {
            return;
        }
        self.find.sync_text();
        let ctx = tab.search_context(&self.find.settings);
        let buf = tab.buffer();
        // -1 while GtkSourceView still scans the text before the selection;
        // `replace` itself checks that the selection is a match.
        if let Some((mut s, mut e)) = buf.selection_bounds()
            && ctx.occurrence_position(&s, &e) != 0
        {
            let replacement = self.find.replace_entry.text();
            let _ = ctx.replace(&mut s, &mut e, &replacement);
        }
        self.find(true);
    }

    /// Starts the count of the matches over when it has not finished: the
    /// undo of a large Replace All leaves GtkSourceView one small region to
    /// scan per match, which it scans in one go, in time that grows with the
    /// square of their number (4-9 s for 4,945 matches in 1 MB). A new
    /// context scans the whole text, 100 lines at a time.
    fn restart_uncounted(&self, tab: &Rc<Tab>) {
        if let Some(ctx) = tab.existing_search_context()
            && ctx.occurrences_count() < 0
        {
            let highlight = ctx.is_highlight();
            tab.drop_search_context();
            tab.search_context(&self.find.settings)
                .set_highlight(highlight);
        }
    }

    /// Undo and redo; many edits at once restart the match count.
    fn undo_redo(&self, action: &str) {
        let tab = self.active_loaded();
        let before = tab.as_ref().map_or(0, |t| t.edits.get());
        self.forward(action);
        if let Some(t) = tab
            && t.edits.get().wrapping_sub(before) > MANY_EDITS
        {
            self.restart_uncounted(&t);
        }
    }

    pub fn replace_all(&self) {
        let Some(tab) = self.active_loaded() else {
            return;
        };
        if !tab.is_editable() || self.find.find_entry.text().is_empty() {
            return;
        }
        self.find.sync_text();
        self.restart_uncounted(&tab);
        let ctx = tab.search_context(&self.find.settings);
        let _ = ctx.replace_all(&self.find.replace_entry.text());
        self.find.set_count(&tab, None);
    }

    fn region_of(&self, w: &gtk::Widget) -> Option<usize> {
        let inside = |area: &gtk::Widget| w == area || w.is_ancestor(area);
        if inside(self.titlebar.upcast_ref()) {
            Some(REGION_TABS)
        } else if inside(self.menu_row.upcast_ref()) {
            Some(REGION_MENU)
        } else if inside(self.content.upcast_ref()) {
            Some(REGION_TEXT)
        } else if inside(self.status.root.upcast_ref()) {
            Some(REGION_STATUS)
        } else {
            None
        }
    }

    fn cycle_region(&self, forward: bool) {
        let status_ok = self.status.root.is_visible()
            && self.status.toggle.is_visible()
            && self.status.toggle.is_sensitive();
        let available = [self.active_tab().is_some(), true, true, status_ok];
        let current = gtk::prelude::GtkWindowExt::focus(&self.win).and_then(|f| self.region_of(&f));
        let Some(next) = text::next_region(current, &available, forward) else {
            return;
        };
        match next {
            REGION_TABS => {
                if let Some(t) = self.active_tab() {
                    t.main.grab_focus();
                }
            }
            REGION_MENU => {
                let first = [
                    self.heading_button.upcast_ref::<gtk::Widget>(),
                    self.settings_button.upcast_ref(),
                ]
                .into_iter()
                .find(|w| w.is_visible() && w.is_sensitive());
                if let Some(w) = first {
                    w.grab_focus();
                }
            }
            REGION_TEXT => {
                if self.content.visible_child_name().as_deref() == Some("settings") {
                    self.settings_page().focus_first();
                } else if let Some(t) = self.active_tab() {
                    t.focus_text();
                }
            }
            _ => {
                self.status.toggle.grab_focus();
            }
        }
    }

    /// Size and state for the session file.
    pub fn snapshot(&self) -> crate::session_plan::WindowSnapshot {
        let (width, height) = self.win.default_size();
        crate::session_plan::WindowSnapshot {
            tabs: self.tabs.borrow().iter().map(|t| t.snapshot()).collect(),
            active: self.active_index(),
            width,
            height,
            maximized: self.win.is_maximized(),
        }
    }
}

const URI_LIST: &str = "text/uri-list";
/// The document portal's file transfer formats (GTK reads them into a
/// `GdkFileList` of local paths).
const PORTAL_FILES: [&str; 2] = [
    "application/vnd.portal.filetransfer",
    "application/vnd.portal.files",
];

/// The local files a drop names, and the entries refused.
async fn read_drop(drop: &gdk::Drop) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    let formats = drop.formats();
    // Inside a Flatpak sandbox the host's paths are not reachable; there the
    // document portal's transfer (local paths only) is the way in.
    let portal = PORTAL_FILES.iter().any(|m| formats.contain_mime_type(m));
    let sandboxed = std::path::Path::new("/.flatpak-info").exists();
    if formats.contain_mime_type(URI_LIST) && !(sandboxed && portal) {
        let (stream, _) = drop
            .read_future(&[URI_LIST], glib::Priority::DEFAULT)
            .await
            .map_err(|e| e.to_string())?;
        let list = files::read_uri_list(stream).await?;
        return Ok(files::uri_list_targets(&list));
    }
    let value = drop
        .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
        .await
        .map_err(|e| e.to_string())?;
    let list = value
        .get::<gdk::FileList>()
        .map_err(|_| "The drop holds no files.".to_owned())?;
    let mut paths = Vec::new();
    let mut refused = Vec::new();
    for f in list.files() {
        match files::native_path(&f) {
            Some(p) => paths.push(p),
            None => refused.push(f.uri().to_string()),
        }
    }
    Ok((paths, refused))
}

fn mode_label(mode: ViewMode) -> &'static str {
    match mode {
        ViewMode::Formatted => "Formatted",
        ViewMode::Syntax => "Syntax",
        ViewMode::Plain => "Plain text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_fall_back_in_order() {
        let has = |set: &'static [&'static str]| move |n: &str| set.contains(&n);
        assert_eq!(
            pick_icon(ICON_SETTINGS, has(&["applications-system-symbolic"])),
            Some("applications-system-symbolic")
        );
        assert_eq!(
            pick_icon(
                ICON_SETTINGS,
                has(&["preferences-system-symbolic", "emblem-system-symbolic"])
            ),
            Some("emblem-system-symbolic"),
            "the first listed icon wins"
        );
        assert_eq!(pick_icon(ICON_SETTINGS, has(&[])), None);
        assert_eq!(pick_icon(&[], |_| true), None);
    }

    /// Capture-phase shortcuts (F6, Ctrl+Tab, Ctrl+Enter) reach the menus
    /// through the `accel` attribute, which GtkPopoverMenu shows.
    #[test]
    fn menus_show_the_capture_shortcuts() {
        fn find(model: &gio::MenuModel, action: &str) -> Option<String> {
            for i in 0..model.n_items() {
                let a = model.item_attribute_value(i, "action", Some(glib::VariantTy::STRING));
                if a.and_then(|v| v.get::<String>()).as_deref() == Some(action) {
                    return Some(
                        model
                            .item_attribute_value(i, "accel", Some(glib::VariantTy::STRING))
                            .and_then(|v| v.get::<String>())
                            .unwrap_or_default(),
                    );
                }
                for link in ["section", "submenu"] {
                    if let Some(sub) = model.item_link(i, link)
                        && let Some(found) = find(&sub, action)
                    {
                        return Some(found);
                    }
                }
            }
            None
        }
        let model = menu_model().upcast::<gio::MenuModel>();
        assert_eq!(find(&model, "win.next-region").as_deref(), Some("F6"));
        assert_eq!(
            find(&model, "win.previous-region").as_deref(),
            Some("<Shift>F6")
        );
        assert_eq!(
            find(&model, "win.next-tab").as_deref(),
            Some("<Control>Tab")
        );
        assert_eq!(
            find(&model, "win.previous-tab").as_deref(),
            Some("<Control><Shift>Tab")
        );
        assert_eq!(
            find(&model, "win.activate-at-caret").as_deref(),
            Some("<Control>Return")
        );
        // Application accelerators carry no hint (GTK shows them itself).
        assert_eq!(find(&model, "win.save").as_deref(), Some(""));
    }

    /// What GTK draws from the hint: the View and Edit menus' popovers
    /// carry the key labels (needs a display; nothing is shown).
    #[test]
    fn popover_menus_draw_the_capture_shortcuts() {
        fn labels(w: &gtk::Widget, out: &mut Vec<String>) {
            if let Some(l) = w.downcast_ref::<gtk::Label>() {
                out.push(l.text().to_string());
            }
            let mut c = w.first_child();
            while let Some(child) = c {
                labels(&child, out);
                c = child.next_sibling();
            }
        }
        gtk::test_synced(|| {
            let bar = menu_model();
            let mut found = Vec::new();
            for i in 0..bar.n_items() {
                let sub = bar.item_link(i, "submenu").expect("a submenu");
                let popover = gtk::PopoverMenu::from_model(Some(&sub));
                labels(popover.upcast_ref(), &mut found);
            }
            for want in [
                "F6",
                "Shift+F6",
                "Ctrl+Tab",
                "Shift+Ctrl+Tab",
                "Ctrl+Return",
            ] {
                let alt = want.replace("Shift+Ctrl", "Ctrl+Shift");
                assert!(
                    found.iter().any(|t| t == want || *t == alt),
                    "{want} is not drawn; labels: {found:?}"
                );
            }
        });
    }

    /// The menu bar starts with empty menus and gets every item of the full
    /// model after the first frame. Needs a display.
    #[test]
    fn menus_are_filled_later_with_the_same_items() {
        fn items(m: &gio::MenuModel) -> Vec<String> {
            let mut out = Vec::new();
            for i in 0..m.n_items() {
                let label = m
                    .item_attribute_value(i, "label", None)
                    .and_then(|v| v.get::<String>())
                    .unwrap_or_default();
                let action = m
                    .item_attribute_value(i, "action", None)
                    .and_then(|v| v.get::<String>())
                    .unwrap_or_default();
                out.push(format!("{label}|{action}"));
                for link in [gio::MENU_LINK_SECTION, gio::MENU_LINK_SUBMENU] {
                    if let Some(sub) = m.item_link(i, link) {
                        out.push(format!("{link}["));
                        out.extend(items(&sub));
                        out.push("]".into());
                    }
                }
            }
            out
        }
        gtk::test_synced(|| {
            let full = menu_model().upcast::<gio::MenuModel>();
            let (bar, pending) = lazy_menu_model();
            assert_eq!(bar.n_items(), full.n_items());
            assert_eq!(pending.len(), shortcuts::MENUS.len());
            for (empty, _) in &pending {
                assert_eq!(empty.n_items(), 0);
            }
            fill_menus(&pending);
            fill_menus(&pending); // a second fill adds nothing
            assert_eq!(items(bar.upcast_ref()), items(&full));
        });
    }

    /// A menu opened before the fill after the first frame is filled first:
    /// showing any of the bar's menus fills them all. Needs a display; the
    /// window is never shown.
    #[test]
    fn a_menu_shown_before_the_fill_is_not_empty() {
        gtk::test_synced(|| {
            let (bar_model, pending) = lazy_menu_model();
            let bar = gtk::PopoverMenuBar::from_model(Some(&bar_model));
            let pending = Rc::new(pending);
            fill_on_first_show(&bar, &pending);
            let win = gtk::Window::new();
            win.set_child(Some(&bar));
            let mut popovers = Vec::new();
            let mut item = bar.first_child();
            while let Some(i) = item {
                let mut c = i.first_child();
                while let Some(child) = c {
                    if let Ok(p) = child.clone().downcast::<gtk::Popover>() {
                        popovers.push(p);
                    }
                    c = child.next_sibling();
                }
                item = i.next_sibling();
            }
            assert_eq!(
                popovers.len(),
                shortcuts::MENUS.len(),
                "one popover per menu"
            );
            assert!(pending.iter().all(|(m, _)| m.n_items() == 0));
            // Opening the last menu (as a click on its title does).
            popovers[popovers.len() - 1].set_visible(true);
            for (menu, full) in pending.iter() {
                assert_eq!(menu.n_items(), full.n_items(), "a menu is still empty");
            }
            popovers[popovers.len() - 1].set_visible(false);
            win.destroy();
        });
    }

    /// The Heading and List popovers are not built with the window (opening
    /// one needs a shown window: ci/selftest/menus.txt checks that part).
    #[test]
    fn dropdown_popovers_wait_for_the_first_open() {
        gtk::test_synced(|| {
            let menu = gio::Menu::new();
            menu.append(Some("Heading 1"), Some("win.heading"));
            let b = dropdown_button("H", "Heading", &menu);
            assert!(b.menu_model().is_none() && b.popover().is_none());
        });
    }

    #[test]
    fn settings_icons_are_symbolic() {
        assert!(!ICON_SETTINGS.is_empty());
        for name in ICON_SETTINGS {
            assert!(name.ends_with("-symbolic"), "{name} is not symbolic");
        }
    }
}
