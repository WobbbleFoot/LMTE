mod common;

use std::fs;
use std::path::Path;

use common::{TempDir, mode, set_mode};
use lmte_session::{Settings, Theme, ViewPreference};

fn load_text(dir: &TempDir, text: &[u8]) -> Settings {
    let path = dir.join("settings.ini");
    fs::write(&path, text).unwrap();
    Settings::load_from(&path)
}

fn all_changed() -> Settings {
    Settings {
        theme: Theme::Dark,
        font_family: Some("Noto Serif = Display #1 ;[x]".to_owned()),
        font_size_pt: 13.5,
        word_wrap: false,
        formatting: false,
        view: ViewPreference::Syntax,
        status_bar: false,
        session_restore: false,
    }
}

#[test]
fn defaults_match_the_contract() {
    let d = Settings::default();
    assert_eq!(d.theme, Theme::System);
    assert_eq!(d.font_family, None);
    assert_eq!(d.font_size_pt, 11.0);
    assert!(d.word_wrap && d.formatting && d.status_bar && d.session_restore);
    assert_eq!(d.view, ViewPreference::Formatted);
}

#[test]
fn missing_file_gives_defaults() {
    let dir = TempDir::new("settings-missing");
    assert_eq!(
        Settings::load_from(&dir.join("nope/settings.ini")),
        Settings::default()
    );
}

#[test]
fn round_trip_every_field() {
    let dir = TempDir::new("settings-rt");
    let path = dir.join("settings.ini");
    let s = all_changed();
    s.save_to(&path).unwrap();
    assert_eq!(Settings::load_from(&path), s);

    // Each field on its own, against defaults, so no field is ignored.
    for theme in [Theme::System, Theme::Light, Theme::Dark] {
        let s = Settings {
            theme,
            ..Settings::default()
        };
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
    }
    for view in [ViewPreference::Formatted, ViewPreference::Syntax] {
        let s = Settings {
            view,
            ..Settings::default()
        };
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
    }
    for size in [6.0, 7.25, 11.0, 0.1 + 10.2, 71.999, 72.0] {
        let s = Settings {
            font_size_pt: size,
            ..Settings::default()
        };
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).font_size_pt, size);
    }
    let flips: [fn(&mut Settings); 4] = [
        |s| s.word_wrap = false,
        |s| s.formatting = false,
        |s| s.status_bar = false,
        |s| s.session_restore = false,
    ];
    for flip in flips {
        let mut s = Settings::default();
        flip(&mut s);
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
    }
    for family in [
        "Noto Sans",
        "Ünïcødé 字体",
        "a\\b",
        "x=y",
        "#hash",
        "  padded  ",
    ] {
        let s = Settings {
            font_family: Some(family.to_owned()),
            ..Settings::default()
        };
        s.save_to(&path).unwrap();
        assert_eq!(
            Settings::load_from(&path).font_family.as_deref(),
            Some(family.trim())
        );
    }
}

#[test]
fn saved_file_is_private_and_parent_created() {
    let dir = TempDir::new("settings-mode");
    let path = dir.join("config/lmte/settings.ini");
    Settings::default().save_to(&path).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir.join("config/lmte")), 0o700);
    // An existing loose file is replaced by a private one.
    let loose = dir.join("loose.ini");
    fs::write(&loose, "[settings]\n").unwrap();
    set_mode(&loose, 0o644);
    Settings::default().save_to(&loose).unwrap();
    assert_eq!(mode(&loose), 0o600);
    // No temp files left behind.
    assert_eq!(common::entries(&dir.join("config/lmte")), ["settings.ini"]);
}

#[test]
fn saved_file_is_readable_keyfile_text() {
    let dir = TempDir::new("settings-text");
    let path = dir.join("settings.ini");
    all_changed().save_to(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    for line in [
        "[settings]",
        "theme=dark",
        "font-size=13.5",
        "word-wrap=false",
        "view=syntax",
        "session-restore=false",
    ] {
        assert!(text.lines().any(|l| l == line), "{line} missing in\n{text}");
    }
}

#[test]
fn garbage_values_fall_back_per_key() {
    let dir = TempDir::new("settings-garbage");
    // Every key garbage: all defaults.
    let s = load_text(
        &dir,
        b"[settings]\ntheme=purple\nfont-family=\nfont-size=big\nword-wrap=maybe\n\
          formatting=yes\nview=preview\nstatus-bar=2\nsession-restore=\n",
    );
    assert_eq!(s, Settings::default());

    // Garbage next to valid keys: only the garbage falls back.
    let s = load_text(
        &dir,
        b"[settings]\ntheme=light\nfont-size=nan\nword-wrap=false\nview=nonsense\n\
          status-bar=0\nformatting=FALSE\n",
    );
    assert_eq!(
        s,
        Settings {
            theme: Theme::Light,
            word_wrap: false,
            status_bar: false,
            formatting: false,
            ..Settings::default()
        }
    );
}

#[test]
fn font_size_is_clamped_and_non_finite_is_default() {
    let dir = TempDir::new("settings-size");
    for (value, expect) in [
        ("100", 72.0),
        ("72.0001", 72.0),
        ("5.9", 6.0),
        ("1", 6.0),
        ("0", 6.0),
        ("-12", 6.0),
        ("1e300", 72.0),
        ("12.5", 12.5),
        (" 14 ", 14.0),
        ("nan", 11.0),
        ("NaN", 11.0),
        ("inf", 11.0),
        ("-inf", 11.0),
        ("infinity", 11.0),
        ("1e400", 11.0),
        ("12pt", 11.0),
        ("", 11.0),
        ("0x10", 11.0),
    ] {
        let s = load_text(&dir, format!("[settings]\nfont-size={value}\n").as_bytes());
        assert_eq!(s.font_size_pt, expect, "font-size={value}");
    }
}

#[test]
fn save_normalizes_out_of_range_values() {
    let dir = TempDir::new("settings-normalize");
    let path = dir.join("settings.ini");
    for (size, expect) in [
        (f64::NAN, 11.0),
        (f64::INFINITY, 11.0),
        (500.0, 72.0),
        (2.0, 6.0),
    ] {
        Settings {
            font_size_pt: size,
            ..Settings::default()
        }
        .save_to(&path)
        .unwrap();
        assert_eq!(Settings::load_from(&path).font_size_pt, expect);
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.lines().any(|l| l == format!("font-size={expect}")),
            "{text}"
        );
    }
}

#[test]
fn bad_font_family_is_none_and_never_panics_on_save() {
    let dir = TempDir::new("settings-family");
    let path = dir.join("settings.ini");
    for family in [
        "",
        "   ",
        "a\0b",
        "line\nbreak",
        "tab\there",
        "bell\u{7}",
        "del\u{7f}",
    ] {
        Settings {
            font_family: Some(family.to_owned()),
            ..Settings::default()
        }
        .save_to(&path)
        .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("font-family"), "{family:?} written:\n{text}");
        assert_eq!(Settings::load_from(&path).font_family, None, "{family:?}");
    }
    // Escaped control characters in a hand-edited file are refused on load.
    for value in ["a\\nb", "a\\tb", "\\s", "a\\rb"] {
        let s = load_text(
            &dir,
            format!("[settings]\nfont-family={value}\n").as_bytes(),
        );
        assert_eq!(s.font_family, None, "{value:?}");
    }
    // Saving None removes a family that was set before.
    Settings {
        font_family: Some("Noto Sans".into()),
        ..Settings::default()
    }
    .save_to(&path)
    .unwrap();
    Settings::default().save_to(&path).unwrap();
    assert_eq!(Settings::load_from(&path).font_family, None);
    assert!(!fs::read_to_string(&path).unwrap().contains("font-family"));
}

#[test]
fn unknown_keys_ignored_on_load_and_kept_on_save() {
    let dir = TempDir::new("settings-unknown");
    let path = dir.join("settings.ini");
    fs::write(
        &path,
        "# my comment\n[settings]\ntheme=dark\nfuture-key=42\nfont-size[de]=9\n\n\
         [other-group]\nx=y\n",
    )
    .unwrap();
    let s = Settings::load_from(&path);
    assert_eq!(
        s,
        Settings {
            theme: Theme::Dark,
            ..Settings::default()
        }
    );
    Settings {
        theme: Theme::Light,
        ..s
    }
    .save_to(&path)
    .unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("future-key=42"), "{text}");
    assert!(
        text.contains("[other-group]") && text.contains("x=y"),
        "{text}"
    );
    assert!(text.contains("# my comment"), "{text}");
    assert!(
        text.contains("theme=light") && !text.contains("theme=dark"),
        "{text}"
    );
    assert_eq!(Settings::load_from(&path).theme, Theme::Light);
}

#[test]
fn case_and_spacing_in_values_are_tolerated() {
    let dir = TempDir::new("settings-case");
    let s = load_text(
        &dir,
        b"[settings]\ntheme = Dark  \nview=SYNTAX\nword-wrap = False\nstatus-bar=TRUE\n",
    );
    assert_eq!(s.theme, Theme::Dark);
    assert_eq!(s.view, ViewPreference::Syntax);
    assert!(!s.word_wrap);
    assert!(s.status_bar);
}

#[test]
fn duplicate_key_last_wins() {
    let dir = TempDir::new("settings-dup");
    let s = load_text(&dir, b"[settings]\ntheme=dark\ntheme=light\n");
    assert_eq!(s.theme, Theme::Light);
}

#[test]
fn invalid_utf8_spoils_only_its_value() {
    let dir = TempDir::new("settings-utf8");
    let s = load_text(
        &dir,
        b"[settings]\ntheme=da\xffrk\nfont-family=Fo\xfe\xffnt\nview=syntax\nword-wrap=false\n",
    );
    assert_eq!(s.theme, Theme::System);
    assert_eq!(s.view, ViewPreference::Syntax);
    assert!(!s.word_wrap);
    // The family keeps its readable parts (U+FFFD is not a control character).
    assert_eq!(s.font_family.as_deref(), Some("Fo\u{FFFD}\u{FFFD}nt"));
}

#[test]
fn nul_bytes_do_not_truncate_or_panic() {
    let dir = TempDir::new("settings-nul");
    let s = load_text(&dir, b"[settings]\ntheme=dark\x00junk\nview=syntax\n");
    assert_eq!(s.theme, Theme::System);
    assert_eq!(s.view, ViewPreference::Syntax);
}

#[test]
fn unreadable_files_give_defaults() {
    let dir = TempDir::new("settings-unreadable");
    // Syntax garbage.
    for text in [
        &b"this is not an ini file"[..],
        b"theme=dark\n",
        b"[settings\ntheme=dark\n",
        b"\xff\xfe\x00\x00",
    ] {
        assert_eq!(load_text(&dir, text), Settings::default(), "{text:?}");
    }
    // A directory.
    let d = dir.join("dir.ini");
    fs::create_dir(&d).unwrap();
    assert_eq!(Settings::load_from(&d), Settings::default());
    // Oversized (over 1 MiB) even though it would parse.
    let mut big = b"[settings]\ntheme=dark\n".to_vec();
    big.extend(std::iter::repeat_n(b'\n', 1024 * 1024));
    assert_eq!(load_text(&dir, &big), Settings::default());
    // No read permission.
    let p = dir.join("noperm.ini");
    fs::write(&p, "[settings]\ntheme=dark\n").unwrap();
    set_mode(&p, 0o000);
    if fs::read(&p).is_err() {
        assert_eq!(Settings::load_from(&p), Settings::default());
    }
}

#[test]
fn fifo_is_refused_without_blocking() {
    let dir = TempDir::new("settings-fifo");
    let fifo = dir.join("settings.ini");
    if !common::mkfifo(&fifo) {
        eprintln!("mkfifo unavailable; skipped");
        return;
    }
    let s = common::within(10, move || Settings::load_from(&fifo));
    assert_eq!(s, Settings::default());
}

#[test]
fn symlinked_settings_file_is_followed_on_load() {
    let dir = TempDir::new("settings-link");
    let real = dir.join("real.ini");
    fs::write(&real, "[settings]\ntheme=dark\n").unwrap();
    let link = dir.join("settings.ini");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(Settings::load_from(&link).theme, Theme::Dark);
}

#[test]
fn save_to_unwritable_location_is_an_error() {
    let dir = TempDir::new("settings-ro");
    let ro = dir.join("ro");
    fs::create_dir(&ro).unwrap();
    set_mode(&ro, 0o500);
    if fs::write(ro.join("probe"), b"").is_ok() {
        eprintln!("running with permission override; skipped");
        return;
    }
    assert!(
        Settings::default()
            .save_to(&ro.join("settings.ini"))
            .is_err()
    );
}

#[test]
fn default_path_is_under_config_dir() {
    let p = Settings::default_path();
    assert!(p.ends_with(Path::new("lmte/settings.ini")), "{p:?}");
    assert_eq!(
        p.parent().unwrap().parent().unwrap(),
        glib::user_config_dir()
    );
}
