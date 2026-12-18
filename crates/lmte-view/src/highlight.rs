//! Fenced-code highlighting (design doc: "Implementation rules from the
//! research"). The stock markdown.lang does not highlight a fence's language,
//! so each code block near the viewport is copied into a scratch
//! `sourceview5::Buffer` for its language (one per language, cached), the
//! scratch buffer is highlighted with `ensure_highlight`, and the foreground,
//! weight and style of the tags GtkSourceView applied there are copied onto
//! cached LMTE highlight tags in the view's buffer. The scratch buffers use
//! the Adwaita or Adwaita-dark style scheme to match the theme.

use crate::engine::HlBlock;
use crate::imp::MarkdownView;
use crate::tags::HlStyle;
use gtk4 as gtk;
use lmte_model::CharRange;
use sourceview5::prelude::*;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

/// What turns the highlight `have` (stretches of `span` with the indices of
/// the highlight tags on them, sorted, no overlaps) into `want` (one tag
/// index per stretch, sorted, no overlaps): for each stretch that differs,
/// the tags to remove there and the one to apply. Neighbouring stretches
/// with the same change are one.
pub(crate) fn hl_changes(
    span: &CharRange,
    have: &[(CharRange, Vec<u32>)],
    want: &[(CharRange, u32)],
) -> Vec<(CharRange, Vec<u32>, Option<u32>)> {
    let clip = |r: &CharRange| r.start.max(span.start)..r.end.min(span.end);
    let mut cuts: Vec<usize> = vec![span.start, span.end];
    cuts.extend(have.iter().flat_map(|(r, _)| [r.start, r.end]));
    cuts.extend(want.iter().flat_map(|(r, _)| [r.start, r.end]));
    cuts.retain(|c| (span.start..=span.end).contains(c));
    cuts.sort_unstable();
    cuts.dedup();
    let (mut h, mut w) = (0, 0);
    let mut out: Vec<(CharRange, Vec<u32>, Option<u32>)> = Vec::new();
    for pair in cuts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        while h < have.len() && clip(&have[h].0).end <= a {
            h += 1;
        }
        while w < want.len() && clip(&want[w].0).end <= a {
            w += 1;
        }
        let cur: &[u32] = match have.get(h) {
            Some((r, v)) if clip(r).start <= a => v,
            _ => &[],
        };
        let new = match want.get(w) {
            Some((r, i)) if clip(r).start <= a => Some(*i),
            _ => None,
        };
        if cur == new.as_slice() {
            continue;
        }
        let remove: Vec<u32> = cur.iter().copied().filter(|i| Some(*i) != new).collect();
        let add = new.filter(|i| !cur.contains(i));
        match out.last_mut() {
            Some((r, rm, ad)) if r.end == a && *rm == remove && *ad == add => r.end = b,
            _ => out.push((a..b, remove, add)),
        }
    }
    out
}

/// Blocks larger than this are left unhighlighted (characters).
const MAX_BLOCK: usize = 256 * 1024;

#[derive(Default)]
pub(crate) struct Scratch {
    bufs: HashMap<String, sourceview5::Buffer>,
    dark: Option<bool>,
}

/// Maps common fence names to GtkSourceView language ids.
fn language(name: &str) -> Option<sourceview5::Language> {
    let lm = sourceview5::LanguageManager::default();
    let id = match name {
        "rs" => "rust",
        "py" | "python3" => "python3",
        "python" => "python3",
        "js" | "javascript" | "node" | "jsx" | "mjs" => "js",
        "ts" | "tsx" => "typescript",
        "sh" | "shell" | "bash" | "zsh" | "console" => "sh",
        "yml" => "yaml",
        "c++" | "cxx" | "hpp" => "cpp",
        "cs" | "csharp" => "c-sharp",
        "md" | "markdown" => "markdown",
        "html" | "xhtml" => "html",
        "golang" => "go",
        "kt" => "kotlin",
        "rb" => "ruby",
        "patch" => "diff",
        "dockerfile" => "docker",
        "make" | "makefile" => "makefile",
        other => other,
    };
    lm.language(id)
        .or_else(|| lm.guess_language(Some(&format!("file.{name}")), None::<&str>))
}

fn u32_rgba(c: u32) -> gtk::gdk::RGBA {
    let ch = |s: u32| ((c >> s) & 0xFF) as f32 / 255.0;
    gtk::gdk::RGBA::new(ch(24), ch(16), ch(8), ch(0))
}

fn rgba_u32(c: &gtk::gdk::RGBA) -> u32 {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (b(c.red()) << 24) | (b(c.green()) << 16) | (b(c.blue()) << 8) | b(c.alpha())
}

/// The style a run of characters gets from the tags on it (highest priority wins).
fn effective(tags: &[gtk::TextTag]) -> HlStyle {
    let mut s = HlStyle {
        fg: None,
        weight: None,
        italic: None,
    };
    let mut sorted: Vec<&gtk::TextTag> = tags.iter().collect();
    sorted.sort_by_key(|t| t.priority());
    for t in sorted {
        if t.is_foreground_set()
            && let Some(c) = t.foreground_rgba()
        {
            s.fg = Some(rgba_u32(&c));
        }
        if t.is_weight_set() {
            s.weight = Some(t.weight());
        }
        if t.is_style_set() {
            s.italic = Some(t.style() != gtk::pango::Style::Normal);
        }
    }
    s
}

impl MarkdownView {
    /// The background GtkSourceView's own tags (Syntax view highlighting,
    /// search matches) show text on: the style scheme's text background in
    /// Syntax view, the `surface` token otherwise.
    fn source_text_bg(&self) -> gtk::gdk::RGBA {
        let pal = crate::tokens::palette(self.appearance.borrow().dark);
        self.lmte_buffer()
            .style_scheme()
            .and_then(|s| s.style("text"))
            .filter(|st| st.is_background_set())
            .and_then(|st| st.background())
            .and_then(|c| gtk::gdk::RGBA::parse(c.as_str()).ok())
            .unwrap_or(pal.surface)
    }

    /// Keeps the foreground of a tag LMTE did not create (GtkSourceView's
    /// highlighting and search tags) at 4.5:1 on what it is shown on: its
    /// own background, or the text background. Runs whenever such a tag
    /// changes (GtkSourceView styles its tags after creating them, and again
    /// on every scheme change); the adjustment itself changes the tag once
    /// more, which then passes.
    pub(crate) fn fix_foreign_contrast(&self, tag: &gtk::TextTag) {
        if tag.name().is_some_and(|n| n.starts_with("lmte:")) || !tag.is_foreground_set() {
            return;
        }
        let Some(fg) = tag.foreground_rgba() else {
            return;
        };
        let bg = if tag.is_background_set() {
            tag.background_rgba()
                .unwrap_or_else(|| self.source_text_bg())
        } else {
            self.source_text_bg()
        };
        let fixed = crate::tokens::readable(&fg, &bg);
        if fixed != fg {
            tag.set_foreground_rgba(Some(&fixed));
        }
    }

    /// [`Self::fix_foreign_contrast`] for every tag (a scheme or theme change).
    pub(crate) fn fix_all_foreign_contrast(&self) {
        let table = self.buffer().tag_table();
        let mut tags = Vec::new();
        table.foreach(|t| tags.push(t.clone()));
        for t in tags {
            self.fix_foreign_contrast(&t);
        }
    }

    fn scratch_for(&self, name: &str) -> Option<sourceview5::Buffer> {
        let dark = self.appearance.borrow().dark;
        let mut sc = self.scratch.borrow_mut();
        if sc.dark != Some(dark) {
            sc.bufs.clear();
            sc.dark = Some(dark);
        }
        if let Some(b) = sc.bufs.get(name) {
            return Some(b.clone());
        }
        let lang = language(name)?;
        let b = sourceview5::Buffer::with_language(&lang);
        b.set_highlight_syntax(true);
        let m = sourceview5::StyleSchemeManager::default();
        let scheme = m
            .scheme(if dark { "Adwaita-dark" } else { "Adwaita" })
            .or_else(|| m.scheme(if dark { "classic-dark" } else { "classic" }));
        b.set_style_scheme(scheme.as_ref());
        sc.bufs.insert(name.to_owned(), b.clone());
        Some(b)
    }

    /// Highlights one code block if its highlight is out of date. Returns true
    /// when it did work.
    pub(crate) fn highlight_block(&self, content: &CharRange, lang: &str) -> bool {
        if content.is_empty() || content.len() > MAX_BLOCK {
            return false;
        }
        let b = self.buffer();
        let len = b.char_count().max(0) as usize;
        if content.end > len {
            return false;
        }
        let (text, key) = crate::prof::time("hl: slice+hash", || {
            let s = b.iter_at_offset(content.start as i32);
            let e = b.iter_at_offset(content.end as i32);
            let text = b.slice(&s, &e, true).to_string();
            let dark = self.appearance.borrow().dark;
            let mut h = DefaultHasher::new();
            text.hash(&mut h);
            lang.hash(&mut h);
            dark.hash(&mut h);
            (text, h.finish())
        });
        if self
            .eng
            .borrow()
            .hl_blocks
            .iter()
            .any(|x| x.range == *content && x.key == key)
        {
            return false;
        }
        let _redo = crate::prof::Scope::new("hl: redo");
        let Some(sb) = self.scratch_for(lang) else {
            // Unknown language: remember it so it is not retried every idle.
            self.clear_highlight(content);
            self.eng.borrow_mut().hl_blocks.push(HlBlock {
                range: content.clone(),
                key,
            });
            return true;
        };
        sb.set_text(&text);
        sb.ensure_highlight(&sb.start_iter(), &sb.end_iter());
        let code_bg = crate::tokens::palette(self.appearance.borrow().dark).code_bg;
        let mut runs: Vec<(CharRange, HlStyle)> = Vec::new();
        let mut it = sb.start_iter();
        loop {
            let from = it.offset().max(0) as usize;
            let tags = it.tags();
            let mut next = it;
            if !next.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                next = sb.end_iter();
            }
            let to = next.offset().max(0) as usize;
            let mut st = effective(&tags);
            // Adwaita's colours are made for its own backgrounds: some fall
            // below 4.5:1 on `code-bg` (DESIGN.md: every text colour 4.5:1).
            st.fg = st
                .fg
                .map(|c| rgba_u32(&crate::tokens::readable(&u32_rgba(c), &code_bg)));
            if to > from && (st.fg.is_some() || st.weight.is_some() || st.italic.is_some()) {
                runs.push((from..to, st));
            }
            if next.is_end() || to <= from {
                break;
            }
            it = next;
        }
        sb.set_text("");
        // Only what differs from the highlight already there changes: a
        // keystroke's parse result mostly gives the block the colours it
        // has, and removing and re-applying them all made GTK lay out and
        // repaint the whole block once more for every result.
        let have = self.hl_coverage(content);
        {
            let mut tags = self.tags.borrow_mut();
            let tags = tags.as_mut().expect("tags");
            let want: Vec<(CharRange, u32)> = runs
                .into_iter()
                .map(|(r, st)| {
                    (
                        content.start + r.start..content.start + r.end,
                        tags.hl_index(st),
                    )
                })
                .collect();
            let changes = hl_changes(content, &have, &want);
            self.applying.set(true);
            for (r, remove, add) in changes {
                crate::prof::time("hl: change", || {
                    let (s, e) = (
                        b.iter_at_offset(r.start as i32),
                        b.iter_at_offset(r.end as i32),
                    );
                    for i in remove {
                        if let Some(t) = tags.existing(crate::tags::TagKind::Hl(i)) {
                            b.remove_tag(&t, &s, &e);
                        }
                    }
                    if let Some(i) = add {
                        b.apply_tag(&tags.hl_tag_at(i), &s, &e);
                    }
                });
            }
            self.applying.set(false);
        }
        let mut eng = self.eng.borrow_mut();
        eng.hl_blocks
            .retain(|x| x.range.end <= content.start || x.range.start >= content.end);
        eng.hl_blocks.push(HlBlock {
            range: content.clone(),
            key,
        });
        true
    }

    /// The highlight tags on `range`: each stretch with any, and their
    /// indices (`TagKind::Hl`), sorted.
    fn hl_coverage(&self, range: &CharRange) -> Vec<(CharRange, Vec<u32>)> {
        let b = self.buffer();
        let tags = self.tags.borrow();
        let tags = tags.as_ref().expect("tags");
        let mut out: Vec<(CharRange, Vec<u32>)> = Vec::new();
        let mut it = b.iter_at_offset(range.start as i32);
        loop {
            let from = it.offset().max(0) as usize;
            if from >= range.end {
                break;
            }
            let mut next = it;
            if !next.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                next = b.end_iter();
            }
            let to = (next.offset().max(0) as usize).min(range.end);
            let mut on: Vec<u32> = it
                .tags()
                .iter()
                .filter_map(|t| match tags.kind_of(t) {
                    Some(crate::tags::TagKind::Hl(i)) => Some(i),
                    _ => None,
                })
                .collect();
            on.sort_unstable();
            if to > from && !on.is_empty() {
                match out.last_mut() {
                    Some((r, prev)) if r.end == from && *prev == on => r.end = to,
                    _ => out.push((from..to, on)),
                }
            }
            if to <= from || next.is_end() {
                break;
            }
            it = next;
        }
        out
    }

    /// Removes highlight tags from `range` and forgets blocks inside it.
    fn clear_highlight(&self, range: &CharRange) {
        let b = self.buffer();
        let hl = self.with_tags(|t| t.hl_tags());
        let s = b.iter_at_offset(range.start as i32);
        let e = b.iter_at_offset(range.end as i32);
        self.applying.set(true);
        for t in hl {
            b.remove_tag(&t, &s, &e);
        }
        self.applying.set(false);
        self.eng
            .borrow_mut()
            .hl_blocks
            .retain(|x| x.range.end <= range.start || x.range.start >= range.end);
    }

    /// Removes highlights of code blocks that no longer exist. Costs the
    /// highlighted blocks (one lookup each among the blocks around it), not
    /// the document's code blocks.
    pub(crate) fn drop_stale_highlights(&self) {
        let stale: Vec<CharRange> = {
            let eng = self.eng.borrow();
            match eng.doc.as_ref() {
                Some(d) => eng
                    .hl_blocks
                    .iter()
                    .filter(|h| !d.has_code_content(&h.range))
                    .map(|h| h.range.clone())
                    .collect(),
                None => eng.hl_blocks.iter().map(|h| h.range.clone()).collect(),
            }
        };
        for r in stale {
            self.clear_highlight(&r);
        }
    }

    /// Theme change: drop every highlight and the scratch buffers.
    pub(crate) fn rebuild_highlight(&self) {
        let b = self.buffer();
        let hl = self.with_tags(|t| t.hl_tags());
        self.applying.set(true);
        for t in hl {
            b.remove_tag(&t, &b.start_iter(), &b.end_iter());
        }
        self.applying.set(false);
        self.with_tags(|t| t.drop_hl_tags());
        self.eng.borrow_mut().hl_blocks.clear();
        let mut sc = self.scratch.borrow_mut();
        sc.bufs.clear();
        sc.dark = None;
        drop(sc);
        self.schedule_post();
    }
}

#[cfg(test)]
mod tests {
    use super::hl_changes;

    #[test]
    fn only_differing_stretches_change() {
        let span = 10..40;
        // Nothing differs.
        let have = vec![(10..15, vec![1]), (20..30, vec![2])];
        let want = vec![(10..15, 1), (20..30, 2)];
        assert!(hl_changes(&span, &have, &want).is_empty());
        // A run grew by the character typed after it, one went away, one
        // is new, one changed colour.
        let have = vec![(10..15, vec![1]), (20..30, vec![2]), (32..35, vec![3])];
        let want = vec![(10..16, 1), (20..25, 2), (25..30, 4), (36..38, 5)];
        assert_eq!(
            hl_changes(&span, &have, &want),
            vec![
                (15..16, vec![], Some(1)),
                (25..30, vec![2], Some(4)),
                (32..35, vec![3], None),
                (36..38, vec![], Some(5)),
            ]
        );
        // Two tags on one stretch (left by edits) become the wanted one.
        let have = vec![(10..20, vec![1, 2])];
        let want = vec![(10..20, 2)];
        assert_eq!(
            hl_changes(&span, &have, &want),
            vec![(10..20, vec![1], None)]
        );
        // Only `span` is looked at.
        let have = vec![(0..50, vec![1])];
        let want = vec![];
        assert_eq!(
            hl_changes(&span, &have, &want),
            vec![(10..40, vec![1], None)]
        );
    }
}
