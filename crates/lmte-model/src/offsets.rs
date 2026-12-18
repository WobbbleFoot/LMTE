//! Byte offset → character offset conversion.
//!
//! pulldown-cmark reports byte ranges into the `&str` it parsed; GtkTextBuffer
//! counts characters (Unicode scalar values). Every parser range goes through
//! [`OffsetMap`]; nothing else converts offsets.

use crate::CharRange;
use std::ops::Range;

/// Block size in bytes: checkpoints sit at every multiple of it.
const BLOCK: usize = 64;

/// Converts byte offsets of one source string to character offsets: O(1) in
/// a block of ASCII, at most [`BLOCK`] bytes scanned otherwise, after an O(n)
/// build.
///
/// A character offset is the number of characters that start before the byte,
/// so it is counted as UTF-8 lead bytes (bytes that are not `0b10xx_xxxx`
/// continuation bytes): `base[k]` holds the count before byte `k * BLOCK`,
/// and a lookup adds the lead bytes from there to the byte. Blocks need not
/// start on a character boundary for that count to be right.
#[derive(Clone, Debug)]
pub struct OffsetMap {
    /// `base[k]`: characters starting before byte `k * BLOCK`.
    base: Vec<usize>,
    /// Bit `k % 64` of word `k / 64`: block `k` is all ASCII.
    ascii: Vec<u64>,
    len_bytes: usize,
    len_chars: usize,
    src: Box<[u8]>,
}

#[inline]
fn is_lead(b: u8) -> bool {
    // Not a continuation byte (0x80..=0xBF).
    (b as i8) >= -0x40
}

impl OffsetMap {
    pub fn new(src: &str) -> Self {
        let b = src.as_bytes();
        let blocks = b.len().div_ceil(BLOCK);
        let mut base = Vec::with_capacity(blocks + 1);
        let mut ascii = vec![0u64; blocks.div_ceil(64)];
        let mut count = 0usize;
        for (k, chunk) in b.chunks(BLOCK).enumerate() {
            base.push(count);
            if chunk.is_ascii() {
                ascii[k / 64] |= 1 << (k % 64);
                count += chunk.len();
            } else {
                count += chunk.iter().filter(|&&x| is_lead(x)).count();
            }
        }
        base.push(count);
        Self {
            base,
            ascii,
            len_bytes: b.len(),
            len_chars: count,
            src: b.into(),
        }
    }

    /// Number of characters in the source.
    pub fn char_len(&self) -> usize {
        self.len_chars
    }

    /// Character offset of byte offset `byte`. A byte inside a multi-byte
    /// character maps to that character's start; offsets past the end clamp to
    /// the length.
    #[inline]
    pub fn char_of(&self, byte: usize) -> usize {
        if byte >= self.len_bytes {
            return self.len_chars;
        }
        let k = byte / BLOCK;
        let start = k * BLOCK;
        if self.ascii[k / 64] & (1 << (k % 64)) != 0 {
            return self.base[k] + (byte - start);
        }
        let leads = self.src[start..byte]
            .iter()
            .filter(|&&x| is_lead(x))
            .count();
        let before = self.base[k] + leads;
        // Inside a character: its lead byte was counted, step back to it.
        if is_lead(self.src[byte]) {
            before
        } else {
            before - 1
        }
    }

    /// Converts a byte range. The result is clamped and never inverted.
    #[inline]
    pub fn range(&self, r: Range<usize>) -> CharRange {
        let s = self.char_of(r.start);
        let e = self.char_of(r.end.max(r.start));
        s..e.max(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_identity() {
        let m = OffsetMap::new("hello");
        assert_eq!(m.char_of(0), 0);
        assert_eq!(m.char_of(3), 3);
        assert_eq!(m.char_of(5), 5);
        assert_eq!(m.char_of(99), 5);
    }

    #[test]
    fn multibyte_and_inner_bytes() {
        let s = "aé€😀b"; // 1 + 2 + 3 + 4 + 1 bytes
        let m = OffsetMap::new(s);
        assert_eq!(m.char_len(), 5);
        assert_eq!(m.char_of(1), 1);
        assert_eq!(m.char_of(2), 1); // inside é
        assert_eq!(m.char_of(3), 2);
        assert_eq!(m.char_of(6), 3);
        assert_eq!(m.char_of(10), 4);
        assert_eq!(m.range(1..6), 1..3);
        #[allow(clippy::reversed_empty_ranges)] // an inverted input is clamped
        let inverted = m.range(6..1);
        assert_eq!(inverted, 3..3);
    }

    /// The plain definition: characters whose first byte comes before `byte`,
    /// minus one when `byte` is inside a character.
    fn naive(s: &str, byte: usize) -> usize {
        if byte >= s.len() {
            return s.chars().count();
        }
        let mut b = byte;
        while !s.is_char_boundary(b) {
            b -= 1;
        }
        s[..b].chars().count()
    }

    #[test]
    fn every_byte_agrees_with_the_definition() {
        // Characters of every UTF-8 length, straddling block boundaries at
        // every phase, and all-ASCII blocks between them.
        let mut texts = vec![
            String::new(),
            "x".repeat(BLOCK),
            "x".repeat(BLOCK * 64 + 1),
            "€".repeat(BLOCK * 3 + 1),
            "😀".repeat(BLOCK),
        ];
        for pad in 0..5 {
            let mut t = "a".repeat(pad);
            t.push_str(&"aé€😀".repeat(50));
            t.push_str(&"plain ascii text ".repeat(20));
            t.push_str("e\u{301}\r\n\u{2029}\0\t日本語");
            texts.push(t);
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let alphabet = ["a", "é", "€", "😀", "\n", "abcdefgh", " "];
        for round in 0..30 {
            let mut t = String::new();
            for _ in 0..(round * 41) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                t.push_str(alphabet[(seed % alphabet.len() as u64) as usize]);
            }
            texts.push(t);
        }
        for t in &texts {
            let m = OffsetMap::new(t);
            assert_eq!(m.char_len(), t.chars().count());
            for b in 0..=t.len() + 3 {
                assert_eq!(m.char_of(b), naive(t, b), "byte {b} of {:?}", t);
            }
        }
    }

    #[test]
    fn long_text_crosses_checkpoints() {
        let s: String = "ab€\n".repeat(5000);
        let m = OffsetMap::new(&s);
        for (ci, (bi, _)) in s.char_indices().enumerate().step_by(97) {
            assert_eq!(m.char_of(bi), ci);
        }
        assert_eq!(m.char_of(s.len()), s.chars().count());
    }
}
