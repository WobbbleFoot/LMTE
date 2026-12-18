//! Pointer and keyboard interaction (design doc: "Links", "Accessibility",
//! premise 5).
//!
//! - Ctrl+click on a link and a plain click on a task box are handled by a
//!   capture-phase `GtkGestureClick` on the view, hit-tested through
//!   `window_to_buffer_coords` and the iter at that location. Before acting,
//!   the view checks that the text there is still what the last parse saw.
//! - Hovering a link shows its target as plain text in a tooltip; the caret on
//!   a link reports it to the status bar callback. The pointer cursor appears
//!   only while Ctrl is held over a link.
//! - The context menu gets "Open link" and "Copy link".
//! - Enter, paste, middle-click paste and drops open a line-ending conversion
//!   window on the buffer (see `buffer.rs`).

use crate::ViewMode;
use crate::imp::{MarkdownView, Press};
use crate::slug::{self, Slugger};
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk4 as gtk;
use lmte_links::LinkTarget;
use lmte_model::{CharRange, DecorationKind, LinkSpan, Role, Span};
use std::time::Duration;

impl MarkdownView {
    pub(crate) fn install_interaction(&self) {
        let obj = self.obj();

        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = obj.downgrade();
        click.connect_pressed(move |g, n, x, y| {
            let Some(v) = w.upgrade() else { return };
            if v.imp()
                .on_press(g.current_button(), g.current_event_state(), n, x, y)
            {
                g.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        let w = obj.downgrade();
        click.connect_released(move |_, _, x, y| {
            if let Some(v) = w.upgrade() {
                v.imp().on_release(x, y);
            }
        });
        let w = obj.downgrade();
        click.connect_stopped(move |_| {
            if let Some(v) = w.upgrade() {
                v.imp().press.take();
            }
        });
        obj.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = obj.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                match key {
                    gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => {
                        imp.lmte_buffer().open_conversion_for_event();
                    }
                    gdk::Key::Control_L | gdk::Key::Control_R => {
                        imp.ctrl_held.set(true);
                        imp.update_cursor();
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
        let w = obj.downgrade();
        keys.connect_key_released(move |_, key, _, _| {
            if let Some(v) = w.upgrade()
                && matches!(key, gdk::Key::Control_L | gdk::Key::Control_R)
            {
                v.imp().ctrl_held.set(false);
                v.imp().update_cursor();
            }
        });
        let w = obj.downgrade();
        keys.connect_modifiers(move |_, state| {
            if let Some(v) = w.upgrade() {
                v.imp()
                    .ctrl_held
                    .set(state.contains(gdk::ModifierType::CONTROL_MASK));
                v.imp().update_cursor();
            }
            glib::Propagation::Proceed
        });
        obj.add_controller(keys);

        let motion = gtk::EventControllerMotion::new();
        let w = obj.downgrade();
        motion.connect_motion(move |c, x, y| {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                imp.pointer.set(Some((x, y)));
                imp.ctrl_held.set(
                    c.current_event_state()
                        .contains(gdk::ModifierType::CONTROL_MASK),
                );
                let on = imp.mode.get() == ViewMode::Formatted && imp.link_at_point(x, y).is_some();
                imp.pointer_on_link.set(on);
                imp.update_cursor();
            }
        });
        let w = obj.downgrade();
        motion.connect_leave(move |_| {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                imp.pointer.set(None);
                imp.pointer_on_link.set(false);
                imp.update_cursor();
            }
        });
        obj.add_controller(motion);

        let drop = gtk::DropControllerMotion::new();
        let w = obj.downgrade();
        drop.connect_enter(move |_, _, _| {
            if let Some(v) = w.upgrade() {
                v.imp()
                    .lmte_buffer()
                    .open_conversion(Duration::from_secs(5));
            }
        });
        obj.add_controller(drop);

        obj.connect_query_tooltip(|v, x, y, keyboard, tip| {
            let imp = v.imp();
            if imp.mode.get() != ViewMode::Formatted {
                return false;
            }
            let found = if keyboard {
                imp.link_at_offset(imp.caret(), true)
            } else {
                imp.link_at_point(f64::from(x), f64::from(y))
                    .and_then(|l| imp.link_at_offset(l.text.start, false))
            };
            match found {
                Some((_, target)) => {
                    tip.set_text(Some(&lmte_links::hover_text(&target)));
                    true
                }
                None => false,
            }
        });

        let group = gio::SimpleActionGroup::new();
        let open = gio::SimpleAction::new("open-link", None);
        let w = obj.downgrade();
        open.connect_activate(move |_, _| {
            if let Some(v) = w.upgrade() {
                v.imp().menu_open_link();
            }
        });
        let copy = gio::SimpleAction::new("copy-link", None);
        let w = obj.downgrade();
        copy.connect_activate(move |_, _| {
            if let Some(v) = w.upgrade() {
                v.imp().menu_copy_link();
            }
        });
        open.set_enabled(false);
        copy.set_enabled(false);
        group.add_action(&open);
        group.add_action(&copy);
        obj.insert_action_group("lmte-view", Some(&group));
        *self.actions.borrow_mut() = Some(group);
        let section = gio::Menu::new();
        section.append(Some("Open link"), Some("lmte-view.open-link"));
        section.append(Some("Copy link"), Some("lmte-view.copy-link"));
        let menu = gio::Menu::new();
        menu.append_section(None, &section);
        obj.set_extra_menu(Some(&menu));
    }

    /// A press. Returns true when the view claims it.
    pub(crate) fn on_press(
        &self,
        button: u32,
        state: gdk::ModifierType,
        n_press: i32,
        x: f64,
        y: f64,
    ) -> bool {
        self.press.take();
        match button {
            1 if self.mode.get() == ViewMode::Formatted => {
                let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
                let other =
                    state.intersects(gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::ALT_MASK);
                if ctrl && !other {
                    if let Some(l) = self.link_at_point(x, y) {
                        *self.press.borrow_mut() = Some(Press::Link { full: l.full });
                        return true;
                    }
                } else if !ctrl
                    && !other
                    && n_press == 1
                    && let Some(bracket) = self.task_at_point(x, y)
                {
                    *self.press.borrow_mut() = Some(Press::Task { bracket });
                    return true;
                }
                false
            }
            2 => {
                self.lmte_buffer().open_conversion(Duration::from_secs(2));
                false
            }
            3 => {
                self.menu_offset.set(self.offset_at_point(x, y));
                self.update_actions();
                false
            }
            _ => false,
        }
    }

    /// The release of a claimed press: act if the pointer is still on the target.
    pub(crate) fn on_release(&self, x: f64, y: f64) {
        let Some(p) = self.press.take() else {
            return;
        };
        match p {
            Press::Link { full } => {
                if let Some(l) = self.link_at_point(x, y)
                    && l.full == full
                {
                    self.activate_link(&l);
                }
            }
            Press::Task { bracket } => {
                if self.task_at_point(x, y) == Some(bracket.clone()) {
                    self.toggle_task(&bracket);
                }
            }
        }
    }

    pub(crate) fn update_cursor(&self) {
        let pointer = self.ctrl_held.get()
            && self.pointer_on_link.get()
            && self.mode.get() == ViewMode::Formatted;
        let obj = self.obj();
        let name = if pointer { "pointer" } else { "text" };
        if obj.cursor().and_then(|c| c.name()).as_deref() != Some(name) {
            obj.set_cursor_from_name(Some(name));
        }
    }

    // ------------------------------------------------------------ hit tests

    fn buffer_point(&self, x: f64, y: f64) -> (i32, i32) {
        self.obj()
            .window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32)
    }

    /// The character under widget point (x, y), only when the point is on it.
    pub(crate) fn offset_at_point(&self, x: f64, y: f64) -> Option<usize> {
        let obj = self.obj();
        let (bx, by) = self.buffer_point(x, y);
        let (it, _) = obj.iter_at_position(bx, by)?;
        let (ly, lh) = obj.line_yrange(&it);
        if by < ly || by >= ly + lh || it.ends_line() {
            // Past the end of the line's text: no character there.
            return None;
        }
        let (a, _) = obj.cursor_locations(Some(&it));
        let mut n = it;
        n.forward_cursor_position();
        let (b, _) = obj.cursor_locations(Some(&n));
        if b.y() != a.y() {
            // The next character wrapped: accept up to the line's end.
            if bx < a.x() {
                return None;
            }
        } else if bx < a.x().min(b.x()) || bx > a.x().max(b.x()) {
            return None;
        }
        Some(it.offset().max(0) as usize)
    }

    /// The link whose visible text is under widget point (x, y).
    pub(crate) fn link_at_point(&self, x: f64, y: f64) -> Option<LinkSpan> {
        if self.mode.get() != ViewMode::Formatted {
            return None;
        }
        let off = self.offset_at_point(x, y)?;
        let mut eng = self.eng.borrow_mut();
        eng.ensure_current();
        let doc = eng.doc.as_ref()?;
        let l = doc.link_near(off, |t, _| t.start <= off && off < t.end)?;
        eng.trusted(&l.full).then_some(l)
    }

    /// The link at `offset` (`inclusive`: the caret right after it counts),
    /// with its classification (cached from the parse).
    pub(crate) fn link_at_offset(
        &self,
        offset: usize,
        inclusive: bool,
    ) -> Option<(LinkSpan, LinkTarget)> {
        let mut eng = self.eng.borrow_mut();
        eng.ensure_current();
        let doc = eng.doc.as_ref()?;
        // A link that holds the offset wins over one that ends at it.
        let l = doc
            .link_near(offset, |_, f| f.start <= offset && offset < f.end)
            .or_else(|| {
                inclusive
                    .then(|| doc.link_near(offset, |_, f| f.start <= offset && offset == f.end))
                    .flatten()
            })?;
        if !eng.trusted(&l.full) {
            return None;
        }
        let target = match eng.targets.get(&l.dest) {
            Some(t) => t.clone(),
            None => lmte_links::classify(&l.dest, self.doc_dir.borrow().as_deref()),
        };
        Some((l, target))
    }

    /// The task bracket whose drawn box is under widget point (x, y).
    pub(crate) fn task_at_point(&self, x: f64, y: f64) -> Option<CharRange> {
        if self.mode.get() != ViewMode::Formatted {
            return None;
        }
        let obj = self.obj();
        let (bx, by) = self.buffer_point(x, y);
        let (line, _) = obj.line_at_y(by);
        let (ly, lh) = obj.line_yrange(&line);
        if by < ly || by >= ly + lh {
            return None;
        }
        let ls = line.offset().max(0) as usize;
        let mut le = line;
        le.forward_line();
        let le = le.offset().max(0) as usize;
        let boxes: Vec<CharRange> = {
            let mut eng = self.eng.borrow_mut();
            eng.ensure_current();
            let doc = eng.doc.as_ref()?;
            doc.decorations_starting_in(ls, le.max(ls + 1))
                .into_iter()
                .filter(|d| matches!(d.kind, DecorationKind::TaskBox { .. }))
                .map(|d| d.range)
                .collect()
        };
        let g = self.geo();
        let (px, py) = (bx as f32, by as f32);
        boxes.into_iter().find(|r| {
            let (x0, y0, side) = g.task_box(r);
            px >= x0 - 1.0
                && px <= x0 + side + 1.0
                && py >= y0 - 1.0
                && py <= y0 + side + 1.0
                && self.bracket_text(r).is_some()
        })
    }

    /// The bracket's text when it is still `[ ]`, `[x]` or `[X]`.
    fn bracket_text(&self, r: &CharRange) -> Option<char> {
        if r.len() != 3 {
            return None;
        }
        let b = self.buffer();
        if r.end > b.char_count().max(0) as usize {
            return None;
        }
        let t = b
            .slice(
                &b.iter_at_offset(r.start as i32),
                &b.iter_at_offset(r.end as i32),
                true,
            )
            .to_string();
        match t.as_str() {
            "[ ]" => Some(' '),
            "[x]" => Some('x'),
            "[X]" => Some('X'),
            _ => None,
        }
    }

    // ------------------------------------------------------------ actions

    /// Flips a task box in the source as one undo step.
    pub(crate) fn toggle_task(&self, bracket: &CharRange) -> bool {
        let Some(cur) = self.bracket_text(bracket) else {
            return false;
        };
        let obj = self.obj();
        if !obj.is_editable() {
            return false;
        }
        let new = if cur == ' ' { "x" } else { " " };
        let b = self.buffer();
        b.begin_user_action();
        let mut a = b.iter_at_offset(bracket.start as i32 + 1);
        let mut z = b.iter_at_offset(bracket.start as i32 + 2);
        b.delete(&mut a, &mut z);
        b.insert(&mut a, new);
        b.end_user_action();
        true
    }

    /// Classifies the link again (the folder may have changed) and hands it to
    /// the app. Returns false when the text changed since the parse.
    pub(crate) fn activate_link(&self, l: &LinkSpan) -> bool {
        let trusted = {
            let mut eng = self.eng.borrow_mut();
            // Footprints in current coordinates.
            eng.catch_up();
            eng.trusted(&l.full)
        };
        if !trusted {
            return false;
        }
        let target = lmte_links::classify(&l.dest, self.doc_dir.borrow().as_deref());
        let cbs: Vec<_> = self.link_cbs.borrow().clone();
        let obj = self.obj();
        for cb in cbs {
            cb(&obj, &target);
        }
        true
    }

    pub(crate) fn activate_at_caret(&self) -> bool {
        if self.mode.get() != ViewMode::Formatted {
            return false;
        }
        let caret = self.caret();
        if let Some((l, _)) = self.link_at_offset(caret, true) {
            return self.activate_link(&l);
        }
        let b = self.buffer();
        let it = b.iter_at_offset(caret as i32);
        let mut ls = it;
        ls.set_line_offset(0);
        let mut le = ls;
        le.forward_line();
        let (ls, le) = (ls.offset().max(0) as usize, le.offset().max(0) as usize);
        let bracket = {
            let mut eng = self.eng.borrow_mut();
            eng.ensure_current();
            eng.doc.as_ref().and_then(|doc| {
                doc.decorations_starting_in(ls, le.max(ls + 1))
                    .into_iter()
                    .find(|d| matches!(d.kind, DecorationKind::TaskBox { .. }))
                    .map(|d| d.range)
            })
        };
        match bracket {
            Some(r) => self.toggle_task(&r),
            None => false,
        }
    }

    fn menu_link(&self) -> Option<(LinkSpan, LinkTarget)> {
        if self.mode.get() != ViewMode::Formatted {
            return None;
        }
        let off = self.menu_offset.get().unwrap_or_else(|| self.caret());
        self.link_at_offset(off, true)
    }

    pub(crate) fn update_actions(&self) {
        let found = self.menu_link();
        let Some(group) = self.actions.borrow().clone() else {
            return;
        };
        let set = |name: &str, on: bool| {
            if let Some(a) = group
                .lookup_action(name)
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
            {
                a.set_enabled(on);
            }
        };
        set(
            "open-link",
            found.as_ref().is_some_and(|(_, t)| t.is_activatable()),
        );
        set("copy-link", found.is_some());
    }

    fn menu_open_link(&self) {
        if let Some((l, t)) = self.menu_link()
            && t.is_activatable()
        {
            self.activate_link(&l);
        }
    }

    fn menu_copy_link(&self) {
        let Some((l, t)) = self.menu_link() else {
            return;
        };
        let text = match t {
            LinkTarget::External { uri, .. } => uri,
            LinkTarget::Refused { display, .. } => display,
            _ => l.dest.clone(),
        };
        self.obj().clipboard().set_text(&text);
    }

    // ------------------------------------------------------------ anchors

    pub(crate) fn scroll_to_anchor(&self, fragment: &str) -> bool {
        let fragment = fragment.strip_prefix('#').unwrap_or(fragment);
        let mut slugger = Slugger::default();
        for (start, text) in self.headings() {
            let s = slugger.next(&text);
            if slug::matches(&s, fragment) {
                let obj = self.obj();
                let b = self.buffer();
                b.place_cursor(&b.iter_at_offset(start as i32));
                obj.scroll_to_mark(&b.get_insert(), 0.0, true, 0.0, 0.0);
                return true;
            }
        }
        false
    }

    /// Headings in document order: (start offset, visible text).
    fn headings(&self) -> Vec<(usize, String)> {
        let b = self.buffer();
        let text = b.text(&b.start_iter(), &b.end_iter(), true).to_string();
        if self.mode.get() == ViewMode::Formatted {
            let mut eng = self.eng.borrow_mut();
            eng.ensure_current();
            if let Some(doc) = eng.doc.as_ref() {
                let mut hidden: Vec<CharRange> = doc
                    .spans()
                    .chain(doc.shelved())
                    .filter(|s| s.role == Role::Hidden)
                    .map(|s| s.range)
                    .collect();
                crate::ranges::normalize(&mut hidden);
                return heading_texts(doc.spans(), &text, &hidden);
            }
        }
        if text.len() > crate::force::PLAIN_BYTES {
            return Vec::new();
        }
        let parsed = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let doc = lmte_md::parse(&text, &lmte_md::ParseOptions::default()).ok();
                (doc, text)
            })
            .ok()
            .and_then(|h| h.join().ok());
        match parsed {
            Some((Some(doc), text)) => {
                let mut hidden: Vec<CharRange> = doc
                    .spans
                    .iter()
                    .filter(|s| s.role == Role::Hidden)
                    .map(|s| s.range.clone())
                    .collect();
                crate::ranges::normalize(&mut hidden);
                heading_texts(doc.spans.iter().cloned(), &text, &hidden)
            }
            _ => Vec::new(),
        }
    }
}

/// The visible text of each heading: its characters minus hidden markers and
/// line ends, trimmed.
pub(crate) fn heading_texts(
    spans: impl Iterator<Item = Span>,
    text: &str,
    hidden: &[CharRange],
) -> Vec<(usize, String)> {
    let mut heads: Vec<CharRange> = spans
        .filter(|s| matches!(s.role, Role::Heading(_)))
        .map(|s| s.range)
        .collect();
    heads.sort_by_key(|r| r.start);
    let mut out = Vec::with_capacity(heads.len());
    // Walk the text once, char by char, collecting heading characters.
    let mut hi = 0;
    let mut cur = String::new();
    let mut h = 0;
    for (ci, c) in text.chars().enumerate() {
        while h < heads.len() && heads[h].end <= ci {
            out.push((heads[h].start, cur.trim().to_owned()));
            cur.clear();
            h += 1;
        }
        if h >= heads.len() {
            break;
        }
        if ci < heads[h].start {
            continue;
        }
        while hi < hidden.len() && hidden[hi].end <= ci {
            hi += 1;
        }
        let is_hidden = hidden.get(hi).is_some_and(|r| r.start <= ci);
        if !is_hidden && !matches!(c, '\n' | '\r' | '\u{2029}') {
            cur.push(c);
        }
    }
    while h < heads.len() {
        out.push((heads[h].start, cur.trim().to_owned()));
        cur.clear();
        h += 1;
    }
    out
}
