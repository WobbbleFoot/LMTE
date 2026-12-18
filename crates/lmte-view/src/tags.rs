//! The view's tags: one `GtkTextTag` per [`Role`] value (created on first use),
//! the overlay tags (Dim for revealed markers, refused links, monospace table
//! source, delimiter rows), the layout tags (list indents in containers and
//! by marker width, nested-callout margins, task-bracket pads; see
//! `crate::layout`), code-highlight tags copied from GtkSourceView styles,
//! the letter-spacing pad pool for tables, and one tag that covers all text
//! so Pango inserts no hyphens where it wraps a word.
//!
//! Every LMTE tag is named `lmte:…`, so the apply-tag guard can recognise one
//! GTK copied on its own. No tag ever sets the `invisible` property: markers
//! are hidden with `scale 0` plus a transparent foreground (gtk#8346).
//!
//! Tag priorities follow a fixed rank whatever the creation order: block roles
//! lowest, then inline roles, overlays and highlight colours, then Dim,
//! Transparent and Hidden on top so that hiding always wins.

use crate::layout::IndentKey;
use crate::tokens::{self, Palette};
use gtk::pango;
use gtk::prelude::*;
use gtk4 as gtk;
use lmte_model::Role;
use std::collections::HashMap;

/// Maximum number of distinct pad tags per buffer (design doc: Tables).
pub(crate) const PAD_POOL_CAP: usize = 512;

/// What an LMTE tag is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TagKind {
    Role(Role),
    /// A revealed (dimmed) marker.
    Dim,
    /// A link that will not open.
    Refused,
    /// A table shown as styled monospace source.
    TableMono,
    /// A GFM delimiter row (`|---|:--:|`) of a drawn table, shrunk so the
    /// header rule drawn through it sits between header and body.
    DelimRow,
    /// A code-highlight colour (index into the highlight cache).
    Hl(u32),
    /// A table pad, letter spacing in Pango units.
    Pad(i32),
    /// Covers every character: Pango never inserts a hyphen where it breaks
    /// a long word or URL (the text shown is the bytes in the file).
    NoHyphens,
    /// The left margin of a callout nested in quotes, by its depth.
    Container(u8),
    /// A list item's margin and hanging indent (slot into the indent keys).
    Indent(u8),
    /// The letter-spacing pad on a task bracket's middle character that
    /// makes `[ ]`, `[x]` and `[X]` equally wide (0, 1, 2 for ' ', 'x', 'X').
    TaskPad(u8),
}

impl TagKind {
    /// Hiding and drawing tags: new text must never carry one.
    #[cfg(test)]
    pub fn is_hiding(self) -> bool {
        matches!(
            self,
            TagKind::Role(Role::Hidden | Role::Transparent)
                | TagKind::Dim
                | TagKind::Pad(_)
                | TagKind::DelimRow
        )
    }

    fn rank(self) -> u32 {
        match self {
            TagKind::Role(r) => match r {
                Role::Quote(_) | Role::Callout(_) => 10,
                Role::Frontmatter => 11,
                Role::CodeBlock => 12,
                Role::TableRow => 13,
                Role::HorizontalRule => 14,
                Role::Heading(_) => 15,
                Role::ListItem(_) => 16,
                Role::Strong => 20,
                Role::Emphasis => 21,
                Role::Strikethrough => 22,
                Role::Link => 23,
                Role::ImageAlt => 24,
                Role::ImagePath => 25,
                Role::TableHeader => 26,
                Role::CalloutTitle(_) => 27,
                Role::Muted => 28,
                Role::InlineCode => 29,
                Role::Transparent => 80,
                Role::Hidden => 90,
            },
            TagKind::TableMono => 30,
            TagKind::DelimRow => 31,
            TagKind::Hl(_) => 40,
            TagKind::Refused => 50,
            TagKind::Pad(_) => 60,
            TagKind::Dim => 70,
            TagKind::NoHyphens => 0,
            // Above Quote, Callout and ListItem, whose margins they replace.
            TagKind::Container(_) => 17,
            TagKind::Indent(_) => 18,
            TagKind::TaskPad(_) => 19,
        }
    }

    fn name(self) -> String {
        match self {
            TagKind::Role(r) => format!("lmte:role:{r:?}"),
            TagKind::Dim => "lmte:dim".into(),
            TagKind::Refused => "lmte:refused".into(),
            TagKind::TableMono => "lmte:table-mono".into(),
            TagKind::DelimRow => "lmte:delim-row".into(),
            TagKind::Hl(i) => format!("lmte:hl:{i}"),
            TagKind::Pad(v) => format!("lmte:pad:{v}"),
            TagKind::NoHyphens => "lmte:no-hyphens".into(),
            TagKind::Container(d) => format!("lmte:container:{d}"),
            TagKind::Indent(i) => format!("lmte:indent:{i}"),
            TagKind::TaskPad(v) => format!("lmte:task-pad:{v}"),
        }
    }
}

/// The layout-overlay tag kind stored under `role` in the layout model
/// ([`crate::engine::Engine::layout`]): its roles are only keys there.
pub(crate) fn layout_kind(role: Role) -> TagKind {
    match role {
        Role::ListItem(slot) => TagKind::Indent(slot),
        Role::Heading(v) => TagKind::TaskPad(v),
        Role::Quote(d) => TagKind::Container(d),
        // Never stored; a harmless tag if it ever were.
        _ => TagKind::Container(0),
    }
}

/// The role a layout-overlay kind is stored under in the layout model.
pub(crate) fn layout_role(kind: TagKind) -> Option<Role> {
    match kind {
        TagKind::Indent(slot) => Some(Role::ListItem(slot)),
        TagKind::TaskPad(v) => Some(Role::Heading(v)),
        TagKind::Container(d) => Some(Role::Quote(d)),
        _ => None,
    }
}

/// The three task brackets, in [`TagKind::TaskPad`] order.
pub(crate) const BRACKETS: [&str; 3] = ["[ ]", "[x]", "[X]"];

/// Measures text the way the view lays it out: with the Pango context (and
/// its font) of the view's text.
#[derive(Clone, Debug)]
pub(crate) struct Measure {
    pub ctx: pango::Context,
}

impl Measure {
    /// Logical width of `text`, Pango units, with OpenType `features` if any.
    pub fn units(&self, text: &str, features: Option<&str>) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let layout = pango::Layout::new(&self.ctx);
        layout.set_text(text);
        if let Some(f) = features {
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrFontFeatures::new(f));
            layout.set_attributes(Some(&attrs));
        }
        layout.size().0
    }

    /// Logical width of `text` in the code font (`family` at code-block
    /// scale, ligatures off), Pango units.
    pub fn mono_units(&self, text: &str, family: &str) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let layout = pango::Layout::new(&self.ctx);
        layout.set_text(text);
        let attrs = pango::AttrList::new();
        attrs.insert(pango::AttrString::new_family(family));
        attrs.insert(pango::AttrFloat::new_scale(CODE_SCALE));
        attrs.insert(pango::AttrFontFeatures::new(MONO_FEATURES));
        layout.set_attributes(Some(&attrs));
        layout.size().0
    }
}

/// Font scale of code blocks and inline code.
pub(crate) const CODE_SCALE: f64 = 0.92;

/// Font features of muted text: tabular figures, so ordered-list numbers
/// with the same number of digits are equally wide (their items share one
/// hanging indent, measured from zeros).
pub(crate) const MUTED_FEATURES: &str = "tnum=1";

/// Everything tag styles depend on.
#[derive(Clone, Debug)]
pub(crate) struct Style {
    pub dark: bool,
    pub zoom: f64,
    pub mono_family: String,
    pub word_wrap: bool,
    /// Left and right edges of the text column (the view's margins), px.
    pub col_left: i32,
    pub col_right: i32,
    /// Width of one space in the body font, px, when no [`Measure`] is
    /// set (widths are then estimated from it).
    pub space_px: i32,
    /// The body font: the height of one body line ([`Style::line_px`]) is
    /// measured in it when a tag first needs it, not when the view is made
    /// (the first measurement loads the font: 13-37 ms of
    /// `MarkdownView::new`, before any text needs it).
    pub body: Option<pango::FontDescription>,
    /// [`Style::line_px`], once measured (0: not yet).
    pub line_px_cache: std::cell::Cell<i32>,
    /// Measures list prefixes and task brackets; `None` before the view has
    /// a Pango context (then widths are estimated from `space_px`).
    pub measure: Option<Measure>,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            dark: false,
            zoom: 1.0,
            mono_family: crate::Appearance::default().mono_family,
            word_wrap: true,
            col_left: 24,
            col_right: 24,
            space_px: 4,
            body: None,
            line_px_cache: std::cell::Cell::new(0),
            measure: None,
        }
    }
}

impl Style {
    /// Height of one body line, px: measured in [`Style::body`] with the
    /// view's context on first use (18 without them).
    pub fn line_px(&self) -> i32 {
        let c = self.line_px_cache.get();
        if c > 0 {
            return c;
        }
        let px = match (&self.measure, &self.body) {
            (Some(m), Some(fd)) => {
                let layout = pango::Layout::new(&m.ctx);
                layout.set_font_description(Some(fd));
                layout.set_text(" ");
                layout.pixel_size().1.max(1)
            }
            _ => 18,
        };
        self.line_px_cache.set(px);
        px
    }

    pub fn px(&self, v: f64) -> i32 {
        (v * self.zoom).round() as i32
    }

    /// Width of `text` in the document font, Pango units.
    pub fn units(&self, text: &str) -> i32 {
        self.units_with(text, None)
    }

    fn units_with(&self, text: &str, features: Option<&str>) -> i32 {
        match &self.measure {
            Some(m) => m.units(text, features),
            None => text.chars().count() as i32 * self.space_px * pango::SCALE,
        }
    }

    /// Width every task bracket is padded to, Pango units, and the pad of
    /// each ([`BRACKETS`] order). Each bracket character is measured on its
    /// own: the view shapes them as separate runs (the middle one carries
    /// the pad), so no kerning applies between them.
    pub fn task_widths(&self) -> (i32, [i32; 3]) {
        let w = BRACKETS.map(|b| {
            b.chars()
                .map(|c| self.units(c.encode_utf8(&mut [0; 4])))
                .sum::<i32>()
        });
        let widest = w.iter().copied().max().unwrap_or(0);
        (widest, w.map(|x| widest - x))
    }

    /// Left margin and indent (px) of a list item. GTK starts a paragraph's
    /// first line at the left margin and, for a negative indent, its wrapped
    /// lines that much further right. The marker goes 22 px per nesting
    /// level right of where a top-level "- " marker sits (that one is as far
    /// into its container's text as "- " is wide; 16 px per quote or callout
    /// level), and wrapped lines start where the item's text does.
    ///
    /// A code line ([`IndentKey::code`]): the code starts 12 px (DESIGN.md's
    /// code-block inset) right of the text of its item, or of its quote or
    /// callout outside a list; the item's indentation on the line, in the
    /// code font, sits left of that, and wrapped lines start with the code.
    pub fn list_margins(&self, key: &IndentKey) -> (i32, i32) {
        let to_px = |u: i32| (f64::from(u) / f64::from(pango::SCALE)).round() as i32;
        if let Some(lead) = &key.code {
            let text_x = if key.depth == 0 {
                self.col_left + self.px(16.0) * i32::from(key.container)
            } else {
                let item = IndentKey {
                    code: None,
                    ..key.clone()
                };
                let (margin, indent) = self.list_margins(&item);
                margin - indent
            };
            let lead_px = to_px(match &self.measure {
                Some(m) => m.mono_units(lead, &self.mono_family),
                None => lead.chars().count() as i32 * self.space_px * pango::SCALE,
            });
            let margin = text_x + self.px(12.0) - lead_px;
            return (margin.max(0), -lead_px);
        }
        let reference = self.units("-") + self.units(" ");
        let lead = self.units(&key.lead);
        let marker = if key.marker.bytes().any(|b| b.is_ascii_digit()) {
            self.units_with(&key.marker, Some(MUTED_FEATURES))
        } else {
            self.units(&key.marker)
        };
        let mut prefix = lead + marker + self.units(&key.gap);
        if let Some(gap) = &key.task {
            prefix += self.task_widths().0 + self.units(gap);
        }
        let depth = i32::from(key.depth.max(1)) - 1;
        let marker_x = self.col_left
            + self.px(16.0) * i32::from(key.container)
            + self.px(22.0) * depth
            + to_px(reference);
        let margin = marker_x - to_px(lead);
        (margin.max(0), -to_px(prefix))
    }
}

/// A code-highlight style: (foreground, weight, italic).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HlStyle {
    pub fg: Option<u32>,
    pub weight: Option<i32>,
    pub italic: Option<bool>,
}

pub(crate) struct Tags {
    table: gtk::TextTagTable,
    by_kind: HashMap<TagKind, gtk::TextTag>,
    by_name: HashMap<String, TagKind>,
    /// Created tags in rank order.
    order: Vec<(u32, gtk::TextTag)>,
    hl: HashMap<HlStyle, u32>,
    hl_styles: Vec<HlStyle>,
    /// Pad tags: Pango units → characters carrying it.
    pad_counts: HashMap<i32, usize>,
    /// Indent slots: the key each [`TagKind::Indent`] slot stands for.
    indent_keys: Vec<Option<IndentKey>>,
    indent_slots: HashMap<IndentKey, u8>,
    pub style: Style,
    pal: Palette,
}

pub(crate) const MONO_FEATURES: &str = "calt=0, liga=0";

/// Font scale of a drawn table's delimiter row: its characters are
/// transparent, so only its height shows, as the gap the header rule is
/// drawn in.
pub(crate) const DELIM_ROW_SCALE: f64 = 0.4;

impl Tags {
    pub fn new(table: gtk::TextTagTable) -> Self {
        Tags {
            table,
            by_kind: HashMap::new(),
            by_name: HashMap::new(),
            order: Vec::new(),
            hl: HashMap::new(),
            hl_styles: Vec::new(),
            pad_counts: HashMap::new(),
            indent_keys: Vec::new(),
            indent_slots: HashMap::new(),
            style: Style::default(),
            pal: tokens::palette(false),
        }
    }

    /// The tag for `kind`, created and styled on first use.
    pub fn get(&mut self, kind: TagKind) -> gtk::TextTag {
        if let Some(t) = self.by_kind.get(&kind) {
            return t.clone();
        }
        let name = kind.name();
        let tag = gtk::TextTag::new(Some(&name));
        self.style_tag(&tag, kind);
        if !self.table.add(&tag) {
            // A tag of that name exists already (never expected): reuse it.
            if let Some(t) = self.table.lookup(&name) {
                self.by_kind.insert(kind, t.clone());
                self.by_name.insert(name, kind);
                return t;
            }
        }
        let rank = kind.rank();
        let pos = self.order.partition_point(|(r, _)| *r <= rank);
        if let Some((_, above)) = self.order.get(pos) {
            tag.set_priority(above.priority());
        }
        self.order.insert(pos, (rank, tag.clone()));
        self.by_kind.insert(kind, tag.clone());
        self.by_name.insert(name, kind);
        tag
    }

    pub fn existing(&self, kind: TagKind) -> Option<gtk::TextTag> {
        self.by_kind.get(&kind).cloned()
    }

    pub fn role(&mut self, role: Role) -> gtk::TextTag {
        self.get(TagKind::Role(role))
    }

    /// The kind of an LMTE tag, `None` for any other tag.
    pub fn kind_of(&self, tag: &gtk::TextTag) -> Option<TagKind> {
        let name = tag.name()?;
        if !name.starts_with("lmte:") {
            return None;
        }
        self.by_name.get(name.as_str()).copied()
    }

    /// Every LMTE tag created so far, except [`TagKind::NoHyphens`] (it
    /// belongs on every character in every mode).
    pub fn all(&self) -> Vec<(TagKind, gtk::TextTag)> {
        self.by_kind
            .iter()
            .filter(|(k, _)| **k != TagKind::NoHyphens)
            .map(|(k, t)| (*k, t.clone()))
            .collect()
    }

    // ------------------------------------------------------------ layout

    /// The slot of an indent key, allocated on first use. `None` when all
    /// 255 slots hold other keys (the item keeps the ListItem tag's indent).
    pub fn indent_slot(&mut self, key: &IndentKey) -> Option<u8> {
        if let Some(&s) = self.indent_slots.get(key) {
            return Some(s);
        }
        let slot = match self.indent_keys.iter().position(Option::is_none) {
            Some(i) => i,
            None if self.indent_keys.len() < usize::from(u8::MAX) => {
                self.indent_keys.push(None);
                self.indent_keys.len() - 1
            }
            None => return None,
        };
        let s = slot as u8;
        self.indent_keys[slot] = Some(key.clone());
        self.indent_slots.insert(key.clone(), s);
        if let Some(tag) = self.existing(TagKind::Indent(s)) {
            self.style_tag(&tag, TagKind::Indent(s));
        }
        Some(s)
    }

    /// The slot of an indent key already in use.
    pub fn slot_of(&self, key: &IndentKey) -> Option<u8> {
        self.indent_slots.get(key).copied()
    }

    /// Slots in use, with their keys.
    pub fn indent_keys(&self) -> Vec<(u8, IndentKey)> {
        self.indent_keys
            .iter()
            .enumerate()
            .filter_map(|(i, k)| k.clone().map(|k| (i as u8, k)))
            .collect()
    }

    /// Frees a slot no character carries any more.
    pub fn free_indent_slot(&mut self, slot: u8) {
        if let Some(Some(k)) = self
            .indent_keys
            .get_mut(usize::from(slot))
            .map(Option::take)
        {
            self.indent_slots.remove(&k);
        }
    }

    // ------------------------------------------------------------ highlight

    /// The index of style `s` (`TagKind::Hl`), given one if it is new.
    pub fn hl_index(&mut self, s: HlStyle) -> u32 {
        match self.hl.get(&s) {
            Some(&i) => i,
            None => {
                let i = self.hl_styles.len() as u32;
                self.hl_styles.push(s);
                self.hl.insert(s, i);
                i
            }
        }
    }

    /// The highlight tag of index `i` ([`Tags::hl_index`]), made if needed.
    pub fn hl_tag_at(&mut self, i: u32) -> gtk::TextTag {
        self.get(TagKind::Hl(i))
    }

    pub fn hl_tags(&self) -> Vec<gtk::TextTag> {
        self.by_kind
            .iter()
            .filter(|(k, _)| matches!(k, TagKind::Hl(_)))
            .map(|(_, t)| t.clone())
            .collect()
    }

    /// Forgets the highlight cache (theme change); the caller has removed the
    /// tags from the buffer.
    pub fn drop_hl_tags(&mut self) {
        let kinds: Vec<TagKind> = self
            .by_kind
            .keys()
            .copied()
            .filter(|k| matches!(k, TagKind::Hl(_)))
            .collect();
        for k in kinds {
            self.forget(k);
        }
        self.hl.clear();
        self.hl_styles.clear();
    }

    fn forget(&mut self, k: TagKind) {
        if let Some(t) = self.by_kind.remove(&k) {
            self.by_name.remove(&k.name());
            self.order.retain(|(_, x)| x != &t);
            self.table.remove(&t);
        }
    }

    // ------------------------------------------------------------ pads

    /// The pad tag for `units` of letter spacing, or `None` when the pool is full.
    pub fn pad_tag(&mut self, units: i32) -> Option<gtk::TextTag> {
        let kind = TagKind::Pad(units);
        if self.by_kind.contains_key(&kind) {
            return Some(self.get(kind));
        }
        let live = self
            .by_kind
            .keys()
            .filter(|k| matches!(k, TagKind::Pad(_)))
            .count();
        if live >= PAD_POOL_CAP {
            return None;
        }
        Some(self.get(kind))
    }

    pub fn pad_count_add(&mut self, units: i32, n: isize) {
        let c = self.pad_counts.entry(units).or_insert(0);
        *c = (*c as isize + n).max(0) as usize;
    }

    pub fn pad_count(&self, units: i32) -> usize {
        self.pad_counts.get(&units).copied().unwrap_or(0)
    }

    pub fn pad_pool_len(&self) -> usize {
        self.by_kind
            .keys()
            .filter(|k| matches!(k, TagKind::Pad(_)))
            .count()
    }

    /// Removes pad tags no character carries any more from the tag table.
    pub fn drop_unused_pads(&mut self) {
        let unused: Vec<TagKind> = self
            .by_kind
            .keys()
            .copied()
            .filter(|k| matches!(k, TagKind::Pad(v) if self.pad_count(*v) == 0))
            .collect();
        for k in unused {
            if let TagKind::Pad(v) = k {
                self.pad_counts.remove(&v);
            }
            self.forget(k);
        }
    }

    /// Forgets every pad tag (zoom, font, theme or scale change); the caller
    /// has removed them from the buffer.
    pub fn drop_all_pads(&mut self) {
        let pads: Vec<TagKind> = self
            .by_kind
            .keys()
            .copied()
            .filter(|k| matches!(k, TagKind::Pad(_)))
            .collect();
        for k in pads {
            self.forget(k);
        }
        self.pad_counts.clear();
    }

    pub fn pad_tags(&self) -> Vec<(i32, gtk::TextTag)> {
        self.by_kind
            .iter()
            .filter_map(|(k, t)| match k {
                TagKind::Pad(v) => Some((*v, t.clone())),
                _ => None,
            })
            .collect()
    }

    // ------------------------------------------------------------ styling

    /// Applies a new style to every tag.
    pub fn restyle(&mut self, style: Style) {
        self.pal = tokens::palette(style.dark);
        self.style = style;
        let all: Vec<(TagKind, gtk::TextTag)> = self.all();
        for (k, t) in all {
            self.style_tag(&t, k);
        }
    }

    fn style_tag(&self, tag: &gtk::TextTag, kind: TagKind) {
        let s = &self.style;
        let p = &self.pal;
        let mono = |t: &gtk::TextTag, scale: f64| {
            t.set_family(Some(&s.mono_family));
            t.set_font_features(Some(MONO_FEATURES));
            if scale != 1.0 {
                t.set_scale(scale);
            }
        };
        match kind {
            TagKind::Role(role) => match role {
                Role::Strong => tag.set_weight(700),
                Role::Emphasis => tag.set_style(pango::Style::Italic),
                Role::Strikethrough => {
                    tag.set_strikethrough(true);
                    tag.set_foreground_rgba(Some(&p.muted));
                }
                Role::InlineCode => {
                    mono(tag, CODE_SCALE);
                    tag.set_background_rgba(Some(&p.code_bg));
                }
                Role::Link => {
                    tag.set_foreground_rgba(Some(&p.accent));
                    tag.set_underline(pango::Underline::Single);
                }
                Role::ImageAlt => {
                    tag.set_style(pango::Style::Italic);
                    tag.set_foreground_rgba(Some(&p.muted));
                }
                Role::ImagePath => {
                    mono(tag, 1.0);
                    tag.set_foreground_rgba(Some(&p.muted));
                }
                Role::TableHeader => tag.set_weight(650),
                Role::Hidden => {
                    tag.set_scale(0.0);
                    tag.set_foreground_rgba(Some(&tokens::transparent()));
                    // No font fallback for shrunk text: a character the body
                    // font lacks (an emoji in a fence info string or a link
                    // destination) would load a bitmap colour-emoji font at
                    // size 0, and Pango then computes a negative size
                    // (Pango-CRITICAL `size >= 0`, fatal under
                    // G_DEBUG=fatal-criticals). The character is zero-sized
                    // and transparent either way.
                    tag.set_fallback(false);
                }
                Role::Transparent => tag.set_foreground_rgba(Some(&tokens::transparent())),
                Role::Muted => {
                    tag.set_foreground_rgba(Some(&p.muted));
                    tag.set_font_features(Some(MUTED_FEATURES));
                }
                Role::Heading(level) => {
                    let (scale, weight, above, below) = tokens::heading(level);
                    tag.set_scale(scale);
                    tag.set_weight(weight);
                    tag.set_pixels_above_lines(s.px(f64::from(above)));
                    tag.set_pixels_below_lines(s.px(f64::from(below)));
                    if level >= 6 {
                        tag.set_foreground_rgba(Some(&p.muted));
                    }
                }
                Role::Quote(depth) => {
                    tag.set_left_margin(s.col_left + s.px(16.0 * f64::from(depth)));
                }
                Role::Callout(_) => {
                    tag.set_left_margin(s.col_left + s.px(16.0));
                }
                Role::CalloutTitle(k) => {
                    let (c, _) = tokens::callout(k, s.dark);
                    tag.set_foreground_rgba(Some(&c));
                    tag.set_weight(700);
                    tag.set_scale(0.92);
                }
                Role::CodeBlock => {
                    mono(tag, CODE_SCALE);
                    tag.set_left_margin(s.col_left + s.px(12.0));
                    tag.set_right_margin(s.col_right + s.px(12.0));
                }
                Role::Frontmatter => {
                    mono(tag, 0.86);
                    tag.set_foreground_rgba(Some(&p.muted));
                    tag.set_left_margin(s.col_left + s.px(12.0));
                    tag.set_right_margin(s.col_right + s.px(12.0));
                }
                Role::ListItem(depth) => {
                    // Right for "- " items indented two spaces per level;
                    // every other item carries an Indent tag over this one.
                    let (margin, indent) = s.list_margins(&IndentKey::plain(depth));
                    tag.set_left_margin(margin);
                    tag.set_indent(indent);
                }
                Role::TableRow => tag.set_wrap_mode(gtk::WrapMode::None),
                Role::HorizontalRule => {
                    let pad = ((s.px(20.0) - s.line_px()) / 2).max(1);
                    tag.set_pixels_above_lines(pad);
                    tag.set_pixels_below_lines(pad);
                }
            },
            TagKind::Dim => {
                tag.set_foreground_rgba(Some(&p.marker));
                tag.set_weight(400);
                tag.set_style(pango::Style::Normal);
            }
            TagKind::Refused => {
                // Dotted (Pango's error underline) in `muted`: without its
                // own colour GTK draws the error underline red, which reads
                // as a spelling mistake.
                tag.set_foreground_rgba(Some(&p.muted));
                tag.set_underline(pango::Underline::Error);
                tag.set_underline_rgba(Some(&p.muted));
            }
            TagKind::TableMono => {
                mono(tag, 0.92);
                tag.set_wrap_mode(if s.word_wrap {
                    gtk::WrapMode::WordChar
                } else {
                    gtk::WrapMode::None
                });
            }
            TagKind::DelimRow => tag.set_scale(DELIM_ROW_SCALE),
            TagKind::Hl(i) => {
                if let Some(st) = self.hl_styles.get(i as usize) {
                    if let Some(fg) = st.fg {
                        let c = gtk::gdk::RGBA::new(
                            ((fg >> 24) & 0xFF) as f32 / 255.0,
                            ((fg >> 16) & 0xFF) as f32 / 255.0,
                            ((fg >> 8) & 0xFF) as f32 / 255.0,
                            (fg & 0xFF) as f32 / 255.0,
                        );
                        tag.set_foreground_rgba(Some(&c));
                    }
                    if let Some(w) = st.weight {
                        tag.set_weight(w);
                    }
                    if let Some(it) = st.italic {
                        tag.set_style(if it {
                            pango::Style::Italic
                        } else {
                            pango::Style::Normal
                        });
                    }
                }
            }
            TagKind::Pad(units) => tag.set_letter_spacing(units),
            TagKind::NoHyphens => tag.set_insert_hyphens(false),
            TagKind::Container(depth) => {
                tag.set_left_margin(s.col_left + s.px(16.0) * i32::from(depth));
            }
            TagKind::Indent(slot) => {
                let key = self
                    .indent_keys
                    .get(usize::from(slot))
                    .cloned()
                    .flatten()
                    .unwrap_or_else(|| IndentKey::plain(1));
                let (margin, indent) = s.list_margins(&key);
                tag.set_left_margin(margin);
                tag.set_indent(indent);
            }
            TagKind::TaskPad(v) => {
                let (_, pads) = s.task_widths();
                tag.set_letter_spacing(pads.get(usize::from(v)).copied().unwrap_or(0));
            }
        }
    }
}
