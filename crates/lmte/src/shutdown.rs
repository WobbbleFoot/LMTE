//! Saving drafts and the session before the system goes down.
//!
//! The design asks for SIGTERM and SIGHUP handlers through
//! `glib::unix_signal_add_local`. glib 0.22 no longer has that function (it
//! moved to the separate `glib-unix` crate, which is not a dependency), and
//! `unsafe` is denied, so a signal handler cannot be installed. Until that
//! crate is approved, two safe mechanisms cover the planned ends of a session:
//!
//! - systemd-logind: LMTE takes a "delay" inhibitor for shutdown over the
//!   system D-Bus (a Unix socket, no network) and writes everything when
//!   `PrepareForShutdown(true)` arrives, then releases the inhibitor. When
//!   the shutdown is cancelled it takes a new one.
//! - GtkApplication's `query-end` (logout), connected in app.rs. GTK 4.22 and
//!   later hear of a logout only through the desktop portal.
//!
//! A plain `kill -TERM`, or a compositor that exits, still ends LMTE at once;
//! drafts are then at most the draft interval old, as after a crash.
//! ci/selftest/logout.txt tests both ways against a stand-in.

use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4 as gtk;

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// Keeps the inhibitor and the signal subscription alive.
#[derive(Default)]
pub struct Guard {
    fd: RefCell<Option<OwnedFd>>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl Guard {
    /// Starts in the background; `on_shutdown` runs when logind announces a
    /// shutdown. Failures (no system bus, no logind) are silent.
    pub fn start(on_shutdown: impl Fn() + 'static) -> Rc<Self> {
        let guard = Rc::new(Self::default());
        let g = Rc::downgrade(&guard);
        let on_shutdown = Rc::new(on_shutdown);
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let Some(guard) = g.upgrade() else { return };
            let w = Rc::downgrade(&guard);
            let cb = on_shutdown.clone();
            let sub = bus.subscribe_to_signal(
                Some(LOGIND),
                Some(LOGIND_MANAGER),
                Some("PrepareForShutdown"),
                Some(LOGIND_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some((starting,)) = signal.parameters.get::<(bool,)>() else {
                        return;
                    };
                    let Some(g) = w.upgrade() else { return };
                    if starting {
                        cb();
                        // Releasing the inhibitor lets the shutdown go on.
                        g.fd.borrow_mut().take();
                    } else if g.fd.borrow().is_none() {
                        let bus = signal.connection.clone();
                        glib::spawn_future_local(async move { g.take_inhibitor(&bus).await });
                    }
                },
            );
            *guard.subscription.borrow_mut() = Some(sub);
            guard.take_inhibitor(&bus).await;
        });
        guard
    }

    async fn take_inhibitor(&self, bus: &gio::DBusConnection) {
        let args = (
            "shutdown",
            "LMTE",
            "Saving unsaved text and open tabs",
            "delay",
        )
            .to_variant();
        let reply = bus
            .call_with_unix_fd_list_future(
                Some(LOGIND),
                LOGIND_PATH,
                LOGIND_MANAGER,
                "Inhibit",
                Some(&args),
                Some(glib::VariantTy::new("(h)").expect("valid type")),
                gio::DBusCallFlags::NONE,
                5000,
                None::<&gio::UnixFDList>,
            )
            .await;
        let Ok((value, Some(fds))) = reply else {
            return;
        };
        let Some((handle,)) = value.get::<(glib::variant::Handle,)>() else {
            return;
        };
        if let Ok(fd) = fds.get(handle.0) {
            *self.fd.borrow_mut() = Some(fd);
        }
    }
}
