//! plan_save, save and write_private on real files: modes, owners, symlinks,
//! hard links, read-only files and directories, and no leftover temp files.

mod common;

use common::{TempDir, chmod, entries, is_root, mkfifo, mode, without_blocking};
use lmte_file::{
    FileFacts, InPlaceReason, SaveFacts, SaveMode, SavePlan, decide_save, plan_save, save,
    write_private,
};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

fn ino(p: &Path) -> u64 {
    fs::metadata(p).unwrap().ino()
}

fn is_symlink(p: &Path) -> bool {
    fs::symlink_metadata(p).unwrap().file_type().is_symlink()
}

#[test]
fn normal_file_plans_atomic_and_leaves_no_probe() {
    let dir = TempDir::new("plan-normal");
    let f = dir.file("a.md", b"old");
    assert_eq!(plan_save(&f).unwrap(), SavePlan::Atomic);
    assert_eq!(entries(dir.path()), ["a.md"]);
    assert_eq!(fs::read(&f).unwrap(), b"old");
}

#[test]
fn new_file_plans_atomic_without_creating_it() {
    let dir = TempDir::new("plan-new");
    assert_eq!(plan_save(&dir.join("new.md")).unwrap(), SavePlan::Atomic);
    assert!(entries(dir.path()).is_empty());
}

#[test]
fn missing_parent_is_an_error() {
    let dir = TempDir::new("plan-noparent");
    let p = dir.join("nope/new.md");
    assert_eq!(plan_save(&p).unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(
        save(&p, b"x", SaveMode::Atomic).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn atomic_save_replaces_the_file_and_leaves_nothing_behind() {
    let dir = TempDir::new("atomic");
    let f = dir.file("a.md", b"a much longer old content\n");
    let before = ino(&f);
    save(&f, b"new\n", SaveMode::Atomic).unwrap();
    assert_eq!(fs::read(&f).unwrap(), b"new\n");
    assert_ne!(ino(&f), before, "atomic save must rename a new inode in");
    assert_eq!(entries(dir.path()), ["a.md"]);
    // Empty content is a valid save too.
    save(&f, b"", SaveMode::Atomic).unwrap();
    assert_eq!(fs::read(&f).unwrap(), b"");
}

#[test]
fn atomic_save_keeps_the_mode() {
    let dir = TempDir::new("modes");
    for m in [0o640, 0o755, 0o600, 0o604, 0o444 | 0o200, 0o4755, 0o2750] {
        let f = dir.file("m.md", b"old");
        if fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(m)).is_err()
            || mode(&f) != m
        {
            continue; // set-id bits refused here
        }
        save(&f, b"new", SaveMode::Atomic).unwrap();
        assert_eq!(mode(&f), m, "mode {m:o}");
        assert_eq!(fs::read(&f).unwrap(), b"new");
        fs::remove_file(&f).unwrap();
    }
    assert!(entries(dir.path()).is_empty());
}

#[test]
fn new_file_gets_0666_minus_umask() {
    let dir = TempDir::new("newmode");
    // What any program gets for a new file here (0666 & !umask).
    let reference = dir.file("reference", b"");
    let p = dir.join("new.md");
    save(&p, b"hello", SaveMode::Atomic).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"hello");
    assert_eq!(mode(&p), mode(&reference));
    assert_ne!(mode(&p), 0o600, "temp-file mode leaked (or umask is 066)");
    assert_eq!(entries(dir.path()), ["new.md", "reference"]);
}

/// Our supplementary groups, from /proc/self/status.
fn our_groups() -> Vec<u32> {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("Groups:"))
        .map(|g| {
            g.split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn atomic_save_keeps_owner_and_group() {
    let dir = TempDir::new("owner");
    let f = dir.file("a.md", b"old");
    let (uid, gid) = {
        let m = fs::metadata(&f).unwrap();
        (m.uid(), m.gid())
    };
    save(&f, b"new", SaveMode::Atomic).unwrap();
    let m = fs::metadata(&f).unwrap();
    assert_eq!((m.uid(), m.gid()), (uid, gid));

    // A group other than the one new files get: only a chown keeps it.
    let Some(other) = our_groups().into_iter().find(|&g| g != gid) else {
        eprintln!("skipped the group part: only one group");
        return;
    };
    std::os::unix::fs::chown(&f, None, Some(other)).unwrap();
    chmod(&f, 0o640);
    save(&f, b"newer", SaveMode::Atomic).unwrap();
    let m = fs::metadata(&f).unwrap();
    assert_eq!((m.uid(), m.gid(), m.mode() & 0o7777), (uid, other, 0o640));
}

#[test]
fn symlink_stays_a_link_and_its_target_changes() {
    let dir = TempDir::new("symlink");
    let real = dir.file("real.md", b"old");
    let link = dir.join("CLAUDE.md");
    symlink("real.md", &link).unwrap();
    let chain = dir.join("chain.md");
    symlink("CLAUDE.md", &chain).unwrap();
    chmod(&real, 0o640);

    assert_eq!(plan_save(&link).unwrap(), SavePlan::Atomic);
    save(&link, b"via link", SaveMode::Atomic).unwrap();
    assert!(is_symlink(&link));
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("real.md"));
    assert_eq!(fs::read(&real).unwrap(), b"via link");
    assert_eq!(mode(&real), 0o640);

    save(&chain, b"via chain", SaveMode::Atomic).unwrap();
    assert!(is_symlink(&chain) && is_symlink(&link));
    assert_eq!(fs::read(&real).unwrap(), b"via chain");
    assert_eq!(entries(dir.path()), ["CLAUDE.md", "chain.md", "real.md"]);
}

#[test]
fn temp_file_goes_in_the_targets_directory() {
    // The link sits in a read-only directory; the target's directory is
    // writable. Saving works only if the temp file is made next to the target.
    if is_root() {
        return;
    }
    let dir = TempDir::new("link-dirs");
    let links = dir.dir("links");
    let docs = dir.dir("docs");
    let real = docs.join("real.md");
    fs::write(&real, b"old").unwrap();
    let link = links.join("link.md");
    symlink(&real, &link).unwrap();
    chmod(&links, 0o555);

    assert_eq!(plan_save(&link).unwrap(), SavePlan::Atomic);
    save(&link, b"new", SaveMode::Atomic).unwrap();
    assert_eq!(fs::read(&real).unwrap(), b"new");
    assert!(is_symlink(&link));
    assert_eq!(entries(&links), ["link.md"]);
    assert_eq!(entries(&docs), ["real.md"]);
}

#[test]
fn dangling_symlink_creates_its_target() {
    let dir = TempDir::new("dangling");
    let link = dir.join("link.md");
    symlink("target.md", &link).unwrap();
    assert_eq!(plan_save(&link).unwrap(), SavePlan::Atomic);
    save(&link, b"created", SaveMode::Atomic).unwrap();
    assert!(is_symlink(&link));
    assert_eq!(fs::read(dir.join("target.md")).unwrap(), b"created");
    assert_eq!(entries(dir.path()), ["link.md", "target.md"]);
}

#[test]
fn hard_link_needs_confirmation_and_in_place_keeps_it() {
    let dir = TempDir::new("hardlink");
    let a = dir.file("a.md", b"old old old");
    let b = dir.join("b.md");
    fs::hard_link(&a, &b).unwrap();
    let inode = ino(&a);

    let expected = SavePlan::NeedsInPlaceConfirm(InPlaceReason::HardLinked);
    assert_eq!(plan_save(&a).unwrap(), expected);
    assert_eq!(plan_save(&b).unwrap(), expected);

    save(&a, b"new", SaveMode::InPlace).unwrap();
    assert_eq!(fs::read(&b).unwrap(), b"new");
    assert_eq!((ino(&a), ino(&b)), (inode, inode));
    assert_eq!(fs::metadata(&a).unwrap().nlink(), 2);
    assert_eq!(entries(dir.path()), ["a.md", "b.md"]);
}

#[test]
fn read_only_file_plans_read_only() {
    if is_root() {
        return;
    }
    let dir = TempDir::new("ro-file");
    let f = dir.file("a.md", b"old");
    chmod(&f, 0o444);
    assert_eq!(plan_save(&f).unwrap(), SavePlan::ReadOnly);
    // Read-only wins over a hard link.
    fs::hard_link(&f, dir.join("b.md")).unwrap();
    assert_eq!(plan_save(&f).unwrap(), SavePlan::ReadOnly);
    assert_eq!(fs::read(&f).unwrap(), b"old");
    assert_eq!(mode(&f), 0o444);
    assert_eq!(entries(dir.path()), ["a.md", "b.md"]);
}

#[test]
fn read_only_directory_needs_confirmation_and_in_place_works() {
    if is_root() {
        return;
    }
    let dir = TempDir::new("ro-dir");
    let sub = dir.dir("docs");
    let f = sub.join("a.md");
    fs::write(&f, b"old content").unwrap();
    let inode = ino(&f);
    chmod(&sub, 0o555);

    assert_eq!(
        plan_save(&f).unwrap(),
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::DirectoryNotWritable)
    );
    let err = save(&f, b"atomic", SaveMode::Atomic).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    // A plain permission error is not the planted-link refusal.
    assert!(!lmte_file::is_refused_link(&err));
    assert_eq!(fs::read(&f).unwrap(), b"old content");
    assert_eq!(entries(&sub), ["a.md"]);

    save(&f, b"new", SaveMode::InPlace).unwrap();
    assert_eq!(fs::read(&f).unwrap(), b"new");
    assert_eq!(ino(&f), inode);
    assert_eq!(entries(&sub), ["a.md"]);

    // A new file there cannot be created at all.
    assert_eq!(plan_save(&sub.join("new.md")).unwrap(), SavePlan::ReadOnly);
}

#[test]
fn in_place_truncates_and_never_creates() {
    let dir = TempDir::new("inplace");
    let f = dir.file("a.md", b"a long line that will be shortened\n");
    let inode = ino(&f);
    save(&f, b"short", SaveMode::InPlace).unwrap();
    assert_eq!(fs::read(&f).unwrap(), b"short");
    assert_eq!(ino(&f), inode);

    let missing = dir.join("missing.md");
    assert_eq!(
        save(&missing, b"x", SaveMode::InPlace).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(entries(dir.path()), ["a.md"]);
}

#[test]
fn fifo_target_is_refused_without_blocking() {
    let dir = TempDir::new("save-fifo");
    let fifo = dir.join("pipe.md");
    mkfifo(&fifo);
    let p = fifo.clone();
    let plan = without_blocking(&fifo, move || plan_save(&p));
    assert_eq!(plan.unwrap_err().kind(), ErrorKind::InvalidInput);
    for mode in [SaveMode::Atomic, SaveMode::InPlace] {
        let p = fifo.clone();
        let result = without_blocking(&fifo, move || save(&p, b"x", mode));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    assert!(
        fs::symlink_metadata(&fifo)
            .unwrap()
            .file_type()
            .is_fifo_like()
    );
    assert_eq!(entries(dir.path()), ["pipe.md"]);
}

trait FifoLike {
    fn is_fifo_like(&self) -> bool;
}

impl FifoLike for fs::FileType {
    fn is_fifo_like(&self) -> bool {
        std::os::unix::fs::FileTypeExt::is_fifo(self)
    }
}

#[test]
fn directory_target_is_refused() {
    let dir = TempDir::new("save-dir");
    let sub = dir.dir("notes.md");
    assert_eq!(plan_save(&sub).unwrap_err().kind(), ErrorKind::InvalidInput);
    for mode in [SaveMode::Atomic, SaveMode::InPlace] {
        assert_eq!(
            save(&sub, b"x", mode).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    assert!(sub.is_dir());
    assert_eq!(entries(dir.path()), ["notes.md"]);
    assert!(entries(&sub).is_empty());
}

#[test]
fn write_private_makes_0600_file_and_0700_dirs() {
    let dir = TempDir::new("private");
    let state = dir.join("state");
    let p = state.join("lmte/session.ini");
    write_private(&p, b"[session]\n").unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"[session]\n");
    assert_eq!(mode(&p), 0o600);
    assert_eq!(mode(&state.join("lmte")), 0o700);
    assert_eq!(mode(&state), 0o700);
    assert_eq!(entries(&state.join("lmte")), ["session.ini"]);

    // Overwrite: atomic (new inode), still 0600, no leftovers.
    let before = ino(&p);
    write_private(&p, b"two").unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"two");
    assert_ne!(ino(&p), before);
    assert_eq!(entries(&state.join("lmte")), ["session.ini"]);
}

#[test]
fn write_private_tightens_an_existing_file_but_not_its_directory() {
    let dir = TempDir::new("private-existing");
    let sub = dir.dir("d");
    chmod(&sub, 0o755);
    let p = sub.join("draft-1.md");
    fs::write(&p, b"old").unwrap();
    chmod(&p, 0o644);
    write_private(&p, b"draft").unwrap();
    assert_eq!(mode(&p), 0o600);
    assert_eq!(mode(&sub), 0o755);
    assert_eq!(fs::read(&p).unwrap(), b"draft");
}

#[test]
fn write_private_replaces_a_symlink_without_touching_its_target() {
    let dir = TempDir::new("private-link");
    let elsewhere = dir.file("elsewhere", b"keep me");
    let p = dir.join("session.ini");
    symlink(&elsewhere, &p).unwrap();
    write_private(&p, b"state").unwrap();
    assert!(!is_symlink(&p));
    assert_eq!(fs::read(&p).unwrap(), b"state");
    assert_eq!(mode(&p), 0o600);
    assert_eq!(fs::read(&elsewhere).unwrap(), b"keep me");
}

#[test]
fn write_private_failure_leaves_no_temp_file() {
    let dir = TempDir::new("private-fail");
    // The rename over a non-empty directory fails after the temp file exists.
    let target = dir.dir("target");
    fs::write(target.join("inside"), b"x").unwrap();
    assert!(write_private(&target, b"data").is_err());
    assert_eq!(entries(dir.path()), ["target"]);
    assert_eq!(entries(&target), ["inside"]);
}

fn facts(file: Option<FileFacts>, dir_writable: bool) -> SaveFacts {
    SaveFacts {
        file,
        dir_writable,
        our_uid: 1000,
    }
}

fn existing(writable: bool, nlinks: u64, uid: u32, can_chown: bool) -> Option<FileFacts> {
    Some(FileFacts {
        writable,
        nlinks,
        uid,
        can_chown,
        can_chgrp: true,
        same_acl: true,
    })
}

#[test]
fn decision_covers_every_reason_in_order() {
    use InPlaceReason::*;
    use SavePlan::*;
    let ask = NeedsInPlaceConfirm;
    let no_group = |f| FileFacts {
        can_chgrp: false,
        ..f
    };
    for (f, expected) in [
        (facts(existing(true, 1, 1000, false), true), Atomic),
        // Another user's file: the copy would change its owner.
        (
            facts(existing(true, 1, 0, false), true),
            ask(OwnedByOtherUser),
        ),
        (
            facts(existing(true, 1, 1001, false), true),
            ask(OwnedByOtherUser),
        ),
        // Root can hand the copy to the owner.
        (facts(existing(true, 1, 1001, true), true), Atomic),
        (facts(existing(true, 2, 1000, false), true), ask(HardLinked)),
        (
            facts(existing(true, 1, 1000, false), false),
            ask(DirectoryNotWritable),
        ),
        // Priorities: read-only, then hard links, then directory, then owner.
        (facts(existing(false, 3, 0, false), false), ReadOnly),
        (facts(existing(false, 1, 1000, true), true), ReadOnly),
        (facts(existing(true, 3, 0, false), false), ask(HardLinked)),
        (
            facts(existing(true, 1, 0, false), false),
            ask(DirectoryNotWritable),
        ),
        // A group or access list the copy would lose; the owner comes first.
        (
            facts(existing(true, 1, 1000, true).map(no_group), true),
            ask(GroupNotKept),
        ),
        (
            facts(existing(true, 1, 1001, false).map(no_group), true),
            ask(OwnedByOtherUser),
        ),
        (
            facts(
                existing(true, 1, 1000, true).map(|f| FileFacts {
                    same_acl: false,
                    ..f
                }),
                true,
            ),
            ask(AccessListNotKept),
        ),
        // New files.
        (facts(None, true), Atomic),
        (facts(None, false), ReadOnly),
    ] {
        assert_eq!(decide_save(&f), expected, "{f:?}");
    }
}

/// The first of our groups that is not the one new files get, or `None`.
fn other_group(of: &Path) -> Option<u32> {
    let ours = fs::metadata(of).unwrap().gid();
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("Groups:"))?;
    line.split_whitespace()
        .filter_map(|g| g.parse().ok())
        .find(|&g| g != ours && std::os::unix::fs::chown(of, None, Some(g)).is_ok())
}

#[test]
fn atomic_save_keeps_a_group_we_belong_to() {
    let dir = TempDir::new("group");
    let f = dir.file("team.md", b"old");
    let Some(gid) = other_group(&f) else {
        eprintln!("skipped: this user has no second group");
        return;
    };
    chmod(&f, 0o660);
    assert_eq!(plan_save(&f).unwrap(), SavePlan::Atomic);
    save(&f, b"new", SaveMode::Atomic).unwrap();
    assert_eq!(fs::metadata(&f).unwrap().gid(), gid);
    assert_eq!(mode(&f), 0o660);
}

/// Runs the test `name` of this binary again inside a user namespace that maps
/// only our own ids, as a Flatpak sandbox does, with `path` in `LMTE_TEST_FILE`.
/// `None` when the system does not allow that.
fn in_user_namespace(name: &str, path: &Path) -> Option<std::process::Output> {
    let unshare = |args: &[&std::ffi::OsStr]| {
        std::process::Command::new("unshare")
            .args(["--user", "--map-current-user", "--"])
            .args(args)
            .env("LMTE_TEST_FILE", path)
            .output()
            .ok()
    };
    if !unshare(&["true".as_ref()])?.status.success() {
        return None;
    }
    let exe = std::env::current_exe().unwrap();
    unshare(&[
        exe.as_os_str(),
        "--exact".as_ref(),
        name.as_ref(),
        "--nocapture".as_ref(),
    ])
}

/// A sandbox cannot give the new file a group it has no id for: saving by
/// replacement would hand the group's rights to our own group.
#[test]
fn a_group_that_cannot_be_kept_asks_and_never_widens_access() {
    if let Some(f) = std::env::var_os("LMTE_TEST_FILE") {
        let f = Path::new(&f);
        assert!(matches!(
            plan_save(f).unwrap(),
            SavePlan::NeedsInPlaceConfirm(InPlaceReason::GroupNotKept)
        ));
        // Replaced all the same (the group changed after the plan).
        save(f, b"new", SaveMode::Atomic).unwrap();
        return;
    }
    let dir = TempDir::new("group-ns");
    let f = dir.file("team.md", b"old");
    if other_group(&f).is_none() {
        eprintln!("skipped: this user has no second group");
        return;
    }
    chmod(&f, 0o664);
    let name = "a_group_that_cannot_be_kept_asks_and_never_widens_access";
    let Some(out) = in_user_namespace(name, &f) else {
        eprintln!("skipped: no user namespaces here");
        return;
    };
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(&f).unwrap(), b"new");
    assert_eq!(mode(&f), 0o644, "our own group may do no more than others");
}

/// On a disk without room for the new text, the old text survives. Runs in a
/// namespace of its own, where it may mount a small tmpfs.
#[test]
fn in_place_save_on_a_full_disk_keeps_the_old_contents() {
    let dir = TempDir::new("full-disk");
    if let Some(mount) = std::env::var_os("LMTE_TEST_MOUNT") {
        let f = Path::new(&mount).join("a.md");
        let old = vec![b'o'; 200_000];
        fs::write(&f, &old).unwrap();
        let e = save(&f, &vec![b'n'; 2_000_000], SaveMode::InPlace).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::StorageFull, "{e}");
        assert!(fs::read(&f).unwrap() == old);
        save(&f, b"fits", SaveMode::InPlace).unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"fits");
        println!("ran on the small disk");
        return;
    }
    let out = std::process::Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount", "--", "sh", "-c"])
        .arg("mount -t tmpfs -o size=1m tmpfs \"$LMTE_TEST_MOUNT\" || exit 77; exec \"$0\" \"$@\"")
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "in_place_save_on_a_full_disk_keeps_the_old_contents",
        ])
        .arg("--nocapture")
        .env("LMTE_TEST_MOUNT", dir.path())
        .output();
    match out {
        Ok(out) if String::from_utf8_lossy(&out.stdout).contains("running 1 test") => {
            assert!(out.status.success(), "{out:?}");
        }
        _ => eprintln!("skipped: cannot mount a small disk here"),
    }
}

fn setfacl(args: &[&str], path: &Path) -> bool {
    std::process::Command::new("setfacl")
        .args(args)
        .arg(path)
        .status()
        .is_ok_and(|s| s.success())
}

/// With an ACL the group bits of the mode are the ACL's mask; a new file with
/// that mode and no ACL would open the file to its whole group.
#[test]
fn a_file_with_an_acl_asks_and_keeps_it_in_place() {
    let dir = TempDir::new("acl");
    let f = dir.file("shared.md", b"old");
    chmod(&f, 0o600);
    if !setfacl(&["-m", "u:65533:rw"], &f) {
        eprintln!("skipped: no setfacl or no ACLs here");
        return;
    }
    assert_eq!(mode(&f), 0o660);
    assert!(matches!(
        plan_save(&f).unwrap(),
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::AccessListNotKept)
    ));
    assert_eq!(entries(dir.path()), ["shared.md"]);
    // Replaced all the same: the mask does not become the group's rights.
    let g = dir.file("raced.md", b"old");
    chmod(&g, 0o600);
    assert!(setfacl(&["-m", "u:65533:rw"], &g));
    save(&g, b"new", SaveMode::Atomic).unwrap();
    assert_eq!(mode(&g), 0o600);
    save(&f, b"new", SaveMode::InPlace).unwrap();
    assert!(matches!(
        plan_save(&f).unwrap(),
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::AccessListNotKept)
    ));
    // An ACL that new files inherit from the folder comes back by itself.
    let sub = dir.dir("team");
    assert!(setfacl(&["-d", "-m", "u:65533:rw"], &sub));
    let inherited = sub.join("a.md");
    fs::write(&inherited, b"old").unwrap();
    assert_eq!(plan_save(&inherited).unwrap(), SavePlan::Atomic);
    // A file that came from elsewhere without it would gain it.
    let moved = sub.join("moved.md");
    fs::rename(dir.file("plain.md", b"old"), &moved).unwrap();
    assert!(matches!(
        plan_save(&moved).unwrap(),
        SavePlan::NeedsInPlaceConfirm(InPlaceReason::AccessListNotKept)
    ));
}
