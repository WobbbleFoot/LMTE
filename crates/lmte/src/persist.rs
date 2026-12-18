//! Session and draft writes on one worker thread.
//!
//! Every write goes through `lmte_file::write_private` (temp file, fsync,
//! rename, directory fsync), which can take tens of milliseconds, so it runs
//! off the main thread. One thread and one queue keep the order the shell
//! asked for: the session file that lists a new tab is on disk before that
//! tab's first draft, and a draft deletion never overtakes an earlier write of
//! the same draft. [`Persist::flush`] waits until everything queued so far is
//! on disk (quit and forced saves).

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use lmte_session::{Session, SessionStore};

enum Job {
    Session(Session),
    Draft { id: String, text: String },
    DeleteDraft(String),
    Clear,
    Flush(mpsc::SyncSender<()>),
}

/// The longest [`Persist::flush`] waits (a hung filesystem must not hang
/// quitting forever).
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Persist {
    store: SessionStore,
    tx: mpsc::Sender<Job>,
}

impl Persist {
    pub fn start(store: SessionStore) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let worker = store.clone();
        thread::Builder::new()
            .name("lmte-persist".into())
            .spawn(move || {
                for job in rx {
                    run(&worker, job);
                }
            })?;
        Ok(Self { store, tx })
    }

    /// The store, for the synchronous reads at startup.
    pub fn store(&self) -> &SessionStore {
        &self.store
    }

    pub fn save_session(&self, session: Session) {
        self.send(Job::Session(session));
    }

    pub fn write_draft(&self, id: &str, text: String) {
        self.send(Job::Draft {
            id: id.to_owned(),
            text,
        });
    }

    pub fn delete_draft(&self, id: &str) {
        self.send(Job::DeleteDraft(id.to_owned()));
    }

    /// Deletes session.ini and every draft (session restore turned off).
    pub fn clear(&self) {
        self.send(Job::Clear);
    }

    /// Blocks until every job queued before this call has finished, or
    /// [`FLUSH_TIMEOUT`] passed. Returns false on timeout.
    pub fn flush(&self) -> bool {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        self.send(Job::Flush(done_tx));
        done_rx.recv_timeout(FLUSH_TIMEOUT).is_ok()
    }

    fn send(&self, job: Job) {
        if self.tx.send(job).is_err() {
            eprintln!("lmte: the session writer stopped; unsaved drafts are not being kept");
        }
    }
}

fn run(store: &SessionStore, job: Job) {
    let result = match job {
        Job::Session(s) => store.save(&s).map_err(|e| ("session", e)),
        Job::Draft { id, text } => store.write_draft(&id, &text).map_err(|e| ("draft", e)),
        Job::DeleteDraft(id) => store.delete_draft(&id).map_err(|e| ("draft removal", e)),
        Job::Clear => store.clear().map_err(|e| ("session clear", e)),
        Job::Flush(done) => {
            let _ = done.send(());
            Ok(())
        }
    };
    if let Err((what, e)) = result {
        eprintln!(
            "lmte: {what} write failed in {}: {e}",
            store.dir().display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lmte_session::{SessionLoad, SessionTab, SessionWindow};

    fn session_with(ids: &[&str]) -> Session {
        Session {
            windows: vec![SessionWindow {
                tabs: ids
                    .iter()
                    .map(|id| SessionTab {
                        id: (*id).into(),
                        path: None,
                        has_draft: true,
                        caret: 0,
                    })
                    .collect(),
                active: 0,
                width: 0,
                height: 0,
                maximized: false,
            }],
        }
    }

    #[test]
    fn jobs_run_in_order_and_flush_waits() {
        let tmp = crate::testutil::TempDir::new("persist");
        let dir = tmp.path().to_path_buf();
        let p = Persist::start(SessionStore::open(&dir).unwrap()).unwrap();
        p.save_session(session_with(&["t1"]));
        for i in 0..50 {
            p.write_draft("t1", format!("version {i}"));
        }
        assert!(p.flush());
        assert_eq!(p.store().read_draft("t1").unwrap(), "version 49");
        match p.store().load() {
            SessionLoad::Loaded(s) => assert_eq!(s, session_with(&["t1"])),
            other => panic!("{other:?}"),
        }

        // A deletion after a write wins; a write after a deletion wins.
        p.write_draft("t2", "x".into());
        p.delete_draft("t2");
        p.delete_draft("t3");
        p.write_draft("t3", "back".into());
        assert!(p.flush());
        assert_eq!(
            p.store().read_draft("t2").unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(p.store().read_draft("t3").unwrap(), "back");

        // An invalid id is refused without stopping the worker.
        p.write_draft("../evil", "no".into());
        p.write_draft("t4", "still running".into());
        assert!(p.flush());
        assert_eq!(p.store().read_draft("t4").unwrap(), "still running");
        assert!(!dir.join("evil.md").exists());

        p.clear();
        assert!(p.flush());
        assert!(matches!(p.store().load(), SessionLoad::Empty));
    }
}
