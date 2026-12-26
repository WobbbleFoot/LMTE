//! One document: its view, its page in the window, its tab-strip item and
//! its file metadata (path, encoding, line endings, read-only state).

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4 as gtk;

use lmte_file::{Encoding, Limits, LineEndings, LoadedFile, ReadOnlyReason};
use lmte_session::SessionStore;
use lmte_view::{Appearance, ForceReason, MarkdownView};

use crate::session_plan::{self, RestoreTab, Restored, TabSource};
use crate::text;
use crate::window::Window;

/// A restored caret on this line or below is scrolled to before its text is
/// shown (see [`Tab::set_caret`]); above it, the first screen holds it.
const VEIL_LINES: i32 = 10;

/// Priority of the scroll to a restored caret: after GTK's redraw
/// (HIGH_IDLE + 20), before GtkTextView's line validation (HIGH_IDLE + 25),
/// as lmte-view delivers parse results.
pub fn caret_scroll_priority() -> glib::Priority {
    glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + 21)
}

/// Runs `f` once, at [`caret_scroll_priority`], on the thread-default main
/// context (the main thread's default context in the app).
fn after_redraw(f: impl FnOnce() + 'static) {
    glib::MainContext::ref_thread_default()
        .spawn_local_with_priority(caret_scroll_priority(), async move { f() });
}

/// Whether the caret's line lies inside the visible part of `view`.
pub fn caret_visible(view: &gtk::TextView) -> bool {
    let buf = view.buffer();
    let loc = view.iter_location(&buf.iter_at_mark(&buf.get_insert()));
    let vis = view.visible_rect();
    vis.height() > 0 && loc.y() >= vis.y() && loc.y() + loc.height() <= vis.y() + vis.height()
}

/// Scrolls `view` at once (no animation) so that `at`'s line sits at
/// `yalign` of the visible height, as far as the scroll range allows.
fn scroll_now(view: &gtk::TextView, at: &gtk::TextIter, yalign: f64) {
    let Some(adj) = view.vadjustment() else {
        return;
    };
    let loc = view.iter_location(at);
    let page = adj.page_size();
    let want = f64::from(loc.y()) - (page - f64::from(loc.height())) * yalign;
    adj.set_value(want.clamp(adj.lower(), (adj.upper() - page).max(adj.lower())));
}

/// What [`follow_caret`] does in one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    /// The caret is in view: nothing to do.
    Keep,
    /// The caret left the view while GTK laid out lines: scroll back to it.
    Scroll,
    /// The caret moved, or the user scrolled: stop following.
    Stop,
}

/// One frame of [`follow_caret`]: `acted` (the caret is no longer where it
/// was restored, or the user scrolled), `visible` (the caret's line is in
/// view). That the first visible line changed says nothing: GTK keeps it
/// still while it measures the lines above it, but not when a view change or
/// a late parse result changes the lines' heights once more.
pub fn follow_step(acted: bool, visible: bool) -> Follow {
    if acted {
        Follow::Stop
    } else if visible {
        Follow::Keep
    } else {
        Follow::Scroll
    }
}

/// Whether [`follow_caret`] is at work, shared with the tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Following {
    /// No (not started, finished, or the user scrolled).
    #[default]
    No,
    Yes,
    /// Yes, and the view mode has changed: every line is laid out anew.
    Relayout,
}

/// Keeps a restored caret in view while GtkTextView lays out the lines
/// above it. GTK places a scroll target with the line heights it knows, and
/// lines it has not measured yet count 0 px; as it measures them it keeps
/// the first visible line still, so lines measured between that line and
/// the caret push the caret down out of view (a 1 MB file restored with the
/// caret at its end showed a place near the top). Each frame, until GTK has
/// measured every line, the view scrolls back to the caret if it left the
/// view. Following stops when the caret moves or the user scrolls.
///
/// `veil`, made transparent by [`Tab::set_caret`], is drawn again in the
/// first frame that shows the caret's line (or when following stops).
fn follow_caret(
    view: &gtk::TextView,
    veil: Option<gtk::ScrolledWindow>,
    following: Rc<Cell<Following>>,
) {
    /// Safety cap: a layout that never completes stops being followed.
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(60);
    let buf = view.buffer();
    let caret = buf.iter_at_mark(&buf.get_insert()).offset();
    let started = std::time::Instant::now();
    following.set(Following::Yes);
    // The user's wheel, touchpad, scrollbar and keys: anything pressed in
    // the scrolled window.
    let input = gtk::EventControllerLegacy::new();
    input.set_propagation_phase(gtk::PropagationPhase::Capture);
    let f = following.clone();
    input.connect_event(move |_, event| {
        if matches!(
            event.event_type(),
            gdk::EventType::Scroll
                | gdk::EventType::ButtonPress
                | gdk::EventType::TouchBegin
                | gdk::EventType::KeyPress
        ) {
            f.set(Following::No);
        }
        glib::Propagation::Proceed
    });
    let scroller = view.ancestor(gtk::ScrolledWindow::static_type());
    if let Some(s) = &scroller {
        s.add_controller(input.clone());
    }
    // Set by a default-idle source, which runs only once GTK's line
    // validation (HIGH_IDLE + 25) has finished. Added at the first frame:
    // a tab that is not shown yet has no validation running.
    let laid_out: RefCell<Rc<Cell<Option<bool>>>> = RefCell::default();
    let veil = RefCell::new(veil);
    let unveil = move || {
        if let Some(s) = veil.borrow_mut().take() {
            s.set_opacity(1.0);
        }
    };
    let finish = move |f: &Cell<Following>| {
        f.set(Following::No);
        if let Some(s) = &scroller {
            s.remove_controller(&input);
        }
    };
    view.add_tick_callback(move |v, _| {
        let buf = v.buffer();
        let at = buf.iter_at_mark(&buf.get_insert());
        if following.get() == Following::Relayout {
            following.set(Following::Yes);
            laid_out.replace(Rc::default());
        }
        let laid_out = laid_out.borrow();
        let done = laid_out.get() == Some(true);
        let acted =
            following.get() == Following::No || at.offset() != caret || started.elapsed() > LIMIT;
        if laid_out.get().is_none() {
            let flag = laid_out.clone();
            laid_out.set(Some(false));
            glib::idle_add_local_once(move || flag.set(Some(true)));
        }
        match follow_step(acted, caret_visible(v)) {
            Follow::Stop => {
                finish(&following);
                unveil();
                crate::trace::event("caret-follow-stop");
                return glib::ControlFlow::Break;
            }
            Follow::Scroll => {
                // At once, with the heights known now: a queued
                // scroll_to_mark waits for the next allocation and then
                // animates, and the layout moves on meanwhile.
                scroll_now(v, &at, 0.3);
                if caret_visible(v) {
                    unveil();
                }
            }
            Follow::Keep if done => {
                finish(&following);
                unveil();
                crate::trace::event("caret-shown");
                return glib::ControlFlow::Break;
            }
            Follow::Keep => unveil(),
        }
        glib::ControlFlow::Continue
    });
}

/// A restored tab that has not been shown yet (owner decision, 2026-12-18):
/// it has its title and its modified and draft state, but no view and no
/// text until it is first shown. Its session entry and its draft stay
/// exactly as restored until then.
pub struct Pending {
    pub source: TabSource,
    pub recovered: bool,
    pub caret: usize,
    /// Where the draft is read from (`None`: no session folder).
    store: Option<SessionStore>,
    /// The draft, read into memory before the drafts folder was cleared
    /// (session restore off). `Err`: there was none to read.
    pinned: Option<Result<String, std::io::ErrorKind>>,
    /// The draft exists but could not be read: why, and where it is kept.
    aside: Option<String>,
    /// The text, read when the tab was first shown and kept while the
    /// long-line question is open.
    read: Option<Restored>,
}

impl Pending {
    /// The session lists a draft for this tab.
    pub fn has_draft(&self) -> bool {
        matches!(
            self.source,
            TabSource::Draft | TabSource::File { draft: true, .. }
        )
    }

    /// Reads the draft. One that exists but cannot be read is moved aside,
    /// where no later draft replaces it and no clean-up removes it.
    fn read_draft(&mut self, id: &str) -> std::io::Result<String> {
        if let Some(why) = &self.aside {
            return Err(std::io::Error::other(why.clone()));
        }
        match self.read_draft_file(id) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                let kept = match &self.store {
                    Some(store) => set_aside(store, id),
                    None => return Err(e),
                };
                let why = format!(
                    "The unsaved text of this tab could not be read: {e}. It is kept in {}",
                    kept.display()
                );
                eprintln!("lmte: {why}");
                self.aside = Some(why.clone());
                Err(std::io::Error::other(why))
            }
            other => other,
        }
    }

    fn read_draft_file(&self, id: &str) -> std::io::Result<String> {
        match (&self.pinned, &self.store) {
            (Some(Ok(text)), _) => Ok(text.clone()),
            (Some(Err(kind)), _) => Err(std::io::Error::from(*kind)),
            (None, Some(store)) => store.read_draft(id),
            (None, None) => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        }
    }
}

/// Renames the draft of tab `id` to a name that is no draft's; returns where
/// it is now.
fn set_aside(store: &SessionStore, id: &str) -> PathBuf {
    let drafts = store.dir().join("drafts");
    let from = drafts.join(format!("{id}.md"));
    let to = (1..1000)
        .map(|n| drafts.join(format!("{id}.unreadable-{n}.md")))
        .find(|p| std::fs::symlink_metadata(p).is_err());
    match to {
        Some(to) if std::fs::rename(&from, &to).is_ok() => to,
        _ => from,
    }
}

/// What a restored tab needs before it is shown ([`Tab::prepare_shown`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prepared {
    /// It can be shown now (or already is).
    Ready,
    /// Its longest line has this many characters: ask first.
    LongLine(usize),
    /// Nothing could be read: it closes, with this reason.
    Gone(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    None,
    ReadOnly,
    Forced,
    Recovered,
}

pub struct Tab {
    pub id: String,
    /// Built with the tab, or for a restored tab when it is first shown.
    view: OnceCell<MarkdownView>,
    /// The page shown in the window's stack.
    pub page: gtk::Box,
    scroller: OnceCell<gtk::ScrolledWindow>,
    /// Set for a restored tab until it is first shown.
    pending: RefCell<Option<Pending>>,
    /// Why a restored tab's text could not be read when its view was built
    /// without being shown ([`Tab::view`]): the tab holds no text of its
    /// own then, so it is never saved over its path.
    unreadable: RefCell<Option<String>>,
    /// The long-line question for this tab is open.
    pub asking: Cell<bool>,
    me: Weak<Tab>,
    notice: gtk::Box,
    notice_label: gtk::Label,
    notice_kind: Cell<Notice>,
    /// The tab-strip item.
    pub item: gtk::Box,
    /// The focusable tab itself (role Tab). Not a GtkButton: a button's
    /// click gesture claims the press, so a drag could never start on it.
    pub main: gtk::Box,
    title_label: gtk::Label,
    pub close_button: gtk::Button,
    close_stack: gtk::Stack,
    path: RefCell<Option<PathBuf>>,
    canonical: RefCell<Option<PathBuf>>,
    pub encoding: Cell<Encoding>,
    pub line_endings: Cell<LineEndings>,
    pub read_only: Cell<Option<ReadOnlyReason>>,
    /// The text is a draft over a file that now holds bytes LMTE cannot
    /// write back: saving asks before it replaces them.
    pub replaces: Cell<Option<ReadOnlyReason>>,
    /// The text is a draft whose file could not be read: its encoding is
    /// looked up before the first save.
    pub file_unread: Cell<bool>,
    /// See [`follow_caret`].
    following: Rc<Cell<Following>>,
    /// Zoom in percent.
    pub zoom: Cell<u32>,
    /// A draft file for this tab exists (or is queued).
    pub draft_written: Cell<bool>,
    /// Counts buffer changes, so a save that raced an edit keeps the tab modified.
    pub edits: Cell<u64>,
    pub draft_soon: RefCell<Option<glib::SourceId>>,
    pub draft_max: RefCell<Option<glib::SourceId>>,
    pub eol_timer: RefCell<Option<glib::SourceId>>,
    search: RefCell<Option<sourceview5::SearchContext>>,
    /// The theme the find highlight is drawn for.
    dark: Cell<bool>,
    hovered: Cell<bool>,
    pub window: RefCell<Weak<Window>>,
    last_forced: Cell<Option<ForceReason>>,
    pub caret_link: RefCell<Option<String>>,
    /// The appearance and Formatted preference last given to the view.
    pub applied: RefCell<Option<(Appearance, bool)>>,
}

impl Tab {
    /// A new tab with its view (empty, unmodified).
    pub fn new(id: String) -> Rc<Self> {
        let tab = Self::without_view(id, None);
        tab.view();
        tab
    }

    /// A restored tab: its title and its modified and draft state now, its
    /// view and text when it is first shown ([`Tab::view`]).
    pub fn restored(rt: &RestoreTab, store: Option<SessionStore>) -> Rc<Self> {
        let pending = Pending {
            source: rt.source.clone(),
            recovered: rt.recovered,
            caret: rt.caret,
            store,
            pinned: None,
            aside: None,
            read: None,
        };
        let draft = pending.has_draft();
        let path = match &rt.source {
            TabSource::File { path, .. } => Some(path.clone()),
            TabSource::Draft | TabSource::Empty => None,
        };
        let tab = Self::without_view(rt.id.clone(), Some(pending));
        tab.draft_written.set(draft);
        if path.is_some() {
            tab.set_path(path);
        }
        tab.refresh_title();
        tab
    }

    fn without_view(id: String, pending: Option<Pending>) -> Rc<Self> {
        crate::trace::phase("t:new");
        let notice_label = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .hexpand(true)
            .build();
        let notice_close = gtk::Button::from_icon_name("window-close-symbolic");
        notice_close.set_tooltip_text(Some("Dismiss"));
        notice_close.update_property(&[gtk::accessible::Property::Label("Dismiss notice")]);
        notice_close.set_valign(gtk::Align::Center);
        let notice = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        notice.add_css_class("lmte-notice");
        notice.append(&notice_label);
        notice.append(&notice_close);
        notice.set_visible(false);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&notice);

        let title_label = gtk::Label::builder()
            .label(text::UNTITLED)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .width_chars(8)
            .max_width_chars(24)
            .xalign(0.0)
            .build();
        let main = gtk::Box::builder()
            .accessible_role(gtk::AccessibleRole::Tab)
            .focusable(true)
            .valign(gtk::Align::Fill)
            .build();
        main.append(&title_label);
        main.add_css_class("lmte-tab-main");

        let close_stack = gtk::Stack::new();
        close_stack.add_named(
            &gtk::Image::from_icon_name("window-close-symbolic"),
            Some("close"),
        );
        let dot = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        dot.add_css_class("lmte-dot");
        close_stack.add_named(&dot, Some("dot"));
        close_stack.set_visible_child_name("close");
        let close_button = gtk::Button::builder()
            .child(&close_stack)
            .valign(gtk::Align::Center)
            .focus_on_click(false)
            .tooltip_text("Close tab (Ctrl+W)")
            .build();
        close_button.add_css_class("lmte-tab-close");

        let item = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        item.add_css_class("lmte-tab");
        item.append(&main);
        item.append(&close_button);

        let tab = Rc::new_cyclic(|me| Self {
            id,
            view: OnceCell::new(),
            page,
            scroller: OnceCell::new(),
            pending: RefCell::new(pending),
            unreadable: RefCell::new(None),
            asking: Cell::new(false),
            me: me.clone(),
            notice,
            notice_label,
            notice_kind: Cell::new(Notice::None),
            item,
            main,
            title_label,
            close_button,
            close_stack,
            path: RefCell::new(None),
            canonical: RefCell::new(None),
            encoding: Cell::new(Encoding::Utf8),
            line_endings: Cell::new(lmte_file::line_endings("")),
            read_only: Cell::new(None),
            replaces: Cell::new(None),
            file_unread: Cell::new(false),
            following: Rc::default(),
            zoom: Cell::new(text::ZOOM_DEFAULT),
            draft_written: Cell::new(false),
            edits: Cell::new(0),
            draft_soon: RefCell::new(None),
            draft_max: RefCell::new(None),
            eol_timer: RefCell::new(None),
            search: RefCell::new(None),
            dark: Cell::new(false),
            hovered: Cell::new(false),
            window: RefCell::new(Weak::new()),
            last_forced: Cell::new(None),
            caret_link: RefCell::new(None),
            applied: RefCell::new(None),
        });

        let w = Rc::downgrade(&tab);
        notice_close.connect_clicked(move |_| {
            if let Some(t) = w.upgrade() {
                t.notice.set_visible(false);
                t.notice_kind.set(Notice::None);
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let w = Rc::downgrade(&tab);
        motion.connect_enter(move |_, _, _| {
            if let Some(t) = w.upgrade() {
                t.hovered.set(true);
                t.refresh_close_button();
            }
        });
        let w = Rc::downgrade(&tab);
        motion.connect_leave(move |_| {
            if let Some(t) = w.upgrade() {
                t.hovered.set(false);
                t.refresh_close_button();
            }
        });
        tab.item.add_controller(motion);
        let w = Rc::downgrade(&tab);
        tab.close_button.connect_has_focus_notify(move |_| {
            if let Some(t) = w.upgrade() {
                t.refresh_close_button();
            }
        });
        tab.refresh_title();
        tab
    }

    /// The view, built first if needed. A restored tab not shown yet gets
    /// its text now, without asking about long lines (what needs the text,
    /// such as saving, gets it); showing a tab goes through
    /// [`Tab::prepare_shown`] first.
    pub fn view(&self) -> &MarkdownView {
        match self.view.get() {
            Some(v) => v,
            None => self.build_view(),
        }
    }

    /// The view when the tab has one (a restored tab gets it when shown).
    pub fn loaded_view(&self) -> Option<&MarkdownView> {
        self.view.get()
    }

    pub fn is_loaded(&self) -> bool {
        self.view.get().is_some()
    }

    pub fn scroller(&self) -> &gtk::ScrolledWindow {
        self.view();
        self.scroller.get().expect("built with the view")
    }

    fn build_view(&self) -> &MarkdownView {
        let view = MarkdownView::new();
        crate::trace::phase("t:view");
        view.set_hexpand(true);
        view.set_vexpand(true);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .hexpand(true)
            .vexpand(true)
            .build();
        self.page.append(&scroller);
        if let Some(path) = self.path.borrow().as_deref() {
            view.set_document_dir(document_dir(path));
        }
        let _ = self.scroller.set(scroller);
        let _ = self.view.set(view);
        // The text goes in before the window connects to the buffer, as for
        // a file opened into a new tab.
        let pending = self.pending.borrow_mut().take();
        if let Some(mut p) = pending {
            let restored = p.read.take().unwrap_or_else(|| self.read(&mut p));
            self.show_restored(restored, &p);
        }
        let window = self.window.borrow().upgrade();
        if let (Some(w), Some(me)) = (window, self.me.upgrade()) {
            w.view_built(&me);
        }
        self.view.get().expect("just built")
    }

    fn read(&self, p: &mut Pending) -> Restored {
        let source = p.source.clone();
        session_plan::read_restored(&source, p.recovered, &Limits::default(), || {
            p.read_draft(&self.id)
        })
    }

    /// Puts a restored tab's text into its new view.
    fn show_restored(&self, restored: Restored, p: &Pending) {
        match restored {
            Restored::File(f) => {
                self.load_file(f);
                self.draft_written.set(false);
                if let Some(why) = &p.aside {
                    self.show_notice(Notice::Recovered, why);
                }
            }
            Restored::FileDraft { text, file } => {
                match &file {
                    Some(f) => self.set_draft_meta(f),
                    None => self.file_unread.set(true),
                }
                self.load_draft(&text, false);
            }
            Restored::Draft { text, recovered } => self.load_draft(&text, recovered),
            Restored::Empty => {
                self.draft_written.set(false);
                self.refresh_title();
            }
            Restored::Gone(why) => {
                *self.unreadable.borrow_mut() = Some(why);
                self.draft_written.set(false);
                self.refresh_title();
            }
        }
        self.set_caret(p.caret);
    }

    /// Reads a restored tab's text (once) before it is first shown, and
    /// says whether it can be shown now.
    pub fn prepare_shown(&self) -> Prepared {
        let mut slot = self.pending.borrow_mut();
        let Some(p) = slot.as_mut() else {
            return Prepared::Ready;
        };
        if p.read.is_none() {
            p.read = Some(self.read(p));
        }
        match p.read.as_ref() {
            Some(Restored::Gone(why)) => Prepared::Gone(why.clone()),
            Some(r) => match r.long_line(&Limits::default()) {
                Some(chars) => Prepared::LongLine(chars),
                None => Prepared::Ready,
            },
            None => Prepared::Ready,
        }
    }

    /// The long-line question was answered Cancel: the tab stays as it was
    /// restored, and the text read for it is dropped.
    pub fn forget_read(&self) {
        if let Some(p) = self.pending.borrow_mut().as_mut() {
            p.read = None;
        }
    }

    /// Why this restored tab's text cannot be read, when it cannot (its
    /// draft and its file are both unreadable). Such a tab has no text of
    /// its own: saving it would write an empty file over its path, so it is
    /// never saved, and it closes saying why, as showing it does. A tab not
    /// shown yet reads its text now (once).
    pub fn unreadable(&self) -> Option<String> {
        if self.is_pending() {
            return match self.prepare_shown() {
                Prepared::Gone(why) => Some(why),
                Prepared::Ready | Prepared::LongLine(_) => None,
            };
        }
        self.unreadable.borrow().clone()
    }

    /// A restored tab not shown yet.
    pub fn is_pending(&self) -> bool {
        self.pending.borrow().is_some()
    }

    /// Session restore is being turned off and the drafts folder cleared:
    /// a tab not shown yet keeps its draft in memory instead.
    pub fn pin_draft(&self) {
        let mut slot = self.pending.borrow_mut();
        let Some(p) = slot.as_mut() else { return };
        if p.pinned.is_none() && p.has_draft() {
            let read = p.read_draft(&self.id);
            if p.aside.is_none() {
                p.pinned = Some(read.map_err(|e| e.kind()));
            }
        }
    }

    /// The text of a draft held in memory by [`Tab::pin_draft`], to write
    /// back when session restore is turned on again.
    pub fn pinned_draft(&self) -> Option<String> {
        match self.pending.borrow().as_ref()?.pinned.as_ref()? {
            Ok(text) => Some(text.clone()),
            Err(_) => None,
        }
    }

    /// Focuses the text, when the tab shows one.
    pub fn focus_text(&self) {
        if let Some(v) = self.loaded_view() {
            v.grab_focus();
        }
    }

    /// The tab as the session file lists it. A restored tab not shown yet
    /// gives back exactly what it was restored from.
    pub fn snapshot(&self) -> session_plan::TabSnapshot {
        session_plan::TabSnapshot {
            id: self.id.clone(),
            path: self.path(),
            modified: self.is_modified(),
            draft_written: self.draft_written.get(),
            caret: self.caret(),
        }
    }

    pub fn buffer(&self) -> sourceview5::Buffer {
        self.view().source_buffer()
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }

    /// The canonical path used to find a file that is already open.
    pub fn canonical(&self) -> Option<PathBuf> {
        self.canonical.borrow().clone()
    }

    pub fn title(&self) -> String {
        text::tab_title(self.path.borrow().as_deref())
    }

    pub fn is_modified(&self) -> bool {
        match self.view.get() {
            Some(v) => v.source_buffer().is_modified(),
            None => self
                .pending
                .borrow()
                .as_ref()
                .is_some_and(Pending::has_draft),
        }
    }

    pub fn is_editable(&self) -> bool {
        self.read_only.get().is_none()
    }

    /// An untouched, empty, never-saved tab (reused when a file is opened).
    pub fn is_blank(&self) -> bool {
        self.path.borrow().is_none()
            && !self.is_modified()
            && !self.draft_written.get()
            && self
                .loaded_view()
                .is_none_or(|v| v.source_buffer().char_count() == 0)
    }

    pub fn caret(&self) -> usize {
        let Some(view) = self.loaded_view() else {
            return self.pending.borrow().as_ref().map_or(0, |p| p.caret);
        };
        let buf = view.source_buffer();
        usize::try_from(buf.iter_at_mark(&buf.get_insert()).offset()).unwrap_or(0)
    }

    pub fn set_caret(&self, offset: usize) {
        let buf = self.buffer();
        let iter = buf.iter_at_offset(text::gtk_offset(offset));
        buf.place_cursor(&iter);
        let view = self.view().clone();
        // A caret below the first lines of a view that has not been drawn
        // yet: its text stays transparent until a frame shows the caret's
        // line, so a restored tab never shows its first lines and then
        // jumps (GTK draws the new view once at the top before the scroll,
        // and measures the lines above the caret over several frames).
        let veil =
            (iter.line() >= VEIL_LINES && view.height() == 0).then(|| self.scroller().clone());
        if let Some(s) = &veil {
            s.set_opacity(0.0);
        }
        let following = self.following.clone();
        // Scroll once the view has a size, right after the redraw and before
        // GtkTextView's background line validation: at the default idle
        // priority the scroll waited until every line of a large restored
        // file had been laid out.
        after_redraw(move || {
            let buf = view.source_buffer();
            view.scroll_to_mark(&buf.get_insert(), 0.0, true, 0.0, 0.3);
            crate::trace::event("caret-scroll");
            follow_caret(view.upcast_ref::<gtk::TextView>(), veil, following);
        });
    }

    /// The view switched between Formatted, Syntax and Plain: a restored
    /// caret still being followed stays in view through the new layout.
    pub fn mode_changed(&self) {
        if self.following.get() == Following::Yes {
            self.following.set(Following::Relayout);
        }
        self.refresh_forced_notice();
    }

    /// Self-test: a restored caret is still being kept in view.
    #[cfg(debug_assertions)]
    pub fn following_caret(&self) -> bool {
        self.following.get() != Following::No
    }

    /// Self-test: the user scrolls (what an input event does).
    #[cfg(debug_assertions)]
    pub fn user_scrolls(&self) {
        self.following.set(Following::No);
    }

    /// Sets the path (Save As, open) and everything derived from it.
    pub fn set_path(&self, path: Option<PathBuf>) {
        let canonical = path
            .as_deref()
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
        if let Some(view) = self.loaded_view() {
            view.set_document_dir(path.as_deref().and_then(document_dir));
        }
        *self.path.borrow_mut() = path;
        *self.canonical.borrow_mut() = canonical;
        self.refresh_title();
    }

    /// Shows a loaded file, unmodified.
    pub fn load_file(&self, f: LoadedFile) {
        self.set_path(Some(f.path.clone()));
        self.set_file_meta(&f);
        self.view().set_text(&f.text);
        self.buffer().set_modified(false);
        self.view().set_editable(f.read_only.is_none());
        self.refresh_title();
    }

    /// Encoding, line endings and read-only state from a loaded file.
    pub fn set_file_meta(&self, f: &LoadedFile) {
        self.encoding.set(f.encoding);
        self.set_line_endings(f.line_endings);
        self.read_only.set(f.read_only);
        match f.read_only {
            Some(reason) => self.show_notice(Notice::ReadOnly, text::read_only_notice(reason)),
            None if self.notice_kind.get() == Notice::ReadOnly => self.hide_notice(),
            None => {}
        }
        self.view().set_editable(f.read_only.is_none());
    }

    /// What a draft takes from the file under it. The draft itself is
    /// ordinary text, so it can be edited and saved whatever the file holds.
    pub fn set_draft_meta(&self, f: &LoadedFile) {
        self.encoding.set(f.encoding);
        self.set_line_endings(f.line_endings);
        self.replaces.set(f.read_only);
        self.file_unread.set(false);
    }

    /// Shows unsaved text (a draft): the tab starts modified.
    pub fn load_draft(&self, draft: &str, recovered: bool) {
        self.view().set_text(draft);
        if self.path.borrow().is_none() || self.file_unread.get() {
            self.set_line_endings(lmte_file::line_endings(draft));
        }
        self.buffer().set_modified(true);
        self.draft_written.set(true);
        if recovered {
            self.show_notice(
                Notice::Recovered,
                "Recovered unsaved text from an earlier session.",
            );
        }
        self.refresh_title();
    }

    pub fn set_line_endings(&self, le: LineEndings) {
        self.line_endings.set(le);
        if let Some(view) = self.loaded_view() {
            view.set_line_ending(le.insert.as_str());
        }
    }

    /// Re-detects line endings from the text (after edits and saves).
    pub fn refresh_line_endings(&self, text: &str) {
        let le = lmte_file::line_endings(text);
        if le != self.line_endings.get() {
            self.set_line_endings(le);
        }
    }

    pub fn refresh_title(&self) {
        let title = self.title();
        let modified = self.is_modified();
        self.title_label.set_text(&title);
        self.main
            .update_property(&[gtk::accessible::Property::Label(
                &text::tab_accessible_name(&title, modified),
            )]);
        let tip = self
            .path
            .borrow()
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| title.clone());
        self.main.set_tooltip_text(Some(&tip));
        self.close_button
            .update_property(&[gtk::accessible::Property::Label(&text::close_tab_label(
                &title,
            ))]);
        self.refresh_close_button();
    }

    fn refresh_close_button(&self) {
        let show_dot = self.is_modified() && !self.hovered.get() && !self.close_button.has_focus();
        self.close_stack
            .set_visible_child_name(if show_dot { "dot" } else { "close" });
    }

    fn show_notice(&self, kind: Notice, message: &str) {
        // A read-only notice is never replaced by a lesser one.
        if self.notice_kind.get() == Notice::ReadOnly && kind != Notice::ReadOnly {
            return;
        }
        self.notice_kind.set(kind);
        self.notice_label.set_text(message);
        self.notice.set_visible(true);
    }

    fn hide_notice(&self) {
        self.notice_kind.set(Notice::None);
        self.notice.set_visible(false);
    }

    /// After a mode change: shows (or clears) the notice for a forced mode.
    pub fn refresh_forced_notice(&self) {
        let Some(view) = self.loaded_view() else {
            return;
        };
        let forced = view.forced();
        if forced == self.last_forced.get() {
            return;
        }
        self.last_forced.set(forced);
        match forced {
            Some(reason) => self.show_notice(Notice::Forced, reason.describe()),
            None if self.notice_kind.get() == Notice::Forced => self.hide_notice(),
            None => {}
        }
    }

    /// The search context over this tab's buffer, created on first use.
    /// The match counter in the window's find bar follows its count.
    pub fn search_context(
        self: &Rc<Self>,
        settings: &sourceview5::SearchSettings,
    ) -> sourceview5::SearchContext {
        if let Some(ctx) = self.search.borrow().as_ref() {
            return ctx.clone();
        }
        // The match style goes in at construction: GtkSourceView looks for
        // one while constructing and warns when the buffer's scheme has none.
        let mut builder = sourceview5::SearchContext::builder()
            .buffer(&self.buffer())
            .settings(settings)
            .highlight(false);
        if let Some(style) = crate::theme::search_match_style(self.dark.get()) {
            builder = builder.match_style(&style);
        }
        let ctx = builder.build();
        let t = Rc::downgrade(self);
        ctx.connect_occurrences_count_notify(move |_| {
            let Some(tab) = t.upgrade() else { return };
            let Some(win) = tab.window.borrow().upgrade() else {
                return;
            };
            // Every tab searches for the same words: only the shown one's
            // count belongs in the bar.
            if win.is_active(&tab) {
                win.find_bar().set_count(&tab, None);
            }
        });
        *self.search.borrow_mut() = Some(ctx.clone());
        ctx
    }

    /// Forgets the search in this tab (its highlight goes too). The next
    /// [`Tab::search_context`] scans the text afresh.
    pub fn drop_search_context(&self) {
        if let Some(ctx) = self.search.borrow_mut().take() {
            ctx.set_highlight(false);
        }
    }

    pub fn existing_search_context(&self) -> Option<sourceview5::SearchContext> {
        self.search.borrow().clone()
    }

    /// The theme changed: the find highlight follows it.
    pub fn set_dark(&self, dark: bool) {
        if self.dark.replace(dark) == dark {
            return;
        }
        if let Some(ctx) = self.search.borrow().as_ref() {
            // GtkSourceView re-applies the match style to its highlight tag
            // only when highlighting is switched on, not when the style
            // changes, so a visible highlight is switched off and on again.
            let shown = ctx.is_highlight();
            if shown {
                ctx.set_highlight(false);
            }
            ctx.set_match_style(crate::theme::search_match_style(dark).as_ref());
            if shown {
                ctx.set_highlight(true);
            }
        }
    }

    /// Stops every pending timer (the tab is closing).
    pub fn cancel_timers(&self) {
        for slot in [&self.draft_soon, &self.draft_max, &self.eol_timer] {
            if let Some(id) = slot.borrow_mut().take() {
                id.remove();
            }
        }
    }

    /// The drag value carried when a tab is dragged in the strip.
    pub fn drag_content(&self) -> gdk::ContentProvider {
        gdk::ContentProvider::for_value(&self.item.to_value())
    }
}

/// The folder relative links resolve against: the canonical parent folder.
pub fn document_dir(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    Some(std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sourceview5::prelude::*;

    /// Find highlights need an explicit match style: Formatted view and Plain
    /// mode give the buffer no style scheme to take `search-match` from.
    /// Needs a display.
    #[test]
    fn find_highlight_has_a_style_and_follows_the_theme() {
        gtk::test_synced(|| {
            let settings = sourceview5::SearchSettings::new();
            settings.set_search_text(Some("alpha"));

            let tab = Tab::new("t1".into());
            tab.view().set_text("alpha beta alpha");
            let ctx = tab.search_context(&settings);
            let light = ctx.match_style().expect("a match style in Formatted view");
            tab.set_dark(true);
            let dark = ctx.match_style().expect("a match style after the switch");
            assert_ne!(light.background(), dark.background());
            tab.set_dark(false);
            assert_eq!(
                ctx.match_style().and_then(|s| s.background()),
                light.background()
            );
            // The same context is handed out again.
            assert_eq!(tab.search_context(&settings), ctx);

            // Dropped, it is really gone: one kept alive would go on
            // scanning every edit.
            let weak = ctx.downgrade();
            drop(ctx);
            tab.drop_search_context();
            assert!(weak.upgrade().is_none());

            // A context created after a switch to dark starts dark.
            let later = Tab::new("t2".into());
            later.set_dark(true);
            let ctx2 = later.search_context(&settings);
            assert_eq!(
                ctx2.match_style().and_then(|s| s.background()),
                dark.background()
            );
        });
    }

    /// Background colours of every tag in `tab`'s buffer that sets one.
    fn tag_backgrounds(tab: &Tab) -> Vec<gtk::gdk::RGBA> {
        let mut out = Vec::new();
        tab.buffer().tag_table().foreach(|t| {
            if t.is_background_set()
                && let Some(c) = t.background_rgba()
            {
                out.push(c);
            }
        });
        out
    }

    fn close(a: &gtk::gdk::RGBA, b: &gtk::gdk::RGBA) -> bool {
        [
            (a.red(), b.red()),
            (a.green(), b.green()),
            (a.blue(), b.blue()),
            (a.alpha(), b.alpha()),
        ]
        .iter()
        .all(|(x, y)| (x - y).abs() < 0.01)
    }

    /// What the view draws, not just the property: switching the theme while
    /// matches are highlighted recolours the highlight tag.
    #[test]
    fn visible_highlight_is_recoloured_on_a_theme_switch() {
        gtk::test_synced(|| {
            let colour = |dark: bool| {
                let s = crate::theme::search_match_style(dark).expect("style");
                gtk::gdk::RGBA::parse(s.background().expect("background").as_str())
                    .expect("a CSS colour")
            };
            let (light, dark) = (colour(false), colour(true));
            assert!(!close(&light, &dark));

            let settings = sourceview5::SearchSettings::new();
            settings.set_search_text(Some("alpha"));
            let tab = Tab::new("t3".into());
            tab.view().set_text("alpha beta alpha");
            let ctx = tab.search_context(&settings);
            ctx.set_highlight(true);
            let has = |c: &gtk::gdk::RGBA| tag_backgrounds(&tab).iter().any(|t| close(t, c));
            assert!(has(&light), "the light highlight is drawn");
            tab.set_dark(true);
            assert!(has(&dark), "the highlight turned dark");
            assert!(!has(&light), "no tag keeps the light highlight");
            assert!(ctx.is_highlight(), "highlighting stays on");
            tab.set_dark(false);
            assert!(has(&light) && !has(&dark));

            // A hidden highlight is not switched on by a theme change.
            ctx.set_highlight(false);
            tab.set_dark(true);
            assert!(!ctx.is_highlight());
            ctx.set_highlight(true);
            assert!(has(&dark));
        });
    }

    /// While GTK measures the lines above a restored caret, the caret is
    /// scrolled back into view whenever it leaves it, until the user acts.
    #[test]
    fn the_restored_caret_is_followed_until_the_user_acts() {
        // (caret moved or the user scrolled, caret visible)
        assert_eq!(follow_step(false, false), Follow::Scroll);
        assert_eq!(follow_step(false, true), Follow::Keep);
        assert_eq!(follow_step(true, false), Follow::Stop);
        assert_eq!(follow_step(true, true), Follow::Stop);
    }

    /// The restored caret's scroll must not wait for GtkTextView's
    /// background line validation, which on a large file keeps an idle at
    /// HIGH_IDLE + 25 busy for seconds. Simulated: a validation idle that
    /// stays ready for 50 rounds; the scroll has to run while it is ready.
    #[test]
    fn the_caret_scroll_runs_before_line_validation_ends() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            let rounds = Arc::new(AtomicU32::new(0));
            let r = rounds.clone();
            let validation = glib::idle_source_new(
                Some("validation"),
                glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + 25),
                move || {
                    if r.fetch_add(1, Ordering::Relaxed) + 1 < 50 {
                        glib::ControlFlow::Continue
                    } else {
                        glib::ControlFlow::Break
                    }
                },
            );
            validation.attach(Some(&ctx));
            let ran_at = Rc::new(Cell::new(None));
            let (at, r) = (ran_at.clone(), rounds.clone());
            after_redraw(move || at.set(Some(r.load(Ordering::Relaxed))));
            let start = std::time::Instant::now();
            while (ran_at.get().is_none() || rounds.load(Ordering::Relaxed) < 50)
                && start.elapsed() < std::time::Duration::from_secs(10)
            {
                ctx.iteration(false);
            }
            assert_eq!(rounds.load(Ordering::Relaxed), 50, "validation ran");
            assert!(
                ran_at.get().is_some_and(|n| n < 50),
                "the scroll ran after {:?} validation rounds",
                ran_at.get()
            );
        })
        .unwrap();
        let p = glib::translate::IntoGlib::into_glib(caret_scroll_priority());
        assert!(p > glib::ffi::G_PRIORITY_HIGH_IDLE + 20, "after the redraw");
        assert!(
            p < glib::ffi::G_PRIORITY_HIGH_IDLE + 25,
            "before validation"
        );
    }

    /// Owner decision 2026-12-18 (lazy restore): a restored tab that was
    /// never shown writes back exactly the session entry it came from, at
    /// any moment, and its text, read when it is shown, is the draft or the
    /// file. Needs a display (no window is shown).
    #[test]
    fn an_unshown_restored_tab_keeps_its_session_entry() {
        use crate::session_plan::{Moment, WindowSnapshot, assemble, plan_restore};
        use lmte_session::{Session, SessionLoad, SessionTab, SessionWindow};
        gtk::test_synced(|| {
            let tmp = crate::testutil::TempDir::new("unshown");
            let store = SessionStore::open(&tmp.path().join("state")).unwrap();
            let file = tmp.path().join("a.md");
            let edited = tmp.path().join("b.md");
            std::fs::write(&file, "# A file\n\nwith text\n").unwrap();
            std::fs::write(&edited, "old text\n").unwrap();
            store.write_draft("d1", "draft over b").unwrap();
            store.write_draft("d2", "untitled draft").unwrap();
            let entry = |id: &str, path: Option<&Path>, has_draft: bool, caret: usize| SessionTab {
                id: id.into(),
                path: path.map(Path::to_path_buf),
                has_draft,
                caret,
            };
            let session = Session {
                windows: vec![SessionWindow {
                    tabs: vec![
                        entry("f0", Some(&file), false, 7),
                        entry("d1", Some(&edited), true, 3),
                        entry("d2", None, true, 5),
                        entry("e3", None, false, 0),
                    ],
                    active: 2,
                    width: 800,
                    height: 600,
                    maximized: false,
                }],
            };
            let plan = plan_restore(SessionLoad::Loaded(session.clone()));
            let tabs: Vec<Rc<Tab>> = plan.windows[0]
                .tabs
                .iter()
                .map(|rt| Tab::restored(rt, Some(store.clone())))
                .collect();
            let snapshot = || WindowSnapshot {
                tabs: tabs.iter().map(|t| t.snapshot()).collect(),
                active: 2,
                width: 800,
                height: 600,
                maximized: false,
            };
            for moment in [Moment::Running, Moment::Final] {
                assert_eq!(assemble(&[snapshot()], moment), session, "{moment:?}");
            }
            assert!(tabs.iter().all(|t| !t.is_loaded()), "nothing was built");
            let modified: Vec<bool> = tabs.iter().map(|t| t.is_modified()).collect();
            assert_eq!(modified, [false, true, true, false]);
            let titles: Vec<String> = tabs.iter().map(|t| t.title()).collect();
            assert_eq!(titles, ["a.md", "b.md", "Untitled", "Untitled"]);

            // Shown: the text and caret come back.
            assert_eq!(tabs[0].view().text(), "# A file\n\nwith text\n");
            assert!(!tabs[0].is_modified());
            assert_eq!(tabs[0].caret(), 7);
            assert_eq!(tabs[1].view().text(), "draft over b");
            assert!(tabs[1].is_modified() && tabs[1].draft_written.get());
            assert_eq!(tabs[1].caret(), 3);
            assert_eq!(tabs[2].view().text(), "untitled draft");
            assert!(tabs[2].is_modified());
            assert_eq!(tabs[3].view().text(), "");
            assert!(tabs[3].is_blank());
            // Still the same session (the shown tabs were not edited).
            assert_eq!(assemble(&[snapshot()], Moment::Running), session);
        });
    }

    /// Session restore turned off clears the drafts folder: a tab not shown
    /// yet keeps its draft in memory and shows it later.
    #[test]
    fn a_pinned_draft_survives_the_drafts_folder_being_cleared() {
        use crate::session_plan::{RestoreTab, TabSource};
        gtk::test_synced(|| {
            let tmp = crate::testutil::TempDir::new("pinned");
            let store = SessionStore::open(tmp.path()).unwrap();
            store.write_draft("p1", "keep me").unwrap();
            let rt = RestoreTab {
                id: "p1".into(),
                source: TabSource::Draft,
                caret: 2,
                recovered: false,
            };
            let tab = Tab::restored(&rt, Some(store.clone()));
            assert_eq!(tab.pinned_draft(), None, "read only when asked");
            tab.pin_draft();
            store.clear().unwrap();
            assert_eq!(tab.pinned_draft().as_deref(), Some("keep me"));
            assert!(!tab.is_loaded() && tab.is_modified());
            assert_eq!(tab.view().text(), "keep me");
            assert_eq!(tab.caret(), 2);
        });
    }

    /// Review finding 2026-12-18: a tab restored with a draft whose draft is
    /// gone and whose file can no longer be opened (1,000,001 lines) has no
    /// text of its own. Save all built its view without showing it, which
    /// left an empty buffer with the path set, and wrote "" over the file.
    /// The tab says it is unreadable before and after its view is built
    /// (the save paths refuse such a tab and close it; end to end:
    /// ci/selftest/unreadable-restore-1.txt and -2.txt).
    #[test]
    fn a_restored_tab_whose_text_is_gone_says_so() {
        use crate::session_plan::{RestoreTab, TabSource};
        gtk::test_synced(|| {
            let tmp = crate::testutil::TempDir::new("gone");
            let store = SessionStore::open(&tmp.path().join("state")).unwrap();
            let file = tmp.path().join("victim.md");
            let lines = "x\n".repeat(1_000_001);
            std::fs::write(&file, &lines).unwrap();
            let restored = |id: &str, path: &Path| {
                let rt = RestoreTab {
                    id: id.into(),
                    source: TabSource::File {
                        path: path.to_path_buf(),
                        draft: true,
                    },
                    caret: 0,
                    recovered: false,
                };
                Tab::restored(&rt, Some(store.clone()))
            };
            let tab = restored("v1", &file);
            assert!(tab.is_modified(), "listed with a draft: the unsaved dot");
            let why = tab.unreadable().expect("neither draft nor file reads");
            assert!(why.contains("1,000,000 lines"), "{why}");
            assert!(tab.is_pending(), "asking does not build the view");
            // Built without being shown, as anything that needs the text does.
            assert_eq!(tab.view().text(), "");
            assert_eq!(tab.unreadable(), Some(why), "still nothing to save");
            assert!(!tab.is_modified());
            assert_eq!(std::fs::read(&file).unwrap().len(), lines.len());

            // A readable draft or file is not refused.
            let small = tmp.path().join("small.md");
            std::fs::write(&small, "# Small\n").unwrap();
            let tab = restored("s1", &small);
            assert_eq!(tab.unreadable(), None, "the file reads (no draft)");
            assert_eq!(tab.view().text(), "# Small\n");
            assert_eq!(tab.unreadable(), None);
            store.write_draft("v2", "the draft").unwrap();
            let tab = restored("v2", &file);
            assert_eq!(tab.unreadable(), None, "the draft reads");
            assert_eq!(tab.view().text(), "the draft");
        });
    }

    fn restored_with_draft(store: &SessionStore, id: &str, file: Option<&Path>) -> Rc<Tab> {
        use crate::session_plan::{RestoreTab, TabSource};
        let source = match file {
            Some(path) => TabSource::File {
                path: path.to_path_buf(),
                draft: true,
            },
            None => TabSource::Draft,
        };
        let rt = RestoreTab {
            id: id.into(),
            source,
            caret: 0,
            recovered: false,
        };
        Tab::restored(&rt, Some(store.clone()))
    }

    /// A draft that is there but cannot be read is neither replaced nor
    /// deleted: it is moved aside, and the tab says where. Needs a display.
    #[test]
    fn an_unreadable_draft_is_kept_aside() {
        gtk::test_synced(|| {
            let tmp = crate::testutil::TempDir::new("aside");
            let store = SessionStore::open(&tmp.path().join("state")).unwrap();
            let drafts = tmp.path().join("state/drafts");
            let file = tmp.path().join("a.md");
            std::fs::write(&file, "on disk\n").unwrap();
            // A link is refused, as reading could fail for any reason.
            let text = tmp.path().join("text");
            std::fs::write(&text, "precious").unwrap();
            for id in ["f1", "u1", "p1"] {
                std::os::unix::fs::symlink(&text, drafts.join(format!("{id}.md"))).unwrap();
            }
            let kept =
                |id: &str| std::fs::read_to_string(drafts.join(format!("{id}.unreadable-1.md")));

            let tab = restored_with_draft(&store, "f1", Some(&file));
            assert_eq!(tab.view().text(), "on disk\n");
            assert_eq!(kept("f1").unwrap(), "precious");
            assert!(tab.notice.is_visible());
            assert!(tab.notice_label.text().contains("f1.unreadable-1.md"));
            store.write_draft("f1", "a new draft").unwrap();
            assert_eq!(kept("f1").unwrap(), "precious");

            // Asked twice (the long-line question), the answer is the same.
            let tab = restored_with_draft(&store, "u1", None);
            for _ in 0..2 {
                let why = tab.unreadable().expect("no text");
                assert!(why.contains("u1.unreadable-1.md"), "{why}");
                tab.forget_read();
            }
            store.delete_draft("u1").unwrap();
            assert_eq!(kept("u1").unwrap(), "precious");

            // Session restore off: the drafts folder is cleared.
            let tab = restored_with_draft(&store, "p1", Some(&file));
            tab.pin_draft();
            store.clear().unwrap();
            assert_eq!(kept("p1").unwrap(), "precious");
            assert_eq!(tab.view().text(), "on disk\n");
            assert!(tab.notice.is_visible());
        });
    }

    /// A draft over a file that now holds NUL bytes is ordinary text; one
    /// whose file cannot be read keeps its own line endings and looks up the
    /// encoding later. Needs a display.
    #[test]
    fn a_draft_can_be_edited_whatever_its_file_holds() {
        gtk::test_synced(|| {
            let tmp = crate::testutil::TempDir::new("over");
            let store = SessionStore::open(&tmp.path().join("state")).unwrap();
            let file = tmp.path().join("nul.md");
            std::fs::write(&file, b"a\0b\n").unwrap();
            store.write_draft("n1", "my text\n").unwrap();
            let tab = restored_with_draft(&store, "n1", Some(&file));
            assert_eq!(tab.view().text(), "my text\n");
            assert!(tab.is_editable() && tab.view().is_editable() && tab.is_modified());
            assert_eq!(tab.replaces.get(), Some(ReadOnlyReason::NulBytes));

            store.write_draft("c1", "one\r\ntwo\r\n").unwrap();
            let tab = restored_with_draft(&store, "c1", Some(&tmp.path().join("gone.md")));
            assert_eq!(tab.view().text(), "one\r\ntwo\r\n");
            assert!(tab.file_unread.get());
            assert_eq!(tab.line_endings.get().insert.as_str(), "\r\n");
        });
    }

    #[test]
    fn document_dir_is_the_parent_folder() {
        let tmp = crate::testutil::TempDir::new("docdir");
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(document_dir(&dir.join("a.md")), Some(canonical));
        // A bare file name resolves against the current folder.
        assert_eq!(
            document_dir(Path::new("a.md")),
            Some(std::fs::canonicalize(".").unwrap())
        );
        assert_eq!(document_dir(Path::new("/")), None);
        // A folder that does not exist is kept as written.
        let gone = dir.join("missing");
        assert_eq!(document_dir(&gone.join("x.md")), Some(gone));
    }
}
