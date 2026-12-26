//! Session assembly and restore planning, without GTK.
//!
//! The window code takes a plain snapshot of its windows and tabs; this module
//! turns it into the `lmte_session::Session` that is written to disk, and turns
//! what `SessionStore::load` returned into the windows and tabs to recreate.

use std::path::{Path, PathBuf};

use lmte_file::{Limits, LoadedFile};
use lmte_session::{Session, SessionLoad, SessionTab, SessionWindow};

/// One tab as the shell sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSnapshot {
    pub id: String,
    pub path: Option<PathBuf>,
    /// The buffer differs from the file (or the tab was never saved and has text).
    pub modified: bool,
    /// A draft file for this tab exists on disk (or is queued to be written).
    pub draft_written: bool,
    /// Caret offset in characters.
    pub caret: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct WindowSnapshot {
    pub tabs: Vec<TabSnapshot>,
    pub active: usize,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

/// When the session is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// While running (a window or tab opened, closed or moved, or before a
    /// tab's first draft): a tab has a draft exactly when one was written.
    Running,
    /// At quit (or a forced save): every modified tab's draft is written
    /// first, so a tab has a draft exactly when it is modified.
    Final,
}

/// The session file contents for `windows`.
///
/// Windows without tabs are left out. The active index is clamped to the
/// tab list. Negative sizes become 0 ("use the default").
pub fn assemble(windows: &[WindowSnapshot], moment: Moment) -> Session {
    let windows = windows
        .iter()
        .filter(|w| !w.tabs.is_empty())
        .map(|w| SessionWindow {
            tabs: w
                .tabs
                .iter()
                .map(|t| SessionTab {
                    id: t.id.clone(),
                    path: t.path.clone(),
                    has_draft: match moment {
                        Moment::Running => t.draft_written,
                        Moment::Final => t.modified,
                    },
                    caret: t.caret,
                })
                .collect(),
            active: w.active.min(w.tabs.len() - 1),
            width: w.width.max(0),
            height: w.height.max(0),
            maximized: w.maximized,
        })
        .collect();
    Session { windows }
}

/// Where a restored tab's text comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabSource {
    /// Load the file; when `draft` is set, its draft replaces the text and
    /// the tab starts modified (the file supplies encoding and line endings).
    File { path: PathBuf, draft: bool },
    /// A never-saved tab with unsaved text.
    Draft,
    /// A never-saved, empty tab.
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreTab {
    pub id: String,
    pub source: TabSource,
    pub caret: usize,
    /// Came from the drafts directory of an unreadable session.
    pub recovered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreWindow {
    pub tabs: Vec<RestoreTab>,
    pub active: usize,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

/// What to do with the drafts directory after restoring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cleanup {
    /// Nothing on disk (first run).
    None,
    /// The session was read: drafts it does not list are stale.
    RemoveUnlisted(Session),
    /// The session was unreadable: keep every draft; each one is reopened
    /// as a recovered tab and the next session write lists it.
    KeepAll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestorePlan {
    pub windows: Vec<RestoreWindow>,
    pub cleanup: Cleanup,
}

/// Lists drafts the session file does not know about: its last write failed
/// (a full disk) while the draft's succeeded. An Untitled tab's draft counts
/// when it holds text, a file's when it is newer than the file (an older one
/// was left over by a save).
pub fn adopt_drafts(load: SessionLoad, drafts: &Path) -> SessionLoad {
    let SessionLoad::Loaded(mut session) = load else {
        return load;
    };
    let written = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    for tab in session.windows.iter_mut().flat_map(|w| &mut w.tabs) {
        if tab.has_draft {
            continue;
        }
        let draft = drafts.join(format!("{}.md", tab.id));
        tab.has_draft = std::fs::symlink_metadata(&draft).is_ok_and(|m| m.is_file() && m.len() > 0)
            && tab
                .path
                .as_deref()
                .is_none_or(|file| written(&draft) > written(file));
    }
    SessionLoad::Loaded(session)
}

pub fn plan_restore(load: SessionLoad) -> RestorePlan {
    match load {
        SessionLoad::Empty => RestorePlan {
            windows: Vec::new(),
            cleanup: Cleanup::None,
        },
        SessionLoad::Loaded(session) => {
            let windows = session
                .windows
                .iter()
                .filter(|w| !w.tabs.is_empty())
                .map(|w| RestoreWindow {
                    tabs: w.tabs.iter().map(restore_tab).collect(),
                    active: w.active.min(w.tabs.len() - 1),
                    width: w.width,
                    height: w.height,
                    maximized: w.maximized,
                })
                .collect();
            RestorePlan {
                windows,
                cleanup: Cleanup::RemoveUnlisted(session),
            }
        }
        SessionLoad::Unreadable { recovered } => {
            let tabs: Vec<RestoreTab> = recovered
                .into_iter()
                .map(|t| RestoreTab {
                    id: t.id,
                    source: TabSource::Draft,
                    caret: 0,
                    recovered: true,
                })
                .collect();
            let windows = if tabs.is_empty() {
                Vec::new()
            } else {
                vec![RestoreWindow {
                    tabs,
                    active: 0,
                    width: 0,
                    height: 0,
                    maximized: false,
                }]
            };
            RestorePlan {
                windows,
                cleanup: Cleanup::KeepAll,
            }
        }
    }
}

fn restore_tab(t: &SessionTab) -> RestoreTab {
    let source = match (&t.path, t.has_draft) {
        (Some(path), draft) => TabSource::File {
            path: path.clone(),
            draft,
        },
        (None, true) => TabSource::Draft,
        (None, false) => TabSource::Empty,
    };
    RestoreTab {
        id: t.id.clone(),
        source,
        caret: t.caret,
        recovered: false,
    }
}

/// What a `TabSource::File` tab shows once its sources were read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// The draft over the file: the tab starts modified, and the file (when
    /// readable) supplies encoding and line endings.
    Draft,
    /// The file as loaded, unmodified.
    File,
    /// Nothing readable: the tab does not come back.
    Gone,
}

/// The draft when one is expected and readable, otherwise the file. A
/// missing draft (a crash between the session write and the first draft)
/// falls back to the file (so does one that cannot be read, which the tab
/// then says); a draft the session does not expect is ignored.
pub fn pick_file_text(draft_expected: bool, file_ok: bool, draft_ok: bool) -> Pick {
    if draft_expected && draft_ok {
        Pick::Draft
    } else if file_ok {
        Pick::File
    } else {
        Pick::Gone
    }
}

/// The text of a restored tab, read when the tab is first shown: session
/// restore loads only the active tab at start-up (owner decision,
/// 2026-12-18).
#[derive(Debug, PartialEq, Eq)]
pub enum Restored {
    /// The file, unmodified.
    File(LoadedFile),
    /// The draft over the file; the file, when readable, supplies encoding
    /// and line endings (its text is not kept).
    FileDraft {
        text: String,
        file: Option<LoadedFile>,
    },
    /// A never-saved tab's draft.
    Draft { text: String, recovered: bool },
    /// Nothing to show: a never-saved empty tab, or a listed draft that was
    /// never written (a crash between the session write and the first
    /// draft): the tab keeps its place, empty.
    Empty,
    /// Nothing readable: the tab does not come back. The reason.
    Gone(String),
}

impl Restored {
    /// The longest line's length when it is over `limits.warn_line_chars`:
    /// the tab asks before it shows such a text, as opening a file does.
    pub fn long_line(&self, limits: &Limits) -> Option<usize> {
        let longest = match self {
            Restored::File(f) => f.longest_line,
            Restored::FileDraft { text, .. } | Restored::Draft { text, .. } => {
                lmte_file::longest_line(text)
            }
            Restored::Empty | Restored::Gone(_) => 0,
        };
        (longest > limits.warn_line_chars).then_some(longest)
    }
}

/// Reads what a restored tab shows, as start-up used to for every tab:
/// [`pick_file_text`] for a file tab, the draft for a never-saved one.
/// `read_draft` reads the tab's draft.
pub fn read_restored(
    source: &TabSource,
    recovered: bool,
    limits: &Limits,
    read_draft: impl FnOnce() -> std::io::Result<String>,
) -> Restored {
    match source {
        TabSource::File { path, draft } => {
            let file = lmte_file::load(path, limits);
            let draft_text = if *draft { read_draft().ok() } else { None };
            match pick_file_text(*draft, file.is_ok(), draft_text.is_some()) {
                Pick::Draft => Restored::FileDraft {
                    text: draft_text.unwrap_or_default(),
                    file: file.ok().map(|f| LoadedFile {
                        text: String::new(),
                        ..f
                    }),
                },
                Pick::File => match file {
                    Ok(f) => Restored::File(f),
                    Err(e) => Restored::Gone(e.to_string()),
                },
                Pick::Gone => Restored::Gone(match file {
                    Err(e) => e.to_string(),
                    Ok(_) => String::new(),
                }),
            }
        }
        TabSource::Draft => match read_draft() {
            Ok(text) => Restored::Draft { text, recovered },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !recovered => Restored::Empty,
            Err(e) => Restored::Gone(e.to_string()),
        },
        TabSource::Empty => Restored::Empty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: &str, path: Option<&str>, modified: bool, draft: bool, caret: usize) -> TabSnapshot {
        TabSnapshot {
            id: id.into(),
            path: path.map(PathBuf::from),
            modified,
            draft_written: draft,
            caret,
        }
    }

    #[test]
    fn assemble_running_reports_written_drafts_only() {
        let w = WindowSnapshot {
            tabs: vec![
                tab("a", Some("/x/a.md"), true, false, 3),
                tab("b", None, true, true, 0),
                tab("c", None, false, false, 0),
            ],
            active: 1,
            width: 800,
            height: 600,
            maximized: true,
        };
        let s = assemble(std::slice::from_ref(&w), Moment::Running);
        assert_eq!(s.windows.len(), 1);
        let got = &s.windows[0];
        assert_eq!(got.active, 1);
        assert_eq!((got.width, got.height, got.maximized), (800, 600, true));
        let drafts: Vec<bool> = got.tabs.iter().map(|t| t.has_draft).collect();
        assert_eq!(drafts, [false, true, false]);
        assert_eq!(got.tabs[0].caret, 3);
        assert_eq!(
            got.tabs[0].path.as_deref(),
            Some(std::path::Path::new("/x/a.md"))
        );

        let f = assemble(&[w], Moment::Final);
        let drafts: Vec<bool> = f.windows[0].tabs.iter().map(|t| t.has_draft).collect();
        assert_eq!(drafts, [true, true, false]);
    }

    #[test]
    fn assemble_drops_empty_windows_and_clamps() {
        let empty = WindowSnapshot::default();
        let w = WindowSnapshot {
            tabs: vec![tab("a", None, false, false, 0)],
            active: 9,
            width: -5,
            height: -1,
            maximized: false,
        };
        let s = assemble(&[empty.clone(), w, empty], Moment::Running);
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].active, 0);
        assert_eq!((s.windows[0].width, s.windows[0].height), (0, 0));
        assert_eq!(assemble(&[], Moment::Final), Session::default());
    }

    #[test]
    fn assembled_session_is_writable_and_reads_back() {
        let tmp = crate::testutil::TempDir::new("assemble");
        let dir = tmp.path().to_path_buf();
        let store = lmte_session::SessionStore::open(&dir).unwrap();
        let ids: Vec<String> = (0..3).map(|_| lmte_session::new_tab_id()).collect();
        let windows = vec![
            WindowSnapshot {
                tabs: vec![
                    tab(&ids[0], Some("/tmp/a b.md"), false, false, 7),
                    tab(&ids[1], None, true, true, 2),
                ],
                active: 1,
                width: 900,
                height: 640,
                maximized: false,
            },
            WindowSnapshot {
                tabs: vec![tab(&ids[2], None, false, false, 0)],
                active: 0,
                width: 0,
                height: 0,
                maximized: true,
            },
        ];
        let session = assemble(&windows, Moment::Running);
        store.save(&session).unwrap();
        store.write_draft(&ids[1], "draft text").unwrap();
        match store.load() {
            SessionLoad::Loaded(back) => assert_eq!(back, session),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// The session write that should have listed a draft failed: the draft
    /// is found all the same, unless a later save made it stale.
    #[test]
    fn drafts_the_session_does_not_know_are_adopted() {
        let tmp = crate::testutil::TempDir::new("adopt");
        let store = lmte_session::SessionStore::open(&tmp.path().join("state")).unwrap();
        let drafts = tmp.path().join("state/drafts");
        let (old, new) = (tmp.path().join("old.md"), tmp.path().join("new.md"));
        let at = |p: &Path, secs| {
            let f = std::fs::File::options().write(true).open(p).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        for (p, secs) in [(&old, 1000), (&new, 3000)] {
            std::fs::write(p, "file").unwrap();
            at(p, secs);
        }
        for id in ["u", "o", "n"] {
            store.write_draft(id, "draft").unwrap();
            at(&drafts.join(format!("{id}.md")), 2000);
        }
        store.write_draft("e", "").unwrap();
        let entry = |id: &str, path: Option<&Path>| SessionTab {
            id: id.into(),
            path: path.map(Path::to_path_buf),
            has_draft: false,
            caret: 0,
        };
        let session = Session {
            windows: vec![SessionWindow {
                tabs: vec![
                    entry("u", None),
                    entry("o", Some(&old)),
                    entry("n", Some(&new)),
                    entry("e", None),
                    entry("none", None),
                ],
                ..SessionWindow::default()
            }],
        };
        let SessionLoad::Loaded(got) = adopt_drafts(SessionLoad::Loaded(session), &drafts) else {
            panic!("still loaded");
        };
        let has: Vec<bool> = got.windows[0].tabs.iter().map(|t| t.has_draft).collect();
        assert_eq!(has, [true, true, false, false, false]);
    }

    #[test]
    fn plan_from_loaded_session() {
        let session = Session {
            windows: vec![
                SessionWindow {
                    tabs: vec![
                        SessionTab {
                            id: "a".into(),
                            path: Some("/x/a.md".into()),
                            has_draft: false,
                            caret: 4,
                        },
                        SessionTab {
                            id: "b".into(),
                            path: Some("/x/b.md".into()),
                            has_draft: true,
                            caret: 0,
                        },
                        SessionTab {
                            id: "c".into(),
                            path: None,
                            has_draft: true,
                            caret: 1,
                        },
                        SessionTab {
                            id: "d".into(),
                            path: None,
                            has_draft: false,
                            caret: 0,
                        },
                    ],
                    active: 2,
                    width: 1,
                    height: 2,
                    maximized: true,
                },
                SessionWindow::default(),
            ],
        };
        let plan = plan_restore(SessionLoad::Loaded(session.clone()));
        assert_eq!(plan.cleanup, Cleanup::RemoveUnlisted(session));
        assert_eq!(
            plan.windows.len(),
            1,
            "a window without tabs is not recreated"
        );
        let w = &plan.windows[0];
        assert_eq!((w.active, w.width, w.height, w.maximized), (2, 1, 2, true));
        let sources: Vec<&TabSource> = w.tabs.iter().map(|t| &t.source).collect();
        assert_eq!(
            sources,
            [
                &TabSource::File {
                    path: "/x/a.md".into(),
                    draft: false
                },
                &TabSource::File {
                    path: "/x/b.md".into(),
                    draft: true
                },
                &TabSource::Draft,
                &TabSource::Empty,
            ]
        );
        assert_eq!(w.tabs[0].caret, 4);
        assert!(w.tabs.iter().all(|t| !t.recovered));
    }

    #[test]
    fn plan_from_unreadable_session_recovers_every_draft() {
        let recovered = vec![
            SessionTab {
                id: "x1".into(),
                path: None,
                has_draft: true,
                caret: 0,
            },
            SessionTab {
                id: "x2".into(),
                path: None,
                has_draft: true,
                caret: 0,
            },
        ];
        let plan = plan_restore(SessionLoad::Unreadable { recovered });
        assert_eq!(plan.cleanup, Cleanup::KeepAll);
        assert_eq!(plan.windows.len(), 1);
        let ids: Vec<&str> = plan.windows[0].tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["x1", "x2"], "ids are kept so the drafts stay listed");
        assert!(
            plan.windows[0]
                .tabs
                .iter()
                .all(|t| t.recovered && t.source == TabSource::Draft)
        );

        let none = plan_restore(SessionLoad::Unreadable { recovered: vec![] });
        assert!(none.windows.is_empty());
        assert_eq!(none.cleanup, Cleanup::KeepAll);
        let empty = plan_restore(SessionLoad::Empty);
        assert!(empty.windows.is_empty());
        assert_eq!(empty.cleanup, Cleanup::None);
    }

    #[test]
    fn unreadable_session_on_disk_keeps_drafts() {
        let tmp = crate::testutil::TempDir::new("unreadable");
        let dir = tmp.path().to_path_buf();
        let store = lmte_session::SessionStore::open(&dir).unwrap();
        let id = lmte_session::new_tab_id();
        store.write_draft(&id, "keep me").unwrap();
        std::fs::write(dir.join("session.ini"), b"[session]\nversion=99\n").unwrap();
        let plan = plan_restore(store.load());
        assert_eq!(plan.cleanup, Cleanup::KeepAll);
        assert_eq!(plan.windows[0].tabs[0].id, id);
        assert_eq!(store.read_draft(&id).unwrap(), "keep me");
    }

    /// What a restored tab shows when it is first shown, for every source,
    /// as start-up read it before tabs were restored lazily.
    #[test]
    fn restored_text_by_source() {
        let tmp = crate::testutil::TempDir::new("restored");
        let file = tmp.path().join("a.md");
        std::fs::write(&file, "file text\r\n").unwrap();
        let limits = Limits::default();
        let gone = || Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        let denied = || Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        let draft = || Ok("draft text".to_owned());
        let src = |draft: bool| TabSource::File {
            path: file.clone(),
            draft,
        };

        // A file without a draft; a listed draft that is missing falls back
        // to the file.
        for (source, reader) in [(src(false), draft as fn() -> _), (src(true), gone)] {
            match read_restored(&source, false, &limits, reader) {
                Restored::File(f) => assert_eq!(f.text, "file text\r\n"),
                other => panic!("{other:?}"),
            }
        }
        // The draft wins; the file gives its line endings, not its text.
        match read_restored(&src(true), false, &limits, draft) {
            Restored::FileDraft {
                text,
                file: Some(f),
            } => {
                assert_eq!(text, "draft text");
                assert!(f.text.is_empty());
                assert_eq!(f.line_endings.insert, lmte_file::LineEnding::Crlf);
            }
            other => panic!("{other:?}"),
        }
        // The file is gone: the draft alone, or nothing.
        let missing = TabSource::File {
            path: tmp.path().join("missing.md"),
            draft: true,
        };
        assert_eq!(
            read_restored(&missing, false, &limits, draft),
            Restored::FileDraft {
                text: "draft text".into(),
                file: None
            }
        );
        assert!(matches!(
            read_restored(&missing, false, &limits, gone),
            Restored::Gone(_)
        ));
        // Never-saved tabs.
        assert_eq!(
            read_restored(&TabSource::Draft, true, &limits, draft),
            Restored::Draft {
                text: "draft text".into(),
                recovered: true
            }
        );
        assert_eq!(
            read_restored(&TabSource::Draft, false, &limits, gone),
            Restored::Empty
        );
        assert!(matches!(
            read_restored(&TabSource::Draft, true, &limits, gone),
            Restored::Gone(_)
        ));
        assert!(matches!(
            read_restored(&TabSource::Draft, false, &limits, denied),
            Restored::Gone(_)
        ));
        assert_eq!(
            read_restored(&TabSource::Empty, false, &limits, draft),
            Restored::Empty
        );
    }

    /// A restored file or draft with a very long line asks before it is
    /// shown, like opening one does.
    #[test]
    fn restored_long_lines_are_found() {
        let limits = Limits {
            warn_line_chars: 10,
            ..Limits::default()
        };
        let tmp = crate::testutil::TempDir::new("restored-long");
        let long = tmp.path().join("long.md");
        std::fs::write(&long, format!("short\n{}\n", "x".repeat(11))).unwrap();
        let file = read_restored(
            &TabSource::File {
                path: long.clone(),
                draft: false,
            },
            false,
            &limits,
            || unreachable!("no draft is read"),
        );
        assert_eq!(file.long_line(&limits), Some(11));
        let draft = Restored::Draft {
            text: format!("é{}", "y".repeat(10)),
            recovered: false,
        };
        assert_eq!(draft.long_line(&limits), Some(11));
        let over_file = Restored::FileDraft {
            text: "short".into(),
            file: None,
        };
        assert_eq!(
            over_file.long_line(&limits),
            None,
            "the draft is what shows"
        );
        assert_eq!(Restored::Empty.long_line(&limits), None);
    }

    #[test]
    fn file_tab_text_choice() {
        assert_eq!(pick_file_text(true, true, true), Pick::Draft);
        assert_eq!(pick_file_text(true, false, true), Pick::Draft);
        assert_eq!(pick_file_text(true, true, false), Pick::File);
        assert_eq!(pick_file_text(false, true, false), Pick::File);
        assert_eq!(pick_file_text(false, true, true), Pick::File);
        assert_eq!(pick_file_text(true, false, false), Pick::Gone);
        assert_eq!(pick_file_text(false, false, true), Pick::Gone);
    }
}
