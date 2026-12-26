//! Session and draft writes on one worker thread.
//!
//! Every write goes through `lmte_file::write_private` (temp file, fsync,
//! rename, directory fsync), which can take tens of milliseconds, so it runs
//! off the main thread. One thread and one queue keep the order the shell
//! asked for: the session file that lists a new tab is on disk before that
//! tab's first draft, and a draft deletion never overtakes an earlier write of
//! the same draft. [`Persist::flush`] waits until everything queued so far is
//! on disk (quit and forced saves).
//!
//! What could not be written (a full disk, a read-only file system) is kept
//! and tried again: the session before every later draft, so that it lists
//! each draft on disk, and everything every [`RETRY`] and at a flush. The
//! shell is told when writing starts to fail and when it works again, and
//! [`Persist::flush`] returns the reason, so quitting never drops text that
//! is not on disk.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use lmte_session::{Session, SessionStore};

enum Job {
    Session(Session),
    Draft { id: String, text: String },
    DeleteDraft(String),
    Clear,
    Flush(mpsc::SyncSender<Result<(), String>>),
}

/// The longest [`Persist::flush`] waits (a hung filesystem must not hang
/// quitting forever).
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// Failed writes are tried again this often.
const RETRY: Duration = Duration::from_secs(5);

pub struct Persist {
    store: SessionStore,
    tx: mpsc::Sender<Job>,
}

impl Persist {
    /// `on_health` runs on the worker thread: with the reason when a write
    /// fails after all was well, with `None` once everything is on disk.
    pub fn start(
        store: SessionStore,
        on_health: impl Fn(Option<String>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let mut worker = Worker {
            store: store.clone(),
            session: None,
            drafts: BTreeMap::new(),
            error: None,
        };
        thread::Builder::new()
            .name("lmte-persist".into())
            .spawn(move || {
                let mut failing = false;
                let mut tried = Instant::now();
                loop {
                    let job = if worker.is_behind() {
                        rx.recv_timeout(RETRY.saturating_sub(tried.elapsed()))
                    } else {
                        tried = Instant::now();
                        rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
                    };
                    match job {
                        Ok(job) => worker.run(job),
                        Err(RecvTimeoutError::Timeout) => {
                            worker.catch_up();
                            tried = Instant::now();
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    if worker.is_behind() != failing {
                        failing = !failing;
                        on_health(worker.error.clone().filter(|_| failing));
                    }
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
    /// [`FLUSH_TIMEOUT`] passed. An error when the session or a draft is not
    /// on disk then: the reason.
    pub fn flush(&self) -> Result<(), String> {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        self.send(Job::Flush(done_tx));
        match done_rx.recv_timeout(FLUSH_TIMEOUT) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err("The disk did not answer in time.".into()),
            Err(RecvTimeoutError::Disconnected) => Err("The session writer stopped.".into()),
        }
    }

    fn send(&self, job: Job) {
        if self.tx.send(job).is_err() {
            eprintln!("lmte: the session writer stopped; unsaved drafts are not being kept");
        }
    }
}

struct Worker {
    store: SessionStore,
    /// The newest session, while it is not on disk.
    session: Option<Session>,
    /// The newest text of each draft that is not on disk.
    drafts: BTreeMap<String, String>,
    /// Why the last write failed.
    error: Option<String>,
}

impl Worker {
    fn is_behind(&self) -> bool {
        self.session.is_some() || !self.drafts.is_empty()
    }

    fn run(&mut self, job: Job) {
        match job {
            Job::Session(s) => {
                self.session = Some(s);
                self.write_session();
            }
            Job::Draft { id, text } => {
                // The session on disk must list a draft, or the next launch
                // takes it for a stale one.
                self.write_session();
                self.drafts.insert(id.clone(), text);
                self.write_draft(&id);
            }
            Job::DeleteDraft(id) => {
                self.drafts.remove(&id);
                let result = self.store.delete_draft(&id);
                self.check("draft removal", result);
            }
            Job::Clear => {
                self.session = None;
                self.drafts.clear();
                let result = self.store.clear();
                self.check("session clear", result);
            }
            Job::Flush(done) => {
                self.catch_up();
                let _ = done.send(if self.is_behind() {
                    Err(self.error.clone().unwrap_or_default())
                } else {
                    Ok(())
                });
            }
        }
    }

    /// Tries again what could not be written.
    fn catch_up(&mut self) {
        self.write_session();
        for id in self.drafts.keys().cloned().collect::<Vec<_>>() {
            self.write_draft(&id);
        }
    }

    fn write_session(&mut self) {
        if let Some(s) = &self.session {
            let result = self.store.save(s);
            if self.check("session", result) {
                self.session = None;
            }
        }
    }

    fn write_draft(&mut self, id: &str) {
        let Some(text) = self.drafts.get(id) else {
            return;
        };
        let result = self.store.write_draft(id, text);
        // (An id that can never name a file is not worth trying again.)
        let never = matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::InvalidInput);
        if self.check("draft", result) || never {
            self.drafts.remove(id);
        }
    }

    fn check(&mut self, what: &str, result: std::io::Result<()>) -> bool {
        let Err(e) = result else { return true };
        eprintln!(
            "lmte: {what} write failed in {}: {e}",
            self.store.dir().display()
        );
        self.error = Some(e.to_string());
        false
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
        let p = Persist::start(SessionStore::open(&dir).unwrap(), |_| {}).unwrap();
        p.save_session(session_with(&["t1"]));
        for i in 0..50 {
            p.write_draft("t1", format!("version {i}"));
        }
        p.flush().unwrap();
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
        p.flush().unwrap();
        assert_eq!(
            p.store().read_draft("t2").unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(p.store().read_draft("t3").unwrap(), "back");

        // An invalid id is refused without stopping the worker.
        p.write_draft("../evil", "no".into());
        p.write_draft("t4", "still running".into());
        p.flush().unwrap();
        assert_eq!(p.store().read_draft("t4").unwrap(), "still running");
        assert!(!dir.join("evil.md").exists());

        p.clear();
        p.flush().unwrap();
        assert!(matches!(p.store().load(), SessionLoad::Empty));
    }

    /// Failed writes: the reason comes back from `flush`, the shell hears
    /// once that writing fails and once that it works again, and the session
    /// that lists the draft is written before the next draft.
    #[test]
    fn failed_writes_are_reported_and_made_up_for() {
        let tmp = crate::testutil::TempDir::new("persist-fail");
        let dir = tmp.path().join("state");
        let (tx, health) = mpsc::channel();
        let p = Persist::start(SessionStore::open(&dir).unwrap(), move |h| {
            let _ = tx.send(h);
        })
        .unwrap();
        // A file in the folder's place stops every write, also for root (the
        // CI containers), which permissions would not.
        let away = tmp.path().join("away");
        let block = || {
            std::fs::rename(&dir, &away).unwrap();
            std::fs::write(&dir, "").unwrap();
        };
        let unblock = || {
            std::fs::remove_file(&dir).unwrap();
            std::fs::rename(&away, &dir).unwrap();
        };
        block();
        p.save_session(session_with(&["t1"]));
        p.write_draft("t1", "one".into());
        p.write_draft("t1", "two".into());
        let why = p.flush().expect_err("nothing could be written");
        assert!(!why.is_empty());
        let wait = Duration::from_secs(10);
        // (The first failure is reported; `flush` gives the newest reason.)
        assert!(matches!(health.recv_timeout(wait), Ok(Some(w)) if !w.is_empty()));

        // Room again: the next draft brings the session along.
        unblock();
        p.write_draft("t1", "three".into());
        assert_eq!(health.recv_timeout(wait), Ok(None));
        assert_eq!(p.store().read_draft("t1").unwrap(), "three");
        match p.store().load() {
            SessionLoad::Loaded(s) => assert_eq!(s, session_with(&["t1"])),
            other => panic!("{other:?}"),
        }

        // Without another edit it is tried again after a while.
        block();
        p.write_draft("t1", "four".into());
        assert!(matches!(health.recv_timeout(wait), Ok(Some(_))));
        unblock();
        assert_eq!(health.recv_timeout(wait), Ok(None));
        assert_eq!(p.store().read_draft("t1").unwrap(), "four");
        p.flush().unwrap();
        assert!(health.try_recv().is_err(), "told once each");
    }
}
