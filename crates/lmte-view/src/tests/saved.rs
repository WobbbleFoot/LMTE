//! The buffer's modified flag against the text last saved: the app deletes
//! the draft and closes without asking when the flag is off, so it must never
//! be off while the text differs from the file.

use super::review::replace_all;
use super::*;
use crate::buffer::LmteBuffer;
use sourceview5::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

fn text(b: &LmteBuffer) -> String {
    b.text(&b.start_iter(), &b.end_iter(), true).to_string()
}

/// One user action per character, as typing is.
fn typed(b: &LmteBuffer, s: &str) {
    for c in s.chars() {
        b.insert_interactive_at_cursor(&c.to_string(), true);
    }
}

/// Every `modified-changed`: the flag and the text at that moment.
fn heard(b: &LmteBuffer) -> Rc<RefCell<Vec<(bool, String)>>> {
    let v: Rc<RefCell<Vec<(bool, String)>>> = Rc::default();
    let w = v.clone();
    b.connect_modified_changed(move |b| {
        w.borrow_mut().push((
            b.is_modified(),
            b.text(&b.start_iter(), &b.end_iter(), true).to_string(),
        ));
    });
    v
}

/// GTK forgets the save point when text is typed after it, and called the
/// buffer unmodified once the undo had passed it.
#[test]
fn undoing_past_the_last_save_is_a_change() {
    gtk::test_synced(|| {
        let b = LmteBuffer::new();
        typed(&b, "file\none\n");
        b.set_modified(false);
        typed(&b, "two\n");
        let heard = heard(&b);
        let mut seen = Vec::new();
        while b.can_undo() {
            b.undo();
            let t = text(&b);
            assert_eq!(b.is_modified(), t != "file\none\n", "undone to {t:?}");
            seen.push(t);
        }
        while b.can_redo() {
            b.redo();
            let t = text(&b);
            assert_eq!(b.is_modified(), t != "file\none\n", "redone to {t:?}");
            seen.push(t);
        }
        assert!(seen.iter().any(|t| t == "file\none\n"), "{seen:?}");
        assert!(seen.iter().any(|t| t.is_empty()), "{seen:?}");
        // Nobody was told of a clean buffer with another text, not even
        // during an undo, and nobody twice of the same.
        let heard = heard.borrow();
        assert!(!heard.is_empty());
        for (i, (modified, t)) in heard.iter().enumerate() {
            assert_eq!(*modified, t != "file\none\n", "{heard:?}");
            assert!(i == 0 || heard[i - 1].0 != *modified, "{heard:?}");
        }
    });
}

#[test]
fn random_edits_saves_and_undos_never_call_a_changed_text_saved() {
    gtk::test_synced(|| {
        for seed in 0..40u64 {
            let mut rng = Rng::new(0x5A7E_0000 + seed);
            let f = Fixture::new("some words\nand more\n");
            let b = f.view.source_buffer();
            b.set_modified(false);
            let mut saved = f.text();
            for step in 0..80 {
                let at = |n: usize| b.iter_at_offset((n % (b.char_count() as usize + 1)) as i32);
                let op = rng.below(10);
                let steps = if op == 7 {
                    b.can_redo()
                } else {
                    op > 7 && b.can_undo()
                };
                match op {
                    0 => b.place_cursor(&at(rng.below(1000))),
                    1..=3 => {
                        let s = ["a", " ", "\n", "xy"][rng.below(4)];
                        b.insert_interactive_at_cursor(s, true);
                    }
                    4 => {
                        let x = rng.below(1000);
                        b.select_range(&at(x), &at(x + 3));
                        b.delete_selection(true, true);
                    }
                    // (The same length: only the text itself tells.)
                    5 => {
                        replace_all(&b, "a", "o");
                    }
                    6 if rng.chance(1, 2) => {
                        b.set_modified(false);
                        saved = f.text();
                    }
                    7 => b.redo(),
                    _ => b.undo(),
                }
                let same = f.text() == saved;
                assert!(
                    b.is_modified() || same,
                    "seed {seed} step {step} op {op}: {:?} is not {saved:?}",
                    f.text()
                );
                if steps {
                    assert_eq!(b.is_modified(), !same, "seed {seed} step {step} op {op}");
                }
            }
        }
    });
}

/// An unsaved draft is not in any file: no undo makes it a saved text.
#[test]
fn a_draft_stays_modified_through_undo() {
    gtk::test_synced(|| {
        for draft in ["draft text", ""] {
            let f = Fixture::new("");
            f.view.set_text(draft);
            let b = f.view.source_buffer();
            b.set_modified(true);
            b.select_range(&b.start_iter(), &b.end_iter());
            b.delete_selection(true, true);
            b.insert_interactive_at_cursor("x", true);
            while b.can_undo() {
                b.undo();
                assert!(b.is_modified(), "{draft:?} undone to {:?}", f.text());
            }
            while b.can_redo() {
                b.redo();
                assert!(b.is_modified(), "{draft:?} redone to {:?}", f.text());
            }
        }
        // A new, empty tab goes back to unmodified.
        let f = Fixture::new("");
        let b = f.view.source_buffer();
        b.insert_interactive_at_cursor("x", true);
        assert!(b.is_modified());
        b.undo();
        assert!(!b.is_modified());
    });
}

/// Text typed while a save was being written: the file holds the text the
/// save began with.
#[test]
fn a_save_overtaken_by_typing_is_the_new_saved_text() {
    gtk::test_synced(|| {
        let f = Fixture::new("old");
        let b = f.view.source_buffer();
        b.set_modified(false);
        b.place_cursor(&b.end_iter());
        b.insert_interactive_at_cursor("\n", true);
        let written = f.text();
        b.insert_interactive_at_cursor("y", true);
        f.view.note_saved_text(&written);
        assert!(b.is_modified());
        b.undo();
        assert_eq!((f.text(), b.is_modified()), (written, false));
        b.undo();
        assert_eq!((f.text().as_str(), b.is_modified()), ("old", true));
    });
}

/// Undone to the old saved text, or back to the text being written, while a
/// save is written: the flag is about the new text once it is in the file.
#[test]
fn a_save_overtaken_by_undo_corrects_the_flag() {
    gtk::test_synced(|| {
        let f = Fixture::new("old");
        let b = f.view.source_buffer();
        b.set_modified(false);
        b.insert_interactive_at_cursor("x", true);
        let written = f.text();
        b.undo();
        assert_eq!((f.text().as_str(), b.is_modified()), ("old", false));
        f.view.note_saved_text(&written);
        assert!(b.is_modified(), "the file holds {written:?}");
        b.redo();
        assert_eq!((f.text(), b.is_modified()), (written, false));

        b.insert_interactive_at_cursor("\n", true);
        let written = f.text();
        b.insert_interactive_at_cursor("y", true);
        b.undo();
        assert_eq!((f.text(), b.is_modified()), (written.clone(), true));
        f.view.note_saved_text(&written);
        assert!(!b.is_modified(), "the file holds this text");
    });
}

/// What the check costs (printed).
#[test]
#[ignore = "timing"]
fn perf_saved_text() {
    gtk::test_synced(|| {
        for mb in [1usize, 5, 20] {
            let b = LmteBuffer::new();
            b.set_text(&"Some words of a line, and the end of it.\n".repeat(mb * 1_000_000 / 41));
            let t = cpu_time();
            b.set_modified(false);
            println!("{mb} MB: note the saved text {:?}", cpu_time() - t);
            b.insert_interactive_at_cursor("ab", true);
            b.insert_interactive_at_cursor("\n", true);
            for what in ["other length", "same length"] {
                let t = cpu_time();
                b.undo();
                println!("{mb} MB: undo, {what} {:?}", cpu_time() - t);
            }
        }
    });
}
