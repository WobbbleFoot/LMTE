//! DESIGN.md colour tokens and type scale, as the view uses them.

use gtk::gdk::RGBA;
use gtk4 as gtk;
use lmte_model::CalloutKind;

fn hex(v: u32) -> RGBA {
    RGBA::new(
        ((v >> 16) & 0xFF) as f32 / 255.0,
        ((v >> 8) & 0xFF) as f32 / 255.0,
        (v & 0xFF) as f32 / 255.0,
        1.0,
    )
}

/// The colour tokens for one theme.
#[derive(Clone, Debug)]
pub(crate) struct Palette {
    pub surface: RGBA,
    pub text: RGBA,
    pub muted: RGBA,
    pub marker: RGBA,
    pub accent: RGBA,
    pub line: RGBA,
    pub code_bg: RGBA,
    pub quote_bg: RGBA,
    /// The check mark drawn on a checked task box.
    pub check: RGBA,
    /// CSS hex strings for the view's own stylesheet.
    pub surface_css: &'static str,
    pub text_css: &'static str,
}

pub(crate) fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            surface: hex(0x1C1C1B),
            text: hex(0xE8E8E4),
            muted: hex(0xA6A6A0),
            marker: hex(0x8F8F89),
            accent: hex(0x74ADEB),
            line: hex(0x76766F),
            code_bg: hex(0x262625),
            quote_bg: hex(0x232322),
            check: hex(0x1C1C1B),
            surface_css: "#1C1C1B",
            text_css: "#E8E8E4",
        }
    } else {
        Palette {
            surface: hex(0xFFFFFF),
            text: hex(0x1B1B1A),
            muted: hex(0x5C5C58),
            marker: hex(0x6E6E69),
            accent: hex(0x1D5FA8),
            // #8C8C86 in DESIGN.md is 2.99:1 on the IMPORTANT and CAUTION
            // tints; this is the nearest grey that meets 3:1 on every
            // background a task box or bar is drawn on.
            line: hex(0x8A8A84),
            code_bg: hex(0xF5F5F2),
            quote_bg: hex(0xF6F6F4),
            check: hex(0xFFFFFF),
            surface_css: "#FFFFFF",
            text_css: "#1B1B1A",
        }
    }
}

/// (bar and title colour, background tint) of a callout kind.
pub(crate) fn callout(kind: CalloutKind, dark: bool) -> (RGBA, RGBA) {
    let (c, t) = match (kind, dark) {
        (CalloutKind::Note, false) => (0x1D5FA8, 0xEEF4FB),
        (CalloutKind::Tip, false) => (0x1C7A39, 0xEDF6EF),
        (CalloutKind::Important, false) => (0x7449C6, 0xF3EFFB),
        (CalloutKind::Warning, false) => (0x8A5A00, 0xFAF4E4),
        (CalloutKind::Caution, false) => (0xC0262D, 0xFBEEEE),
        (CalloutKind::Note, true) => (0x74ADEB, 0x1E2733),
        (CalloutKind::Tip, true) => (0x5DBB74, 0x1D2A21),
        (CalloutKind::Important, true) => (0xAE92EE, 0x272236),
        (CalloutKind::Warning, true) => (0xD9A53C, 0x2E281A),
        (CalloutKind::Caution, true) => (0xF07272, 0x321F1F),
    };
    (hex(c), hex(t))
}

/// Heading (scale, weight, pixels above, pixels below at 100 % zoom).
pub(crate) fn heading(level: u8) -> (f64, i32, i32, i32) {
    match level {
        1 => (1.80, 700, 18, 8),
        2 => (1.45, 700, 16, 6),
        3 => (1.22, 650, 14, 4),
        4 => (1.08, 650, 12, 4),
        5 => (1.00, 650, 10, 2),
        _ => (0.95, 650, 10, 2),
    }
}

/// The foreground of hidden and drawn-over characters: invisible.
///
/// Not alpha 0: GtkTextView hands a tag's foreground alpha to Pango as
/// `alpha * 65535` in a `PangoAttrForegroundAlpha`, and Pango reads 0 as
/// "unset", so a 0.0 alpha draws the text fully opaque (seen on GTK 4.24:
/// task brackets and table pipes showed through their drawings). Alpha
/// [`TRANSPARENT_ALPHA`] reaches Pango as 1 or 2 of 65536, which no 8-bit
/// surface can show.
pub(crate) fn transparent() -> RGBA {
    RGBA::new(0.0, 0.0, 0.0, TRANSPARENT_ALPHA)
}

/// The smallest alpha that survives GTK's conversion to Pango units as a
/// non-zero value: 2/65535, so truncation or rounding gives 1 or 2.
pub(crate) const TRANSPARENT_ALPHA: f32 = 2.0 / 65535.0;

/// WCAG relative luminance.
pub(crate) fn lum(c: &RGBA) -> f64 {
    let f = |v: f32| {
        let v = f64::from(v);
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.red()) + 0.7152 * f(c.green()) + 0.0722 * f(c.blue())
}

/// WCAG contrast ratio of two opaque colours.
pub(crate) fn contrast(a: &RGBA, b: &RGBA) -> f64 {
    let (x, y) = (lum(a), lum(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// The text contrast every colour LMTE shows text in must reach (WCAG 2.2
/// AA for normal text), with a little room for rounding to 8 bits.
pub(crate) const TEXT_CONTRAST: f64 = 4.6;

/// `fg`, or the closest colour of the same hue that reaches [`TEXT_CONTRAST`]
/// on `bg`: mixed toward black on a light background, toward white on a
/// dark one, as little as needed. Alpha is kept.
pub(crate) fn readable(fg: &RGBA, bg: &RGBA) -> RGBA {
    if contrast(fg, bg) >= TEXT_CONTRAST {
        return *fg;
    }
    let toward = if lum(bg) > 0.18 { 0.0f32 } else { 1.0f32 };
    let mix = |t: f32| {
        let m = |v: f32| v + (toward - v) * t;
        RGBA::new(m(fg.red()), m(fg.green()), m(fg.blue()), fg.alpha())
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if contrast(&mix(mid), bg) >= TEXT_CONTRAST {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    // Round each channel away from the background so 8-bit rounding never
    // drops it below the target.
    let c = mix(hi);
    let q = |v: f32| {
        let x = v * 255.0;
        (if toward == 0.0 { x.floor() } else { x.ceil() }).clamp(0.0, 255.0) / 255.0
    };
    RGBA::new(q(c.red()), q(c.green()), q(c.blue()), c.alpha())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The invisible foreground must not reach Pango as alpha 0 ("unset",
    /// which draws opaque text), yet must round to 0 in any 8-bit pixel.
    #[test]
    fn transparent_is_invisible_but_not_pango_unset() {
        let t = transparent();
        let pango_alpha = (f64::from(t.alpha()) * 65535.0) as u32;
        assert!(pango_alpha >= 1, "alpha {} reaches Pango as 0", t.alpha());
        assert!((f64::from(t.alpha()) * 255.0).round() == 0.0);
        assert!(t.alpha() > 0.0 && t.alpha() < 1.0 / 1000.0);
    }

    /// The tokens as typed here still meet the DESIGN.md contrast targets.
    #[test]
    fn tokens_meet_contrast_targets() {
        for dark in [false, true] {
            let p = palette(dark);
            for bg in [&p.surface, &p.code_bg, &p.quote_bg] {
                for fg in [&p.text, &p.muted, &p.marker, &p.accent] {
                    assert!(contrast(fg, bg) >= 4.5, "dark={dark} text {fg:?} on {bg:?}");
                }
                assert!(contrast(&p.line, bg) >= 3.0, "dark={dark} line on {bg:?}");
            }
            for kind in CalloutKind::ALL {
                let (c, tint) = callout(kind, dark);
                assert!(contrast(&c, &tint) >= 4.5, "{kind:?} dark={dark}");
                assert!(contrast(&p.text, &tint) >= 4.5, "{kind:?} body dark={dark}");
                // Task boxes and nested bars are drawn on the tints too.
                assert!(
                    contrast(&p.line, &tint) >= 3.0,
                    "line on the {kind:?} tint dark={dark}: {:.2}",
                    contrast(&p.line, &tint)
                );
            }
            assert!(
                contrast(&p.check, &p.accent) >= 3.0,
                "check mark dark={dark}"
            );
        }
    }
}

#[cfg(test)]
mod readable_tests {
    use super::*;

    #[test]
    fn readable_reaches_the_target_and_keeps_good_colours() {
        let white = hex(0xFFFFFF);
        let code_light = hex(0xF5F5F2);
        let code_dark = hex(0x262625);
        // Adwaita colours the review measured below 4.5:1.
        for (fg, bg) in [
            (0x77767B, code_light),
            (0x218787, code_light),
            (0xC64600, code_light),
            (0x3584E4, white),
            (0x218787, white),
            (0x777777, code_dark),
        ] {
            let c = hex(fg);
            assert!(contrast(&c, &bg) < 4.5);
            let r = readable(&c, &bg);
            assert!(
                contrast(&r, &bg) >= TEXT_CONTRAST,
                "{fg:06X}: {:.2}",
                contrast(&r, &bg)
            );
            // Light backgrounds darken, dark ones lighten.
            assert_eq!(lum(&r) < lum(&c), lum(&bg) > 0.18, "{fg:06X}");
            // The change is small: still close to the original.
            let d = (r.red() - c.red()).abs()
                + (r.green() - c.green()).abs()
                + (r.blue() - c.blue()).abs();
            assert!(d < 0.5, "{fg:06X} moved by {d}");
        }
        // A colour that already reads well is untouched.
        let ok = hex(0x1B1B1A);
        assert_eq!(readable(&ok, &white), ok);
    }
}
