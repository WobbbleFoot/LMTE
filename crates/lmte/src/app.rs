//! The application: single instance, app actions, settings and theme,
//! session restore, drafts, unsaved-changes rules at close and quit, links.

use std::cell::{Cell, Ref, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4 as gtk;

use lmte_session::{SessionStore, Settings, ViewPreference};
use lmte_view::{Appearance, LinkTarget};

use crate::persist::Persist;
use crate::session_plan::{self, Cleanup, Moment, RestoreWindow, TabSource};
use crate::shortcuts::{self, Install};
use crate::tab::Tab;
use crate::window::Window;
use crate::{dialogs, files, fonts, opener, shutdown, text, theme, trace};

pub const APP_ID: &str = "io.github.wobbblefoot.LMTE";
pub const TEST_APP_ID: &str = "io.github.wobbblefoot.LMTE.Test";
/// Environment variable that selects the isolated test instance.
pub const TEST_ENV: &str = "LMTE_TEST_INSTANCE";

/// Drafts are written this long after the last edit ...
pub const DRAFT_DELAY: Duration = Duration::from_secs(2);
/// ... and at least this often while editing continues.
pub const DRAFT_MAX_INTERVAL: Duration = Duration::from_secs(5);
/// ... or this often in a long text, whose copy takes longer.
pub const DRAFT_MAX_INTERVAL_LONG: Duration = Duration::from_secs(30);
/// Texts of more characters than this are long (1 MB takes about 10 ms to copy).
const DRAFT_LONG_CHARS: i32 = 512 * 1024;
/// The line-ending label is re-measured this long after the last edit.
const EOL_REFRESH_DELAY: Duration = Duration::from_millis(1500);
/// Buffers larger than this keep the line-ending label from open/save only
/// (copying and scanning more would cost more than a main-thread slice).
const EOL_REFRESH_MAX_CHARS: i32 = 2 * 1024 * 1024;

/// Where settings and the session live. The test instance uses its own
/// `lmte-test` folders, so even without XDG overrides it never reads,
/// rewrites or cleans up the owner's session and drafts.
pub fn storage_paths(test: bool, config_dir: &Path, state_dir: &Path) -> (PathBuf, PathBuf) {
    let name = if test { "lmte-test" } else { "lmte" };
    (
        config_dir.join(name).join("settings.ini"),
        state_dir.join(name),
    )
}

/// Application id and flags: the test instance never attaches to (or
/// becomes) the owner's running LMTE.
pub fn app_id_and_flags(test: bool) -> (&'static str, gio::ApplicationFlags) {
    if test {
        (
            TEST_APP_ID,
            gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::NON_UNIQUE,
        )
    } else {
        (APP_ID, gio::ApplicationFlags::HANDLES_OPEN)
    }
}

/// How long editing without a pause can go on before a draft is written.
fn draft_max_interval(chars: i32) -> Duration {
    if chars > DRAFT_LONG_CHARS {
        DRAFT_MAX_INTERVAL_LONG
    } else {
        DRAFT_MAX_INTERVAL
    }
}

/// Opens the session folder for this process alone. Two LMTEs would write
/// one session file and delete each other's drafts; D-Bus keeps LMTE to one
/// process, but there may be no session bus. Where no lock can be had (a full
/// or read-only disk, a file system without locks) the session still opens:
/// its drafts must come back.
fn open_store(state_dir: &Path) -> std::io::Result<(SessionStore, Option<std::fs::File>)> {
    use std::os::unix::fs::OpenOptionsExt;
    let store = SessionStore::open(state_dir)?;
    let lock = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(state_dir.join("lock"))
        .ok();
    if let Some(l) = &lock
        && matches!(l.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    {
        return Err(std::io::Error::other("another LMTE is using it"));
    }
    Ok((store, lock))
}

fn is_test_instance() -> bool {
    std::env::var_os(TEST_ENV).is_some()
}

pub fn run() -> glib::ExitCode {
    let (id, flags) = app_id_and_flags(is_test_instance());
    let app = gtk::Application::builder()
        .application_id(id)
        .flags(flags)
        // Lets GTK report a desktop-session logout through `query-end`.
        .register_session(true)
        .build();
    // File arguments are read as text before GIO turns them into GFiles:
    // `file://otherhost/x` would become the local `/x` (design doc "Files").
    app.add_main_option(
        COMMAND_LINE_FILES,
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::FilenameArray,
        "",
        Some("[FILE…]"),
    );
    app.connect_handle_local_options(handle_command_line);
    app.connect_startup(Shell::install);
    app.connect_activate(|_| {
        shell().activate();
        crate::bench::maybe_start();
        #[cfg(debug_assertions)]
        crate::selftest::maybe_start();
    });
    app.connect_open(|_, files, _| {
        shell().open_files(files);
        #[cfg(debug_assertions)]
        crate::selftest::maybe_start();
    });
    app.run()
}

/// `G_OPTION_REMAINING`: the main option that collects the file arguments.
const COMMAND_LINE_FILES: &str = "";

/// App action (`as`): show the refusal of these command-line arguments in a
/// window. A second `lmte` sends it to the running instance.
pub const REFUSED_ACTION: &str = "show-refused";
/// At most this many refused items are taken from one activation (it can
/// come from any program on the session bus).
const REFUSED_MAX: usize = 100;

/// The local side of `lmte FILE…`. Without file arguments GApplication goes
/// on as usual (activate). Otherwise each argument is checked as text: local
/// paths are handed to the running instance (or this one) as GFiles made
/// from the path, and refused arguments are reported here and never read.
fn handle_command_line(
    app: &gtk::Application,
    options: &glib::VariantDict,
) -> std::ops::ControlFlow<glib::ExitCode> {
    use std::ops::ControlFlow;
    let args: Vec<PathBuf> = options
        .lookup::<Vec<PathBuf>>(COMMAND_LINE_FILES)
        .ok()
        .flatten()
        .unwrap_or_default();
    if args.is_empty() {
        return ControlFlow::Continue(());
    }
    let cwd = std::env::current_dir().ok();
    let (paths, refused) = files::command_line_targets(&args, cwd.as_deref());
    for r in &refused {
        eprintln!("lmte: {r}: not opened, LMTE opens only local files");
    }
    if let Err(e) = app.register(None::<&gio::Cancellable>) {
        eprintln!("lmte: {e}");
        return ControlFlow::Break(glib::ExitCode::FAILURE);
    }
    if !paths.is_empty() {
        let gfiles: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
        app.open(&gfiles, "");
    }
    // The window says so too (owner decision, 2026-12-18): in the running
    // LMTE when there is one, else in this one, which then stays open.
    if !refused.is_empty() {
        app.activate_action(REFUSED_ACTION, Some(&refused.to_variant()));
    }
    ControlFlow::Break(if refused.is_empty() {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    })
}

/// Writes an app toggle's new state into Settings.
type ApplyToggle = fn(&mut Settings, bool);

thread_local! {
    static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

/// The running shell. Panics before startup (a programming error).
pub fn shell() -> Rc<Shell> {
    SHELL
        .with(|s| s.borrow().clone())
        .expect("LMTE shell not started")
}

pub struct Shell {
    pub app: gtk::Application,
    settings: RefCell<Settings>,
    settings_path: PathBuf,
    windows: RefCell<Vec<Rc<Window>>>,
    last_focused: RefCell<Weak<Window>>,
    persist: Option<Persist>,
    /// Held while this process owns the session folder.
    lock: RefCell<Option<std::fs::File>>,
    /// Why drafts are not being written, while they are not.
    drafts_failing: RefCell<Option<String>>,
    restored: Cell<bool>,
    quitting: Cell<bool>,
    css: gtk::CssProvider,
    dark: Cell<bool>,
    system_interface: Option<gio::Settings>,
    /// Inside Flatpak: the desktop's colour scheme, instead of
    /// `system_interface`.
    sandbox_scheme: Option<theme::SandboxScheme>,
    shutdown: RefCell<Option<Rc<shutdown::Guard>>>,
}

impl Shell {
    fn install(app: &gtk::Application) {
        trace::phase("startup");
        fonts::load_bundled();
        trace::phase("fonts");
        gtk::Window::set_default_icon_name(APP_ID);
        let (settings_path, state_dir) = storage_paths(
            is_test_instance(),
            &glib::user_config_dir(),
            &glib::user_state_dir(),
        );
        let opened = open_store(&state_dir).and_then(|(store, lock)| {
            let persist = Persist::start(store, |why| {
                glib::idle_add_once(move || shell().drafts_health(why));
            })?;
            Ok((persist, lock))
        });
        let (persist, lock) = match opened {
            Ok((p, l)) => (Some(p), l),
            Err(e) => {
                eprintln!("lmte: cannot use the session folder, so tabs are not restored: {e}");
                (None, None)
            }
        };
        trace::phase("session");
        let css = gtk::CssProvider::new();
        theme::install_provider(&css);
        let this = Rc::new(Self {
            app: app.clone(),
            settings: RefCell::new(Settings::load_from(&settings_path)),
            settings_path,
            windows: RefCell::new(Vec::new()),
            last_focused: RefCell::new(Weak::new()),
            persist,
            lock: RefCell::new(lock),
            drafts_failing: RefCell::new(None),
            restored: Cell::new(false),
            quitting: Cell::new(false),
            css,
            dark: Cell::new(false),
            system_interface: theme::system_interface_settings(),
            sandbox_scheme: gtk::Settings::default()
                .filter(|_| opener::sandboxed())
                .map(|s| theme::SandboxScheme::watch(&s, || shell().refresh_theme())),
            shutdown: RefCell::new(None),
        });
        SHELL.with(|s| *s.borrow_mut() = Some(this.clone()));
        trace::phase("settings");

        if let Some(sys) = &this.system_interface {
            sys.connect_changed(Some("color-scheme"), |_, _| shell().refresh_theme());
        }
        this.refresh_theme();
        if let Some(gtk_settings) = gtk::Settings::default() {
            theme::follow_gtk_scheme(&gtk_settings, || shell().dark.get());
            let keep = std::env::var_os("LMTE_ANIMATIONS");
            if !theme::keep_animations(is_test_instance(), keep.as_deref()) {
                theme::animations_off(&gtk_settings);
            }
        }
        trace::phase("theme");
        this.install_app_actions();
        for b in shortcuts::BINDINGS
            .iter()
            .filter(|b| b.install == Install::App)
        {
            app.set_accels_for_action(b.action, b.accels);
        }
        app.connect_query_end(|_| shell().save_for_logout());
        // The session manager can end LMTE without the Quit action.
        app.connect_shutdown(|_| {
            let s = shell();
            if !s.quitting.get() {
                s.save_for_logout();
            }
        });
        trace::phase("actions");
        *this.shutdown.borrow_mut() = Some(shutdown::Guard::start(|| shell().save_for_logout()));
        trace::phase("startup-done");
    }

    pub fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn install_app_actions(&self) {
        let new_window = gio::SimpleAction::new("new-window", None);
        new_window.connect_activate(|_, _| {
            let s = shell();
            let w = s.new_window();
            w.new_untitled_tab();
            w.win.present();
            s.write_session();
        });
        self.app.add_action(&new_window);
        let quit = gio::SimpleAction::new("quit", None);
        quit.connect_activate(|_, _| shell().quit());
        self.app.add_action(&quit);
        let refused = gio::SimpleAction::new(REFUSED_ACTION, Some(glib::VariantTy::STRING_ARRAY));
        refused.connect_activate(|_, param| {
            if let Some(mut items) = param.and_then(|p| p.get::<Vec<String>>()) {
                items.truncate(REFUSED_MAX);
                shell().show_refused(&items);
                #[cfg(debug_assertions)]
                crate::selftest::maybe_start();
            }
        });
        self.app.add_action(&refused);

        let s = self.settings.borrow();
        let toggles: [(&str, bool, ApplyToggle); 3] = [
            (
                "formatted",
                s.view == ViewPreference::Formatted,
                |st, on| {
                    st.view = if on {
                        ViewPreference::Formatted
                    } else {
                        ViewPreference::Syntax
                    }
                },
            ),
            ("word-wrap", s.word_wrap, |st, on| st.word_wrap = on),
            ("status-bar", s.status_bar, |st, on| st.status_bar = on),
        ];
        for (name, state, apply) in toggles {
            let action = gio::SimpleAction::new_stateful(name, None, &state.to_variant());
            action.connect_change_state(move |_, value| {
                if let Some(on) = value.and_then(|v| v.get::<bool>()) {
                    shell().update_settings(|s| apply(s, on));
                }
            });
            self.app.add_action(&action);
        }
        drop(s);
        self.sync_app_actions();
    }

    /// App toggle states and enablement from Settings.
    fn sync_app_actions(&self) {
        let s = self.settings.borrow();
        let set = |name: &str, state: bool, enabled: bool| {
            if let Some(a) = self
                .app
                .lookup_action(name)
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
            {
                a.set_state(&state.to_variant());
                a.set_enabled(enabled);
            }
        };
        set(
            "formatted",
            s.view == ViewPreference::Formatted,
            s.formatting,
        );
        set("word-wrap", s.word_wrap, true);
        set("status-bar", s.status_bar, true);
    }

    /// Changes Settings, saves them and applies them to every window.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.borrow().clone();
        let after = {
            let mut s = self.settings.borrow_mut();
            change(&mut s);
            s.clone()
        };
        if after == before {
            return;
        }
        if let Err(e) = after.save_to(&self.settings_path) {
            eprintln!("lmte: cannot save settings: {e}");
        }
        if after.session_restore != before.session_restore {
            self.session_restore_changed(after.session_restore);
        }
        if after.theme != before.theme {
            self.refresh_theme();
        }
        self.sync_app_actions();
        for w in self.windows() {
            for t in w.tabs() {
                self.configure_view(&t);
            }
            w.update_status();
            w.update_actions();
            w.sync_settings_page();
        }
    }

    fn session_restore_changed(&self, on: bool) {
        let Some(p) = &self.persist else { return };
        if on {
            for w in self.windows() {
                for t in w.tabs() {
                    if t.is_loaded() {
                        if t.is_modified() {
                            self.write_draft_now(&t);
                        }
                    } else if let Some(text) = t.pinned_draft() {
                        // A restored tab not shown yet: its draft goes back
                        // on disk as it was.
                        t.draft_written.set(true);
                        p.write_draft(&t.id, text);
                    }
                }
            }
            self.write_session();
        } else {
            self.pin_unshown_drafts();
            for w in self.windows() {
                for t in w.tabs() {
                    for slot in [&t.draft_soon, &t.draft_max] {
                        if let Some(id) = slot.borrow_mut().take() {
                            id.remove();
                        }
                    }
                    t.draft_written.set(false);
                }
            }
            p.clear();
        }
    }

    /// Before the drafts folder is cleared: restored tabs not shown yet keep
    /// their drafts in memory.
    fn pin_unshown_drafts(&self) {
        for w in self.windows() {
            for t in w.tabs() {
                t.pin_draft();
            }
        }
    }

    /// Self-test: the effective theme.
    #[cfg(debug_assertions)]
    pub fn is_dark(&self) -> bool {
        self.dark.get()
    }

    fn refresh_theme(&self) {
        let system_dark = match &self.sandbox_scheme {
            Some(s) => s.is_dark(),
            None => theme::system_prefers_dark(self.system_interface.as_ref()),
        };
        let dark = theme::is_dark(self.settings.borrow().theme, system_dark);
        self.dark.set(dark);
        theme::apply(&self.css, dark);
        for w in self.windows() {
            for t in w.tabs() {
                self.configure_view(&t);
            }
        }
    }

    /// Applies Settings, theme and the tab's zoom to its view.
    pub fn configure_view(&self, tab: &Rc<Tab>) {
        tab.set_dark(self.dark.get());
        // A restored tab not shown yet gets everything when its view is built.
        let Some(view) = tab.loaded_view() else {
            return;
        };
        let s = self.settings.borrow();
        let appearance = Appearance {
            dark: self.dark.get(),
            body_family: text::body_family(s.font_family.as_deref()),
            mono_family: text::DEFAULT_MONO_FAMILY.to_owned(),
            size_pt: s.font_size_pt,
            zoom: f64::from(tab.zoom.get()) / 100.0,
            word_wrap: s.word_wrap,
        };
        let prefer = s.formatting && s.view == ViewPreference::Formatted;
        drop(s);
        // Only real changes reach the view: each one can mean a re-layout.
        let mut applied = tab.applied.borrow_mut();
        let (old_look, old_prefer) = match applied.as_ref() {
            Some((a, p)) => (Some(a.clone()), Some(*p)),
            None => (None, None),
        };
        *applied = Some((appearance.clone(), prefer));
        drop(applied);
        if old_look.as_ref() != Some(&appearance) {
            view.set_appearance(&appearance);
        }
        if old_prefer != Some(prefer) {
            view.set_prefer_formatted(prefer);
        }
    }

    pub fn windows(&self) -> Vec<Rc<Window>> {
        self.windows.borrow().clone()
    }

    pub fn note_focused(&self, w: &Rc<Window>) {
        *self.last_focused.borrow_mut() = Rc::downgrade(w);
    }

    /// The window files open in: the active one, else the most recently
    /// focused, else the newest.
    fn target_window(&self) -> Option<Rc<Window>> {
        let windows = self.windows();
        if let Some(active) = self.app.active_window()
            && let Some(w) = windows
                .iter()
                .find(|w| w.win.upcast_ref::<gtk::Window>() == &active)
        {
            return Some(w.clone());
        }
        if let Some(w) = self.last_focused.borrow().upgrade()
            && windows.iter().any(|x| Rc::ptr_eq(x, &w))
        {
            return Some(w);
        }
        windows.last().cloned()
    }

    pub fn new_window(&self) -> Rc<Window> {
        trace::phase("window");
        let w = Window::new(&self.app);
        trace::phase("window-built");
        trace::watch_first_frame(w.win.upcast_ref());
        self.windows.borrow_mut().push(w.clone());
        self.note_focused(&w);
        if let Some(why) = self.drafts_failing.borrow().as_deref() {
            w.set_alert(Some(&text::drafts_failing(why)));
        }
        w
    }

    /// Writing drafts or the session started to fail (why), or works again.
    fn drafts_health(&self, why: Option<String>) {
        for w in self.windows() {
            w.set_alert(why.as_deref().map(text::drafts_failing).as_deref());
        }
        *self.drafts_failing.borrow_mut() = why;
    }

    fn activate(&self) {
        trace::phase("activate");
        let restored = self.ensure_restored();
        trace::phase("restored");
        match self.target_window() {
            Some(w) => {
                if !restored {
                    w.win.present();
                }
            }
            None => {
                let w = self.new_window();
                trace::phase("window-in-shell");
                w.new_untitled_tab();
                trace::phase("tab");
                w.win.present();
                trace::phase("presented");
                self.write_session();
            }
        }
    }

    fn open_files(&self, gfiles: &[gio::File]) {
        self.ensure_restored();
        let window = match self.target_window() {
            Some(w) => w,
            None => {
                let w = self.new_window();
                w.new_untitled_tab();
                w
            }
        };
        window.win.present();
        self.open_gfiles(&window, gfiles);
    }

    /// Opens native files in `window`; anything else is refused with a message.
    pub fn open_gfiles(&self, window: &Rc<Window>, gfiles: &[gio::File]) {
        let mut paths = Vec::new();
        let mut refused = Vec::new();
        for f in gfiles {
            match files::native_path(f) {
                Some(p) => paths.push(p),
                None => refused.push(f.uri().to_string()),
            }
        }
        self.open_checked(window, paths, refused);
    }

    /// Command-line arguments that were refused: a window (the target
    /// window, or a new one with an Untitled tab) shows why.
    pub fn show_refused(&self, refused: &[String]) {
        if refused.is_empty() {
            return;
        }
        self.ensure_restored();
        let window = match self.target_window() {
            Some(w) => w,
            None => {
                let w = self.new_window();
                w.new_untitled_tab();
                self.write_session();
                w
            }
        };
        window.win.present();
        report_refused(&window, refused);
    }

    /// Opens `paths` (already checked as local) in `window` and reports
    /// `refused` (shown as given; nothing is read for them).
    pub fn open_checked(&self, window: &Rc<Window>, paths: Vec<PathBuf>, refused: Vec<String>) {
        if !refused.is_empty() {
            report_refused(window, &refused);
        }
        if !paths.is_empty() {
            let w = window.clone();
            glib::spawn_future_local(async move {
                files::open_paths(w, paths, files::LongLines::Ask).await;
            });
        }
    }

    /// The window and tab showing `path`, if any (compared canonically).
    pub fn find_open(&self, path: &Path) -> Option<(Rc<Window>, Rc<Tab>)> {
        let want = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        for w in self.windows() {
            for t in w.tabs() {
                if t.canonical().as_deref() == Some(want.as_path()) {
                    return Some((w, t));
                }
            }
        }
        None
    }

    /// What a link activation does (design doc "Links").
    pub fn activate_link(&self, window: &Rc<Window>, tab: &Rc<Tab>, target: &LinkTarget) {
        match target {
            LinkTarget::External { uri, scheme } => {
                // Only the portal (inside Flatpak) or the scheme's own
                // handler, never GIO's launch-default path: with no handler
                // registered, that path fetches the URL and lets the server's
                // Content-Type pick an application.
                let app = match opener::external(scheme.as_str()) {
                    opener::External::Portal => {
                        // The OpenURI portal picks the host's handler for
                        // the scheme.
                        let parent = window.win.clone();
                        let shown = uri.clone();
                        opener::portal::open(uri, move |result| {
                            if let Err(e) = result {
                                dialogs::error(
                                    parent.upcast_ref(),
                                    "Cannot open the link",
                                    &format!("{shown}\n{e}"),
                                );
                            }
                        });
                        return;
                    }
                    opener::External::Handler(app) => app,
                    opener::External::Refused(why) => {
                        dialogs::error(
                            window.win.upcast_ref(),
                            "Cannot open the link",
                            &format!("{uri}\n{}", why.describe()),
                        );
                        return;
                    }
                };
                let context = WidgetExt::display(&window.win).app_launch_context();
                // The handler gets the user's Vulkan setup, not LMTE's.
                crate::vulkan::clean_launch_env(&context);
                let parent = window.win.clone();
                let shown = uri.clone();
                opener::launch(&app, uri, Some(context.upcast_ref()), move |result| {
                    if let Err(e) = result {
                        dialogs::error(
                            parent.upcast_ref(),
                            "Cannot open the link",
                            &format!("{shown}\n{e}"),
                        );
                    }
                });
            }
            LinkTarget::LocalFile { path, fragment } => {
                let w = window.clone();
                let path = path.clone();
                let fragment = fragment.clone();
                glib::spawn_future_local(async move {
                    let opened = files::open_paths(w, vec![path], files::LongLines::Ask).await;
                    if let (Some(t), Some(frag)) = (opened, fragment) {
                        // After the first parse of a freshly opened file.
                        glib::timeout_add_local_once(Duration::from_millis(200), move || {
                            if let Some(v) = t.loaded_view() {
                                v.scroll_to_anchor(&frag);
                            }
                        });
                    }
                });
            }
            LinkTarget::Anchor { fragment } => {
                tab.view().scroll_to_anchor(fragment);
            }
            LinkTarget::Refused { .. } => {}
        }
    }

    // ---- Session and drafts -------------------------------------------------

    fn restore_on(&self) -> bool {
        self.persist.is_some() && self.settings.borrow().session_restore
    }

    /// Writes the session file (session restore on, not quitting).
    pub fn write_session(&self) {
        if !self.restore_on() || self.quitting.get() {
            return;
        }
        self.queue_session(Moment::Running);
    }

    fn queue_session(&self, moment: Moment) {
        let Some(p) = &self.persist else { return };
        let snapshots: Vec<_> = self
            .windows()
            .iter()
            .filter(|w| !w.closing.get())
            .map(|w| w.snapshot())
            .collect();
        p.save_session(session_plan::assemble(&snapshots, moment));
    }

    /// Buffer changed: schedule the draft (2 s after the last edit, at
    /// least every 5 s) and the line-ending re-check.
    ///
    /// GtkTextBuffer emits `changed` before it sets `modified`, so the first
    /// edit of a clean tab is not modified yet here; the timer checks.
    pub fn tab_changed(&self, tab: &Rc<Tab>) {
        self.schedule_eol_refresh(tab);
        if !self.restore_on() {
            return;
        }
        if let Some(id) = tab.draft_soon.borrow_mut().take() {
            id.remove();
        }
        let t = Rc::downgrade(tab);
        let id = glib::timeout_add_local_once(DRAFT_DELAY, move || {
            if let Some(tab) = t.upgrade() {
                tab.draft_soon.borrow_mut().take();
                shell().write_draft_now(&tab);
            }
        });
        *tab.draft_soon.borrow_mut() = Some(id);
        if tab.draft_max.borrow().is_none() {
            let t = Rc::downgrade(tab);
            let interval = draft_max_interval(tab.buffer().char_count());
            let id = glib::timeout_add_local_once(interval, move || {
                if let Some(tab) = t.upgrade() {
                    tab.draft_max.borrow_mut().take();
                    shell().write_draft_now(&tab);
                }
            });
            *tab.draft_max.borrow_mut() = Some(id);
        }
    }

    fn schedule_eol_refresh(&self, tab: &Rc<Tab>) {
        if tab.buffer().char_count() > EOL_REFRESH_MAX_CHARS {
            return;
        }
        if let Some(id) = tab.eol_timer.borrow_mut().take() {
            id.remove();
        }
        let t = Rc::downgrade(tab);
        let id = glib::timeout_add_local_once(EOL_REFRESH_DELAY, move || {
            let Some(tab) = t.upgrade() else { return };
            tab.eol_timer.borrow_mut().take();
            tab.refresh_line_endings(&tab.view().text());
            if let Some(w) = tab.window.borrow().upgrade() {
                w.update_status();
            }
        });
        *tab.eol_timer.borrow_mut() = Some(id);
    }

    /// Writes the tab's draft now (if it is modified). Before a tab's first
    /// draft the session file is written so that it lists the draft.
    fn write_draft_now(&self, tab: &Rc<Tab>) {
        for slot in [&tab.draft_soon, &tab.draft_max] {
            if let Some(id) = slot.borrow_mut().take() {
                id.remove();
            }
        }
        let Some(p) = &self.persist else { return };
        let Some(view) = tab.loaded_view() else {
            return;
        };
        if !self.settings.borrow().session_restore || !tab.is_modified() {
            return;
        }
        if !tab.draft_written.get() {
            tab.draft_written.set(true);
            self.queue_session(Moment::Running);
        }
        p.write_draft(&tab.id, view.text());
    }

    /// The buffer went back to unmodified (saved, or undone to the save
    /// point): its draft is no longer needed.
    pub fn tab_modified_changed(&self, tab: &Rc<Tab>) {
        if tab.is_modified() {
            return;
        }
        for slot in [&tab.draft_soon, &tab.draft_max] {
            if let Some(id) = slot.borrow_mut().take() {
                id.remove();
            }
        }
        if tab.draft_written.replace(false)
            && let Some(p) = &self.persist
        {
            p.delete_draft(&tab.id);
            self.write_session();
        }
    }

    /// After a successful save.
    pub fn tab_saved(&self, tab: &Rc<Tab>) {
        self.tab_modified_changed(tab);
        self.write_session();
    }

    /// A tab is closing for good: its draft goes.
    pub fn forget_tab(&self, tab: &Rc<Tab>) {
        tab.cancel_timers();
        if tab.draft_written.replace(false)
            && let Some(p) = &self.persist
        {
            p.delete_draft(&tab.id);
        }
    }

    /// Logout and shutdown: whatever the session restore setting says, so
    /// unsaved text survives them. There is no time to ask anything.
    fn save_for_logout(&self) {
        if let Err(why) = self.save_for_exit() {
            eprintln!("lmte: unsaved text may be lost: {why}");
        }
    }

    /// Writes every draft and the session and waits for the disk. An error:
    /// something is not on disk, and why.
    fn save_for_exit(&self) -> Result<(), String> {
        let Some(p) = &self.persist else {
            return Ok(());
        };
        // Ended before it showed anything (`--gapplication-service` that
        // nobody calls): what the last LMTE left stays.
        if !self.restored.get() {
            return Ok(());
        }
        for w in self.windows() {
            for t in w.tabs() {
                t.cancel_timers();
                let Some(view) = t.loaded_view() else {
                    // A restored tab not shown yet: its draft stays as it
                    // is on disk, or comes back from memory.
                    if let Some(text) = t.pinned_draft() {
                        t.draft_written.set(true);
                        p.write_draft(&t.id, text);
                    }
                    continue;
                };
                if t.is_modified() {
                    t.draft_written.set(true);
                    p.write_draft(&t.id, view.text());
                } else if t.draft_written.replace(false) {
                    p.delete_draft(&t.id);
                }
            }
        }
        self.queue_session(Moment::Final);
        p.flush()
    }

    fn ensure_restored(&self) -> bool {
        if self.restored.replace(true) {
            return false;
        }
        let Some(p) = &self.persist else { return false };
        let load = session_plan::adopt_drafts(p.store().load(), &p.store().dir().join("drafts"));
        let plan = session_plan::plan_restore(load);
        let mut lost = Vec::new();
        let mut created = false;
        for rw in &plan.windows {
            if let Some(w) = self.restore_window(rw, p.store(), &mut lost) {
                w.win.present();
                created = true;
            }
        }
        match plan.cleanup {
            Cleanup::RemoveUnlisted(session) => {
                if let Err(e) = p.store().remove_unlisted_drafts(&session) {
                    eprintln!("lmte: cannot remove old drafts: {e}");
                }
            }
            Cleanup::KeepAll | Cleanup::None => {}
        }
        if self.settings.borrow().session_restore {
            if created {
                self.write_session();
            }
        } else {
            // Restore is off: what was on disk came from a logout or
            // shutdown save. It is open again now, so the files can go;
            // tabs not shown yet keep their drafts in memory.
            self.pin_unshown_drafts();
            for w in self.windows() {
                for t in w.tabs() {
                    t.draft_written.set(false);
                }
            }
            p.clear();
        }
        if !lost.is_empty()
            && let Some(w) = self.target_window()
        {
            dialogs::error(
                w.win.upcast_ref(),
                "Some tabs could not be reopened",
                &lost.join("\n"),
            );
        }
        created
    }

    /// Recreates one window of the session. Only the active tab is read now;
    /// the others come back with their titles and their modified and draft
    /// state, and read their text when first shown (owner decision,
    /// 2026-12-18). A file tab whose file is gone and that has no draft is
    /// left out and listed in `lost`, as before.
    fn restore_window(
        &self,
        rw: &RestoreWindow,
        store: &SessionStore,
        lost: &mut Vec<String>,
    ) -> Option<Rc<Window>> {
        let mut tabs = Vec::new();
        let mut active = None;
        for (i, rt) in rw.tabs.iter().enumerate() {
            if let TabSource::File { path, draft: false } = &rt.source
                && let Err(e) = std::fs::metadata(path)
            {
                lost.push(format!("{}: {e}", path.display()));
                continue;
            }
            if i == rw.active || active.is_none() {
                active = Some(tabs.len());
            }
            tabs.push(Tab::restored(rt, Some(store.clone())));
        }
        trace::phase("restore:tabs");
        if tabs.is_empty() {
            return None;
        }
        let w = self.new_window();
        if rw.width > 0 && rw.height > 0 {
            w.win.set_default_size(rw.width, rw.height);
        }
        if rw.maximized {
            w.win.maximize();
        }
        for t in &tabs {
            w.add_tab(t, None);
        }
        // The active tab is shown now and reads its text right after the
        // first frame (a long line asks then).
        let active = active.unwrap_or(0).min(tabs.len() - 1);
        w.activate_restored(&tabs[active]);
        Some(w)
    }

    // ---- Closing and quitting -----------------------------------------------

    /// The titlebar close button or File > Close window.
    pub fn request_close_window(&self, window: &Rc<Window>) {
        let open = self.windows().iter().filter(|w| !w.closing.get()).count();
        if open <= 1 {
            self.quit();
            return;
        }
        let window = window.clone();
        glib::spawn_future_local(async move {
            if !confirm_unsaved(&window, || window.tabs(), None).await {
                return;
            }
            let s = shell();
            for t in window.tabs() {
                s.forget_tab(&t);
            }
            s.destroy_window(&window);
            s.write_session();
        });
    }

    /// A window whose last tab was closed.
    pub fn close_empty_window(&self, window: &Rc<Window>) {
        let others = self
            .windows()
            .iter()
            .filter(|w| !w.closing.get() && !Rc::ptr_eq(w, window))
            .count();
        if others == 0 {
            self.quit();
        } else {
            self.destroy_window(window);
            self.write_session();
        }
    }

    fn destroy_window(&self, window: &Rc<Window>) {
        window.closing.set(true);
        self.windows.borrow_mut().retain(|w| !Rc::ptr_eq(w, window));
        for t in window.tabs() {
            t.cancel_timers();
        }
        window.win.destroy();
    }

    /// File > Exit, closing the last window. With session restore on it never
    /// asks: every window comes back on the next launch. Without it, or when
    /// the unsaved text could not be written, one prompt lists every unsaved
    /// tab.
    pub fn quit(&self) {
        if self.quitting.get() {
            return;
        }
        let mut failed = None;
        if self.restore_on() {
            match self.save_for_exit() {
                Ok(()) => {
                    self.finish_quit();
                    return;
                }
                Err(why) => failed = Some(why),
            }
        }
        let Some(parent) = self.target_window() else {
            self.finish_quit();
            return;
        };
        self.quitting.set(true);
        glib::spawn_future_local(async move {
            let all =
                || -> Vec<Rc<Tab>> { shell().windows().iter().flat_map(|w| w.tabs()).collect() };
            let ok = confirm_unsaved(&parent, all, failed.as_deref()).await;
            let s = shell();
            if ok {
                // Everything was saved: the session that could not be
                // written before may be now. (Discarded text is not kept.)
                if failed.is_some() && all().iter().all(|t| !t.is_modified()) {
                    s.save_for_logout();
                }
                s.finish_quit();
            } else {
                s.quitting.set(false);
                s.write_session();
            }
        });
    }

    fn finish_quit(&self) {
        self.quitting.set(true);
        if !self.settings.borrow().session_restore
            && let Some(p) = &self.persist
        {
            // Leftovers of a logout or shutdown save that was then cancelled.
            p.clear();
            let _ = p.flush();
        }
        for w in self.windows() {
            self.destroy_window(&w);
        }
        // The next LMTE may start before this process has ended.
        self.lock.borrow_mut().take();
        self.app.quit();
    }
}

/// "LMTE can't open “…”" with the reason, for files that are not local.
fn report_refused(window: &Rc<Window>, refused: &[String]) {
    let (message, detail) = text::refusal_message(refused);
    dialogs::error(window.win.upcast_ref(), &message, &detail);
}

/// Save all / Discard all / Cancel for the unsaved tabs among `tabs`.
/// `failed`: why they cannot simply be kept for the next start. Returns true
/// when closing may go on.
async fn confirm_unsaved(
    parent: &Rc<Window>,
    tabs: impl Fn() -> Vec<Rc<Tab>>,
    failed: Option<&str>,
) -> bool {
    let unsaved: Vec<Rc<Tab>> = tabs().into_iter().filter(|t| t.is_modified()).collect();
    if unsaved.is_empty() {
        return true;
    }
    let titles: Vec<String> = unsaved.iter().map(|t| t.title()).collect();
    let (message, mut detail) = text::unsaved_prompt(&titles);
    if let Some(why) = failed {
        detail = format!("{}\n\n{detail}", text::drafts_failing(why));
    }
    let choice = dialogs::choose(
        parent.win.upcast_ref(),
        &message,
        &detail,
        &["Save all", "Discard all", "Cancel"],
        2,
        0,
    )
    .await;
    match choice {
        0 => {
            // Text typed while the files were written is not in them.
            files::save_tabs(parent, &unsaved).await && tabs().iter().all(|t| !t.is_modified())
        }
        1 => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_ids() {
        let (id, flags) = app_id_and_flags(false);
        assert_eq!(id, "io.github.wobbblefoot.LMTE");
        assert!(flags.contains(gio::ApplicationFlags::HANDLES_OPEN));
        assert!(!flags.contains(gio::ApplicationFlags::NON_UNIQUE));
        let (id, flags) = app_id_and_flags(true);
        assert_eq!(id, "io.github.wobbblefoot.LMTE.Test");
        assert!(flags.contains(gio::ApplicationFlags::HANDLES_OPEN));
        assert!(flags.contains(gio::ApplicationFlags::NON_UNIQUE));
        assert!(gio::Application::id_is_valid(APP_ID));
        assert!(gio::Application::id_is_valid(TEST_APP_ID));
    }

    #[test]
    fn test_instance_storage_is_separate() {
        let (cfg, state) = (Path::new("/c"), Path::new("/s"));
        assert_eq!(
            storage_paths(false, cfg, state),
            (
                PathBuf::from("/c/lmte/settings.ini"),
                PathBuf::from("/s/lmte")
            )
        );
        let (test_settings, test_state) = storage_paths(true, cfg, state);
        assert_eq!(test_settings, PathBuf::from("/c/lmte-test/settings.ini"));
        assert_eq!(test_state, PathBuf::from("/s/lmte-test"));
        // The real paths match lmte-session's defaults.
        let (real_settings, real_state) =
            storage_paths(false, &glib::user_config_dir(), &glib::user_state_dir());
        assert_eq!(real_settings, Settings::default_path());
        assert_eq!(real_state, glib::user_state_dir().join("lmte"));
    }

    #[test]
    fn draft_timing_matches_the_design() {
        assert_eq!(DRAFT_DELAY, Duration::from_secs(2));
        assert_eq!(draft_max_interval(100), Duration::from_secs(5));
        assert_eq!(draft_max_interval(2_000_000), Duration::from_secs(30));
    }

    /// Only one process works in a session folder.
    #[test]
    fn the_session_folder_is_locked() {
        let tmp = crate::testutil::TempDir::new("lock");
        let (_store, lock) = open_store(tmp.path()).unwrap();
        let e = open_store(tmp.path()).expect_err("in use");
        assert!(e.to_string().contains("another LMTE"), "{e}");
        assert!(lock.is_some());
        drop(lock);
        open_store(tmp.path()).unwrap();
        // No lock file can be made: the session opens all the same.
        std::fs::remove_file(tmp.path().join("lock")).unwrap();
        std::fs::create_dir(tmp.path().join("lock")).unwrap();
        assert!(open_store(tmp.path()).unwrap().1.is_none());
    }

    /// What `lmte ARG…` opens, the way [`handle_command_line`] checks it.
    fn commandline_paths(args: &[&str]) -> (Vec<PathBuf>, Vec<String>) {
        let args: Vec<PathBuf> = args.iter().map(PathBuf::from).collect();
        files::command_line_targets(&args, Some(Path::new("/home/u/notes")))
    }

    #[test]
    fn only_native_paths_from_the_command_line() {
        let (paths, refused) = commandline_paths(&[
            "/tmp/a.md",
            "https://example.org/x.md",
            "sftp://host/x.md",
            "file:///tmp/b.md",
            "file://localhost/tmp/c.md",
            // GIO keeps only the path of these (`/tmp/x.md`, `/etc/hostname`,
            // `/share/notes.md`) and would open a same-named local file.
            "file://evil.example/tmp/x.md",
            "file://192.0.2.7/etc/hostname",
            "file://fileserver/share/notes.md",
            "FILE://fileserver/share/notes.md",
            "smb://fileserver/share/notes.md",
            "relative/d.md",
            "e.md",
        ]);
        assert_eq!(
            paths,
            [
                PathBuf::from("/tmp/a.md"),
                PathBuf::from("/tmp/b.md"),
                PathBuf::from("/tmp/c.md"),
                PathBuf::from("/home/u/notes/relative/d.md"),
                PathBuf::from("/home/u/notes/e.md"),
            ]
        );
        assert_eq!(
            refused,
            [
                "https://example.org/x.md",
                "sftp://host/x.md",
                "file://evil.example/tmp/x.md",
                "file://192.0.2.7/etc/hostname",
                "file://fileserver/share/notes.md",
                "FILE://fileserver/share/notes.md",
                "smb://fileserver/share/notes.md",
            ]
        );
    }

    /// The GFile route the app used before: GIO turns a remote-host `file:`
    /// URI into a native local file, so only a check on the text can
    /// refuse it. If this ever stops holding, the text check is still right.
    #[test]
    fn gio_drops_the_host_of_a_file_uri() {
        let f = gio::File::for_commandline_arg("file://fileserver/share/notes.md");
        if files::native_path(&f).is_some() {
            assert_eq!(f.uri().as_str(), "file:///share/notes.md");
        }
        assert!(
            files::command_line_target(
                std::ffi::OsStr::new("file://fileserver/share/notes.md"),
                None
            )
            .is_err()
        );
    }
}
