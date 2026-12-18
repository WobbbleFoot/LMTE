//! Release-safe start-up timing, gated by `LMTE_TRACE_STARTUP=1`.
//!
//! With the variable set, LMTE prints one line on stderr when the first
//! window's frame clock finishes painting its first frame (the frame clock's
//! `after-paint`):
//!
//! ```text
//! lmte-trace: startup first_frame_ms=150 main_to_frame_ms=141.2 frame_unix=1797533202.123456789 phases=main:0.0,startup:12.3,...
//! ```
//!
//! - `first_frame_ms`: from the process start (`starttime` in
//!   `/proc/self/stat`, clock ticks after boot) to that paint, against
//!   `/proc/uptime`. Both count in 10 ms steps, so this is ±10 ms.
//! - `main_to_frame_ms`: from `main()` to that paint (monotonic clock).
//! - `frame_unix`: the wall-clock time of that paint, so a launcher that
//!   notes the time just before `exec` can compute exec-to-frame exactly.
//! - `renderer`, `renderer_env`: the GSK renderer GTK picked, and
//!   `GSK_RENDERER` as LMTE got it.
//! - `vk_disable`: the `VK_LOADER_DRIVERS_DISABLE` LMTE set (crate
//!   `vulkan`), `user:<value>` when it was set before LMTE started, or
//!   `unset`.
//! - `phases`: milliseconds after `main()` at which start-up reached each
//!   named point.
//!
//! Without the variable every function here returns after one cached check.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;

pub const ENV: &str = "LMTE_TRACE_STARTUP";

static MAIN: OnceLock<Instant> = OnceLock::new();
static ON: OnceLock<bool> = OnceLock::new();

thread_local! {
    static PHASES: RefCell<Vec<(&'static str, f64)>> = const { RefCell::new(Vec::new()) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Called first thing in `main()`.
pub fn init() {
    let _ = MAIN.set(Instant::now());
    let _ = ON.set(std::env::var_os(ENV).is_some_and(|v| v == "1"));
    phase("main");
}

pub fn enabled() -> bool {
    ON.get().copied().unwrap_or(false)
}

fn since_main_ms() -> f64 {
    MAIN.get()
        .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0)
}

/// Notes that start-up reached `name`.
pub fn phase(name: &'static str) {
    if !enabled() {
        return;
    }
    let ms = since_main_ms();
    PHASES.with(|p| p.borrow_mut().push((name, ms)));
}

/// Prints `lmte-trace: <name> ms=<ms after main()>` right away (any time,
/// not only during start-up).
pub fn event(name: &str) {
    if enabled() {
        eprintln!("lmte-trace: {name} ms={:.1}", since_main_ms());
    }
}

/// Milliseconds from the process start to now, from `/proc` (10 ms steps).
pub fn process_age_ms() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    process_age_ms_from(&stat, &std::fs::read_to_string("/proc/uptime").ok()?)
}

/// [`process_age_ms`] from the text of `/proc/self/stat` and `/proc/uptime`.
pub fn process_age_ms_from(stat: &str, uptime: &str) -> Option<f64> {
    // Field 22 (starttime) counts from after the command name, which is in
    // parentheses and may itself contain spaces and parentheses.
    let after = stat.get(stat.rfind(')')? + 2..)?;
    let start_ticks: f64 = after.split(' ').nth(19)?.parse().ok()?;
    let up: f64 = uptime.split(' ').next()?.parse().ok()?;
    // USER_HZ is 100 on every Linux architecture LMTE targets.
    Some(((up - start_ticks / 100.0) * 1000.0).max(0.0))
}

/// Watches the first window given (later calls do nothing) and prints the
/// start-up line after its first painted frame.
pub fn watch_first_frame(win: &gtk::Window) {
    if !enabled() || WATCHING.with(|w| w.replace(true)) {
        return;
    }
    if win.is_realized() {
        on_realized(win);
    } else {
        let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        let h = handler.clone();
        let id = win.connect_realize(move |w| {
            if let Some(id) = h.take() {
                w.disconnect(id);
            }
            on_realized(w);
        });
        handler.set(Some(id));
    }
}

fn on_realized(win: &gtk::Window) {
    let Some(clock) = win.frame_clock() else {
        eprintln!("lmte-trace: startup no frame clock");
        return;
    };
    phase("realized");
    let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
    let h = handler.clone();
    let weak = win.downgrade();
    let id = clock.connect_after_paint(move |clock| {
        let main_ms = since_main_ms();
        let age = process_age_ms();
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        if let Some(id) = h.take() {
            clock.disconnect(id);
        }
        phase("first-frame");
        let phases = PHASES.with(|p| {
            p.borrow()
                .iter()
                .map(|(n, ms)| format!("{n}:{ms:.1}"))
                .collect::<Vec<_>>()
                .join(",")
        });
        eprintln!(
            "lmte-trace: startup first_frame_ms={} main_to_frame_ms={main_ms:.1} frame_unix={unix:.6} renderer={} renderer_env={} vk_disable={} phases={phases}",
            age.map_or("?".into(), |a| format!("{a:.0}")),
            weak.upgrade().map_or_else(|| "?".into(), |w| renderer_name(&w)),
            renderer_env(),
            vk_disable(),
        );
    });
    handler.set(Some(id));
}

/// `VK_LOADER_DRIVERS_DISABLE` as LMTE set it, `user:<value>` when it was
/// set before LMTE started, or `unset`.
fn vk_disable() -> String {
    match (
        crate::vulkan::set_value(),
        std::env::var(crate::vulkan::DISABLE_VAR),
    ) {
        (Some(v), _) => v.to_owned(),
        (None, Ok(v)) => format!("user:{v}"),
        (None, Err(_)) => "unset".into(),
    }
}

/// `GSK_RENDERER` as LMTE got it, or `unset` (LMTE never sets it).
fn renderer_env() -> String {
    std::env::var("GSK_RENDERER").unwrap_or_else(|_| "unset".into())
}

/// The GSK renderer the window ended up with (its type name, such as
/// `GskVulkanRenderer`, `GskNglRenderer` or `GskCairoRenderer`).
pub fn renderer_name(win: &gtk::Window) -> String {
    win.renderer()
        .map_or_else(|| "none".into(), |r| r.type_().name().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_age_reads_field_22_after_the_command_name() {
        // A command name with spaces and a ')' inside must not shift fields.
        let mut fields = vec!["S".to_string()];
        fields.extend((4..=21).map(|n| n.to_string()));
        fields.push("12345".into()); // field 22: starttime in ticks
        fields.extend((23..=52).map(|n| n.to_string()));
        let stat = format!("4242 (we ird) name) {}", fields.join(" "));
        // Uptime 200.00 s, start at 123.45 s: 76.55 s.
        let age = process_age_ms_from(&stat, "200.00 1000.00\n").unwrap();
        assert!((age - 76_550.0).abs() < 0.01, "{age}");
    }

    #[test]
    fn process_age_rejects_garbage_and_clamps_at_zero() {
        assert_eq!(process_age_ms_from("no parens here", "1.0 2.0"), None);
        assert_eq!(process_age_ms_from("1 (x) S 1 2", "1.0 2.0"), None);
        let mut fields = vec!["S".to_string()];
        fields.extend((4..=21).map(|n| n.to_string()));
        fields.push("50000".into()); // starts after "now"
        let stat = format!("1 (x) {}", fields.join(" "));
        assert_eq!(process_age_ms_from(&stat, "10.00 0"), Some(0.0));
        assert_eq!(process_age_ms_from(&stat, "nan-ish 0"), None);
    }
}
