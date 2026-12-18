use super::*;
use crate::LinkTarget;
use gtk::gdk;
use std::cell::RefCell;
use std::rc::Rc;

/// Widget coordinates of buffer point (bx, by).
fn widget_point(f: &Fixture, bx: f32, by: f32) -> (f64, f64) {
    let (x, y) = f
        .view
        .buffer_to_window_coords(gtk::TextWindowType::Widget, bx as i32, by as i32);
    (f64::from(x), f64::from(y))
}

/// Widget coordinates of the middle of the character at `off`.
fn char_point(f: &Fixture, off: usize) -> (f64, f64) {
    let b = f.buf();
    let tv: &gtk::TextView = f.view.upcast_ref();
    let (a, _) = tv.cursor_locations(Some(&b.iter_at_offset(off as i32)));
    let (c, _) = tv.cursor_locations(Some(&b.iter_at_offset(off as i32 + 1)));
    widget_point(
        f,
        (a.x() + c.x()) as f32 / 2.0,
        a.y() as f32 + a.height() as f32 / 2.0,
    )
}

fn box_point(f: &Fixture, bracket_start: usize) -> (f64, f64) {
    let g = f.imp().geo();
    let (x, y, side) = g.task_box(&(bracket_start..bracket_start + 3));
    widget_point(f, x + side / 2.0, y + side / 2.0)
}

#[test]
fn clicking_a_task_box_flips_it_as_one_undo_step() {
    gtk::test_synced(|| {
        let f = Fixture::new("- [ ] first task\n- [x] done task\n\nplain text\n");
        f.wait_idle();
        let imp = f.imp();
        let first = f.offset_of("[ ]");
        let (x, y) = box_point(&f, first);
        assert!(
            imp.on_press(1, gdk::ModifierType::empty(), 1, x, y),
            "box press claimed"
        );
        imp.on_release(x, y);
        assert_eq!(
            f.text(),
            "- [x] first task\n- [x] done task\n\nplain text\n"
        );
        f.buf().undo();
        assert_eq!(
            f.text(),
            "- [ ] first task\n- [x] done task\n\nplain text\n"
        );
        f.buf().redo();
        f.wait_idle();
        // The second box unchecks.
        let second = f.offset_of("[x] done");
        let (x, y) = box_point(&f, second);
        assert!(imp.on_press(1, gdk::ModifierType::empty(), 1, x, y));
        imp.on_release(x, y);
        assert!(f.text().contains("- [ ] done task"));
        // A click on plain text, or with Shift, is not claimed and changes nothing.
        let before = f.text();
        let (px, py) = char_point(&f, f.offset_of("plain"));
        assert!(!imp.on_press(1, gdk::ModifierType::empty(), 1, px, py));
        let (x, y) = box_point(&f, first);
        assert!(!imp.on_press(1, gdk::ModifierType::SHIFT_MASK, 1, x, y));
        assert!(
            !imp.on_press(1, gdk::ModifierType::empty(), 2, x, y),
            "double click"
        );
        assert_eq!(f.text(), before);
        f.wait_idle();
        f.assert_model_matches("after toggles");
    });
}

#[test]
fn a_click_right_after_typing_flips_the_right_box() {
    gtk::test_synced(|| {
        let f = Fixture::new("- [ ] task one\n");
        f.wait_idle();
        let imp = f.imp();
        // Type before the box on its line; no parse has seen it yet.
        f.place(0);
        f.buf().insert_interactive_at_cursor("  ", true);
        spin_now();
        let bracket = f.offset_of("[ ]");
        let (x, y) = box_point(&f, bracket);
        if imp.on_press(1, gdk::ModifierType::empty(), 1, x, y) {
            imp.on_release(x, y);
            assert_eq!(f.text(), "  - [x] task one\n");
        } else {
            // Ignoring the click until the next parse is also allowed.
            assert_eq!(f.text(), "  - [ ] task one\n");
        }
        f.wait_idle();
        f.assert_model_matches("after typing and clicking");
    });
}

#[test]
fn ctrl_enter_flips_the_task_on_the_caret_line() {
    gtk::test_synced(|| {
        let f = Fixture::new("- [ ] alpha\n- [ ] beta\n");
        f.wait_idle();
        f.place(f.offset_of("beta") + 2);
        spin_now();
        assert!(f.view.activate_at_caret());
        assert_eq!(f.text(), "- [ ] alpha\n- [x] beta\n");
        f.place(f.text().len());
        f.wait_idle();
        assert!(
            !f.view.activate_at_caret(),
            "nothing on the empty last line"
        );
    });
}

#[test]
fn links_hit_test_activate_and_report() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "See [the site](https://example.com/x) and [bad](javascript:alert(1)) end\n\nother line\n",
        );
        f.wait_idle();
        let imp = f.imp();
        let got: Rc<RefCell<Vec<LinkTarget>>> = Rc::default();
        let g = got.clone();
        f.view
            .connect_link_activated(move |_, t| g.borrow_mut().push(t.clone()));
        let carets: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
        let c = carets.clone();
        f.view
            .connect_caret_link(move |_, h| c.borrow_mut().push(h));

        let site = f.offset_of("the site") + 2;
        let (x, y) = char_point(&f, site);
        let l = imp.link_at_point(x, y).expect("link under the pointer");
        assert_eq!(l.dest, "https://example.com/x");
        // A plain click is not claimed (it places the caret).
        assert!(!imp.on_press(1, gdk::ModifierType::empty(), 1, x, y));
        // Ctrl+click opens it.
        assert!(imp.on_press(1, gdk::ModifierType::CONTROL_MASK, 1, x, y));
        imp.on_release(x, y);
        assert_eq!(
            got.borrow().last(),
            Some(&LinkTarget::External {
                uri: "https://example.com/x".into(),
                scheme: lmte_links::Scheme::Https,
            })
        );
        // The refused link is reported as refused, and styled as refused.
        let bad = f.offset_of("bad]");
        let (bx, by) = char_point(&f, bad + 1);
        assert!(imp.on_press(1, gdk::ModifierType::CONTROL_MASK, 1, bx, by));
        imp.on_release(bx, by);
        assert!(matches!(
            got.borrow().last(),
            Some(LinkTarget::Refused { .. })
        ));
        assert!(f.kinds_at(bad + 1).contains(&TagKind::Refused));
        assert!(!f.kinds_at(site).contains(&TagKind::Refused));
        // Past the end of a line there is no link.
        let (_, ly) = char_point(&f, f.offset_of("other"));
        assert!(imp.link_at_point(790.0, ly).is_none());
        // Caret on the link: the status-bar text.
        f.place(site);
        spin_now();
        assert_eq!(
            carets.borrow().last().cloned().flatten().as_deref(),
            Some("Ctrl+click to open https://example.com/x")
        );
        // Ctrl+Enter on it.
        let n = got.borrow().len();
        assert!(f.view.activate_at_caret());
        assert_eq!(got.borrow().len(), n + 1);
        // The context menu actions follow the caret.
        let group = imp.actions.borrow().clone().expect("actions");
        imp.update_actions();
        assert!(group.is_action_enabled("open-link"));
        assert!(group.is_action_enabled("copy-link"));
        f.place(f.offset_of("bad") + 1);
        spin_now();
        imp.menu_offset.set(None);
        imp.update_actions();
        assert!(
            !group.is_action_enabled("open-link"),
            "refused links only offer copy"
        );
        assert!(group.is_action_enabled("copy-link"));
        f.place(f.offset_of("other"));
        spin_now();
        assert_eq!(carets.borrow().last().cloned().flatten(), None);
        imp.update_actions();
        assert!(!group.is_action_enabled("copy-link"));
    });
}

#[test]
fn an_edited_link_is_not_activated_until_the_next_parse() {
    gtk::test_synced(|| {
        let f = Fixture::new("go [here](https://example.com/h) now\n");
        f.wait_idle();
        let got: Rc<RefCell<usize>> = Rc::default();
        let g = got.clone();
        f.view
            .connect_link_activated(move |_, _| *g.borrow_mut() += 1);
        // Type inside the link text: the parse has not seen it.
        f.place(f.offset_of("ere]"));
        f.buf().insert_interactive_at_cursor("X", true);
        spin_now();
        assert!(!f.view.activate_at_caret());
        assert_eq!(*got.borrow(), 0);
        f.wait_idle();
        f.place(f.offset_of("hXere") + 1);
        spin_now();
        assert!(f.view.activate_at_caret());
        assert_eq!(*got.borrow(), 1);
    });
}

#[test]
fn pointer_cursor_only_with_ctrl_over_a_link_and_copy_link() {
    gtk::test_synced(|| {
        let f = Fixture::new("A [link](https://example.com/c) here\n");
        f.wait_idle();
        let imp = f.imp();
        let name = || {
            f.view
                .cursor()
                .and_then(|c| c.name())
                .map(|n| n.to_string())
        };
        imp.pointer_on_link.set(true);
        imp.ctrl_held.set(false);
        imp.update_cursor();
        assert_eq!(name().as_deref(), Some("text"));
        imp.ctrl_held.set(true);
        imp.update_cursor();
        assert_eq!(name().as_deref(), Some("pointer"));
        imp.pointer_on_link.set(false);
        imp.update_cursor();
        assert_eq!(name().as_deref(), Some("text"));
        // "Copy link" puts the canonical URI on the clipboard.
        f.place(f.offset_of("link]") + 1);
        spin_now();
        let group = imp.actions.borrow().clone().expect("actions");
        group.activate_action("copy-link", None);
        let clip = f.view.clipboard();
        let got = glib::MainContext::default()
            .block_on(clip.read_text_future())
            .expect("clipboard")
            .map(|g| g.to_string());
        assert_eq!(got.as_deref(), Some("https://example.com/c"));
    });
}
