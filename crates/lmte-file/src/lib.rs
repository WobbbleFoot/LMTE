//! File loading and saving for LMTE: encoding and line-ending detection,
//! byte-exact round trips, size limits, atomic save with the edge cases the
//! design lists (symlinks, hard links, read-only files and directories, other
//! owners), and the "native local files only" rule.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl Encoding {
    /// Status-bar label, e.g. "UTF-8", "UTF-8 with BOM".
    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Windows1252 => "Windows-1252",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Cr,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::Crlf => "\r\n",
            LineEnding::Cr => "\r",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
            LineEnding::Cr => "CR",
        }
    }
}

/// What the status bar shows and what Enter/paste insert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineEndings {
    /// The ending new lines use: the first one in the file, LF for a file with none.
    pub insert: LineEnding,
    /// More than one kind is present.
    pub mixed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: u64,
    /// Lines as [`line_count`] counts them.
    pub max_lines: usize,
    /// A file with a line longer than this many characters (without its
    /// ending) still opens, but the app warns before a user opens it,
    /// because editing such a line is slow ([`LoadedFile::long_line`]).
    pub warn_line_chars: usize,
}

/// The default [`Limits::warn_line_chars`]: from about this length a
/// keystroke in the line takes over 16 ms to paint (T480, release, Syntax
/// view: 12,000 characters 9 ms, 20,000 15-19 ms, 30,000 21-28 ms,
/// 50,000 36 ms; GTK lays out and draws the whole line again on every
/// keystroke). Opening stays under 1 s up to about 700,000 characters.
pub const WARN_LINE_CHARS: usize = 20_000;

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_lines: 1_000_000,
            warn_line_chars: WARN_LINE_CHARS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadOnlyReason {
    /// NUL bytes: GtkTextBuffer cannot hold them.
    NulBytes,
    /// Bytes that do not survive an exact decode/encode round trip.
    NotRoundTrip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedFile {
    /// Decoded text, BOM removed, line endings untouched.
    pub text: String,
    pub encoding: Encoding,
    pub line_endings: LineEndings,
    /// Set when the file opened read-only after a lossy decode.
    pub read_only: Option<ReadOnlyReason>,
    /// The path as given (symlinks not resolved, so the tab shows the link name).
    pub path: PathBuf,
    /// Characters in the longest line, without its ending, with lines split
    /// as [`line_count`] splits them ([`longest_line`]). Found while the
    /// file is decoded.
    pub longest_line: usize,
}

impl LoadedFile {
    /// The longest line's length when it is over `limits.warn_line_chars`:
    /// the app asks before a user opens such a file.
    pub fn long_line(&self, limits: &Limits) -> Option<usize> {
        (self.longest_line > limits.warn_line_chars).then_some(self.longest_line)
    }
}

#[derive(Debug)]
pub enum LoadError {
    TooLarge {
        bytes: u64,
        limit: u64,
    },
    TooManyLines {
        limit: usize,
    },
    /// Not a regular file (directory, FIFO, device, socket).
    NotRegular,
    Io(io::Error),
}

const MIB: u64 = 1024 * 1024;

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // The size rounds up so a file just over the limit never reads as equal to it.
            LoadError::TooLarge { bytes, limit } => write!(
                f,
                "This file is {} MB. LMTE opens files up to {} MB.",
                bytes.div_ceil(MIB),
                limit / MIB
            ),
            LoadError::TooManyLines { limit } => write!(
                f,
                "This file has more than {} lines, which LMTE cannot open safely.",
                group_thousands(*limit)
            ),
            LoadError::NotRegular => write!(f, "This is not a regular file."),
            LoadError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoadError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for LoadError {
    fn from(e: io::Error) -> Self {
        LoadError::Io(e)
    }
}

/// 1000000 -> "1,000,000".
fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// `O_NONBLOCK` for `open(2)`. Paths are type-checked before they are opened;
/// this flag covers the race where a checked path is swapped for a FIFO, whose
/// open would otherwise block until the other end appears. It has no effect on
/// reads and writes of regular files. The value is 0o4000 on these
/// architectures (asm-generic); elsewhere the flag is left out.
const O_NONBLOCK: i32 = if cfg!(all(
    target_os = "linux",
    any(
        target_arch = "x86",
        target_arch = "x86_64",
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "riscv32",
        target_arch = "riscv64",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "s390x",
        target_arch = "loongarch64"
    )
)) {
    0o4000
} else {
    0
};

/// Reads and decodes a file. Checks the size before reading, refuses non-regular
/// files without opening them for reading (a FIFO would block), and counts lines
/// while decoding.
pub fn load(path: &Path, limits: &Limits) -> Result<LoadedFile, LoadError> {
    // `metadata` follows symlinks, so a link to a FIFO or device is refused too.
    check_loadable(&fs::metadata(path)?, limits)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    // The path may have changed since the check; check what was actually opened.
    let meta = file.metadata()?;
    check_loadable(&meta, limits)?;

    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    // Never read more than one byte past the limit, even if the file is growing.
    file.take(limits.max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let read = bytes.len() as u64;
    if read > limits.max_bytes {
        return Err(LoadError::TooLarge {
            bytes: read.max(meta.len()),
            limit: limits.max_bytes,
        });
    }

    let (decoded, encoding, read_only) = decode_bytes(&bytes, limits)?;
    drop(bytes);
    Ok(LoadedFile {
        line_endings: line_endings(&decoded.text),
        text: decoded.text,
        encoding,
        read_only,
        path: path.to_path_buf(),
        longest_line: decoded.longest,
    })
}

fn check_loadable(meta: &fs::Metadata, limits: &Limits) -> Result<(), LoadError> {
    if !meta.is_file() {
        return Err(LoadError::NotRegular);
    }
    if meta.len() > limits.max_bytes {
        return Err(LoadError::TooLarge {
            bytes: meta.len(),
            limit: limits.max_bytes,
        });
    }
    Ok(())
}

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const UTF16_LE_BOM: &[u8] = &[0xFF, 0xFE];
const UTF16_BE_BOM: &[u8] = &[0xFE, 0xFF];
const REPLACEMENT: char = '\u{FFFD}';

/// Marks the five byte values Windows-1252 leaves undefined.
const UNDEFINED: char = REPLACEMENT;

/// Windows-1252 bytes 0x80..=0xFF. 0x81, 0x8D, 0x8F, 0x90 and 0x9D are
/// undefined; they decode to U+FFFD and make the file read-only. 0xA0..=0xFF
/// equal Latin-1 (U+00A0..=U+00FF).
#[rustfmt::skip]
const WINDOWS_1252_HIGH: [char; 128] = [
    // 0x80
    '\u{20AC}', UNDEFINED, '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    // 0x88
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', UNDEFINED, '\u{017D}', UNDEFINED,
    // 0x90
    UNDEFINED, '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    // 0x98
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', UNDEFINED, '\u{017E}', '\u{0178}',
    // 0xA0
    '\u{00A0}', '\u{00A1}', '\u{00A2}', '\u{00A3}', '\u{00A4}', '\u{00A5}', '\u{00A6}', '\u{00A7}',
    // 0xA8
    '\u{00A8}', '\u{00A9}', '\u{00AA}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{00AF}',
    // 0xB0
    '\u{00B0}', '\u{00B1}', '\u{00B2}', '\u{00B3}', '\u{00B4}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    // 0xB8
    '\u{00B8}', '\u{00B9}', '\u{00BA}', '\u{00BB}', '\u{00BC}', '\u{00BD}', '\u{00BE}', '\u{00BF}',
    // 0xC0
    '\u{00C0}', '\u{00C1}', '\u{00C2}', '\u{00C3}', '\u{00C4}', '\u{00C5}', '\u{00C6}', '\u{00C7}',
    // 0xC8
    '\u{00C8}', '\u{00C9}', '\u{00CA}', '\u{00CB}', '\u{00CC}', '\u{00CD}', '\u{00CE}', '\u{00CF}',
    // 0xD0
    '\u{00D0}', '\u{00D1}', '\u{00D2}', '\u{00D3}', '\u{00D4}', '\u{00D5}', '\u{00D6}', '\u{00D7}',
    // 0xD8
    '\u{00D8}', '\u{00D9}', '\u{00DA}', '\u{00DB}', '\u{00DC}', '\u{00DD}', '\u{00DE}', '\u{00DF}',
    // 0xE0
    '\u{00E0}', '\u{00E1}', '\u{00E2}', '\u{00E3}', '\u{00E4}', '\u{00E5}', '\u{00E6}', '\u{00E7}',
    // 0xE8
    '\u{00E8}', '\u{00E9}', '\u{00EA}', '\u{00EB}', '\u{00EC}', '\u{00ED}', '\u{00EE}', '\u{00EF}',
    // 0xF0
    '\u{00F0}', '\u{00F1}', '\u{00F2}', '\u{00F3}', '\u{00F4}', '\u{00F5}', '\u{00F6}', '\u{00F7}',
    // 0xF8
    '\u{00F8}', '\u{00F9}', '\u{00FA}', '\u{00FB}', '\u{00FC}', '\u{00FD}', '\u{00FE}', '\u{00FF}',
];

fn windows_1252_char(b: u8) -> char {
    if b < 0x80 {
        char::from(b)
    } else {
        WINDOWS_1252_HIGH[usize::from(b - 0x80)]
    }
}

fn windows_1252_byte(c: char) -> Option<u8> {
    match u32::from(c) {
        cp @ 0..=0x7F => Some(cp as u8),
        // The table is Latin-1 here (a unit test checks it).
        cp @ 0xA0..=0xFF => Some(cp as u8),
        _ if c == UNDEFINED => None,
        _ => WINDOWS_1252_HIGH[..0x20]
            .iter()
            .position(|&t| t == c)
            .map(|i| 0x80 + i as u8),
    }
}

/// Decoded text plus what the decode found.
struct Decoded {
    text: String,
    /// NUL characters were present (and replaced by U+FFFD).
    nul: bool,
    /// Some input could not be decoded and was replaced by U+FFFD.
    lossy: bool,
    /// Characters in the longest line ([`longest_line`]).
    longest: usize,
}

/// Decodes bytes already in memory (used by `load` and by tests).
///
/// A UTF-8 BOM gives `Utf8Bom`, a UTF-16 BOM `Utf16Le` or `Utf16Be`, valid
/// UTF-8 `Utf8`, anything else `Windows1252`. NUL characters are replaced by
/// U+FFFD and make the file read-only (`NulBytes`, which wins over
/// `NotRoundTrip`). Undecodable input (invalid UTF-8 after a UTF-8 BOM, unpaired
/// surrogates or an odd byte count in UTF-16, undefined Windows-1252 bytes)
/// becomes U+FFFD and makes it `NotRoundTrip`. Otherwise the text is editable,
/// and that is only claimed after checking that
/// `encode(text, encoding) == bytes`. Lines are counted as the text is decoded
/// and decoding stops as soon as the count passes `limits.max_lines`.
pub fn decode(
    bytes: &[u8],
    limits: &Limits,
) -> Result<(String, Encoding, Option<ReadOnlyReason>), LoadError> {
    decode_bytes(bytes, limits).map(|(d, encoding, read_only)| (d.text, encoding, read_only))
}

/// [`decode`], keeping what the decode found.
fn decode_bytes(
    bytes: &[u8],
    limits: &Limits,
) -> Result<(Decoded, Encoding, Option<ReadOnlyReason>), LoadError> {
    let size = bytes.len() as u64;
    if size > limits.max_bytes {
        return Err(LoadError::TooLarge {
            bytes: size,
            limit: limits.max_bytes,
        });
    }
    let max_lines = limits.max_lines;
    let (encoding, decoded) = if let Some(body) = bytes.strip_prefix(UTF8_BOM) {
        let decoded = match std::str::from_utf8(body) {
            Ok(s) => decode_str(s, false, max_lines)?,
            Err(_) => decode_str(&String::from_utf8_lossy(body), true, max_lines)?,
        };
        (Encoding::Utf8Bom, decoded)
    } else if let Some(body) = bytes.strip_prefix(UTF16_LE_BOM) {
        (
            Encoding::Utf16Le,
            decode_utf16(body, u16::from_le_bytes, max_lines)?,
        )
    } else if let Some(body) = bytes.strip_prefix(UTF16_BE_BOM) {
        (
            Encoding::Utf16Be,
            decode_utf16(body, u16::from_be_bytes, max_lines)?,
        )
    } else if let Ok(s) = std::str::from_utf8(bytes) {
        (Encoding::Utf8, decode_str(s, false, max_lines)?)
    } else {
        (
            Encoding::Windows1252,
            decode_windows_1252(bytes, max_lines)?,
        )
    };

    let read_only = if decoded.nul {
        Some(ReadOnlyReason::NulBytes)
    } else if decoded.lossy || !round_trips(&decoded.text, encoding, bytes) {
        Some(ReadOnlyReason::NotRoundTrip)
    } else {
        None
    };
    Ok((decoded, encoding, read_only))
}

fn decode_str(s: &str, lossy: bool, max_lines: usize) -> Result<Decoded, LoadError> {
    // Count before copying, so a refused file never allocates its text.
    // A NUL becomes U+FFFD: one character either way.
    let scan = scan_lines(s, max_lines)?;
    let nul = s.contains('\0');
    let text = if nul {
        s.replace('\0', "\u{FFFD}")
    } else {
        s.to_owned()
    };
    Ok(Decoded {
        text,
        nul,
        lossy,
        longest: scan.longest,
    })
}

fn decode_utf16(
    body: &[u8],
    unit: fn([u8; 2]) -> u16,
    max_lines: usize,
) -> Result<Decoded, LoadError> {
    let mut text = String::with_capacity(body.len());
    let mut lines = LineCounter::new(max_lines);
    let (mut nul, mut lossy) = (false, false);
    let (pairs, odd_byte) = body.as_chunks::<2>();
    for c in char::decode_utf16(pairs.iter().map(|&p| unit(p))) {
        let c = match c {
            Ok('\0') => {
                nul = true;
                REPLACEMENT
            }
            Ok(c) => c,
            Err(_) => {
                lossy = true;
                REPLACEMENT
            }
        };
        lines.push(c)?;
        text.push(c);
    }
    if !odd_byte.is_empty() {
        lossy = true;
        lines.push(REPLACEMENT)?;
        text.push(REPLACEMENT);
    }
    let longest = lines.finish()?.longest;
    Ok(Decoded {
        text,
        nul,
        lossy,
        longest,
    })
}

fn decode_windows_1252(bytes: &[u8], max_lines: usize) -> Result<Decoded, LoadError> {
    let mut text = String::with_capacity(bytes.len() + bytes.len() / 2);
    let mut lines = LineCounter::new(max_lines);
    let (mut nul, mut lossy) = (false, false);
    for &b in bytes {
        let c = match windows_1252_char(b) {
            '\0' => {
                nul = true;
                REPLACEMENT
            }
            UNDEFINED => {
                lossy = true;
                REPLACEMENT
            }
            c => c,
        };
        lines.push(c)?;
        text.push(c);
    }
    let longest = lines.finish()?.longest;
    Ok(Decoded {
        text,
        nul,
        lossy,
        longest,
    })
}

/// `encode(text, encoding) == bytes`, without copying for the UTF-8 encodings
/// (whose encoding is the text's own bytes).
fn round_trips(text: &str, encoding: Encoding, bytes: &[u8]) -> bool {
    match encoding {
        Encoding::Utf8 => text.as_bytes() == bytes,
        Encoding::Utf8Bom => bytes.strip_prefix(UTF8_BOM) == Some(text.as_bytes()),
        _ => encode(text, encoding).is_ok_and(|encoded| encoded == bytes),
    }
}

fn too_many_lines(limit: usize) -> LoadError {
    LoadError::TooManyLines { limit }
}

/// Number of lines in `text`, counted the way GtkTextBuffer splits lines:
/// at LF, CRLF (one ending), a lone CR and U+2029. A final line without an
/// ending counts; the empty line after a final ending does not. So "" has 0
/// lines, "a" and "a\n" have 1, "a\nb" and "\n\n" have 2. This is the count
/// [`Limits::max_lines`] bounds, exposed so a paste can be checked the same way.
pub fn line_count(text: &str) -> usize {
    match count_lines(text, usize::MAX) {
        Ok(n) => n,
        Err(_) => usize::MAX,
    }
}

/// Characters in the longest line of `text`, without its ending, with lines
/// split as [`line_count`] splits them. One pass over the bytes; characters
/// are counted only in lines with more bytes than the longest so far.
pub fn longest_line(text: &str) -> usize {
    scan_lines(text, usize::MAX).map_or(0, |s| s.longest)
}

/// [`line_count`] that stops as soon as the count passes `limit`.
fn count_lines(s: &str, limit: usize) -> Result<usize, LoadError> {
    scan_lines(s, limit).map(|scan| scan.lines)
}

/// What one pass over the text found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineScan {
    lines: usize,
    /// Characters in the longest line, without its ending.
    longest: usize,
}

/// `longest`, or the number of characters in `line` when that is more.
/// A line never has more characters than bytes, so a line with no more
/// bytes than `longest` is not counted. (`chars().count()` counts a word at
/// a time: 0.7 ms more than the line scan alone on a 5 MB line, against
/// 3.5 ms for a byte-by-byte count.)
fn longer(line: &str, longest: usize) -> usize {
    if line.len() <= longest {
        return longest;
    }
    line.chars().count().max(longest)
}

/// Lines and the longest line, stopping as soon as the count passes `limit`.
fn scan_lines(s: &str, limit: usize) -> Result<LineScan, LoadError> {
    let b = s.as_bytes();
    let mut lines = 0usize;
    let mut longest = 0usize;
    // Start of the current (not yet ended) line.
    let mut line_start = 0usize;
    let mut i = 0usize;
    // 0xE2 is the first byte of U+2029 (E2 80 A9); LF and CR never occur
    // inside a multi-byte UTF-8 sequence.
    while let Some(off) = b[i..]
        .iter()
        .position(|&x| matches!(x, b'\n' | b'\r' | 0xE2))
    {
        let at = i + off;
        let end = match b[at] {
            b'\r' if b.get(at + 1) == Some(&b'\n') => at + 2,
            b'\n' | b'\r' => at + 1,
            _ if b[at + 1..].starts_with(&[0x80, 0xA9]) => at + 3,
            _ => {
                i = at + 1;
                continue;
            }
        };
        lines += 1;
        if lines > limit {
            return Err(too_many_lines(limit));
        }
        // Line ends are ASCII or U+2029, so both ends are character boundaries.
        longest = longer(&s[line_start..at], longest);
        i = end;
        line_start = end;
    }
    let total = lines + usize::from(line_start < b.len());
    if total > limit {
        return Err(too_many_lines(limit));
    }
    longest = longer(&s[line_start..], longest);
    Ok(LineScan {
        lines: total,
        longest,
    })
}

/// [`count_lines`] for text produced one character at a time.
struct LineCounter {
    limit: usize,
    lines: usize,
    /// The current line has content.
    open: bool,
    /// The previous character was CR.
    after_cr: bool,
    /// Characters in the current line so far.
    len: usize,
    /// Characters in the longest line ended so far.
    longest: usize,
}

impl LineCounter {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            lines: 0,
            open: false,
            after_cr: false,
            len: 0,
            longest: 0,
        }
    }

    fn push(&mut self, c: char) -> Result<(), LoadError> {
        let after_cr = std::mem::replace(&mut self.after_cr, c == '\r');
        match c {
            // The LF of a CRLF: the line was counted at its CR.
            '\n' if after_cr => {}
            '\n' | '\r' | '\u{2029}' => {
                self.open = false;
                self.longest = self.longest.max(std::mem::take(&mut self.len));
                self.lines += 1;
                if self.lines > self.limit {
                    return Err(too_many_lines(self.limit));
                }
            }
            _ => {
                self.open = true;
                self.len += 1;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<LineScan, LoadError> {
        let total = self.lines + usize::from(self.open);
        if total > self.limit {
            return Err(too_many_lines(self.limit));
        }
        Ok(LineScan {
            lines: total,
            longest: self.longest.max(self.len),
        })
    }
}

/// Encodes text for saving (BOM re-added for the BOM encodings).
pub fn encode(text: &str, encoding: Encoding) -> Result<Vec<u8>, EncodeError> {
    Ok(match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [UTF8_BOM, text.as_bytes()].concat(),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let big_endian = encoding == Encoding::Utf16Be;
            let mut out = Vec::with_capacity(2 + 2 * text.len());
            out.extend_from_slice(if big_endian {
                UTF16_BE_BOM
            } else {
                UTF16_LE_BOM
            });
            for unit in text.encode_utf16() {
                out.extend_from_slice(&if big_endian {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                });
            }
            out
        }
        Encoding::Windows1252 => {
            let mut out = Vec::with_capacity(text.len());
            for (at_char, c) in text.chars().enumerate() {
                out.push(windows_1252_byte(c).ok_or(EncodeError { at_char })?);
            }
            out
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeError {
    /// Character offset of the first character the encoding cannot represent.
    pub at_char: usize,
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Character {} cannot be saved in this encoding.",
            self.at_char + 1
        )
    }
}

impl std::error::Error for EncodeError {}

/// Line-ending summary of `text`.
pub fn line_endings(text: &str) -> LineEndings {
    let b = text.as_bytes();
    let Some(at) = b.iter().position(|&x| x == b'\n' || x == b'\r') else {
        return LineEndings {
            insert: LineEnding::Lf,
            mixed: false,
        };
    };
    let rest = &b[at..];
    let (insert, mixed) = match rest {
        [b'\n', ..] => (LineEnding::Lf, rest.contains(&b'\r')),
        [b'\r', b'\n', ..] => (LineEnding::Crlf, !all_crlf(rest)),
        _ => (LineEnding::Cr, rest.contains(&b'\n')),
    };
    LineEndings { insert, mixed }
}

/// Every CR in `b` is followed by LF and every LF preceded by CR.
fn all_crlf(b: &[u8]) -> bool {
    let mut i = 0;
    while let Some(off) = b[i..].iter().position(|&x| x == b'\n' || x == b'\r') {
        let at = i + off;
        // The LF of each CRLF is skipped below, so any LF found here is bare.
        if b[at] == b'\n' || b.get(at + 1) != Some(&b'\n') {
            return false;
        }
        i = at + 2;
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InPlaceReason {
    HardLinked,
    DirectoryNotWritable,
    OwnedByOtherUser,
    /// A new file cannot be given the file's group: we are not in it, or it has
    /// no id in this sandbox.
    GroupNotKept,
    /// The file has a POSIX access control list a new file would not get, or
    /// the folder would give a new file one that this file does not have.
    AccessListNotKept,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavePlan {
    /// New file or a normal file: temp file + fsync + rename + dir fsync.
    Atomic,
    /// Ask "Save in place (not atomic)" or Cancel.
    NeedsInPlaceConfirm(InPlaceReason),
    /// The target itself is not writable (for a new file: no file can be
    /// created in its folder): say so and offer Save As.
    ReadOnly,
}

/// What [`plan_save`] learns about a save target. [`decide_save`] turns it
/// into a plan; tests build it by hand (for example for a file owned by
/// another user, which a normal user cannot create).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveFacts {
    /// The existing target, or `None` for a new file.
    pub file: Option<FileFacts>,
    /// A file can be created in the target's directory (found by creating
    /// and removing one).
    pub dir_writable: bool,
    /// The owner a file we create in that directory gets: our uid as that
    /// filesystem reports it.
    pub our_uid: u32,
}

/// The existing target of a save (symlinks resolved).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileFacts {
    /// It opened for writing without truncation.
    pub writable: bool,
    /// Hard-link count (`st_nlink`).
    pub nlinks: u64,
    /// Owner uid.
    pub uid: u32,
    /// A file we create in its directory could be given that owner (true
    /// for root), so a replacement keeps the owner.
    pub can_chown: bool,
    /// A file we create in its directory could be given its group.
    pub can_chgrp: bool,
    /// A file we create in its directory and give its mode would have the
    /// same access control list (usually none).
    pub same_acl: bool,
}

/// The save decision over recorded facts. In order: a target that is not
/// writable is `ReadOnly`; more than one hard link, an unwritable directory,
/// or an owner, group or access list the replacement could not keep each need an in-place
/// confirmation; everything else is `Atomic`. A new file is `Atomic` when its
/// directory is writable and `ReadOnly` when it is not.
pub fn decide_save(facts: &SaveFacts) -> SavePlan {
    let Some(file) = facts.file else {
        return if facts.dir_writable {
            SavePlan::Atomic
        } else {
            SavePlan::ReadOnly
        };
    };
    if !file.writable {
        SavePlan::ReadOnly
    } else if file.nlinks > 1 {
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::HardLinked)
    } else if !facts.dir_writable {
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::DirectoryNotWritable)
    } else if file.uid != facts.our_uid && !file.can_chown {
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::OwnedByOtherUser)
    } else if !file.can_chgrp {
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::GroupNotKept)
    } else if !file.same_acl {
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::AccessListNotKept)
    } else {
        SavePlan::Atomic
    }
}

/// Decides how `path` can be saved. Follows symlinks to the real target,
/// except a link that another user made in a sticky, world-writable folder
/// such as /tmp (the kernel's `fs.protected_symlinks` rule, applied to every
/// link in the path): that is an error (`PermissionDenied`).
///
/// Opens an existing target for writing (no truncation) and creates and
/// removes a hidden probe file in the target's directory. A target that is
/// not a regular file is an error (`InvalidInput`); so is a missing parent
/// directory (`NotFound`).
pub fn plan_save(path: &Path) -> io::Result<SavePlan> {
    Ok(decide_save(&save_facts(path)?))
}

fn save_facts(path: &Path) -> io::Result<SaveFacts> {
    let target = resolve_target(path)?;
    let existing = match &target.file {
        Some(meta) if meta.is_file() => Some(meta),
        Some(_) => return Err(not_regular()),
        None => None,
    };
    let probe = probe_dir(
        target.dir_path(),
        existing.map(|m| (m, target.path.as_path())),
    )?;
    let our_uid = match probe {
        Some(p) => p.uid,
        None => process_uid()?,
    };
    let file = match existing {
        None => None,
        Some(meta) => Some(FileFacts {
            writable: opens_for_writing(&target.path, meta)?,
            nlinks: meta.nlink(),
            uid: meta.uid(),
            can_chown: probe.is_some_and(|p| p.can_chown),
            can_chgrp: probe.is_some_and(|p| p.can_chgrp),
            same_acl: probe.is_some_and(|p| p.same_acl),
        }),
    };
    Ok(SaveFacts {
        file,
        dir_writable: probe.is_some(),
        our_uid,
    })
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "This is not a regular file.")
}

/// Errors that mean "you may not write here".
fn denies_write(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    )
}

/// Whether the resolved file `path` (whose `lstat` is `meta`) opens for
/// writing. Nothing is truncated or written. If the path no longer names that
/// file (it was replaced, for example by a link, after it was resolved), this
/// is an error rather than an answer about some other file.
fn opens_for_writing(path: &Path, meta: &fs::Metadata) -> io::Result<bool> {
    match OpenOptions::new()
        .write(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
    {
        Ok(f) if same_inode(&f.metadata()?, meta) => Ok(true),
        Ok(_) => Err(changed()),
        Err(e) if denies_write(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Same device, inode number and file type. The type matters: ext4 hands a
/// freed inode number to the next file created, so a file removed and
/// replaced by a symlink can show the old number.
fn same_inode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino() && a.file_type() == b.file_type()
}

fn changed() -> io::Error {
    io::Error::other("The file changed on disk while it was being saved. Save again.")
}

#[derive(Clone, Copy)]
struct Probe {
    uid: u32,
    can_chown: bool,
    can_chgrp: bool,
    same_acl: bool,
}

/// Creates and removes a file in `dir` to learn whether files can be created
/// there, which owner they get, and whether one can be given the owner, group
/// and access list of the file `like`. `Ok(None)`: the directory is not
/// writable.
fn probe_dir(dir: &Path, like: Option<(&fs::Metadata, &Path)>) -> io::Result<Option<Probe>> {
    use std::os::unix::fs::fchown;
    let probe = match TempFile::create(dir, 0o600) {
        Ok(t) => t,
        Err(e) if denies_write(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let new = probe.file.metadata()?;
    let mut found = Probe {
        uid: new.uid(),
        can_chown: true,
        can_chgrp: true,
        same_acl: true,
    };
    if let Some((meta, path)) = like {
        found.can_chgrp =
            meta.gid() == new.gid() || fchown(&probe.file, None, Some(meta.gid())).is_ok();
        // The group bits of the mode are part of the access list (its mask).
        let mode = fs::Permissions::from_mode(meta.mode() & 0o777);
        let _ = probe.file.set_permissions(mode);
        found.same_acl = access_acl(path) == access_acl(&probe.path);
        found.can_chown =
            meta.uid() == new.uid() || fchown(&probe.file, Some(meta.uid()), None).is_ok();
    }
    Ok(Some(found))
}

/// The POSIX access control list of the file at `path`, in GIO's spelling, or
/// `None` when it has only a mode.
fn access_acl(path: &Path) -> Option<String> {
    use gio::prelude::*;
    const ACL: &str = "xattr-sys::system.posix_acl_access";
    // Not `Vfs::local()`: gvfs drops a reference to that object it does not own
    // when its daemon is missing, and the next use of it crashes.
    let info = gio::File::for_path(path)
        .query_info(
            ACL,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok()?;
    info.attribute_as_string(ACL).map(Into::into)
}

/// The id (`"uid"` or `"gid"`) shown for owners that are not mapped into this
/// user namespace; 65534 unless the system was configured otherwise.
fn overflow_id(kind: &str) -> u32 {
    fs::read_to_string(format!("/proc/sys/kernel/overflow{kind}"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(65534)
}

/// Our uid, learned from a file created in the temp directory (std has no
/// getuid). Falls back to the owner of /proc/self.
fn process_uid() -> io::Result<u32> {
    static UID: OnceLock<u32> = OnceLock::new();
    if let Some(uid) = UID.get() {
        return Ok(*uid);
    }
    let uid = match TempFile::create(&std::env::temp_dir(), 0o600) {
        Ok(probe) => probe.file.metadata()?.uid(),
        Err(_) => fs::metadata("/proc/self")?.uid(),
    };
    Ok(*UID.get_or_init(|| uid))
}

/// A save target with every symlink resolved.
#[derive(Debug)]
struct Target {
    /// The real path: absolute, and no component of it is a symlink.
    path: PathBuf,
    /// `lstat` of `path` when something exists there (never a symlink).
    file: Option<fs::Metadata>,
    /// `lstat` of the directory that holds it.
    dir: fs::Metadata,
}

impl Target {
    fn dir_path(&self) -> &Path {
        parent_dir(&self.path)
    }

    /// Checks, just before the rename, that the directory and the entry in it
    /// are still the ones resolved, so a folder or file swapped in meanwhile
    /// never receives the text.
    fn check_unchanged(&self) -> io::Result<()> {
        let dir = fs::symlink_metadata(self.dir_path())?;
        let entry = match fs::symlink_metadata(&self.path) {
            Ok(m) => Some(m),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let same_entry = match (&self.file, &entry) {
            (Some(was), Some(now)) => same_inode(was, now),
            (None, None) => true,
            _ => false,
        };
        if same_inode(&dir, &self.dir) && same_entry {
            Ok(())
        } else {
            Err(changed())
        }
    }
}

/// What the kernel's `fs.protected_symlinks` rule looks at for one symlink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LinkFacts {
    /// Owner of the link itself (`lstat`).
    link_uid: u32,
    /// Owner of the directory that holds the link.
    dir_uid: u32,
    /// Mode of that directory.
    dir_mode: u32,
    /// The uid following the link.
    our_uid: u32,
    /// What the kernel reports for an owner that has no uid in this user
    /// namespace ([`overflow_id`]).
    overflow_uid: u32,
}

const S_ISVTX: u32 = 0o1000;
const S_IWOTH: u32 = 0o0002;

/// The kernel's `may_follow_link` (fs/namei.c, `fs.protected_symlinks = 1`):
/// a link in a sticky, world-writable directory (such as /tmp) is followed only
/// by the link's owner, or when the directory's owner also owns the link. Inside
/// a user namespace (Flatpak, rootless containers) root and every other user
/// show the same overflow uid, so two of those do not count as the same owner.
fn may_follow_link(f: &LinkFacts) -> bool {
    f.link_uid == f.our_uid
        || f.dir_mode & (S_ISVTX | S_IWOTH) != (S_ISVTX | S_IWOTH)
        || (f.dir_uid == f.link_uid && f.link_uid != f.overflow_uid)
}

/// Why a save was refused: its path goes through `link`, a link another
/// user made in a shared sticky folder ([`may_follow_link`]). Carried inside
/// the `PermissionDenied` error of [`plan_save`] and [`save`]; see
/// [`is_refused_link`].
#[derive(Debug)]
pub struct RefusedLink {
    pub link: PathBuf,
}

impl std::fmt::Display for RefusedLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The path goes through “{}”, a link another user made in a shared folder. \
             LMTE does not follow such links. Choose another name or folder.",
            self.link.display()
        )
    }
}

impl std::error::Error for RefusedLink {}

fn refused_link(link: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        RefusedLink {
            link: link.to_path_buf(),
        },
    )
}

/// Whether a [`plan_save`] or [`save`] error is the refusal of a link another
/// user made in a shared sticky folder: saving under another name or in
/// another folder is the way out (the app offers Save As).
pub fn is_refused_link(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<RefusedLink>())
}

/// Linux gives up after 40 links in one lookup (ELOOP); so do we.
const MAX_LINKS: u32 = 40;

/// One step of a path walk.
enum Step {
    Root,
    Parent,
    Name(OsString),
}

/// Pushes the steps of `p` so that popping yields them in order.
fn push_steps(todo: &mut Vec<Step>, p: &Path) {
    let start = todo.len();
    for c in p.components() {
        todo.push(match c {
            Component::RootDir => Step::Root,
            Component::ParentDir => Step::Parent,
            Component::Normal(n) => Step::Name(n.to_os_string()),
            Component::CurDir | Component::Prefix(_) => continue,
        });
    }
    todo[start..].reverse();
}

/// The real file a save writes: every symlink resolved, one component at a
/// time, under the kernel's `fs.protected_symlinks` rule ([`may_follow_link`])
/// whether or not the sysctl is on. Resolving with `realpath` (only
/// `readlink`) would skip that rule, which the kernel applies only when it
/// follows a link itself, and would let another user's link in /tmp redirect a
/// save. The rule is applied to every link, not only the last one, which is
/// stricter than the kernel. A path whose final target does not exist yet (a
/// new file, or a dangling symlink) resolves to that missing name inside its
/// real directory.
fn resolve_target(path: &Path) -> io::Result<Target> {
    resolve_as(path, process_uid()?)
}

/// [`resolve_target`] for the follower `our_uid` (tests pretend to be another user).
fn resolve_as(path: &Path, our_uid: u32) -> io::Result<Target> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The path has no file name.",
        ));
    }
    let mut todo = Vec::new();
    if path.is_relative() {
        push_steps(&mut todo, &std::env::current_dir()?.join(path));
    } else {
        push_steps(&mut todo, path);
    }
    // The resolved directory so far, and its `lstat` when known.
    let mut out = PathBuf::from("/");
    let mut out_meta: Option<fs::Metadata> = None;
    let mut links = 0;
    while let Some(step) = todo.pop() {
        let name = match step {
            Step::Root => {
                out = PathBuf::from("/");
                out_meta = None;
                continue;
            }
            Step::Parent => {
                // `out` has no links, so ".." is its textual parent ("/" stays).
                out.pop();
                out_meta = None;
                continue;
            }
            Step::Name(n) => n,
        };
        let cand = out.join(&name);
        let last = todo.is_empty();
        let meta = match fs::symlink_metadata(&cand) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound && last => {
                let dir = known_or_lstat(out_meta, &out)?;
                return Ok(Target {
                    path: cand,
                    file: None,
                    dir,
                });
            }
            Err(e) => return Err(e),
        };
        if meta.file_type().is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(io::Error::other("Too many levels of symbolic links."));
            }
            let dir = known_or_lstat(out_meta.take(), &out)?;
            let facts = LinkFacts {
                link_uid: meta.uid(),
                dir_uid: dir.uid(),
                dir_mode: dir.mode(),
                our_uid,
                overflow_uid: overflow_id("uid"),
            };
            if !may_follow_link(&facts) {
                return Err(refused_link(&cand));
            }
            out_meta = Some(dir);
            // An absolute body starts with a Root step.
            push_steps(&mut todo, &fs::read_link(&cand)?);
        } else if last {
            let dir = known_or_lstat(out_meta, &out)?;
            return Ok(Target {
                path: cand,
                file: Some(meta),
                dir,
            });
        } else if meta.is_dir() {
            out = cand;
            out_meta = Some(meta);
        } else {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "A folder in the path is not a folder.",
            ));
        }
    }
    // The walk ended on a directory ("/", or a path ending in "..").
    Err(not_regular())
}

fn known_or_lstat(known: Option<fs::Metadata>, dir: &Path) -> io::Result<fs::Metadata> {
    match known {
        Some(m) => Ok(m),
        None => fs::symlink_metadata(dir),
    }
}

fn parent_or_dot(p: &Path) -> &Path {
    match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Directory of a resolved (absolute) target.
fn parent_dir(target: &Path) -> &Path {
    target.parent().unwrap_or(Path::new("/"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveMode {
    Atomic,
    InPlace,
}

/// Writes `bytes` to `path`. Atomic: symlinks resolved as [`plan_save`]
/// resolves them, temp file created exclusively (0600) in the target's
/// directory, write, fsync, original mode, owner and group restored (owner
/// failure ignored; a group or access list that cannot be kept leaves the new
/// file's group with no more rights than everyone has), rename, directory fsync. New files get 0666 minus the
/// umask. InPlace: the resolved file is overwritten and fsynced; when that fails
/// (a full disk), its old contents are put back.
///
/// Both refuse a link another user made in a shared sticky folder
/// (`PermissionDenied`) and a target that is not a regular file
/// (`InvalidInput`). InPlace never creates a file (`NotFound`). When the
/// folder or the file was swapped for another one after it was resolved, the
/// save fails (`Other`) and nothing is renamed or written. On any failure before the rename the
/// temp file is removed. A failed mode change is ignored too: it only happens
/// on filesystems without Unix permissions (vfat, exfat), where the mount
/// options decide the mode, and the file is then left at the private 0600.
pub fn save(path: &Path, bytes: &[u8], mode: SaveMode) -> io::Result<()> {
    match mode {
        SaveMode::Atomic => save_atomic(path, bytes),
        SaveMode::InPlace => save_in_place(path, bytes),
    }
}

fn save_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = resolve_target(path)?;
    let dir = target.dir_path();
    let (mode, owner) = match &target.file {
        Some(meta) if meta.is_file() => (meta.mode() & 0o7777, Some((meta.uid(), meta.gid()))),
        Some(_) => return Err(not_regular()),
        None => (new_file_mode(dir)?, None),
    };
    atomic_write(dir, &target.path, bytes, mode, owner, Some(&target))
}

/// The mode a new file gets in `dir`: 0666 minus the umask (or as the
/// directory's default ACL says), read from a freshly created file.
fn new_file_mode(dir: &Path) -> io::Result<u32> {
    let probe = TempFile::create(dir, 0o666)?;
    Ok(probe.file.metadata()?.mode() & 0o777)
}

fn save_in_place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = resolve_target(path)?;
    let meta = match &target.file {
        Some(m) if m.is_file() => m,
        Some(_) => return Err(not_regular()),
        None => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "The file no longer exists.",
            ));
        }
    };
    let open = |read| {
        OpenOptions::new()
            .read(read)
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(&target.path)
    };
    // A file we may write but not read is saved without a way back.
    let (file, readable) = match open(true) {
        Err(e) if denies_write(&e) => (open(false)?, false),
        file => (file?, true),
    };
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(not_regular());
    }
    // The path was swapped (for example for a link) after it was resolved:
    // write nothing to whatever it names now.
    if !same_inode(&opened, meta) {
        return Err(changed());
    }
    overwrite(&file, opened.len(), readable, bytes)
}

/// The file operations [`overwrite`] uses (tests make them fail).
trait Disk {
    fn read_exact_at(&self, buf: &mut [u8], at: u64) -> io::Result<()>;
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()>;
    fn set_len(&self, len: u64) -> io::Result<()>;
    fn sync(&self) -> io::Result<()>;
}

impl Disk for File {
    fn read_exact_at(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
        FileExt::read_exact_at(self, buf, at)
    }
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        FileExt::write_all_at(self, bytes, at)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        File::set_len(self, len)
    }
    fn sync(&self) -> io::Result<()> {
        self.sync_all()
    }
}

/// Replaces the `old_len` bytes of `disk` by `bytes`. What the file grows by
/// is written first, behind the old bytes, so a full disk is found before any
/// of them changes; what it shrinks by is cut off last. When a step fails, the
/// old contents are put back (with `readable`; otherwise only the old length).
fn overwrite(disk: &impl Disk, old_len: u64, readable: bool, bytes: &[u8]) -> io::Result<()> {
    let shared = bytes
        .len()
        .min(usize::try_from(old_len).unwrap_or(usize::MAX));
    let (head, tail) = bytes.split_at(shared);
    let mut old = vec![0; if readable { shared } else { 0 }];
    disk.read_exact_at(&mut old, 0)?;
    let mut changed = false;
    let written = (|| {
        if !tail.is_empty() {
            disk.write_all_at(tail, old_len)?;
            disk.sync()?;
        }
        changed = true;
        disk.write_all_at(head, 0)?;
        disk.sync()?;
        disk.set_len(bytes.len() as u64)
    })();
    let Err(e) = written else {
        // The new contents are complete: nothing to put back if this fails.
        return disk.sync();
    };
    let mut back = Ok(());
    if changed {
        back = if readable {
            disk.write_all_at(&old, 0)
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        };
    }
    if back.and(disk.set_len(old_len)).and(disk.sync()).is_ok() {
        return Err(e);
    }
    Err(io::Error::new(
        e.kind(),
        format!("{e}. The old contents could not be put back, so the file on disk may be damaged."),
    ))
}

/// Atomic write of a private file (mode 0600), used for session state and drafts.
///
/// Missing parent directories are created with mode 0700 (existing ones are
/// left alone). Symlinks are not followed: a link at `path` is replaced by the
/// file and its target is untouched.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent_or_dot(path);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    atomic_write(dir, path, bytes, 0o600, None, None)
}

/// Temp file in `dir`, write, owner, mode, fsync, rename over `target`,
/// directory fsync. The temp file is removed on any failure before the rename.
/// With `resolved`, the rename happens only if the directory and the entry at
/// `target` are still the ones resolved ([`Target::check_unchanged`]).
fn atomic_write(
    dir: &Path,
    target: &Path,
    bytes: &[u8],
    mode: u32,
    owner: Option<(u32, u32)>,
    resolved: Option<&Target>,
) -> io::Result<()> {
    let mut tmp = TempFile::create(dir, 0o600)?;
    tmp.file.write_all(bytes)?;
    let mut mode = mode;
    if let Some((uid, gid)) = owner {
        // Failure is expected for another user's file; keep the group if we can.
        if std::os::unix::fs::fchown(&tmp.file, Some(uid), Some(gid)).is_err() {
            let _ = std::os::unix::fs::fchown(&tmp.file, None, Some(gid));
        }
        // [`plan_save`] asks before it comes to this. The group bits were meant
        // for another group, or were the mask of an access list.
        if tmp.file.metadata()?.gid() != gid
            || (access_acl(target).is_some() && access_acl(&tmp.path).is_none())
        {
            mode = other_bits_for_group(mode);
        }
    }
    // After the owner change, which clears set-id bits. See `save` for why a
    // failure is ignored.
    let _ = tmp.file.set_permissions(fs::Permissions::from_mode(mode));
    tmp.file.sync_all()?;
    if let Some(t) = resolved {
        t.check_unchanged()?;
    }
    fs::rename(&tmp.path, target)?;
    // The temp path now names the target: never remove it.
    tmp.keep = true;
    sync_dir(dir)
}

/// `mode` with the group allowed no more than everyone else, and no set-gid bit.
fn other_bits_for_group(mode: u32) -> u32 {
    mode & !0o2070 | (mode & 0o007) << 3 & mode & 0o070
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    match File::open(dir).and_then(|d| d.sync_all()) {
        Ok(()) => Ok(()),
        // The rename has happened. A directory we may not read, or a
        // filesystem that cannot fsync directories, does not undo the save.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// An exclusively created hidden file, removed on drop unless kept.
struct TempFile {
    path: PathBuf,
    file: File,
    keep: bool,
}

impl TempFile {
    fn create(dir: &Path, mode: u32) -> io::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut attempts = 0;
        loop {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let path = dir.join(format!(
                ".lmte-{}-{seq}-{nanos:08x}.tmp",
                std::process::id()
            ));
            // create_new is O_CREAT | O_EXCL: never follows or reuses anything.
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file,
                        keep: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempts < 100 => {
                    attempts += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Extensions LMTE treats as its own documents.
pub fn is_document_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("md" | "markdown" | "txt")
    )
}

/// The local path a `file:` URI names, for URIs that arrive as text (a
/// dropped `text/uri-list`, the command line, a session file). Only native
/// local files are accepted: other schemes (`https:`, `sftp:`, `smb:`), a
/// `file:` URI with a host other than `localhost`, relative or malformed URIs,
/// a `#fragment` or `?query`, and escapes that decode to NUL or `/` all give
/// `None`.
pub fn local_path_from_uri(uri: &str) -> Option<PathBuf> {
    // glib's C-string conversion panics on an interior NUL. glib drops a
    // fragment silently; a file name's own `#` or `?` is always escaped, so a
    // raw one means the URI is not a plain file reference.
    if uri.contains(['\0', '#', '?']) {
        return None;
    }
    let (path, host) = glib::filename_from_uri(uri).ok()?;
    match host.as_deref() {
        None | Some("") => Some(path),
        Some(host) if host.eq_ignore_ascii_case("localhost") => Some(path),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn counter_scan(s: &str, limit: usize) -> Result<LineScan, ()> {
        let mut c = LineCounter::new(limit);
        for ch in s.chars() {
            c.push(ch).map_err(|_| ())?;
        }
        c.finish().map_err(|_| ())
    }

    fn counter_count(s: &str, limit: usize) -> Result<usize, ()> {
        counter_scan(s, limit).map(|scan| scan.lines)
    }

    /// The longest line the slow way: split where GtkTextBuffer splits.
    fn naive_longest(s: &str) -> usize {
        let mut longest = 0;
        let mut len = 0;
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    longest = longest.max(std::mem::take(&mut len));
                }
                '\n' | '\u{2029}' => longest = longest.max(std::mem::take(&mut len)),
                _ => len += 1,
            }
        }
        longest.max(len)
    }

    #[test]
    fn longest_line_counts_characters_like_gtk_lines() {
        for (s, n) in [
            ("", 0),
            ("a", 1),
            ("ab\nc", 2),
            ("a\r\nbcd\r\n", 3),
            ("abc\rd", 3),
            ("\n\n\n", 0),
            ("é😀x", 3),
            ("a\u{2029}bc", 2),
            ("a\u{2028}bc", 4),
            ("\u{2026}\u{2026}\n\u{20AC}", 2),
            ("x\0y", 3),
        ] {
            assert_eq!(longest_line(s), n, "{s:?}");
            assert_eq!(
                counter_scan(s, usize::MAX).map(|c| c.longest),
                Ok(n),
                "{s:?}"
            );
        }
        // A short line of many bytes after a long ASCII line does not win.
        assert_eq!(longest_line("abcdefgh\n😀😀😀"), 8);
        assert_eq!(longest_line("ab\n😀😀😀"), 3);
    }

    #[test]
    fn byte_and_char_line_counters_agree() {
        let alphabet = [
            "a", "\n", "\r", "\r\n", "\u{2029}", "\u{2028}", "\u{2026}", "\u{20AC}", "é", "😀",
            "\0", "\u{0085}", "\u{FFFD}",
        ];
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        for _ in 0..5000 {
            let len = rng.below(24);
            let s: String = (0..len)
                .map(|_| alphabet[rng.below(alphabet.len())])
                .collect();
            let n = count_lines(&s, usize::MAX).unwrap();
            assert_eq!(counter_count(&s, usize::MAX), Ok(n), "{s:?}");
            let longest = naive_longest(&s);
            assert_eq!(longest_line(&s), longest, "{s:?}");
            assert_eq!(
                counter_scan(&s, usize::MAX).map(|c| c.longest),
                Ok(longest),
                "{s:?}"
            );
            // Both refuse at exactly the same limit.
            for limit in 0..=n + 1 {
                assert_eq!(
                    count_lines(&s, limit).is_ok(),
                    limit >= n,
                    "{s:?} limit {limit}"
                );
                assert_eq!(
                    counter_count(&s, limit).is_ok(),
                    limit >= n,
                    "{s:?} limit {limit}"
                );
            }
        }
    }

    #[test]
    fn line_count_examples() {
        for (s, n) in [
            ("", 0),
            ("a", 1),
            ("a\n", 1),
            ("\n", 1),
            ("\n\n", 2),
            ("a\nb", 2),
            ("a\r\nb\r\n", 2),
            ("a\rb\r", 2),
            ("\r\r\n", 2),
            ("\r\n\r", 2),
            ("a\u{2029}b", 2),
            ("a\u{2028}b", 1),
            ("\u{2026}\u{2029}", 1),
            ("\u{20AC}", 1),
        ] {
            assert_eq!(line_count(s), n, "{s:?}");
            assert_eq!(counter_count(s, usize::MAX), Ok(n), "{s:?}");
        }
    }

    #[test]
    fn windows_1252_table_is_latin1_above_a0_and_injective() {
        for b in 0xA0..=0xFFu8 {
            assert_eq!(u32::from(windows_1252_char(b)), u32::from(b));
        }
        let defined: Vec<char> = (0..=0xFFu8)
            .map(windows_1252_char)
            .filter(|&c| c != UNDEFINED)
            .collect();
        assert_eq!(defined.len(), 256 - 5);
        let mut sorted = defined.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), defined.len(), "two bytes map to one char");
        for b in 0..=0xFFu8 {
            let c = windows_1252_char(b);
            if c == UNDEFINED {
                assert!(matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D), "{b:#x}");
                assert_eq!(windows_1252_byte(c), None);
            } else {
                assert_eq!(windows_1252_byte(c), Some(b), "{b:#x}");
            }
        }
    }

    #[test]
    fn group_thousands_formats() {
        assert_eq!(group_thousands(0), "0");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1000), "1,000");
        assert_eq!(group_thousands(1_000_000), "1,000,000");
        assert_eq!(group_thousands(12_345_678), "12,345,678");
    }

    /// A folder under the temp dir, removed (permissions restored first)
    /// when dropped, also when the test panics.
    struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for Scratch {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fn writable(p: &Path) {
                if fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
                    let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o700));
                    if let Ok(entries) = fs::read_dir(p) {
                        for e in entries.flatten() {
                            writable(&e.path());
                        }
                    }
                }
            }
            writable(&self.0);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A test that panics still removes its folder (tests unwind).
    #[test]
    fn scratch_dirs_go_away_when_a_test_panics() {
        let path = std::sync::Arc::new(std::sync::Mutex::new(PathBuf::new()));
        let p = path.clone();
        let result = std::panic::catch_unwind(move || {
            let dir = scratch_dir("panics");
            fs::create_dir(dir.join("sub")).unwrap();
            fs::set_permissions(dir.join("sub"), fs::Permissions::from_mode(0o500)).unwrap();
            *p.lock().unwrap() = dir.to_path_buf();
            panic!("a failing assertion");
        });
        assert!(result.is_err());
        let path = path.lock().unwrap().clone();
        assert!(!path.as_os_str().is_empty());
        assert!(!path.exists(), "{} was left behind", path.display());
    }

    fn scratch_dir(tag: &str) -> Scratch {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lmte-file-unit-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Scratch(dir)
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn atomic_write_removes_temp_file_when_rename_fails() {
        let dir = scratch_dir("rename-fails");
        // Renaming a file over a non-empty directory fails after the temp
        // file was written and synced.
        let target = dir.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), b"x").unwrap();
        let err = atomic_write(&dir, &target, b"data", 0o644, None, None).unwrap_err();
        assert!(matches!(
            err.kind(),
            io::ErrorKind::IsADirectory | io::ErrorKind::DirectoryNotEmpty
        ));
        assert_eq!(entries(&dir), ["target"]);
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"x");
    }

    #[test]
    fn temp_file_is_exclusive_hidden_and_removed_on_drop() {
        let dir = scratch_dir("tempfile");
        let a = TempFile::create(&dir, 0o600).unwrap();
        let b = TempFile::create(&dir, 0o600).unwrap();
        assert_ne!(a.path, b.path);
        assert!(
            a.path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".lmte-")
        );
        assert_eq!(a.file.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(entries(&dir).len(), 2);
        drop(a);
        drop(b);
        assert!(entries(&dir).is_empty());
    }

    #[test]
    fn resolve_target_follows_dangling_and_relative_links() {
        let dir = scratch_dir("resolve");
        let canon = fs::canonicalize(&dir).unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        std::os::unix::fs::symlink("sub/missing.md", dir.join("link")).unwrap();
        std::os::unix::fs::symlink("link", dir.join("link2")).unwrap();
        assert_eq!(
            resolve_target(&dir.join("link2")).unwrap().path,
            canon.join("sub/missing.md")
        );
        assert_eq!(
            resolve_target(&dir.join("new.md")).unwrap().path,
            canon.join("new.md")
        );
        assert_eq!(
            resolve_target(&dir.join("nodir/new.md"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    /// /tmp when it is a sticky, world-writable directory owned by someone
    /// else (root): links we make there are "another user's links in a shared
    /// folder" for any follower uid other than ours.
    fn shared_tmp(me: u32) -> Option<PathBuf> {
        let tmp = PathBuf::from("/tmp");
        let m = fs::symlink_metadata(&tmp).ok()?;
        (m.is_dir() && m.mode() & 0o1002 == 0o1002 && m.uid() != me).then_some(tmp)
    }

    fn unique_in(dir: &Path, tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        dir.join(format!(
            "lmte-file-unit-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// Removes the listed links on drop, even when an assertion fails.
    struct Cleanup(Vec<PathBuf>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for p in &self.0 {
                let _ = fs::remove_file(p);
            }
        }
    }

    #[test]
    fn links_planted_in_a_shared_sticky_folder_are_not_followed() {
        let me = process_uid().unwrap();
        let Some(tmp) = shared_tmp(me) else {
            eprintln!("skipped: /tmp is not a sticky world-writable folder owned by another user");
            return;
        };
        // The follower is "another user": our links in /tmp are then planted
        // by someone else (us) in a folder neither of us owns.
        let victim = me.wrapping_add(1);
        let dir = scratch_dir("planted");
        let canon = fs::canonicalize(&dir).unwrap();
        let real = canon.join("real.md");
        fs::write(&real, b"victim text").unwrap();
        fs::create_dir(canon.join("sub")).unwrap();

        let to_real = unique_in(&tmp, "to-real");
        let dangling = unique_in(&tmp, "dangling");
        let to_dir = unique_in(&tmp, "to-dir");
        let _cleanup = Cleanup(vec![to_real.clone(), dangling.clone(), to_dir.clone()]);
        std::os::unix::fs::symlink(&real, &to_real).unwrap();
        std::os::unix::fs::symlink(canon.join("sub/authorized_keys"), &dangling).unwrap();
        std::os::unix::fs::symlink(&canon, &to_dir).unwrap();
        // A link in our own folder that leads into the planted one.
        let hop = canon.join("hop.md");
        std::os::unix::fs::symlink(&to_real, &hop).unwrap();

        for (what, path) in [
            ("existing target", to_real.clone()),
            ("dangling target", dangling.clone()),
            ("second hop of a chain", hop.clone()),
            ("folder component", to_dir.join("real.md")),
        ] {
            let err = resolve_as(&path, victim).expect_err(what);
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{what}: {err}");
            assert!(is_refused_link(&err), "{what}: {err}");
            assert!(
                err.to_string().contains("a link another user made"),
                "{err}"
            );
        }
        // The links' owner follows them as before.
        assert_eq!(resolve_as(&to_real, me).unwrap().path, real);
        assert_eq!(resolve_as(&hop, me).unwrap().path, real);
        assert_eq!(
            resolve_as(&dangling, me).unwrap().path,
            canon.join("sub/authorized_keys")
        );
        assert!(!canon.join("sub/authorized_keys").exists());
        assert_eq!(fs::read(&real).unwrap(), b"victim text");
    }

    #[test]
    fn links_elsewhere_are_followed_for_anyone() {
        let me = process_uid().unwrap();
        let other = me.wrapping_add(1);
        let dir = scratch_dir("allowed");
        let canon = fs::canonicalize(&dir).unwrap();
        let real = canon.join("real.md");
        fs::write(&real, b"x").unwrap();
        // Not sticky: anyone's links are followed.
        let plain = canon.join("plain");
        fs::create_dir(&plain).unwrap();
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o777)).unwrap();
        std::os::unix::fs::symlink(&real, plain.join("l.md")).unwrap();
        assert_eq!(resolve_as(&plain.join("l.md"), other).unwrap().path, real);
        // Sticky and world-writable, but the folder's owner made the link.
        let shared = canon.join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        std::os::unix::fs::symlink(&real, shared.join("l.md")).unwrap();
        assert_eq!(resolve_as(&shared.join("l.md"), other).unwrap().path, real);
    }

    #[test]
    fn may_follow_link_is_the_kernels_rule() {
        // (link owner, dir owner, dir mode, follower) -> followed?
        let me = 1000;
        let cases = [
            // /tmp (root, 1777): only the link's owner, or root's own links.
            (1001, 0, 0o41777, me, false),
            (me, 0, 0o41777, me, true),
            (0, 0, 0o41777, me, true),
            // Sticky and world-writable, owned by the link's owner.
            (1001, 1001, 0o1777, me, true),
            // Sticky and world-writable, owned by a third user.
            (1001, 1002, 0o1777, me, false),
            // Not sticky, or not world-writable: anyone's links.
            (1001, 0, 0o0777, me, true),
            (1001, 0, 0o1775, me, true),
            (1001, 0, 0o1770, me, true),
            (1001, 1002, 0o0755, me, true),
            // Root following another user's link in /tmp is refused too.
            (1001, 0, 0o1777, 0, false),
            // Sticky, group-writable, others may only search: not covered.
            (1001, 0, 0o1771, me, true),
            // Others may write (0o3 = -wx): covered.
            (1001, 0, 0o1773, me, false),
        ];
        for (link_uid, dir_uid, dir_mode, our_uid, want) in cases {
            let f = LinkFacts {
                link_uid,
                dir_uid,
                dir_mode,
                our_uid,
                overflow_uid: 65534,
            };
            assert_eq!(may_follow_link(&f), want, "{f:?}");
        }
    }

    /// In a user namespace every owner but ours reads as the overflow uid:
    /// equal owners of the link and its folder then prove nothing.
    #[test]
    fn unknown_owners_are_not_the_same_owner() {
        let f = LinkFacts {
            link_uid: 65534,
            dir_uid: 65534,
            dir_mode: 0o1777,
            our_uid: 1000,
            overflow_uid: 65534,
        };
        assert!(!may_follow_link(&f));
        assert!(may_follow_link(&LinkFacts {
            dir_mode: 0o755,
            ..f
        }));
        assert!(may_follow_link(&LinkFacts {
            link_uid: 1000,
            ..f
        }));
    }

    /// A file in memory whose operations fail from the `fail_at`-th on, for
    /// `failures` of them; a failing write leaves half of its bytes behind.
    struct FlakyDisk {
        data: std::cell::RefCell<Vec<u8>>,
        ops: std::cell::Cell<usize>,
        fail_at: usize,
        failures: usize,
    }

    impl FlakyDisk {
        fn step(&self) -> io::Result<()> {
            let n = self.ops.get();
            self.ops.set(n + 1);
            if (self.fail_at..self.fail_at + self.failures).contains(&n) {
                Err(io::ErrorKind::StorageFull.into())
            } else {
                Ok(())
            }
        }
    }

    impl Disk for FlakyDisk {
        fn read_exact_at(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
            let at = at as usize;
            buf.copy_from_slice(&self.data.borrow()[at..at + buf.len()]);
            Ok(())
        }
        fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
            let ok = self.step();
            let n = if ok.is_ok() {
                bytes.len()
            } else {
                bytes.len() / 2
            };
            let (at, mut data) = (at as usize, self.data.borrow_mut());
            let len = data.len().max(at + n);
            data.resize(len, 0);
            data[at..at + n].copy_from_slice(&bytes[..n]);
            ok
        }
        fn set_len(&self, len: u64) -> io::Result<()> {
            self.step()?;
            self.data.borrow_mut().resize(len as usize, 0);
            Ok(())
        }
        fn sync(&self) -> io::Result<()> {
            self.step()
        }
    }

    #[test]
    fn a_failed_overwrite_leaves_the_old_contents() {
        let old = b"the old contents".as_slice();
        for new in [
            b"".as_slice(),
            b"short",
            b"THE NEW CONTENTS",
            b"new contents that are longer than the old",
        ] {
            let run = |old: &[u8], readable, fail_at, failures| {
                let disk = FlakyDisk {
                    data: old.to_vec().into(),
                    ops: 0.into(),
                    fail_at,
                    failures,
                };
                let r = overwrite(&disk, old.len() as u64, readable, new);
                (r, disk.ops.get(), disk.data.into_inner())
            };
            let (r, ops, data) = run(old, true, 0, 0);
            r.unwrap();
            assert_eq!(data, new);
            assert_eq!(run(b"", true, 0, 0).2, new);
            for at in 0..ops {
                let (r, _, data) = run(old, true, at, 1);
                let e = r.unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::StorageFull);
                assert!(!e.to_string().contains("damaged"), "{e}");
                // The last step only confirms the new length.
                let want = if at + 1 == ops { new } else { old };
                assert_eq!(data, want, "step {at} of saving {new:?}");
                if at + 1 == ops {
                    continue;
                }
                // The disk stays broken: say so.
                let (r, _, _) = run(old, true, at, usize::MAX / 2);
                assert!(r.unwrap_err().to_string().contains("damaged"));
                // Growing fails before anything changes, also when unreadable.
                let (r, _, data) = run(old, false, at, 1);
                if !r.unwrap_err().to_string().contains("damaged") {
                    assert_eq!(data, old);
                }
            }
            if new.len() > old.len() {
                assert_eq!(run(old, false, 0, 1).2, old);
            }
        }
    }

    #[test]
    fn a_target_swapped_after_resolving_is_caught() {
        let dir = scratch_dir("swap");
        let canon = fs::canonicalize(&dir).unwrap();
        let f = canon.join("a.md");
        fs::write(&f, b"one").unwrap();
        let t = resolve_target(&f).unwrap();
        t.check_unchanged().unwrap();
        // Replaced by another file.
        fs::write(canon.join("b.md"), b"two").unwrap();
        fs::rename(canon.join("b.md"), &f).unwrap();
        assert!(t.check_unchanged().is_err());
        let meta = t.file.as_ref().unwrap();
        assert!(opens_for_writing(&f, meta).is_err());
        // Replaced by a link to another file.
        let t = resolve_target(&f).unwrap();
        let other = canon.join("other.md");
        fs::write(&other, b"other").unwrap();
        fs::remove_file(&f).unwrap();
        std::os::unix::fs::symlink(&other, &f).unwrap();
        assert!(t.check_unchanged().is_err());
        assert!(opens_for_writing(&f, t.file.as_ref().unwrap()).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"other");
        // A link to the very file resolved still names it: writable.
        let t = resolve_target(&other).unwrap();
        assert!(opens_for_writing(&f, t.file.as_ref().unwrap()).unwrap());
        // A new file's name taken meanwhile.
        let n = canon.join("new.md");
        let t = resolve_target(&n).unwrap();
        t.check_unchanged().unwrap();
        fs::write(&n, b"").unwrap();
        assert!(t.check_unchanged().is_err());
        // The folder swapped for another one of the same name.
        let sub = canon.join("sub");
        fs::create_dir(&sub).unwrap();
        let t = resolve_target(&sub.join("x.md")).unwrap();
        fs::rename(&sub, canon.join("sub-old")).unwrap();
        fs::create_dir(&sub).unwrap();
        assert!(t.check_unchanged().is_err());
    }

    #[test]
    fn resolve_target_edge_cases() {
        let dir = scratch_dir("edges");
        let canon = fs::canonicalize(&dir).unwrap();
        fs::write(canon.join("file"), b"").unwrap();
        fs::create_dir(canon.join("d")).unwrap();
        let kind = |p: &Path| resolve_target(p).unwrap_err().kind();
        assert_eq!(kind(Path::new("")), io::ErrorKind::InvalidInput);
        assert_eq!(kind(Path::new("/")), io::ErrorKind::InvalidInput);
        assert_eq!(kind(&canon.join("d/..")), io::ErrorKind::InvalidInput);
        assert_eq!(kind(&canon.join("file/x.md")), io::ErrorKind::NotADirectory);
        assert_eq!(
            kind(&canon.join("file/../x.md")),
            io::ErrorKind::NotADirectory
        );
        assert_eq!(kind(&canon.join("missing/x.md")), io::ErrorKind::NotFound);
        // A link loop gives up instead of spinning.
        std::os::unix::fs::symlink("loop2", canon.join("loop1")).unwrap();
        std::os::unix::fs::symlink("loop1", canon.join("loop2")).unwrap();
        assert!(resolve_target(&canon.join("loop1")).is_err());
        // ".." after a link is taken from where the link leads.
        std::os::unix::fs::symlink(canon.join("d"), canon.join("to-d")).unwrap();
        assert_eq!(
            resolve_target(&canon.join("to-d/../file")).unwrap().path,
            canon.join("file")
        );
        assert_eq!(
            resolve_target(&canon.join("./d/./../file")).unwrap().path,
            canon.join("file")
        );
        let t = resolve_target(&canon.join("d/new.md")).unwrap();
        assert!(t.file.is_none());
        assert_eq!(t.dir.ino(), fs::metadata(canon.join("d")).unwrap().ino());
    }

    /// For links we own, the walk resolves exactly as realpath does; for a
    /// missing final name, to that name in the canonical directory.
    #[test]
    fn resolve_target_agrees_with_realpath_on_random_trees() {
        let mut rng = XorShift(0xD1B5_4A32_D192_ED03);
        for round in 0..60 {
            let dir = scratch_dir("random-tree");
            let root = fs::canonicalize(&dir).unwrap();
            let names = ["a", "b", "c", "d.md", "e.md"];
            let mut paths = vec![root.clone()];
            for i in 0..12 {
                let parent = paths[rng.below(paths.len())].clone();
                if !parent.is_dir()
                    || fs::symlink_metadata(&parent)
                        .unwrap()
                        .file_type()
                        .is_symlink()
                {
                    continue;
                }
                let p = parent.join(format!("{}{i}", names[rng.below(names.len())]));
                match rng.below(4) {
                    0 => fs::create_dir(&p).unwrap(),
                    1 => fs::write(&p, b"x").unwrap(),
                    _ => {
                        // Relative or absolute, to anything (or nothing).
                        let to = &paths[rng.below(paths.len())];
                        let body = match rng.below(4) {
                            0 => to.clone(),
                            1 => PathBuf::from("..").join(to.file_name().unwrap_or_default()),
                            2 => PathBuf::from(format!("missing{i}.md")),
                            _ => to.join(format!("missing{i}.md")),
                        };
                        std::os::unix::fs::symlink(&body, &p).unwrap();
                    }
                }
                paths.push(p);
            }
            let mut probes: Vec<PathBuf> = paths.clone();
            for p in &paths {
                probes.push(p.join("new.md"));
                probes.push(p.join("../e.md"));
            }
            for p in probes {
                let got = resolve_target(&p);
                match fs::canonicalize(&p) {
                    Ok(real) => match got {
                        Ok(t) => assert_eq!(t.path, real, "round {round}: {p:?}"),
                        // Only a directory target is refused.
                        Err(e) => assert!(real.is_dir(), "round {round}: {p:?}: {e}"),
                    },
                    Err(_) => {
                        if let Ok(t) = got {
                            assert!(t.file.is_none(), "round {round}: {p:?}");
                            let parent = fs::canonicalize(t.path.parent().unwrap()).unwrap();
                            assert_eq!(parent, t.path.parent().unwrap(), "round {round}: {p:?}");
                        }
                    }
                }
            }
        }
    }
}
