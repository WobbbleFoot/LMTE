//! The scrolling part of the tab strip: the row of tab items, the arrows that
//! appear when the tabs overflow, wheel scrolling, and keeping the active tab
//! in view.
//!
//! `GtkViewport::scroll_to` measures the item it is given. A tab item added
//! in this frame has no allocation yet (0 × 0 at x = 0), so scrolling to it
//! right away scrolls to the start of the strip. [`TabStrip::reveal`]
//! therefore scrolls again from tick callbacks, once the item has been laid
//! out.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4 as gtk;

/// Frames a reveal waits for its item's first allocation before giving up.
const MAX_WAIT_FRAMES: u32 = 120;
/// Allocated frames a reveal re-checks (an item that had an allocation can
/// still move in the next layout, for example when a tab is added before it).
const SETTLE_FRAMES: u32 = 2;
/// Pixels one wheel notch scrolls the strip.
const WHEEL_STEP: f64 = 48.0;
/// The least an arrow press scrolls, unless the strip is at its end.
const MIN_STEP: f64 = 24.0;

struct Reveal {
    item: glib::WeakRef<gtk::Widget>,
    waited: u32,
    settled: u32,
}

pub struct TabStrip {
    /// What goes into the titlebar: left arrow, the scrolled tabs, right arrow.
    pub root: gtk::Box,
    pub tab_box: gtk::Box,
    pub viewport: gtk::Viewport,
    pub scroller: gtk::ScrolledWindow,
    pub left: gtk::Button,
    pub right: gtk::Button,
    reveal: RefCell<Option<Reveal>>,
    ticking: Cell<bool>,
    arrows_queued: Cell<bool>,
}

fn arrow(icon: &str, label: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(label)
        .focus_on_click(false)
        .focusable(false)
        .visible(false)
        .valign(gtk::Align::End)
        .build();
    b.add_css_class("lmte-tabscroll");
    b.update_property(&[gtk::accessible::Property::Label(label)]);
    b
}

impl TabStrip {
    pub fn new() -> Rc<Self> {
        let tab_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tab_box.add_css_class("lmte-tabs");
        tab_box.set_accessible_role(gtk::AccessibleRole::TabList);
        let viewport = gtk::Viewport::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        viewport.set_child(Some(&tab_box));
        viewport.set_scroll_to_focus(true);
        let scroller = gtk::ScrolledWindow::builder()
            .hexpand(false)
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .child(&viewport)
            .build();
        let left = arrow("pan-start-symbolic", "Scroll tabs left");
        let right = arrow("pan-end-symbolic", "Scroll tabs right");
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(&left);
        root.append(&scroller);
        root.append(&right);

        let this = Rc::new(Self {
            root,
            tab_box,
            viewport,
            scroller,
            left,
            right,
            reveal: RefCell::new(None),
            ticking: Cell::new(false),
            arrows_queued: Cell::new(false),
        });
        this.connect();
        this
    }

    fn connect(self: &Rc<Self>) {
        let adj = self.hadjustment();
        let w = Rc::downgrade(self);
        adj.connect_changed(move |_| {
            if let Some(s) = w.upgrade() {
                s.queue_arrows();
            }
        });
        let w = Rc::downgrade(self);
        adj.connect_value_changed(move |_| {
            if let Some(s) = w.upgrade() {
                s.queue_arrows();
            }
        });
        let w = Rc::downgrade(self);
        self.left.connect_clicked(move |_| {
            if let Some(s) = w.upgrade() {
                s.step(false);
            }
        });
        let w = Rc::downgrade(self);
        self.right.connect_clicked(move |_| {
            if let Some(s) = w.upgrade() {
                s.step(true);
            }
        });

        // A vertical wheel scrolls the strip sideways (the scrolled window
        // itself only follows horizontal deltas there).
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        scroll.connect_scroll(move |c, _, dy| {
            let Some(s) = w.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if dy == 0.0 {
                return glib::Propagation::Proceed;
            }
            let px = match c.unit() {
                gdk::ScrollUnit::Surface => dy,
                _ => dy * WHEEL_STEP,
            };
            s.scroll_by(px);
            glib::Propagation::Stop
        });
        self.scroller.add_controller(scroll);
    }

    pub fn hadjustment(&self) -> gtk::Adjustment {
        self.scroller.hadjustment()
    }

    fn scroll_by(&self, px: f64) {
        let adj = self.hadjustment();
        let max = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() + px).clamp(adj.lower(), max));
    }

    /// `(x, width)` of every tab item in strip coordinates.
    fn items(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        let mut child = self.tab_box.first_child();
        while let Some(c) = child {
            if c.get_visible()
                && let Some(b) = c.compute_bounds(&self.tab_box)
            {
                out.push((f64::from(b.x()), f64::from(b.width())));
            }
            child = c.next_sibling();
        }
        out
    }

    /// The arrows: brings the next hidden tab on that side fully into view.
    /// A tab that is cut off by less than [`MIN_STEP`] pixels does not count
    /// as hidden, so every press moves the strip visibly.
    pub fn step(&self, forward: bool) {
        let adj = self.hadjustment();
        let (v, page) = (adj.value(), adj.page_size());
        let items = self.items();
        let target = if forward {
            items
                .iter()
                .find(|(x, w)| x + w > v + page + MIN_STEP)
                .map(|(x, w)| x + w - page)
                .unwrap_or(adj.upper() - page)
        } else {
            items
                .iter()
                .rev()
                .find(|(x, _)| *x < v - MIN_STEP)
                .map(|(x, _)| *x)
                .unwrap_or(adj.lower())
        };
        let max = (adj.upper() - page).max(adj.lower());
        adj.set_value(target.clamp(adj.lower(), max));
    }

    /// Whether `item` lies entirely inside the visible part of the strip.
    #[cfg(any(test, debug_assertions))]
    pub fn is_fully_visible(&self, item: &impl IsA<gtk::Widget>) -> bool {
        let item = item.as_ref();
        if item.width() <= 0 {
            return false;
        }
        let Some(b) = item.compute_bounds(&self.viewport) else {
            return false;
        };
        let page = f64::from(self.viewport.width());
        f64::from(b.x()) >= -0.5 && f64::from(b.x() + b.width()) <= page + 0.5
    }

    /// Keeps `item` (the active tab) in view: scrolls now when it has been
    /// laid out, and again from the next frames, after layout has placed it.
    pub fn reveal(self: &Rc<Self>, item: &impl IsA<gtk::Widget>) {
        let item = item.as_ref();
        let allocated = item.width() > 0;
        if allocated {
            self.viewport.scroll_to(item, None::<gtk::ScrollInfo>);
        }
        *self.reveal.borrow_mut() = Some(Reveal {
            item: item.downgrade(),
            waited: 0,
            settled: u32::from(allocated),
        });
        if !self.ticking.replace(true) {
            let w: Weak<Self> = Rc::downgrade(self);
            self.viewport.add_tick_callback(move |_, _| {
                let Some(s) = w.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if s.poll() {
                    glib::ControlFlow::Continue
                } else {
                    s.ticking.set(false);
                    glib::ControlFlow::Break
                }
            });
        }
    }

    /// One frame of a pending reveal. Returns whether it still pends.
    pub fn poll(&self) -> bool {
        let mut slot = self.reveal.borrow_mut();
        let Some(r) = slot.as_mut() else {
            return false;
        };
        let Some(item) = r.item.upgrade() else {
            *slot = None;
            return false;
        };
        // Removed from the strip meanwhile.
        if !item.is_ancestor(&self.tab_box) {
            *slot = None;
            return false;
        }
        if item.width() <= 0 {
            r.waited += 1;
            if r.waited >= MAX_WAIT_FRAMES {
                *slot = None;
                return false;
            }
            return true;
        }
        self.viewport.scroll_to(&item, None::<gtk::ScrollInfo>);
        r.settled += 1;
        if r.settled > SETTLE_FRAMES {
            *slot = None;
            return false;
        }
        true
    }

    fn queue_arrows(self: &Rc<Self>) {
        if self.arrows_queued.replace(true) {
            return;
        }
        // Not from inside the allocation that changed the adjustment:
        // showing or hiding an arrow resizes the strip.
        let w = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(s) = w.upgrade() {
                s.arrows_queued.set(false);
                s.update_arrows();
            }
        });
    }

    /// Shows the arrows while the tabs do not fit, and dims the one that
    /// cannot scroll further.
    pub fn update_arrows(&self) {
        let adj = self.hadjustment();
        let shown = self.left.get_visible();
        // With the arrows shown, the tabs would also fit in the room the
        // arrows take, so they hide only when the tabs fit in both.
        let arrows = if shown {
            let natural = |b: &gtk::Button| b.measure(gtk::Orientation::Horizontal, -1).1;
            f64::from(natural(&self.left) + natural(&self.right))
        } else {
            0.0
        };
        let overflow = adj.upper() > adj.page_size() + arrows + 0.5;
        if overflow != shown {
            self.left.set_visible(overflow);
            self.right.set_visible(overflow);
        }
        let max = adj.upper() - adj.page_size();
        self.left.set_sensitive(adj.value() > adj.lower() + 0.5);
        self.right.set_sensitive(adj.value() < max - 0.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM_W: i32 = 120;

    /// A strip in an unshown window, laid out by hand at `width`.
    struct Fixture {
        strip: Rc<TabStrip>,
        _win: gtk::Window,
        width: i32,
    }

    impl Fixture {
        fn new(width: i32, tabs: usize) -> Self {
            let strip = TabStrip::new();
            let win = gtk::Window::new();
            win.set_child(Some(&strip.root));
            let f = Fixture {
                strip,
                _win: win,
                width,
            };
            for _ in 0..tabs {
                f.add();
            }
            f.layout();
            f
        }

        fn add(&self) -> gtk::Box {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            b.set_size_request(ITEM_W, 30);
            self.strip.tab_box.append(&b);
            b
        }

        fn layout(&self) {
            let root = &self.strip.root;
            let _ = root.measure(gtk::Orientation::Horizontal, -1);
            let _ = root.measure(gtk::Orientation::Vertical, self.width);
            root.size_allocate(&gtk::Allocation::new(0, 0, self.width, 34), -1);
        }

        /// What the frame clock does: tick (UPDATE), then layout.
        fn frame(&self) -> bool {
            let pending = self.strip.poll();
            self.layout();
            pending
        }

        fn item(&self, i: usize) -> gtk::Widget {
            let mut c = self.strip.tab_box.first_child();
            for _ in 0..i {
                c = c.and_then(|w| w.next_sibling());
            }
            c.expect("item")
        }
    }

    /// The bug: right after a tab is added, `scroll_to` sees an item with no
    /// allocation and leaves the strip at the start.
    #[test]
    fn a_new_tab_is_scrolled_into_view() {
        gtk::test_synced(|| {
            let f = Fixture::new(400, 30);
            let adj = f.strip.hadjustment();
            assert_eq!(adj.value(), 0.0);
            let new = f.add();
            f.strip.reveal(&new);
            // Nothing could be done before layout.
            assert!(!f.strip.is_fully_visible(&new));
            let mut frames = 0;
            while f.frame() {
                frames += 1;
                assert!(frames < 10, "the reveal never finished");
            }
            assert!(
                f.strip.is_fully_visible(&new),
                "value {} page {} upper {}",
                adj.value(),
                adj.page_size(),
                adj.upper()
            );
            assert!(adj.value() > 0.0);
        });
    }

    #[test]
    fn existing_tabs_scroll_at_once_and_reveal_follows_the_last_call() {
        gtk::test_synced(|| {
            let f = Fixture::new(400, 30);
            let last = f.item(29);
            f.strip.reveal(&last);
            f.layout();
            assert!(f.strip.is_fully_visible(&last), "no frame needed");
            // Two reveals before a frame: the second one wins.
            let first = f.item(0);
            let new = f.add();
            f.strip.reveal(&new);
            f.strip.reveal(&first);
            while f.frame() {}
            assert!(f.strip.is_fully_visible(&first));
            assert!(!f.strip.is_fully_visible(&new));
        });
    }

    #[test]
    fn a_tab_removed_before_layout_ends_the_reveal() {
        gtk::test_synced(|| {
            let f = Fixture::new(400, 30);
            let new = f.add();
            f.strip.reveal(&new);
            f.strip.tab_box.remove(&new);
            assert!(!f.strip.poll(), "nothing left to reveal");
            assert!(!f.strip.poll());
        });
    }

    #[test]
    fn a_reveal_that_never_gets_laid_out_gives_up() {
        gtk::test_synced(|| {
            let f = Fixture::new(400, 3);
            let new = f.add();
            f.strip.reveal(&new);
            let mut n = 0;
            while f.strip.poll() {
                n += 1;
                assert!(n <= MAX_WAIT_FRAMES, "polled forever");
            }
            assert_eq!(n, MAX_WAIT_FRAMES - 1);
        });
    }

    #[test]
    fn arrows_show_only_when_the_tabs_overflow() {
        gtk::test_synced(|| {
            let f = Fixture::new(800, 3);
            f.strip.update_arrows();
            f.layout();
            assert!(!f.strip.left.get_visible() && !f.strip.right.get_visible());

            for _ in 0..10 {
                f.add();
            }
            f.layout();
            f.strip.update_arrows();
            f.layout();
            assert!(f.strip.left.get_visible() && f.strip.right.get_visible());
            // At the start: only the right arrow can scroll.
            assert!(!f.strip.left.is_sensitive());
            assert!(f.strip.right.is_sensitive());
            // Stable: a second update with the arrows shown keeps them.
            f.strip.update_arrows();
            f.layout();
            assert!(f.strip.left.get_visible());

            // Back to few tabs: hidden again.
            while f.strip.tab_box.first_child().is_some() {
                let c = f.strip.tab_box.first_child().unwrap();
                f.strip.tab_box.remove(&c);
                if f.strip.items().len() == 3 {
                    break;
                }
            }
            f.layout();
            f.strip.update_arrows();
            f.layout();
            assert!(!f.strip.left.get_visible());
        });
    }

    #[test]
    fn arrow_steps_bring_the_next_hidden_tab_into_view() {
        gtk::test_synced(|| {
            // 401 px: the last tab in view is cut off by a few pixels, which
            // must not make a press scroll only those pixels.
            for width in [400, 401, 437] {
                let f = Fixture::new(width, 12);
                f.strip.update_arrows();
                f.layout();
                let adj = f.strip.hadjustment();
                let page = adj.page_size();
                assert!(
                    page > 0.0 && page < f64::from(width),
                    "the arrows take room"
                );
                let max = adj.upper() - page;
                let in_view = |f: &Fixture| -> Vec<usize> {
                    (0..12)
                        .filter(|&i| f.strip.is_fully_visible(&f.item(i)))
                        .collect()
                };
                let mut seen: std::collections::BTreeSet<usize> = in_view(&f).into_iter().collect();
                // Right, press by press, to the end.
                let mut presses = 0;
                while adj.value() < max - 0.5 {
                    let before = adj.value();
                    let right_before = *in_view(&f).last().unwrap();
                    f.strip.step(true);
                    f.layout();
                    presses += 1;
                    assert!(presses < 20, "never reached the end");
                    let moved = adj.value() - before;
                    assert!(
                        moved >= MIN_STEP || (adj.value() - max).abs() < 0.5,
                        "width {width}: a press moved only {moved}"
                    );
                    let now = in_view(&f);
                    // The next hidden tab is now entirely in view.
                    assert!(now.contains(&(right_before + 1)), "width {width}: {now:?}");
                    seen.extend(now);
                }
                assert_eq!(seen.len(), 12, "every tab was shown: {seen:?}");
                f.strip.update_arrows();
                assert!(!f.strip.right.is_sensitive() && f.strip.left.is_sensitive());
                // At the end, a press right changes nothing.
                let v = adj.value();
                f.strip.step(true);
                assert_eq!(adj.value(), v);
                // Left, press by press, back to the start.
                while adj.value() > 0.5 {
                    let before = adj.value();
                    let left_before = in_view(&f)[0];
                    f.strip.step(false);
                    f.layout();
                    presses += 1;
                    assert!(presses < 40, "never reached the start");
                    assert!(before - adj.value() >= MIN_STEP || adj.value() == 0.0);
                    assert!(in_view(&f).contains(&(left_before - 1)));
                }
                assert_eq!(adj.value(), 0.0);
                f.strip.update_arrows();
                assert!(f.strip.right.is_sensitive() && !f.strip.left.is_sensitive());
            }
        });
    }

    #[test]
    fn wheel_scrolling_stays_in_bounds() {
        gtk::test_synced(|| {
            let f = Fixture::new(400, 12);
            let adj = f.strip.hadjustment();
            f.strip.scroll_by(-1000.0);
            assert_eq!(adj.value(), 0.0);
            f.strip.scroll_by(WHEEL_STEP);
            assert_eq!(adj.value(), WHEEL_STEP);
            f.strip.scroll_by(1.0e9);
            assert!((adj.value() - (adj.upper() - adj.page_size())).abs() < 0.5);
        });
    }
}
