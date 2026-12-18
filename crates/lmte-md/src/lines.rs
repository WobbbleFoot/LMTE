//! Line table in byte offsets, with CommonMark line endings (`\n`, `\r\n`, lone `\r`).
//!
//! Block roles are emitted per CommonMark line. GTK also breaks lines at U+2029, but
//! a GTK line always lies inside one CommonMark line, so covering whole CommonMark
//! lines also covers whole GTK lines.

use std::cell::Cell;

/// True when some byte of `w` equals `x` (the classic zero-byte test on
/// `w ^ x` repeated in every byte: exact, no false positives).
#[inline]
fn has_byte(w: u64, x: u8) -> bool {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let v = w ^ (LO * u64::from(x));
    (v.wrapping_sub(LO) & !v & HI) != 0
}

pub(crate) struct Lines {
    starts: Vec<usize>,
    len: usize,
    /// Line of the previous lookup: event offsets mostly move forward, so most lookups
    /// are answered by a short forward scan instead of a binary search.
    hint: Cell<usize>,
}

impl Lines {
    pub(crate) fn new(b: &[u8]) -> Self {
        let mut starts = Vec::with_capacity(b.len() / 32 + 1);
        starts.push(0);
        let n = b.len();
        let mut i = 0;
        while i < n {
            // Eight bytes at a time past runs with no `\n` or `\r`.
            if let Some(w) = b.get(i..i + 8) {
                let w = u64::from_le_bytes(w.try_into().expect("eight bytes"));
                if !has_byte(w, b'\n') && !has_byte(w, b'\r') {
                    i += 8;
                    continue;
                }
            }
            match b[i] {
                b'\n' => starts.push(i + 1),
                b'\r' => {
                    if i + 1 < n && b[i + 1] == b'\n' {
                        i += 1;
                    }
                    starts.push(i + 1);
                }
                _ => {}
            }
            i += 1;
        }
        Lines {
            starts,
            len: n,
            hint: Cell::new(0),
        }
    }

    pub(crate) fn count(&self) -> usize {
        self.starts.len()
    }

    /// Byte offset of the first character of line `l`.
    pub(crate) fn start(&self, l: usize) -> usize {
        self.starts.get(l).copied().unwrap_or(self.len)
    }

    /// Byte offset just past line `l`'s line break (or the end of text).
    pub(crate) fn end(&self, l: usize) -> usize {
        self.starts.get(l + 1).copied().unwrap_or(self.len)
    }

    /// Byte offset of line `l`'s line break (or the end of text).
    pub(crate) fn content_end(&self, b: &[u8], l: usize) -> usize {
        let s = self.start(l);
        let mut e = self.end(l);
        if e > s && b.get(e - 1) == Some(&b'\n') {
            e -= 1;
        }
        if e > s && b.get(e - 1) == Some(&b'\r') {
            e -= 1;
        }
        e
    }

    /// The line containing byte `byte` (a line break belongs to the line it ends).
    pub(crate) fn line_of(&self, byte: usize) -> usize {
        let mut l = self.hint.get();
        if self.starts.get(l).is_some_and(|&s| s <= byte) {
            for _ in 0..8 {
                match self.starts.get(l + 1) {
                    Some(&next) if next <= byte => l += 1,
                    _ => {
                        self.hint.set(l);
                        return l;
                    }
                }
            }
        }
        let l = self
            .starts
            .partition_point(|&s| s <= byte)
            .saturating_sub(1);
        self.hint.set(l);
        l
    }

    /// The line of the last byte of the non-empty range `s..e` (the line of `s` when empty).
    pub(crate) fn last_line_of(&self, s: usize, e: usize) -> usize {
        self.line_of(if e > s { e - 1 } else { s })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_line_endings() {
        let s = b"a\nb\r\nc\rd";
        let l = Lines::new(s);
        assert_eq!(l.count(), 4);
        assert_eq!((l.start(0), l.content_end(s, 0), l.end(0)), (0, 1, 2));
        assert_eq!((l.start(1), l.content_end(s, 1), l.end(1)), (2, 3, 5));
        assert_eq!((l.start(2), l.content_end(s, 2), l.end(2)), (5, 6, 7));
        assert_eq!((l.start(3), l.content_end(s, 3), l.end(3)), (7, 8, 8));
        assert_eq!(l.line_of(0), 0);
        assert_eq!(l.line_of(1), 0); // the \n belongs to line 0
        assert_eq!(l.line_of(4), 1); // the \n of \r\n
        assert_eq!(l.line_of(6), 2);
        assert_eq!(l.line_of(8), 3);
        assert_eq!(l.line_of(99), 3);
        // Backwards and far jumps after the hint moved.
        assert_eq!(l.line_of(0), 0);
        assert_eq!(l.line_of(7), 3);
        assert_eq!(l.line_of(2), 1);
    }

    #[test]
    fn hinted_lookup_matches_binary_search() {
        let text: String = (0..500).map(|i| "x".repeat(i % 7) + "\n").collect();
        let b = text.as_bytes();
        let l = Lines::new(b);
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..5000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let byte = (seed % (b.len() as u64 + 3)) as usize;
            let want = l.starts.partition_point(|&s| s <= byte).saturating_sub(1);
            assert_eq!(l.line_of(byte), want, "byte {byte}");
        }
    }

    #[test]
    fn trailing_break_makes_empty_last_line() {
        let s = b"x\n";
        let l = Lines::new(s);
        assert_eq!(l.count(), 2);
        assert_eq!((l.start(1), l.content_end(s, 1), l.end(1)), (2, 2, 2));
        assert_eq!(l.last_line_of(0, 2), 0);
        assert_eq!(l.last_line_of(2, 2), 1);
    }

    #[test]
    fn word_scan_finds_every_break() {
        // Breaks at every position of an 8-byte word, CRLF split across
        // words, and bytes that differ from \n and \r in one bit.
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let alphabet: &[u8] = b"ab\x0b\x0c\x8a\x8d\n\r \xc3\xa9";
        for len in 0..200 {
            let mut v = Vec::with_capacity(len);
            for _ in 0..len {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                v.push(alphabet[(seed % alphabet.len() as u64) as usize]);
            }
            let l = Lines::new(&v);
            let mut want = vec![0];
            let mut i = 0;
            while i < v.len() {
                if v[i] == b'\n' {
                    want.push(i + 1);
                } else if v[i] == b'\r' {
                    if v.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                    want.push(i + 1);
                }
                i += 1;
            }
            assert_eq!(l.starts, want, "{v:?}");
        }
        for x in 0..=255u8 {
            for pos in 0..8 {
                let mut w = [b'z'; 8];
                w[pos] = x;
                let word = u64::from_le_bytes(w);
                assert_eq!(has_byte(word, b'\n'), x == b'\n', "{x} at {pos}");
                assert_eq!(has_byte(word, b'\r'), x == b'\r', "{x} at {pos}");
            }
        }
    }

    #[test]
    fn empty_text() {
        let l = Lines::new(b"");
        assert_eq!(l.count(), 1);
        assert_eq!((l.start(0), l.end(0)), (0, 0));
    }

    #[test]
    fn unicode_separators_are_not_line_breaks() {
        let s = "a\u{2028}b\u{2029}c\n".as_bytes();
        let l = Lines::new(s);
        assert_eq!(l.count(), 2);
    }
}
