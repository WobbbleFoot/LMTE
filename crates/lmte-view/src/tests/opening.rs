//! Opening a long document: what is on screen is formatted first, and in the
//! end everything is formatted as if in one go.

#![allow(clippy::single_range_in_vec_init)]

use super::overlays::assert_same;
use super::reparse::highlight;
use super::review::{pads, settle_pads};
use super::*;

/// About `chars` characters of agent-style text; a table and coloured code
/// are on the first screen.
fn long_doc(chars: usize) -> String {
    let mut s = String::new();
    let mut n = 0;
    while s.len() < chars {
        n += 1;
        s.push_str(&format!(
            "## Section {n}\n\nText with **bold**, `code` and a [link](https://example.com/{n}).\n\n\
             - [ ] task {n}\n- item\n  - nested\n\n\
             | Name | Value |\n|------|------:|\n| a {n} | 1 |\n| a longer name | 22 |\n\n\
             ```rust\nfn f{n}() -> u32 {{\n    let x = \"text\"; // note\n    {n}\n}}\n```\n\n\
             > quote {n}\n\n1. one\n2. two\n\n"
        ));
    }
    s
}

/// Runs the main loop until the parse result is in.
fn wait_doc(f: &Fixture) {
    let end = Instant::now() + Duration::from_secs(60);
    while f.imp().eng.borrow().doc.is_none() {
        assert!(Instant::now() < end, "no parse result");
        glib::MainContext::default().iteration(false);
    }
}

/// A new tab's view has no size yet when its text comes.
#[test]
fn a_view_without_a_size_works_on_the_top_first() {
    gtk::test_synced(|| {
        let v = crate::MarkdownView::new();
        v.set_text(&long_doc(200_000));
        let w = v.imp().work_window();
        assert_eq!(w.start, 0, "{w:?}");
        assert!(w.end <= 40_000, "{w:?}");
        assert_eq!(v.imp().visible_range().start, 0);
    });
}

/// The text is parsed before it has any line heights, so where the lines are
/// says nothing yet: the window work is done for first is the top, and small.
#[test]
fn opening_works_on_the_top_first() {
    gtk::test_synced(|| {
        let text = long_doc(200_000);
        for reused in [false, true] {
            for shown in [false, true] {
                if shown && !super::frame_bench::private_display() {
                    continue;
                }
                let f = Fixture::new("");
                if shown {
                    f.win.set_default_size(800, 600);
                    f.win.present();
                    spin_for(Duration::from_millis(200));
                }
                if reused {
                    // The last text's scroll position is not the new one's.
                    f.view.set_text(&text);
                    f.wait_idle();
                    let adj = f.view.vadjustment().expect("vadjustment");
                    adj.set_value(adj.upper() - adj.page_size());
                    f.wait_idle();
                }
                f.view.set_text(&text);
                let ctx = format!("reused {reused} shown {shown}");
                let w = f.imp().work_window();
                assert_eq!(w.start, 0, "{ctx}: {w:?}");
                assert!(w.end <= 40_000, "{ctx}: {w:?}");
                wait_doc(&f);
                let eng = f.imp().eng.borrow();
                let first = eng.model.coverage_in_sorted(Role::Strong, &[0..500]);
                let queued = eng.queue.front().is_some_and(|r| r.start == 0);
                assert!(!first.is_empty() || queued, "{ctx}: the top is not first");
            }
        }
    });
}

type Shown = (
    Vec<(String, Vec<CharRange>)>,
    Vec<(i32, CharRange)>,
    Vec<CharRange>,
);

/// Everything the tags show in `r`: decoration, pads, colours.
fn shown_in(f: &Fixture, r: &CharRange) -> Shown {
    let clip = |x: &CharRange| x.start.max(r.start)..x.end.min(r.end);
    let clipped = |v: Vec<CharRange>| -> Vec<CharRange> {
        (v.iter().map(clip).filter(|x| x.start < x.end)).collect()
    };
    let decoration = (f.decoration().into_iter())
        .map(|(n, v)| (n, clipped(v)))
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let pads = (pads(f).into_iter())
        .filter(|(_, x)| x.start >= r.start && x.end <= r.end)
        .collect();
    let tags = f.imp().with_tags(|t| t.all());
    let mut colours: Vec<CharRange> = (tags.iter())
        .filter(|(k, _)| matches!(k, TagKind::Hl(_)))
        .flat_map(|(_, t)| clipped(tag_ranges(&f.buf(), t)))
        .collect();
    colours.sort_by_key(|x| (x.start, x.end));
    (decoration, pads, colours)
}

/// A fixture with `text` whose overlays all wait for the slices.
fn opened(text: &str) -> Fixture {
    let f = Fixture::new("");
    f.imp().eng.borrow_mut().overlay_tune = Some(0);
    f.view.set_text(text);
    wait_doc(&f);
    if let Some(id) = f.imp().fixup_src.take() {
        id.remove();
        f.imp().fixup();
    }
    f
}

/// Does the tag work near the screen and no other.
fn near_tags(f: &Fixture) {
    let mut n = 0;
    while {
        let eng = f.imp().eng.borrow();
        eng.near_main_work() || eng.near_overlay_work()
    } {
        f.imp().run_slices_for(crate::pipeline::SLICE, true);
        n += 1;
        assert!(n < 100_000, "the work near the screen never ends");
    }
}

fn near_post(f: &Fixture) {
    let mut n = 0;
    while f.imp().near_post.get() {
        f.imp().post_near(Duration::ZERO);
        n += 1;
        assert!(n < 1000, "the near pass never ends");
    }
}

/// The first screen is complete (tags, then colours and pads) while most of
/// the document still waits, and looks as it does in the end.
#[test]
fn the_first_screen_is_complete_long_before_the_rest() {
    gtk::test_synced(|| {
        let f = opened(&long_doc(200_000));
        near_tags(&f);
        {
            let eng = f.imp().eng.borrow();
            assert!(!eng.queue.is_empty());
            assert!(eng.overlay_items.len() > 1000);
        }
        // (A view that is not shown counts 16K characters as on screen.)
        let screen = f.imp().visible_range();
        let (tags, _, _) = shown_in(&f, &screen);
        assert!(f.imp().near_post_due());
        near_post(&f);
        assert!(f.imp().visible_progress().1);
        let (_, pads, colours) = shown_in(&f, &screen);
        assert!(!pads.is_empty() && !colours.is_empty());
        assert!(!f.imp().eng.borrow().queue.is_empty());
        f.assert_model_matches("near work done");
        settle_pads(&f);
        let end = shown_in(&f, &screen);
        assert_eq!(tags, end.0);
        assert_eq!(pads, end.1);
        assert_eq!(colours, end.2);
        let fresh = Fixture::new(&f.text());
        settle_pads(&fresh);
        assert_same(&f, &fresh, "settled");
    });
}

/// A table wider than the column becomes source on the first screen without
/// work on the whole document (its overlays are diffed where it is).
#[test]
fn a_wide_table_near_the_screen_costs_no_whole_document_pass() {
    gtk::test_synced(|| {
        let cells = ["a rather long cell text"; 12].join(" | ");
        let wide = format!("| {cells} |\n|{}\n| {cells} |\n\n", "---|".repeat(12));
        let f = opened(&format!("{wide}{}", long_doc(200_000)));
        near_tags(&f);
        crate::prof::reset();
        near_post(&f);
        near_tags(&f);
        assert_eq!(f.imp().eng.borrow().source_tables.len(), 1);
        for l in crate::engine::Layer::ALL {
            assert_eq!(
                crate::prof::calls(l.target_name()),
                0,
                "{}",
                l.target_name()
            );
        }
        assert!(f.imp().eng.borrow().overlay_items.len() > 1000);
        f.assert_model_matches("a wide table");
        let screen = 0..wide.chars().count();
        let now = shown_in(&f, &screen);
        settle_pads(&f);
        assert_eq!(now, shown_in(&f, &screen));
        let fresh = Fixture::new(&f.text());
        settle_pads(&fresh);
        assert_same(&f, &fresh, "settled");
    });
}

/// A block coloured by the near pass that gets shorter before the rest is
/// done keeps no colour outside its new end.
#[test]
fn a_block_cut_while_opening_leaves_no_colour_behind() {
    gtk::test_synced(|| {
        let mut code = String::from("Intro\n\n```rust\n");
        for i in 0..20 {
            code.push_str(&format!("let v{i} = \"text {i}\"; // note\n"));
        }
        let f = opened(&format!("{code}```\n\n{}", long_doc(200_000)));
        near_tags(&f);
        near_post(&f);
        let cut = f.offset_of("let v3 ");
        assert!(!highlight(&f).is_empty());
        f.buf()
            .insert(&mut f.buf().iter_at_offset(cut as i32), "```\n");
        assert!(!f.imp().eng.borrow().queue.is_empty());
        settle_pads(&f);
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        settle_pads(&fresh);
        assert_eq!(highlight(&f), highlight(&fresh));
        assert_same(&f, &fresh, "cut");
    });
}

/// Edits, scrolls, caret moves, resizes and reopening while a document is
/// still being formatted: in the end it equals a fresh view of its text.
/// `LMTE_OPEN_SEEDS`: how many seeds. (Seed 13 has a table edited where
/// overlay items wait.)
#[test]
fn random_events_while_opening_end_as_a_fresh_view() {
    const PIECES: &[&str] = &[
        "x",
        "**b** ",
        "\n",
        "```\n",
        "| q ",
        "- [ ] t\n",
        "`",
        "\n\n",
        "> ",
        "```rust\nlet a = 1;\n```\n",
    ];
    let seeds: Vec<u64> = match std::env::var("LMTE_OPEN_SEEDS") {
        Ok(n) => (0..n.parse().expect("LMTE_OPEN_SEEDS")).collect(),
        Err(_) => vec![0, 1, 2, 13],
    };
    gtk::test_synced(move || {
        let text = long_doc(30_000);
        for seed in seeds {
            let mut rng = Rng::new(0x0BE4_0000 + seed);
            let f = opened(&text);
            let b = f.buf();
            let (mut w, mut h) = (800, 600);
            for _ in 0..25 {
                match rng.below(12) {
                    0..=3 => {
                        // A few dispatches.
                        for _ in 0..rng.below(6) {
                            glib::MainContext::default().iteration(false);
                        }
                    }
                    4 if rng.chance(1, 2) => near_tags(&f),
                    4 => {
                        // The role tags are done, overlays wait.
                        for _ in 0..200 {
                            if !f.imp().eng.borrow().has_diff_work() {
                                break;
                            }
                            f.imp().run_slices(Duration::from_millis(2));
                        }
                    }
                    5 | 6 => {
                        let adj = f.view.vadjustment().expect("vadjustment");
                        let at = rng.below(1000) as f64 / 1000.0;
                        adj.set_value((adj.upper() - adj.page_size()) * at);
                    }
                    7 | 8 => {
                        let len = b.char_count() as usize;
                        // Mostly where the near pass has been.
                        let max = if rng.chance(2, 3) { 1500 } else { len };
                        let at = rng.below(max.min(len)) as i32;
                        if rng.chance(1, 3) {
                            let to = (at + 1 + rng.below(60) as i32).min(b.char_count());
                            b.delete(&mut b.iter_at_offset(at), &mut b.iter_at_offset(to));
                        } else {
                            let p = PIECES[rng.below(PIECES.len())];
                            b.insert(&mut b.iter_at_offset(at), p);
                        }
                    }
                    9 => f.place(rng.below(b.char_count() as usize)),
                    10 => {
                        (w, h) = (500 + rng.below(500) as i32, 300 + rng.below(500) as i32);
                        f.allocate(w, h);
                    }
                    _ if rng.chance(1, 4) => f.view.set_text(&text),
                    _ => f.allocate(w, h),
                }
            }
            let settle = |f: &Fixture| {
                settle_pads(f);
                f.allocate(1000, 700);
                settle_pads(f);
            };
            settle(&f);
            let fresh = Fixture::sized(&f.text(), 1000, 700);
            fresh.place(f.imp().caret());
            settle(&fresh);
            let ctx = format!("seed {seed}");
            assert_same(&f, &fresh, &ctx);
            assert_eq!(pads(&f), pads(&fresh), "{ctx}: pads");
            assert_eq!(coloured(&f), coloured(&fresh), "{ctx}: colours");
        }
    });
}

/// The highlight on the first screen (blocks are coloured when they come
/// near the screen).
fn coloured(f: &Fixture) -> Vec<(CharRange, String, i32, bool)> {
    f.view.vadjustment().expect("vadjustment").set_value(0.0);
    f.wait_idle();
    let end = f.imp().visible_range().end;
    let mut v = highlight(f);
    v.retain(|(r, ..)| r.end <= end);
    v
}
