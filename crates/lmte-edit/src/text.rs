//! Offsets, edits and small character helpers.
//!
//! Everything inside this crate works in byte offsets of the source `&str`;
//! the public API speaks character offsets. [`CharIndex`] converts between the
//! two and [`Edits`] collects byte-offset edits, then turns them into the
//! public [`EditResult`] (char offsets, sorted, non-overlapping, minimal).

use crate::{EditResult, Replace, Selection};
use std::ops::Range;

/// Characters between checkpoints.
const STRIDE: usize = 256;

/// Char ↔ byte offset conversion for one string.
pub(crate) struct CharIndex {
    /// Byte offset of every `STRIDE`-th character.
    checkpoints: Vec<usize>,
    len_chars: usize,
    len_bytes: usize,
}

impl CharIndex {
    pub(crate) fn new(text: &str) -> Self {
        let mut checkpoints = Vec::with_capacity(text.len() / STRIDE + 1);
        let mut n = 0usize;
        for (b, _) in text.char_indices() {
            if n.is_multiple_of(STRIDE) {
                checkpoints.push(b);
            }
            n += 1;
        }
        Self {
            checkpoints,
            len_chars: n,
            len_bytes: text.len(),
        }
    }

    pub(crate) fn len_chars(&self) -> usize {
        self.len_chars
    }

    /// Byte offset of character `ch`; offsets past the end clamp to the length.
    pub(crate) fn byte_of(&self, text: &str, ch: usize) -> usize {
        if ch >= self.len_chars {
            return self.len_bytes;
        }
        let base = self.checkpoints[ch / STRIDE];
        let rem = ch % STRIDE;
        text[base..]
            .char_indices()
            .nth(rem)
            .map_or(self.len_bytes, |(i, _)| base + i)
    }

    /// Character offset of byte `byte` (rounded down to a char boundary).
    pub(crate) fn char_of(&self, text: &str, byte: usize) -> usize {
        if byte >= self.len_bytes {
            return self.len_chars;
        }
        let mut b = byte;
        while !text.is_char_boundary(b) {
            b -= 1;
        }
        let k = match self.checkpoints.binary_search(&b) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        k * STRIDE + text[self.checkpoints[k]..b].chars().count()
    }
}

/// One pending edit in byte offsets of the original text.
#[derive(Clone, Debug)]
pub(crate) struct Edit {
    pub range: Range<usize>,
    pub text: String,
    seq: usize,
}

/// A set of edits against one text, applied together.
///
/// Rules for callers: edits must not overlap, except that pure deletions may
/// overlap each other (they are merged). Several insertions at one offset keep
/// the order in which they were added, and they come before an edit whose
/// range starts at that offset.
#[derive(Clone, Debug, Default)]
pub(crate) struct Edits {
    list: Vec<Edit>,
}

impl Edits {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub(crate) fn replace(&mut self, range: Range<usize>, text: impl Into<String>) {
        let seq = self.list.len();
        let text = text.into();
        if range.is_empty() && text.is_empty() {
            return;
        }
        self.list.push(Edit { range, text, seq });
    }

    pub(crate) fn insert(&mut self, at: usize, text: impl Into<String>) {
        self.replace(at..at, text);
    }

    pub(crate) fn delete(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.replace(range, String::new());
        }
    }

    /// Adds every edit of `other` after the edits already here.
    pub(crate) fn extend(&mut self, other: Edits) {
        for e in other.list {
            self.replace(e.range, e.text);
        }
    }

    /// Edits sorted by start (insertions first, then by insertion order), with
    /// overlapping deletions merged.
    pub(crate) fn normalized(&self) -> Vec<Edit> {
        let mut v = self.list.clone();
        v.sort_by_key(|e| (e.range.start, !e.range.is_empty(), e.seq));
        let mut out: Vec<Edit> = Vec::with_capacity(v.len());
        for e in v {
            if let Some(last) = out.last_mut()
                && !e.range.is_empty()
                && !last.range.is_empty()
                && e.range.start < last.range.end
            {
                // Overlap: only pure deletions may overlap; merge them.
                debug_assert!(
                    e.text.is_empty() && last.text.is_empty(),
                    "overlapping replacements {:?} and {:?}",
                    last,
                    e
                );
                last.range.end = last.range.end.max(e.range.end);
                last.text.push_str(&e.text);
                continue;
            }
            if let Some(last) = out.last()
                && e.range.start < last.range.end
            {
                // An insertion strictly inside an earlier range: drop it (never
                // produced by this crate; kept safe for release builds).
                debug_assert!(false, "insertion {:?} inside {:?}", e, last);
                continue;
            }
            out.push(e);
        }
        out
    }

    /// The text after all edits.
    pub(crate) fn apply(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 64);
        let mut pos = 0;
        for e in self.normalized() {
            out.push_str(&text[pos..e.range.start]);
            out.push_str(&e.text);
            pos = e.range.end;
        }
        out.push_str(&text[pos..]);
        out
    }

    /// A mapper from byte offsets of the original text into the edited text.
    pub(crate) fn byte_mapper(&self) -> Mapper {
        Mapper::new(
            self.normalized()
                .iter()
                .map(|e| (e.range.start, e.range.end, e.text.len()))
                .collect(),
        )
    }

    /// Converts to the public result. `selection` receives a mapper from old
    /// char offsets to new char offsets.
    pub(crate) fn finish(
        self,
        text: &str,
        idx: &CharIndex,
        selection: impl FnOnce(&Mapper) -> Option<Selection>,
    ) -> EditResult {
        if self.list.is_empty() {
            return EditResult::default();
        }
        let norm = self.normalized();
        let mapper = Mapper::new(
            norm.iter()
                .map(|e| {
                    (
                        idx.char_of(text, e.range.start),
                        idx.char_of(text, e.range.end),
                        e.text.chars().count(),
                    )
                })
                .collect(),
        );
        // Group touching edits into one replacement each, then trim the parts
        // that do not change.
        let mut replacements = Vec::new();
        let mut i = 0;
        while i < norm.len() {
            let start = norm[i].range.start;
            let mut end = norm[i].range.end;
            let mut new_text = norm[i].text.clone();
            let mut j = i + 1;
            while j < norm.len() && norm[j].range.start <= end {
                new_text.push_str(&text[end..norm[j].range.start]);
                new_text.push_str(&norm[j].text);
                end = end.max(norm[j].range.end);
                j += 1;
            }
            i = j;
            let old = &text[start..end];
            let (pre, suf) = common_affixes(old, &new_text);
            let r_start = start + pre;
            let r_end = end - suf;
            let t = &new_text[pre..new_text.len() - suf];
            if r_start == r_end && t.is_empty() {
                continue;
            }
            replacements.push(Replace {
                range: idx.char_of(text, r_start)..idx.char_of(text, r_end),
                text: t.to_string(),
            });
        }
        if replacements.is_empty() {
            return EditResult::default();
        }
        let len_after = mapper.map(idx.len_chars(), Bias::Right);
        let selection = selection(&mapper).map(|s| Selection {
            anchor: s.anchor.min(len_after),
            head: s.head.min(len_after),
        });
        EditResult {
            replacements,
            selection,
        }
    }
}

/// Byte lengths of the longest common prefix and suffix (on char boundaries,
/// not overlapping).
fn common_affixes(a: &str, b: &str) -> (usize, usize) {
    let mut pre = 0;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            break;
        }
        pre += ca.len_utf8();
    }
    let max_suf = (a.len() - pre).min(b.len() - pre);
    let mut suf = 0;
    for (ca, cb) in a[pre..].chars().rev().zip(b[pre..].chars().rev()) {
        if ca != cb || suf + ca.len_utf8() > max_suf {
            break;
        }
        suf += ca.len_utf8();
    }
    (pre, suf)
}

/// Which side of an insertion an offset sticks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bias {
    /// Stay before text inserted at the offset.
    Left,
    /// Move past text inserted at the offset.
    Right,
}

/// Maps offsets of the original text to offsets of the edited text (bytes or
/// chars, whichever unit the edits were given in).
pub(crate) struct Mapper {
    /// Sorted, non-overlapping (start, end, new length).
    edits: Vec<(usize, usize, usize)>,
    /// `cum[i]`: total length change of `edits[..i]`.
    cum: Vec<isize>,
}

impl Mapper {
    fn new(edits: Vec<(usize, usize, usize)>) -> Self {
        let mut cum = Vec::with_capacity(edits.len() + 1);
        let mut d = 0isize;
        cum.push(d);
        for &(s, e, t) in &edits {
            d += t as isize - (e - s) as isize;
            cum.push(d);
        }
        Self { edits, cum }
    }

    pub(crate) fn map(&self, p: usize, bias: Bias) -> usize {
        // Edits entirely before `p` form a prefix of the sorted list.
        let k = self
            .edits
            .partition_point(|&(s, e, _)| e < p || (e == p && s < e));
        let mut delta = self.cum[k];
        for &(s, e, t) in &self.edits[k..] {
            if s == e && s == p {
                if bias == Bias::Right {
                    delta += t as isize;
                    continue;
                }
                break;
            }
            if s < p && p < e {
                let base = (s as isize + delta) as usize;
                return if bias == Bias::Right { base + t } else { base };
            }
            break;
        }
        (p as isize + delta).max(0) as usize
    }

    /// Maps a selection: its start sticks right, its end sticks left, so text
    /// inserted at its edges stays outside; a caret sticks right.
    pub(crate) fn map_selection(&self, sel: Selection) -> Selection {
        if sel.is_empty() {
            let p = self.map(sel.anchor, Bias::Right);
            return Selection::caret(p);
        }
        let r = sel.range();
        let s = self.map(r.start, Bias::Right);
        let e = self.map(r.end, Bias::Left).max(s);
        if sel.anchor <= sel.head {
            Selection { anchor: s, head: e }
        } else {
            Selection { anchor: e, head: s }
        }
    }
}

/// CommonMark "ASCII punctuation", plus an approximation of Unicode
/// punctuation and symbols for other characters.
pub(crate) fn is_punct(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_punctuation()
    } else {
        !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control()
    }
}

pub(crate) fn prev_char(text: &str, at: usize) -> Option<char> {
    text[..at].chars().next_back()
}

pub(crate) fn next_char(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

/// True when the byte before `at` is a backslash that is not itself escaped.
pub(crate) fn escaping_backslash_before(text: &str, at: usize) -> bool {
    let b = text.as_bytes();
    let mut n = 0;
    let mut i = at;
    while i > 0 && b[i - 1] == b'\\' {
        n += 1;
        i -= 1;
    }
    n % 2 == 1
}

pub(crate) fn is_blank(s: &str) -> bool {
    s.chars().all(|c| c == ' ' || c == '\t')
}
