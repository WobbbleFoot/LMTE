//! Which application a validated external link goes to (design doc "Links").
//!
//! `g_app_info_launch_default_for_uri` is never used. When no application is
//! registered for a scheme, it falls back to `g_file_query_default_handler`:
//! with gvfs installed that makes gvfsd-http fetch the URL (a network request)
//! and then launches whatever local application is the default for the
//! Content-Type the server sends back, so the remote server picks the
//! handler. Here the scheme's own handler is looked up directly and the link
//! is handed to that application only, with `g_app_info_launch_uris`, which
//! never sniffs content.
//!
//! Inside a Flatpak sandbox GIO sees none of the host's applications, so a
//! link goes to the OpenURI portal instead ([`portal`]), called directly
//! over D-Bus: nothing in between can fall back to another path. On the host,
//! xdg-desktop-portal looks up the scheme's handler and starts it with
//! `g_app_info_launch_uris` (1.22 imports `g_app_info_get_default_for_uri_scheme`
//! and `g_app_info_launch_uris`, and neither `g_app_info_launch_default_for_uri`
//! nor `g_file_query_default_handler`), so the URL is not fetched there either.

use std::path::Path;

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4 as gtk;

/// LMTE's own desktop file id. LMTE never hands a link to itself: it would
/// only refuse the URI as "not a local file" anyway.
pub const OWN_DESKTOP_ID: &str = "io.github.wobbblefoot.LMTE.desktop";

/// Why a validated external link was not handed to any application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoOpener {
    /// Nothing is registered for `x-scheme-handler/<scheme>`.
    NoHandler { scheme: String },
    /// The registered handler is LMTE itself.
    IsLmte { scheme: String },
    /// The registered handler takes only local file paths (its Exec line has
    /// `%f` or `%F` but no `%u` or `%U`), so GIO would have to turn the URL
    /// into a file first.
    NoUriSupport { scheme: String, app: String },
}

impl NoOpener {
    /// The message shown to the user.
    pub fn describe(&self) -> String {
        match self {
            NoOpener::NoHandler { scheme } => {
                format!("No application is set to open {scheme} links.")
            }
            NoOpener::IsLmte { scheme } => {
                format!("LMTE itself is set to open {scheme} links, so the link is not opened.")
            }
            NoOpener::NoUriSupport { scheme, app } => format!(
                "“{app}”, the application set to open {scheme} links, opens only files, not links."
            ),
        }
    }
}

/// Decides from the handler GIO reports for `scheme` (the desktop id, its
/// display name and whether it accepts URIs).
pub fn decide(scheme: &str, handler: Option<(&str, &str, bool)>) -> Result<(), NoOpener> {
    let scheme = scheme.to_owned();
    match handler {
        None => Err(NoOpener::NoHandler { scheme }),
        Some((id, _, _)) if id == OWN_DESKTOP_ID => Err(NoOpener::IsLmte { scheme }),
        Some((_, name, false)) => Err(NoOpener::NoUriSupport {
            scheme,
            app: name.to_owned(),
        }),
        Some(_) => Ok(()),
    }
}

/// The application to hand a link with this (lowercase) scheme to.
pub fn handler_for(scheme: &str) -> Result<gio::AppInfo, NoOpener> {
    let app = gio::AppInfo::default_for_uri_scheme(scheme);
    let facts = app.as_ref().map(|a| {
        (
            a.id().map(|s| s.to_string()).unwrap_or_default(),
            a.display_name().to_string(),
            a.supports_uris(),
        )
    });
    decide(
        scheme,
        facts
            .as_ref()
            .map(|(id, name, uris)| (id.as_str(), name.as_str(), *uris)),
    )?;
    // `decide` refuses `None`.
    app.ok_or_else(|| NoOpener::NoHandler {
        scheme: scheme.to_owned(),
    })
}

/// How a validated external link leaves LMTE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// The scheme's registered handler, through `g_app_info_launch_uris`.
    SchemeHandler,
    /// The OpenURI portal (inside a Flatpak sandbox).
    Portal,
}

/// The file every Flatpak sandbox has at its root.
pub const FLATPAK_INFO: &str = "/.flatpak-info";

/// The route for a process that is (or is not) sandboxed.
pub fn route(sandboxed: bool) -> Route {
    if sandboxed {
        Route::Portal
    } else {
        Route::SchemeHandler
    }
}

/// Whether LMTE runs inside a Flatpak sandbox. Debug builds also take
/// `LMTE_TEST_PORTAL=1`, so the self-test can drive the portal route
/// against a stand-in portal on a private bus.
pub fn sandboxed() -> bool {
    Path::new(FLATPAK_INFO).exists()
        || (cfg!(debug_assertions)
            && std::env::var_os("LMTE_TEST_PORTAL").is_some_and(|v| v == "1"))
}

/// Where an external link with this (lowercase) scheme goes, decided as
/// `App::activate_link` acts on it.
pub enum External {
    /// Inside Flatpak: the OpenURI portal ([`portal::open`]).
    Portal,
    /// The scheme's registered handler ([`launch`]).
    Handler(gio::AppInfo),
    /// Nothing may open it (the reason is shown to the user).
    Refused(NoOpener),
}

/// The route for this process, then, outside a sandbox, the scheme's own
/// handler. There is no other outcome: GIO's launch-default path is never
/// reached.
pub fn external(scheme: &str) -> External {
    match route(sandboxed()) {
        Route::Portal => External::Portal,
        Route::SchemeHandler => match handler_for(scheme) {
            Ok(app) => External::Handler(app),
            Err(why) => External::Refused(why),
        },
    }
}

/// Hands `uri` to `app` (never to the content-type fallback). `done` gets
/// the launch result.
pub fn launch(
    app: &gio::AppInfo,
    uri: &str,
    context: Option<&gio::AppLaunchContext>,
    done: impl FnOnce(Result<(), gtk::glib::Error>) + 'static,
) {
    app.launch_uris_async(&[uri], context, None::<&gio::Cancellable>, done);
}

/// `org.freedesktop.portal.OpenURI`, called directly over D-Bus.
pub mod portal {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::{gio, glib};
    use gtk4::prelude::*;

    pub const BUS_NAME: &str = "org.freedesktop.portal.Desktop";
    pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
    pub const INTERFACE: &str = "org.freedesktop.portal.OpenURI";
    pub const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";

    /// The Request object a call made with `handle_token` creates: the
    /// caller's unique bus name without the leading `:` and with `.` as `_`
    /// (portal documentation, org.freedesktop.portal.Request).
    pub fn request_path(unique_name: &str, handle_token: &str) -> String {
        let sender = unique_name.trim_start_matches(':').replace('.', "_");
        format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}")
    }

    /// What a Request's `Response` code means for the user.
    pub fn outcome(response: u32) -> Result<(), String> {
        match response {
            // 1: the user closed the portal's own chooser.
            0 | 1 => Ok(()),
            _ => Err("The system did not open the link.".into()),
        }
    }

    fn next_token() -> String {
        thread_local! {
            static N: Cell<u32> = const { Cell::new(0) };
        }
        let n = N.with(|c| {
            c.set(c.get().wrapping_add(1));
            c.get()
        });
        format!("lmte{}_{n}", std::process::id())
    }

    /// Asks the portal to open `uri` (no parent window: LMTE has no
    /// exported window handle). `done` gets the outcome of the request.
    pub fn open(uri: &str, done: impl FnOnce(Result<(), String>) + 'static) {
        let uri = uri.to_owned();
        glib::spawn_future_local(async move {
            let done = Rc::new(RefCell::new(Some(done)));
            let finish = {
                let done = done.clone();
                move |r: Result<(), String>| {
                    if let Some(f) = done.borrow_mut().take() {
                        f(r);
                    }
                }
            };
            let conn = match gio::bus_get_future(gio::BusType::Session).await {
                Ok(c) => c,
                Err(e) => return finish(Err(e.to_string())),
            };
            let token = next_token();
            let path = request_path(conn.unique_name().as_deref().unwrap_or(""), &token);
            // Subscribed before the call, so the Response cannot be missed.
            let sub: Rc<RefCell<Option<gio::SignalSubscription>>> = Rc::default();
            let s = sub.clone();
            let f = finish.clone();
            let subscription = conn.subscribe_to_signal(
                Some(BUS_NAME),
                Some(REQUEST_INTERFACE),
                Some("Response"),
                Some(&path),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let code = signal
                        .parameters
                        .try_child_value(0)
                        .and_then(|v| v.get::<u32>())
                        .unwrap_or(2);
                    f(outcome(code));
                    s.borrow_mut().take();
                },
            );
            *sub.borrow_mut() = Some(subscription);
            let options = glib::VariantDict::new(None);
            options.insert("handle_token", &token);
            // (s parent_window, s uri, a{sv} options)
            let params =
                glib::Variant::tuple_from_iter(["".to_variant(), uri.to_variant(), options.end()]);
            let reply = conn
                .call_future(
                    Some(BUS_NAME),
                    OBJECT_PATH,
                    INTERFACE,
                    "OpenURI",
                    Some(&params),
                    Some(glib::VariantTy::new("(o)").expect("a valid type")),
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
            if let Err(e) = reply {
                sub.borrow_mut().take();
                finish(Err(e.to_string()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn decisions() {
        assert_eq!(
            decide("http", None),
            Err(NoOpener::NoHandler {
                scheme: "http".into()
            })
        );
        assert_eq!(
            decide("https", Some((OWN_DESKTOP_ID, "LMTE", true))),
            Err(NoOpener::IsLmte {
                scheme: "https".into()
            })
        );
        assert_eq!(
            decide("mailto", Some(("mail.desktop", "Mail", false))),
            Err(NoOpener::NoUriSupport {
                scheme: "mailto".into(),
                app: "Mail".into()
            })
        );
        assert_eq!(
            decide("http", Some(("firefox.desktop", "Firefox", true))),
            Ok(())
        );
        assert_eq!(
            NoOpener::NoHandler {
                scheme: "http".into()
            }
            .describe(),
            "No application is set to open http links."
        );
    }

    #[test]
    fn sandboxed_links_go_to_the_portal() {
        assert_eq!(route(true), Route::Portal);
        assert_eq!(route(false), Route::SchemeHandler);
        // This test runs on the host.
        if !Path::new(FLATPAK_INFO).exists() && std::env::var_os("LMTE_TEST_PORTAL").is_none() {
            assert!(!sandboxed());
        }
    }

    #[test]
    fn portal_request_paths_and_responses() {
        assert_eq!(
            portal::request_path(":1.42", "lmte7_1"),
            "/org/freedesktop/portal/desktop/request/1_42/lmte7_1"
        );
        assert_eq!(
            portal::request_path(":1.2048.3", "t"),
            "/org/freedesktop/portal/desktop/request/1_2048_3/t"
        );
        assert_eq!(portal::outcome(0), Ok(()));
        assert_eq!(portal::outcome(1), Ok(()));
        assert!(portal::outcome(2).is_err());
    }

    /// The opener must never reach GIO's launch-default path, whose
    /// fallback fetches the URL. The needle is split so this test does not
    /// find itself.
    #[test]
    fn no_launch_default_anywhere_in_the_app() {
        let needle = ["launch_default", "_for_uri"].concat();
        for (name, src) in [
            ("app.rs", include_str!("app.rs")),
            ("opener.rs", include_str!("opener.rs")),
            ("window.rs", include_str!("window.rs")),
            ("files.rs", include_str!("files.rs")),
        ] {
            let code: String = src
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!code.contains(&needle), "{name} calls {needle}");
        }
    }

    // ---- In a private XDG environment (a child test process) -------------

    const CHILD_ENV: &str = "LMTE_TEST_OPENER_CASE";

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A private HOME/XDG tree with no applications at all, plus the handler
    /// described by `case`.
    fn private_env(case: &str) -> crate::testutil::TempDir {
        let tmp = crate::testutil::TempDir::new(&format!("opener-{case}"));
        let root = tmp.path().to_path_buf();
        for d in ["home", "data/applications", "config", "empty", "cache"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let log = root.join("opened.txt");
        let script = root.join("opener.sh");
        // The "vulkan" opener records the Vulkan loader variable it got.
        let body = if case == "vulkan" {
            format!(
                "#!/bin/sh\nprintf 'VK=%s\\n' \"${{{}-unset}}\" >> '{}'\n",
                crate::vulkan::DISABLE_VAR,
                log.display()
            )
        } else {
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n", log.display())
        };
        write(&script, &body);
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let (desktop_id, exec) = match case {
            "none" => return tmp,
            "dummy" | "portal" | "vulkan" => (
                "lmte-test-opener.desktop",
                format!("{} %u", script.display()),
            ),
            "files-only" => (
                "lmte-test-opener.desktop",
                format!("{} %f", script.display()),
            ),
            "lmte" => (OWN_DESKTOP_ID, format!("{} %U", script.display())),
            other => panic!("unknown case {other}"),
        };
        write(
            &root.join("data/applications").join(desktop_id),
            &format!(
                "[Desktop Entry]\nType=Application\nName=Test opener\nExec={exec}\n\
                 MimeType=x-scheme-handler/http;x-scheme-handler/https;x-scheme-handler/mailto;\n\
                 NoDisplay=true\n"
            ),
        );
        write(
            &root.join("config/mimeapps.list"),
            &format!(
                "[Default Applications]\nx-scheme-handler/http={desktop_id}\n\
                 x-scheme-handler/https={desktop_id}\nx-scheme-handler/mailto={desktop_id}\n"
            ),
        );
        tmp
    }

    /// Runs `child_case` in a fresh process of this test binary, with only
    /// the private tree visible to GIO (no system applications, no gvfs).
    fn run_child(case: &str) -> (crate::testutil::TempDir, String) {
        let tmp = private_env(case);
        let root = tmp.path().to_path_buf();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "opener::tests::child_case", "--nocapture"])
            .args(["--test-threads", "1"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env(CHILD_ENV, case)
            .env("HOME", root.join("home"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_DATA_DIRS", root.join("empty"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CONFIG_DIRS", root.join("empty"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("GIO_USE_VFS", "local")
            // No session bus (and no autolaunch of one).
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", root.join("no-bus").display()),
            )
            .env("LMTE_TEST_OPENER_ROOT", &root);
        if case == "portal" {
            // As inside Flatpak (debug builds only, see `sandboxed`).
            cmd.env("LMTE_TEST_PORTAL", "1");
        }
        if case == "vulkan" {
            // As set by `vulkan::limit_drivers` at start-up.
            cmd.env(crate::vulkan::DISABLE_VAR, "radeon_icd*,nouveau_icd*");
        }
        let out = cmd.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "child {case} failed:\n{text}");
        assert!(
            text.contains("1 passed"),
            "child {case} did not run:\n{text}"
        );
        (tmp, text)
    }

    /// The body run inside the child process. A no-op in a normal test run.
    #[test]
    fn child_case() {
        let Ok(case) = std::env::var(CHILD_ENV) else {
            return;
        };
        let root = PathBuf::from(std::env::var("LMTE_TEST_OPENER_ROOT").unwrap());
        match case.as_str() {
            "none" => {
                // Empty XDG_DATA_DIRS: nothing handles any scheme. The
                // link must stop here, before GIO is asked to launch it.
                for scheme in ["http", "https", "mailto"] {
                    assert!(
                        gio::AppInfo::default_for_uri_scheme(scheme).is_none(),
                        "the private environment leaks a {scheme} handler"
                    );
                    assert_eq!(
                        handler_for(scheme).err(),
                        Some(NoOpener::NoHandler {
                            scheme: scheme.into()
                        })
                    );
                }
            }
            "dummy" => {
                // On the host, a link goes to the scheme's handler.
                assert!(
                    matches!(external("https"), External::Handler(ref a)
                        if a.id().as_deref() == Some("lmte-test-opener.desktop")),
                    "an https link does not go to the scheme's handler"
                );
                let app = handler_for("https").expect("the dummy handler");
                assert_eq!(app.id().as_deref(), Some("lmte-test-opener.desktop"));
                let uri = "https://example.org/a%20b?q=1#frag";
                let ctx = glib_main_loop_launch(&app, uri, None);
                assert!(ctx.is_ok(), "launch failed: {ctx:?}");
                let got = wait_for_lines(&root.join("opened.txt"), 1);
                assert_eq!(got, format!("{uri}\n"), "the handler got the exact URI");
            }
            "portal" => {
                // Sandboxed, with a handler visible all the same: the link
                // goes to the portal, never to a local application.
                assert!(sandboxed());
                for scheme in ["http", "https", "mailto"] {
                    assert!(
                        matches!(external(scheme), External::Portal),
                        "a sandboxed {scheme} link does not go to the portal"
                    );
                }
            }
            "vulkan" => {
                // LMTE's own VK_LOADER_DRIVERS_DISABLE never reaches a link
                // handler; without the clean-up it would.
                let app = handler_for("https").expect("the dummy handler");
                let log = root.join("opened.txt");
                let plain = gio::AppLaunchContext::new();
                assert!(glib_main_loop_launch(&app, "https://example.org/", Some(&plain)).is_ok());
                assert_eq!(
                    wait_for_lines(&log, 1),
                    "VK=radeon_icd*,nouveau_icd*\n",
                    "the variable is visible to a launched handler"
                );
                let cleaned = gio::AppLaunchContext::new();
                crate::vulkan::clean_launch_env_for(&cleaned, Some("radeon_icd*,nouveau_icd*"));
                assert!(
                    glib_main_loop_launch(&app, "https://example.org/", Some(&cleaned)).is_ok()
                );
                assert_eq!(
                    wait_for_lines(&log, 2),
                    "VK=radeon_icd*,nouveau_icd*\nVK=unset\n",
                    "LMTE's value reached the handler"
                );
            }
            "files-only" => {
                assert_eq!(
                    handler_for("http").err(),
                    Some(NoOpener::NoUriSupport {
                        scheme: "http".into(),
                        app: "Test opener".into()
                    })
                );
            }
            "lmte" => {
                assert!(matches!(
                    external("mailto"),
                    External::Refused(NoOpener::IsLmte { .. })
                ));
                assert_eq!(
                    handler_for("mailto").err(),
                    Some(NoOpener::IsLmte {
                        scheme: "mailto".into()
                    })
                );
            }
            other => panic!("unknown case {other}"),
        }
    }

    /// The text of `path` once it has `lines` lines (10 s at most).
    fn wait_for_lines(path: &Path, lines: usize) -> String {
        let start = Instant::now();
        loop {
            let got = std::fs::read_to_string(path).unwrap_or_default();
            if got.lines().count() >= lines || start.elapsed() > Duration::from_secs(10) {
                return got;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Runs [`launch`] to completion on a private main context.
    fn glib_main_loop_launch(
        app: &gio::AppInfo,
        uri: &str,
        context: Option<&gio::AppLaunchContext>,
    ) -> Result<(), String> {
        let ctx = gtk::glib::MainContext::new();
        ctx.with_thread_default(|| {
            let result = std::rc::Rc::new(std::cell::RefCell::new(None));
            let r = result.clone();
            launch(app, uri, context, move |res| {
                *r.borrow_mut() = Some(res.map_err(|e| e.to_string()));
            });
            let start = Instant::now();
            while result.borrow().is_none() && start.elapsed() < Duration::from_secs(10) {
                ctx.iteration(true);
            }
            result
                .borrow_mut()
                .take()
                .unwrap_or(Err("timed out".into()))
        })
        .unwrap()
    }

    #[test]
    fn no_handler_in_an_empty_environment() {
        let (root, _) = run_child("none");
        assert!(
            !root.path().join("opened.txt").exists(),
            "something was launched"
        );
    }

    #[test]
    fn the_scheme_handler_gets_the_exact_uri() {
        let _ = run_child("dummy");
    }

    /// The decision `activate_link` acts on, in a process that counts as
    /// sandboxed: the portal, even with a scheme handler registered.
    #[test]
    fn sandboxed_links_take_the_portal_route() {
        let (root, _) = run_child("portal");
        assert!(
            !root.path().join("opened.txt").exists(),
            "something was launched"
        );
    }

    #[test]
    fn link_handlers_do_not_get_lmtes_vulkan_setting() {
        let _ = run_child("vulkan");
    }

    #[test]
    fn handlers_that_take_only_files_are_refused() {
        let (root, _) = run_child("files-only");
        assert!(!root.path().join("opened.txt").exists());
    }

    #[test]
    fn lmte_is_never_its_own_link_handler() {
        let (root, _) = run_child("lmte");
        assert!(!root.path().join("opened.txt").exists());
    }
}
