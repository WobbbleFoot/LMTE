//! Incremental highlighting of large code blocks.
//!
//! Highlighting a 190 KB block takes about 200 ms, so a large block keeps its
//! scratch buffer between passes. The scratch holds a prefix of the block and
//! is **fully analysed whenever the main loop runs**: GtkSourceView's own idle
//! work (up to 10 ms at a priority above LMTE's) then finds nothing to do. A
//! pass does as much as fits its budget of these steps, in this order:
//!
//! 1. **Trim.** Text the scratch must lose goes from its end, a piece per
//!    step (deleting 190 KB at once takes 10-20 ms).
//! 2. **Splice.** The lines edited since the last pass replace their old
//!    ones. GtkSourceView reports the text it analyses (`highlight-updated`):
//!    when it stays silent for the line after them, the rest of the block
//!    kept its state and its colours. An edit that will change the rest (an
//!    opened `"""`) is not made in the scratch at all: a few lines tried in
//!    a small buffer tell ([`MarkdownView::changes_the_rest`]), and
//!    everything from the edited line on is trimmed and built anew. If they
//!    did not tell, the text after the edit goes at once.
//! 3. **Append.** The next whole lines of the block are added, analysed and
//!    painted, as many as the last steps' times allow.
//!
//! [`Built`] tracks which parts of the view's text the scratch still equals,
//! through every edit. The colours in the view there equal the scratch's.

use crate::engine::{HlBlock, Large};
use crate::imp::MarkdownView;
use gtk4 as gtk;
use lmte_model::CharRange;
use lmte_model::edit::Edit;
use sourceview5::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Blocks over this many characters are highlighted incrementally.
const LARGE: usize = 4096;
/// A pass over a large block starts no step after this long, and sizes its
/// last one to end about here: 2 ms short of the 8 ms slice.
const SOFT: Duration = Duration::from_micros(5500);
/// How long a splice looks for the end of what an edit changed.
const CONVERGE: Duration = Duration::from_micros(2000);
/// The longest text appended in one step.
const CHUNK_MAX: usize = 8 * 1024;
/// The longest text of several lines spliced in one step (a longer paste is
/// appended in steps). One line is spliced whatever its length: building all
/// that follows it again on every keystroke costs more.
const SPLICE_MAX: usize = 2000;
/// The shortest text appended in one step (or one line, if longer). Every
/// analysis costs GtkSourceView a walk to its place on top (0.3 ms at the
/// start of a block, 1.5 ms after 190 KB), so small steps never end.
const CHUNK_MIN: usize = 500;
/// The first chunk's length, before what fits a pass is known.
pub(crate) const CHUNK_FIRST: usize = 1500;
/// Characters deleted from the scratch per step.
const TRIM: usize = 16 * 1024;
/// How many lines after an edit are tried with it.
const TRY_LINES: i32 = 3;

/// Tests: when not 0, [`LARGE`] and [`CHUNK_MAX`] (so small documents take
/// many steps).
#[cfg(test)]
pub(crate) static TEST_LARGE: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(crate) static TEST_CHUNK: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: how many lines beyond one GtkSourceView analysed at a time
    /// without being asked to.
    pub(crate) static UNASKED: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn large() -> usize {
    #[cfg(test)]
    {
        let n = TEST_LARGE.load(std::sync::atomic::Ordering::Relaxed);
        if n != 0 {
            return n;
        }
    }
    LARGE
}

fn chunk_max() -> usize {
    #[cfg(test)]
    {
        let n = TEST_CHUNK.load(std::sync::atomic::Ordering::Relaxed);
        if n != 0 {
            return n;
        }
    }
    CHUNK_MAX
}

/// Which text of the view the scratch equals: `start..head` is the scratch's
/// beginning and `tail..end` its end (within its first `len` characters;
/// what it holds after them is to be trimmed). An edit between the two only
/// widens the gap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Built {
    pub start: usize,
    pub head: usize,
    pub tail: usize,
    pub end: usize,
    pub len: usize,
}

impl Built {
    pub fn new(start: usize) -> Self {
        Built {
            start,
            head: start,
            tail: start,
            end: start,
            len: 0,
        }
    }

    /// The scratch equals `start..end`.
    pub fn whole(&self) -> bool {
        self.head == self.tail && self.len == self.end - self.start
    }

    /// Mirrors one edit of the view.
    pub fn on_edit(&mut self, e: &Edit) {
        let (o, z, n) = (e.offset, e.offset + e.removed, e.inserted);
        if z <= self.start {
            for x in [
                &mut self.start,
                &mut self.head,
                &mut self.tail,
                &mut self.end,
            ] {
                *x = *x - e.removed + n;
            }
            return;
        }
        if o >= self.end {
            return;
        }
        let whole = self.whole();
        let shift = |x: usize| x - e.removed + n;
        if z >= self.end {
            // The end is lost: only a beginning stays.
            self.tail = o + n;
            self.end = o + n;
        } else {
            let from = if whole { z } else { z.max(self.tail) };
            self.tail = shift(from);
            self.end = shift(self.end);
        }
        if o < self.start {
            self.start = o + n;
            self.head = self.start;
        } else {
            self.head = if whole { o } else { o.min(self.head) };
        }
    }

    /// The colours of `r` in the view are not the scratch's any more.
    pub fn lose(&mut self, r: &CharRange) {
        self.on_edit(&Edit {
            offset: r.start,
            removed: r.len(),
            inserted: r.len(),
        });
    }

    /// Keeps the text before the gap only.
    pub fn keep_head(&mut self) {
        self.len = self.head - self.start;
        self.tail = self.head;
        self.end = self.head;
    }

    /// Cuts the end to `at`.
    pub fn cut_end(&mut self, at: usize) {
        if at >= self.end {
            return;
        }
        if at > self.tail || (at == self.tail && self.whole()) {
            self.len -= self.end - at;
            self.end = at;
        } else {
            self.head = self.head.min(at).max(self.start);
            self.keep_head();
        }
    }

    /// Makes this part of a block with the content `c`: only what lies in it
    /// is kept.
    pub fn fit(&mut self, c: &CharRange) {
        if self.end <= c.start || self.start >= c.end {
            *self = Built::new(c.start);
            return;
        }
        if self.start != c.start {
            let from = if self.whole() { self.start } else { self.tail };
            self.tail = from.max(c.start).min(self.end);
            self.start = c.start;
            self.head = c.start;
            if self.tail == self.end {
                self.keep_head();
            }
        }
        self.cut_end(c.end);
    }
}

/// The scratch buffer of the large block highlighted last.
pub(crate) struct LargeScratch {
    buf: sourceview5::Buffer,
    lang: String,
    dark: bool,
    /// What GtkSourceView analysed since the last look (scratch offsets).
    analysed: Rc<Cell<Option<(usize, usize)>>>,
    /// Tests: LMTE asked for the analysis going on.
    #[cfg(test)]
    asked: Rc<Cell<bool>>,
}

impl LargeScratch {
    fn new(lang: &str, dark: bool) -> Option<Self> {
        let l = crate::highlight::language(lang)?;
        let buf = crate::highlight::scratch_buffer(&l, dark);
        let analysed: Rc<Cell<Option<(usize, usize)>>> = Rc::default();
        let a = analysed.clone();
        #[cfg(test)]
        let asked: Rc<Cell<bool>> = Rc::default();
        #[cfg(test)]
        let own = asked.clone();
        buf.connect_local("highlight-updated", false, move |v| {
            let at = |i: usize| {
                v.get(i)
                    .and_then(|x| x.get::<gtk::TextIter>().ok())
                    .map_or(0, |i| i.offset().max(0) as usize)
            };
            let (s, e) = (at(1), at(2));
            #[cfg(test)]
            if !own.get() {
                let line = |i: usize| v[i].get::<gtk::TextIter>().map_or(0, |i| i.line());
                UNASKED.with(|c| c.set(c.get() + (line(2) - line(1)) as usize));
            }
            a.set(Some(a.get().map_or((s, e), |(x, y)| (x.min(s), y.max(e)))));
            None
        });
        Some(LargeScratch {
            buf,
            lang: lang.to_owned(),
            dark,
            analysed,
            #[cfg(test)]
            asked,
        })
    }

    #[cfg(test)]
    pub(crate) fn text(&self) -> String {
        let b = &self.buf;
        b.text(&b.start_iter(), &b.end_iter(), true).to_string()
    }

    fn chars(&self) -> usize {
        self.buf.char_count().max(0) as usize
    }

    /// Analyses the lines of `r`; returns the lines that had to be analysed.
    fn ensure(&self, r: CharRange) -> Option<CharRange> {
        self.analysed.set(None);
        // (Its colours too, from the line before: see `paint`.)
        let mut s = self.buf.iter_at_offset(r.start as i32);
        s.backward_line();
        #[cfg(test)]
        self.asked.set(true);
        crate::prof::time("hl: ensure", || {
            self.buf
                .ensure_highlight(&s, &self.buf.iter_at_offset(r.end as i32))
        });
        #[cfg(test)]
        self.asked.set(false);
        // GtkSourceView leaves the line end out, and reports an empty line as
        // an empty range.
        self.analysed.get().map(|(a, b)| a..self.lines_after(b, 1))
    }

    fn replace(&self, r: CharRange, text: &str) {
        let mut s = self.buf.iter_at_offset(r.start as i32);
        if !r.is_empty() {
            crate::prof::time("hl: scratch delete", || {
                self.buf
                    .delete(&mut s, &mut self.buf.iter_at_offset(r.end as i32))
            });
        }
        crate::prof::time("hl: scratch insert", || self.buf.insert(&mut s, text));
    }

    /// Deletes up to [`TRIM`] characters from the end, down to `len`.
    fn trim(&self, len: usize) {
        self.cut(len.max(self.chars().saturating_sub(TRIM)));
    }

    /// Deletes everything from `at` on.
    fn cut(&self, at: usize) {
        self.buf.delete(
            &mut self.buf.iter_at_offset(at as i32),
            &mut self.buf.end_iter(),
        );
        self.ensure(at..at);
    }

    /// The offset `n` lines after the line of `at`.
    fn lines_after(&self, at: usize, n: i32) -> usize {
        let mut i = self.buf.iter_at_offset(at as i32);
        if !i.forward_lines(n) {
            i = self.buf.end_iter();
        }
        i.offset().max(0) as usize
    }

    /// Analyses the changed lines `r` and the lines after them until the
    /// text after is valid as it is. Returns the range analysed, or `None`
    /// when [`CONVERGE`] passed first.
    fn converge(&self, r: CharRange) -> Option<CharRange> {
        let t = Instant::now();
        let end = self.chars();
        let mut all = r.clone();
        // At least a line: nothing is analysed for an empty range, also
        // when the edit only deleted text and what follows has to change.
        let (mut from, mut to) = (r.start, r.end.max(self.lines_after(r.start, 1)));
        let mut n = 1;
        loop {
            let found = self.ensure(from..to);
            if let Some(s) = &found {
                all = all.start.min(s.start)..all.end.max(s.end);
            } else if from >= r.end || r.is_empty() {
                return Some(all);
            }
            if all.end > to {
                self.ensure(to..all.end);
            }
            if to.max(all.end) >= end {
                return Some(all);
            }
            // The line after a changed one is always looked at.
            if n > 2 && t.elapsed() >= CONVERGE {
                return None;
            }
            // GtkSourceView can analyse further than asked to: silence says
            // something only past what it reported.
            from = to.max(all.end);
            to = self.lines_after(from, n);
            // (Not so many that one look overruns the limit by much.)
            n = (n * 2).min(16);
        }
    }
}

/// The characters that can open or close something over many lines.
fn signs(t: &[char]) -> Vec<char> {
    let sign = |c: &&char| !c.is_alphanumeric() && !c.is_whitespace() && **c != '_';
    t.iter().filter(sign).copied().collect()
}

/// The line of `b` holding `at` starts here.
fn line_start(b: &gtk::TextBuffer, at: usize) -> usize {
    let mut i = b.iter_at_offset(at as i32);
    i.set_line_offset(0);
    i.offset().max(0) as usize
}

/// How many characters `a` and `b` begin and end with in common, never
/// splitting a line end of two characters.
fn common_ends(a: &[char], b: &[char]) -> (usize, usize) {
    let splits = |t: &[char], at: usize| at > 0 && t[at - 1] == '\r' && t.get(at) == Some(&'\n');
    let mut pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    if splits(a, pre) || splits(b, pre) {
        pre -= 1;
    }
    let most = a.len().min(b.len()) - pre;
    let mut post = (a.iter().rev().zip(b.iter().rev()).take(most))
        .take_while(|(x, y)| x == y)
        .count();
    if post > 0 && (splits(a, a.len() - post) || splits(b, b.len() - post)) {
        post -= 1;
    }
    (pre, post)
}

/// Where the text of the line before the line start `at` ends.
fn last_line_end(b: &gtk::TextBuffer, at: usize) -> usize {
    let mut i = b.iter_at_offset(at as i32);
    if i.backward_line() && !i.ends_line() {
        i.forward_to_line_end();
    }
    (i.offset().max(0) as usize).min(at)
}

/// `at` when a line starts there, else the start of the next line.
fn line_end(b: &gtk::TextBuffer, at: usize) -> usize {
    let mut i = b.iter_at_offset(at as i32);
    if i.starts_line() {
        return at;
    }
    if !i.forward_line() {
        i = b.end_iter();
    }
    i.offset().max(0) as usize
}

impl MarkdownView {
    /// Works on the highlight of a large block until it is complete or the
    /// pass that began at `t0` has used its time. `did`: the pass did work
    /// before. Returns (work was done, work is left).
    pub(crate) fn highlight_large(
        &self,
        content: &CharRange,
        lang: &str,
        t0: Instant,
        did: bool,
    ) -> (bool, bool) {
        let b = self.buffer();
        {
            let eng = self.eng.borrow();
            let done = |x: &HlBlock| {
                x.range == *content && x.large.as_ref().is_some_and(|l| l.done && l.lang == lang)
            };
            if eng.hl_blocks.iter().any(done) || content.end > b.char_count().max(0) as usize {
                return (did, false);
            }
        }
        let dark = self.appearance.borrow().dark;
        // Taken out while the buffers are worked on.
        let mut built = self
            .eng
            .borrow_mut()
            .hl_built
            .take()
            .unwrap_or_else(|| Built::new(content.start));
        built.fit(content);
        self.note_large(content, lang, false);
        let mut slot = self.scratch.borrow_mut().large.take();
        let mut did = did;
        let more = loop {
            if did && t0.elapsed() >= SOFT {
                break true;
            }
            let same = slot
                .as_ref()
                .is_some_and(|s| s.lang == lang && s.dark == dark);
            if !same {
                built = Built::new(content.start);
                if slot.as_ref().is_none_or(|s| s.chars() == 0) {
                    slot = LargeScratch::new(lang, dark);
                    if slot.is_none() {
                        // Unknown language: no colours.
                        self.strip_later(content.clone());
                        self.note_large(content, lang, true);
                        return (true, true);
                    }
                }
            }
            let sc = slot.as_ref().expect("a scratch");
            if sc.chars() > built.len {
                crate::prof::time("hl: trim", || sc.trim(built.len));
                did = true;
                continue;
            }
            if !built.whole() {
                crate::prof::time("hl: splice", || self.splice(sc, &mut built));
                did = true;
                continue;
            }
            if built.end == content.end {
                self.note_large(content, lang, true);
                break false;
            }
            // The scratch ends inside a line that goes on (or between the
            // two characters of its end): that line is built again.
            if built.end > built.start && !b.iter_at_offset(built.end as i32).starts_line() {
                built.cut_end(line_start(&b, built.end).max(built.start));
                continue;
            }
            // Append.
            let left = SOFT.saturating_sub(t0.elapsed()).as_secs_f64();
            let part = left / SOFT.as_secs_f64();
            if did && part < 0.5 {
                break true;
            }
            let chunk = self.scratch.borrow().chunk;
            let n = ((chunk as f64 * part) as usize)
                .max(CHUNK_MIN)
                .min(chunk_max());
            let from = built.end;
            let mut to = line_start(&b, (from + n).min(content.end));
            if to <= from {
                to = line_end(&b, from + 1);
            }
            let to = if from + n >= content.end || to > content.end {
                content.end
            } else {
                to
            };
            let t = Instant::now();
            crate::prof::time("hl: append", || {
                // The last line end goes in again with what follows it: at
                // the end of its buffer GtkSourceView does not give it the
                // colour of a comment or string that goes on.
                let from = last_line_end(&b, from).max(built.start);
                let text = self.read_code(&(from..to));
                let at = from - built.start;
                sc.replace(at..built.len, &text);
                built.len = to - built.start;
                built.end = to;
                built.head = to;
                built.tail = to;
                sc.ensure(at..built.len);
                self.paint(sc, content.start, at..built.len);
            });
            // The next one is as long as fits the time, if this one tells.
            if to < content.end {
                let fits = left / t.elapsed().as_secs_f64().max(1e-6);
                self.scratch.borrow_mut().chunk =
                    ((chunk as f64 * fits.clamp(0.5, 1.5)) as usize).clamp(CHUNK_MIN, CHUNK_MAX);
            }
            did = true;
        };
        self.scratch.borrow_mut().large = slot;
        self.eng.borrow_mut().hl_built = Some(built);
        (did, more)
    }

    /// Brings the edited lines of the block into the scratch; when that
    /// changes the state of the text after them for longer than a step,
    /// leaves only the text before them (the rest is built again).
    fn splice(&self, sc: &LargeScratch, built: &mut Built) {
        let b = self.buffer();
        // Whole lines, from the one the last kept character is on, so a
        // line end of two characters is never split.
        let from = if built.head > built.start {
            line_start(&b, built.head - 1).max(built.start)
        } else {
            built.start
        };
        let to = line_end(&b, built.tail).min(built.end);
        let old = from - built.start..built.len - (built.end - to);
        built.head = from;
        let long = to - from > SPLICE_MAX.min(chunk_max()) && line_end(&b, from + 1) < to;
        if built.tail == built.end || long || old.len() > TRIM {
            built.keep_head();
            return;
        }
        let text = self.read_code(&(from..to));
        let (s, e) = (
            sc.buf.iter_at_offset(old.start as i32),
            sc.buf.iter_at_offset(old.end as i32),
        );
        let before = sc.buf.slice(&s, &e, true);
        let new = old.start..old.start + (to - from);
        let analysed = if before.as_str() == text {
            // Only the view's colours were lost.
            new.clone()
        } else {
            // Only what differs: a line end put back marks the line after
            // it as changed too.
            let (a, z): (Vec<char>, Vec<char>) = (before.chars().collect(), text.chars().collect());
            let (pre, post) = common_ends(&a, &z);
            let (was, now) = (&a[pre..a.len() - post], &z[pre..z.len() - post]);
            if a.len() + z.len() <= 2 * SPLICE_MAX
                && signs(was) != signs(now)
                && crate::prof::time("hl: try", || {
                    self.changes_the_rest(sc, &before, &text, old.end)
                })
            {
                built.keep_head();
                return;
            }
            let now: String = now.iter().collect();
            sc.replace(old.start + pre..old.end - post, &now);
            let Some(r) = sc.converge(new.clone()) else {
                crate::prof::time("hl: cut", || sc.cut(old.start));
                built.keep_head();
                return;
            };
            r
        };
        built.len = built.len - old.len() + new.len();
        built.head = built.end;
        built.tail = built.end;
        self.paint(sc, built.start, analysed);
    }

    /// Whether the text after an edit gets other colours: tries the edited
    /// lines as they were (`before`) and as they are (`now`), each with the
    /// lines that follow at `next` in the scratch, in the small buffer of the
    /// language. A guess (they are tried as if they began the block); a wrong
    /// one costs time, never a colour.
    fn changes_the_rest(&self, sc: &LargeScratch, before: &str, now: &str, next: usize) -> bool {
        let Some(small) = self.scratch_for(&sc.lang) else {
            return false;
        };
        let (s, e) = (
            sc.buf.iter_at_offset(next as i32),
            sc.buf
                .iter_at_offset(sc.lines_after(next, TRY_LINES) as i32),
        );
        let after = sc.buf.slice(&s, &e, true);
        let n = after.chars().count();
        let look = |lines: &str| {
            small.set_text(&format!("{lines}{after}"));
            small.ensure_highlight(&small.start_iter(), &small.end_iter());
            let len = small.char_count().max(0) as usize;
            let from = len.saturating_sub(n);
            let mut runs = self.scratch_runs(&small, &(from..len));
            for (r, _) in &mut runs {
                *r = r.start - from..r.end - from;
            }
            runs
        };
        let differs = look(before) != look(now);
        small.set_text("");
        differs
    }

    /// Gives the view the scratch's colours in the scratch's range `r`, from
    /// the line before it on. The scratch begins at `base` in the view.
    fn paint(&self, sc: &LargeScratch, base: usize, r: CharRange) {
        let mut s = sc.buf.iter_at_offset(r.start as i32);
        s.backward_line();
        let r = s.offset().max(0) as usize..r.end;
        crate::prof::time("hl: paint", || self.copy_colours(&sc.buf, r, base));
    }

    fn read_code(&self, r: &CharRange) -> String {
        self.scratch.borrow_mut().chars_read += r.len();
        let b = self.buffer();
        b.slice(
            &b.iter_at_offset(r.start as i32),
            &b.iter_at_offset(r.end as i32),
            true,
        )
        .to_string()
    }

    /// Records the large block `content`. Other large blocks it overlaps
    /// stay until [`Self::drop_stale_highlights`] looks at them: they know
    /// where colours outside `content` are.
    fn note_large(&self, content: &CharRange, lang: &str, done: bool) {
        let mut eng = self.eng.borrow_mut();
        eng.hl_blocks.retain(|x| {
            x.range != *content
                && (x.large.is_some()
                    || x.range.end <= content.start
                    || x.range.start >= content.end)
        });
        eng.hl_blocks.push(HlBlock {
            range: content.clone(),
            key: HlBlock::OUTDATED,
            large: Some(Large {
                lang: lang.to_owned(),
                done,
            }),
        });
    }

    /// The colours of `r` go in the next passes, before anything is
    /// highlighted.
    pub(crate) fn strip_later(&self, r: CharRange) {
        if r.is_empty() {
            return;
        }
        let mut eng = self.eng.borrow_mut();
        eng.lose_highlight(&r);
        eng.hl_strip.push(r);
    }

    /// Removes the colours of the ranges to strip, a piece at a time.
    /// Returns (work was done, work is left).
    pub(crate) fn strip_highlights(&self, t0: Instant) -> (bool, bool) {
        let mut did = false;
        loop {
            let Some(r) = self.eng.borrow().hl_strip.last().cloned() else {
                return (did, false);
            };
            let b = self.buffer();
            let end = r.end.min(b.char_count().max(0) as usize);
            for tag in self.with_tags(|t| t.hl_tags()) {
                let mut at = r.start;
                loop {
                    let mut s = b.iter_at_offset(at as i32);
                    if !s.has_tag(&tag) && !s.forward_to_tag_toggle(Some(&tag)) {
                        break;
                    }
                    let from = s.offset().max(0) as usize;
                    if from >= end {
                        break;
                    }
                    if did && t0.elapsed() >= SOFT {
                        return (did, true);
                    }
                    at = (from + TRIM).min(end);
                    self.applying.set(true);
                    b.remove_tag(&tag, &s, &b.iter_at_offset(at as i32));
                    self.applying.set(false);
                    did = true;
                }
            }
            self.eng.borrow_mut().hl_strip.pop();
        }
    }

    /// Gives the scratch's memory back when no large block is left. Returns
    /// true when work is left.
    pub(crate) fn release_large_scratch(&self, t0: Instant) -> bool {
        {
            let mut eng = self.eng.borrow_mut();
            if eng.hl_blocks.iter().any(|h| h.large.is_some()) {
                return false;
            }
            eng.hl_built = None;
        }
        let mut sc = self.scratch.borrow_mut();
        while let Some(s) = sc.large.as_ref() {
            if t0.elapsed() >= SOFT {
                return true;
            }
            if s.chars() == 0 {
                sc.large = None;
            } else {
                s.trim(0);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Rng;

    #[test]
    fn common_ends_keep_line_ends_whole() {
        let ends = |a: &str, b: &str| {
            let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
            common_ends(&a, &b)
        };
        assert_eq!(ends("ab\n", "axb\n"), (1, 2));
        assert_eq!(ends("ab\n", "abx\n"), (2, 1));
        assert_eq!(ends("aa", "aaa"), (2, 0));
        assert_eq!(ends("", "x"), (0, 0));
        assert_eq!(ends("a\r\n", "a\n"), (1, 0));
        assert_eq!(ends("a\r\n", "a\r"), (1, 0));
        assert_eq!(ends("a\r\n", "ab\r\n"), (1, 2));
    }

    /// Every edit keeps what [`Built`] claims: the scratch's beginning and
    /// end are the view's text there. Followed by random blocks around the
    /// edits, it always leads back to the block's text.
    #[test]
    fn the_kept_parts_always_equal_the_text() {
        for seed in 1..3000u64 {
            let mut rng = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut fresh = 0u32;
            let mut next = || {
                fresh += 1;
                fresh
            };
            let mut text: Vec<u32> = (0..80).map(|_| next()).collect();
            let c = 10..10 + rng.below(60);
            let mut scratch: Vec<u32> = text[c.clone()].to_vec();
            let mut b = Built {
                start: c.start,
                head: c.end,
                tail: c.end,
                end: c.end,
                len: c.len(),
            };
            let check = |b: &Built, text: &[u32], scratch: &[u32], what: &str| {
                assert!(
                    b.start <= b.head && b.head <= b.tail && b.tail <= b.end,
                    "seed {seed} {what}: {b:?}"
                );
                assert!(b.end <= text.len(), "seed {seed} {what}: {b:?}");
                let (h, t) = (b.head - b.start, b.end - b.tail);
                assert!(h + t <= b.len, "seed {seed} {what}: {b:?}");
                assert!(b.len <= scratch.len());
                assert_eq!(text[b.start..b.head], scratch[..h], "seed {seed} {what}");
                assert_eq!(
                    text[b.tail..b.end],
                    scratch[b.len - t..b.len],
                    "seed {seed} {what}"
                );
            };
            check(&b, &text, &scratch, "at first");
            for _ in 0..12 {
                for _ in 0..rng.below(4) {
                    let offset = rng.below(text.len() + 1);
                    let most = if rng.chance(1, 5) { 60 } else { 6 };
                    let removed = if rng.chance(1, 2) {
                        0
                    } else {
                        rng.below(most).min(text.len() - offset)
                    };
                    let inserted = if rng.chance(1, 2) { rng.below(6) } else { 0 };
                    let new: Vec<u32> = (0..inserted).map(|_| next()).collect();
                    text.splice(offset..offset + removed, new);
                    let e = Edit {
                        offset,
                        removed,
                        inserted,
                    };
                    b.on_edit(&e);
                    check(&b, &text, &scratch, &format!("{e:?}"));
                }
                // The block as the next parse has it.
                let a = rng.below(text.len());
                let c = if rng.chance(1, 3) {
                    a..a + rng.below(text.len() - a + 1)
                } else {
                    b.start.min(text.len())..b.end.max(b.start).min(text.len())
                };
                b.fit(&c);
                check(&b, &text, &scratch, "fit");
                assert_eq!(b.start, c.start, "seed {seed}");
                assert!(b.end <= c.end.max(c.start), "seed {seed}");
                scratch.truncate(b.len);
                if rng.chance(1, 2) {
                    // A splice, then an append.
                    let (h, t) = (b.head - b.start, b.end - b.tail);
                    let gap = text[b.head..b.tail].to_vec();
                    scratch.splice(h..b.len - t, gap);
                    b.len = scratch.len();
                    b.head = b.end;
                    b.tail = b.end;
                    assert!(b.whole());
                    check(&b, &text, &scratch, "splice");
                    scratch.extend_from_slice(&text[b.end..c.end]);
                    b = Built {
                        start: c.start,
                        head: c.end,
                        tail: c.end,
                        end: c.end,
                        len: c.len(),
                    };
                    check(&b, &text, &scratch, "append");
                    assert_eq!(scratch, text[c.clone()]);
                }
            }
        }
    }
}
