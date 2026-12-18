//! Bundled font files (DESIGN.md "Type"). None ship yet; when they do, they
//! are added to Pango's font map with `pango_font_map_add_font_file` before
//! the first window. Anything missing or unreadable falls back silently to the
//! system fonts named in the CSS and view family lists.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk4 as gtk;

/// Folders searched, in order: `<prefix>/share/lmte/fonts` next to the
/// installed binary (`<prefix>/bin/lmte`), then, in debug builds only, the
/// source tree's `data/fonts` (development builds run from `target/`; a
/// release build never looks at the build machine's paths).
pub fn font_dirs(exe: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(prefix) = exe.and_then(Path::parent).and_then(Path::parent) {
        dirs.push(prefix.join("share").join("lmte").join("fonts"));
    }
    if cfg!(debug_assertions) {
        dirs.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("data")
                .join("fonts"),
        );
    }
    dirs
}

/// Font files in `dir` (`.ttf`, `.otf`, `.ttc`, any case), sorted, regular files only.
pub fn font_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"))
        })
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file()))
        .collect();
    files.sort();
    files
}

/// Adds the bundled fonts from the first folder that has any. Returns how many loaded.
pub fn load_bundled() -> usize {
    let exe = std::env::current_exe().ok();
    let Some(files) = font_dirs(exe.as_deref())
        .iter()
        .map(|d| font_files(d))
        .find(|f| !f.is_empty())
    else {
        return 0;
    };
    let Some(map) = gtk::Label::new(None).pango_context().font_map() else {
        return 0;
    };
    files
        .iter()
        .filter(|f| map.add_font_file(f).is_ok())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_cover_install_and_source_tree() {
        let dirs = font_dirs(Some(Path::new("/usr/bin/lmte")));
        assert_eq!(dirs[0], PathBuf::from("/usr/share/lmte/fonts"));
        let source_tree = usize::from(cfg!(debug_assertions));
        assert_eq!(dirs.len(), 1 + source_tree);
        if source_tree == 1 {
            assert!(dirs[1].ends_with("data/fonts"));
            // data/fonts need not exist; its grandparent is the workspace root.
            let root = dirs[1].parent().and_then(Path::parent).unwrap();
            assert!(root.join("Cargo.toml").exists());
            assert!(root.join("crates").join("lmte").exists());
        }
        assert_eq!(font_dirs(None).len(), source_tree);
    }

    #[test]
    fn only_font_files_are_picked() {
        let tmp = crate::testutil::TempDir::new("fonts");
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(dir.join("sub.ttf")).unwrap();
        for name in [
            "b.TTF",
            "a.otf",
            "c.ttc",
            "readme.txt",
            "x.ttf.bak",
            "noext",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let got: Vec<String> = font_files(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, ["a.otf", "b.TTF", "c.ttc"]);
        assert!(font_files(&dir.join("missing")).is_empty());
    }
}
