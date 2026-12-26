//! The `MarkdownView` GObject: fields, signal wiring and virtual functions.
//! The pipeline lives in `pipeline.rs`, drawing in `decor.rs`, interaction in
//! `interact.rs`, tables in `tables.rs` and code highlighting in `highlight.rs`;
//! they all add methods to the private struct below.

use super::*;

use crate::buffer::LmteBuffer;
use crate::engine::Engine;
use crate::force::ContentStats;
use crate::tags::{TagKind, Tags};
use crate::worker::{self, Job};
use gtk::gio;
use gtk::subclass::prelude::*;
use lmte_model::CharRange;
use sourceview5::prelude::*;
use sourceview5::subclass::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub(crate) type LinkCb = Rc<dyn Fn(&super::MarkdownView, &LinkTarget)>;
pub(crate) type ModeCb = Rc<dyn Fn(&super::MarkdownView)>;
pub(crate) type CaretLinkCb = Rc<dyn Fn(&super::MarkdownView, Option<String>)>;
pub(crate) type LinkFn = Box<dyn Fn(&super::MarkdownView, &LinkTarget)>;
pub(crate) type CaretLinkFn = Box<dyn Fn(&super::MarkdownView, Option<String>)>;

/// A press the view claimed, acted on at release.
#[derive(Clone, Debug)]
pub(crate) enum Press {
    Task { bracket: CharRange },
    Link { full: CharRange },
}

#[derive(Default)]
pub struct MarkdownView {
    pub(crate) id: Cell<u64>,
    pub(crate) eng: RefCell<Engine>,
    pub(crate) tags: RefCell<Option<Tags>>,
    /// Set while LMTE itself applies or removes tags (the apply-tag guard).
    pub(crate) applying: Cell<bool>,
    /// Set while `set_text` replaces the text: buffer signals are ignored.
    pub(crate) suspend: Cell<bool>,
    /// A new text is being put in: nothing of it is laid out yet, and the
    /// view will show its top.
    pub(crate) opening: Cell<bool>,
    /// The code and tables near the screen may lack colours and pads while
    /// tag work is left elsewhere ([`Self::post_near`]).
    pub(crate) near_post: Cell<bool>,
    pub(crate) prefer_formatted: Cell<bool>,
    pub(crate) mode: Cell<ViewMode>,
    pub(crate) forced: Cell<Option<ForceReason>>,
    /// A slow parse or parser panic: kept until the text is replaced.
    pub(crate) sticky: Cell<Option<ForceReason>>,
    pub(crate) stats: Cell<ContentStats>,
    /// A mode change waits for the next fixup (never inside a signal handler).
    pub(crate) mode_pending: Cell<bool>,
    /// (start, end) offsets of the deletion in progress.
    pub(crate) pending_delete: Cell<Option<(i32, i32)>>,
    pub(crate) appearance: RefCell<Appearance>,
    pub(crate) doc_dir: RefCell<Option<PathBuf>>,
    pub(crate) link_cbs: RefCell<Vec<LinkCb>>,
    pub(crate) mode_cbs: RefCell<Vec<ModeCb>>,
    pub(crate) caret_link_cbs: RefCell<Vec<CaretLinkCb>>,
    pub(crate) caret_link: RefCell<Option<String>>,
    pub(crate) css: RefCell<Option<gtk::CssProvider>>,

    pub(crate) debounce: RefCell<Option<glib::SourceId>>,
    pub(crate) first_unprocessed: Cell<Option<Instant>>,
    /// When the debounce is due: 50 ms after the last edit, at most 60 ms
    /// after the first unprocessed one.
    pub(crate) parse_due: Cell<Option<Instant>>,
    pub(crate) fixup_src: RefCell<Option<glib::SourceId>>,
    pub(crate) slice_src: RefCell<Option<glib::SourceId>>,
    pub(crate) post_src: RefCell<Option<glib::SourceId>>,
    pub(crate) budget_src: RefCell<Option<glib::SourceId>>,
    pub(crate) hold_src: RefCell<Option<glib::SourceId>>,
    pub(crate) resize_src: RefCell<Option<glib::SourceId>>,
    /// Maps the document after a burst of edits, in its own dispatch.
    pub(crate) map_src: RefCell<Option<glib::SourceId>>,
    pub(crate) inflight: RefCell<Option<Arc<Job>>>,
    pub(crate) want_parse: Cell<bool>,
    pub(crate) generation: Cell<u64>,
    /// The overlays (refused links, table source, delimiter rows, layout)
    /// need a re-diff: a new document or a table mode change.
    pub(crate) overlays_stale: Cell<bool>,
    /// The reveal changed: the Dim and delimiter-row layers need a re-diff.
    pub(crate) dim_stale: Cell<bool>,
    /// Text was inserted: the no-hyphens tag must cover it.
    pub(crate) hyphens_stale: Cell<bool>,
    /// Serial of the text's Pango context when the tags were last styled.
    pub(crate) measure_serial: Cell<u32>,
    /// The text's font changed since: restyle in the next fixup.
    pub(crate) restyle_pending: Cell<bool>,
    /// The caret moved or the document changed: recompute the reveal.
    pub(crate) reveal_stale: Cell<bool>,

    pub(crate) ctrl_held: Cell<bool>,
    pub(crate) pointer: Cell<Option<(f64, f64)>>,
    pub(crate) pointer_on_link: Cell<bool>,
    pub(crate) press: RefCell<Option<Press>>,
    pub(crate) menu_offset: Cell<Option<usize>>,
    pub(crate) actions: RefCell<Option<gio::SimpleActionGroup>>,
    pub(crate) scratch: RefCell<crate::highlight::Scratch>,
    pub(crate) vadj: RefCell<Option<(gtk::Adjustment, glib::SignalHandlerId)>>,
    pub(crate) last_width: Cell<i32>,
    pub(crate) scale: Cell<f64>,
    /// Counters for tests and diagnostics: results applied, stray tags
    /// cleared, reveal changes.
    pub(crate) counters: Cell<(u64, u64, u64)>,
    /// A copy of the buffer text for parse snapshots.
    pub(crate) mirror: RefCell<crate::mirror::Mirror>,
    /// Edits since the last pre-redraw fixup.
    pub(crate) edits_unsettled: Cell<usize>,
    /// A burst of edits skipped the per-edit line-length bookkeeping: `stats`
    /// is recomputed from the text mirror before it is read.
    pub(crate) stats_stale: Cell<bool>,
}

/// Past this many edits before a fixup (Replace All, an undo), the line
/// lengths are no longer asked of GTK edit by edit: one scan of the text
/// mirror at the fixup replaces thousands of line queries.
const BULK_STATS: usize = 64;

#[glib::object_subclass]
impl ObjectSubclass for MarkdownView {
    const NAME: &'static str = "LmteMarkdownView";
    type Type = super::MarkdownView;
    type ParentType = sourceview5::View;
}

impl ObjectImpl for MarkdownView {
    fn constructed(&self) {
        let _t = crate::prof::Scope::new("new: total");
        crate::prof::time("new: parent", || self.parent_constructed());
        crate::prof::time("new: sourceview init", sourceview5::init);
        let obj = self.obj();
        let id = worker::next_view_id();
        self.id.set(id);
        worker::register(id, &obj);

        let buffer = crate::prof::time("new: buffer", LmteBuffer::new);
        crate::prof::time("new: buffer setup", || {
            buffer.set_highlight_syntax(false);
            buffer.set_highlight_matching_brackets(false);
            // Formatted view: no style scheme (see `apply_scheme`).
            buffer.set_style_scheme(None);
            obj.set_buffer(Some(&buffer));
        });
        *self.tags.borrow_mut() = Some(Tags::new(buffer.tag_table()));

        obj.set_wrap_mode(gtk::WrapMode::WordChar);
        obj.set_monospace(false);
        obj.set_top_margin(16);
        obj.set_bottom_margin(16);
        obj.set_left_margin(24);
        obj.set_right_margin(24);
        obj.set_pixels_inside_wrap(3);
        obj.set_pixels_below_lines(2);
        obj.set_has_tooltip(true);
        obj.add_css_class(&format!("lmte-mdv-{id}"));
        self.prefer_formatted.set(true);
        self.mode.set(ViewMode::Formatted);
        self.scale.set(1.0);

        let provider = gtk::CssProvider::new();
        crate::prof::time("new: css provider", || {
            gtk::style_context_add_provider_for_display(
                &WidgetExt::display(&*obj),
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            )
        });
        *self.css.borrow_mut() = Some(provider);
        crate::prof::time("new: appearance", || {
            self.apply_appearance(&Appearance::default(), true)
        });

        crate::prof::time("new: connect", || self.connect_buffer(&buffer));
        crate::prof::time("new: interaction", || self.install_interaction());

        let w = obj.downgrade();
        obj.connect_notify_local(Some("vadjustment"), move |_, _| {
            if let Some(v) = w.upgrade() {
                v.imp().watch_vadjustment();
            }
        });
        let w = obj.downgrade();
        obj.connect_notify_local(Some("scale-factor"), move |_, _| {
            if let Some(v) = w.upgrade() {
                v.imp().on_scale_changed();
            }
        });
        self.watch_vadjustment();
    }

    fn dispose(&self) {
        worker::unregister(self.id.get());
        for slot in [
            &self.debounce,
            &self.fixup_src,
            &self.slice_src,
            &self.post_src,
            &self.budget_src,
            &self.hold_src,
            &self.resize_src,
            &self.map_src,
        ] {
            if let Some(id) = slot.take() {
                id.remove();
            }
        }
        if let Some((adj, h)) = self.vadj.take() {
            adj.disconnect(h);
        }
        if let Some(p) = self.css.take() {
            gtk::style_context_remove_provider_for_display(&WidgetExt::display(&*self.obj()), &p);
        }
        self.inflight.take();
    }
}

impl WidgetImpl for MarkdownView {
    fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
        crate::bench::frame_work(|| {
            crate::prof::time("update_column", || self.update_column(width))
        });
        crate::prof::time("size_allocate(gtk)", || {
            self.parent_size_allocate(width, height, baseline)
        });
        // A font change from the view's CSS reaches the text's Pango context
        // only when GTK validates styles: the measured list indents and task
        // pads are redone then (in the fixup, not during allocation).
        if self.obj().ltr_context().serial() != self.measure_serial.get() {
            self.restyle_pending.set(true);
            self.schedule_fixup();
        }
    }
}

impl TextViewImpl for MarkdownView {
    fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
        self.parent_snapshot_layer(layer, snapshot.clone());
        if self.mode.get() == ViewMode::Formatted {
            crate::bench::frame_work(|| {
                crate::prof::time("draw_layer", || self.draw_layer(layer, &snapshot))
            });
        }
    }

    fn paste_clipboard(&self) {
        self.lmte_buffer()
            .open_conversion(std::time::Duration::from_secs(2));
        self.parent_paste_clipboard();
    }
}

impl ViewImpl for MarkdownView {}

impl MarkdownView {
    pub(crate) fn lmte_buffer(&self) -> LmteBuffer {
        self.obj()
            .buffer()
            .downcast::<LmteBuffer>()
            .expect("the view keeps its own buffer")
    }

    pub(crate) fn buffer(&self) -> gtk::TextBuffer {
        self.obj().buffer()
    }

    /// Runs `f` with the tags (always present after construction).
    pub(crate) fn with_tags<R>(&self, f: impl FnOnce(&mut Tags) -> R) -> R {
        let mut t = self.tags.borrow_mut();
        f(t.as_mut().expect("tags exist after construction"))
    }

    pub(crate) fn caret(&self) -> usize {
        let b = self.buffer();
        b.iter_at_mark(&b.get_insert()).offset().max(0) as usize
    }

    fn connect_buffer(&self, buffer: &LmteBuffer) {
        let obj = self.obj();

        let w = obj.downgrade();
        buffer.connect_insert_text(move |_, iter, _| {
            if let Some(v) = w.upgrade() {
                v.imp().before_insert(iter.offset());
            }
        });
        let w = obj.downgrade();
        buffer.connect_local("insert-text", true, move |_| {
            if let Some(v) = w.upgrade() {
                v.imp().after_insert();
            }
            None
        });
        let w = obj.downgrade();
        buffer.connect_delete_range(move |_, s, e| {
            if let Some(v) = w.upgrade() {
                v.imp().before_delete(s, e);
            }
        });
        let w = obj.downgrade();
        buffer.connect_local("delete-range", true, move |_| {
            if let Some(v) = w.upgrade() {
                v.imp().after_delete();
            }
            None
        });
        let w = obj.downgrade();
        buffer.connect_local("apply-tag", true, move |vals| {
            if let Some(v) = w.upgrade() {
                let imp = v.imp();
                if !imp.applying.get() && !imp.suspend.get() {
                    let tag = vals.get(1).and_then(|x| x.get::<gtk::TextTag>().ok());
                    let s = vals.get(2).and_then(|x| x.get::<gtk::TextIter>().ok());
                    let e = vals.get(3).and_then(|x| x.get::<gtk::TextIter>().ok());
                    if let (Some(tag), Some(s), Some(e)) = (tag, s, e) {
                        imp.on_foreign_tag(&tag, s.offset(), e.offset());
                    }
                }
            }
            None
        });
        let w = obj.downgrade();
        buffer.tag_table().connect_tag_changed(move |_, tag, _| {
            if let Some(v) = w.upgrade() {
                v.imp().fix_foreign_contrast(tag);
            }
        });
        let w = obj.downgrade();
        buffer.tag_table().connect_tag_added(move |_, tag| {
            if let Some(v) = w.upgrade() {
                v.imp().fix_foreign_contrast(tag);
            }
        });
        let w = obj.downgrade();
        buffer.connect_mark_set(move |b, _, mark| {
            if let Some(v) = w.upgrade()
                && mark == &b.get_insert()
            {
                let imp = v.imp();
                imp.reveal_stale.set(true);
                // The context menu follows the caret from now on.
                imp.menu_offset.set(None);
                imp.schedule_fixup();
            }
        });
    }

    // ------------------------------------------------------------ edits

    fn line_len(b: &gtk::TextBuffer, line: i32) -> usize {
        let Some(s) = b.iter_at_line(line) else {
            return 0;
        };
        let mut e = s;
        if !e.ends_line() {
            e.forward_to_line_end();
        }
        (e.offset() - s.offset()).max(0) as usize
    }

    /// The content statistics, recomputed from the text mirror after a burst.
    pub(crate) fn content_stats(&self) -> ContentStats {
        if self.stats_stale.replace(false) {
            self.stats.set(self.mirror.borrow().content_stats());
        }
        self.stats.get()
    }

    fn remove_lines(&self, first: i32, last: i32) {
        if self.stats_stale.get() {
            return;
        }
        let b = self.buffer();
        let mut st = self.stats.get();
        for l in first.max(0)..=last {
            st.remove_line(Self::line_len(&b, l));
        }
        self.stats.set(st);
    }

    fn add_lines(&self, first: i32, last: i32) {
        if self.stats_stale.get() {
            return;
        }
        let b = self.buffer();
        let mut st = self.stats.get();
        for l in first.max(0)..=last {
            st.add_line(Self::line_len(&b, l));
        }
        self.stats.set(st);
    }

    fn before_insert(&self, offset: i32) {
        if self.suspend.get() {
            return;
        }
        if self.stats_stale.get() {
            return;
        }
        crate::prof::time("before_insert", || {
            let b = self.buffer();
            let l = b.iter_at_offset(offset).line();
            self.remove_lines(l - 1, l);
        });
    }

    fn after_insert(&self) {
        crate::prof::time("after_insert", || self.after_insert_now());
    }

    fn after_insert_now(&self) {
        if self.suspend.get() {
            return;
        }
        let lb = self.lmte_buffer();
        let (start, n, _) = lb.last_insert();
        lb.with_last_text(|t| self.mirror.borrow_mut().insert(start.max(0) as usize, t));
        if !self.stats_stale.get() {
            let b = self.buffer();
            let l0 = b.iter_at_offset(start).line();
            let l1 = b.iter_at_offset(start + n).line();
            self.add_lines(l0 - 1, l1);
        }
        let mut st = self.stats.get();
        st.bytes = self.mirror.borrow().bytes();
        self.stats.set(st);
        if n > 0 {
            self.on_edit(lmte_model::edit::Edit::insert(start as usize, n as usize));
        }
    }

    fn before_delete(&self, s: &gtk::TextIter, e: &gtk::TextIter) {
        if self.suspend.get() {
            return;
        }
        crate::prof::time("before_delete", || {
            let (s, e) = if s.offset() <= e.offset() {
                (s, e)
            } else {
                (e, s)
            };
            if !self.stats_stale.get() {
                self.remove_lines(s.line() - 1, e.line());
            }
            self.pending_delete.set(Some((s.offset(), e.offset())));
        });
    }

    fn after_delete(&self) {
        crate::prof::time("after_delete", || self.after_delete_now());
    }

    fn after_delete_now(&self) {
        if self.suspend.get() {
            return;
        }
        let Some((s, e)) = self.pending_delete.take() else {
            return;
        };
        self.mirror
            .borrow_mut()
            .delete(s.max(0) as usize, (e - s).max(0) as usize);
        let mut st = self.stats.get();
        st.bytes = self.mirror.borrow().bytes();
        self.stats.set(st);
        if !self.stats_stale.get() {
            let b = self.buffer();
            let l = b.iter_at_offset(s).line();
            self.add_lines(l - 1, l);
        }
        if e > s {
            self.on_edit(lmte_model::edit::Edit::delete(s as usize, (e - s) as usize));
        }
    }

    /// Bookkeeping for one edit (inside a buffer signal handler: no tag
    /// changes). Constant work per edit apart from the applied-tag models:
    /// the rest is mapped in one batch at the next fixup, and the overlay
    /// layers need no re-diff (their models and targets move together).
    fn on_edit(&self, e: lmte_model::edit::Edit) {
        if self.mode.get() == ViewMode::Formatted {
            crate::prof::time("on_edit(models)", || self.eng.borrow_mut().on_edit(e));
            self.reveal_stale.set(true);
            crate::prof::time("schedule_parse", || self.schedule_parse());
        }
        self.hyphens_stale.set(true);
        let n = self.edits_unsettled.get() + 1;
        self.edits_unsettled.set(n);
        if n > BULK_STATS {
            // A burst: the fixup recomputes the stats and checks the forcing.
            self.stats_stale.set(true);
        } else {
            self.check_forcing();
        }
        self.schedule_fixup();
    }

    /// apply-tag outside the guard: GTK copied a tag on its own (insert_range
    /// from paste, drag, undo). The tag stays until the fixup idle clears it,
    /// so the copied coverage is recorded in the matching applied-tag model
    /// right away (bookkeeping only, no tag change here): an edit at the
    /// copied run's edge before the fixup then moves the model exactly as GTK
    /// moves the merged tag. Outside Formatted view no LMTE tag belongs
    /// anywhere and the models are empty.
    fn on_foreign_tag(&self, tag: &gtk::TextTag, s: i32, e: i32) {
        if s >= e {
            return;
        }
        let _t = crate::prof::Scope::new("on_foreign_tag");
        let kind = self.tags.borrow().as_ref().and_then(|t| t.kind_of(tag));
        let Some(kind) = kind else {
            return;
        };
        if kind == TagKind::NoHyphens {
            // Belongs on every character; a copy is no stray.
            return;
        }
        let r = s as usize..e as usize;
        let mut eng = self.eng.borrow_mut();
        eng.catch_up();
        if self.mode.get() == ViewMode::Formatted
            && let Some((model, role)) = eng.model_for(kind)
        {
            model.record(&[], &[(r.clone(), role)]);
        }
        eng.strays.push((r, kind));
        drop(eng);
        self.schedule_fixup();
    }

    /// Re-evaluates the content forcing rules; a change is applied at the next fixup.
    pub(crate) fn check_forcing(&self) {
        let reason = force::reason(&self.content_stats(), self.sticky.get());
        let mode = force::mode_for(reason, self.prefer_formatted.get());
        if reason != self.forced.get() || mode != self.mode.get() {
            self.mode_pending.set(true);
            self.schedule_fixup();
        }
    }

    // ------------------------------------------------------------ appearance

    pub(crate) fn apply_appearance(&self, a: &Appearance, first: bool) {
        let old = self.appearance.replace(a.clone());
        let obj = self.obj();
        obj.set_wrap_mode(if a.word_wrap {
            gtk::WrapMode::WordChar
        } else {
            gtk::WrapMode::None
        });
        let z = a.zoom.clamp(0.1, 10.0);
        obj.set_pixels_inside_wrap((3.0 * z).round() as i32);
        obj.set_pixels_below_lines((2.0 * z).round() as i32);
        obj.set_top_margin(16);
        obj.set_bottom_margin(16);
        crate::prof::time("new: css", || self.update_css());
        crate::prof::time("new: restyle", || self.restyle_tags());
        let width = self.last_width.get();
        if width > 0 {
            self.last_width.set(0);
            self.update_column(width);
        }
        if first {
            return;
        }
        let theme_changed = old.dark != a.dark;
        let metrics_changed = old.body_family != a.body_family
            || old.mono_family != a.mono_family
            || old.size_pt != a.size_pt
            || old.zoom != a.zoom
            || old.word_wrap != a.word_wrap;
        self.apply_scheme();
        if theme_changed {
            self.rebuild_highlight();
        }
        if theme_changed || metrics_changed {
            self.invalidate_pads();
        }
    }

    pub(crate) fn update_css(&self) {
        let css = self.css_text();
        if let Some(p) = self.css.borrow().as_ref() {
            p.load_from_string(&css);
        }
    }

    /// The view's own stylesheet: document font, size and text colours.
    pub(crate) fn css_text(&self) -> String {
        let a = self.appearance.borrow().clone();
        let pal = crate::tokens::palette(a.dark);
        let mono = self.mode.get() != ViewMode::Formatted;
        let family = css_families(if mono { &a.mono_family } else { &a.body_family });
        let size = (a.size_pt * a.zoom.clamp(0.1, 10.0)).clamp(1.0, 400.0);
        let features = if mono {
            "font-feature-settings: \"calt\" 0, \"liga\" 0;"
        } else {
            ""
        };
        let id = self.id.get();
        // The colours go on the textview node itself: GtkTextView takes its
        // default text colour from that node, and the theme's `.view` rule
        // paints that node's background (a rule on the `text` subnode alone
        // left GTK's own black-on-white or white-on-#2d2d2d in place).
        format!(
            "textview.lmte-mdv-{id} {{ font-family: {family}; font-size: {size:.2}pt; {features} \
             background-color: {bg}; color: {fg}; }}\n\
             textview.lmte-mdv-{id} > text {{ background-color: {bg}; color: {fg}; }}\n",
            bg = pal.surface_css,
            fg = pal.text_css,
        )
    }

    /// Recomputes the tag style (fonts, column, theme) and restyles every tag.
    pub(crate) fn restyle_tags(&self) {
        let a = self.appearance.borrow().clone();
        let obj = self.obj();
        let fd = body_font(&a);
        let style = crate::tags::Style {
            dark: a.dark,
            zoom: a.zoom.clamp(0.1, 10.0),
            mono_family: a.mono_family.clone(),
            word_wrap: a.word_wrap,
            col_left: obj.left_margin(),
            col_right: obj.right_margin(),
            // Only an estimate for widths without a context; with one,
            // widths and the line height are measured when a tag needs them.
            space_px: (a.size_pt * a.zoom.clamp(0.1, 10.0) * 0.35)
                .round()
                .max(1.0) as i32,
            body: Some(fd),
            line_px_cache: std::cell::Cell::new(0),
            // The context the text is laid out with, and its font: that is
            // the font the text really has (the view's CSS reaches it when
            // GTK validates styles, which `size_allocate` watches for).
            measure: Some(crate::tags::Measure {
                ctx: obj.ltr_context(),
            }),
        };
        self.measure_serial.set(obj.ltr_context().serial());
        self.with_tags(|t| t.restyle(style));
        obj.queue_draw();
    }

    /// Centres the text column at 96 characters of the current font.
    pub(crate) fn update_column(&self, width: i32) {
        if width <= 0 || width == self.last_width.get() {
            return;
        }
        let wrap_resize = self.last_width.get() > 0 && self.appearance.borrow().word_wrap;
        self.last_width.set(width);
        let a = self.appearance.borrow().clone();
        let obj = self.obj();
        let fd = if self.mode.get() == ViewMode::Formatted {
            body_font(&a)
        } else {
            mono_font(&a)
        };
        let metrics = obj.pango_context().metrics(Some(&fd), None);
        let cw = f64::from(metrics.approximate_char_width()) / f64::from(gtk::pango::SCALE);
        let col = (96.0 * cw).round() as i32;
        let margin = if width - 48 > col {
            (width - col) / 2
        } else {
            24
        };
        if obj.left_margin() != margin || obj.right_margin() != margin {
            obj.set_left_margin(margin);
            obj.set_right_margin(margin);
            self.restyle_tags();
        }
        if wrap_resize {
            self.schedule_resize_repad();
        }
    }

    fn on_scale_changed(&self) {
        let s = self.device_scale();
        if (s - self.scale.get()).abs() > f64::EPSILON {
            self.scale.set(s);
            self.invalidate_pads();
        }
    }

    pub(crate) fn device_scale(&self) -> f64 {
        let obj = self.obj();
        obj.native()
            .and_then(|n| n.surface())
            .map(|s| s.scale())
            .unwrap_or_else(|| f64::from(obj.scale_factor()))
            .max(1.0)
    }

    /// The buffer's style scheme for the current mode. Only Syntax view uses
    /// one (Adwaita or Adwaita-dark, DESIGN.md). Formatted view and Plain mode
    /// have none: a scheme's text and background colours take precedence
    /// over the view's own CSS, so the default "classic" scheme, or Adwaita
    /// left over from a Syntax round trip, would replace the `text` and
    /// `surface` tokens (black text on white even in dark mode).
    pub(crate) fn apply_scheme(&self) {
        let scheme = if self.mode.get() == ViewMode::Syntax {
            let dark = self.appearance.borrow().dark;
            let m = sourceview5::StyleSchemeManager::default();
            m.scheme(if dark { "Adwaita-dark" } else { "Adwaita" })
                .or_else(|| m.scheme(if dark { "classic-dark" } else { "classic" }))
        } else {
            None
        };
        self.lmte_buffer().set_style_scheme(scheme.as_ref());
        self.fix_all_foreign_contrast();
    }

    fn watch_vadjustment(&self) {
        if let Some((adj, h)) = self.vadj.take() {
            adj.disconnect(h);
        }
        let obj = self.obj();
        if let Some(adj) = obj.vadjustment() {
            let w = obj.downgrade();
            let h = adj.connect_value_changed(move |_| {
                if let Some(v) = w.upgrade() {
                    v.imp().on_scrolled();
                }
            });
            *self.vadj.borrow_mut() = Some((adj, h));
        }
    }
}

/// CSS `font-family` value from a Pango-style family list. Names are quoted;
/// characters that could end the declaration are dropped.
pub(crate) fn css_families(list: &str) -> String {
    let generic = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
    ];
    let mut out = Vec::new();
    for f in list.split(',') {
        let name: String = f
            .trim()
            .chars()
            .filter(|c| !matches!(c, '"' | '\'' | '\\' | ';' | '{' | '}' | '<' | '>'))
            .collect();
        if name.is_empty() {
            continue;
        }
        if generic.contains(&name.as_str()) {
            out.push(name);
        } else {
            out.push(format!("\"{name}\""));
        }
    }
    if out.is_empty() {
        "sans-serif".into()
    } else {
        out.join(", ")
    }
}

pub(crate) fn body_font(a: &Appearance) -> gtk::pango::FontDescription {
    let mut fd = gtk::pango::FontDescription::new();
    fd.set_family(&a.body_family);
    fd.set_size((a.size_pt * a.zoom.clamp(0.1, 10.0) * f64::from(gtk::pango::SCALE)) as i32);
    fd
}

pub(crate) fn mono_font(a: &Appearance) -> gtk::pango::FontDescription {
    let mut fd = gtk::pango::FontDescription::new();
    fd.set_family(&a.mono_family);
    fd.set_size((a.size_pt * a.zoom.clamp(0.1, 10.0) * f64::from(gtk::pango::SCALE)) as i32);
    fd
}

// ---------------------------------------------------------------- public API

pub(crate) fn source_buffer(v: &super::MarkdownView) -> sourceview5::Buffer {
    v.buffer()
        .downcast::<sourceview5::Buffer>()
        .expect("own buffer")
}

pub(crate) fn set_text(v: &super::MarkdownView, text: &str) {
    v.imp().replace_text(text);
}

pub(crate) fn note_saved_text(v: &super::MarkdownView, text: &str) {
    v.imp().lmte_buffer().note_saved_text(text);
}

pub(crate) fn text(v: &super::MarkdownView) -> String {
    let b = v.buffer();
    b.text(&b.start_iter(), &b.end_iter(), true).to_string()
}

pub(crate) fn set_prefer_formatted(v: &super::MarkdownView, formatted: bool) {
    let imp = v.imp();
    imp.prefer_formatted.set(formatted);
    imp.update_mode();
}

pub(crate) fn mode(v: &super::MarkdownView) -> ViewMode {
    v.imp().mode.get()
}

pub(crate) fn forced(v: &super::MarkdownView) -> Option<ForceReason> {
    v.imp().forced.get()
}

pub(crate) fn set_appearance(v: &super::MarkdownView, a: &Appearance) {
    if *v.imp().appearance.borrow() == *a {
        return;
    }
    v.imp().apply_appearance(a, false);
}

pub(crate) fn set_document_dir(v: &super::MarkdownView, dir: Option<PathBuf>) {
    let imp = v.imp();
    if *imp.doc_dir.borrow() == dir {
        return;
    }
    *imp.doc_dir.borrow_mut() = dir;
    // Relative links classify against the folder: parse again.
    imp.schedule_parse();
}

pub(crate) fn set_line_ending(v: &super::MarkdownView, eol: &'static str) {
    let eol = match eol {
        "\r\n" => "\r\n",
        "\r" => "\r",
        _ => "\n",
    };
    v.imp().lmte_buffer().set_eol(eol);
}

pub(crate) fn connect_link_activated(v: &super::MarkdownView, f: LinkFn) {
    v.imp().link_cbs.borrow_mut().push(Rc::from(f));
}

pub(crate) fn connect_mode_changed(v: &super::MarkdownView, f: Box<dyn Fn(&super::MarkdownView)>) {
    v.imp().mode_cbs.borrow_mut().push(Rc::from(f));
}

pub(crate) fn connect_caret_link(v: &super::MarkdownView, f: CaretLinkFn) {
    v.imp().caret_link_cbs.borrow_mut().push(Rc::from(f));
}

pub(crate) fn activate_at_caret(v: &super::MarkdownView) -> bool {
    v.imp().activate_at_caret()
}

pub(crate) fn scroll_to_anchor(v: &super::MarkdownView, fragment: &str) -> bool {
    v.imp().scroll_to_anchor(fragment)
}

pub(crate) fn on_parse_done(v: &super::MarkdownView, job: u64) {
    crate::bench::dispatch("parse_done", || v.imp().on_parse_done(job));
}

pub(crate) fn view_id(v: &super::MarkdownView) -> u64 {
    v.imp().id.get()
}

pub(crate) fn edit_seq(v: &super::MarkdownView) -> u64 {
    v.imp().eng.borrow().log.seq()
}

pub(crate) fn formatted_seq(v: &super::MarkdownView) -> Option<u64> {
    let imp = v.imp();
    if imp.mode.get() != ViewMode::Formatted {
        return None;
    }
    imp.eng.borrow().formatted
}

pub(crate) fn formatting_settled(v: &super::MarkdownView) -> bool {
    v.imp().formatting_settled()
}

pub(crate) fn visible_progress(v: &super::MarkdownView) -> (bool, bool) {
    v.imp().visible_progress()
}
