//! Re-parse costs that grow with the document instead of the change: source
//! tables re-revealed after every parse, and reveal changes far apart
//! re-diffing everything between them.

use super::*;
use lmte_model::BlockSpan;

fn block_hash_at(f: &Fixture, offset: usize) -> u64 {
    let eng = f.imp().eng.borrow();
    let doc = eng.doc.as_ref().expect("parsed");
    let blocks: Vec<BlockSpan> = doc.blocks().collect();
    let i = blocks.partition_point(|b| b.range.end <= offset);
    let b = &blocks[i];
    assert!(b.range.start <= offset, "no block at {offset}");
    b.hash
}

/// A table shown as source keeps its reveal through a new parse: the parse
/// result comes in with the table's markers already revealed, so its block
/// compares equal to the previous document's and an edit elsewhere is
/// diffed as a small change, not the whole document again.
#[test]
fn source_tables_stay_revealed_across_parses() {
    gtk::test_synced(|| {
        let wide = "x".repeat(90);
        let text = format!(
            "# Title\n\nfirst paragraph\n\n| a | b |\n|---|---|\n| {wide} | {wide} |\n\nlast words\n"
        );
        // 800 px wide, the size `wait_idle` keeps (a resize would re-pad).
        let f = Fixture::new(&text);
        f.wait_idle();
        assert!(f.imp().eng.borrow().source_tables.contains(&0));
        // The first parse after the table went to source mode settles it.
        f.place(f.offset_of("first paragraph") + 5);
        let b = f.buf();
        b.insert_interactive_at_cursor("y", true);
        f.wait_idle();
        let table_at = f.offset_of("| a |");
        let hash_before = block_hash_at(&f, table_at);
        assert_ne!(hash_before, BlockSpan::NO_HASH);
        // Changes over 100 characters refresh the overlays everywhere; the
        // table block alone is over that, the edited paragraph is not.
        f.imp().eng.borrow_mut().tune = Some((crate::engine::CHUNK, 100));
        let results = f.imp().counters.get().0;
        crate::prof::reset();
        b.insert_interactive_at_cursor("y", true);
        f.wait_idle();
        assert!(f.imp().counters.get().0 > results, "no new parse result");
        assert_eq!(
            crate::prof::calls("overlay target: dim"),
            0,
            "the parse result counted as a large change"
        );
        assert!(crate::prof::calls("diff_in(slice)") >= 1);
        assert_eq!(crate::prof::calls("diff(full)"), 0);
        // The table's markers are still shown dimmed, not transparent.
        let p = f.offset_of("| b");
        assert!(f.kinds_at(p).contains(&TagKind::Dim));
        assert!(!f.kinds_at(p).contains(&TagKind::Role(Role::Transparent)));
        assert_eq!(block_hash_at(&f, f.offset_of("| a |")), hash_before);
        f.assert_model_matches("after the edit");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

/// Moving the caret between two far-apart groups re-diffs those two blocks
/// only: the blocks between keep their hashes (so later diffs still skip
/// them) and the result equals a fresh decoration.
#[test]
fn a_far_caret_move_touches_only_the_two_blocks() {
    gtk::test_synced(|| {
        let mut text = String::from("# Top heading\n\n");
        for i in 0..200 {
            text.push_str(&format!("Paragraph {i} with **bold** words.\n\n"));
        }
        text.push_str("## Bottom heading\n");
        let f = Fixture::new(&text);
        f.place(2);
        f.wait_idle();
        let middle = f.offset_of("Paragraph 100");
        assert_ne!(block_hash_at(&f, middle), BlockSpan::NO_HASH);
        f.place(f.offset_of("Bottom") + 1);
        f.wait_idle();
        assert_ne!(
            block_hash_at(&f, middle),
            BlockSpan::NO_HASH,
            "a block between the two reveals was invalidated"
        );
        // The bottom heading's markers are revealed, the top one's hidden again.
        let top = 0;
        let bottom = f.offset_of("## Bottom");
        assert!(f.kinds_at(bottom).contains(&TagKind::Dim));
        assert!(f.kinds_at(top).contains(&TagKind::Role(Role::Hidden)));
        f.assert_model_matches("after the move");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

#[test]
fn reveal_regions_widen_to_blocks_and_cap_their_number() {
    gtk::test_synced(|| {
        let mut text = String::new();
        for i in 0..40 {
            text.push_str(&format!("Line {i} with *em*.\n\n"));
        }
        let f = Fixture::new(&text);
        f.wait_idle();
        let eng = f.imp().eng.borrow();
        let blocks: Vec<BlockSpan> = eng.doc.as_ref().unwrap().blocks().collect();
        let b3 = blocks[3].range.clone();
        let b9 = blocks[9].range.clone();
        // Two ranges inside two blocks: the two blocks.
        let r = eng.reveal_regions(&[b3.start + 1..b3.start + 2, b9.start + 2..b9.start + 3]);
        assert_eq!(r, vec![b3.clone(), b9.clone()]);
        // Two ranges in one block merge.
        let r = eng.reveal_regions(&[b3.start..b3.start + 1, b3.start + 2..b3.start + 4]);
        assert_eq!(r, vec![b3.clone()]);
        // Many: one covering range.
        let many: Vec<CharRange> = blocks[..20]
            .iter()
            .map(|b| b.range.start..b.range.start + 1)
            .collect();
        let r = eng.reveal_regions(&many);
        assert_eq!(r, vec![blocks[0].range.start..blocks[19].range.end]);
    });
}

/// A parse result is applied while GTK lays out a large buffer in the
/// background (GtkTextView validates lines in an idle at HIGH_IDLE + 25 until
/// it is done). Delivered at DEFAULT_IDLE, as `MainContext::invoke` does, it
/// waited for the whole buffer to be laid out: seconds on a 1 MB file.
#[test]
fn parse_results_arrive_while_gtk_lays_out() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Title\n\nsome text\n");
        f.wait_idle();
        let results = f.imp().counters.get().0;
        let until = Instant::now() + Duration::from_millis(1500);
        let validate = glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + 25);
        let _busy = glib::idle_add_local_full(validate, move || {
            std::thread::sleep(Duration::from_millis(1));
            if Instant::now() < until {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        let b = f.buf();
        b.insert(&mut b.end_iter(), "more **bold** text\n");
        let started = Instant::now();
        let c = glib::MainContext::default();
        while f.imp().counters.get().0 == results && Instant::now() < until {
            c.iteration(true);
        }
        assert!(
            f.imp().counters.get().0 > results,
            "the parse result waited for the layout source"
        );
        assert!(
            started.elapsed() < Duration::from_millis(1000),
            "{:?}",
            started.elapsed()
        );
        spin_for(until.saturating_duration_since(Instant::now()));
        f.wait_idle();
        assert!(
            f.kinds_at(f.offset_of("bold"))
                .contains(&TagKind::Role(Role::Strong))
        );
        f.assert_model_matches("after the busy layout");
    });
}

/// A document with every overlay layer in use: refused links (refused),
/// a wide table shown as source (mono), drawn tables (delimiter rows), lists
/// and code in quotes (layout) and revealed markers (dim).
fn overlay_doc(units: usize) -> String {
    let wide = "w".repeat(120);
    let unit = format!(
        "## Part\n\nSee [bad](javascript:x) and [good](https://example.com/a) here.\n\n\
         | a | b |\n|---|---|\n| 1 | 2 |\n\n| x | y |\n|---|---|\n| {wide} | z |\n\n\
         > - quoted item\n>   ```\n>   qcode\n>   ```\n\n- [ ] task\n  - nested\n\n"
    );
    unit.repeat(units)
}

/// After a parse result the overlay layers are re-diffed only in the blocks
/// that changed: a keystroke costs no whole-document overlay diff, and after
/// random edits every layer equals a fresh decoration of the same text.
#[test]
fn overlays_are_refreshed_only_where_a_result_changed_blocks() {
    gtk::test_synced(|| {
        let f = Fixture::new(&overlay_doc(12));
        f.place(0);
        f.wait_idle();
        let b = f.buf();
        // One keystroke in a paragraph in the middle.
        f.place(f.text().len() / 2);
        f.wait_idle();
        crate::prof::reset();
        let at = f.offset_of("here.\n\n| a") + 2;
        f.place(at);
        b.insert_interactive_at_cursor("q", true);
        f.wait_idle();
        for layer in ["refused", "mono", "delim", "layout", "dim"] {
            let name = format!("overlay diff: {layer}");
            assert_eq!(
                crate::prof::calls(&name),
                0,
                "{layer}: diffed over the whole document after a keystroke"
            );
        }
        assert!(crate::prof::calls("overlay window: diff") > 0);
        f.assert_model_matches("after a keystroke");
        // Random edits: typing, deleting, inserting constructs.
        let pieces = [
            "x",
            " ",
            "\n",
            "[r](javascript:y)",
            "| c |\n|---|\n| 3 |\n",
            "> - q\n",
            "**b** ",
            "\n\n",
            "  - n\n",
            "`c`",
        ];
        let mut rng = Rng::new(5);
        for step in 0..30 {
            let len = b.char_count() as usize;
            let at = rng.below(len + 1);
            if rng.chance(1, 3) && len > 4 {
                let n = 1 + rng.below(4.min(len - at.min(len - 1)));
                let mut s = b.iter_at_offset(at.min(len - 1) as i32);
                let mut e = b.iter_at_offset((at.min(len - 1) + n) as i32);
                b.delete(&mut s, &mut e);
            } else {
                f.place(at);
                b.insert_interactive_at_cursor(pieces[rng.below(pieces.len())], true);
            }
            f.wait_idle();
            f.assert_model_matches(&format!("step {step}"));
            if step % 5 == 4 {
                let fresh = Fixture::new(&f.text());
                fresh.place(f.imp().caret());
                fresh.wait_idle();
                assert_eq!(f.decoration(), fresh.decoration(), "step {step}");
            }
        }
    });
}

/// Owner decision 2026-12-18: while typing goes on, a parse starts at most
/// 60 ms after the first edit it has not seen (the 50 ms debounce stays), so
/// formatting lags typing by under 100 ms. The due time is read right after
/// the second of two edits 30 ms apart: the old cap of 150 ms let it slide
/// to 50 ms after the last edit, 80 ms after the first.
#[test]
fn nonstop_typing_parses_within_the_60_ms_cap() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Title\n\nsome text here\n");
        f.wait_idle();
        f.place(f.offset_of("text") + 4);
        let b = f.buf();
        b.insert_interactive_at_cursor("a", true);
        std::thread::sleep(Duration::from_millis(30));
        b.insert_interactive_at_cursor("b", true);
        let first = f.imp().first_unprocessed.get().expect("an edit is pending");
        let due = f.imp().parse_due.get().expect("a parse is due");
        assert_eq!(crate::pipeline::DEBOUNCE, Duration::from_millis(50));
        assert!(
            due - first <= Duration::from_millis(60),
            "parse due {:?} after the first edit",
            due - first
        );
        assert!(due - first >= Duration::from_millis(50));
        f.wait_idle();
        f.assert_model_matches("after typing");
    });
}

/// Diagnosis side finding 2026-12-18 (pre-existing): a parse due in under
/// 1 ms armed a 0 ms timeout (glib-rs truncates a timeout to whole
/// milliseconds), which fired at once, found the parse not due yet and armed
/// itself again: a spin of dozens of dispatches before such a parse.
#[test]
fn a_parse_due_in_under_a_millisecond_waits_without_spinning() {
    use crate::pipeline::timer_wait;
    assert_eq!(
        timer_wait(Duration::from_micros(1)),
        Duration::from_millis(1)
    );
    assert_eq!(
        timer_wait(Duration::from_micros(400)),
        Duration::from_millis(1)
    );
    assert_eq!(timer_wait(Duration::ZERO), Duration::ZERO);
    assert_eq!(
        timer_wait(Duration::from_millis(50)),
        Duration::from_millis(50)
    );
    assert_eq!(
        timer_wait(Duration::from_micros(50_001)),
        Duration::from_millis(51)
    );
    gtk::test_synced(|| {
        let f = Fixture::new("# Title\n\nsome text here\n");
        f.wait_idle();
        f.place(f.offset_of("text") + 4);
        f.buf().insert_interactive_at_cursor("a", true);
        let imp = f.imp();
        if let Some(id) = imp.debounce.take() {
            id.remove();
        }
        let wait = Duration::from_micros(400);
        imp.parse_due.set(Some(Instant::now() + wait));
        crate::prof::reset();
        imp.arm_debounce(wait);
        f.wait_idle();
        assert!(
            crate::prof::calls("debounce") <= 2,
            "the debounce fired {} times for one parse",
            crate::prof::calls("debounce")
        );
        f.assert_model_matches("after the parse");
    });
}

/// After a keystroke, the post pass looks at the tables in the blocks the
/// parse result changed, not at every table: with 60 tables, a keystroke in
/// a paragraph checks none of them and one in a table checks that table.
/// Every table was looked at once per pass before (`pad_table` calls =
/// tables per pass), and the stale-table check walked every state.
#[test]
fn post_work_follows_the_changed_blocks() {
    gtk::test_synced(|| {
        let mut text = String::from("# Tables\n\nfirst paragraph here\n\n");
        for i in 0..60 {
            text.push_str(&format!(
                "| name {i} | value |\n|---|---:|\n| a | {i} |\n\nparagraph {i}\n\n"
            ));
        }
        let f = Fixture::new(&text);
        f.wait_idle();
        assert_eq!(f.imp().eng.borrow().tables.len(), 60, "every table padded");
        let b = f.buf();
        f.place(f.offset_of("first paragraph") + 5);
        crate::prof::reset();
        b.insert_interactive_at_cursor("y", true);
        f.wait_idle();
        assert!(f.imp().counters.get().0 > 0);
        assert!(crate::prof::calls("run_post") >= 1, "no post pass");
        assert!(
            crate::prof::calls("pad_table") <= 1,
            "{} tables looked at after a keystroke in a paragraph",
            crate::prof::calls("pad_table")
        );
        // In a table: that table pads again, no other.
        f.place(f.offset_of("| a | 30 |") + 3);
        crate::prof::reset();
        b.insert_interactive_at_cursor("zz", true);
        // Leave the cell so the held widths are released.
        f.place(f.offset_of("paragraph here"));
        f.wait_idle();
        spin_for(Duration::from_millis(400));
        f.wait_idle();
        assert!(
            crate::prof::calls("pad_table") <= 4,
            "{} tables looked at after a keystroke in one table",
            crate::prof::calls("pad_table")
        );
        let eng = f.imp().eng.borrow();
        assert_eq!(eng.tables.len(), 60);
        drop(eng);
        f.assert_model_matches("after the edits");
        // The edited table has its new widths: a fresh view pads it the same.
        let fresh = Fixture::new(&f.text());
        fresh.wait_idle();
        let anchors = |f: &Fixture| {
            let mut e = f.imp().eng.borrow_mut();
            e.tables
                .settled()
                .iter()
                .map(|t| (t.range.clone(), t.anchors.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(anchors(&f), anchors(&fresh));
    });
}

/// A 200 KB quote is stored in parts (`lmte_md::ParseOptions::split_block_bytes`):
/// a keystroke in it maps its part, and the parse result after it differs
/// from the previous one in that part only, so it is diffed there and the
/// overlays are refreshed there, not over the 200 KB block (a block of over
/// 64K characters counted as a large change: every overlay was re-diffed
/// over the whole document after each keystroke).
#[test]
fn typing_in_a_large_quote_rediffs_its_part() {
    gtk::test_synced(|| {
        let mut text = String::from("# Notes\n\n");
        let mut i = 0;
        while text.len() < 200_000 {
            text.push_str(&format!(
                "> line {i} with **bold** and `code` and [a link](https://example.com/{i})\n"
            ));
            if i % 5 == 4 {
                text.push_str(">\n");
            }
            i += 1;
        }
        text.push_str("\nlast paragraph\n");
        let f = Fixture::new(&text);
        f.wait_idle();
        let parts = f
            .imp()
            .eng
            .borrow()
            .doc
            .as_ref()
            .map_or(0, |d| d.storage_block_count());
        assert!(parts > 20, "the quote is {parts} blocks");
        let b = f.buf();
        f.place(f.offset_of("line 1500 with") + 9);
        f.wait_idle();
        crate::prof::reset();
        for _ in 0..3 {
            b.insert_interactive_at_cursor("x", true);
            f.wait_idle();
        }
        assert_eq!(
            crate::prof::calls("overlay target: dim"),
            0,
            "a keystroke refreshed the overlays everywhere"
        );
        assert!(crate::prof::calls("diff_in(slice)") >= 1);
        f.assert_model_matches("after typing in the quote");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

/// Highlight tags in the code blocks as (range, colour, weight, italic).
pub(crate) fn highlight(f: &Fixture) -> Vec<(CharRange, String, i32, bool)> {
    let tags = f.imp().with_tags(|t| t.all());
    let b = f.buf();
    let mut out: Vec<(CharRange, String, i32, bool)> = tags
        .into_iter()
        .filter(|(k, _)| matches!(k, TagKind::Hl(_)))
        .flat_map(|(_, t)| {
            let fg = t
                .foreground_rgba()
                .map(|c| c.to_str().to_string())
                .unwrap_or_default();
            let (w, it) = (
                if t.is_weight_set() { t.weight() } else { 0 },
                t.is_style_set() && t.style() != gtk::pango::Style::Normal,
            );
            tag_ranges(&b, &t)
                .into_iter()
                .map(move |r| (r, fg.clone(), w, it))
        })
        .collect();
    out.sort_by_key(|(r, ..)| (r.start, r.end));
    out
}

/// Perf review 2026-12-18: each parse result re-highlighted the edited code
/// block by removing every highlight tag in it and applying them all again,
/// so GTK laid out and repainted the whole block once more per result (about
/// 150 extra painted frames per 10 s of typing in a code block with the 60 ms
/// cap). A result that leaves the colours as they are changes no tag; one
/// that changes a token changes only that token; the colours always equal a
/// fresh view's.
#[test]
fn a_keystroke_in_code_changes_only_the_highlight_that_differs() {
    gtk::test_synced(|| {
        let text = "Text\n\n```rust\nfn main() {\n    let total = 1 + 2; // a comment here\n    println!(\"{}\", total);\n}\n```\n\nEnd\n";
        let f = Fixture::new(text);
        f.wait_idle();
        assert!(!highlight(&f).is_empty(), "the block is highlighted");
        let b = f.buf();
        // Inside the comment: the typed letters take the comment's colour.
        f.place(f.offset_of("comment") + 3);
        crate::prof::reset();
        b.insert_interactive_at_cursor("xy", true);
        f.wait_idle();
        assert!(
            crate::prof::calls("hl: redo") >= 1,
            "the block was re-highlighted"
        );
        assert_eq!(crate::prof::calls("hl: change"), 0, "a tag changed");
        let fresh = Fixture::new(&f.text());
        fresh.wait_idle();
        assert_eq!(highlight(&f), highlight(&fresh));
        // `let` becomes `letq`, no longer a keyword: that token only.
        f.place(f.offset_of("let ") + 3);
        crate::prof::reset();
        b.insert_interactive_at_cursor("q", true);
        f.wait_idle();
        assert!(crate::prof::calls("hl: change") >= 1);
        assert!(
            crate::prof::calls("hl: change") <= 2,
            "{}",
            crate::prof::calls("hl: change")
        );
        let fresh = Fixture::new(&f.text());
        fresh.wait_idle();
        assert_eq!(highlight(&f), highlight(&fresh));
        f.assert_model_matches("after typing in code");
    });
}
