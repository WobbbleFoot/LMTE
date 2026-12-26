//! Content-based forcing (design doc: "Large and hostile input", "View state").
//!
//! The view tracks the buffer's size in bytes and how many lines are longer
//! than each limit. Lines are counted the way GtkTextBuffer counts them: a line
//! ends at `\n`, `\r\n`, a lone `\r` or U+2029. A line's length is its number
//! of characters without the line end.

use crate::ForceReason;
use std::time::Duration;

const MIB: usize = 1024 * 1024;

/// Over this many bytes: Syntax view.
pub(crate) const SYNTAX_BYTES: usize = 2 * MIB;
/// Over this many bytes: Plain mode.
pub(crate) const PLAIN_BYTES: usize = 8 * MIB;
/// A line longer than this many characters: Syntax view.
pub(crate) const LONG_LINE: usize = 10_000;
/// A line longer than this many characters: Plain mode.
pub(crate) const HUGE_LINE: usize = 100_000;
/// A parse slower than this forces Syntax view until the text is replaced.
pub(crate) const PARSE_BUDGET: Duration = Duration::from_millis(500);

/// Tests: the parse budget in milliseconds. It is wall-clock time, and a
/// debug build's parse of a 300 KB document on a loaded machine passes
/// [`PARSE_BUDGET`]; what the budget does is tested by setting this low.
#[cfg(test)]
pub(crate) static TEST_PARSE_BUDGET_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(60_000);

/// [`PARSE_BUDGET`]; tests run with [`TEST_PARSE_BUDGET_MS`].
pub(crate) fn parse_budget() -> Duration {
    #[cfg(test)]
    return Duration::from_millis(TEST_PARSE_BUDGET_MS.load(std::sync::atomic::Ordering::Relaxed));
    #[cfg(not(test))]
    PARSE_BUDGET
}

/// Size and long-line counts of the buffer text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ContentStats {
    pub bytes: usize,
    /// Lines longer than [`LONG_LINE`] (includes the huge ones).
    pub long: usize,
    /// Lines longer than [`HUGE_LINE`].
    pub huge: usize,
}

impl ContentStats {
    pub fn from_text(text: &str) -> Self {
        let mut c = LineCounter::default();
        c.feed(text);
        c.finish()
    }

    pub fn add_line(&mut self, len: usize) {
        if len > LONG_LINE {
            self.long += 1;
        }
        if len > HUGE_LINE {
            self.huge += 1;
        }
    }

    pub fn remove_line(&mut self, len: usize) {
        if len > LONG_LINE {
            self.long = self.long.saturating_sub(1);
        }
        if len > HUGE_LINE {
            self.huge = self.huge.saturating_sub(1);
        }
    }

    /// The forcing reason that the content alone implies.
    pub fn content_reason(&self) -> Option<ForceReason> {
        if self.huge > 0 || self.bytes > PLAIN_BYTES {
            Some(ForceReason::Huge)
        } else if self.bytes > SYNTAX_BYTES {
            Some(ForceReason::TooLarge)
        } else if self.long > 0 {
            Some(ForceReason::LongLine)
        } else {
            None
        }
    }
}

/// [`ContentStats`] of a text given in pieces (the text mirror's chunks), in
/// one pass: eight bytes at a time while no line end is among them.
#[derive(Debug, Default)]
pub(crate) struct LineCounter {
    stats: ContentStats,
    /// Characters of the current line so far.
    chars: usize,
    /// The last piece ended with `\r`: a `\n` starting the next is part of
    /// the same line end.
    after_cr: bool,
}

const LO: u64 = 0x0101_0101_0101_0101;
const HI: u64 = 0x8080_8080_8080_8080;

fn has_byte(x: u64, b: u8) -> bool {
    let y = x ^ (LO * u64::from(b));
    (y.wrapping_sub(LO) & !y & HI) != 0
}

impl LineCounter {
    pub fn feed(&mut self, text: &str) {
        let b = text.as_bytes();
        self.stats.bytes += b.len();
        let mut i = 0;
        if std::mem::take(&mut self.after_cr) && b.first() == Some(&b'\n') {
            i = 1;
        }
        while i < b.len() {
            while i + 8 <= b.len() {
                let x = u64::from_le_bytes(b[i..i + 8].try_into().expect("eight bytes"));
                if has_byte(x, b'\n') || has_byte(x, b'\r') || has_byte(x, 0xE2) {
                    break;
                }
                // Continuation bytes (10xxxxxx) start no character.
                let cont = ((x >> 7) & !(x >> 6) & LO).count_ones() as usize;
                self.chars += 8 - cont;
                i += 8;
            }
            let Some(&c) = b.get(i) else {
                break;
            };
            match c {
                b'\n' => {
                    self.end_line();
                    i += 1;
                }
                b'\r' => {
                    self.end_line();
                    i += 1;
                    match b.get(i) {
                        Some(b'\n') => i += 1,
                        None => self.after_cr = true,
                        _ => {}
                    }
                }
                0xE2 if b.get(i + 1) == Some(&0x80) && b.get(i + 2) == Some(&0xA9) => {
                    self.end_line();
                    i += 3;
                }
                _ => {
                    if c & 0xC0 != 0x80 {
                        self.chars += 1;
                    }
                    i += 1;
                }
            }
        }
    }

    fn end_line(&mut self) {
        self.stats.add_line(self.chars);
        self.chars = 0;
    }

    pub fn finish(mut self) -> ContentStats {
        self.end_line();
        self.stats
    }
}

/// The reason a tab is forced: content first, then a sticky reason (a slow
/// parse or a parser panic, kept until the text is replaced).
pub(crate) fn reason(stats: &ContentStats, sticky: Option<ForceReason>) -> Option<ForceReason> {
    stats.content_reason().or(sticky)
}

/// The mode shown for a forcing reason and the user's preference.
pub(crate) fn mode_for(reason: Option<ForceReason>, prefer_formatted: bool) -> crate::ViewMode {
    use crate::ViewMode;
    match reason {
        Some(ForceReason::Huge) => ViewMode::Plain,
        Some(_) => ViewMode::Syntax,
        None if prefer_formatted => ViewMode::Formatted,
        None => ViewMode::Syntax,
    }
}

/// Character counts of the lines of `text`, line ends excluded, split the way
/// GtkTextBuffer splits lines (the reference for [`LineCounter`]). An empty
/// text has one empty line; a text ending in a line end has an empty last line.
#[cfg(test)]
pub(crate) fn line_lengths(text: &str) -> impl Iterator<Item = usize> + '_ {
    let b = text.as_bytes();
    let mut i = 0;
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let mut n = 0;
        while i < b.len() {
            let c = b[i];
            match c {
                b'\n' => {
                    i += 1;
                    return Some(n);
                }
                b'\r' => {
                    i += 1;
                    if i < b.len() && b[i] == b'\n' {
                        i += 1;
                    }
                    return Some(n);
                }
                0xE2 if b.get(i + 1) == Some(&0x80) && b.get(i + 2) == Some(&0xA9) => {
                    i += 3;
                    return Some(n);
                }
                _ => {
                    if c & 0xC0 != 0x80 {
                        n += 1;
                    }
                    i += 1;
                }
            }
        }
        done = true;
        Some(n)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ViewMode;

    #[test]
    fn line_lengths_follow_gtk_line_ends() {
        let v: Vec<usize> = line_lengths("ab\ncd\r\nefg\rh\u{2029}ij").collect();
        assert_eq!(v, vec![2, 2, 3, 1, 2]);
        let v: Vec<usize> = line_lengths("").collect();
        assert_eq!(v, vec![0]);
        let v: Vec<usize> = line_lengths("x\n").collect();
        assert_eq!(v, vec![1, 0]);
        // Multi-byte characters count once; U+2028 is not a line end.
        let v: Vec<usize> = line_lengths("é漢\u{2028}z\n🙂").collect();
        assert_eq!(v, vec![4, 1]);
        // `\r\r\n` is a lone CR line end followed by a CRLF one.
        let v: Vec<usize> = line_lengths("a\r\r\nb").collect();
        assert_eq!(v, vec![1, 0, 1]);
    }

    /// The counter, fed in pieces, gives what the per-line reference gives.
    #[test]
    fn the_counter_equals_the_line_reference() {
        let pieces = [
            "a", "é", "漢字", "🙂", "\r", "\n", "\r\n", "\u{2029}", "\u{2028}", "word ",
        ];
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..300 {
            let mut text = String::new();
            for _ in 0..(next() % 400) {
                text.push_str(pieces[(next() as usize) % pieces.len()]);
                if next() % 50 == 0 {
                    let n = LONG_LINE - 20 + (next() as usize) % 40;
                    text.push_str(&"é".repeat(n / 2));
                    text.push_str(&"x".repeat(n - n / 2));
                }
            }
            let mut want = ContentStats {
                bytes: text.len(),
                ..Default::default()
            };
            for len in line_lengths(&text) {
                want.add_line(len);
            }
            // Fed whole and in random pieces cut at character boundaries.
            assert_eq!(ContentStats::from_text(&text), want, "round {round}");
            let mut c = LineCounter::default();
            let mut at = 0;
            while at < text.len() {
                let mut to = (at + 1 + (next() as usize) % 64).min(text.len());
                while !text.is_char_boundary(to) {
                    to += 1;
                }
                c.feed(&text[at..to]);
                at = to;
            }
            assert_eq!(c.finish(), want, "round {round} in pieces");
        }
    }

    #[test]
    fn thresholds_pick_the_right_mode() {
        let short = "# hi\n".repeat(10);
        let s = ContentStats::from_text(&short);
        assert_eq!(s.content_reason(), None);
        assert_eq!(mode_for(reason(&s, None), true), ViewMode::Formatted);
        assert_eq!(mode_for(reason(&s, None), false), ViewMode::Syntax);

        let at_limit = "x".repeat(LONG_LINE);
        assert_eq!(ContentStats::from_text(&at_limit).content_reason(), None);
        let long = "x".repeat(LONG_LINE + 1);
        let s = ContentStats::from_text(&long);
        assert_eq!(s.content_reason(), Some(ForceReason::LongLine));
        assert_eq!(mode_for(reason(&s, None), true), ViewMode::Syntax);

        let huge = format!("a\n{}\nb", "y".repeat(HUGE_LINE + 1));
        let s = ContentStats::from_text(&huge);
        assert_eq!((s.long, s.huge), (1, 1));
        assert_eq!(mode_for(reason(&s, None), true), ViewMode::Plain);

        let big = ContentStats {
            bytes: SYNTAX_BYTES + 1,
            ..Default::default()
        };
        assert_eq!(big.content_reason(), Some(ForceReason::TooLarge));
        let bigger = ContentStats {
            bytes: PLAIN_BYTES + 1,
            ..Default::default()
        };
        assert_eq!(bigger.content_reason(), Some(ForceReason::Huge));
    }

    #[test]
    fn sticky_reasons_rank_below_content() {
        let s = ContentStats::default();
        assert_eq!(
            reason(&s, Some(ForceReason::ParserPanic)),
            Some(ForceReason::ParserPanic)
        );
        let huge = ContentStats {
            huge: 1,
            long: 1,
            ..Default::default()
        };
        assert_eq!(
            reason(&huge, Some(ForceReason::SlowParse)),
            Some(ForceReason::Huge)
        );
        assert_eq!(
            mode_for(Some(ForceReason::SlowParse), true),
            ViewMode::Syntax
        );
    }

    #[test]
    fn add_and_remove_are_inverse() {
        let mut s = ContentStats::default();
        for len in [5, LONG_LINE + 3, HUGE_LINE + 9, 0] {
            s.add_line(len);
        }
        assert_eq!((s.long, s.huge), (2, 1));
        for len in [HUGE_LINE + 9, LONG_LINE + 3] {
            s.remove_line(len);
        }
        assert_eq!((s.long, s.huge), (0, 0));
        s.remove_line(HUGE_LINE + 1);
        assert_eq!((s.long, s.huge), (0, 0), "never underflows");
    }
}
