//! load(): byte-exact round trips through real files, limits, and refusing
//! non-regular files without blocking.

mod common;

use common::{TempDir, chmod, is_root, mkfifo, without_blocking};
use lmte_file::{
    Encoding, Limits, LineEnding, LineEndings, LoadError, ReadOnlyReason, SaveMode, encode, load,
    save,
};
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

struct Case {
    name: &'static str,
    bytes: Vec<u8>,
    encoding: Encoding,
    endings: LineEndings,
    read_only: Option<ReadOnlyReason>,
}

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

fn cases() -> Vec<Case> {
    use Encoding::*;
    use LineEnding::*;
    let e = |insert, mixed| LineEndings { insert, mixed };
    let case = |name, bytes: &[u8], encoding, endings, read_only| Case {
        name,
        bytes: bytes.to_vec(),
        encoding,
        endings,
        read_only,
    };
    vec![
        case("lf", b"# A\n\n- b\n", Utf8, e(Lf, false), None),
        case("crlf", b"# A\r\n\r\n- b\r\n", Utf8, e(Crlf, false), None),
        case("cr", b"# A\r\r- b\r", Utf8, e(Cr, false), None),
        case("mixed", b"a\nb\r\nc\rd\n", Utf8, e(Lf, true), None),
        case("no-final-newline", b"a\nb", Utf8, e(Lf, false), None),
        case("empty", b"", Utf8, e(Lf, false), None),
        case(
            "utf8-bom",
            "\u{FEFF}caf\u{e9}\r\n".as_bytes(),
            Utf8Bom,
            e(Crlf, false),
            None,
        ),
        case(
            "utf16le",
            &utf16("\u{1F600} a\r\nb", false),
            Utf16Le,
            e(Crlf, false),
            None,
        ),
        case(
            "utf16be",
            &utf16("\u{1F600} a\nb\n", true),
            Utf16Be,
            e(Lf, false),
            None,
        ),
        case(
            "cp1252",
            b"\x93caf\xe9\x94 \x80 \x85\r\n",
            Windows1252,
            e(Crlf, false),
            None,
        ),
        case("invalid-utf8", b"x\xc3(\n", Windows1252, e(Lf, false), None),
        case(
            "nul",
            b"a\0b\n",
            Utf8,
            e(Lf, false),
            Some(ReadOnlyReason::NulBytes),
        ),
        case(
            "undefined-1252",
            b"a\x81b\r\n",
            Windows1252,
            e(Crlf, false),
            Some(ReadOnlyReason::NotRoundTrip),
        ),
    ]
}

#[test]
fn files_round_trip_byte_exact() {
    let dir = TempDir::new("roundtrip");
    for c in cases() {
        let path = dir.file(c.name, &c.bytes);
        let loaded = load(&path, &Limits::default()).unwrap();
        assert_eq!(loaded.encoding, c.encoding, "{}", c.name);
        assert_eq!(loaded.line_endings, c.endings, "{}", c.name);
        assert_eq!(loaded.read_only, c.read_only, "{}", c.name);
        assert_eq!(loaded.path, path);
        assert!(!loaded.text.starts_with('\u{FEFF}'), "BOM kept in text");
        if c.read_only.is_none() {
            // Load, encode, save: the file is byte-for-byte what it was.
            let bytes = encode(&loaded.text, loaded.encoding).unwrap();
            assert_eq!(bytes, c.bytes, "{}", c.name);
            save(&path, &bytes, SaveMode::Atomic).unwrap();
            assert_eq!(fs::read(&path).unwrap(), c.bytes, "{}", c.name);
        } else {
            assert!(!loaded.text.contains('\0'));
            assert_ne!(encode(&loaded.text, loaded.encoding).ok(), Some(c.bytes));
        }
    }
}

#[test]
fn symlink_path_is_kept_as_given() {
    let dir = TempDir::new("link-path");
    dir.file("real.md", b"x\n");
    let link = dir.join("CLAUDE.md");
    symlink("real.md", &link).unwrap();
    let loaded = load(&link, &Limits::default()).unwrap();
    assert_eq!(loaded.path, link);
    assert_eq!(loaded.text, "x\n");
}

fn small(max_bytes: u64) -> Limits {
    Limits {
        max_bytes,
        ..Limits::default()
    }
}

#[test]
fn byte_limit_boundary() {
    let dir = TempDir::new("bytes");
    let at = dir.file("at", &[b'a'; 1000]);
    let over = dir.file("over", &[b'a'; 1001]);
    assert_eq!(load(&at, &small(1000)).unwrap().text.len(), 1000);
    assert!(matches!(
        load(&over, &small(1000)),
        Err(LoadError::TooLarge {
            bytes: 1001,
            limit: 1000
        })
    ));
}

#[test]
fn huge_sparse_file_is_refused_before_reading() {
    let dir = TempDir::new("sparse");
    let path = dir.join("huge.md");
    let file = File::create(&path).unwrap();
    // Just over the default limit, and a sparse terabyte: reading either
    // would be slow or impossible, so a quick refusal proves no read happened.
    for size in [64 * 1024 * 1024 + 1, 1u64 << 40] {
        if file.set_len(size).is_err() {
            continue; // filesystem cannot hold a file this large
        }
        let start = Instant::now();
        match load(&path, &Limits::default()) {
            Err(LoadError::TooLarge { bytes, limit }) => {
                assert_eq!((bytes, limit), (size, 64 * 1024 * 1024));
            }
            other => panic!("{size}: {other:?}"),
        }
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}

#[test]
fn line_limit_through_load() {
    let dir = TempDir::new("lines");
    let limits = Limits {
        max_lines: 2,
        ..Limits::default()
    };
    assert!(load(&dir.file("two", b"a\nb\n"), &limits).is_ok());
    assert!(matches!(
        load(&dir.file("three", b"a\nb\nc"), &limits),
        Err(LoadError::TooManyLines { limit: 2 })
    ));
}

#[test]
fn default_line_limit_is_one_million() {
    let dir = TempDir::new("million");
    let limits = Limits::default();
    // 1,000,000 bare newlines and 1,000,000 one-character lines open;
    // one more line is refused.
    let newlines = vec![b'\n'; 1_000_000];
    assert!(load(&dir.file("nl", &newlines), &limits).is_ok());
    let mut over = newlines.clone();
    over.push(b'x');
    assert!(matches!(
        load(&dir.file("nl-over", &over), &limits),
        Err(LoadError::TooManyLines { limit: 1_000_000 })
    ));
    let one_char = b"a\n".repeat(1_000_000);
    assert!(load(&dir.file("chars", &one_char), &limits).is_ok());
    let mut over = one_char;
    over.extend_from_slice(b"a");
    assert!(matches!(
        load(&dir.file("chars-over", &over), &limits),
        Err(LoadError::TooManyLines { .. })
    ));
}

#[test]
fn fifo_is_refused_without_blocking() {
    let dir = TempDir::new("fifo");
    let fifo = dir.join("pipe.md");
    mkfifo(&fifo);
    let link = dir.join("link.md");
    symlink(&fifo, &link).unwrap();
    for path in [fifo.clone(), link] {
        let result = without_blocking(&fifo, move || load(&path, &Limits::default()));
        assert!(matches!(result, Err(LoadError::NotRegular)), "{result:?}");
    }
}

#[test]
fn directory_is_refused() {
    let dir = TempDir::new("dir");
    let sub = dir.dir("notes.md");
    assert!(matches!(
        load(&sub, &Limits::default()),
        Err(LoadError::NotRegular)
    ));
    let link = dir.join("link");
    symlink(&sub, &link).unwrap();
    assert!(matches!(
        load(&link, &Limits::default()),
        Err(LoadError::NotRegular)
    ));
}

#[test]
fn devices_and_sockets_are_refused() {
    let null = std::path::Path::new("/dev/null");
    if null.exists() {
        assert!(matches!(
            load(null, &Limits::default()),
            Err(LoadError::NotRegular)
        ));
    }
    let dir = TempDir::new("socket");
    let sock = dir.join("s.md");
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    assert!(matches!(
        load(&sock, &Limits::default()),
        Err(LoadError::NotRegular)
    ));
}

#[test]
fn missing_and_unreadable_files_are_io_errors() {
    let dir = TempDir::new("io");
    match load(&dir.join("missing.md"), &Limits::default()) {
        Err(LoadError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
        other => panic!("{other:?}"),
    }
    if !is_root() {
        let secret = dir.file("secret.md", b"x");
        chmod(&secret, 0o000);
        match load(&secret, &Limits::default()) {
            Err(LoadError::Io(e)) => {
                assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied)
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn longest_line_is_found_while_loading() {
    let dir = TempDir::new("longest");
    let long = "x".repeat(150_000);
    let cases: Vec<(&str, Vec<u8>, usize)> = vec![
        ("empty", Vec::new(), 0),
        ("short", b"ab\r\nabc\r\n".to_vec(), 3),
        ("long", format!("a\n{long}\nb").into_bytes(), 150_000),
        // Characters, not bytes: 4-byte emoji.
        ("emoji", "😀".repeat(30_000).into_bytes(), 30_000),
        ("cr", b"abcd\rab".to_vec(), 4),
        ("utf16", utf16("ab\r\nabcde\nx", true), 5),
        ("utf16-le", utf16(&format!("{long}x"), false), 150_001),
        // Windows-1252: one byte per character.
        ("cp1252", b"\xe9\xe9\xe9\n\xe9".to_vec(), 3),
        ("nul", b"a\0b\nc".to_vec(), 3),
    ];
    let limits = Limits::default();
    for (name, bytes, want) in cases {
        let loaded = load(&dir.file(name, &bytes), &limits).unwrap();
        assert_eq!(loaded.longest_line, want, "{name}");
        assert_eq!(
            loaded.long_line(&limits),
            (want > lmte_file::WARN_LINE_CHARS).then_some(want),
            "{name}"
        );
    }
}

#[test]
fn long_line_warning_threshold_is_exclusive() {
    let dir = TempDir::new("warn");
    let limits = Limits {
        warn_line_chars: 10,
        ..Limits::default()
    };
    let at = load(&dir.file("at", b"0123456789\n"), &limits).unwrap();
    assert_eq!(at.long_line(&limits), None);
    let over = load(&dir.file("over", b"0123456789A"), &limits).unwrap();
    assert_eq!(over.long_line(&limits), Some(11));
    assert_eq!(Limits::default().warn_line_chars, 20_000);
}

/// Load time of a 1 MB document and a 5 MB single line (release:
/// `cargo test --release -p lmte-file --test load -- --ignored --nocapture`).
#[test]
#[ignore]
fn load_speed() {
    let dir = TempDir::new("speed");
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spikes/fixtures/large-1mb.md");
    let words = "the quick brown fox jumps over the lazy dog ";
    let line: String = words.repeat(5 * 1024 * 1024 / words.len() + 1)[..5 * 1024 * 1024].into();
    let one_line = dir.file("line.md", line.as_bytes());
    for path in [fixture, one_line] {
        let mut best = Duration::MAX;
        for _ in 0..20 {
            let t = Instant::now();
            let f = load(&path, &Limits::default()).unwrap();
            best = best.min(t.elapsed());
            assert!(f.longest_line > 0);
        }
        println!(
            "load {}: best of 20 {:.2} ms",
            path.file_name().unwrap().to_string_lossy(),
            best.as_secs_f64() * 1000.0
        );
    }
}
