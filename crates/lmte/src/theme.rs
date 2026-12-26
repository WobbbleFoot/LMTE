//! Colour tokens (DESIGN.md), the chrome CSS and the theme choice.
//!
//! The CSS in `style.css` names tokens as `@token`; [`chrome_css`] replaces
//! them with the light or dark value. One `CssProvider` per display is
//! reloaded on a theme change.
//!
//! Theme: Light and Dark set GTK's own colour scheme to match. System
//! reads `org.gnome.desktop.interface color-scheme` through `gio::Settings`
//! when that schema is installed (and follows its changes), and is light
//! otherwise. Inside Flatpak that schema only has its default, so there the
//! desktop's settings portal says ([`SandboxScheme`]). GTK's own widgets are switched with [`set_gtk_scheme`]:
//! `gtk-interface-color-scheme` when the running GTK (4.20+) has it, found by
//! name at run time, else the 4.18 `gtk-application-prefer-dark-theme`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use gtk4 as gtk;

use lmte_session::Theme;

const STYLE: &str = include_str!("style.css");

/// (token, light, dark). Names match `@token` in style.css.
pub const TOKENS: &[(&str, &str, &str)] = &[
    ("surface", "#FFFFFF", "#1C1C1B"),
    ("chrome", "#F3F3F1", "#252524"),
    ("chrome_hover", "#E8E8E5", "#2F2F2D"),
    ("text", "#1B1B1A", "#E8E8E4"),
    ("muted", "#5C5C58", "#A6A6A0"),
    ("marker", "#6E6E69", "#8F8F89"),
    ("accent", "#1D5FA8", "#74ADEB"),
    ("selection_alpha", "0.22", "0.30"),
    // Light `line` is #8A8A84, as in lmte-view's tokens: DESIGN.md's #8C8C86
    // is 2.99:1 on the IMPORTANT and CAUTION callout tints.
    ("line", "#8A8A84", "#76766F"),
    ("code_bg", "#F5F5F2", "#262625"),
    ("quote_bg", "#F6F6F4", "#232322"),
    ("warning", "#8A5A00", "#D9A53C"),
];

/// style.css with every `@token` replaced. Unknown tokens are left in place
/// (a test makes sure there are none).
pub fn chrome_css(dark: bool) -> String {
    substitute(STYLE, dark)
}

fn substitute(css: &str, dark: bool) -> String {
    let mut out = String::with_capacity(css.len() + 256);
    let mut rest = css;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..len];
        match TOKENS.iter().find(|(n, _, _)| *n == name) {
            Some((_, light, dark_v)) => out.push_str(if dark { dark_v } else { light }),
            None => {
                out.push('@');
                out.push_str(name);
            }
        }
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

/// Whether the effective theme is dark.
pub fn is_dark(theme: Theme, system_prefers_dark: bool) -> bool {
    match theme {
        Theme::Light => false,
        Theme::Dark => true,
        Theme::System => system_prefers_dark,
    }
}

/// The GNOME interface settings, when the schema with `color-scheme` is
/// installed. Never created otherwise (`gio::Settings::new` aborts on a
/// missing schema).
pub fn system_interface_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    let schema = source.lookup("org.gnome.desktop.interface", true)?;
    if !schema.has_key("color-scheme") {
        return None;
    }
    Some(gio::Settings::new_full(
        &schema,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

pub fn system_prefers_dark(settings: Option<&gio::Settings>) -> bool {
    settings.is_some_and(|s| s.string("color-scheme") == "prefer-dark")
}

/// The desktop's colour scheme inside a Flatpak sandbox. GTK (4.20 and later;
/// the runtime has it) has read it from the settings portal by the time LMTE
/// starts; the portal's signal says when it changes. Nothing here waits.
pub struct SandboxScheme {
    dark: Rc<Cell<bool>>,
    _subscription: Rc<RefCell<Option<gio::SignalSubscription>>>,
}

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";

impl SandboxScheme {
    /// Call before [`set_gtk_scheme`] writes GTK's setting. `on_change` runs
    /// after each change.
    pub fn watch(settings: &gtk::Settings, on_change: impl Fn() + 'static) -> Self {
        let this = Self {
            dark: Rc::new(Cell::new(gtk_scheme(settings).is_some_and(|n| n == "dark"))),
            _subscription: Rc::default(),
        };
        let dark = this.dark.clone();
        let slot = Rc::downgrade(&this._subscription);
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let Some(slot) = slot.upgrade() else { return };
            *slot.borrow_mut() = Some(bus.subscribe_to_signal(
                Some(PORTAL),
                Some(PORTAL_SETTINGS),
                Some("SettingChanged"),
                Some(PORTAL_PATH),
                Some(PORTAL_NAMESPACE),
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    if let Some(now) = portal_scheme_is_dark(signal.parameters)
                        && dark.replace(now) != now
                    {
                        on_change();
                    }
                },
            ));
        });
        this
    }

    pub fn is_dark(&self) -> bool {
        self.dark.get()
    }
}

const PORTAL_NAMESPACE: &str = "org.freedesktop.appearance";

/// The scheme in a `SettingChanged(namespace, key, value)` of the settings
/// portal; `None` when it is about something else. 1 is dark, 2 light, and 0
/// no preference.
pub fn portal_scheme_is_dark(parameters: &glib::Variant) -> Option<bool> {
    let (namespace, key, value) = parameters.get::<(String, String, glib::Variant)>()?;
    if namespace != PORTAL_NAMESPACE || key != "color-scheme" {
        return None;
    }
    value.get::<u32>().map(|v| v == 1)
}

/// The value of `gtk-interface-color-scheme`, when this GTK has it.
fn gtk_scheme(settings: &gtk::Settings) -> Option<String> {
    settings.find_property(SCHEME)?;
    glib::EnumValue::from_value(&settings.property_value(SCHEME)).map(|(_, v)| v.nick().to_owned())
}

/// Loads the CSS for `dark` into `provider` and sets GTK's own colour scheme
/// to match, so GTK-drawn parts (window controls, menus, dialogs, entries)
/// never come out dark on LMTE's light chrome or the other way round.
pub fn apply(provider: &gtk::CssProvider, dark: bool) {
    provider.load_from_string(&chrome_css(dark));
    crate::trace::phase("theme:css");
    if let Some(settings) = gtk::Settings::default() {
        set_gtk_scheme(&settings, dark);
    }
}

/// GTK 4.20 and later follow the desktop's colour scheme (from the settings
/// portal) through `gtk-interface-color-scheme`, and the 4.18 setting
/// `gtk-application-prefer-dark-theme` can only force dark, never light. So
/// the newer property is set when this GTK has it (found at run time; the
/// 4.18 bindings have no typed setter), and the older one otherwise.
/// Returns which property was used.
///
/// Each write reloads GTK's theme style sheet (13 ms at start-up on the
/// T480), so the newer property is written only when its value would
/// render the other scheme ([`scheme_matches`]); [`follow_gtk_scheme`]
/// writes it again if the desktop later changes it to the other one.
pub fn set_gtk_scheme(settings: &gtk::Settings, dark: bool) -> &'static str {
    if let Some(pspec) = settings.find_property(SCHEME)
        && let Some(class) = glib::EnumClass::with_type(pspec.value_type())
        && let Some(value) = class.to_value_by_nick(if dark { "dark" } else { "light" })
    {
        if !gtk_scheme(settings).is_some_and(|nick| scheme_matches(&nick, dark)) {
            settings.set_property_from_value(SCHEME, &value);
        }
        // A dark preference left over from an older run would win over it.
        if settings.is_gtk_application_prefer_dark_theme() {
            settings.set_gtk_application_prefer_dark_theme(false);
        }
        return SCHEME;
    }
    // Written only when it changes: it is the only switch GTK 4.18 has.
    if settings.is_gtk_application_prefer_dark_theme() != dark {
        settings.set_gtk_application_prefer_dark_theme(dark);
    }
    "gtk-application-prefer-dark-theme"
}

const SCHEME: &str = "gtk-interface-color-scheme";

/// Whether GTK renders `gtk-interface-color-scheme` = `nick` in the wanted
/// scheme: dark only for `dark`. GTK renders every other value light:
/// `light`, `default` (no preference) and `unsupported` (no settings portal
/// says; the value GTK starts with in the headless self-test).
pub fn scheme_matches(nick: &str, dark: bool) -> bool {
    if dark {
        nick == "dark"
    } else {
        matches!(nick, "light" | "default" | "unsupported")
    }
}

/// Keeps GTK's scheme on LMTE's theme when the desktop changes
/// `gtk-interface-color-scheme` later (GTK 4.20+; a no-op on 4.18).
/// `want_dark` is asked each time.
pub fn follow_gtk_scheme(
    settings: &gtk::Settings,
    want_dark: impl Fn() -> bool + 'static,
) -> Option<glib::SignalHandlerId> {
    settings.find_property(SCHEME)?;
    Some(settings.connect_notify_local(Some(SCHEME), move |s, _| {
        set_gtk_scheme(s, want_dark());
    }))
}

/// Turns GTK's animations off for LMTE's own windows and keeps them off when
/// the desktop's setting changes later (DESIGN.md "Motion"). Called before
/// any window exists: a scrolled window reads the setting when it is mapped.
pub fn animations_off(settings: &gtk::Settings) -> glib::SignalHandlerId {
    settings.set_gtk_enable_animations(false);
    settings.connect_gtk_enable_animations_notify(|s| {
        if s.is_gtk_enable_animations() {
            s.set_gtk_enable_animations(false);
        }
    })
}

/// `LMTE_ANIMATIONS=1` leaves the desktop's setting alone, so ci/bench.sh can
/// compare both with one binary; only a test instance reads it.
pub fn keep_animations(test_instance: bool, value: Option<&std::ffi::OsStr>) -> bool {
    test_instance && value.is_some_and(|v| v == "1")
}

/// The find bar's match highlight: the `search-match` style of the scheme
/// Syntax view uses (Adwaita or Adwaita-dark, DESIGN.md), falling back to
/// GtkSourceView's classic schemes. Formatted view and Plain mode give the
/// buffer no style scheme, so without an explicit style a SearchContext has
/// nothing to draw matches with there.
pub fn search_match_style(dark: bool) -> Option<sourceview5::Style> {
    let manager = sourceview5::StyleSchemeManager::default();
    let ids: [&str; 2] = if dark {
        ["Adwaita-dark", "classic-dark"]
    } else {
        ["Adwaita", "classic"]
    };
    ids.iter()
        .filter_map(|id| manager.scheme(id))
        .find_map(|scheme| scheme.style("search-match"))
}

/// Adds `provider` to every open display and to displays opened later.
pub fn install_provider(provider: &gtk::CssProvider) {
    let manager = gtk::gdk::DisplayManager::get();
    for display in manager.list_displays() {
        gtk::style_context_add_provider_for_display(
            &display,
            provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let provider = provider.clone();
    manager.connect_display_opened(move |_, display| {
        gtk::style_context_add_provider_for_display(
            display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portal_scheme_is_read() {
        let p = |ns: &str, key: &str, v: glib::Variant| {
            portal_scheme_is_dark(&(ns, key, v).to_variant())
        };
        let ns = "org.freedesktop.appearance";
        assert_eq!(p(ns, "color-scheme", 1u32.to_variant()), Some(true));
        assert_eq!(p(ns, "color-scheme", 0u32.to_variant()), Some(false));
        assert_eq!(p(ns, "color-scheme", 2u32.to_variant()), Some(false));
        assert_eq!(p(ns, "color-scheme", "dark".to_variant()), None);
        assert_eq!(p(ns, "contrast", 1u32.to_variant()), None);
        assert_eq!(
            p(
                "org.gnome.desktop.interface",
                "color-scheme",
                1u32.to_variant()
            ),
            None
        );
        assert_eq!(portal_scheme_is_dark(&1u32.to_variant()), None);
    }

    #[test]
    fn every_token_is_known_and_replaced() {
        for dark in [false, true] {
            let css = chrome_css(dark);
            assert!(
                !css.contains('@'),
                "unreplaced token in {} CSS near {:?}",
                if dark { "dark" } else { "light" },
                css.find('@').map(|i| &css[i..(i + 30).min(css.len())])
            );
            // Every brace closes.
            let opens = css.matches('{').count();
            assert_eq!(opens, css.matches('}').count());
            assert!(opens > 20);
        }
        let light = chrome_css(false);
        let dark = chrome_css(true);
        assert!(light.contains("#1D5FA8") && !light.contains("#74ADEB"));
        assert!(dark.contains("#74ADEB") && !dark.contains("#1D5FA8"));
    }

    #[test]
    fn longest_token_wins_and_unknown_tokens_stay() {
        assert_eq!(
            substitute("a{color:@chrome_hover;}", false),
            "a{color:#E8E8E5;}"
        );
        assert_eq!(substitute("a{color:@chrome;}", true), "a{color:#252524;}");
        assert_eq!(substitute("x @nope y", false), "x @nope y");
        assert_eq!(substitute("@", false), "@");
        assert_eq!(substitute("end @surface", false), "end #FFFFFF");
    }

    #[test]
    fn tokens_are_unique_and_well_formed() {
        let mut names = std::collections::HashSet::new();
        for (name, light, dark) in TOKENS {
            assert!(names.insert(name), "{name} twice");
            for v in [light, dark] {
                let hex = v.strip_prefix('#');
                match hex {
                    Some(h) => assert!(
                        h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()),
                        "{name}: {v}"
                    ),
                    None => assert!(v.parse::<f64>().is_ok_and(|x| (0.0..=1.0).contains(&x))),
                }
            }
        }
    }

    /// WCAG relative luminance contrast, to keep the chrome pairs at AA.
    fn contrast(a: &str, b: &str) -> f64 {
        fn lum(hex: &str) -> f64 {
            let h = hex.trim_start_matches('#');
            let ch = |i: usize| {
                let c = f64::from(u8::from_str_radix(&h[i..i + 2], 16).unwrap()) / 255.0;
                if c <= 0.039_28 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(0) + 0.7152 * ch(2) + 0.0722 * ch(4)
        }
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn token(name: &str, dark: bool) -> &'static str {
        let (_, l, d) = TOKENS.iter().find(|(n, _, _)| *n == name).unwrap();
        if dark { d } else { l }
    }

    #[test]
    fn chrome_text_meets_aa() {
        for dark in [false, true] {
            for bg in ["surface", "chrome", "chrome_hover", "code_bg"] {
                for fg in ["text", "muted", "accent", "warning"] {
                    let c = contrast(token(fg, dark), token(bg, dark));
                    assert!(c >= 4.5, "{fg} on {bg} (dark={dark}): {c:.2}");
                }
            }
            for bg in ["surface", "chrome"] {
                let c = contrast(token("line", dark), token(bg, dark));
                assert!(c >= 3.0, "line on {bg} (dark={dark}): {c:.2}");
            }
        }
    }

    /// The rules of the CSS block whose selector is exactly `selector`.
    fn css_block<'a>(css: &'a str, selector: &str) -> &'a str {
        let open = format!("{selector} {{");
        let at = css
            .find(&open)
            .unwrap_or_else(|| panic!("no CSS block for {selector:?}"));
        let body = &css[at + open.len()..];
        &body[..body.find('}').expect("closing brace")]
    }

    /// The colour token a declaration such as `background-color: @x;` names.
    fn declared<'a>(block: &'a str, property: &str) -> &'a str {
        let decl = block
            .lines()
            .map(str::trim)
            .find_map(|l| l.strip_prefix(property)?.strip_prefix(':'))
            .unwrap_or_else(|| panic!("no {property} in {block:?}"));
        let token = decl
            .trim()
            .trim_end_matches(';')
            .rsplit(' ')
            .next()
            .unwrap();
        token
            .strip_prefix('@')
            .unwrap_or_else(|| panic!("{property}: {token} is not a token"))
    }

    /// Settings switches (WCAG 1.4.11): in both states and both themes, the
    /// track stands out from the page and the knob from the track by 3:1.
    #[test]
    fn settings_switches_meet_non_text_contrast() {
        const SW: &str = "scrolledwindow.lmte-settings switch";
        let off = css_block(STYLE, SW);
        let hover = css_block(STYLE, &format!("{SW}:hover"));
        let knob = css_block(STYLE, &format!("{SW} > slider"));
        let on = css_block(STYLE, &format!("{SW}:checked"));
        let on_knob = css_block(STYLE, &format!("{SW}:checked > slider"));
        let off_track = declared(off, "background-color");
        let off_border = declared(off, "border");
        let hover_track = declared(hover, "background-color");
        let off_knob = declared(knob, "background-color");
        let on_track = declared(on, "background-color");
        let on_border = declared(on, "border-color");
        let on_knob = declared(on_knob, "background-color");
        assert_eq!(on_border, on_track, "the checked border is the track");
        for b in [off, knob] {
            assert!(b.contains("box-shadow: none"), "no shadows: {b}");
        }
        let page = "surface";
        for dark in [false, true] {
            let c = |a: &str, b: &str| contrast(token(a, dark), token(b, dark));
            let checks = [
                ("off track border / page", c(off_border, page)),
                ("off knob / off track", c(off_knob, off_track)),
                ("off knob / hovered track", c(off_knob, hover_track)),
                ("on track / page", c(on_track, page)),
                ("on knob / on track", c(on_knob, on_track)),
            ];
            for (what, ratio) in checks {
                assert!(ratio >= 3.0, "{what} (dark={dark}): {ratio:.2}");
            }
        }
    }

    /// GTK's own scheme follows LMTE's theme both ways. On GTK 4.20+ that is
    /// `gtk-interface-color-scheme` (prefer-dark alone cannot force light);
    /// on 4.18 the prefer-dark setting. Needs a display.
    #[test]
    fn gtk_scheme_follows_the_theme_both_ways() {
        gtk::test_synced(|| {
            let settings = gtk::Settings::default().expect("a display");
            let scheme_nick = |s: &gtk::Settings| -> Option<String> {
                s.find_property("gtk-interface-color-scheme")?;
                let v = s.property_value("gtk-interface-color-scheme");
                let (_, e) = glib::EnumValue::from_value(&v)?;
                Some(e.nick().to_owned())
            };
            for dark in [true, false, true, false] {
                let used = set_gtk_scheme(&settings, dark);
                match scheme_nick(&settings) {
                    Some(nick) => {
                        assert_eq!(used, "gtk-interface-color-scheme");
                        assert_eq!(nick, if dark { "dark" } else { "light" });
                        assert!(!settings.is_gtk_application_prefer_dark_theme());
                    }
                    None => {
                        assert_eq!(used, "gtk-application-prefer-dark-theme");
                        assert_eq!(settings.is_gtk_application_prefer_dark_theme(), dark);
                    }
                }
            }
            // A dark preference left by someone else does not override light.
            settings.set_gtk_application_prefer_dark_theme(true);
            set_gtk_scheme(&settings, false);
            if scheme_nick(&settings).is_some() {
                assert!(!settings.is_gtk_application_prefer_dark_theme());
            }
        });
    }

    #[test]
    fn schemes_that_already_render_right_are_kept() {
        assert!(scheme_matches("default", false));
        assert!(scheme_matches("light", false));
        assert!(!scheme_matches("dark", false));
        assert!(scheme_matches("dark", true));
        assert!(!scheme_matches("default", true));
        assert!(!scheme_matches("light", true));
        assert!(scheme_matches("unsupported", false));
        assert!(!scheme_matches("unsupported", true));
    }

    /// Light on a desktop with no preference (or no portal) writes nothing:
    /// each write reloads GTK's style sheet (13 ms at start-up). Needs a
    /// display.
    #[test]
    fn light_on_no_preference_does_not_reload_the_theme() {
        gtk::test_synced(|| {
            let settings = gtk::Settings::default().expect("a display");
            let Some(pspec) = settings.find_property(SCHEME) else {
                return; // GTK 4.18: only prefer-dark exists
            };
            let class = glib::EnumClass::with_type(pspec.value_type()).unwrap();
            let before = settings.property_value(SCHEME);
            let writes = Rc::new(Cell::new(0));
            let w = writes.clone();
            for nick in ["unsupported", "default"] {
                settings.set_property_from_value(SCHEME, &class.to_value_by_nick(nick).unwrap());
                let id = settings.connect_notify_local(Some(SCHEME), {
                    let w = w.clone();
                    move |_, _| w.set(w.get() + 1)
                });
                set_gtk_scheme(&settings, false);
                assert_eq!(writes.get(), 0, "light on {nick:?} wrote the scheme");
                settings.disconnect(id);
            }
            let id = settings.connect_notify_local(Some(SCHEME), move |_, _| w.set(w.get() + 1));
            set_gtk_scheme(&settings, true);
            assert_eq!(writes.get(), 1);
            set_gtk_scheme(&settings, true);
            assert_eq!(writes.get(), 1, "dark on dark wrote the scheme");
            settings.disconnect(id);
            settings.set_property_from_value(SCHEME, &before);
        });
    }

    /// The desktop switching to dark while LMTE is light is undone.
    #[test]
    fn a_desktop_change_is_followed_back_to_the_theme() {
        gtk::test_synced(|| {
            let settings = gtk::Settings::default().expect("a display");
            let Some(pspec) = settings.find_property(SCHEME) else {
                return;
            };
            let class = glib::EnumClass::with_type(pspec.value_type()).unwrap();
            let before = settings.property_value(SCHEME);
            let nick = |s: &gtk::Settings| {
                glib::EnumValue::from_value(&s.property_value(SCHEME))
                    .map(|(_, v)| v.nick().to_owned())
            };
            let want_dark = Rc::new(Cell::new(false));
            let wd = want_dark.clone();
            let id = follow_gtk_scheme(&settings, move || wd.get()).unwrap();
            settings.set_property_from_value(SCHEME, &class.to_value_by_nick("dark").unwrap());
            assert_eq!(nick(&settings).as_deref(), Some("light"));
            want_dark.set(true);
            settings.set_property_from_value(SCHEME, &class.to_value_by_nick("default").unwrap());
            assert_eq!(nick(&settings).as_deref(), Some("dark"));
            settings.disconnect(id);
            settings.set_property_from_value(SCHEME, &before);
        });
    }

    /// Animations are off, and stay off when the setting changes. Needs a
    /// display.
    #[test]
    fn animations_stay_off() {
        gtk::test_synced(|| {
            let settings = gtk::Settings::default().expect("a display");
            let before = settings.is_gtk_enable_animations();
            settings.set_gtk_enable_animations(true);
            let id = animations_off(&settings);
            assert!(!settings.is_gtk_enable_animations());
            settings.set_gtk_enable_animations(true);
            assert!(!settings.is_gtk_enable_animations());
            settings.disconnect(id);
            settings.set_gtk_enable_animations(before);
        });
    }

    #[test]
    fn only_a_test_instance_can_keep_animations() {
        let v = |s: &'static str| Some(std::ffi::OsStr::new(s));
        assert!(keep_animations(true, v("1")));
        assert!(!keep_animations(false, v("1")));
        assert!(!keep_animations(true, v("0")));
        assert!(!keep_animations(true, v("")));
        assert!(!keep_animations(true, None));
    }

    /// Both themes have a visible match style, and they differ (a light
    /// highlight on the dark surface would be unreadable). Needs a display.
    #[test]
    fn search_match_style_per_theme() {
        gtk::test_synced(|| {
            let light = search_match_style(false).expect("light search-match style");
            let dark = search_match_style(true).expect("dark search-match style");
            for s in [&light, &dark] {
                assert!(
                    s.is_background_set() || s.is_underline_set() || s.is_foreground_set(),
                    "a search-match style that draws nothing"
                );
            }
            assert_ne!(
                (light.background(), light.foreground()),
                (dark.background(), dark.foreground())
            );
        });
    }

    #[test]
    fn theme_choice() {
        assert!(!is_dark(Theme::Light, true));
        assert!(is_dark(Theme::Dark, false));
        assert!(is_dark(Theme::System, true));
        assert!(!is_dark(Theme::System, false));
        assert!(!system_prefers_dark(None));
    }
}
