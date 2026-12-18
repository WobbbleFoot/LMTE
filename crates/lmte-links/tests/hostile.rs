//! The hostile-link corpus from the design doc ("Links"), and randomized
//! invariants over generated destinations.

mod common;

use common::{TempDir, XorShift, refusal};
use lmte_links::{LinkTarget, MAX_LINK_BYTES, RefusalReason, Scheme, classify};

use RefusalReason::*;

/// Files the relative entries of the corpus point at, so that a refusal
/// comes from the rules and not from a missing file.
fn corpus_dir() -> TempDir {
    let t = TempDir::new("corpus");
    for name in ["x.sh", "x.desktop", "x.md", "y.md", "README.md"] {
        t.file(name);
    }
    t
}

#[test]
fn design_doc_hostile_corpus_is_never_activatable() {
    let t = corpus_dir();
    let megabyte_url = format!("https://example.com/{}", "a".repeat(1 << 20));
    let corpus: Vec<(String, RefusalReason)> = vec![
        (
            "file:///usr/bin/xterm".into(),
            SchemeNotAllowed("file".into()),
        ),
        (
            "file:///usr/bin/gnome-calculator".into(),
            SchemeNotAllowed("file".into()),
        ),
        ("file://host/share".into(), SchemeNotAllowed("file".into())),
        ("//host/x.md".into(), NetworkPath),
        ("x:y.md".into(), SchemeNotAllowed("x".into())),
        ("C:/x.md".into(), SchemeNotAllowed("c".into())),
        ("./x.sh".into(), NotAnOpenableFile),
        ("./x.desktop".into(), NotAnOpenableFile),
        ("x.md?q=1".into(), RelativeQuery),
        (
            "ssh://-oProxyCommand=gnome-calculator/x".into(),
            SchemeNotAllowed("ssh".into()),
        ),
        (
            "ssh://-oProxyCommand=calc".into(),
            SchemeNotAllowed("ssh".into()),
        ),
        ("mailto:?attach=/etc/passwd".into(), MailtoAttachment),
        ("mailto:?attach=~/.ssh/id_ed25519".into(), MailtoAttachment),
        ("javascript:".into(), SchemeNotAllowed("javascript".into())),
        (
            "javascript:alert(1)".into(),
            SchemeNotAllowed("javascript".into()),
        ),
        ("data:".into(), SchemeNotAllowed("data".into())),
        (
            "data:text/html,<script>alert(1)</script>".into(),
            SchemeNotAllowed("data".into()),
        ),
        // Mixed case.
        (
            "JaVaScRiPt:alert(1)".into(),
            SchemeNotAllowed("javascript".into()),
        ),
        (
            "FiLe:///usr/bin/xterm".into(),
            SchemeNotAllowed("file".into()),
        ),
        ("MAILTO:?ATTACH=/etc/passwd".into(), MailtoAttachment),
        // Claws Mail's insert= reads a local file into the message body.
        (
            "mailto:x@example.com?insert=/home/user/.ssh/id_ed25519".into(),
            MailtoAttachment,
        ),
        ("mailto:?insert=%2Fetc%2Fpasswd".into(), MailtoAttachment),
        (
            "MAILTO:x@example.com?subject=hi&INSERT=~/.gnupg/secring.gpg".into(),
            MailtoAttachment,
        ),
        // Percent-encoded schemes are relative paths to missing files.
        ("java%73cript:alert(1)".into(), NotAnOpenableFile),
        ("%66ile:///usr/bin/xterm".into(), NotAnOpenableFile),
        ("%68ttps://example.com/".into(), NotAnOpenableFile),
        // Embedded newlines and tabs.
        ("java\nscript:alert(1)".into(), ForbiddenCharacters),
        ("java\tscript:alert(1)".into(), ForbiddenCharacters),
        ("https://exa\nmple.com/".into(), ForbiddenCharacters),
        (
            "https://example.com/\r\nSet-Cookie:x".into(),
            ForbiddenCharacters,
        ),
        ("x.md\n".into(), ForbiddenCharacters),
        ("\thttps://example.com/".into(), ForbiddenCharacters),
        // Bidi overrides.
        (
            "https://example.com/\u{202E}gpj.exe".into(),
            ForbiddenCharacters,
        ),
        ("\u{202E}dm.hs".into(), ForbiddenCharacters),
        (
            "https://example.com/\u{2066}x\u{2069}".into(),
            ForbiddenCharacters,
        ),
        ("notes\u{200F}.md".into(), ForbiddenCharacters),
        // A 1 MB URL.
        (megabyte_url, TooLong),
        // Non-ASCII hosts that fail IDNA.
        ("https://xn--bücher.example/".into(), Malformed),
        (format!("https://{}.example/", "ü".repeat(70)), Malformed),
        // Remote filesystems and other handlers.
        (
            "smb://host/share/x.md".into(),
            SchemeNotAllowed("smb".into()),
        ),
        ("sftp://host/x.md".into(), SchemeNotAllowed("sftp".into())),
        ("dav://host/x.md".into(), SchemeNotAllowed("dav".into())),
        (
            "admin:///etc/shadow".into(),
            SchemeNotAllowed("admin".into()),
        ),
        (
            "vscode://file/etc/passwd".into(),
            SchemeNotAllowed("vscode".into()),
        ),
        (
            "vnd.ms-word:ofe|u|https://x/y.doc".into(),
            SchemeNotAllowed("vnd.ms-word".into()),
        ),
        // Phishing through userinfo.
        ("https://bank.example@evil.example/".into(), Malformed),
        // Backslashes.
        (
            "https://example.com\\@evil.example/".into(),
            ForbiddenCharacters,
        ),
        ("\\\\host\\share\\x.md".into(), ForbiddenCharacters),
    ];
    for (dest, expected) in &corpus {
        assert_eq!(&refusal(dest, Some(t.path())), expected, "{dest:?}");
        // Without a folder the same links are refused too (relative ones
        // for lack of a folder, unless an earlier rule caught them).
        assert!(!classify(dest, None).is_activatable(), "{dest:?}");
    }
}

#[test]
fn non_ascii_hosts_are_shown_and_launched_as_punycode() {
    for (dest, uri) in [
        ("https://bücher.example/", "https://xn--bcher-kva.example/"),
        (
            "https://пример.испытание/",
            "https://xn--e1afmkfd.xn--80akhbyknj4f/",
        ),
        ("http://münchen.de/x", "http://xn--mnchen-3ya.de/x"),
    ] {
        assert_eq!(
            classify(dest, None),
            LinkTarget::External {
                uri: uri.into(),
                scheme: if uri.starts_with("https") {
                    Scheme::Https
                } else {
                    Scheme::Http
                },
            },
            "{dest:?}"
        );
    }
}

const TOKENS: &[&str] = &[
    "http",
    "https",
    "HTTPS",
    "HtTp",
    "mailto",
    "MAILTO",
    "javascript",
    "file",
    "c",
    "x",
    ":",
    "//",
    "/",
    "?",
    "#",
    "&",
    ";",
    "=",
    "@",
    "[",
    "]",
    "%",
    "%2",
    "%25",
    "%41",
    "%7e",
    "%E2%80%AE",
    "%E2%80%8B",
    "%00",
    "%0A",
    "%20",
    "%3A",
    "%2F",
    "%40",
    "%3F",
    "%FF",
    "attach",
    "ATTACH",
    "%61ttach",
    "att%2561ch",
    "attachment",
    "example.com",
    "EXAMPLE.COM",
    "bücher",
    "xn--bcher-kva",
    "xn--",
    "xn--zz",
    "127.0.0.1",
    "::1",
    "[::1]",
    "0x7f",
    "2130706433",
    ".",
    "..",
    "-",
    "_",
    "a",
    "Z",
    "9",
    ":8080",
    ":99999",
    "ü",
    "例",
    "\u{202E}",
    "\u{200B}",
    "\u{FEFF}",
    "\n",
    "\t",
    " ",
    "\\",
    "\0",
    "user",
    "x.md",
    "x.sh",
    "y.md",
    "README.md",
    "~",
    "+",
    "!",
    "'",
    "(",
    ")",
    "*",
    "{",
    "}",
    "|",
    "^",
    "`",
    "\"",
    "<",
    ">",
];

fn random_destination(rng: &mut XorShift) -> String {
    let mut s = String::new();
    // Bias towards allowlisted prefixes so the External path is exercised.
    match rng.below(6) {
        0 => s.push_str("https://"),
        1 => s.push_str("http://"),
        2 => s.push_str("mailto:"),
        _ => {}
    }
    for _ in 0..rng.below(12) {
        s.push_str(TOKENS[rng.below(TOKENS.len())]);
    }
    s
}

/// The attachment rule restated independently: decode until stable, then no
/// parameter name may contain "attach".
fn oracle_has_attach(uri: &str) -> bool {
    fn decode(b: &[u8]) -> Vec<u8> {
        let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%'
                && i + 2 < b.len()
                && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
            {
                out.push(h * 16 + l);
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        out
    }
    let mut b = uri.as_bytes().to_vec();
    loop {
        let n = decode(&b);
        if n == b {
            break;
        }
        b = n;
    }
    let text = String::from_utf8_lossy(&b).to_lowercase();
    text.split(['?', '&', ';']).skip(1).any(|p| {
        p.split('=')
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .contains("attach")
    })
}

fn check_invariants(dest: &str, target: &LinkTarget, doc_dir: Option<&std::path::Path>) {
    match target {
        LinkTarget::External { uri, scheme } => {
            assert!(dest.len() <= MAX_LINK_BYTES, "{dest:?}");
            assert!(uri.len() <= MAX_LINK_BYTES, "{dest:?} -> {uri:?}");
            assert!(
                uri.bytes().all(|b| b.is_ascii_graphic() && b != b'\\'),
                "{dest:?} -> {uri:?}"
            );
            let prefix = match scheme {
                Scheme::Http => "http://",
                Scheme::Https => "https://",
                Scheme::Mailto => "mailto:",
            };
            assert!(uri.starts_with(prefix), "{dest:?} -> {uri:?}");
            if *scheme == Scheme::Mailto {
                assert!(!uri.starts_with("mailto://"), "{dest:?} -> {uri:?}");
                assert!(!oracle_has_attach(uri), "{dest:?} -> {uri:?}");
                assert!(!oracle_has_attach(dest), "{dest:?} -> {uri:?}");
            }
            // GLib agrees on the parts, and the canonical string is stable.
            let parsed = glib::Uri::parse(uri, glib::UriFlags::ENCODED)
                .unwrap_or_else(|e| panic!("{dest:?} -> {uri:?}: {e}"));
            assert_eq!(parsed.to_str().as_str(), uri.as_str());
            assert_eq!(parsed.userinfo(), None, "{dest:?} -> {uri:?}");
            assert_eq!(parsed.scheme().as_str(), scheme.as_str());
            if *scheme != Scheme::Mailto {
                let host = parsed.host().expect("http(s) has a host");
                assert!(!host.is_empty(), "{dest:?} -> {uri:?}");
                assert!(
                    host.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'.' | b'-' | b'_' | b':')),
                    "{dest:?} -> host {host:?}"
                );
            }
            assert_eq!(&classify(uri, None), target, "not a fixed point: {dest:?}");
        }
        LinkTarget::LocalFile { path, fragment } => {
            assert!(doc_dir.is_some(), "{dest:?}");
            assert!(path.is_absolute());
            assert!(
                std::fs::metadata(path).is_ok_and(|m| m.is_file()),
                "{path:?}"
            );
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            assert!(
                matches!(ext.as_deref(), Some("md" | "markdown" | "txt")),
                "{path:?}"
            );
            if let Some(f) = fragment {
                assert!(!f.is_empty());
                assert!(!f.chars().any(|c| c.is_control() || c == '\u{202E}'));
            }
            let before_fragment = dest.split('#').next().unwrap_or("");
            assert!(!before_fragment.contains('?'), "{dest:?}");
        }
        LinkTarget::Anchor { fragment } => {
            assert!(dest.starts_with('#'), "{dest:?}");
            assert!(
                !fragment
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{202E}' | '\u{200B}' | '\u{FEFF}')),
                "{dest:?}"
            );
        }
        LinkTarget::Refused { display, .. } => {
            assert!(
                !display.chars().any(|c| c.is_control()
                    || matches!(c, '\u{202E}' | '\u{200B}' | '\u{FEFF}' | '\n' | '\t')),
                "{dest:?} -> {display:?}"
            );
            if dest.len() <= MAX_LINK_BYTES
                && !dest.contains(['\n', '\t', '\0', '\u{202E}', '\u{200B}', '\u{FEFF}'])
            {
                assert_eq!(display, dest);
            }
        }
    }
}

#[test]
fn randomized_destinations_keep_the_invariants() {
    let mut rng = XorShift::new(0x1A2B_3C4D_5E6F_7081);
    let mut externals = 0;
    for _ in 0..40_000 {
        let dest = random_destination(&mut rng);
        let target = classify(&dest, None);
        if matches!(target, LinkTarget::External { .. }) {
            externals += 1;
        }
        check_invariants(&dest, &target, None);
    }
    // The generator must actually reach the External path.
    assert!(externals > 1_000, "only {externals} External results");
}

#[test]
fn randomized_relative_destinations_keep_the_invariants() {
    let t = TempDir::new("random");
    for name in ["x.md", "y.md", "README.md", "x.sh"] {
        t.file(name);
    }
    t.dir("dir.md");
    let mut rng = XorShift::new(0x0BAD_F00D_DEAD_BEEF);
    let mut locals = 0;
    for _ in 0..5_000 {
        let mut dest = String::new();
        if rng.below(2) == 0 {
            dest.push_str("./");
        }
        for _ in 0..rng.below(4) {
            dest.push_str(["../", "dir.md/", "%2E/", "./", "x"][rng.below(5)]);
        }
        dest.push_str(
            [
                "x.md",
                "y.md",
                "README.md",
                "x.sh",
                "dir.md",
                "%78.md",
                "X.MD",
            ][rng.below(7)],
        );
        for _ in 0..rng.below(3) {
            dest.push_str(TOKENS[rng.below(TOKENS.len())]);
        }
        let target = classify(&dest, Some(t.path()));
        if matches!(target, LinkTarget::LocalFile { .. }) {
            locals += 1;
        }
        check_invariants(&dest, &target, Some(t.path()));
    }
    assert!(locals > 100, "only {locals} LocalFile results");
}
