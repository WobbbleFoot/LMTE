//! The overlay layers (layout, delimiter rows, monospace tables, refused
//! links, dim) after a parse result. They are re-diffed only where the result
//! can have changed them, so these tests check that "where" is complete: the
//! old document's blocks, the new one's, the ranges left alone while dirty,
//! and links whose classification changed without their text changing.

use super::*;

/// The edited view's decoration equals a fresh view's of the same text with
/// the caret at the same place, and its models equal the buffer.
fn assert_fresh(f: &Fixture, ctx: &str) {
    let fresh = Fixture::new(&f.text());
    fresh.place(f.imp().caret());
    fresh.wait_idle();
    assert_same(f, &fresh, ctx);
}

/// `f` and `fresh` have the same decoration (only the differences are
/// printed), and `f`'s models equal its buffer.
pub(crate) fn assert_same(f: &Fixture, fresh: &Fixture, ctx: &str) {
    f.assert_model_matches(ctx);
    let (a, z) = (f.decoration(), fresh.decoration());
    if a != z {
        let mut diff = Vec::new();
        let names: std::collections::BTreeSet<&String> =
            a.iter().chain(z.iter()).map(|(n, _)| n).collect();
        for n in names {
            let ra = a
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, r)| r.clone())
                .unwrap_or_default();
            let rz = z
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, r)| r.clone())
                .unwrap_or_default();
            if ra != rz {
                let only_a: Vec<_> = ra.iter().filter(|r| !rz.contains(r)).take(6).collect();
                let only_z: Vec<_> = rz.iter().filter(|r| !ra.contains(r)).take(6).collect();
                diff.push(format!(
                    "{n}: edited only {only_a:?}, fresh only {only_z:?}"
                ));
                let chars: Vec<char> = f.text().chars().collect();
                for r in only_a.iter().chain(only_z.iter()).take(2) {
                    let (lo, hi) = (r.start.saturating_sub(30), (r.end + 30).min(chars.len()));
                    let ctx: String = chars[lo..hi].iter().collect();
                    diff.push(format!("    {r:?} in {ctx:?} (from {lo})"));
                }
            }
        }
        panic!(
            "{ctx}: decoration differs from a fresh view (caret {})\n  {}\n text: {:?}",
            f.imp().caret(),
            diff.join("\n  "),
            f.text()
        );
    }
}

fn block_doc(text: &str) -> lmte_model::BlockDoc {
    lmte_model::BlockDoc::from_document(
        lmte_md::parse(text, &lmte_md::ParseOptions::default()).expect("parse"),
    )
}

/// Where two documents' blocks differ, as the union of every storage block
/// that has no identical block (same range, same known hash) in the other
/// document.
fn naive_changed(old: &lmte_model::BlockDoc, new: &lmte_model::BlockDoc) -> Vec<CharRange> {
    let same = |a: &lmte_model::BlockSpan, others: &[lmte_model::BlockSpan]| {
        a.hash != lmte_model::BlockSpan::NO_HASH
            && others
                .iter()
                .any(|o| o.range == a.range && o.hash == a.hash)
    };
    let (ob, nb): (Vec<_>, Vec<_>) = (
        old.storage_blocks().collect(),
        new.storage_blocks().collect(),
    );
    let mut out: Vec<CharRange> = nb
        .iter()
        .filter(|b| !same(b, &ob))
        .chain(ob.iter().filter(|b| !same(b, &nb)))
        .map(|b| b.range.clone())
        .filter(|r| !r.is_empty())
        .collect();
    crate::ranges::normalize(&mut out);
    out
}

/// An old block that starts left of the last changed block of the new
/// document keeps its start: the gap it covered (a blank line that splits
/// a list in the new document) is a changed region. Merging the second walk
/// into the first walk's last range lost it.
#[test]
fn changed_regions_cover_old_blocks_left_of_new_ones() {
    let old = block_doc("Intro.\n\n- one\n- two\n- three\n\nEnd.\n");
    let new = block_doc("Intro.\n\n- one\n\n> two\n- three\n\nEnd.\n");
    let got = crate::engine::changed_regions(&old, &new);
    assert_eq!(got, naive_changed(&old, &new));
    let list = old.blocks().nth(1).unwrap().range;
    assert!(
        got.iter()
            .any(|r| r.start <= list.start && r.end >= list.end),
        "the old list block {list:?} is not covered: {got:?}"
    );
    // Two touching lists whose line-layout item crosses from one into the
    // other: the converter merges the two blocks into one storage block
    // without a hash. It cannot be compared, so it is always a changed
    // region, even against an identical document.
    let text = "- [ ] task\n  - nested\n\n- [ ] a\n+ [ ] b\n\nEnd.\n";
    let merged = |text: &str| {
        let doc = lmte_md::parse(text, &lmte_md::ParseOptions::default()).expect("parse");
        let a = text.find("- [ ] a").unwrap();
        let z = text.find("+ [ ] b").unwrap() + "+ [ ] b\n".len();
        lmte_model::BlockDoc::with_extras(doc, vec![(a..z, 0)])
    };
    let (a, b) = (merged(text), merged(text));
    assert!(
        a.blocks().count() < a.storage_block_count(),
        "the blocks merged"
    );
    let got = crate::engine::changed_regions(&a, &b);
    let list_end = text.find("\n\nEnd").unwrap() + 1;
    assert!(
        got.iter().any(|r| r.start == 0 && r.end >= list_end),
        "the merged block is not a changed region: {got:?}"
    );
    assert_eq!(got, naive_changed(&a, &b));
    // Random pairs of documents built from the same pieces.
    let pieces = [
        "Intro.\n\n",
        "- one\n- two\n",
        "\n",
        "> quote\n",
        "1. a\n2. b\n",
        "| a |\n|---|\n| 1 |\n",
        "text\n",
        "```\ncode\n```\n",
    ];
    let mut rng = Rng::new(7);
    for _ in 0..2000 {
        let mut make = || {
            let mut s = String::new();
            for _ in 0..1 + rng.below(8) {
                s.push_str(pieces[rng.below(pieces.len())]);
            }
            s
        };
        let (a, b) = (block_doc(&make()), block_doc(&make()));
        assert_eq!(
            crate::engine::changed_regions(&a, &b),
            naive_changed(&a, &b)
        );
    }
}

/// Text the old document had in a block and the new one leaves between
/// blocks (a blank line) is re-diffed: the old block's region counts, not
/// only the new document's. Each case left a stale layout or delimiter-row
/// tag on the blank line.
#[test]
fn a_block_that_became_a_gap_loses_its_overlays() {
    gtk::test_synced(|| {
        for (name, text, needle, typed) in [
            (
                "ordered list, quote typed into the last item",
                "Intro.\n\n1. first\n2. second\n\nEnd paragraph here.\n",
                "ond\n",
                "\n\n> -",
            ),
            (
                "table, delimiter row deleted",
                "Intro.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nEnd paragraph here.\n",
                "|---|---|",
                "",
            ),
            (
                "bullet list, paragraph typed into the last item",
                "Intro.\n\n- first\n- second\n\nEnd paragraph here.\n",
                "ond\n",
                "\n\nplain ",
            ),
            (
                "quoted list split by a blank line",
                "Intro.\n\n> - one\n> - two\n> - three\n\nEnd paragraph here.\n",
                "> - two",
                "\n",
            ),
        ] {
            let f = Fixture::new(text);
            f.place(0);
            f.wait_idle();
            let b = f.buf();
            let at = f.offset_of(needle);
            if typed.is_empty() {
                let mut s = b.iter_at_offset(at as i32);
                let mut e = b.iter_at_offset((at + needle.chars().count()) as i32);
                b.delete_interactive(&mut s, &mut e, true);
            } else {
                f.place(at);
                b.insert_interactive_at_cursor(typed, true);
            }
            f.wait_idle();
            assert_fresh(&f, name);
        }
    });
}

/// Text typed between two blocks that one overlay tag spans (two touching
/// task lists get the same indent key, so GTK merges their tags) is outside
/// every block of both documents. It was dirty in the old document, so the
/// next result re-diffs it.
#[test]
fn text_typed_between_blocks_is_re_diffed() {
    gtk::test_synced(|| {
        let f = Fixture::new("Intro.\n\n- [ ] a\n+ [ ] b\n\nEnd paragraph here.\n");
        f.place(0);
        f.wait_idle();
        f.place(f.offset_of("+ [ ] b"));
        f.buf().insert_interactive_at_cursor("\n", true);
        f.wait_idle();
        assert_fresh(&f, "blank line typed between two task lists");
    });
}

/// Moving the document to another folder (Save As) re-classifies relative
/// links without changing a block: the refused underline follows the new
/// classification, and a later keystroke elsewhere keeps it right.
#[test]
fn refused_links_follow_the_document_folder() {
    gtk::test_synced(|| {
        let tmp = TempDir::new("lmte-view-refused");
        let base = tmp.path();
        let with_file = base.join("with");
        let without = base.join("without");
        std::fs::create_dir_all(&with_file).unwrap();
        std::fs::create_dir_all(&without).unwrap();
        std::fs::write(with_file.join("notes.md"), "# Notes\n").unwrap();
        let text = "# Plan\n\nIntro paragraph.\n\nSee [the notes](notes.md) for details.\n\n\
                    Last paragraph.\n";
        let f = Fixture::new(text);
        f.place(0);
        f.wait_idle();
        let at = f.offset_of("the notes") + 1;
        let refused = |f: &Fixture| f.kinds_at(at).contains(&TagKind::Refused);
        assert!(refused(&f), "untitled: a relative link is refused");
        f.view.set_document_dir(Some(with_file.clone()));
        f.wait_idle();
        assert!(!refused(&f), "in a folder with notes.md the link opens");
        f.assert_model_matches("folder with the file");
        f.view.set_document_dir(Some(without.clone()));
        f.wait_idle();
        assert!(refused(&f), "in a folder without notes.md it is refused");
        f.view.set_document_dir(Some(with_file.clone()));
        f.wait_idle();
        let b = f.buf();
        f.place(f.offset_of("Last"));
        b.insert_interactive_at_cursor("x", true);
        f.wait_idle();
        assert!(!refused(&f), "after a keystroke in another block");
        f.assert_model_matches("after the keystroke");
    });
}

const PIECES: &[&str] = &[
    "## Part\n\n",
    "See [bad](javascript:x) and [good](https://example.com/a) here.\n\n",
    "| a | b |\n|---|---|\n| 1 | 2 |\n\n",
    "> - quoted item\n>   ```\n>   qcode\n>   ```\n\n",
    "- [ ] task\n  - nested *it*\n    - four **b**\n\n",
    "- [ ] a\n+ [ ] b\n\n",
    "Some **bold** and *it* `code` text with the word bold.\n\n",
    "> quote **bold**\n> > deeper\n\n",
    "```sh\necho bold\n```\n\n",
    "1. first\n2. second\n\n",
    "> [!NOTE]\n> callout *x*\n\n",
    "Setext\n------\n\n",
];
const TYPED: &[&str] = &[
    "x",
    " ",
    "\n",
    "*",
    "**",
    "`",
    "| ",
    "- ",
    "> ",
    "word ",
    "[",
    "]",
    "#",
    "\n\n",
    "[r](javascript:y)",
    "| c |\n|---|\n| 3 |\n",
    "é",
];
const NEEDLES: &[&str] = &["bold", "the", "a", "*", "|", "- ", "\n\n", "`", "[ ]", "> "];
const WITH: &[&str] = &["BOLD", "", "**x**", "\n", "[x] ", "the", "~~", "> "];

/// Replace All of `needle` by `with`, as one user action.
fn replace_all(b: &gtk::TextBuffer, needle: &str, with: &str) -> usize {
    let text = b.text(&b.start_iter(), &b.end_iter(), true).to_string();
    let chars: Vec<char> = text.chars().collect();
    let n: Vec<char> = needle.chars().collect();
    let mut starts = Vec::new();
    let mut i = 0;
    while i + n.len() <= chars.len() {
        if chars[i..i + n.len()] == n[..] {
            starts.push(i);
            i += n.len();
        } else {
            i += 1;
        }
    }
    b.begin_user_action();
    let mut shift: i64 = 0;
    for s in &starts {
        let at = (*s as i64 + shift) as i32;
        let mut a = b.iter_at_offset(at);
        let mut z = b.iter_at_offset(at + n.len() as i32);
        b.delete(&mut a, &mut z);
        let mut a = b.iter_at_offset(at);
        b.insert(&mut a, with);
        shift += with.chars().count() as i64 - n.len() as i64;
    }
    b.end_user_action();
    starts.len()
}

/// Random typing, deletions, caret moves, Replace All with undo and redo,
/// in-buffer pastes and folder changes, with parse results landing between
/// edits; every few steps the decoration equals a fresh view's. Odd seeds
/// store lists one block per item, as long lists are.
/// `LMTE_OVERLAY_SEEDS` seeds from `LMTE_OVERLAY_FIRST_SEED`, with
/// `LMTE_OVERLAY_STEPS` steps each, run more; `LMTE_OVERLAY_CHECK_EVERY`
/// and `LMTE_OVERLAY_VERBOSE=1` help narrow a failure down.
#[test]
fn random_edits_keep_every_overlay_exact() {
    let env = |k: &str, d: usize| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    // Seeds 0 and 1 left layout tags on blank lines; seed 7 a Dim tag in a
    // block merged into a storage block.
    let first = env("LMTE_OVERLAY_FIRST_SEED", 0) as u64;
    let seeds: Vec<u64> = match std::env::var("LMTE_OVERLAY_SEEDS") {
        Ok(_) => (first..first + env("LMTE_OVERLAY_SEEDS", 3) as u64).collect(),
        Err(_) => vec![0, 1, 7],
    };
    let steps = env("LMTE_OVERLAY_STEPS", 80);
    let every = env("LMTE_OVERLAY_CHECK_EVERY", 10).max(1);
    let verbose = env("LMTE_OVERLAY_VERBOSE", 0) == 1;
    gtk::test_synced(move || {
        let tmp = TempDir::new("lmte-view-overlay");
        let dir = tmp.path().to_path_buf();
        /// Puts the worker's list splitting back when dropped.
        struct Split;
        impl Drop for Split {
            fn drop(&mut self) {
                crate::worker::SPLIT_LIST_BYTES.store(0, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let _split = Split;
        for seed in seeds {
            // Odd seeds: lists over 48 bytes are one block per item, as
            // long lists are.
            let split = if seed % 2 == 1 { 48 } else { 0 };
            crate::worker::SPLIT_LIST_BYTES.store(split, std::sync::atomic::Ordering::Relaxed);
            let mut rng = Rng::new(0x9E37_79B9_7F4A_7C15 ^ (seed + 1).wrapping_mul(0x1000_0001));
            let mut text = String::new();
            let want = 3000 + rng.below(3000);
            while text.chars().count() < want {
                text.push_str(PIECES[rng.below(PIECES.len())]);
            }
            let f = Fixture::new(&text);
            f.place(0);
            f.wait_idle();
            let b = f.buf();
            let sb = f.view.source_buffer();
            for step in 0..steps {
                let len = b.char_count() as usize;
                let op = rng.below(13);
                if verbose {
                    eprintln!("step {step}: op {op} caret {} len {len}", f.imp().caret());
                }
                match op {
                    0..=3 => {
                        let it = b.iter_at_offset(rng.below(len + 1) as i32);
                        if it.is_cursor_position() {
                            b.place_cursor(&it);
                        }
                        if verbose {
                            eprintln!("  placed at {} text {:?}", f.imp().caret(), f.text());
                        }
                        for _ in 0..1 + rng.below(4) {
                            let piece = TYPED[rng.below(TYPED.len())];
                            b.insert_interactive_at_cursor(piece, true);
                            let spin = rng.chance(1, 3);
                            if verbose {
                                eprintln!("  typed {piece:?} spin {spin}");
                            }
                            if spin {
                                spin_now();
                            }
                        }
                    }
                    4 if len > 2 => {
                        let at = rng.below(len - 1);
                        let n = 1 + rng.below(30.min(len - at));
                        let mut s = b.iter_at_offset(at as i32);
                        let mut e = b.iter_at_offset((at + n) as i32);
                        b.delete(&mut s, &mut e);
                    }
                    5 if len > 0 => {
                        for _ in 0..1 + rng.below(4) {
                            let c = f.imp().caret();
                            if c > 0 {
                                let mut s = b.iter_at_offset(c as i32 - 1);
                                let mut e = b.iter_at_offset(c as i32);
                                b.delete(&mut s, &mut e);
                            }
                        }
                    }
                    6 | 7 => {
                        for _ in 0..1 + rng.below(3) {
                            let it = b.iter_at_offset(rng.below(len + 1) as i32);
                            if it.is_cursor_position() {
                                b.place_cursor(&it);
                            }
                            if rng.chance(1, 2) {
                                spin_now();
                            }
                        }
                    }
                    8 => {
                        let n = replace_all(
                            &b,
                            NEEDLES[rng.below(NEEDLES.len())],
                            WITH[rng.below(WITH.len())],
                        );
                        if n > 0 && rng.chance(1, 2) {
                            spin_now();
                            sb.undo();
                        }
                    }
                    9 if sb.can_undo() => sb.undo(),
                    10 if sb.can_redo() => sb.redo(),
                    11 => {
                        // Save As into another folder: relative links
                        // re-classify without a block changing.
                        let to = if rng.chance(1, 2) {
                            Some(dir.clone())
                        } else {
                            None
                        };
                        f.view.set_document_dir(to);
                    }
                    _ if len > 4 => {
                        // In-buffer paste (copies tags).
                        let a = rng.below(len - 1);
                        let z = (a + 1 + rng.below(40)).min(len);
                        let mut dst = b.iter_at_offset(rng.below(len + 1) as i32);
                        b.insert_range(
                            &mut dst,
                            &b.iter_at_offset(a as i32),
                            &b.iter_at_offset(z as i32),
                        );
                    }
                    _ => {}
                }
                if b.char_count() > 12_000 {
                    let mut s = b.iter_at_offset(8_000);
                    let mut e = b.end_iter();
                    b.delete(&mut s, &mut e);
                }
                match rng.below(6) {
                    0 => spin_for(Duration::from_millis(30 + rng.below(120) as u64)),
                    1 | 2 => spin_now(),
                    _ => {}
                }
                if step % every == every - 1 || step + 1 == steps {
                    f.wait_idle();
                    // A fresh view has the same folder.
                    let fresh_dir = f.imp().doc_dir.borrow().clone();
                    let fresh = Fixture::new("");
                    fresh.view.set_document_dir(fresh_dir);
                    fresh.view.set_text(&f.text());
                    fresh.place(f.imp().caret());
                    fresh.wait_idle();
                    assert_same(&f, &fresh, &format!("seed {seed} step {step}"));
                }
            }
        }
    });
}
