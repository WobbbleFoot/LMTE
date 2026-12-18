//! decode / encode / line_endings / line_count, without the filesystem.

mod common;

use common::XorShift;
use lmte_file::{
    EncodeError, Encoding, Limits, LineEnding, LineEndings, LoadError, ReadOnlyReason, decode,
    encode, line_count, line_endings,
};

const BOM8: &[u8] = &[0xEF, 0xBB, 0xBF];

fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
    let mut out = if big_endian {
        vec![0xFE, 0xFF]
    } else {
        vec![0xFF, 0xFE]
    };
    for u in text.encode_utf16() {
        out.extend_from_slice(&if big_endian {
            u.to_be_bytes()
        } else {
            u.to_le_bytes()
        });
    }
    out
}

fn units16(units: &[u16], big_endian: bool) -> Vec<u8> {
    let mut out = if big_endian {
        vec![0xFE, 0xFF]
    } else {
        vec![0xFF, 0xFE]
    };
    for u in units {
        out.extend_from_slice(&if big_endian {
            u.to_be_bytes()
        } else {
            u.to_le_bytes()
        });
    }
    out
}

/// Decodes `bytes`, requires an editable result, and checks the exact round trip.
fn editable(bytes: &[u8]) -> (String, Encoding) {
    let (text, encoding, read_only) = decode(bytes, &Limits::default()).unwrap();
    assert_eq!(read_only, None, "should be editable: {bytes:?}");
    assert_eq!(
        encode(&text, encoding).unwrap(),
        bytes,
        "round trip of {bytes:?}"
    );
    (text, encoding)
}

fn read_only(bytes: &[u8]) -> (String, Encoding, ReadOnlyReason) {
    let (text, encoding, read_only) = decode(bytes, &Limits::default()).unwrap();
    let reason = read_only.unwrap_or_else(|| panic!("should be read-only: {bytes:?}"));
    assert!(!text.contains('\0'), "NUL reached the text");
    (text, encoding, reason)
}

fn endings(insert: LineEnding, mixed: bool) -> LineEndings {
    LineEndings { insert, mixed }
}

#[test]
fn lf_file() {
    let (text, enc) = editable(b"# Title\n\nSome *text*.\n");
    assert_eq!(enc, Encoding::Utf8);
    assert_eq!(text, "# Title\n\nSome *text*.\n");
    assert_eq!(line_endings(&text), endings(LineEnding::Lf, false));
}

#[test]
fn crlf_file_is_not_converted() {
    let (text, enc) = editable(b"a\r\nb\r\n\r\n");
    assert_eq!(enc, Encoding::Utf8);
    assert_eq!(text, "a\r\nb\r\n\r\n");
    assert_eq!(line_endings(&text), endings(LineEnding::Crlf, false));
}

#[test]
fn lone_cr_file() {
    let (text, _) = editable(b"a\rb\r");
    assert_eq!(text, "a\rb\r");
    assert_eq!(line_endings(&text), endings(LineEnding::Cr, false));
}

#[test]
fn mixed_endings_file() {
    let (text, _) = editable(b"a\r\nb\nc\rd");
    assert_eq!(text, "a\r\nb\nc\rd");
    assert_eq!(line_endings(&text), endings(LineEnding::Crlf, true));
}

#[test]
fn no_trailing_newline() {
    let (text, _) = editable(b"line one\nline two");
    assert_eq!(text, "line one\nline two");
}

#[test]
fn empty_file() {
    let (text, enc) = editable(b"");
    assert_eq!((text.as_str(), enc), ("", Encoding::Utf8));
    assert_eq!(line_endings(&text), endings(LineEnding::Lf, false));
}

#[test]
fn utf8_bom_is_removed_and_restored() {
    let bytes = [BOM8, "h\u{e9}llo \u{1F600}\r\n".as_bytes()].concat();
    let (text, enc) = editable(&bytes);
    assert_eq!(enc, Encoding::Utf8Bom);
    assert_eq!(text, "h\u{e9}llo \u{1F600}\r\n");
    assert_eq!(line_endings(&text), endings(LineEnding::Crlf, false));

    let (text, enc) = editable(BOM8);
    assert_eq!((text.as_str(), enc), ("", Encoding::Utf8Bom));

    // A second U+FEFF after the BOM is text and survives.
    let (text, enc) = editable(&[BOM8, BOM8, b"x"].concat());
    assert_eq!((text.as_str(), enc), ("\u{FEFF}x", Encoding::Utf8Bom));
}

#[test]
fn utf16_le_and_be_with_surrogate_pairs() {
    let sample = "a\u{1F600}\u{10FFFF}\u{e9}\r\nb\u{2026}";
    for (big_endian, expected) in [(false, Encoding::Utf16Le), (true, Encoding::Utf16Be)] {
        let bytes = utf16(sample, big_endian);
        let (text, enc) = editable(&bytes);
        assert_eq!(enc, expected);
        assert_eq!(text, sample);
        assert_eq!(line_endings(&text), endings(LineEnding::Crlf, false));

        let (text, enc) = editable(&utf16("", big_endian));
        assert_eq!((text.as_str(), enc), ("", expected));
    }
    // The pair bytes, spelled out.
    assert_eq!(
        encode("a\u{1F600}", Encoding::Utf16Le).unwrap(),
        [0xFF, 0xFE, 0x61, 0x00, 0x3D, 0xD8, 0x00, 0xDE]
    );
    assert_eq!(
        encode("a\u{1F600}", Encoding::Utf16Be).unwrap(),
        [0xFE, 0xFF, 0x00, 0x61, 0xD8, 0x3D, 0xDE, 0x00]
    );
}

#[test]
fn windows_1252_with_high_bytes() {
    let bytes = b"caf\xe9 \x80 \x93quoted\x94 \x85 \x8a\x9f\xa0\xff\r\n";
    let (text, enc) = editable(bytes);
    assert_eq!(enc, Encoding::Windows1252);
    assert_eq!(
        text,
        "caf\u{e9} \u{20AC} \u{201C}quoted\u{201D} \u{2026} \u{160}\u{178}\u{a0}\u{ff}\r\n"
    );
}

#[test]
fn every_defined_windows_1252_byte_round_trips() {
    let undefined = [0x81u8, 0x8D, 0x8F, 0x90, 0x9D];
    // 0x00 is excluded (NUL is read-only); 0xFF 0xFE / 0xEF 0xBB 0xBF must not lead.
    let mut bytes: Vec<u8> = b"x".to_vec();
    bytes.extend((1..=0xFFu8).filter(|b| !undefined.contains(b)));
    let (text, enc) = editable(&bytes);
    assert_eq!(enc, Encoding::Windows1252);
    assert_eq!(text.chars().count(), bytes.len());
}

#[test]
fn windows_1252_matches_iconv() {
    // glib::convert uses iconv: an independent table to check ours against.
    if glib::convert(b"a", "UTF-8", "WINDOWS-1252").is_err() {
        eprintln!("skipped: this iconv has no WINDOWS-1252");
        return;
    }
    for b in 0x80..=0xFFu8 {
        let ours = decode(&[b'x', b], &Limits::default()).unwrap();
        assert_eq!(ours.1, Encoding::Windows1252);
        let ours_char = ours.0.chars().nth(1).unwrap();
        let undefined = matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D);
        match glib::convert(&[b], "UTF-8", "WINDOWS-1252") {
            Ok((utf8, _)) => {
                let theirs = std::str::from_utf8(&utf8).unwrap().chars().next().unwrap();
                if undefined {
                    // Some iconv builds pass these through as C1 controls.
                    assert_eq!(u32::from(theirs), u32::from(b), "{b:#x}");
                    assert_eq!(ours_char, '\u{FFFD}', "{b:#x}");
                    assert_eq!(ours.2, Some(ReadOnlyReason::NotRoundTrip));
                } else {
                    assert_eq!(ours_char, theirs, "byte {b:#x}");
                    assert_eq!(ours.2, None);
                }
            }
            Err(_) => assert!(undefined, "iconv refused defined byte {b:#x}"),
        }
    }
}

#[test]
fn invalid_utf8_falls_back_to_windows_1252() {
    for (bytes, expected) in [
        (&b"abc\xc3("[..], "abc\u{c3}("),
        (b"\xc0\xaf", "\u{c0}\u{af}"),             // overlong
        (b"\xed\xa0\x80", "\u{ed}\u{a0}\u{20AC}"), // encoded surrogate
        (b"ok \xe2\x82", "ok \u{e2}\u{201A}"),     // truncated sequence
        (b"\xef\xbb", "\u{ef}\u{bb}"),             // half a BOM
    ] {
        let (text, enc) = editable(bytes);
        assert_eq!(enc, Encoding::Windows1252, "{bytes:?}");
        assert_eq!(text, expected);
    }
}

#[test]
fn ascii_is_utf8() {
    let (_, enc) = editable(b"plain ascii\n");
    assert_eq!(enc, Encoding::Utf8);
}

#[test]
fn nul_bytes_open_read_only_with_replacement() {
    let (text, enc, why) = read_only(b"a\0b\n\0");
    assert_eq!(
        (text.as_str(), enc, why),
        (
            "a\u{FFFD}b\n\u{FFFD}",
            Encoding::Utf8,
            ReadOnlyReason::NulBytes
        )
    );

    let (text, enc, why) = read_only(b"\xe9\0");
    assert_eq!(
        (text.as_str(), enc, why),
        (
            "\u{e9}\u{FFFD}",
            Encoding::Windows1252,
            ReadOnlyReason::NulBytes
        )
    );

    let (text, enc, why) = read_only(&[BOM8, b"x\0"].concat());
    assert_eq!(
        (text.as_str(), enc, why),
        ("x\u{FFFD}", Encoding::Utf8Bom, ReadOnlyReason::NulBytes)
    );

    for (big_endian, expected) in [(false, Encoding::Utf16Le), (true, Encoding::Utf16Be)] {
        let (text, enc, why) = read_only(&utf16("a\0b", big_endian));
        assert_eq!(
            (text.as_str(), enc, why),
            ("a\u{FFFD}b", expected, ReadOnlyReason::NulBytes)
        );
    }

    // UTF-16 without a BOM is not detected: it reads as UTF-8 with NULs.
    let (text, enc, why) = read_only(b"a\0b\0");
    assert_eq!(
        (text.as_str(), enc, why),
        (
            "a\u{FFFD}b\u{FFFD}",
            Encoding::Utf8,
            ReadOnlyReason::NulBytes
        )
    );
}

#[test]
fn undefined_windows_1252_bytes_open_read_only() {
    for b in [0x81u8, 0x8D, 0x8F, 0x90, 0x9D] {
        let bytes = [b'x', b, b'y', 0xE9];
        let (text, enc, why) = read_only(&bytes);
        assert_eq!(enc, Encoding::Windows1252);
        assert_eq!(why, ReadOnlyReason::NotRoundTrip);
        assert_eq!(text, "x\u{FFFD}y\u{e9}");
        assert!(encode(&text, enc).is_err(), "U+FFFD must not encode");
    }
}

#[test]
fn nul_wins_over_not_round_trip() {
    let (_, enc, why) = read_only(b"\x81\0");
    assert_eq!(
        (enc, why),
        (Encoding::Windows1252, ReadOnlyReason::NulBytes)
    );
    let (_, _, why) = read_only(&units16(&[0xD800, 0], false));
    assert_eq!(why, ReadOnlyReason::NulBytes);
}

#[test]
fn unpaired_surrogates_open_read_only() {
    for big_endian in [false, true] {
        for (units, expected) in [
            (&[0xD83D, 0x61][..], "\u{FFFD}a"),          // high then not low
            (&[0x61, 0xDE00][..], "a\u{FFFD}"),          // lone low
            (&[0x61, 0xD83D][..], "a\u{FFFD}"),          // high at the end
            (&[0xDE00, 0xD83D][..], "\u{FFFD}\u{FFFD}"), // reversed pair
        ] {
            let (text, _, why) = read_only(&units16(units, big_endian));
            assert_eq!(why, ReadOnlyReason::NotRoundTrip);
            assert_eq!(text, expected, "{units:x?}");
        }
    }
}

#[test]
fn odd_length_utf16_opens_read_only() {
    let mut bytes = utf16("ab", false);
    bytes.push(0x63);
    let (text, enc, why) = read_only(&bytes);
    assert_eq!(
        (text.as_str(), enc, why),
        (
            "ab\u{FFFD}",
            Encoding::Utf16Le,
            ReadOnlyReason::NotRoundTrip
        )
    );
    let (text, enc, why) = read_only(&[0xFE, 0xFF, 0x00]);
    assert_eq!(
        (text.as_str(), enc, why),
        ("\u{FFFD}", Encoding::Utf16Be, ReadOnlyReason::NotRoundTrip)
    );
}

#[test]
fn invalid_utf8_after_bom_opens_read_only() {
    let (text, enc, why) = read_only(&[BOM8, b"\xffa\xc3"].concat());
    assert_eq!(enc, Encoding::Utf8Bom);
    assert_eq!(why, ReadOnlyReason::NotRoundTrip);
    assert_eq!(text, "\u{FFFD}a\u{FFFD}");
}

#[test]
fn encode_reports_first_unrepresentable_char_offset() {
    assert_eq!(
        encode("ab\u{20AC}c\u{2713}d\u{2713}", Encoding::Windows1252),
        Err(EncodeError { at_char: 4 })
    );
    // C1 controls, U+FFFD and astral characters have no Windows-1252 byte.
    for (text, at) in [
        ("\u{81}", 0),
        ("x\u{9D}", 1),
        ("\u{e9}\u{FFFD}", 1),
        ("\u{1F600}", 0),
    ] {
        assert_eq!(
            encode(text, Encoding::Windows1252),
            Err(EncodeError { at_char: at }),
            "{text:?}"
        );
    }
    assert_eq!(
        encode("\u{e9}\u{20AC}\u{178}", Encoding::Windows1252).unwrap(),
        [0xE9, 0x80, 0x9F]
    );
    // The other encodings represent every char.
    for enc in [
        Encoding::Utf8,
        Encoding::Utf8Bom,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
    ] {
        assert!(encode("\u{81}\u{FFFD}\u{1F600}", enc).is_ok());
    }
    assert_eq!(encode("x", Encoding::Utf8).unwrap(), b"x");
    assert_eq!(encode("x", Encoding::Utf8Bom).unwrap(), b"\xEF\xBB\xBFx");
    assert_eq!(
        EncodeError { at_char: 4 }.to_string(),
        "Character 5 cannot be saved in this encoding."
    );
}

#[test]
fn line_endings_first_wins_and_crlf_is_one_ending() {
    use LineEnding::*;
    for (text, insert, mixed) in [
        ("", Lf, false),
        ("no ending", Lf, false),
        ("\n", Lf, false),
        ("a\nb\n", Lf, false),
        ("a\r\nb\r\n", Crlf, false),
        ("\r\n", Crlf, false),
        ("a\rb", Cr, false),
        ("a\r", Cr, false),
        ("a\nb\r\n", Lf, true),
        ("\r\n\n", Crlf, true),
        ("a\r\r\n", Cr, true),
        ("a\r\nb\r", Crlf, true),
        ("\r\n\r\n\r\n\n", Crlf, true),
        ("x\u{2029}y", Lf, false),
    ] {
        assert_eq!(
            line_endings(text),
            LineEndings { insert, mixed },
            "{text:?}"
        );
    }
}

/// Every ending in order, the slow obvious way.
fn naive_line_endings(text: &str) -> LineEndings {
    let b = text.as_bytes();
    let mut kinds = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'\r', Some(b'\n')) => {
                kinds.push(LineEnding::Crlf);
                i += 2;
                continue;
            }
            (b'\r', _) => kinds.push(LineEnding::Cr),
            (b'\n', _) => kinds.push(LineEnding::Lf),
            _ => {}
        }
        i += 1;
    }
    LineEndings {
        insert: kinds.first().copied().unwrap_or(LineEnding::Lf),
        mixed: kinds.iter().any(|k| Some(k) != kinds.first()),
    }
}

#[test]
fn line_endings_match_a_naive_scan() {
    let pieces = ["a", "\u{e9}", "\n", "\r", "\r\n", "\n\r", "\u{2029}"];
    let mut rng = XorShift(0x5EED_1234_ABCD_0001);
    for _ in 0..20_000 {
        let len = rng.below(12);
        let text: String = (0..len).map(|_| *rng.pick(&pieces)).collect();
        assert_eq!(line_endings(&text), naive_line_endings(&text), "{text:?}");
    }
}

fn lines(n: usize) -> Limits {
    Limits {
        max_lines: n,
        ..Limits::default()
    }
}

fn too_many(bytes: &[u8], limit: usize) -> bool {
    matches!(
        decode(bytes, &lines(limit)),
        Err(LoadError::TooManyLines { limit: l }) if l == limit
    )
}

#[test]
fn line_limit_counts_like_gtk() {
    let ok = |b: &[u8]| decode(b, &lines(3)).is_ok();
    assert!(ok(b"a\nb\nc\n"));
    assert!(ok(b"a\nb\nc"));
    assert!(too_many(b"a\nb\nc\nd", 3));
    assert!(ok(b"\n\n\n"));
    assert!(too_many(b"\n\n\n\n", 3));
    assert!(ok(b"a\r\nb\r\nc\r\n"), "CRLF is one ending");
    assert!(too_many(b"a\rb\rc\rd", 3), "lone CR ends a line");
    assert!(too_many(b"\r\r\r\r", 3));
    assert!(ok(b"\r\n\r\n\r\n"));
    assert!(too_many("a\u{2029}b\u{2029}c\u{2029}d".as_bytes(), 3));
    assert!(ok("a\u{2028}b\u{2028}c\u{2028}d\u{2028}e".as_bytes()));
    // Same in the other decoders.
    assert!(ok(b"\xe9\n\xe9\n\xe9\n"));
    assert!(too_many(b"\xe9\n\xe9\n\xe9\n\xe9", 3));
    assert!(too_many(b"\xe9\r\xe9\r\xe9\r\r", 3));
    assert!(ok(b"\xe9\r\n\xe9\r\n\xe9\r\n"));
    for big_endian in [false, true] {
        assert!(ok(&utf16("a\r\nb\r\nc\r\n", big_endian)));
        assert!(too_many(&utf16("a\nb\nc\nd", big_endian), 3));
        assert!(too_many(&utf16("a\rb\rc\r\r", big_endian), 3));
        assert!(too_many(&utf16("\u{2029}\u{2029}\u{2029}x", big_endian), 3));
        assert!(ok(&utf16("\u{2028}\u{2028}\u{2028}x", big_endian)));
    }
    assert!(ok(&[BOM8, b"a\nb\nc\n"].concat()));
    assert!(too_many(&[BOM8, b"a\nb\nc\nd"].concat(), 3));
    // Read-only files are limited too.
    assert!(too_many(b"\0\n\0\n\0\n\0", 3));
    // Zero lines allowed: only empty text.
    assert!(decode(b"", &lines(0)).is_ok());
    assert!(decode(BOM8, &lines(0)).is_ok());
    assert!(too_many(b"a", 0));
    assert!(too_many(b"\n", 0));
}

#[test]
fn byte_limit_in_decode() {
    let limits = Limits {
        max_bytes: 4,
        ..Limits::default()
    };
    assert!(decode(b"abcd", &limits).is_ok());
    assert!(matches!(
        decode(b"abcde", &limits),
        Err(LoadError::TooLarge { bytes: 5, limit: 4 })
    ));
}

#[test]
fn line_count_examples() {
    assert_eq!(line_count(""), 0);
    assert_eq!(line_count("a"), 1);
    assert_eq!(line_count("a\n"), 1);
    assert_eq!(line_count("a\nb"), 2);
    assert_eq!(line_count("\n\n"), 2);
    assert_eq!(line_count("a\r\nb\r\n"), 2);
    assert_eq!(line_count("a\rb\r\n\nc"), 4);
    assert_eq!(line_count("a\u{2029}b\u{2028}c"), 2);
}

const ALPHABET: &[&str] = &[
    "a",
    "Z",
    " ",
    "#",
    "*",
    "\n",
    "\r",
    "\r\n",
    "\t",
    "\u{e9}",
    "\u{20AC}",
    "\u{2026}",
    "\u{2029}",
    "\u{2028}",
    "\u{1F600}",
    "\u{10FFFF}",
    "\u{FEFF}",
    "\u{FFFD}",
    "\u{81}",
    "\u{0301}",
    "\u{4E2D}",
];

fn random_text(rng: &mut XorShift, max_len: usize) -> String {
    let len = rng.below(max_len + 1);
    let mut s: String = (0..len).map(|_| *rng.pick(ALPHABET)).collect();
    // A leading U+FEFF would read back as a UTF-8 BOM.
    if s.starts_with('\u{FEFF}') {
        s.insert(0, 'a');
    }
    s
}

#[test]
fn random_texts_round_trip_in_every_unicode_encoding() {
    let mut rng = XorShift(0x2545_F491_4F6C_DD1D);
    for _ in 0..3000 {
        let text = random_text(&mut rng, 40);
        for enc in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let bytes = encode(&text, enc).unwrap();
            let (decoded, got, ro) = decode(&bytes, &Limits::default()).unwrap();
            assert_eq!((decoded.as_str(), got, ro), (text.as_str(), enc, None));
            // The decoder's line counting agrees with line_count at the boundary.
            let n = line_count(&text);
            assert!(decode(&bytes, &lines(n)).is_ok(), "{text:?} {enc:?}");
            if n > 0 {
                assert!(too_many(&bytes, n - 1), "{text:?} {enc:?}");
            }
        }
    }
}

#[test]
fn random_windows_1252_texts_round_trip_byte_exact() {
    let repertoire: Vec<u8> = (1..=0xFFu8)
        .filter(|b| !matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D))
        .collect();
    let mut rng = XorShift(0xDEAD_BEEF_CAFE_F00D);
    for _ in 0..3000 {
        let len = rng.below(40);
        let mut bytes: Vec<u8> = (0..len).map(|_| *rng.pick(&repertoire)).collect();
        bytes.push(0xFF); // never valid UTF-8, so it must decode as Windows-1252
        if [BOM8, &[0xFF, 0xFE], &[0xFE, 0xFF]]
            .iter()
            .any(|bom| bytes.starts_with(bom))
        {
            bytes.insert(0, b'x'); // would read as a BOM
        }
        let (text, enc) = editable(&bytes);
        assert_eq!(enc, Encoding::Windows1252);
        assert_eq!(text.chars().count(), bytes.len());
        let n = line_count(&text);
        assert!(decode(&bytes, &lines(n)).is_ok());
        if n > 0 {
            assert!(too_many(&bytes, n - 1), "{bytes:?}");
        }
    }
}

#[test]
fn random_bytes_are_exact_or_read_only() {
    let interesting: &[u8] = &[
        0x00, b'\n', b'\r', b'a', 0x80, 0x81, 0x9D, 0xA0, 0xC3, 0xA9, 0xE2, 0x80, 0xA9, 0xED, 0xF0,
        0x9F, 0xFF, 0xFE, 0xEF, 0xBB, 0xBF, 0xD8, 0xDC,
    ];
    let prefixes: &[&[u8]] = &[b"", BOM8, &[0xFF, 0xFE], &[0xFE, 0xFF]];
    let mut rng = XorShift(0x0123_4567_89AB_CDEF);
    for _ in 0..20_000 {
        let mut bytes = rng.pick(prefixes).to_vec();
        let len = rng.below(24);
        bytes.extend((0..len).map(|_| {
            if rng.below(4) == 0 {
                rng.next() as u8
            } else {
                *rng.pick(interesting)
            }
        }));
        let (text, enc, ro) = decode(&bytes, &Limits::default()).unwrap();
        assert!(!text.contains('\0'));
        match ro {
            None => assert_eq!(encode(&text, enc).unwrap(), bytes, "{bytes:x?}"),
            Some(_) => assert_ne!(encode(&text, enc).ok(), Some(bytes.clone())),
        }
    }
}

#[test]
fn load_error_messages() {
    let mb = 1024 * 1024;
    assert_eq!(
        LoadError::TooLarge {
            bytes: 64 * mb + 1,
            limit: 64 * mb
        }
        .to_string(),
        "This file is 65 MB. LMTE opens files up to 64 MB."
    );
    assert_eq!(
        LoadError::TooLarge {
            bytes: 100 * mb,
            limit: 64 * mb
        }
        .to_string(),
        "This file is 100 MB. LMTE opens files up to 64 MB."
    );
    assert_eq!(
        LoadError::TooManyLines { limit: 1_000_000 }.to_string(),
        "This file has more than 1,000,000 lines, which LMTE cannot open safely."
    );
    assert_eq!(
        LoadError::NotRegular.to_string(),
        "This is not a regular file."
    );
    let io = LoadError::from(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"));
    assert_eq!(io.to_string(), "gone");
    assert!(std::error::Error::source(&io).is_some());
}

#[test]
fn labels_and_extensions() {
    assert_eq!(Encoding::Utf8Bom.label(), "UTF-8 with BOM");
    assert_eq!(Encoding::Windows1252.label(), "Windows-1252");
    assert_eq!(LineEnding::Crlf.as_str(), "\r\n");
    assert_eq!(LineEnding::Cr.label(), "CR");
    use std::path::Path;
    assert!(lmte_file::is_document_extension(Path::new("a/PLAN.MD")));
    assert!(lmte_file::is_document_extension(Path::new("x.markdown")));
    assert!(lmte_file::is_document_extension(Path::new("x.txt")));
    assert!(!lmte_file::is_document_extension(Path::new("x.sh")));
    assert!(!lmte_file::is_document_extension(Path::new("md")));
}

#[test]
fn only_local_file_uris_give_a_path() {
    use lmte_file::local_path_from_uri as local;
    use std::path::PathBuf;
    let p = |s: &str| Some(PathBuf::from(s));
    assert_eq!(local("file:///home/u/PLAN.md"), p("/home/u/PLAN.md"));
    assert_eq!(local("file://localhost/home/u/a.md"), p("/home/u/a.md"));
    assert_eq!(local("file://LOCALHOST/a.md"), p("/a.md"));
    assert_eq!(local("FILE:///a.md"), p("/a.md"));
    assert_eq!(local("file:///tmp/a%20b%C3%A9.md"), p("/tmp/a b\u{e9}.md"));
    assert_eq!(local("file:///tmp/%23x%3F.md"), p("/tmp/#x?.md"));
    for refused in [
        "file://host/share/x.md",
        "file://192.168.1.2/x.md",
        "https://example.com/x.md",
        "sftp://host/home/u/x.md",
        "smb://host/share/x.md",
        "file:x.md",
        "file:/x.md#frag",
        "file:///x.md?q=1",
        "file:///tmp/a%00b.md",
        "file:///tmp/a%2Fb.md",
        "file:///tmp/a\0b.md",
        "/home/u/x.md",
        "",
    ] {
        assert_eq!(local(refused), None, "{refused:?}");
    }
}
