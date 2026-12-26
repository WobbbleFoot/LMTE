use super::*;
use crate::{ForceReason, ViewMode};
use sourceview5::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

fn lmte_tags_in_buffer(f: &Fixture) -> usize {
    f.imp()
        .with_tags(|t| t.all())
        .iter()
        .map(|(_, tag)| tag_ranges(&f.buf(), tag).len())
        .sum()
}

fn paste(f: &Fixture, text: &str) {
    let b = f.buf();
    b.place_cursor(&b.end_iter());
    b.begin_user_action();
    b.insert_interactive_at_cursor(text, true);
    b.end_user_action();
}

#[test]
fn forcing_thresholds_trigger_and_revert_on_undo() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Title\n\nsome **text**\n");
        f.wait_idle();
        let changes = Rc::new(Cell::new(0));
        let c = changes.clone();
        f.view.connect_mode_changed(move |_| c.set(c.get() + 1));
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert!(lmte_tags_in_buffer(&f) > 0);
        let sb = f.view.source_buffer();

        // A 200,000-character line: Plain mode, no tags, no highlighting.
        paste(&f, &format!("\n{}\n", "z".repeat(200_000)));
        spin_now();
        assert_eq!(f.view.mode(), ViewMode::Plain);
        assert_eq!(f.view.forced(), Some(ForceReason::Huge));
        assert_eq!(changes.get(), 1);
        assert_eq!(lmte_tags_in_buffer(&f), 0);
        assert!(sb.language().is_none() && !sb.is_highlight_syntax());
        // Undo returns to Formatted view and decorates again.
        sb.undo();
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert_eq!(f.view.forced(), None);
        assert_eq!(changes.get(), 2);
        assert!(lmte_tags_in_buffer(&f) > 0);
        assert!(sb.language().is_none() && !sb.is_highlight_syntax());
        f.assert_model_matches("after undo of the huge line");

        // A 10,001-character line: Syntax view with Markdown highlighting.
        paste(&f, &format!("\n{}\n", "w".repeat(10_001)));
        spin_now();
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(f.view.forced(), Some(ForceReason::LongLine));
        assert_eq!(lmte_tags_in_buffer(&f), 0);
        assert_eq!(
            sb.language().map(|l| l.id().to_string()).as_deref(),
            Some("markdown")
        );
        assert!(sb.is_highlight_syntax());
        // Typing in Syntax view does not re-tag.
        sb.insert(&mut sb.start_iter(), "**x** ");
        f.wait_idle();
        assert_eq!(lmte_tags_in_buffer(&f), 0);
        sb.undo();
        sb.undo();
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert!(lmte_tags_in_buffer(&f) > 0);

        // Over 2 MiB of short lines: Syntax view (too large).
        let mut big = String::with_capacity(2 * 1024 * 1024 + 64);
        while big.len() <= 2 * 1024 * 1024 {
            big.push_str("a short line of text\n");
        }
        paste(&f, &big);
        spin_now();
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(f.view.forced(), Some(ForceReason::TooLarge));
        sb.undo();
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert_eq!(f.view.forced(), None);
        f.assert_model_matches("after undo of the big paste");
    });
}

#[test]
fn the_preference_switches_views_and_sticky_reasons_last_until_reopen() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Title\n\n- item\n");
        f.wait_idle();
        let changes = Rc::new(Cell::new(0));
        let c = changes.clone();
        f.view.connect_mode_changed(move |_| c.set(c.get() + 1));
        f.view.set_prefer_formatted(false);
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(f.view.forced(), None);
        assert_eq!(changes.get(), 1);
        assert_eq!(lmte_tags_in_buffer(&f), 0);
        f.view.set_prefer_formatted(true);
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert!(lmte_tags_in_buffer(&f) > 0);
        f.assert_model_matches("back to formatted");

        // A parser panic forces Syntax view, whatever the preference.
        f.imp().force_sticky(ForceReason::ParserPanic);
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(f.view.forced(), Some(ForceReason::ParserPanic));
        f.view.set_prefer_formatted(true);
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        f.buf().insert(&mut f.buf().end_iter(), "more\n");
        f.wait_idle();
        assert_eq!(f.view.forced(), Some(ForceReason::ParserPanic));
        // Replacing the text (reopening) clears it.
        f.view.set_text("# New\n");
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert_eq!(f.view.forced(), None);
        assert!(lmte_tags_in_buffer(&f) > 0);
    });
}

#[test]
fn opening_a_large_file_forces_before_any_tagging() {
    gtk::test_synced(|| {
        let mut big = String::new();
        while big.len() <= 2 * 1024 * 1024 {
            big.push_str("# heading\n\n**bold** text\n\n");
        }
        let f = Fixture::new(&big);
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(f.view.forced(), Some(ForceReason::TooLarge));
        f.wait_idle();
        assert_eq!(lmte_tags_in_buffer(&f), 0);
        f.view.set_text("small **file**\n");
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert!(lmte_tags_in_buffer(&f) > 0);
    });
}

#[test]
fn appearance_changes_restyle_and_keep_the_model() {
    gtk::test_synced(|| {
        let f = Fixture::new(&sample_doc());
        f.wait_idle();
        let a = crate::Appearance {
            dark: true,
            zoom: 1.5,
            word_wrap: false,
            ..Default::default()
        };
        f.view.set_appearance(&a);
        f.wait_idle();
        f.assert_model_matches("after appearance change");
        assert_eq!(f.view.wrap_mode(), gtk::WrapMode::None);
        let link = f.imp().with_tags(|t| t.role(Role::Link));
        let c = link.foreground_rgba().expect("link colour");
        assert!((c.red() - 0x74 as f32 / 255.0).abs() < 0.01, "dark accent");
        // The column margin follows the window width.
        f.allocate(2000, 600);
        assert!(
            f.view.left_margin() > 100,
            "centred: {}",
            f.view.left_margin()
        );
        f.allocate(500, 600);
        assert_eq!(f.view.left_margin(), 24);
    });
}

#[test]
fn the_view_stylesheet_parses_in_every_mode_and_theme() {
    gtk::test_synced(|| {
        let f = Fixture::new("x\n");
        let check = |what: &str| {
            let css = f.imp().css_text();
            let errors: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
            let e = errors.clone();
            let p = gtk::CssProvider::new();
            p.connect_parsing_error(move |_, _, err| e.borrow_mut().push(err.to_string()));
            p.load_from_string(&css);
            assert!(
                errors.borrow().is_empty(),
                "{what}: {:?}\n{css}",
                errors.borrow()
            );
            assert!(css.contains("font-family"), "{css}");
        };
        // The view's own node carries the text token: GtkTextView takes its
        // default text colour from it (a rule on the `text` subnode alone
        // left GTK's theme colour in place).
        let color_is = |hex: &str, what: &str| {
            let want = gtk::gdk::RGBA::parse(hex).unwrap();
            let got = f.view.color();
            let close = |a: f32, b: f32| (a - b).abs() < 0.01;
            assert!(
                close(got.red(), want.red())
                    && close(got.green(), want.green())
                    && close(got.blue(), want.blue())
                    && close(got.alpha(), 1.0),
                "{what}: view colour {got} is not {hex}"
            );
        };
        check("formatted light");
        color_is("#1B1B1A", "formatted light");
        let a = crate::Appearance {
            dark: true,
            body_family: "Weird \"Name\"; }, serif".into(),
            ..Default::default()
        };
        f.view.set_appearance(&a);
        check("formatted dark, hostile family");
        color_is("#E8E8E4", "formatted dark");
        assert!(!f.imp().css_text().contains("Name\";"));
        f.view.set_prefer_formatted(false);
        check("syntax");
        assert!(f.imp().css_text().contains("\"calt\" 0"));
    });
}

/// A GtkSourceView style scheme's text and background colours take
/// precedence over the view's CSS, so only Syntax view may have one: the
/// default "classic" scheme, or Adwaita left over from a Syntax round trip,
/// would replace the text and surface tokens in Formatted view.
#[test]
fn only_syntax_view_has_a_style_scheme() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Title\n\nsome **text**\n");
        f.wait_idle();
        let sb = f.view.source_buffer();
        let scheme = || sb.style_scheme().map(|s| s.id().to_string());
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert_eq!(scheme(), None, "Formatted view at start");
        f.view.set_prefer_formatted(false);
        spin_now();
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(scheme().as_deref(), Some("Adwaita"));
        // A theme change in Syntax view switches the scheme.
        f.view.set_appearance(&crate::Appearance {
            dark: true,
            ..Default::default()
        });
        assert_eq!(scheme().as_deref(), Some("Adwaita-dark"));
        f.view.set_prefer_formatted(true);
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        assert_eq!(scheme(), None, "Formatted view after a Syntax round trip");
        // A theme change in Formatted view does not bring one back.
        f.view.set_appearance(&crate::Appearance::default());
        assert_eq!(scheme(), None);
        // Plain mode (a huge line) has none either.
        paste(&f, &format!("\n{}\n", "z".repeat(200_000)));
        spin_now();
        assert_eq!(f.view.mode(), ViewMode::Plain);
        assert_eq!(scheme(), None);
    });
}

/// Tests run with a long parse budget (see `force::TEST_PARSE_BUDGET_MS`);
/// the shipped one stays 500 ms, and a parse over the budget shows Syntax.
#[test]
fn a_parse_over_the_budget_shows_syntax() {
    use crate::force::{PARSE_BUDGET, TEST_PARSE_BUDGET_MS};
    use std::sync::atomic::Ordering;
    assert_eq!(PARSE_BUDGET, Duration::from_millis(500));
    gtk::test_synced(|| {
        struct Reset(u64);
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_PARSE_BUDGET_MS.store(self.0, Ordering::Relaxed);
            }
        }
        let _reset = Reset(TEST_PARSE_BUDGET_MS.swap(0, Ordering::Relaxed));
        let f = Fixture::new("# Title\n\nsome **text**\n");
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Syntax);
        assert_eq!(f.view.forced(), Some(ForceReason::SlowParse));
    });
}
