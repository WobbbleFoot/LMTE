//! Absolute links: allowlist, canonical form, hosts, userinfo, mailto.

mod common;

use common::{assert_external, assert_refused, external, refusal};
use lmte_links::{LinkTarget, MAX_LINK_BYTES, RefusalReason, Scheme, classify, hover_text};

use RefusalReason::*;

#[test]
fn allowlisted_schemes_are_external() {
    assert_external(
        "https://example.com/",
        "https://example.com/",
        Scheme::Https,
    );
    assert_external(
        "http://example.com/a?b=c#d",
        "http://example.com/a?b=c#d",
        Scheme::Http,
    );
    assert_external(
        "mailto:someone@example.com",
        "mailto:someone@example.com",
        Scheme::Mailto,
    );
    assert_external("https://example.com", "https://example.com", Scheme::Https);
    assert_external("http://localhost", "http://localhost", Scheme::Http);
    assert_external(
        "https://example.com/@user",
        "https://example.com/@user",
        Scheme::Https,
    );
    assert_external(
        "https://example.com/search?q=a+b&lang=en#top",
        "https://example.com/search?q=a+b&lang=en#top",
        Scheme::Https,
    );
}

#[test]
fn mixed_case_schemes_and_hosts_are_lowercased() {
    assert_external(
        "HtTpS://Example.COM/Path",
        "https://example.com/Path",
        Scheme::Https,
    );
    assert_external("HTTPS://EXAMPLE.COM", "https://example.com", Scheme::Https);
    assert_external(
        "hTTp://WWW.Example.Org/A?B#C",
        "http://www.example.org/A?B#C",
        Scheme::Http,
    );
    assert_external(
        "MAILTO:Someone@Example.com",
        "mailto:Someone@Example.com",
        Scheme::Mailto,
    );
    assert_external(
        "MailTo:x@y.z?Subject=Hi",
        "mailto:x@y.z?Subject=Hi",
        Scheme::Mailto,
    );
}

#[test]
fn every_other_scheme_is_refused() {
    let cases = [
        ("file:///usr/bin/xterm", "file"),
        ("file:///etc/passwd", "file"),
        ("FILE:///etc/passwd", "file"),
        ("file://host/share", "file"),
        ("file:x.md", "file"),
        ("javascript:alert(1)", "javascript"),
        ("JaVaScRiPt:alert(1)", "javascript"),
        ("javascript:", "javascript"),
        ("data:text/html;base64,PHNjcmlwdD4=", "data"),
        ("data:", "data"),
        ("ssh://-oProxyCommand=calc/x", "ssh"),
        ("smb://host/share/x.md", "smb"),
        ("sftp://host/x.md", "sftp"),
        ("dav://host/x", "dav"),
        ("davs://host/x", "davs"),
        ("ftp://example.com/x", "ftp"),
        ("admin:///etc/shadow", "admin"),
        ("vscode://file/etc/passwd", "vscode"),
        (
            "vnd.ms-excel:ofe|u|https://example.com/x.xls",
            "vnd.ms-excel",
        ),
        ("vnd.x:y", "vnd.x"),
        ("ms-settings:", "ms-settings"),
        ("ms-msdt:/id", "ms-msdt"),
        ("search-ms:query=x", "search-ms"),
        ("steam://run/1", "steam"),
        ("x-scheme-handler:x", "x-scheme-handler"),
        ("C:/x.md", "c"),
        ("c:/Windows/x.md", "c"),
        ("x:y.md", "x"),
        ("X:Y.md", "x"),
        ("jar:https://example.com/x!/y", "jar"),
        ("view-source:https://example.com", "view-source"),
        ("blob:https://example.com/id", "blob"),
        ("ws://example.com", "ws"),
        ("wss://example.com", "wss"),
        ("tel:+123", "tel"),
        ("sms:+123", "sms"),
        ("irc://example.com/x", "irc"),
        ("gopher://example.com", "gopher"),
        ("about:blank", "about"),
        ("help:gnome-help", "help"),
        ("ghelp:x", "ghelp"),
        ("man:ls", "man"),
        ("appstream:org.example", "appstream"),
        ("magnet:?xt=urn:btih:x", "magnet"),
        ("git://example.com/x", "git"),
        ("svn+ssh://example.com/x", "svn+ssh"),
        ("http+unix://%2Frun%2Fx/", "http+unix"),
        ("https.evil:x", "https.evil"),
        ("http-x://example.com", "http-x"),
        ("httpss://example.com", "httpss"),
        ("mailto2:a@b.c", "mailto2"),
    ];
    for (dest, scheme) in cases {
        assert_refused(dest, None, SchemeNotAllowed(scheme.to_owned()));
    }
}

#[test]
fn percent_encoded_schemes_are_not_schemes() {
    let dir = common::TempDir::new("pct-scheme");
    for dest in [
        "java%73cript:alert(1)",
        "%6Aavascript:alert(1)",
        "%6A%61%76%61%73%63%72%69%70%74:alert(1)",
        "%68ttps://example.com/",
        "https%3A//example.com/",
        "https%3a%2f%2fexample.com",
        "mailto%3Aa@b.c",
        "file%3A///etc/passwd",
    ] {
        assert_eq!(refusal(dest, None), NoDocumentFolder, "{dest:?}");
        assert_eq!(
            refusal(dest, Some(dir.path())),
            NotAnOpenableFile,
            "{dest:?}"
        );
    }
}

#[test]
fn control_characters_anywhere_are_refused() {
    let base = "https://example.com/path?q=1#frag";
    let controls = [
        '\0', '\u{1}', '\u{8}', '\t', '\n', '\u{B}', '\u{C}', '\r', '\u{1B}', '\u{1F}', '\u{7F}',
        '\u{80}', '\u{85}', '\u{9B}', '\u{9F}',
    ];
    for c in controls {
        for at in [0, 3, 5, 6, 8, 12, 20, 23, 28, base.len()] {
            let mut s = base.to_owned();
            s.insert(at, c);
            assert_refused(&s, None, ForbiddenCharacters);
        }
        for s in [
            format!("java{c}script:alert(1)"),
            format!("x{c}.md"),
            format!("#a{c}b"),
            format!("mailto:a@b.c{c}"),
        ] {
            assert_refused(&s, None, ForbiddenCharacters);
        }
    }
}

#[test]
fn whitespace_of_any_kind_is_refused() {
    let spaces = [
        ' ', '\u{A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}',
        '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    for c in spaces {
        for s in [
            format!("https://exa{c}mple.com/"),
            format!("https://example.com/a{c}b"),
            format!("{c}https://example.com/"),
            format!("https://example.com/{c}"),
            format!("mailto:a@b.c?subject=a{c}b"),
            format!("My{c}File.md"),
            format!("#a{c}b"),
        ] {
            assert_refused(&s, None, ForbiddenCharacters);
        }
    }
}

#[test]
fn backslashes_are_refused() {
    for s in [
        "https://example.com\\@evil.com/",
        "https:\\\\evil.com\\",
        "https://example.com/a\\b",
        "\\\\host\\share\\x.md",
        "C:\\x.md",
        "..\\x.md",
        "/\\evil.com/x.md",
        "#a\\b",
    ] {
        assert_refused(s, None, ForbiddenCharacters);
    }
}

#[test]
fn bidi_controls_are_refused_raw() {
    let bidi = [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ];
    for c in bidi {
        for s in [
            format!("https://example.com/{c}fdp.exe"),
            format!("https://exa{c}mple.com/"),
            format!("https://example.com/#{c}x"),
            format!("{c}https://example.com/"),
            format!("mailto:a{c}@b.c"),
            format!("notes{c}dm.md"),
            format!("#{c}x"),
        ] {
            assert_refused(&s, None, ForbiddenCharacters);
        }
    }
}

#[test]
fn invisible_format_characters_are_refused_raw() {
    for c in [
        '\u{200B}',
        '\u{200C}',
        '\u{200D}',
        '\u{2060}',
        '\u{FEFF}',
        '\u{00AD}',
        '\u{E0041}',
        '\u{E007F}',
        '\u{FE0F}',
        '\u{180E}',
        '\u{3164}',
    ] {
        assert_refused(
            &format!("https://exa{c}mple.com/"),
            None,
            ForbiddenCharacters,
        );
        assert_refused(
            &format!("https://example.com/{c}"),
            None,
            ForbiddenCharacters,
        );
    }
}

#[test]
fn encoded_bidi_in_a_path_stays_encoded_in_the_canonical_uri() {
    // Launching percent-encoded bytes is fine; what matters is that the
    // string shown and launched never holds the raw control.
    let (uri, _) = external("https://example.com/%e2%80%aefdp.exe");
    assert_eq!(uri, "https://example.com/%E2%80%AEfdp.exe");
    assert!(!uri.contains('\u{202E}'));
}

#[test]
fn encoded_bidi_or_controls_in_a_host_are_refused() {
    for s in [
        "https://ex%E2%80%AEample.com/",
        "https://ex%E2%80%8Bample.com/",
        "https://ex%00ample.com/",
        "https://ex%0Aample.com/",
        "https://exa%20mple.com/",
        "https://exa%C2%A0mple.com/",
        "https://example.com%EF%BB%BF/",
        "https://ex%e2%80%aeample.com:443/x",
        "HTTP://%E2%80%8Bexample.com",
    ] {
        assert_refused(s, None, ForbiddenCharacters);
    }
    // The same bytes in the path, query or fragment stay encoded and are
    // harmless there.
    let (uri, _) = external("https://example.com/%E2%80%8B?q=%00#%0A");
    assert_eq!(uri, "https://example.com/%E2%80%8B?q=%00#%0A");
}

#[test]
fn punycode_that_decodes_to_hidden_characters_is_refused() {
    // Punycode is deterministic: these ACE labels decode to "ex⠀ample"
    // (U+2800 braille blank), "ex\u{1160}ample" (Hangul filler) and
    // "ex\u{115F}ample", all of which draw nothing.
    for ace in [
        "xn--example-nb0e.com",
        "xn--example-rh2a.com",
        "xn--example-jh2a.com",
    ] {
        assert_refused(&format!("https://{ace}/"), None, ForbiddenCharacters);
    }
    // Some GLib versions convert a bidi label, newer ones refuse it; either
    // way its ACE form must not pass.
    if let Some(ace) = glib::hostname_to_ascii("ex\u{202E}ample.com") {
        let reason = refusal(&format!("https://{ace}/"), None);
        assert!(
            matches!(reason, Malformed | ForbiddenCharacters),
            "{reason:?}"
        );
    }
}

#[test]
fn length_limit_is_2083_bytes() {
    let prefix = "https://example.com/";
    let exact = format!("{prefix}{}", "a".repeat(MAX_LINK_BYTES - prefix.len()));
    assert_eq!(exact.len(), MAX_LINK_BYTES);
    assert_external(&exact, &exact, Scheme::Https);

    let over = format!("{exact}a");
    assert_refused(&over, None, TooLong);

    let megabyte = format!("{prefix}{}", "a".repeat(1 << 20));
    assert_refused(&megabyte, None, TooLong);
    assert_refused(&format!("mailto:{}", "a".repeat(1 << 20)), None, TooLong);
    assert_refused(&format!("{}.md", "a".repeat(1 << 20)), None, TooLong);
    assert_refused(&format!("#{}", "a".repeat(1 << 20)), None, TooLong);
    assert_refused(
        &format!("javascript:{}", "a".repeat(1 << 20)),
        None,
        TooLong,
    );
}

#[test]
fn canonical_form_longer_than_the_limit_is_refused() {
    // 'ü' is 2 bytes raw but 6 once percent-encoded.
    let prefix = "https://example.com/";
    let n = (MAX_LINK_BYTES - prefix.len()) / 2;
    let dest = format!("{prefix}{}", "ü".repeat(n));
    assert!(dest.len() <= MAX_LINK_BYTES);
    assert_refused(&dest, None, TooLong);

    // Short enough even after encoding.
    let ok = format!("{prefix}{}", "ü".repeat(100));
    let (uri, _) = external(&ok);
    assert_eq!(uri, format!("{prefix}{}", "%C3%BC".repeat(100)));
}

#[test]
fn userinfo_is_refused() {
    for s in [
        "https://user@example.com/",
        "https://user:password@example.com/",
        "https://@example.com/",
        "https://:@example.com/",
        "https://example.com@evil.com/",
        "https://example.com:443@evil.com/",
        "http://user%40example.com@evil.com/",
        "HTTPS://USER@EXAMPLE.COM",
        "https://a@b@evil.com/",
        "mailto://user@example.com",
    ] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn encoded_delimiters_in_hosts_are_refused() {
    for s in [
        "https://good.com%40evil.com/",
        "https://good.com%2F.evil.com/",
        "https://good.com%3A80/",
        "https://good.com%3F.evil.com/",
        "https://good.com%23.evil.com/",
        "https://good.com%25/",
    ] {
        assert_refused(s, None, Malformed);
    }
    // Encoded ordinary letters are just letters.
    assert_external(
        "https://%65xample.com/",
        "https://example.com/",
        Scheme::Https,
    );
}

#[test]
fn http_without_a_host_is_refused() {
    for s in [
        "http:",
        "https:",
        "https:example.com",
        "https:/example.com",
        "https:///path",
        "https:////evil.com",
        "http://",
        "http://:80/",
        "https://?x",
        "https://#x",
        "HTTP:x",
    ] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn ports() {
    assert_external(
        "https://example.com:8443/x",
        "https://example.com:8443/x",
        Scheme::Https,
    );
    assert_external(
        "http://localhost:8080",
        "http://localhost:8080",
        Scheme::Http,
    );
    assert_external(
        "http://127.0.0.1:65535/",
        "http://127.0.0.1:65535/",
        Scheme::Http,
    );
    assert_external(
        "https://example.com:080/",
        "https://example.com:80/",
        Scheme::Https,
    );
    assert_external(
        "https://example.com:/",
        "https://example.com/",
        Scheme::Https,
    );
    for s in [
        "https://example.com:99999/",
        "https://example.com:65536/",
        "https://example.com:-1/",
        "https://example.com:abc/",
        "https://example.com:80:90/",
        "https://example.com:1e3/",
        "https://example.com:+80/",
    ] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn ipv6_literals() {
    assert_external("http://[::1]:8080/x", "http://[::1]:8080/x", Scheme::Http);
    assert_external(
        "http://[2001:DB8::1]/",
        "http://[2001:db8::1]/",
        Scheme::Http,
    );
    assert_external(
        "https://[::ffff:127.0.0.1]/",
        "https://[::ffff:127.0.0.1]/",
        Scheme::Https,
    );
    assert_external(
        "https://[2001:db8:0:0:0:0:0:1]:443/a",
        "https://[2001:db8:0:0:0:0:0:1]:443/a",
        Scheme::Https,
    );
    for s in [
        "http://[fe80::1%25eth0]/",
        "http://[fe80::1%eth0]/",
        "http://[::1/",
        "http://::1/",
        "http://[v1.x]/",
        "http://[1.2.3.4]/",
        "http://[::g]/",
        "http://[]/",
        "http://[::1]x/",
    ] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn ipv4_and_numeric_hosts() {
    assert_external("http://127.0.0.1/", "http://127.0.0.1/", Scheme::Http);
    assert_external(
        "http://192.168.1.1:8080/x",
        "http://192.168.1.1:8080/x",
        Scheme::Http,
    );
    // Forms a browser would read as an IPv4 address but that do not look
    // like one on hover.
    for s in [
        "http://2130706433/",
        "http://0x7f.0.0.1/",
        "http://0x7f000001/",
        "http://017700000001/",
        "http://127.1/",
        "http://010.0.0.1/",
        "http://256.1.1.1/",
        "http://1.2.3.4./",
        "http://example.123/",
        "http://example.0x1f/",
    ] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn idn_hosts_become_punycode() {
    assert_external(
        "https://bücher.example/",
        "https://xn--bcher-kva.example/",
        Scheme::Https,
    );
    assert_external(
        "https://BÜCHER.example/",
        "https://xn--bcher-kva.example/",
        Scheme::Https,
    );
    // Ideographic full stop is a label separator in IDNA.
    assert_external(
        "https://bücher\u{3002}example/",
        "https://xn--bcher-kva.example/",
        Scheme::Https,
    );
    assert_external(
        "https://xn--bcher-kva.example/",
        "https://xn--bcher-kva.example/",
        Scheme::Https,
    );
    assert_external(
        "https://例え.テスト/",
        "https://xn--r8jz45g.xn--zckzah/",
        Scheme::Https,
    );
    // Fullwidth letters fold to ASCII; the hover shows what is launched.
    assert_external(
        "https://ｅｘａｍｐｌｅ.com/",
        "https://example.com/",
        Scheme::Https,
    );
    // Non-ASCII path, query and fragment are percent-encoded.
    assert_external(
        "https://bücher.example/ü?q=ü#ü",
        "https://xn--bcher-kva.example/%C3%BC?q=%C3%BC#%C3%BC",
        Scheme::Https,
    );
}

#[test]
fn hosts_failing_idna_or_dns_rules_are_refused() {
    let long_unicode_label = format!("https://{}.example/", "ü".repeat(70));
    let long_ascii_label = format!("https://{}.com/", "a".repeat(64));
    let long_name = format!("https://{}/", vec!["a".repeat(63); 4].join("."));
    for s in [
        "https://xn--bücher.example/",
        long_unicode_label.as_str(),
        long_ascii_label.as_str(),
        long_name.as_str(),
        "https://xn--zz.example/",
        "https://a..b/",
        "https://.example.com/",
        "https://example.com../",
        "https://exa!mple.com/",
        "https://exa$mple.com/",
        "https://exa'mple.com/",
        "https://exa*mple.com/",
        "https://[example.com]/",
    ] {
        assert_refused(s, None, Malformed);
    }
    // 63-byte labels are fine.
    let max_label = format!("https://{}.com/", "a".repeat(63));
    assert_external(&max_label, &max_label, Scheme::Https);
}

#[test]
fn percent_encoding_is_normalized_not_reinterpreted() {
    assert_external(
        "https://example.com/%7euser/%c3%bc/%2f/%3F",
        "https://example.com/~user/%C3%BC/%2F/%3F",
        Scheme::Https,
    );
    // Reserved characters stay encoded: %2F is not a path separator, %23
    // does not start a fragment, %3F does not start a query.
    assert_external(
        "https://example.com/a%2Fb",
        "https://example.com/a%2Fb",
        Scheme::Https,
    );
    assert_external(
        "https://example.com/a%23b",
        "https://example.com/a%23b",
        Scheme::Https,
    );
    assert_external(
        "https://example.com/a%3Fb",
        "https://example.com/a%3Fb",
        Scheme::Https,
    );
    // Double encoding is decoded at most to its unreserved letters.
    assert_external(
        "https://example.com/%2541",
        "https://example.com/%2541",
        Scheme::Https,
    );
    for s in [
        "https://example.com/%",
        "https://example.com/%zz",
        "https://example.com/%4",
        "https://example.com/?q=%",
        "https://example.com/#%g0",
        "mailto:a@b.c?subject=%",
    ] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn canonical_uri_is_a_fixed_point() {
    for dest in [
        "HtTpS://Example.COM/Path",
        "https://bücher.example/ü?q=ü#ü",
        "https://example.com/%7euser/%c3%bc",
        "http://[2001:DB8::1]:8080/",
        "https://example.com:080/",
        "MAILTO:jöhn@example.com?subject=Grüße",
        "https://example.com#a#b",
        "https://example.com/{x}|^`",
        "https://ｅｘａｍｐｌｅ.com/",
    ] {
        let (uri, scheme) = external(dest);
        assert_external(&uri, &uri, scheme);
        assert!(uri.bytes().all(|b| b.is_ascii_graphic()), "{uri:?}");
        // GLib's own reading of the canonical string agrees on every part.
        let parsed = glib::Uri::parse(&uri, glib::UriFlags::ENCODED).expect("canonical parses");
        assert_eq!(parsed.to_str().as_str(), uri);
        assert_eq!(parsed.userinfo(), None);
        assert_eq!(parsed.scheme().as_str(), scheme.as_str());
    }
}

#[test]
fn mailto_without_attachments_is_external() {
    assert_external(
        "mailto:a@example.com?subject=Hi%20there&body=x",
        "mailto:a@example.com?subject=Hi%20there&body=x",
        Scheme::Mailto,
    );
    assert_external("mailto:", "mailto:", Scheme::Mailto);
    assert_external("mailto:?to=a@b.c", "mailto:?to=a@b.c", Scheme::Mailto);
    assert_external("mailto:a@b.c,d@e.f", "mailto:a@b.c,d@e.f", Scheme::Mailto);
    assert_external(
        "mailto:attach@example.com",
        "mailto:attach@example.com",
        Scheme::Mailto,
    );
    assert_external(
        "mailto:a@b.c?subject=attachments",
        "mailto:a@b.c?subject=attachments",
        Scheme::Mailto,
    );
    assert_external(
        "mailto:a@b.c?body=line1%0D%0Aline2",
        "mailto:a@b.c?body=line1%0D%0Aline2",
        Scheme::Mailto,
    );
    assert_external(
        "mailto:jöhn@example.com",
        "mailto:j%C3%B6hn@example.com",
        Scheme::Mailto,
    );
}

#[test]
fn mailto_with_attachment_parameters_is_refused() {
    for s in [
        "mailto:?attach=/etc/passwd",
        "mailto:a@b.c?attach=/etc/passwd",
        "mailto:a@b.c?attachment=/etc/passwd",
        "mailto:a@b.c?Attach=x",
        "mailto:a@b.c?ATTACHMENT=x",
        "MAILTO:A@B.C?ATTACH=/etc/passwd",
        "mailto:a@b.c?subject=x&attach=~/.ssh/id_rsa",
        "mailto:a@b.c?subject=x;attach=y",
        "mailto:a@b.c?%61ttach=y",
        "mailto:a@b.c?%41TTACH=y",
        "mailto:a@b.c?att%61ch=y",
        "mailto:a@b.c?att%2561ch=y",
        "mailto:a@b.c?%25252561ttach=y",
        "mailto:a@b.c%3Fattach=y",
        "mailto:a@b.c%3fattach=y",
        "mailto:a@b.c?subject=x%26attach%3Dy",
        "mailto:a@b.c?x-attach=y",
        "mailto:a@b.c?attach",
        "mailto:a@b.c?att%00ach=y",
        "mailto:a@b.c?attach=file:///etc/passwd&subject=hi",
        "mailto:?to=a@b.c&attachment=x#frag",
        // Bad encoding elsewhere must not hide the attachment.
        "mailto:a@b.c?attach=/etc/passwd&x=%",
    ] {
        assert_refused(s, None, MailtoAttachment);
    }
}

#[test]
fn mailto_parameters_that_read_a_local_file_are_refused() {
    // Claws Mail reads the file named by `insert=` into the message body.
    for s in [
        "mailto:x@example.com?insert=/home/user/.ssh/id_ed25519",
        "mailto:?insert=%2Fetc%2Fpasswd",
        "MAILTO:x@example.com?subject=hi&INSERT=~/.gnupg/secring.gpg",
        "mailto:a@b.c?%69nsert=/etc/passwd",
        "mailto:a@b.c?ins%2565rt=/etc/passwd",
        "mailto:a@b.c?subject=x;insert=y",
        "mailto:a@b.c%3Finsert=/etc/passwd",
        "mailto:a@b.c?body=x%26insert%3D/etc/passwd",
        // A fragment does not end the parameters for mail clients.
        "mailto:a@b.c?subject=x#&insert=/etc/passwd",
    ] {
        assert_refused(s, None, MailtoAttachment);
    }
}

#[test]
fn mailto_fields_outside_the_allowlist_are_refused() {
    for s in [
        "mailto:a@b.c?from=boss@example.com",
        "mailto:a@b.c?x-foo=y",
        "mailto:a@b.c?subject=x&html-body=%3Cb%3E",
        "mailto:a@b.c?=x",
        "mailto:a@b.c?subject=x#&from=y",
        "mailto:a@b.c?sub%6Bect=x",
        "mailto:a@b.c?subject%3Dx",
    ] {
        assert_refused(s, None, MailtoField);
    }
}

#[test]
fn mailto_allowlisted_fields_pass_in_any_case_and_encoding() {
    for (s, canonical) in [
        (
            "mailto:a@b.c?cc=d@e.f&bcc=g@h.i&subject=Hi&body=x&in-reply-to=%3Cid@x%3E",
            "mailto:a@b.c?cc=d@e.f&bcc=g@h.i&subject=Hi&body=x&in-reply-to=%3Cid@x%3E",
        ),
        ("mailto:?To=a@b.c&CC=d@e.f", "mailto:?To=a@b.c&CC=d@e.f"),
        ("mailto:a@b.c?%73ubject=x", "mailto:a@b.c?subject=x"),
        (
            "mailto:a@b.c?subject=x&&body=y",
            "mailto:a@b.c?subject=x&&body=y",
        ),
        (
            "mailto:a@b.c?body=insert%20coin",
            "mailto:a@b.c?body=insert%20coin",
        ),
        ("mailto:insert@example.com", "mailto:insert@example.com"),
        ("mailto:a@b.c?subject", "mailto:a@b.c?subject"),
        ("mailto:a@b.c?sub%6aect=x", "mailto:a@b.c?subject=x"),
    ] {
        assert_external(s, canonical, Scheme::Mailto);
    }
}

#[test]
fn mailto_with_an_authority_is_refused() {
    for s in ["mailto://host/x", "mailto://a@b", "mailto:////x"] {
        assert_refused(s, None, Malformed);
    }
}

#[test]
fn refused_display_is_plain_and_visible() {
    match classify("javascript:alert(1)", None) {
        LinkTarget::Refused { display, .. } => assert_eq!(display, "javascript:alert(1)"),
        other => panic!("{other:?}"),
    }
    match classify("https://example.com/\u{202E}gpj.exe", None) {
        LinkTarget::Refused { display, .. } => {
            assert_eq!(display, "https://example.com/%E2%80%AEgpj.exe");
        }
        other => panic!("{other:?}"),
    }
    match classify("java\nscript:alert(1)", None) {
        LinkTarget::Refused { display, .. } => assert_eq!(display, "java%0Ascript:alert(1)"),
        other => panic!("{other:?}"),
    }
    let megabyte = format!("https://example.com/{}", "a".repeat(1 << 20));
    match classify(&megabyte, None) {
        LinkTarget::Refused { display, reason } => {
            assert_eq!(reason, TooLong);
            assert!(display.ends_with('…'));
            assert!(display.len() <= MAX_LINK_BYTES + 3, "{}", display.len());
            assert!(megabyte.starts_with(display.trim_end_matches('…')));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn hover_text_shows_the_canonical_target() {
    assert_eq!(
        hover_text(&classify("HTTPS://Bücher.Example/x", None)),
        "Ctrl+click to open https://xn--bcher-kva.example/x"
    );
    assert_eq!(
        hover_text(&classify("#intro", None)),
        "Ctrl+click to go to #intro"
    );
    assert_eq!(
        hover_text(&classify("javascript:alert(1)", None)),
        "Blocked: \"javascript:\" links are not opened"
    );
    assert_eq!(
        hover_text(&classify("mailto:?attach=/etc/passwd", None)),
        "Blocked: mail link with an attachment"
    );
    assert_eq!(
        hover_text(&classify("x.md", None)),
        "Save the document to open local links"
    );
    // A huge scheme name does not make a huge tooltip.
    let long_scheme = format!("{}:x", "a".repeat(1000));
    let text = hover_text(&classify(&long_scheme, None));
    assert!(text.len() < 80, "{text}");
    assert!(text.contains('…'));
    // describe() never leaks hidden characters, even for hand-made reasons.
    let made = RefusalReason::SchemeNotAllowed("a\u{202E}b".into()).describe();
    assert!(!made.contains('\u{202E}'), "{made:?}");
}
