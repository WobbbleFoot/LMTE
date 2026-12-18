use super::*;
use crate::force::ContentStats;

const SNIPPETS: &[&str] = &[
    "**",
    "*",
    "`",
    "# ",
    "## ",
    "\n",
    "\n\n",
    "- ",
    "> ",
    "[ ] ",
    "[x] ",
    "|",
    " | ",
    "---\n",
    "```\n",
    "```rust\n",
    "word ",
    "text",
    "é",
    "漢字",
    "🙂",
    "[link](https://example.com/q)",
    "<https://a.example>",
    "\r\n",
    "  ",
    "1. ",
    "> [!NOTE]\n",
    "~~",
    "\\*",
    "![i](p.png)",
    "| a | b |\n|---|---|\n| 1 | 2 |\n",
    "https://bare.example/x ",
    "Setext\n---\n",
];

/// Seeded random edits interleaved with the main loop (results arrive mid-edit,
/// slices interleave with typing). The model always equals the buffer's tags,
/// and once idle the buffer equals a fresh full decoration of the same text.
#[test]
fn random_edits_keep_the_model_equal_to_the_buffer() {
    gtk::test_synced(|| random_edits(0x5EED_1234_ABCD, 5_000, None));
}

/// The same with tiny chunks and every result diffed chunk by chunk, so the
/// sliced path (queue remapping, prioritising, invalidation) runs under edits.
#[test]
fn random_edits_with_chunked_diffs() {
    gtk::test_synced(|| random_edits(0x00C0_FFEE_2026, 2_000, Some((300, 0))));
}

fn random_edits(seed: u64, edits: usize, tune: Option<(usize, usize)>) {
    random_edits_with(SNIPPETS, seed, edits, tune);
}

pub(crate) fn random_edits_with(
    snippets: &[&str],
    seed: u64,
    edits: usize,
    tune: Option<(usize, usize)>,
) {
    {
        let guard = LogGuard::new();
        let f = Fixture::new(&sample_doc());
        f.imp().eng.borrow_mut().tune = tune;
        if tune.is_some() {
            // Every overlay change goes through the sliced path too.
            f.imp().eng.borrow_mut().overlay_tune = Some(0);
        }
        f.wait_idle();
        crate::prof::reset();
        let b = f.buf();
        let mut rng = Rng::new(seed);
        for i in 0..edits {
            let len = b.char_count().max(0) as usize;
            match rng.below(10) {
                0..=4 => {
                    let at = rng.below(len + 1);
                    let s = snippets[rng.below(snippets.len())];
                    let mut it = b.iter_at_offset(at as i32);
                    if rng.chance(1, 2) && it.is_cursor_position() {
                        b.place_cursor(&it);
                        b.insert_interactive_at_cursor(s, true);
                    } else {
                        b.insert(&mut it, s);
                    }
                }
                5..=7 if len > 0 => {
                    let at = rng.below(len);
                    let n = 1 + rng.below(12.min(len - at));
                    let mut s = b.iter_at_offset(at as i32);
                    let mut e = b.iter_at_offset((at + n) as i32);
                    b.delete(&mut s, &mut e);
                }
                8 if len > 2 => {
                    // In-buffer paste or drag: copies tags (apply-tag outside the guard).
                    let a = rng.below(len - 1);
                    let z = (a + 1 + rng.below(40)).min(len);
                    let at = rng.below(len + 1);
                    let mut dst = b.iter_at_offset(at as i32);
                    b.insert_range(
                        &mut dst,
                        &b.iter_at_offset(a as i32),
                        &b.iter_at_offset(z as i32),
                    );
                }
                _ => {
                    // Only where GTK itself can put the caret (never inside "\r\n").
                    let at = rng.below(len + 1);
                    let it = b.iter_at_offset(at as i32);
                    if it.is_cursor_position() {
                        b.place_cursor(&it);
                    }
                }
            }
            // Keep the document from growing without bound.
            if b.char_count() > 12_000 {
                let mut s = b.iter_at_offset(6_000);
                let mut e = b.end_iter();
                b.delete(&mut s, &mut e);
            }
            match rng.below(40) {
                0 => spin_for(Duration::from_millis(60 + rng.below(100) as u64)),
                1..=12 => spin_now(),
                _ => {}
            }
            if i % 25 == 0 {
                spin_now();
                f.assert_model_matches(&format!("edit {i}"));
            }
            if i % 100 == 0 {
                assert_eq!(
                    f.imp().mirror.borrow().text(),
                    f.text(),
                    "mirror after edit {i}"
                );
            }
            if i % 500 == 0 {
                assert_eq!(
                    f.imp().content_stats(),
                    ContentStats::from_text(&f.text()),
                    "stats after edit {i}"
                );
            }
        }
        f.wait_idle();
        let (full, sliced) = (
            crate::prof::calls("diff(full)"),
            crate::prof::calls("diff_in(slice)"),
        );
        // How much of the pipeline the default snippets exercised (other
        // snippet sets only check the invariants below).
        let coverage = std::ptr::eq(snippets, SNIPPETS);
        // Parse results are diffed where they changed, chunk by chunk,
        // never over the whole document.
        assert_eq!(full, 0, "a parse result was diffed over the whole document");
        if tune.is_some() {
            assert!(!coverage || sliced > 40, "only {sliced} chunk diffs");
        } else {
            assert!(!coverage || sliced > 20, "only {sliced} chunk diffs");
        }
        let (results, strays, reveals) = f.imp().counters.get();
        let scale = edits as u64 / 1000;
        if coverage {
            assert!(
                results > 6 * scale,
                "only {results} parse results were applied"
            );
            assert!(strays > 10 * scale, "only {strays} stray tags were cleared");
            assert!(reveals > 40 * scale, "only {reveals} reveal changes");
            assert!(f.decoration().len() > 10, "{:?}", f.decoration());
        }
        assert_eq!(f.view.mode(), crate::ViewMode::Formatted);
        f.assert_model_matches("final");
        assert_eq!(
            guard.count(),
            0,
            "GLib criticals or warnings during the edits"
        );
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&f.text()));
        assert!(f.imp().eng.borrow().doc_dirty.is_empty());
        // A fresh full decoration of the final text, caret at the same place.
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        fresh.assert_model_matches("fresh");
        let (a, b2) = (f.decoration(), fresh.decoration());
        if a != b2 {
            for ((na, ra), (nb, rb)) in a.iter().zip(b2.iter()) {
                if na != nb || ra != rb {
                    panic!(
                        "first difference: {na} {ra:?}\n vs {nb} {rb:?}\n text {:?}",
                        f.text()
                    );
                }
            }
            panic!("tag sets differ: {} vs {} tags", a.len(), b2.len());
        }
    }
}

#[test]
fn enter_and_paste_insert_the_document_line_ending() {
    gtk::test_synced(|| {
        let f = Fixture::new("line one\r\nline two\r\n");
        f.view.set_line_ending("\r\n");
        f.wait_idle();
        let lb = f.imp().lmte_buffer();
        let b = f.buf();
        // Enter: GTK inserts "\n" inside the conversion window an Enter key opens.
        f.place(f.offset_of("one") + 3);
        lb.open_conversion_for_event();
        b.insert_interactive_at_cursor("\n", true);
        spin_now();
        assert_eq!(f.text(), "line one\r\n\r\nline two\r\n");
        // Undo removes the whole line ending in one step.
        b.undo();
        assert_eq!(f.text(), "line one\r\nline two\r\n");
        // A programmatic insertion is kept byte for byte.
        b.insert(&mut b.end_iter(), "raw\nlf");
        assert_eq!(f.text(), "line one\r\nline two\r\nraw\nlf");
        // Paste through the clipboard: every kind of line break converts.
        let clip = f.view.clipboard();
        clip.set_text("a\nb\rc\r\nd");
        b.place_cursor(&b.end_iter());
        f.view.emit_paste_clipboard();
        spin_for(Duration::from_millis(200));
        assert!(f.text().ends_with("lfa\r\nb\r\nc\r\nd"), "{:?}", f.text());
        // LF documents convert CRLF from the clipboard.
        let g = Fixture::new("x\n");
        g.view.set_line_ending("\n");
        let clip = g.view.clipboard();
        clip.set_text("p\r\nq");
        let gb = g.buf();
        gb.place_cursor(&gb.end_iter());
        g.view.emit_paste_clipboard();
        spin_for(Duration::from_millis(200));
        assert_eq!(g.text(), "x\np\nq");
    });
}

#[test]
fn stats_track_long_lines_through_edits() {
    gtk::test_synced(|| {
        let f = Fixture::new("short\r\nline\rthree\n");
        let b = f.buf();
        let long = "y".repeat(10_050);
        b.insert(&mut b.iter_at_offset(3), &long);
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&f.text()));
        assert_eq!(f.imp().content_stats().long, 1);
        // Joining "\r" and "\n" into one line end and splitting it again.
        let at = f.offset_of("\rthree") + 1;
        b.insert(&mut b.iter_at_offset(at as i32), "\n");
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&f.text()));
        let mut s = b.iter_at_offset(at as i32 - 1);
        let mut e = b.iter_at_offset(at as i32);
        b.delete(&mut s, &mut e);
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&f.text()));
        let mut s = b.iter_at_offset(2);
        let mut e = b.iter_at_offset(10_000);
        b.delete(&mut s, &mut e);
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&f.text()));
        assert_eq!(f.imp().content_stats().long, 0);
    });
}

/// Timings on a 1 MB agent-style document (run in release with
/// `cargo test --release -p lmte-view -- --ignored --nocapture perf_`).
#[test]
#[ignore]
fn perf_typing_on_a_one_megabyte_document() {
    gtk::test_synced(|| {
        let unit = "## Section heading\n\nA paragraph with **bold**, *italic*, `code` and a [link](https://example.com/p).\n\
- [ ] a task item\n- [x] done item\n  - nested bullet\n\n> quoted **text**\n\n```sh\necho hi\n```\n\n\
| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n";
        let mut s = String::from("# Big document\n\n");
        while s.len() < 1024 * 1024 {
            s.push_str(unit);
        }
        crate::prof::reset();
        let t0 = Instant::now();
        let f = Fixture::new(&s);
        let open = t0.elapsed();
        let decorated_now = f.kinds_at(0).contains(&TagKind::Role(Role::Heading(1)));
        // LMTE's own work done (GTK may still be laying out in idle).
        let c = glib::MainContext::default();
        while !f.imp().is_idle() {
            if !c.iteration(false) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let lmte_done = t0.elapsed();
        f.wait_idle();
        let idle = t0.elapsed();
        println!("open phases:\n{}", crate::prof::report());
        crate::prof::reset();
        let b = f.buf();
        f.place(s.len() / 2);
        f.wait_idle();
        let mut worst = Duration::ZERO;
        let mut total = Duration::ZERO;
        for i in 0..200 {
            let k = Instant::now();
            b.insert_interactive_at_cursor(if i % 10 == 9 { " " } else { "x" }, true);
            spin_now();
            let d = k.elapsed();
            worst = worst.max(d);
            total += d;
            std::thread::sleep(Duration::from_millis(33));
        }
        let k = Instant::now();
        f.wait_idle();
        let settle = k.elapsed();
        println!("typing phases:\n{}", crate::prof::report());
        println!(
            "1 MB: set_text {open:?} (decorated before paint: {decorated_now}), LMTE work done after {lmte_done:?}, GTK idle after {idle:?}; \
             200 keystrokes at 30/s: mean {:?}, worst {worst:?} per keystroke incl. idles; settle {settle:?}",
            total / 200
        );
        f.assert_model_matches("perf");
    });
}
