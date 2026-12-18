mod common;

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use common::{TempDir, XorShift, entries, mode, set_mode};
use lmte_session::{
    Session, SessionLoad, SessionStore, SessionTab, SessionWindow, is_valid_tab_id, new_tab_id,
};

fn store(dir: &TempDir) -> SessionStore {
    SessionStore::open(&dir.join("state/lmte")).unwrap()
}

fn tab(id: &str, path: Option<&str>, has_draft: bool, caret: usize) -> SessionTab {
    SessionTab {
        id: id.to_owned(),
        path: path.map(PathBuf::from),
        has_draft,
        caret,
    }
}

fn loaded(store: &SessionStore) -> Session {
    match store.load() {
        SessionLoad::Loaded(s) => s,
        other => panic!("expected Loaded, got {other:?}"),
    }
}

fn recovered(store: &SessionStore) -> Vec<SessionTab> {
    match store.load() {
        SessionLoad::Unreadable { recovered } => recovered,
        other => panic!("expected Unreadable, got {other:?}"),
    }
}

fn recovered_ids(store: &SessionStore) -> Vec<String> {
    recovered(store).into_iter().map(|t| t.id).collect()
}

fn write_session_ini(store: &SessionStore, text: &str) {
    fs::write(store.dir().join("session.ini"), text).unwrap();
}

fn sample_session() -> Session {
    Session {
        windows: vec![
            SessionWindow {
                tabs: vec![
                    tab("t1", Some("/home/u/PLAN.md"), false, 0),
                    tab("t2", None, true, 17),
                    tab("t3", Some("/home/u/notes.txt"), true, usize::MAX),
                ],
                active: 2,
                width: 1200,
                height: 800,
                maximized: false,
            },
            SessionWindow {
                tabs: vec![tab("w2-a", Some("/tmp/x.md"), false, 3)],
                active: 0,
                width: 640,
                height: 480,
                maximized: true,
            },
        ],
    }
}

// ---- directory and file modes ----

#[test]
fn open_creates_private_dirs() {
    let dir = TempDir::new("open");
    let s = store(&dir);
    assert_eq!(s.dir(), dir.join("state/lmte"));
    assert_eq!(mode(s.dir()), 0o700);
    assert_eq!(mode(&s.dir().join("drafts")), 0o700);
    // Missing parents are private too.
    assert_eq!(mode(&dir.join("state")), 0o700);
}

#[test]
fn open_tightens_loose_existing_dirs() {
    let dir = TempDir::new("open-loose");
    let state = dir.join("lmte");
    fs::create_dir_all(state.join("drafts")).unwrap();
    set_mode(&state, 0o755);
    set_mode(&state.join("drafts"), 0o777);
    SessionStore::open(&state).unwrap();
    assert_eq!(mode(&state), 0o700);
    assert_eq!(mode(&state.join("drafts")), 0o700);
    // A too-strict mode (no write) is fixed as well, so the store works.
    set_mode(&state, 0o500);
    let s = SessionStore::open(&state).unwrap();
    assert_eq!(mode(&state), 0o700);
    s.save(&sample_session()).unwrap();
}

#[test]
fn open_refuses_a_file() {
    let dir = TempDir::new("open-file");
    let f = dir.join("lmte");
    fs::write(&f, "x").unwrap();
    assert!(SessionStore::open(&f).is_err());
    assert_eq!(fs::read(&f).unwrap(), b"x");
}

#[test]
fn session_and_drafts_are_0600_and_leave_no_temp_files() {
    let dir = TempDir::new("modes");
    let s = store(&dir);
    s.save(&sample_session()).unwrap();
    s.write_draft("t2", "draft text").unwrap();
    assert_eq!(mode(&s.dir().join("session.ini")), 0o600);
    assert_eq!(mode(&s.dir().join("drafts/t2.md")), 0o600);
    // Rewrites stay private even if someone loosened the file.
    set_mode(&s.dir().join("session.ini"), 0o644);
    set_mode(&s.dir().join("drafts/t2.md"), 0o666);
    s.save(&sample_session()).unwrap();
    s.write_draft("t2", "again").unwrap();
    assert_eq!(mode(&s.dir().join("session.ini")), 0o600);
    assert_eq!(mode(&s.dir().join("drafts/t2.md")), 0o600);
    assert_eq!(entries(s.dir()), ["drafts", "session.ini"]);
    assert_eq!(entries(&s.dir().join("drafts")), ["t2.md"]);
}

// ---- session round trips ----

#[test]
fn fresh_store_is_empty() {
    let dir = TempDir::new("empty");
    assert!(matches!(store(&dir).load(), SessionLoad::Empty));
}

#[test]
fn round_trip_sample() {
    let dir = TempDir::new("rt");
    let s = store(&dir);
    let session = sample_session();
    s.save(&session).unwrap();
    assert_eq!(loaded(&s), session);
    // A second store on the same dir (a relaunch) reads the same.
    assert_eq!(loaded(&SessionStore::open(s.dir()).unwrap()), session);
}

#[test]
fn round_trip_empty_session_and_empty_window() {
    let dir = TempDir::new("rt-empty");
    let s = store(&dir);
    s.save(&Session::default()).unwrap();
    assert_eq!(loaded(&s), Session::default());
    let one_empty = Session {
        windows: vec![SessionWindow::default()],
    };
    s.save(&one_empty).unwrap();
    assert_eq!(loaded(&s), one_empty);
}

#[test]
fn round_trip_many_windows() {
    let dir = TempDir::new("rt-many");
    let s = store(&dir);
    let mut rng = XorShift(0xDEAD_BEEF_CAFE_F00D);
    let mut ids = HashSet::new();
    let mut windows = Vec::new();
    for w in 0..25 {
        let n = rng.below(12);
        let tabs: Vec<SessionTab> = (0..n)
            .map(|t| {
                let id = format!("w{w}-t{t}-{}", rng.next() % 1000);
                assert!(ids.insert(id.clone()));
                SessionTab {
                    id,
                    path: rng
                        .coin()
                        .then(|| PathBuf::from(format!("/docs/w{w}/t{t}.md"))),
                    has_draft: rng.coin(),
                    caret: rng.below(1_000_000),
                }
            })
            .collect();
        windows.push(SessionWindow {
            active: if n == 0 { 0 } else { rng.below(n) },
            width: rng.below(4000) as i32,
            height: rng.below(3000) as i32,
            maximized: rng.coin(),
            tabs,
        });
    }
    let session = Session { windows };
    s.save(&session).unwrap();
    let back = loaded(&s);
    assert_eq!(back.windows.len(), 25);
    assert_eq!(back, session);
}

#[test]
fn window_order_is_numeric_not_lexical() {
    // 12 windows: lexical order would put window-10 before window-2.
    let dir = TempDir::new("order");
    let s = store(&dir);
    let session = Session {
        windows: (0..12)
            .map(|w| SessionWindow {
                tabs: vec![tab(&format!("id{w}"), None, false, w)],
                ..SessionWindow::default()
            })
            .collect(),
    };
    s.save(&session).unwrap();
    assert_eq!(loaded(&s), session);
}

#[test]
fn hand_written_groups_in_any_file_order_load_by_index() {
    let dir = TempDir::new("order-hand");
    let s = store(&dir);
    write_session_ini(
        &s,
        "[window-2]\ntabs=1\ntab-0-id=c\n\
         [session]\nwindows=3\nversion=1\n\
         [window-0]\ntabs=1\ntab-0-id=a\n\
         [window-1]\ntabs=0\n",
    );
    let back = loaded(&s);
    let firsts: Vec<Option<&str>> = back
        .windows
        .iter()
        .map(|w| w.tabs.first().map(|t| t.id.as_str()))
        .collect();
    assert_eq!(firsts, [Some("a"), None, Some("c")]);
}

#[test]
fn awkward_utf8_paths_round_trip() {
    let dir = TempDir::new("paths");
    let s = store(&dir);
    let paths = [
        "/home/u/my notes.md",
        "/a=b/c==d.md",
        "/x/line\nbreak.md",
        "/x/\n",
        "\n/leading-newline",
        "/x/cr\rhere",
        "/x/crlf\r\n",
        "/x/tab\there\t",
        " /leading space",
        "/trailing space ",
        "/trailing spaces   ",
        "/x/\\back\\slash\\",
        "/x/\\n literal backslash-n",
        "/x/\\s literal backslash-s",
        "#not-a-comment",
        "/x/#hash.md",
        "[not-a-group]",
        "/x/semi;colon;",
        "/ünïcødé/文件/файл.md",
        "/emoji/😀.md",
        "/x/\u{2028}\u{2029}\u{85}",
        "/x/\u{FEFF}bom",
        "/x/\u{7}\u{1b}[31mansi",
        "/x/\u{b}\u{c}vt-ff",
        "relative/path.md",
        "=",
        " ",
        "\\",
        "a",
    ];
    let tabs: Vec<SessionTab> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| tab(&format!("p{i}"), Some(p), false, i))
        .collect();
    let session = Session {
        windows: vec![SessionWindow {
            tabs,
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    let back = loaded(&s);
    for (a, b) in session.windows[0].tabs.iter().zip(&back.windows[0].tabs) {
        assert_eq!(a.path, b.path);
    }
    assert_eq!(back, session);
}

#[test]
fn random_utf8_paths_round_trip() {
    let alphabet: Vec<char> = (0u32..0x80)
        .filter_map(char::from_u32)
        .filter(|&c| c != '\0')
        .chain([
            'é', 'ß', '字', '😀', '\u{85}', '\u{a0}', '\u{2028}', '\u{2029}', '\u{feff}',
            '\u{fffd}', '\u{200f}', '\u{202e}',
        ])
        .collect();
    let dir = TempDir::new("paths-random");
    let s = store(&dir);
    let mut rng = XorShift(0x1234_5678_9ABC_DEF1);
    for round in 0..40 {
        let tabs: Vec<SessionTab> = (0..50)
            .map(|t| {
                let len = 1 + rng.below(24);
                let path: String = (0..len)
                    .map(|_| alphabet[rng.below(alphabet.len())])
                    .collect();
                SessionTab {
                    id: format!("r{round}-{t}"),
                    path: Some(PathBuf::from(path)),
                    has_draft: false,
                    caret: 0,
                }
            })
            .collect();
        let session = Session {
            windows: vec![SessionWindow {
                tabs,
                ..SessionWindow::default()
            }],
        };
        s.save(&session).unwrap();
        let back = loaded(&s);
        for (a, b) in session.windows[0].tabs.iter().zip(&back.windows[0].tabs) {
            assert_eq!(a.path, b.path, "round {round}");
        }
        assert_eq!(back, session);
    }
}

#[test]
fn non_utf8_paths_round_trip() {
    let dir = TempDir::new("paths-bytes");
    let s = store(&dir);
    let raw: [&[u8]; 4] = [
        b"/x/\xff\xfe.md",
        b"/latin1/caf\xe9.md",
        b"\x80",
        b"/x/\xc3(invalid seq\n",
    ];
    let tabs: Vec<SessionTab> = raw
        .iter()
        .enumerate()
        .map(|(i, b)| SessionTab {
            id: format!("b{i}"),
            path: Some(PathBuf::from(OsString::from_vec(b.to_vec()))),
            has_draft: true,
            caret: i,
        })
        .collect();
    let session = Session {
        windows: vec![SessionWindow {
            tabs,
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    // The session file itself stays valid UTF-8.
    assert!(String::from_utf8(fs::read(s.dir().join("session.ini")).unwrap()).is_ok());
    assert_eq!(loaded(&s), session);
}

#[test]
fn paths_that_cannot_name_a_file_are_stored_as_none() {
    let dir = TempDir::new("paths-nul");
    let s = store(&dir);
    let session = Session {
        windows: vec![SessionWindow {
            tabs: vec![
                SessionTab {
                    id: "nul".into(),
                    path: Some(PathBuf::from(OsString::from_vec(b"/a\0b".to_vec()))),
                    has_draft: false,
                    caret: 0,
                },
                SessionTab {
                    id: "empty".into(),
                    path: Some(PathBuf::new()),
                    has_draft: false,
                    caret: 0,
                },
            ],
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    let back = loaded(&s);
    assert_eq!(back.windows[0].tabs[0].path, None);
    assert_eq!(back.windows[0].tabs[1].path, None);
    // A crafted file cannot smuggle a NUL in through hex either.
    write_session_ini(
        &s,
        "[session]\nversion=1\nwindows=1\n[window-0]\ntabs=3\ntab-0-id=a\ntab-0-path-hex=2f00\n\
         tab-1-id=b\ntab-1-path-hex=zz\ntab-2-id=c\ntab-2-path-hex=2f78\n",
    );
    let back = loaded(&s);
    assert_eq!(back.windows[0].tabs[0].path, None);
    assert_eq!(back.windows[0].tabs[1].path, None);
    assert_eq!(back.windows[0].tabs[2].path, Some(PathBuf::from("/x")));
}

#[test]
fn every_ascii_character_in_every_position_round_trips() {
    let dir = TempDir::new("paths-ascii");
    let s = store(&dir);
    let mut tabs = Vec::new();
    let extra = [
        '\u{a0}', '\u{2028}', '\u{2029}', '\u{3000}', '\u{feff}', '\u{85}',
    ];
    let chars = (1u8..0x80).map(char::from).chain(extra);
    for (i, c) in chars.enumerate() {
        for (j, p) in [
            format!("{c}"),
            format!("{c}x"),
            format!("x{c}"),
            format!("x{c}x"),
            format!("{c}{c}x{c}{c}"),
        ]
        .into_iter()
        .enumerate()
        {
            tabs.push(SessionTab {
                id: format!("c{i}-{j}"),
                path: Some(PathBuf::from(p)),
                has_draft: false,
                caret: 0,
            });
        }
    }
    let session = Session {
        windows: vec![SessionWindow {
            tabs,
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    let back = loaded(&s);
    for (a, b) in session.windows[0].tabs.iter().zip(&back.windows[0].tabs) {
        assert_eq!(a.path, b.path, "{}", a.id);
    }
    assert_eq!(back, session);
}

// ---- lenient scalars inside a well-formed file ----

#[test]
fn bad_scalars_fall_back_without_losing_tabs() {
    let dir = TempDir::new("lenient");
    let s = store(&dir);
    s.write_draft("b", "draft of b").unwrap();
    write_session_ini(
        &s,
        "[session]\nversion=1\nwindows=2\n\
         [window-0]\ntabs=3\nactive=7\nwidth=-5\nheight=abc\nmaximized=perhaps\n\
         tab-0-id=a\ntab-0-caret=-1\ntab-0-has-draft=true\ntab-0-path=\\z bad escape\n\
         tab-1-id=b\ntab-1-caret=12x\ntab-1-has-draft=maybe\ntab-1-path=\n\
         tab-2-id=c\ntab-2-has-draft=nope\n\
         unknown-key=whatever\n\
         [window-1]\ntabs=1\nactive=-1\ntab-0-id=d\n\
         [some-future-group]\nx=1\n",
    );
    let back = loaded(&s);
    assert_eq!(
        back,
        Session {
            windows: vec![
                SessionWindow {
                    tabs: vec![
                        tab("a", None, true, 0),
                        // has_draft unreadable: true because the draft exists.
                        tab("b", None, true, 0),
                        // has_draft unreadable, no draft file.
                        tab("c", None, false, 0),
                    ],
                    active: 2,
                    width: 0,
                    height: 0,
                    maximized: false,
                },
                SessionWindow {
                    tabs: vec![tab("d", None, false, 0)],
                    ..SessionWindow::default()
                },
            ]
        }
    );
}

#[test]
fn active_index_is_clamped_on_load() {
    let dir = TempDir::new("active");
    let s = store(&dir);
    let session = Session {
        windows: vec![
            SessionWindow {
                tabs: vec![tab("a", None, false, 0), tab("b", None, false, 0)],
                active: 99,
                ..SessionWindow::default()
            },
            SessionWindow {
                active: 3,
                ..SessionWindow::default()
            },
        ],
    };
    s.save(&session).unwrap();
    let back = loaded(&s);
    assert_eq!(back.windows[0].active, 1);
    assert_eq!(back.windows[1].active, 0);
}

#[test]
fn has_draft_is_reported_as_stored() {
    // Saved before the first draft write, then a crash: the tab says it has
    // a draft that does not exist, and reading it is NotFound.
    let dir = TempDir::new("has-draft");
    let s = store(&dir);
    let session = Session {
        windows: vec![SessionWindow {
            tabs: vec![tab("new", None, true, 0)],
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    assert_eq!(loaded(&s), session);
    assert_eq!(
        s.read_draft("new").unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

// ---- save validation ----

#[test]
fn save_rejects_invalid_and_duplicate_ids_without_writing() {
    let dir = TempDir::new("save-reject");
    let s = store(&dir);
    let good = sample_session();
    s.save(&good).unwrap();
    let before = fs::read(s.dir().join("session.ini")).unwrap();
    for bad in [
        "",
        "../x",
        "a/b",
        ".",
        "..",
        "a.b",
        "a b",
        "a\0b",
        &"x".repeat(65),
    ] {
        let mut session = good.clone();
        session.windows[1].tabs.push(tab(bad, None, false, 0));
        let err = s.save(&session).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{bad:?}");
    }
    // Duplicate within a window and across windows.
    let mut dup = good.clone();
    dup.windows[0].tabs.push(tab("t1", None, false, 0));
    assert_eq!(
        s.save(&dup).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    let mut dup = good.clone();
    dup.windows[1].tabs.push(tab("t2", None, false, 0));
    assert_eq!(
        s.save(&dup).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(fs::read(s.dir().join("session.ini")).unwrap(), before);
    assert_eq!(loaded(&s), good);
}

// ---- corrupt session files ----

fn store_with_drafts(dir: &TempDir) -> SessionStore {
    let s = store(dir);
    s.write_draft("zeta", "z").unwrap();
    s.write_draft("alpha", "a").unwrap();
    s.write_draft("Mid-1_x", "m").unwrap();
    // Not drafts: must not be recovered.
    let drafts = s.dir().join("drafts");
    fs::write(drafts.join(".lmte-1-2-3.tmp"), "temp").unwrap();
    fs::write(drafts.join("notes.txt"), "other").unwrap();
    fs::write(drafts.join("bad.id.md"), "dot in id").unwrap();
    fs::create_dir(drafts.join("dir.md")).unwrap();
    std::os::unix::fs::symlink(dir.join("outside.md"), drafts.join("link.md")).unwrap();
    fs::write(dir.join("outside.md"), "outside").unwrap();
    s
}

const RECOVERED: [&str; 3] = ["Mid-1_x", "alpha", "zeta"];

#[test]
fn corrupt_session_gives_recovered_drafts() {
    let dir = TempDir::new("corrupt");
    let s = store_with_drafts(&dir);
    // (corrupt, valid twin): the twin differs only in the defect and must
    // load, so each case proves that defect alone makes the file unreadable.
    const H: &str = "[session]\nversion=1\nwindows=1\n";
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = [
        // Not UTF-8 / NUL.
        (
            b"[session]\nversion=1\nwindows=1\n[window-0]\ntabs=1\ntab-0-id=a\ntab-0-path=/caf\xe9\n".to_vec(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-0-path=/caf\u{e9}\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-0-path=/x\0y\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-0-path=/xy\n").into_bytes(),
        ),
        // Version.
        (
            b"[session]\nwindows=0\n".to_vec(),
            b"[session]\nversion=1\nwindows=0\n".to_vec(),
        ),
        (
            b"[session]\nversion=2\nwindows=0\n".to_vec(),
            b"[session]\nversion=1\nwindows=0\n".to_vec(),
        ),
        (
            b"[session]\nversion=one\nwindows=0\n".to_vec(),
            b"[session]\nversion=1\nwindows=0\n".to_vec(),
        ),
        // Window count.
        (
            b"[session]\nversion=1\n".to_vec(),
            b"[session]\nversion=1\nwindows=0\n".to_vec(),
        ),
        (
            b"[session]\nversion=1\nwindows=-1\n".to_vec(),
            b"[session]\nversion=1\nwindows=0\n".to_vec(),
        ),
        (
            b"[session]\nversion=1\nwindows=2\n[window-0]\ntabs=0\n".to_vec(),
            b"[session]\nversion=1\nwindows=1\n[window-0]\ntabs=0\n".to_vec(),
        ),
        (
            b"[session]\nversion=1\nwindows=1\n[window-0]\ntabs=0\n[window-1]\ntabs=0\n".to_vec(),
            b"[session]\nversion=1\nwindows=2\n[window-0]\ntabs=0\n[window-1]\ntabs=0\n".to_vec(),
        ),
        (
            b"[session]\nversion=1\nwindows=2\n[window-0]\ntabs=0\n[window-2]\ntabs=0\n".to_vec(),
            b"[session]\nversion=1\nwindows=2\n[window-0]\ntabs=0\n[window-1]\ntabs=0\n".to_vec(),
        ),
        (
            format!("{H}[window-01]\ntabs=0\n").into_bytes(),
            format!("{H}[window-0]\ntabs=0\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=0\n[window-x]\ntabs=0\n").into_bytes(),
            format!("{H}[window-0]\ntabs=0\n[windowx]\ntabs=0\n").into_bytes(),
        ),
        // Tab count.
        (
            format!("{H}[window-0]\n").into_bytes(),
            format!("{H}[window-0]\ntabs=0\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=-1\n").into_bytes(),
            format!("{H}[window-0]\ntabs=0\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=2\ntab-0-id=a\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-1-id=b\n").into_bytes(),
            format!("{H}[window-0]\ntabs=2\ntab-0-id=a\ntab-1-id=b\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-5-caret=3\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-x-caret=3\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntab-00-id=b\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\ntabs-00-id=b\n").into_bytes(),
        ),
        // Ids.
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-path=/x\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-path=/x\ntab-0-id=a\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=../x\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=x\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=e\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=1\ntab-0-id=a\\nb\n").into_bytes(),
            format!("{H}[window-0]\ntabs=1\ntab-0-id=anb\n").into_bytes(),
        ),
        (
            format!("{H}[window-0]\ntabs=2\ntab-0-id=a\ntab-1-id=a\n").into_bytes(),
            format!("{H}[window-0]\ntabs=2\ntab-0-id=a\ntab-1-id=b\n").into_bytes(),
        ),
        (
            b"[session]\nversion=1\nwindows=2\n[window-0]\ntabs=1\ntab-0-id=a\n\
              [window-1]\ntabs=1\ntab-0-id=a\n"
                .to_vec(),
            b"[session]\nversion=1\nwindows=2\n[window-0]\ntabs=1\ntab-0-id=a\n\
              [window-1]\ntabs=1\ntab-0-id=b\n"
                .to_vec(),
        ),
        // Syntax.
        (
            format!("{H}[window-0]\ntabs=0\nthis line is not a key\n").into_bytes(),
            format!("{H}[window-0]\ntabs=0\n# this line is a comment\n").into_bytes(),
        ),
    ]
    .into_iter()
    .collect();
    let mut cases: Vec<Vec<u8>> = vec![
        b"".to_vec(),
        b"\n\n".to_vec(),
        b"garbage that is not ini".to_vec(),
        b"\xff\xfe\xfd".to_vec(),
        b"[session]\n".to_vec(),
        b"[window-0]\ntabs=0\n".to_vec(),
    ];
    for (bad, good) in pairs {
        fs::write(s.dir().join("session.ini"), &good).unwrap();
        assert!(
            matches!(s.load(), SessionLoad::Loaded(_)),
            "twin does not load: {:?}",
            String::from_utf8_lossy(&good)
        );
        cases.push(bad);
    }
    for text in &cases {
        fs::write(s.dir().join("session.ini"), text).unwrap();
        let rec = recovered(&s);
        assert_eq!(
            rec.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            RECOVERED,
            "{:?}",
            String::from_utf8_lossy(text)
        );
        for t in &rec {
            assert_eq!(t.path, None);
            assert!(t.has_draft);
            assert_eq!(t.caret, 0);
            // Every recovered tab's draft is readable.
            s.read_draft(&t.id).unwrap();
        }
    }
    // Nothing was deleted or changed by any of it.
    assert_eq!(
        fs::read_to_string(dir.join("outside.md")).unwrap(),
        "outside"
    );
    assert_eq!(s.read_draft("zeta").unwrap(), "z");
}

#[test]
fn truncated_session_files_are_never_loaded_short() {
    // Every strict prefix of a real session file is unreadable, except the
    // ones that only lose trailing newlines, which load in full. None loads
    // with a window, a tab or part of a value missing.
    let dir = TempDir::new("truncated");
    let s = store(&dir);
    let mut session = sample_session();
    // Many windows, so the window count has two digits to cut.
    for w in 0..10 {
        session.windows.push(SessionWindow {
            tabs: vec![tab(&format!("extra{w}"), Some("/p/q.md"), true, 1234)],
            ..SessionWindow::default()
        });
    }
    s.save(&session).unwrap();
    let full = fs::read(s.dir().join("session.ini")).unwrap();
    let text = String::from_utf8(full.clone()).unwrap();
    // The [session] group is written last.
    let last_group = text.lines().rfind(|l| l.starts_with('[')).unwrap();
    assert_eq!(last_group, "[session]");
    assert!(text.trim_end().ends_with("windows=12"), "{text}");
    let content_len = text.trim_end_matches('\n').len();
    for cut in 0..full.len() {
        fs::write(s.dir().join("session.ini"), &full[..cut]).unwrap();
        match s.load() {
            SessionLoad::Loaded(back) => {
                assert!(cut >= content_len, "cut at {cut} loaded");
                assert_eq!(back, session, "cut at {cut}");
            }
            SessionLoad::Unreadable { .. } => assert!(cut < content_len, "cut at {cut}"),
            SessionLoad::Empty => panic!("cut at {cut} gave Empty"),
        }
    }
}

#[test]
fn unreadable_kinds_of_session_path() {
    let dir = TempDir::new("unreadable-kinds");
    let s = store_with_drafts(&dir);
    let ini = s.dir().join("session.ini");
    // A directory.
    fs::create_dir(&ini).unwrap();
    assert_eq!(recovered_ids(&s), RECOVERED);
    fs::remove_dir(&ini).unwrap();
    // A dangling symlink.
    std::os::unix::fs::symlink(dir.join("missing"), &ini).unwrap();
    assert_eq!(recovered_ids(&s), RECOVERED);
    fs::remove_file(&ini).unwrap();
    // Oversized.
    let mut big = b"[session]\nversion=1\n".to_vec();
    big.extend(std::iter::repeat_n(b'#', 17 * 1024 * 1024));
    fs::write(&ini, &big).unwrap();
    assert_eq!(recovered_ids(&s), RECOVERED);
    fs::remove_file(&ini).unwrap();
    // A FIFO must not block the load.
    if common::mkfifo(&ini) {
        let s2 = s.clone();
        let ids = common::within(10, move || recovered_ids(&s2));
        assert_eq!(ids, RECOVERED);
        fs::remove_file(&ini).unwrap();
    }
}

#[test]
fn missing_session_with_drafts_recovers_them() {
    let dir = TempDir::new("orphans");
    let s = store_with_drafts(&dir);
    assert_eq!(recovered_ids(&s), RECOVERED);
}

#[test]
fn unreadable_with_no_drafts_recovers_nothing() {
    let dir = TempDir::new("corrupt-nodrafts");
    let s = store(&dir);
    write_session_ini(&s, "nonsense");
    assert!(recovered(&s).is_empty());
}

#[test]
fn crafted_ids_never_touch_files_outside_drafts() {
    let dir = TempDir::new("crafted");
    let s = store(&dir);
    // Victims: next to the drafts dir, in the state dir, and above it.
    let victims = [
        s.dir().join("victim.md"),
        dir.join("state/victim.md"),
        dir.join("victim.md"),
    ];
    for v in &victims {
        fs::write(v, "precious").unwrap();
    }
    let crafted = |id: &str| {
        format!(
            "[session]\nversion=1\nwindows=1\n[window-0]\ntabs=1\ntab-0-id={id}\ntab-0-has-draft=true\n"
        )
    };
    // Control: the same file with a plain id loads.
    write_session_ini(&s, &crafted("victim"));
    assert!(matches!(s.load(), SessionLoad::Loaded(_)));
    for id in [
        "../victim",
        "../../victim",
        "../../../victim",
        "/abs",
        "a/../../victim",
    ] {
        write_session_ini(&s, &crafted(id));
        assert!(
            matches!(s.load(), SessionLoad::Unreadable { .. }),
            "{id:?} loaded"
        );
        assert_eq!(
            s.read_draft(id).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            s.delete_draft(id).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            s.write_draft(id, "evil").unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        // A session holding the crafted id (as an app might build one).
        let session = Session {
            windows: vec![SessionWindow {
                tabs: vec![tab(id, None, true, 0)],
                ..SessionWindow::default()
            }],
        };
        s.remove_unlisted_drafts(&session).unwrap();
        assert!(s.save(&session).is_err());
    }
    s.clear().unwrap();
    for v in &victims {
        assert_eq!(fs::read_to_string(v).unwrap(), "precious", "{v:?}");
    }
}

// ---- drafts ----

#[test]
fn drafts_round_trip_exactly() {
    let dir = TempDir::new("drafts");
    let s = store(&dir);
    let texts = [
        String::new(),
        "plain".to_owned(),
        "\u{FEFF}starts with a BOM character".to_owned(),
        "crlf\r\nlines\r\nand lone\rcr".to_owned(),
        "ünïcødé 😀 \u{2028}\u{2029}".to_owned(),
        "# heading\n\n- [ ] task\n".repeat(20_000),
    ];
    for (i, text) in texts.iter().enumerate() {
        let id = format!("d{i}");
        s.write_draft(&id, text).unwrap();
        assert_eq!(&s.read_draft(&id).unwrap(), text);
        assert_eq!(
            fs::read(s.dir().join(format!("drafts/{id}.md"))).unwrap(),
            text.as_bytes()
        );
    }
    // Overwrite.
    s.write_draft("d1", "second version").unwrap();
    assert_eq!(s.read_draft("d1").unwrap(), "second version");
}

#[test]
fn delete_draft_is_idempotent() {
    let dir = TempDir::new("delete");
    let s = store(&dir);
    s.write_draft("x", "text").unwrap();
    s.delete_draft("x").unwrap();
    s.delete_draft("x").unwrap();
    assert_eq!(
        s.read_draft("x").unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn malicious_ids_rejected_everywhere() {
    let dir = TempDir::new("bad-ids");
    let s = store(&dir);
    let long = "x".repeat(65);
    for id in [
        "",
        "../x",
        "a/b",
        "/etc/passwd",
        ".",
        "..",
        ".hidden",
        "a.b",
        "a b",
        "a\0b",
        "a\nb",
        "é",
        "a\\b",
        &long,
    ] {
        for err in [
            s.write_draft(id, "x").unwrap_err(),
            s.read_draft(id).unwrap_err(),
            s.delete_draft(id).unwrap_err(),
        ] {
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{id:?}");
        }
    }
    assert!(entries(&s.dir().join("drafts")).is_empty());
    assert_eq!(entries(s.dir()), ["drafts"]);
    // The longest valid id works.
    let max = "y".repeat(64);
    s.write_draft(&max, "ok").unwrap();
    assert_eq!(s.read_draft(&max).unwrap(), "ok");
}

#[test]
fn read_draft_refuses_symlinks_and_special_files() {
    let dir = TempDir::new("draft-special");
    let s = store(&dir);
    let drafts = s.dir().join("drafts");
    fs::write(dir.join("secret"), "secret").unwrap();
    std::os::unix::fs::symlink(dir.join("secret"), drafts.join("link.md")).unwrap();
    assert_eq!(
        s.read_draft("link").unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    fs::create_dir(drafts.join("dir.md")).unwrap();
    assert_eq!(
        s.read_draft("dir").unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    if common::mkfifo(&drafts.join("fifo.md")) {
        let s2 = s.clone();
        let err = common::within(10, move || s2.read_draft("fifo").unwrap_err());
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }
    // Writing over the link replaces the link and leaves the target alone.
    s.write_draft("link", "mine").unwrap();
    assert_eq!(fs::read_to_string(dir.join("secret")).unwrap(), "secret");
    assert_eq!(s.read_draft("link").unwrap(), "mine");
}

#[test]
fn damaged_draft_text_is_recovered_lossily() {
    let dir = TempDir::new("draft-lossy");
    let s = store(&dir);
    let p = s.dir().join("drafts/x.md");
    fs::write(&p, b"good \xff\xfe text\0end").unwrap();
    assert_eq!(
        s.read_draft("x").unwrap(),
        "good \u{FFFD}\u{FFFD} text\u{FFFD}end"
    );
    fs::write(&p, b"valid but\0nul").unwrap();
    assert_eq!(s.read_draft("x").unwrap(), "valid but\u{FFFD}nul");
}

#[test]
fn write_draft_recreates_a_deleted_drafts_dir() {
    let dir = TempDir::new("draft-recreate");
    let s = store(&dir);
    fs::remove_dir(s.dir().join("drafts")).unwrap();
    s.write_draft("x", "text").unwrap();
    assert_eq!(mode(&s.dir().join("drafts")), 0o700);
    assert_eq!(s.read_draft("x").unwrap(), "text");
}

// ---- clean-up ----

#[test]
fn remove_unlisted_keeps_listed_drafts() {
    let dir = TempDir::new("unlisted");
    let s = store_with_drafts(&dir);
    s.write_draft("listed-no-draft-flag", "kept anyway")
        .unwrap();
    let session = Session {
        windows: vec![
            SessionWindow {
                tabs: vec![tab("alpha", Some("/x.md"), true, 0)],
                ..SessionWindow::default()
            },
            SessionWindow {
                tabs: vec![
                    tab("listed-no-draft-flag", None, false, 0),
                    tab("not-on-disk", None, true, 0),
                ],
                ..SessionWindow::default()
            },
        ],
    };
    s.save(&session).unwrap();
    assert_eq!(loaded(&s), session);
    s.remove_unlisted_drafts(&session).unwrap();
    let drafts = s.dir().join("drafts");
    // zeta and Mid-1_x went, and so did the stale temp file; the directory,
    // the non-draft file, the dotted name and the symlink's target stay.
    assert_eq!(
        entries(&drafts),
        [
            "alpha.md",
            "bad.id.md",
            "dir.md",
            "listed-no-draft-flag.md",
            "notes.txt"
        ]
    );
    assert_eq!(s.read_draft("alpha").unwrap(), "a");
    assert_eq!(s.read_draft("listed-no-draft-flag").unwrap(), "kept anyway");
    assert_eq!(
        fs::read_to_string(dir.join("outside.md")).unwrap(),
        "outside"
    );
    // Idempotent.
    s.remove_unlisted_drafts(&session).unwrap();
    assert_eq!(entries(&drafts).len(), 5);
}

#[test]
fn remove_unlisted_with_empty_session_removes_all_drafts() {
    let dir = TempDir::new("unlisted-all");
    let s = store(&dir);
    for i in 0..10 {
        s.write_draft(&format!("d{i}"), "x").unwrap();
    }
    s.remove_unlisted_drafts(&Session::default()).unwrap();
    assert!(entries(&s.dir().join("drafts")).is_empty());
}

#[test]
fn remove_unlisted_without_drafts_dir_is_ok() {
    let dir = TempDir::new("unlisted-nodir");
    let s = store(&dir);
    fs::remove_dir(s.dir().join("drafts")).unwrap();
    s.remove_unlisted_drafts(&Session::default()).unwrap();
    s.clear().unwrap();
}

#[test]
fn clear_removes_session_and_drafts() {
    let dir = TempDir::new("clear");
    let s = store_with_drafts(&dir);
    s.save(&sample_session()).unwrap();
    fs::write(s.dir().join(".lmte-9-9-9.tmp"), "stale").unwrap();
    s.clear().unwrap();
    assert!(matches!(s.load(), SessionLoad::Empty));
    assert_eq!(entries(s.dir()), ["drafts"]);
    assert_eq!(
        entries(&s.dir().join("drafts")),
        ["bad.id.md", "dir.md", "notes.txt"]
    );
    assert_eq!(
        fs::read_to_string(dir.join("outside.md")).unwrap(),
        "outside"
    );
    // Clearing an empty store is fine.
    s.clear().unwrap();
}

#[test]
fn relaunch_after_closing_one_of_two_windows() {
    // Two windows with drafts; one window is closed (its tabs discarded),
    // the session is saved, the app quits and relaunches.
    let dir = TempDir::new("relaunch");
    let s = store(&dir);
    let w1 = SessionWindow {
        tabs: vec![
            tab("a1", None, true, 4),
            tab("a2", Some("/a2.md"), false, 0),
        ],
        active: 1,
        width: 900,
        height: 700,
        maximized: false,
    };
    let w2 = SessionWindow {
        tabs: vec![tab("b1", None, true, 2)],
        active: 0,
        width: 500,
        height: 400,
        maximized: true,
    };
    s.save(&Session {
        windows: vec![w1.clone(), w2],
    })
    .unwrap();
    s.write_draft("a1", "draft a1").unwrap();
    s.write_draft("b1", "draft b1").unwrap();
    // Close window 2: the app deletes its drafts and saves.
    s.delete_draft("b1").unwrap();
    let after = Session {
        windows: vec![w1.clone()],
    };
    s.save(&after).unwrap();
    // Relaunch.
    let relaunched = SessionStore::open(s.dir()).unwrap();
    let back = loaded(&relaunched);
    assert_eq!(back, after);
    relaunched.remove_unlisted_drafts(&back).unwrap();
    assert_eq!(relaunched.read_draft("a1").unwrap(), "draft a1");
    assert_eq!(entries(&relaunched.dir().join("drafts")), ["a1.md"]);
}

#[test]
fn crash_between_session_save_and_draft_write_keeps_the_draft() {
    // The app saves the session listing a new tab (has_draft false), writes
    // the tab's first draft, then dies before the next session save.
    let dir = TempDir::new("crash");
    let s = store(&dir);
    let session = Session {
        windows: vec![SessionWindow {
            tabs: vec![tab("fresh", None, false, 0)],
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    s.write_draft("fresh", "typed before the crash").unwrap();
    let back = loaded(&SessionStore::open(s.dir()).unwrap());
    s.remove_unlisted_drafts(&back).unwrap();
    assert_eq!(s.read_draft("fresh").unwrap(), "typed before the crash");
}

// ---- ids ----

#[test]
fn new_tab_ids_are_valid_and_unique_across_threads() {
    let handles: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(|| (0..5000).map(|_| new_tab_id()).collect::<Vec<_>>()))
        .collect();
    let mut all = HashSet::new();
    for h in handles {
        for id in h.join().unwrap() {
            assert!(is_valid_tab_id(&id), "{id}");
            assert!(all.insert(id), "duplicate id");
        }
    }
    assert_eq!(all.len(), 40_000);
}

const CHILD_ENV: &str = "LMTE_SESSION_TEST_PRINT_IDS";
const CHILD_MARK: &str = "lmte-tab-id:";

/// Helper run in child processes by `new_tab_ids_are_unique_across_processes`;
/// does nothing in a normal test run.
#[test]
fn child_print_ids() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    for _ in 0..2000 {
        println!("{CHILD_MARK}{}", new_tab_id());
    }
}

#[test]
fn new_tab_ids_are_unique_across_processes() {
    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "child_print_ids",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, "1")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut all: HashSet<String> = (0..2000).map(|_| new_tab_id()).collect();
    let mut pids = HashSet::new();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        // libtest may print "test child_print_ids ... " on the first id's line.
        let ids: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split_once(CHILD_MARK).map(|(_, id)| id))
            .collect();
        assert_eq!(ids.len(), 2000);
        for id in ids {
            assert!(is_valid_tab_id(id));
            pids.insert(id.split('-').nth(1).unwrap().to_owned());
            assert!(all.insert(id.to_owned()), "duplicate id across processes");
        }
    }
    assert_eq!(pids.len(), 4, "each child has its own pid in its ids");
    assert_eq!(all.len(), 10_000);
}

#[test]
fn new_tab_ids_work_as_draft_names() {
    let dir = TempDir::new("id-drafts");
    let s = store(&dir);
    let id = new_tab_id();
    s.write_draft(&id, "x").unwrap();
    let session = Session {
        windows: vec![SessionWindow {
            tabs: vec![tab(&id, None, true, 0)],
            ..SessionWindow::default()
        }],
    };
    s.save(&session).unwrap();
    assert_eq!(loaded(&s), session);
}
