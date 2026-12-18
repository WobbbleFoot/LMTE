//! Test helpers (no extra crates).

use std::path::PathBuf;

/// A fresh, unique path under the system temp dir (not created).
pub fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "lmte-shell-test-{tag}-{}-{nanos}-{n}",
        std::process::id()
    ))
}

/// A unique folder under the system temp dir, created now and removed with
/// everything in it when dropped, also when the test panics (tests unwind).
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let path = temp_dir(tag);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Seeded xorshift64 for randomized tests.
pub struct XorShift(pub u64);

impl XorShift {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test that panics still removes its folder (tests unwind).
    #[test]
    fn temp_dirs_go_away_when_a_test_panics() {
        let path = std::sync::Arc::new(std::sync::Mutex::new(PathBuf::new()));
        let p = path.clone();
        let result = std::panic::catch_unwind(move || {
            let dir = TempDir::new("panics");
            std::fs::write(dir.path().join("x.md"), "x").unwrap();
            *p.lock().unwrap() = dir.path().to_path_buf();
            panic!("a failing assertion");
        });
        assert!(result.is_err());
        let path = path.lock().unwrap().clone();
        assert!(!path.as_os_str().is_empty());
        assert!(!path.exists(), "{} was left behind", path.display());
    }
}
