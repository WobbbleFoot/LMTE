//! Regression tests for the review findings of 2026-12-17.

use super::*;
use crate::force::ContentStats;

/// GTK copies a tag on its own (insert_range: an in-buffer paste or drag),
/// and a keystroke lands at the copied run's edge before the fixup idle has
/// cleared it. GTK sees the copied run merged with the tagged range next to
/// it, so the keystroke is strictly inside and gets the tag; the model must
/// agree.
#[test]
fn a_stray_tag_then_a_boundary_insert_keeps_the_model_equal_to_the_buffer() {
    gtk::test_synced(|| {
        let f = Fixture::new("## Heading\n\nplain text\n");
        f.wait_idle();
        let b = f.buf();
        let h = TagKind::Role(Role::Heading(2));
        assert_eq!(f.tag_ranges(h), vec![0..11]);
        // Paste "Head" (offsets 3..7, tagged Heading(2)) at offset 0, the
        // start of the Heading(2) range.
        let mut dst = b.iter_at_offset(0);
        b.insert_range(&mut dst, &b.iter_at_offset(3), &b.iter_at_offset(7));
        // Type at the end of the pasted text before the fixup idle runs.
        let mut at = b.iter_at_offset(4);
        b.insert(&mut at, "x");
        f.assert_model_matches("right after the boundary insert");
    });
}

/// The same, settled: the stale tag the divergence used to leave behind on
/// the typed character is gone once the view is idle.
#[test]
fn a_stray_tag_then_a_boundary_insert_leaves_no_stale_tag() {
    gtk::test_synced(|| {
        let f = Fixture::new("## Heading\n\nplain text\n");
        f.wait_idle();
        let b = f.buf();
        let h = TagKind::Role(Role::Heading(2));
        let mut dst = b.iter_at_offset(0);
        b.insert_range(&mut dst, &b.iter_at_offset(3), &b.iter_at_offset(7));
        let mut at = b.iter_at_offset(4);
        b.insert(&mut at, "x");
        f.wait_idle();
        // "Headx## Heading" is a paragraph now: no Heading(2) anywhere.
        assert_eq!(f.text(), "Headx## Heading\n\nplain text\n");
        let fresh = Fixture::new(&f.text());
        fresh.wait_idle();
        assert_eq!(fresh.tag_ranges(h), Vec::<CharRange>::new(), "fresh parse");
        assert_eq!(
            f.tag_ranges(h),
            Vec::<CharRange>::new(),
            "stale Heading(2) left in the buffer"
        );
        f.assert_model_matches("settled");
    });
}

/// Cursor x of the first character of `needle`.
fn x_of(f: &Fixture, needle: &str) -> i32 {
    let b = f.buf();
    let it = b.iter_at_offset(f.offset_of(needle) as i32);
    f.view.cursor_locations(Some(&it)).0.x()
}

/// (x of the character at `start`, x of the first character of the next
/// display line of the same paragraph).
fn wrap_xs(f: &Fixture, start: usize) -> (i32, i32) {
    let b = f.buf();
    let first = b.iter_at_offset(start as i32);
    let (r0, _) = f.view.cursor_locations(Some(&first));
    let mut it = first;
    while it.forward_char() && !it.starts_line() {
        let (r, _) = f.view.cursor_locations(Some(&it));
        if r.y() > r0.y() {
            return (r0.x(), r.x());
        }
    }
    panic!("the paragraph at {start} did not wrap");
}

/// A list inside a quote or callout keeps the container's indent: its
/// bullet sits as far into the quote's text as a top-level bullet sits into
/// the paragraph text (clear of the bar), not where a top-level bullet would.
#[test]
fn lists_inside_quotes_and_callouts_keep_the_container_indent() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "para text\n\n> quoted text\n>\n> - qitem in quote\n\n- litem alone\n\n\
             > [!NOTE]\n> cbody one\n> - [ ] ctask\n\n> > deep quote\n> > - ditem\n\n- [ ] ttask\n\nend\n",
        );
        f.place(f.text().chars().count());
        f.wait_idle();
        let para = x_of(&f, "para text");
        let top_bullet = x_of(&f, "- litem");
        let inset = top_bullet - para;
        assert!(
            inset > 0,
            "a top-level bullet sits right of the text column"
        );
        let quote_text = x_of(&f, "quoted text");
        let quote_bullet = x_of(&f, "- qitem");
        assert_eq!(quote_bullet - quote_text, inset, "bullet in a quote");
        assert!(
            quote_bullet >= top_bullet + 14,
            "bullet in a quote {quote_bullet} vs top-level bullet {top_bullet}"
        );
        // The item text is as far from its bullet as at top level.
        assert_eq!(
            x_of(&f, "qitem") - quote_bullet,
            x_of(&f, "litem") - top_bullet
        );
        // A task in a callout: its box is placed like a top-level one.
        let callout_text = x_of(&f, "cbody one");
        let task_box = x_of(&f, "[ ] ctask");
        assert_eq!(
            task_box - callout_text,
            x_of(&f, "[ ] ttask") - para,
            "task box in a callout"
        );
        // Two quote levels.
        assert_eq!(x_of(&f, "- ditem") - x_of(&f, "deep quote"), inset);
        f.assert_model_matches("lists in containers");
    });
}

/// A callout nested in a quote is indented like a quote at its depth.
#[test]
fn a_callout_nested_in_a_quote_indents_by_its_depth() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "> [!NOTE]\n> cbody one\n\n> > [!NOTE]\n> > nbody two\n\n> > pplain nested\n\nend\n",
        );
        f.place(f.text().chars().count());
        f.wait_idle();
        let nested_quote = x_of(&f, "pplain nested");
        let nested_callout = x_of(&f, "nbody two");
        let top_callout = x_of(&f, "cbody one");
        assert_eq!(nested_callout, nested_quote);
        assert!(
            nested_callout > top_callout + 10,
            "{nested_callout} vs {top_callout}"
        );
    });
}

/// Wrapped lines of every kind of list item start where the item's text
/// does (DESIGN.md: hanging indent).
#[test]
fn wrapped_list_lines_align_with_the_item_text() {
    gtk::test_synced(|| {
        let long = "word ".repeat(50);
        let items = [
            format!("- {long}"),
            format!("1. {long}"),
            format!("10. {long}"),
            format!("- [ ] {long}"),
            format!("- [x] {long}"),
            format!("- parent\n  - {long}"),
            format!("- parent\n    - {long}"),
            format!("> - {long}"),
            format!("> 1. {long}"),
        ];
        let text = items.join("\n\n") + "\n";
        let f = Fixture::new(&text);
        f.place(text.chars().count());
        f.wait_idle();
        let mut search = 0;
        for item in &items {
            // The text of the long line: its first "word".
            let at = f.text()[search..].find(item.as_str()).expect("item") + search;
            let line_at = at
                + item
                    .rfind("word")
                    .map_or(0, |_| item.find("word").expect("word"));
            search = at + item.len();
            let off = f.text()[..line_at].chars().count();
            let (first, wrapped) = wrap_xs(&f, off);
            assert!(
                (first - wrapped).abs() <= 1,
                "{:?}: text at x={first}, wrapped line at x={wrapped}",
                &item[..item.find("word").expect("word")]
            );
        }
    });
}

/// Text after `[ ]`, `[x]` and `[X]` starts at the same x, and so do the
/// boxes drawn over them.
#[test]
fn checked_and_unchecked_tasks_line_up() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "- [ ] ualpha\n- [x] calpha\n- [X] Calpha\n  - [ ] nested\n  - [x] nestx\n\nend\n",
        );
        f.place(f.text().chars().count());
        f.wait_idle();
        let u = x_of(&f, "ualpha");
        assert_eq!(x_of(&f, "calpha"), u, "checked vs unchecked text");
        assert_eq!(x_of(&f, "Calpha"), u, "[X] vs unchecked text");
        assert_eq!(x_of(&f, "nestx"), x_of(&f, "nested"), "nested tasks");
        let g = f.imp().geo();
        let boxes: Vec<f32> = ["[ ] ualpha", "[x] calpha", "[X] Calpha"]
            .iter()
            .map(|n| {
                let s = f.offset_of(n);
                g.task_box(&(s..s + 3)).0
            })
            .collect();
        assert!(
            boxes.iter().all(|b| (b - boxes[0]).abs() < 0.5),
            "task boxes at {boxes:?}"
        );
        f.assert_model_matches("tasks");
    });
}

/// The 1 MB agent-style document of the typing perf test, with `tables`
/// tables per unit (0 or 1).
fn megabyte(tables: bool) -> String {
    let unit = format!(
        "## Section heading\n\nA paragraph with **bold**, *italic*, `code` and a [link](https://example.com/p).\n\
         - [ ] a task item\n- [x] done item\n  - nested bullet\n\n> quoted **text**\n\n```sh\necho hi\n```\n\n{}---\n\n",
        if tables {
            "| a | b |\n|---|---|\n| 1 | 2 |\n\n"
        } else {
            ""
        }
    );
    let mut s = String::from("# Big document\n\n");
    while s.len() < 1024 * 1024 {
        s.push_str(&unit);
    }
    s
}

/// `s` with every occurrence of `needle` after the first `keep` replaced by `other`.
fn limit_matches(s: &str, needle: &str, other: &str, keep: usize) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let mut n = 0;
    while let Some(i) = rest.find(needle) {
        out.push_str(&rest[..i]);
        out.push_str(if n < keep { needle } else { other });
        n += 1;
        rest = &rest[i + needle.len()..];
    }
    out.push_str(rest);
    out
}

pub(super) fn replace_all(b: &sourceview5::Buffer, needle: &str, with: &str) -> u32 {
    use sourceview5::prelude::*;
    let settings = sourceview5::SearchSettings::new();
    settings.set_search_text(Some(needle));
    let ctx = sourceview5::SearchContext::new(b, Some(&settings));
    ctx.set_highlight(false);
    // Formatted view has no style scheme; give the context a match style so
    // GtkSourceView does not warn about the missing one.
    let style = sourceview5::StyleSchemeManager::default()
        .scheme("Adwaita")
        .and_then(|s| s.style("search-match"));
    ctx.set_match_style(style.as_ref());
    ctx.replace_all(with).unwrap_or(0)
}

/// Runs the main loop until the view is idle; returns the longest single
/// main-loop iteration. With `LMTE_PERF_WHO=1` it also prints the longest
/// one, what LMTE ran in it and how long the longest one without LMTE work
/// (GTK's own: line validation, the frame) took.
fn worst_dispatch(f: &Fixture, limit: Duration) -> Duration {
    let who = std::env::var_os("LMTE_PERF_WHO").is_some();
    if who {
        crate::bench::set_enabled(true);
    }
    let c = glib::MainContext::default();
    let end = Instant::now() + limit;
    let mut worst = Duration::ZERO;
    let mut calm = 0;
    let mut iters: Vec<(Instant, Duration)> = Vec::new();
    let report = |iters: &[(Instant, Duration)]| {
        let tl = crate::bench::take_timeline();
        let lmte_in = |t: Instant, d: Duration| -> Vec<String> {
            tl.iter()
                .filter(|(n, at, _)| !n.ends_with("(worker)") && *at >= t && *at < t + d)
                .map(|(n, _, x)| format!("{n} {x:?}"))
                .collect()
        };
        let mut v: Vec<(Instant, Duration)> = iters.to_vec();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        if let Some((t, d)) = v.first() {
            println!("  worst iteration {d:?}: LMTE {:?}", lmte_in(*t, *d));
        }
        if let Some((_, d)) = v.iter().find(|(t, d)| lmte_in(*t, *d).is_empty()) {
            println!("  worst iteration without LMTE work (GTK's own) {d:?}");
        }
        crate::bench::set_enabled(false);
    };
    while Instant::now() < end {
        let t = Instant::now();
        let busy = c.iteration(false);
        let d = t.elapsed();
        if who && busy {
            iters.push((t, d));
        }
        worst = worst.max(d);
        if !busy && f.imp().is_idle() {
            calm += 1;
            if calm > 3 {
                if who {
                    report(&iters);
                }
                return worst;
            }
        } else {
            calm = 0;
        }
        if !busy {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    panic!("view did not become idle within {limit:?}");
}

/// Replace All over hundreds of scattered matches: the decoration stays
/// exact (model equals buffer, final equals a fresh decoration).
#[test]
fn replace_all_keeps_the_model_exact() {
    gtk::test_synced(|| {
        let mut text = String::new();
        for i in 0..150 {
            text.push_str(&format!(
                "## H{i} bold\n\nSome **bold** and *it bold* `bold` [bold](https://e.com/bold) text.\n\
                 - [ ] bold task\n> bold quote\n\n| bold | x |\n|---|---|\n| 1 | bold |\n\n"
            ));
        }
        let f = Fixture::new(&text);
        f.wait_idle();
        let b = f.view.source_buffer();
        crate::prof::reset();
        let n = replace_all(&b, "bold", "BOLDER");
        assert!(n > 1000, "{n} matches");
        // Each edit only moved the applied-tag models: nothing else was
        // mapped during the burst, and the next fixup maps it all once.
        assert_eq!(crate::prof::calls("on_edit(models)"), 2 * u64::from(n));
        assert_eq!(crate::prof::calls("catch_up(mapped)"), 0);
        assert_eq!(crate::prof::calls("map_through"), 0);
        spin_now();
        assert!(crate::prof::calls("catch_up(mapped)") <= 2);
        assert!(crate::prof::calls("map_through") <= 1);
        f.assert_model_matches("right after replace all");
        f.wait_idle();
        f.assert_model_matches("after replace all");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
        // And its undo, a burst of edits in descending order.
        use sourceview5::prelude::*;
        b.undo();
        f.assert_model_matches("right after undo");
        f.wait_idle();
        assert_eq!(f.text(), text);
        let fresh = Fixture::new(&text);
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

/// A burst skips the per-edit line-length bookkeeping and the fixup counts
/// the lines once: a Replace All that joins 200 lines into one long line
/// forces Syntax view, and its undo brings Formatted view back.
#[test]
fn a_burst_recounts_long_lines_once() {
    use sourceview5::prelude::*;
    gtk::test_synced(|| {
        let line = "word ".repeat(12);
        let text: String = (0..200).map(|_| format!("{line}\n")).collect();
        let f = Fixture::new(&text);
        f.wait_idle();
        assert_eq!(f.view.mode(), crate::ViewMode::Formatted);
        let b = f.view.source_buffer();
        crate::prof::reset();
        let n = replace_all(&b, "\n", " ");
        assert_eq!(n, 200);
        // Most of the burst asked GTK for no line lengths.
        assert!(
            crate::prof::calls("before_insert") <= 70,
            "{}",
            crate::prof::calls("before_insert")
        );
        f.wait_idle();
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&f.text()));
        assert_eq!(f.imp().content_stats().long, 1);
        assert_eq!(f.view.mode(), crate::ViewMode::Syntax);
        b.undo();
        f.wait_idle();
        assert_eq!(f.text(), text);
        assert_eq!(f.imp().content_stats(), ContentStats::from_text(&text));
        assert_eq!(f.view.mode(), crate::ViewMode::Formatted);
        f.assert_model_matches("after the undo");
    });
}

/// Seeded sequences of typing, deletions, Replace All bursts (hundreds of
/// edits, so the mapping runs in its own dispatch), undo and redo, with the
/// main loop run at random points: the applied-tag models always equal the
/// buffer's tags, and the final decoration equals a fresh one of the text.
#[test]
fn replace_all_undo_and_typing_keep_the_model_exact() {
    use sourceview5::prelude::*;
    const PIECES: &[&str] = &[
        "## H bold\n\n",
        "Some **bold** and *it* `code` [link](https://e.com/a) text.\n\n",
        "- [ ] a task\n- [x] done\n  - nested *item*\n\n",
        "> quote **bold**\n> > deeper\n\n",
        "| a | b |\n|---|--:|\n| 1 | bold |\n\n",
        "```sh\necho bold\n```\n\n",
        "A plain line of text with the words a and the.\n\n",
    ];
    const NEEDLES: &[&str] = &["bold", "the", "a", "*", "|", "- ", "\n\n", "`", "[ ]"];
    const WITH: &[&str] = &["BOLD", "", "**x**", "\n", "[x] ", "the", "~~"];
    const TYPED: &[&str] = &["x", " ", "\n", "*", "`", "| ", "- ", "> ", "word "];
    gtk::test_synced(|| {
        for seed in 0..3u64 {
            let mut rng = Rng::new(0x5EED_7000 + seed);
            let mut text = String::new();
            while text.len() < 8_000 {
                text.push_str(PIECES[rng.below(PIECES.len())]);
            }
            let f = Fixture::new(&text);
            f.wait_idle();
            let b = f.view.source_buffer();
            for step in 0..36 {
                let ctx = format!("seed {seed} step {step}");
                let len = b.char_count().max(0) as usize;
                match rng.below(9) {
                    0..=2 => {
                        let at = rng.below(len + 1);
                        let it = b.iter_at_offset(at as i32);
                        if it.is_cursor_position() {
                            b.place_cursor(&it);
                        }
                        for _ in 0..1 + rng.below(6) {
                            b.insert_interactive_at_cursor(TYPED[rng.below(TYPED.len())], true);
                        }
                    }
                    3 if len > 0 => {
                        let at = rng.below(len);
                        let n = 1 + rng.below(40.min(len - at));
                        let mut s = b.iter_at_offset(at as i32);
                        let mut e = b.iter_at_offset((at + n) as i32);
                        b.delete(&mut s, &mut e);
                    }
                    4..=6 => {
                        let n = replace_all(
                            &b,
                            NEEDLES[rng.below(NEEDLES.len())],
                            WITH[rng.below(WITH.len())],
                        );
                        if n > 0 && rng.chance(1, 2) {
                            spin_now();
                            f.assert_model_matches(&format!("{ctx}: after replace all"));
                            b.undo();
                        }
                    }
                    7 if b.can_undo() => b.undo(),
                    _ if b.can_redo() => b.redo(),
                    _ => {}
                }
                if b.char_count() > 30_000 {
                    let mut s = b.iter_at_offset(15_000);
                    let mut e = b.end_iter();
                    b.delete(&mut s, &mut e);
                }
                match rng.below(4) {
                    0 => spin_for(Duration::from_millis(40 + rng.below(120) as u64)),
                    _ => spin_now(),
                }
                f.assert_model_matches(&ctx);
            }
            f.wait_idle();
            f.assert_model_matches(&format!("seed {seed}: final"));
            assert!(f.imp().eng.borrow().doc_dirty.is_empty());
            let fresh = Fixture::new(&f.text());
            fresh.place(f.imp().caret());
            fresh.wait_idle();
            assert_eq!(f.decoration(), fresh.decoration(), "seed {seed}");
        }
    });
}

/// Once every table is padded, a post pass reads no table text: a state is
/// current until an edit touches its table.
#[test]
fn an_idle_post_pass_hashes_no_table() {
    gtk::test_synced(|| {
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!(
                "| k{i} | v |\n|---|--:|\n| one | {i} |\n\npara {i}\n\n"
            ));
        }
        let f = Fixture::new(&text);
        f.wait_idle();
        let imp = f.imp();
        assert_eq!(imp.eng.borrow().tables.len(), 200);
        crate::prof::reset();
        for _ in 0..3 {
            assert!(!imp.run_post(crate::pipeline::SLICE));
        }
        assert_eq!(
            crate::prof::calls("table_hash"),
            0,
            "an idle pass read table text"
        );
        // Typing in one table re-checks that table only.
        let p = f.offset_of("| one | 7 |") + 2;
        f.place(p);
        f.buf().insert_interactive_at_cursor("z", true);
        f.place(f.text().chars().count());
        f.wait_idle();
        let hashed = crate::prof::calls("table_hash");
        assert!(
            (1..=4).contains(&hashed),
            "{hashed} tables hashed after one edit"
        );
        assert!(f.text().contains("| zone | 7 |"));
        f.assert_model_matches("after the edit");
    });
}

/// Timings (run in release: `cargo test --release -p lmte-view -- --ignored
/// --nocapture --test-threads=1 perf_`): Replace All over thousands of
/// scattered matches in a 1 MB document, then the main loop until idle.
#[test]
#[ignore]
fn perf_replace_all_on_a_one_megabyte_document() {
    gtk::test_synced(|| {
        let mut s = megabyte(false);
        // LMTE_PERF_MATCHES: keep only the first N matches.
        if let Some(n) = std::env::var("LMTE_PERF_MATCHES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
        {
            s = limit_matches(&s, "bold", "bolt", n);
        }
        // Control: a plain GtkSourceView in a window of the same size.
        let plain_view = sourceview5::View::new();
        plain_view.set_wrap_mode(gtk::WrapMode::WordChar);
        let psw = gtk::ScrolledWindow::builder().child(&plain_view).build();
        let pwin = gtk::Window::new();
        pwin.set_child(Some(&psw));
        let _ = psw.measure(gtk::Orientation::Horizontal, -1);
        let _ = psw.measure(gtk::Orientation::Vertical, 800);
        psw.size_allocate(&gtk::Allocation::new(0, 0, 800, 600), -1);
        let plain = plain_view
            .buffer()
            .downcast::<sourceview5::Buffer>()
            .expect("source buffer");
        plain.set_text(&s);
        spin_for(Duration::from_millis(500));
        let t = Instant::now();
        let np = replace_all(&plain, "bold", "BOLD");
        let plain_t = t.elapsed();
        let plain_worst = {
            let c = glib::MainContext::default();
            let mut w = Duration::ZERO;
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                let t = Instant::now();
                if !c.iteration(false) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                w = w.max(t.elapsed());
            }
            w
        };
        use sourceview5::prelude::*;
        let t = Instant::now();
        plain.undo();
        let plain_undo = t.elapsed();
        let plain_undo_worst = {
            let c = glib::MainContext::default();
            let mut w = Duration::ZERO;
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                let t = Instant::now();
                if !c.iteration(false) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                w = w.max(t.elapsed());
            }
            w
        };
        println!(
            "plain view: replace all {plain_t:?}, worst dispatch {plain_worst:?}; \
             undo {plain_undo:?}, worst dispatch {plain_undo_worst:?}"
        );
        pwin.destroy();
        let f = Fixture::new(&s);
        f.wait_idle();
        crate::prof::reset();
        let b = f.view.source_buffer();
        let t = Instant::now();
        let n = replace_all(&b, "bold", "BOLD");
        let view_t = t.elapsed();
        let worst = worst_dispatch(&f, Duration::from_secs(120));
        let ours = crate::prof::longest_dispatch_phase();
        println!("replace-all phases:\n{}", crate::prof::report());
        println!(
            "1 MB, {n} matches: plain buffer {plain_t:?} ({np}), MarkdownView {view_t:?}, \
             then worst main-loop dispatch {worst:?}"
        );
        crate::prof::reset();
        let t = Instant::now();
        b.undo();
        let undo_t = t.elapsed();
        let worst_undo = worst_dispatch(&f, Duration::from_secs(120));
        let ours_undo = crate::prof::longest_dispatch_phase();
        println!("undo phases:\n{}", crate::prof::report());
        println!(
            "undo {undo_t:?}, then worst dispatch {worst_undo:?}; longest LMTE phase \
             {ours:?} after replace all, {ours_undo:?} after undo"
        );
        f.assert_model_matches("perf replace all");
        // LMTE's own work in any one dispatch stays short. The worst
        // main-loop dispatch is GTK's own layout validation of the edited
        // lines (2000 lines per idle; `LMTE_PERF_WHO=1` shows no LMTE work
        // in it): 30-60 ms on a busy T480, 8-14 ms for a plain view.
        #[cfg(not(debug_assertions))]
        {
            // Every LMTE dispatch fits a slice (the inherited hiding tags
            // off screen are stripped in slices, 19.7 ms in one fixup before).
            assert!(ours.1 < Duration::from_millis(8), "{ours:?}");
            assert!(ours_undo.1 < Duration::from_millis(8), "{ours_undo:?}");
            assert!(
                view_t < plain_t * 4 + Duration::from_millis(100),
                "{view_t:?}"
            );
        }
    });
}

/// Timings of the post pass on a document with thousands of tables.
#[test]
#[ignore]
fn perf_tables_on_a_one_megabyte_document() {
    gtk::test_synced(|| {
        crate::prof::reset();
        let s = megabyte(true);
        let t0 = Instant::now();
        let f = Fixture::new(&s);
        let worst_open = worst_dispatch(&f, Duration::from_secs(300));
        let open = t0.elapsed();
        let tables = f.imp().eng.borrow().tables.len();
        println!("open phases:\n{}", crate::prof::report());
        let open_phase = crate::prof::longest_dispatch_phase();
        crate::prof::reset();
        let t = Instant::now();
        let more = f.imp().run_post(crate::pipeline::SLICE);
        let idle_pass = t.elapsed();
        // Typing in a paragraph: each keystroke's results run a post pass.
        let b = f.buf();
        f.place(s.len() / 2);
        f.wait_idle();
        let mut worst_key = Duration::ZERO;
        for i in 0..60 {
            b.insert_interactive_at_cursor(if i % 10 == 9 { " " } else { "x" }, true);
            let w = worst_dispatch(&f, Duration::from_secs(60));
            worst_key = worst_key.max(w);
        }
        println!("typing phases:\n{}", crate::prof::report());
        let typing_phase = crate::prof::longest_dispatch_phase();
        println!("longest LMTE phase: open {open_phase:?}, typing {typing_phase:?}");
        println!(
            "1 MB with {tables} padded tables: open until idle {open:?} (worst dispatch {worst_open:?}); \
             idle post pass {idle_pass:?} (more work: {more}); worst dispatch while typing {worst_key:?}"
        );
        // LMTE's own phases stay short; GTK's own layout validation of the
        // freshly tagged text (2000 lines per idle) is not LMTE's.
        #[cfg(not(debug_assertions))]
        {
            assert!(!more);
            assert!(idle_pass < Duration::from_millis(8), "{idle_pass:?}");
            assert!(open_phase.1 < Duration::from_millis(50), "{open_phase:?}");
            assert!(
                typing_phase.1 < Duration::from_millis(30),
                "{typing_phase:?}"
            );
            assert!(worst_key < Duration::from_millis(30), "{worst_key:?}");
        }
    });
}

/// Line and paragraph separators, lone CR, combining marks, nested lists in
/// quotes and callouts: the random-edit invariants hold for these too.
const MORE_SNIPPETS: &[&str] = &[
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
    "[X] ",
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
    "\r\n",
    "\r",
    "\u{2029}",
    "\u{2028}",
    "\t",
    "  ",
    "    ",
    "1. ",
    "10. ",
    "> [!NOTE]\n",
    "> > [!TIP]\n",
    "> - ",
    "> 1. ",
    "~~",
    "\\*",
    "![i](p.png)",
    "| a | b |\n|---|---|\n| 1 | 2 |\n",
    "| r |\n|--:|\n| 2 |\n",
    "https://bare.example/x ",
    "Setext\n---\n",
    "#1 x\n===\n",
    "e\u{301}",
    "<b>",
    "[r]: /x\n",
    "[r]",
    "  - ",
];

#[test]
fn random_edits_with_separators_and_nested_containers() {
    gtk::test_synced(|| {
        super::edits::random_edits_with(MORE_SNIPPETS, 0x0BAD_5EED_2029, 2_000, None)
    });
}

#[test]
fn random_edits_with_separators_chunked() {
    gtk::test_synced(|| {
        super::edits::random_edits_with(MORE_SNIPPETS, 0x1234_2029_0D0A, 1_500, Some((300, 0)))
    });
}

/// Many seeds (run with `-- --ignored`; `LMTE_SEEDS` sets the count).
#[test]
#[ignore]
fn random_edits_many_seeds() {
    let n: u64 = std::env::var("LMTE_SEEDS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(40);
    gtk::test_synced(move || {
        for k in 0..n {
            eprintln!("seed {k}");
            let tune = (k % 2 == 1).then_some((200 + 37 * k as usize, 0));
            super::edits::random_edits_with(MORE_SNIPPETS, 0xABCD_0000 + k * 7919, 1_500, tune);
        }
    });
}

const CODE_SAMPLE: &str = "# Code\n\n\
```rust\n// a comment\nfn main() { let s = \"string\"; let n = 42; if n > 1 { return; } }\n```\n\n\
```python\n# comment\ndef f(x):\n    \"\"\"Docstring.\"\"\"\n    return 'text' + str(3)\n```\n\n\
```sh\n# comment\necho \"hi $HOME\" && ls -la | grep x\n```\n\n\
```js\n// c\nconst a = `t ${x}`; function g() { return null; }\n```\n\n\
```json\n{\"k\": [1, true, null, \"s\"]}\n```\n\n\
```yaml\nkey: value # c\nlist: [1, 2]\n```\n\n\
```diff\n- old\n+ new\n@@ -1 +1 @@\n```\n\n\
```c\n#include <stdio.h>\nint main(void) { /* c */ return 0; }\n```\n\n\
Text with a [link](https://e.com) and <https://auto.example> and `code`.\n\n## Heading\n";

/// Code highlighting copies Adwaita's colours; each is adjusted until it
/// reads at 4.5:1 on `code-bg` in both themes.
#[test]
fn fenced_code_colours_meet_text_contrast() {
    gtk::test_synced(|| {
        for dark in [false, true] {
            let f = Fixture::new(CODE_SAMPLE);
            f.view.set_appearance(&crate::Appearance {
                dark,
                ..Default::default()
            });
            f.wait_idle();
            let bg = crate::tokens::palette(dark).code_bg;
            let tags = f.imp().with_tags(|t| t.hl_tags());
            let used: Vec<_> = tags
                .iter()
                .filter(|t| !tag_ranges(&f.buf(), t).is_empty())
                .collect();
            assert!(
                used.len() >= 5,
                "only {} highlight colours used",
                used.len()
            );
            for t in used {
                if let Some(fg) = t.foreground_rgba().filter(|_| t.is_foreground_set()) {
                    let c = crate::tokens::contrast(&fg, &bg);
                    assert!(
                        c >= 4.5,
                        "dark={dark} {:?}: {fg:?} on code-bg is {c:.2}:1",
                        t.name()
                    );
                }
            }
        }
    });
}

/// Syntax view uses GtkSourceView's own Markdown highlighting with the
/// Adwaita schemes; every foreground it shows reads at 4.5:1.
#[test]
fn syntax_view_colours_meet_text_contrast() {
    use sourceview5::prelude::*;
    gtk::test_synced(|| {
        for dark in [false, true] {
            let f = Fixture::new(CODE_SAMPLE);
            f.view.set_appearance(&crate::Appearance {
                dark,
                ..Default::default()
            });
            f.view.set_prefer_formatted(false);
            spin_now();
            assert_eq!(f.view.mode(), crate::ViewMode::Syntax);
            let sb = f.view.source_buffer();
            sb.ensure_highlight(&sb.start_iter(), &sb.end_iter());
            spin_now();
            let scheme_bg = sb
                .style_scheme()
                .and_then(|s| s.style("text"))
                .and_then(|s| s.background())
                .and_then(|c| gtk::gdk::RGBA::parse(c.as_str()).ok())
                .unwrap_or(crate::tokens::palette(dark).surface);
            let mut checked = 0;
            let mut tags = Vec::new();
            sb.tag_table().foreach(|t| tags.push(t.clone()));
            for t in tags {
                if t.name().is_some_and(|n| n.starts_with("lmte:")) || !t.is_foreground_set() {
                    continue;
                }
                if tag_ranges(&f.buf(), &t).is_empty() {
                    continue;
                }
                let fg = t.foreground_rgba().expect("set");
                let bg = if t.is_background_set() {
                    t.background_rgba().expect("set")
                } else {
                    scheme_bg
                };
                let c = crate::tokens::contrast(&fg, &bg);
                assert!(
                    c >= 4.5,
                    "dark={dark} {:?}: {fg:?} on {bg:?} is {c:.2}:1",
                    t.name()
                );
                checked += 1;
            }
            assert!(checked >= 4, "only {checked} highlight tags in Syntax view");
        }
    });
}

/// Refused links: dotted underline in `muted` (DESIGN.md), not GTK's red
/// error underline, in both themes and after a theme change.
#[test]
fn refused_links_have_a_muted_underline() {
    gtk::test_synced(|| {
        let f = Fixture::new("A [refused](javascript:alert(1)) link.\n");
        f.wait_idle();
        assert!(!f.tag_ranges(TagKind::Refused).is_empty());
        for dark in [false, true] {
            f.view.set_appearance(&crate::Appearance {
                dark,
                ..Default::default()
            });
            f.wait_idle();
            let tag = f.imp().with_tags(|t| t.get(TagKind::Refused));
            let muted = crate::tokens::palette(dark).muted;
            assert!(tag.is_underline_rgba_set(), "dark={dark}");
            assert_eq!(tag.underline_rgba(), Some(muted), "dark={dark}");
            assert_eq!(tag.foreground_rgba(), Some(muted), "dark={dark}");
        }
    });
}

/// Pango never inserts a hyphen where it wraps a long word or URL: the
/// no-hyphens tag covers every character in every mode, also after text is
/// typed at either end of the buffer.
#[test]
fn wrapped_words_get_no_inserted_hyphen() {
    gtk::test_synced(|| {
        let f = Fixture::new("intro https://example.com/a/very/long/path\n");
        f.wait_idle();
        let tag = f.imp().with_tags(|t| t.get(TagKind::NoHyphens));
        assert!(tag.is_insert_hyphens_set() && !tag.is_insert_hyphens());
        let all = |f: &Fixture| -> Vec<CharRange> {
            std::iter::once(0..f.buf().char_count() as usize).collect()
        };
        assert_eq!(f.tag_ranges(TagKind::NoHyphens), all(&f));
        let b = f.buf();
        b.insert(&mut b.start_iter(), "start ");
        b.insert(&mut b.end_iter(), "end");
        f.wait_idle();
        assert_eq!(
            f.tag_ranges(TagKind::NoHyphens),
            all(&f),
            "after typing at both ends"
        );
        // Plain mode (a huge line) and Syntax view keep it.
        b.insert(&mut b.end_iter(), &format!("\n{}\n", "x".repeat(120_000)));
        spin_now();
        assert_eq!(f.view.mode(), crate::ViewMode::Plain);
        f.wait_idle();
        assert_eq!(f.tag_ranges(TagKind::NoHyphens), all(&f), "Plain mode");
        let g = Fixture::new("# t\n");
        g.view.set_prefer_formatted(false);
        g.wait_idle();
        let gb = g.buf();
        gb.insert(&mut gb.start_iter(), "abc ");
        g.wait_idle();
        assert_eq!(g.tag_ranges(TagKind::NoHyphens), all(&g), "Syntax view");
        // Replacing the text.
        g.view.set_text("fresh text");
        g.wait_idle();
        assert_eq!(g.tag_ranges(TagKind::NoHyphens), all(&g), "after set_text");
    });
}

/// GFM column alignment: `--:` columns line up on the right, `:-:` columns
/// on the centre, others on the left.
#[test]
fn table_columns_follow_their_alignment() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "| Name | Rows | Time |\n|:-----|-----:|:----:|\n| a | 1,204,331 | 2s |\n\
             | longer name | 98 | 1500ms |\n| mid | 4,000 | 12 |\n\nend\n",
        );
        f.place(f.text().chars().count());
        f.wait_idle();
        let b = f.buf();
        let x = |off: usize| {
            f.view
                .cursor_locations(Some(&b.iter_at_offset(off as i32)))
                .0
                .x()
        };
        let doc_table = f
            .imp()
            .eng
            .borrow()
            .doc
            .as_ref()
            .and_then(|d| d.table(0))
            .expect("doc");
        let body: Vec<_> = doc_table.rows.iter().filter(|r| !r.delimiter).collect();
        let spread = |v: Vec<i32>| v.iter().max().expect("rows") - v.iter().min().expect("rows");
        let left: Vec<i32> = body.iter().map(|r| x(r.cells[0].start)).collect();
        let right: Vec<i32> = body.iter().map(|r| x(r.cells[1].end)).collect();
        let centre: Vec<i32> = body
            .iter()
            .map(|r| (x(r.cells[2].start) + x(r.cells[2].end)) / 2)
            .collect();
        assert!(spread(left.clone()) <= 1, "left column starts {left:?}");
        assert!(spread(right.clone()) <= 1, "right column ends {right:?}");
        assert!(
            spread(centre.clone()) <= 1,
            "centre column middles {centre:?}"
        );
        f.assert_model_matches("aligned table");
    });
}

/// Turning word wrap off keeps the text column where it was (centred in the
/// window), with a table or code line wider than the window in the text.
#[test]
fn turning_word_wrap_off_keeps_the_column_in_place() {
    gtk::test_synced(|| {
        let wide = "x".repeat(300);
        let text = format!(
            "# Title\n\nA paragraph.\n\n| a | b |\n|---|---|\n| {wide} | 1 |\n\n```\n{wide}\n```\n\nEnd.\n"
        );
        let f = Fixture::sized(&text, 1268, 700);
        // The caret at the end of the wide code line (where the self-test
        // left it): GTK keeps the caret in view when lines stop wrapping.
        f.place(f.offset_of("\n```\n\nEnd"));
        f.wait_idle();
        let on = (f.view.left_margin(), x_of(&f, "A paragraph"));
        f.view.set_appearance(&crate::Appearance {
            word_wrap: false,
            ..Default::default()
        });
        f.wait_idle();
        let off = (f.view.left_margin(), x_of(&f, "A paragraph"));
        assert_eq!(
            f.sw.hadjustment().value(),
            0.0,
            "the view scrolled sideways"
        );
        assert_eq!(off, on, "left margin and paragraph x, wrap off vs on");
        f.view.set_appearance(&crate::Appearance::default());
        f.wait_idle();
        assert_eq!(
            (f.view.left_margin(), x_of(&f, "A paragraph")),
            on,
            "wrap on again"
        );
    });
}

/// Two neighbouring pad anchors with the same value are one GTK range, so
/// text typed between them inherits the pad; it is stripped before paint.
#[test]
fn text_typed_between_two_equal_pads_loses_the_pad() {
    gtk::test_synced(|| {
        let f = Fixture::new("| a | bb |\n|---|---|\n| ccc | d |\n\nend\n");
        f.wait_idle();
        let imp = f.imp();
        assert!(imp.eng.borrow().tables.len() > 0, "the table is padded");
        // Give the space before the first row's second pipe and that pipe
        // the same pad, as two cells' anchors can end up.
        let pipe = f.offset_of("| bb");
        let tag = imp.with_tags(|t| t.pad_tag(4096)).expect("a pad slot");
        let b = f.buf();
        imp.applying.set(true);
        b.apply_tag(
            &tag,
            &b.iter_at_offset(pipe as i32 - 1),
            &b.iter_at_offset(pipe as i32 + 1),
        );
        imp.applying.set(false);
        b.insert(&mut b.iter_at_offset(pipe as i32), "zz");
        spin_now();
        let pads: Vec<_> = (pipe..pipe + 2)
            .flat_map(|o| f.kinds_at(o))
            .filter(|k| matches!(k, TagKind::Pad(_)))
            .collect();
        assert!(pads.is_empty(), "typed text carries {pads:?}");
    });
}

/// Code blocks inside a list item, a quote or a callout start 12 px right of
/// their container's text, as a top-level block does from the text column;
/// their background starts at the container's text, and wrapped code lines
/// start with the code.
#[test]
fn code_blocks_in_containers_keep_the_container_indent() {
    gtk::test_synced(|| {
        let long = "word ".repeat(60);
        let text = format!(
            "para text\n\n```\ntopcode\n```\n\n- litem text\n\n  ```\n  lcode\n  lwrap {long}\n  ```\n\n\
             > qtext\n>\n> ```\n> qcode\n> ```\n\n> - qitem\n>\n>   ```\n>   qlcode\n>   ```\n\n\
             > [!NOTE]\n> ctext\n>\n> ```\n> ccode\n> ```\n\n- [ ] ttask\n\n  ```\n  tcode\n  ```\n\n\
             1. oitem\n\n   ```\n   ocode\n   ```\n\nend\n"
        );
        let f = Fixture::new(&text);
        f.place(text.chars().count());
        f.wait_idle();
        let inset = x_of(&f, "topcode") - x_of(&f, "para text");
        assert!((11..=13).contains(&inset), "top-level inset {inset}");
        for (code, container) in [
            ("lcode", "litem text"),
            ("qcode", "qtext"),
            ("qlcode", "qitem"),
            ("ccode", "ctext"),
            ("tcode", "ttask"),
            ("ocode", "oitem"),
        ] {
            // Within a pixel: the indentation's width in the code font is
            // fractional.
            let got = x_of(&f, code) - x_of(&f, container);
            assert!(
                (got - inset).abs() <= 1,
                "{code} against {container}: {got} px, top-level {inset} px"
            );
            // The background starts at the container's text.
            let line = f.offset_of(code);
            let b = f.buf();
            let start = b.iter_at_offset(line as i32);
            let mut ls = start;
            ls.set_line_offset(0);
            let eng = f.imp().eng.borrow();
            let tags = f.imp().tags.borrow();
            let lead = crate::decor::code_lead_px(
                &eng,
                tags.as_ref().expect("tags"),
                ls.offset() as usize,
            );
            let line_x = f.view.cursor_locations(Some(&ls)).0.x();
            let bg = line_x + lead - inset;
            assert!(
                (bg - x_of(&f, container)).abs() <= 1,
                "{code}: background left {bg}, container text {}",
                x_of(&f, container)
            );
        }
        let wrap = f.offset_of("lwrap");
        let (first, wrapped) = wrap_xs(&f, wrap);
        assert!(
            (first - wrapped).abs() <= 1,
            "code text at x={first}, wrapped line at x={wrapped}"
        );
        f.assert_model_matches("code in containers");
    });
}

/// Where the time of a Replace All's undo goes (release, ignored): the same
/// 1 MB document in a plain buffer, in a plain buffer carrying the tags of a
/// decorated view (copied over, no handlers), and in the view itself.
#[test]
#[ignore]
fn perf_undo_cost_split() {
    gtk::test_synced(|| {
        use sourceview5::prelude::*;
        let s = megabyte(false);
        let f = Fixture::new(&s);
        f.wait_idle();
        let b = f.view.source_buffer();
        // A plain buffer with the view's tag table contents: every LMTE tag
        // range copied over.
        let plain = sourceview5::Buffer::new(None::<&gtk::TextTagTable>);
        plain.set_text(&s);
        let tags = f.imp().with_tags(|t| t.all());
        let mut copied = 0;
        for (_, tag) in &tags {
            let name = tag.name().map(|n| n.to_string()).unwrap_or_default();
            let t2 = gtk::TextTag::new(Some(&format!("copy-{name}")));
            plain.tag_table().add(&t2);
            for r in super::tag_ranges(&b.clone().upcast(), tag) {
                plain.apply_tag(
                    &t2,
                    &plain.iter_at_offset(r.start as i32),
                    &plain.iter_at_offset(r.end as i32),
                );
                copied += 1;
            }
        }
        let time = |buf: &sourceview5::Buffer, label: &str| {
            let t = Instant::now();
            let n = replace_all(buf, "bold", "BOLD");
            let ra = t.elapsed();
            spin_for(Duration::from_millis(300));
            let t = Instant::now();
            buf.undo();
            let undo = t.elapsed();
            spin_for(Duration::from_millis(300));
            println!("{label}: {n} matches, replace all {ra:?}, undo {undo:?}");
        };
        let bare = sourceview5::Buffer::new(None::<&gtk::TextTagTable>);
        bare.set_text(&s);
        time(&bare, "plain buffer, no tags");
        println!("{copied} tag ranges copied");
        time(&plain, "plain buffer with the view's tags");
        // The same two in a plain view of the view's size.
        let in_view = |buf: &sourceview5::Buffer, label: &str| {
            let v = sourceview5::View::with_buffer(buf);
            v.set_wrap_mode(gtk::WrapMode::WordChar);
            let sw = gtk::ScrolledWindow::builder().child(&v).build();
            let win = gtk::Window::new();
            win.set_child(Some(&sw));
            let _ = sw.measure(gtk::Orientation::Horizontal, -1);
            let _ = sw.measure(gtk::Orientation::Vertical, 800);
            sw.size_allocate(&gtk::Allocation::new(0, 0, 800, 600), -1);
            spin_for(Duration::from_millis(500));
            time(buf, label);
            win.destroy();
        };
        in_view(&bare, "plain view, no tags");
        in_view(&plain, "plain view with the view's tags");
        crate::prof::reset();
        time(&b, "the view");
        println!("{}", crate::prof::report());
        // The view with LMTE's buffer handlers off (GTK's own cost).
        f.imp().suspend.set(true);
        time(&b, "the view, handlers off");
        f.imp().suspend.set(false);
    });
}

/// The undo and redo of a Replace All in a window, as GTK does them and with
/// the caret told once (release, ignored; presents a window: private headless
/// compositor only): the call, the first frame after it, the longest dispatch
/// until every line is laid out, and how far that moves the line in view.
#[test]
#[ignore]
fn perf_undo_in_a_window() {
    if !super::frame_bench::private_display() {
        return;
    }
    gtk::test_synced(|| {
        let s = megabyte(false);
        let laid_out = || {
            // (After GTK's line validation, which runs before other idles.)
            let done = std::rc::Rc::new(std::cell::Cell::new(None));
            let d = done.clone();
            glib::idle_add_local_once(move || d.set(Some(Instant::now())));
            done
        };
        let settle = |f: &Fixture| {
            wait_idle(&f.view, Duration::from_secs(120));
            let done = laid_out();
            while done.get().is_none() {
                spin_for(Duration::from_millis(5));
            }
            spin_for(Duration::from_millis(300));
        };
        for round in 0..6 {
            let as_gtk = [true, false, false, true][round % 4];
            let f = Fixture::sized("", 1100, 800);
            f.win.set_default_size(1100, 800);
            f.win.present();
            f.view.set_text(&s);
            settle(&f);
            let b = f.view.source_buffer();
            f.imp().lmte_buffer().imp().tell_all.set(as_gtk);
            b.place_cursor(&b.iter_at_offset(b.char_count() / 2));
            f.view.scroll_to_mark(&b.get_insert(), 0.0, true, 0.0, 0.4);
            settle(&f);
            assert_eq!(replace_all(&b, "bold", "BOLD"), 5323);
            settle(&f);
            let paints: std::rc::Rc<std::cell::RefCell<Vec<Instant>>> = Default::default();
            let clock = f.win.frame_clock().expect("frame clock");
            let p = paints.clone();
            clock.connect_after_paint(move |_| p.borrow_mut().push(Instant::now()));
            for undo in [true, false] {
                let caret = b.iter_at_mark(&b.get_insert()).offset();
                f.view.scroll_mark_onscreen(&b.get_insert());
                settle(&f);
                let y = || {
                    let r = f.view.iter_location(&b.iter_at_offset(caret));
                    r.y() - f.view.visible_rect().y()
                };
                let y0 = y();
                paints.borrow_mut().clear();
                let (t, c) = (Instant::now(), super::cpu_time());
                if undo {
                    b.undo()
                } else {
                    b.redo()
                }
                let (c, call) = (super::cpu_time() - c, t.elapsed());
                let done = laid_out();
                let (mut worst, mut worst_cpu) = (Duration::ZERO, Duration::ZERO);
                let (mut painted, mut moved) = (0, 0);
                while done.get().is_none() || paints.borrow().is_empty() {
                    let (i, ic) = (Instant::now(), super::cpu_time());
                    glib::MainContext::default().iteration(true);
                    worst = worst.max(i.elapsed());
                    worst_cpu = worst_cpu.max(super::cpu_time() - ic);
                    if paints.borrow().len() > painted {
                        painted = paints.borrow().len();
                        moved = moved.max((y() - y0).abs());
                    }
                }
                println!(
                    "{} {}: call cpu {c:.0?} wall {call:.0?}, first frame {:.0?}, then worst \
                     dispatch {worst:.1?} (cpu {worst_cpu:.1?}), line moved {moved} px",
                    if as_gtk { "as GTK " } else { "at once" },
                    if undo { "undo" } else { "redo" },
                    paints.borrow()[0] - t,
                );
            }
        }
    });
}

/// Undo and redo with the caret told once leave what GTK's own leave: text,
/// caret, selection, history and modified state at every step, and the
/// decoration, pads and scroll position when settled.
#[test]
fn undo_telling_the_caret_once_equals_gtks() {
    use sourceview5::prelude::*;
    const WORDS: &[&str] = &["bold", "code", "item", "a", "|", "**", "\n"];
    const WITH: &[&str] = &["", "BOLD", "x\ny", "`", "wide words here"];
    gtk::test_synced(|| {
        let doc = super::sample_doc().repeat(4);
        for seed in 0..4u64 {
            let mut rng = Rng::new(0x07D0_0000 + seed);
            let (f, g) = (Fixture::new(&doc), Fixture::new(&doc));
            g.imp().lmte_buffer().imp().tell_all.set(true);
            for v in [&f, &g] {
                settle_pads(v);
                v.view.source_buffer().set_modified(false);
            }
            for step in 0..60 {
                let (op, x, y, spin) = (rng.below(9), rng.next(), rng.next(), rng.below(3));
                for v in [&f, &g] {
                    let b = v.view.source_buffer();
                    let len = b.char_count() as u64 + 1;
                    let at = |n: u64| b.iter_at_offset((n % len) as i32);
                    match op {
                        0 => b.select_range(&at(x), &at(x + y % 40)),
                        1 => b.place_cursor(&at(x)),
                        2 => {
                            b.begin_user_action();
                            b.delete_selection(true, true);
                            b.insert_interactive_at_cursor(WITH[y as usize % WITH.len()], true);
                            b.end_user_action();
                        }
                        3 => {
                            let (w, with) = (x as usize % WORDS.len(), y as usize % WITH.len());
                            replace_all(&b, WORDS[w], WITH[with]);
                        }
                        4 => {
                            let adj = v.view.vadjustment().expect("vadjustment");
                            let to = (x % 1000) as f64 / 1000.0;
                            adj.set_value((adj.upper() - adj.page_size()) * to);
                        }
                        5 | 6 => b.undo(),
                        _ => b.redo(),
                    }
                    match spin {
                        0 => spin_now(),
                        1 => v.wait_idle(),
                        _ => {}
                    }
                }
                let state = |v: &Fixture| {
                    let b = v.view.source_buffer();
                    let at = |m| b.iter_at_mark(&m).offset();
                    let marks = (at(b.get_insert()), at(b.selection_bound()));
                    let has = (b.can_undo(), b.can_redo(), b.is_modified());
                    (v.text(), marks, b.cursor_position(), has)
                };
                assert_eq!(state(&f), state(&g), "seed {seed} step {step}");
            }
            for v in [&f, &g] {
                settle_pads(v);
                v.assert_model_matches("undo");
            }
            assert_eq!(f.decoration(), g.decoration(), "seed {seed}");
            assert_eq!(pads(&f), pads(&g), "seed {seed}");
            let place = |v: &Fixture| {
                let adj = v.view.vadjustment().expect("vadjustment");
                (adj.value(), adj.upper(), v.view.cursor_locations(None).0)
            };
            assert_eq!(place(&f), place(&g), "seed {seed}");
        }
    });
}

/// GTK's undo puts the caret back after every one of its edits, and the view
/// lays out the caret's line each time: 5,323 replacements took seconds. The
/// view hears of the caret once, when the undo is done.
#[test]
fn an_undo_moves_the_caret_once() {
    use sourceview5::prelude::*;
    gtk::test_synced(|| {
        let text = "some **bold** and `bold` words\n\n".repeat(200);
        let f = Fixture::new(&text);
        f.place(40);
        f.wait_idle();
        let b = f.view.source_buffer();
        assert_eq!(replace_all(&b, "bold", "BOLDER"), 400);
        let heard = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        let h = heard.clone();
        b.connect_mark_set(move |b, i, m| {
            if *m == b.get_insert() {
                h.set((h.get().0 + 1, i.offset()));
            }
        });
        for undo in [true, false, true] {
            heard.set((0, -1));
            if undo {
                b.undo()
            } else {
                b.redo()
            }
            let (n, at) = heard.get();
            assert_eq!(n, 1, "undo {undo}");
            assert_eq!(at, b.iter_at_mark(&b.get_insert()).offset());
        }
        assert_eq!(f.text(), text);
        // Nothing is kept back afterwards.
        heard.set((0, -1));
        f.place(3);
        assert_eq!(heard.get(), (1, 3));
        f.wait_idle();
        f.assert_model_matches("after the undo");
    });
}

/// Replace All in a document longer than the screen: the hiding tags the
/// new text inherited are stripped on screen before the next frame (the
/// fixup), the rest in tag slices, and a scroll strips what it brings on
/// screen before it is painted. No frame shows replaced text hidden.
#[test]
fn replace_all_strips_hidden_text_on_screen_first() {
    gtk::test_synced(|| {
        let mut text = String::from("# Doc\n\n");
        for i in 0..1500 {
            text.push_str(&format!(
                "Line {i} with **bold** and `bold` and [bold](https://e.com/{i}).\n\n"
            ));
        }
        let f = Fixture::new(&text);
        f.place(0);
        f.wait_idle();
        let b = f.view.source_buffer();
        let n = replace_all(&b, "bold", "BOLD");
        assert_eq!(n, 4500);
        // The fixup: the highest-priority source after the burst.
        let c = glib::MainContext::default();
        let hidden_at = |f: &Fixture, needle: &str| {
            let at = f.offset_of(needle);
            f.kinds_at(at + needle.len() - 2)
                .contains(&TagKind::Role(Role::Hidden))
        };
        for _ in 0..3 {
            if f.imp().fixup_src.borrow().is_none() {
                break;
            }
            c.iteration(false);
        }
        assert!(
            !hidden_at(&f, "Line 3 with **BOLD"),
            "on screen, still hidden"
        );
        assert!(!hidden_at(&f, "Line 3 with **BOLD** and `BOLD"));
        let pending = f.imp().eng.borrow().unstripped.len();
        assert!(pending > 1000, "only {pending} left for the slices");
        // A scroll to the end strips there at once.
        let adj = f.view.vadjustment().expect("vadjustment");
        adj.set_value(adj.upper() - adj.page_size());
        let last = format!("Line {} with **BOLD", 1499);
        assert!(!hidden_at(&f, &last), "scrolled to, still hidden");
        f.wait_idle();
        assert!(f.imp().eng.borrow().unstripped.is_empty());
        f.assert_model_matches("after replace all");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

/// Pad tags by value and range, sorted.
pub(super) fn pads(f: &Fixture) -> Vec<(i32, CharRange)> {
    let tags = f.imp().with_tags(|t| t.all());
    let b = f.buf();
    let mut out: Vec<(i32, CharRange)> = tags
        .into_iter()
        .filter_map(|(k, t)| match k {
            TagKind::Pad(v) => Some(tag_ranges(&b, &t).into_iter().map(move |r| (v, r))),
            _ => None,
        })
        .flatten()
        .collect();
    out.sort_by_key(|(v, r)| (r.start, *v));
    out
}

/// Idle, past the 300 ms width hold, and idle again.
pub(super) fn settle_pads(f: &Fixture) {
    f.wait_idle();
    spin_for(Duration::from_millis(450));
    f.wait_idle();
}

/// Review finding 2026-12-18 (pre-existing): typing and deleting in table
/// cells mixed with undo and redo left the idle view with other pads than a
/// fresh view of the same text. Two causes: a table padded right after an
/// edit, from the document mapped through it, can have other rows and cells
/// than the parse that follows (an emptied cell), and its state then looked
/// current; and an undo gives a table's text back without the pad tags the
/// edit deleted with their anchor characters. Checked every few steps, pads
/// included (`Fixture::decoration` leaves them out).
#[test]
fn table_pads_after_undo_and_redo_equal_a_fresh_view() {
    use sourceview5::prelude::*;
    const CELLS: &[&str] = &[
        "a",
        "bb",
        "ccc dd",
        "1",
        "22.5",
        "**b**",
        "`c`",
        "wide cell text",
    ];
    const TYPED: &[&str] = &["x", "yy", " z", "wider words", "1"];
    gtk::test_synced(|| {
        for seed in 0..4u64 {
            let mut rng = Rng::new(0x7AB1_E000 + seed);
            let mut text = String::new();
            for t in 0..6 {
                let cols = 2 + rng.below(3);
                let row = |rng: &mut Rng| {
                    let cells: Vec<&str> =
                        (0..cols).map(|_| CELLS[rng.below(CELLS.len())]).collect();
                    format!("| {} |\n", cells.join(" | "))
                };
                text.push_str(&format!("Table {t}\n\n"));
                text.push_str(&row(&mut rng));
                text.push_str(&format!("|{}\n", "---|".repeat(cols)));
                for _ in 0..2 + rng.below(4) {
                    text.push_str(&row(&mut rng));
                }
                text.push('\n');
            }
            let f = Fixture::new(&text);
            settle_pads(&f);
            let b = f.view.source_buffer();
            for step in 0..30 {
                let text = f.text();
                let pipes: Vec<usize> = text
                    .chars()
                    .enumerate()
                    .filter(|(_, c)| *c == '|')
                    .map(|(i, _)| i)
                    .collect();
                match rng.below(6) {
                    0..=2 if !pipes.is_empty() => {
                        // Type just after a pipe (in the next cell).
                        let at = pipes[rng.below(pipes.len())] + 1;
                        b.place_cursor(&b.iter_at_offset(at as i32));
                        b.insert_interactive_at_cursor(TYPED[rng.below(TYPED.len())], true);
                    }
                    3 if !pipes.is_empty() => {
                        // Delete everything between a pipe and the next one.
                        let i = rng.below(pipes.len());
                        if i + 1 < pipes.len() && pipes[i + 1] > pipes[i] + 1 {
                            let mut s = b.iter_at_offset(pipes[i] as i32 + 1);
                            let mut e = b.iter_at_offset(pipes[i + 1] as i32);
                            b.delete_interactive(&mut s, &mut e, true);
                        }
                    }
                    4 if b.can_undo() => b.undo(),
                    _ if b.can_redo() => b.redo(),
                    _ => {}
                }
                match rng.below(3) {
                    0 => spin_for(Duration::from_millis(20 + rng.below(400) as u64)),
                    _ => spin_now(),
                }
                if step % 5 == 4 {
                    settle_pads(&f);
                    let fresh = Fixture::new(&f.text());
                    fresh.place(f.imp().caret());
                    settle_pads(&fresh);
                    assert_eq!(pads(&f), pads(&fresh), "seed {seed} step {step}");
                }
            }
        }
    });
}

/// The same, made exact: a deletion takes padded characters with it and an
/// undo puts the text back at once, before any post pass. The table's text
/// hashes as when it was padded, so it looked current without those pads.
#[test]
fn an_undone_deletion_gets_its_pads_back() {
    use sourceview5::prelude::*;
    gtk::test_synced(|| {
        let text =
            "Intro\n\n| a | longer header |\n|---|---|\n| x | y |\n| wide cell | z |\n\nEnd\n";
        let f = Fixture::new(text);
        settle_pads(&f);
        let before = pads(&f);
        let row = f.offset_of("| x | y |");
        // The padded space before the closing pipe of `x` goes with it.
        assert!(
            before
                .iter()
                .any(|(_, r)| (row + 1..row + 4).contains(&r.start)),
            "the short cell is padded: {before:?}"
        );
        let b = f.view.source_buffer();
        let mut s = b.iter_at_offset(row as i32 + 1);
        let mut e = b.iter_at_offset(row as i32 + 4);
        b.delete_interactive(&mut s, &mut e, true);
        b.undo();
        assert_eq!(f.text(), text);
        settle_pads(&f);
        assert_eq!(pads(&f), before);
    });
}

/// What padding one large table takes: first, and again after an edit in it.
#[test]
#[ignore = "timing"]
fn perf_one_large_table() {
    gtk::test_synced(|| {
        for (rows, cols) in [(200, 10), (1_900, 10), (6, 3_000)] {
            let mut text = String::from("Text\n\n");
            for r in 0..rows {
                for c in 0..cols {
                    let n = (r * 7 + c * 3) % 5;
                    text.push_str(&format!("| {} ", "x".repeat(1 + n)));
                }
                text.push_str("|\n");
                if r == 0 {
                    text.push_str(&"|---".repeat(cols));
                    text.push_str("|\n");
                }
            }
            let f = Fixture::sized(&text, 1200, 700);
            f.view.set_appearance(&crate::Appearance {
                word_wrap: false,
                ..Default::default()
            });
            settle_pads(&f);
            println!("{rows} x {cols}: {} pads", pads(&f).len());
            crate::prof::reset();
            for off in [8, text.len() / 2] {
                f.place(off);
                f.wait_idle();
                f.buf().insert_interactive_at_cursor("y", true);
                let t = cpu_time();
                settle_pads(&f);
                println!("  a key at {off}, until settled: {:?} CPU", cpu_time() - t);
            }
            println!("{}", crate::prof::report());
        }
    });
}
