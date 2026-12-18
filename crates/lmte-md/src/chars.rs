//! Byte → character offsets for one parse, through one [`OffsetMap`].
//!
//! `OffsetMap` is the one tested conversion function: checkpoints every 64 bytes,
//! O(1) lookups inside an all-ASCII block and a scan of at most 64 bytes otherwise.
//! A 1 MB document needs a few hundred thousand lookups, so that matters. No other
//! conversion arithmetic happens anywhere in the crate.

use lmte_model::CharRange;
use lmte_model::offsets::OffsetMap;

pub(crate) struct CharIndex {
    map: OffsetMap,
}

impl CharIndex {
    pub(crate) fn new(src: &str) -> Self {
        CharIndex {
            map: OffsetMap::new(src),
        }
    }

    pub(crate) fn char_len(&self) -> usize {
        self.map.char_len()
    }

    /// Same contract as [`OffsetMap::char_of`]: a byte inside a multi-byte character maps
    /// to that character's start; offsets past the end clamp to the length.
    #[inline]
    pub(crate) fn char_of(&self, byte: usize) -> usize {
        self.map.char_of(byte)
    }

    /// Same contract as [`OffsetMap::range`]: clamped and never inverted.
    #[inline]
    pub(crate) fn range(&self, s: usize, e: usize) -> CharRange {
        self.map.range(s..e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Characters that start before `byte` (the character containing it, for a byte
    /// inside one), computed the slow, obvious way.
    fn naive(src: &str, byte: usize) -> usize {
        if byte >= src.len() {
            return src.chars().count();
        }
        let mut b = byte;
        while !src.is_char_boundary(b) {
            b -= 1;
        }
        src[..b].chars().count()
    }

    fn agree(src: &str) {
        let idx = CharIndex::new(src);
        assert_eq!(idx.char_len(), src.chars().count());
        for b in 0..=src.len() + 5 {
            assert_eq!(
                idx.char_of(b),
                naive(src, b),
                "byte {b} of {} bytes",
                src.len()
            );
        }
        for (s, e) in [
            (0, src.len()),
            (src.len(), 0),
            (3, 2),
            (src.len() / 2, src.len() + 9),
        ] {
            let a = naive(src, s);
            let z = naive(src, e.max(s)).max(a);
            assert_eq!(idx.range(s, e), a..z);
        }
    }

    /// Block size of the checkpoints, to put characters across block edges.
    const CHUNK: usize = 64;

    #[test]
    fn matches_the_definition() {
        agree("");
        agree("a");
        agree(&"x".repeat(CHUNK));
        agree(&"x".repeat(CHUNK + 1));
        // Characters of every UTF-8 length straddling the slice boundaries.
        agree(&"aé€😀".repeat(300));
        agree(&"€".repeat(CHUNK * 3 + 1));
        agree(&"😀".repeat(CHUNK));
        agree(&format!("{}e\u{301}\r\n\u{2029}\0\t", "日本語".repeat(77)).repeat(9));
    }

    #[test]
    fn matches_on_random_text() {
        let alphabet = ["a", "é", "€", "😀", "\n", "\r\n", "e\u{301}", " "];
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for round in 0..40 {
            let mut s = String::new();
            for _ in 0..(round * 37) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                s.push_str(alphabet[(seed % alphabet.len() as u64) as usize]);
            }
            agree(&s);
        }
    }
}
