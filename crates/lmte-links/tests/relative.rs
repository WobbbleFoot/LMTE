//! Relative links, anchors and network paths. Every test builds its own
//! files in a unique temp dir that is removed afterwards.

mod common;

use common::{TempDir, assert_refused, refusal};
use lmte_links::{LinkTarget, RefusalReason, classify, hover_text};

use RefusalReason::*;

#[track_caller]
fn local(dest: &str, doc_dir: &std::path::Path) -> (std::path::PathBuf, Option<String>) {
    match classify(dest, Some(doc_dir)) {
        LinkTarget::LocalFile { path, fragment } => (path, fragment),
        other => panic!("{dest:?}: expected LocalFile, got {other:?}"),
    }
}

#[test]
fn plain_relative_links_resolve_to_canonical_files() {
    let t = TempDir::new("plain");
    t.file("x.md");
    t.file("README.md");
    t.file("sub/doc.md");
    t.file("docs/My File.md");
    let dir = t.path();
    let sub = t.path().join("sub");

    assert_eq!(local("./x.md", dir), (t.canon("x.md"), None));
    assert_eq!(local("x.md", dir), (t.canon("x.md"), None));
    assert_eq!(local("../README.md", &sub), (t.canon("README.md"), None));
    assert_eq!(
        local("./../sub/./doc.md", &sub),
        (t.canon("sub/doc.md"), None)
    );
    assert_eq!(
        local("docs/My%20File.md", dir),
        (t.canon("docs/My File.md"), None)
    );
    // Unreserved letters may be encoded too, and are decoded once.
    assert_eq!(local("%78.md", dir), (t.canon("x.md"), None));
    assert_eq!(
        local("%2E%2E/README.md", &sub),
        (t.canon("README.md"), None)
    );

    // The returned path is absolute and has no `.` or `..` left.
    let (p, _) = local("../sub/../x.md", &sub);
    assert!(p.is_absolute());
    assert!(!p.components().any(|c| matches!(
        c,
        std::path::Component::ParentDir | std::path::Component::CurDir
    )));
}

#[test]
fn fragments_are_split_off_and_decoded_once() {
    let t = TempDir::new("frag");
    t.file("x.md");
    let dir = t.path();
    let x = t.canon("x.md");

    assert_eq!(
        local("x.md#section", dir),
        (x.clone(), Some("section".into()))
    );
    assert_eq!(
        local("./x.md#Section-2", dir),
        (x.clone(), Some("Section-2".into()))
    );
    assert_eq!(local("x.md#", dir), (x.clone(), None));
    assert_eq!(local("x.md#a?b", dir), (x.clone(), Some("a?b".into())));
    assert_eq!(local("x.md#a#b", dir), (x.clone(), Some("a#b".into())));
    assert_eq!(
        local("x.md#%C3%BCber", dir),
        (x.clone(), Some("über".into()))
    );
    assert_eq!(local("x.md#a%20b", dir), (x.clone(), Some("a b".into())));
    assert_eq!(local("x.md#%2541", dir), (x, Some("%41".into())));

    for f in [
        "x.md#a%0Ab",
        "x.md#%E2%80%AE",
        "x.md#%00",
        "x.md#%5C",
        "x.md#%C2%A0",
    ] {
        assert_refused(f, Some(dir), ForbiddenCharacters);
    }
    for f in ["x.md#%zz", "x.md#%", "x.md#%FF"] {
        assert_refused(f, Some(dir), Malformed);
    }
}

#[test]
fn queries_are_refused_before_anything_else() {
    let t = TempDir::new("query");
    t.file("x.md");
    for dest in [
        "x.md?q=1",
        "x.md?",
        "?q=1",
        "x.md?q=1#s",
        "./x.md?raw",
        "dir/x.md?x#y",
    ] {
        assert_refused(dest, Some(t.path()), RelativeQuery);
        assert_refused(dest, None, RelativeQuery);
    }
    // A `?` inside the fragment is not a query.
    assert!(classify("x.md#a?b", Some(t.path())).is_activatable());
    // An encoded `?` is part of the file name, not a query.
    t.file("odd?name.md");
    assert_eq!(
        local("odd%3Fname.md", t.path()),
        (t.canon("odd?name.md"), None)
    );
}

#[test]
fn only_md_markdown_and_txt_open_in_any_case() {
    let t = TempDir::new("ext");
    for name in [
        "a.md",
        "b.MD",
        "c.Md",
        "d.markdown",
        "e.MARKDOWN",
        "f.Markdown",
        "g.txt",
        "h.TXT",
        "i.tar.md",
        "j.sh.md",
    ] {
        t.file(name);
        assert_eq!(local(name, t.path()), (t.canon(name), None), "{name}");
    }
    for name in [
        "x.sh",
        "x.desktop",
        "x.md.sh",
        "x.mdx",
        "x.markdow",
        "x.text",
        "x.html",
        "x.py",
        "x.exe",
        "x",
        "x.md.",
        "Makefile",
        "x.txt~",
    ] {
        t.file(name);
        assert_refused(name, Some(t.path()), NotAnOpenableFile);
        assert_refused(&format!("./{name}"), Some(t.path()), NotAnOpenableFile);
    }
    // Trailing space hidden behind %20: the extension is "md ", not "md".
    t.file("y.md ");
    assert_refused("y.md%20", Some(t.path()), NotAnOpenableFile);
}

#[test]
fn symlinks_resolve_to_their_canonical_target() {
    let t = TempDir::new("symlink");
    t.file("x.md");
    t.file("x.sh");
    t.file("deep/target.md");
    t.symlink("link.md", "x.md");
    t.symlink("abs-link.md", t.path().join("deep/target.md"));
    t.symlink("sh-link.md", "x.sh");
    t.symlink("md-link.sh", "x.md");
    t.symlink("dangling.md", "missing.md");
    t.symlink("loop-a.md", "loop-b.md");
    t.symlink("loop-b.md", "loop-a.md");
    t.symlink("dirlink", "deep");
    let dir = t.path();

    let (p, _) = local("link.md", dir);
    assert_eq!(p, t.canon("x.md"));
    assert_ne!(p, dir.join("link.md"));
    assert_eq!(local("abs-link.md", dir), (t.canon("deep/target.md"), None));
    assert_eq!(
        local("dirlink/target.md", dir),
        (t.canon("deep/target.md"), None)
    );
    // The extension that counts is the target's.
    assert_eq!(local("md-link.sh", dir), (t.canon("x.md"), None));
    assert_refused("sh-link.md", Some(dir), NotAnOpenableFile);
    assert_refused("dangling.md", Some(dir), NotAnOpenableFile);
    assert_refused("loop-a.md", Some(dir), NotAnOpenableFile);
}

#[test]
fn symlink_targets_with_hidden_characters_are_refused() {
    let t = TempDir::new("symlink-bidi");
    t.file("a\u{202E}dm.hs.md");
    t.symlink("plain.md", "a\u{202E}dm.hs.md");
    t.file("tab\there.md");
    t.symlink("plain2.md", "tab\there.md");
    assert_refused("plain.md", Some(t.path()), ForbiddenCharacters);
    assert_refused("plain2.md", Some(t.path()), ForbiddenCharacters);
}

#[test]
fn non_regular_files_and_missing_files_are_refused() {
    let t = TempDir::new("nonregular");
    t.dir("y.md");
    t.dir("folder");
    let _socket =
        std::os::unix::net::UnixListener::bind(t.path().join("s.md")).expect("bind unix socket");
    let dir = t.path();
    for dest in [
        "y.md",
        "./y.md",
        "y.md/",
        "s.md",
        "missing.md",
        "folder/missing.md",
        "",
        ".",
        "..",
        "./",
        "folder",
    ] {
        assert_refused(dest, Some(dir), NotAnOpenableFile);
    }
    // A folder that does not exist (document moved away) refuses too.
    let gone = dir.join("gone");
    assert_refused("x.md", Some(&gone), NotAnOpenableFile);
}

#[test]
fn unsaved_documents_refuse_relative_links() {
    for dest in [
        "./x.md",
        "x.md",
        "../README.md",
        "docs/My%20File.md",
        "x.md#s",
        "",
    ] {
        assert_refused(dest, None, NoDocumentFolder);
    }
}

#[test]
fn decoded_paths_with_hidden_characters_are_refused() {
    let t = TempDir::new("decoded");
    t.file("x.md");
    for dest in [
        "x%00.md",
        "x%0A.md",
        "x%0D.md",
        "x%09.md",
        "x%7F.md",
        "x%C2%85.md",
        "x%E2%80%AEdm.md",
        "x%E2%81%A6.md",
        "x%E2%80%8B.md",
        "x%EF%BB%BF.md",
        "x%C2%A0.md",
        "x%E2%80%A8.md",
        "x%5C.md",
        "..%5Cx.md",
    ] {
        assert_refused(dest, Some(t.path()), ForbiddenCharacters);
        // The character check runs before the folder is needed.
        assert_refused(dest, None, ForbiddenCharacters);
    }
    for dest in ["x%ZZ.md", "x%.md", "x%4.md", "x%FF.md", "x%C3.md"] {
        assert_refused(dest, Some(t.path()), Malformed);
    }
}

#[test]
fn percent_decoding_happens_exactly_once() {
    let t = TempDir::new("once");
    t.file("My%20File.md");
    t.file("My File.md");
    assert_eq!(
        local("My%2520File.md", t.path()),
        (t.canon("My%20File.md"), None)
    );
    assert_eq!(
        local("My%20File.md", t.path()),
        (t.canon("My File.md"), None)
    );
}

#[test]
fn absolute_paths_are_filesystem_paths() {
    let t = TempDir::new("absolute");
    let file = t.file("abs.md");
    let other = TempDir::new("absolute-other");
    let dest = file.to_str().expect("utf-8 temp path");
    assert_eq!(local(dest, other.path()), (t.canon("abs.md"), None));
    // Still needs a saved document, like every relative reference.
    assert_refused(dest, None, NoDocumentFolder);
}

#[test]
fn hover_text_for_local_files_is_the_canonical_path() {
    let t = TempDir::new("hover");
    t.file("x.md");
    t.symlink("link.md", "x.md");
    let target = classify("link.md#s", Some(t.path()));
    assert_eq!(
        hover_text(&target),
        format!("Ctrl+click to open {}", t.canon("x.md").display())
    );
    assert_eq!(
        hover_text(&classify("x.sh", Some(t.path()))),
        "Not an openable .md, .markdown or .txt file"
    );
    assert_eq!(
        hover_text(&classify("x.md?q", Some(t.path()))),
        "Blocked: local link with a query"
    );
}

#[test]
fn anchors() {
    let a = |d: &str| classify(d, None);
    assert_eq!(
        a("#section"),
        LinkTarget::Anchor {
            fragment: "section".into()
        }
    );
    assert_eq!(
        a("#"),
        LinkTarget::Anchor {
            fragment: String::new()
        }
    );
    assert_eq!(
        a("#%C3%BCber-uns"),
        LinkTarget::Anchor {
            fragment: "über-uns".into()
        }
    );
    assert_eq!(
        a("#über"),
        LinkTarget::Anchor {
            fragment: "über".into()
        }
    );
    assert_eq!(
        a("#a%20b"),
        LinkTarget::Anchor {
            fragment: "a b".into()
        }
    );
    assert_eq!(
        a("#x?y"),
        LinkTarget::Anchor {
            fragment: "x?y".into()
        }
    );
    assert_eq!(
        a("#//x"),
        LinkTarget::Anchor {
            fragment: "//x".into()
        }
    );
    // An anchor never leaves the document, whatever it spells.
    assert_eq!(
        a("#javascript:alert(1)"),
        LinkTarget::Anchor {
            fragment: "javascript:alert(1)".into()
        }
    );
    // The folder does not matter for anchors.
    let t = TempDir::new("anchor");
    assert_eq!(
        classify("#s", Some(t.path())),
        LinkTarget::Anchor {
            fragment: "s".into()
        }
    );

    assert_refused("#a b", None, ForbiddenCharacters);
    assert_refused("#a%0Ab", None, ForbiddenCharacters);
    assert_refused("#%E2%80%AE", None, ForbiddenCharacters);
    assert_refused("#%E2%81%A7", None, ForbiddenCharacters);
    assert_refused("#%zz", None, Malformed);
    assert_refused("#%FF", None, Malformed);
}

#[test]
fn network_paths_are_refused() {
    let t = TempDir::new("netpath");
    for dest in [
        "//host/x.md",
        "//host",
        "///x.md",
        "//",
        "////x",
        "//host/share/x.md#s",
    ] {
        assert_refused(dest, None, NetworkPath);
        assert_refused(dest, Some(t.path()), NetworkPath);
    }
    // Encoded slashes are path bytes, not a network path, and resolve as a
    // local path (here: a missing one).
    assert_eq!(
        refusal("%2F%2Fhost/x.md", Some(t.path())),
        NotAnOpenableFile
    );
}
