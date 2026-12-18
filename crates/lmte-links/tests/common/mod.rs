//! Helpers shared by the integration tests: a self-deleting temp dir, a
//! seeded RNG and short assertions on [`LinkTarget`].

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use lmte_links::{LinkTarget, RefusalReason, Scheme, classify};

/// A fresh directory under `std::env::temp_dir()`, removed on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "lmte-links-{tag}-{}-{nanos}-{n}",
            std::process::id()
        ));
        // create_dir (not create_dir_all) fails if the name is taken, so the
        // directory is ours alone.
        std::fs::create_dir(&path).expect("create unique temp dir");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Creates a regular file (and its parent folders) and returns its path.
    pub fn file(&self, rel: &str) -> PathBuf {
        let p = self.path.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(&p, b"# test\n").expect("write test file");
        p
    }

    pub fn dir(&self, rel: &str) -> PathBuf {
        let p = self.path.join(rel);
        std::fs::create_dir_all(&p).expect("create dir");
        p
    }

    pub fn symlink(&self, rel: &str, target: impl AsRef<Path>) -> PathBuf {
        let p = self.path.join(rel);
        std::os::unix::fs::symlink(target, &p).expect("create symlink");
        p
    }

    /// The realpath of `rel` inside this directory.
    pub fn canon(&self, rel: &str) -> PathBuf {
        std::fs::canonicalize(self.path.join(rel)).expect("canonicalize test path")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// xorshift64*, seeded, for reproducible randomized tests.
pub struct XorShift(u64);

impl XorShift {
    pub fn new(seed: u64) -> Self {
        XorShift(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// Asserts `dest` is accepted as External and returns (uri, scheme).
#[track_caller]
pub fn external(dest: &str) -> (String, Scheme) {
    match classify(dest, None) {
        LinkTarget::External { uri, scheme } => (uri, scheme),
        other => panic!("{dest:?}: expected External, got {other:?}"),
    }
}

/// Asserts `dest` is accepted as External with exactly `uri`.
#[track_caller]
pub fn assert_external(dest: &str, uri: &str, scheme: Scheme) {
    assert_eq!(
        classify(dest, None),
        LinkTarget::External {
            uri: uri.to_owned(),
            scheme
        },
        "{dest:?}"
    );
}

/// Asserts `dest` is refused and returns the reason.
#[track_caller]
pub fn refusal(dest: &str, doc_dir: Option<&Path>) -> RefusalReason {
    let target = classify(dest, doc_dir);
    assert!(
        !target.is_activatable(),
        "{dest:?} must not be activatable, got {target:?}"
    );
    match target {
        LinkTarget::Refused { reason, .. } => reason,
        other => panic!("{dest:?}: expected Refused, got {other:?}"),
    }
}

#[track_caller]
pub fn assert_refused(dest: &str, doc_dir: Option<&Path>, reason: RefusalReason) {
    assert_eq!(refusal(dest, doc_dir), reason, "{dest:?}");
}
