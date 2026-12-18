//! Main-thread cost of the document bookkeeping, without GTK: one keystroke's
//! mapping and one caret move's reveal diff, on the 1 MB agent fixture cut
//! or repeated to 100 KB, 1 MB and 2 MB. Ignored by default; run in release:
//!
//!   cargo test --release --offline -p lmte-view core_bench -- --ignored --nocapture --test-threads=1
//!
//! `LMTE_CORE_SIZES` (KB, comma-separated) and `LMTE_CORE_KEYS` change the
//! sizes and the keystroke count.

use crate::engine::Engine;
use lmte_model::edit::Edit;
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn fixture(bytes: usize) -> String {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../spikes/fixtures/large-1mb.md"
    );
    let base = std::fs::read_to_string(p).expect("fixture");
    let mut s = String::new();
    while s.len() < bytes {
        s.push_str(&base);
        if !s.ends_with("\n\n") {
            s.push_str("\n\n");
        }
    }
    // Cut at a blank line at or after `bytes`.
    if let Some(i) = s[bytes.min(s.len())..].find("\n\n") {
        s.truncate(bytes + i + 2);
    }
    s
}

/// Character offset of the end of the first plain paragraph line after the
/// middle of `text` (where the app's typing benchmark types).
fn middle_place(text: &str) -> usize {
    let mut off = 0usize;
    let total = text.chars().count();
    for l in text.split_inclusive('\n') {
        let body = l.trim_end_matches(['\n', '\r']);
        let t = body.trim_start();
        if off >= total / 2
            && t.len() > 20
            && !t.starts_with(['#', '-', '*', '+', '|', '`', '>', '~', '['])
            && !t.chars().next().is_some_and(|c| c.is_ascii_digit())
            && !body.starts_with("    ")
        {
            return off + body.chars().count();
        }
        off += l.chars().count();
    }
    total / 2
}

fn engine_for(text: &str) -> Engine {
    // What the parse worker hands over.
    let doc = lmte_md::parse(text, &lmte_md::ParseOptions::default()).expect("parse");
    let (extras, keys) = crate::layout::to_extras(crate::layout::compute(text, &doc));
    let doc = lmte_model::BlockDoc::with_extras(doc, extras);
    let mut eng = Engine::default();
    eng.take_result(doc, 0, HashMap::new(), keys);
    let patches = match eng.doc.as_ref() {
        Some(d) => eng.model.diff_blocks(d, &eng.doc_dirty),
        None => Vec::new(),
    };
    for p in &patches {
        eng.model.record(&p.remove, &p.add);
    }
    eng
}

fn pct(v: &mut [Duration], q: f64) -> Duration {
    v.sort();
    let rank = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len());
    v[rank - 1]
}

fn line(name: &str, v: &mut [Duration]) -> String {
    if v.is_empty() {
        return format!("{name}: none");
    }
    let p50 = pct(v, 0.5);
    let p95 = pct(v, 0.95);
    let max = *v.iter().max().expect("non-empty");
    format!(
        "{name}: p50 {:.1} us, p95 {:.1} us, max {:.1} us (n={})",
        p50.as_secs_f64() * 1e6,
        p95.as_secs_f64() * 1e6,
        max.as_secs_f64() * 1e6,
        v.len()
    )
}

/// The reveal update of a caret move (what `update_reveal` does), returning
/// the time of the diff part and of the whole update, when anything changed.
fn caret_move(eng: &mut Engine, caret: usize) -> (Option<Duration>, Duration) {
    let t0 = Instant::now();
    eng.ensure_current();
    let Some(doc) = eng.doc.as_ref() else {
        return (None, t0.elapsed());
    };
    let mut active: Vec<_> = doc.groups_at(caret);
    active.sort_unstable();
    let Some(changed) = eng.set_reveal(active) else {
        return (None, t0.elapsed());
    };
    eng.invalidate_items();
    let t1 = Instant::now();
    let patches: Vec<_> = {
        let doc = eng.doc.as_ref().expect("doc");
        eng.reveal_regions(&changed)
            .iter()
            .flat_map(|r| eng.model.diff_blocks_in(doc, &eng.doc_dirty, r))
            .collect()
    };
    let diff = t1.elapsed();
    for p in &patches {
        eng.model.record(&p.remove, &p.add);
    }
    (Some(diff), t0.elapsed())
}

#[test]
#[ignore = "timing; run with --release"]
fn core_bench() {
    let sizes: Vec<usize> = std::env::var("LMTE_CORE_SIZES")
        .ok()
        .map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![100, 1024, 2048]);
    let keys: usize = std::env::var("LMTE_CORE_KEYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    // `LMTE_CORE_FILE`: that file instead, typed at `LMTE_CORE_AT` (a
    // fraction of the text, 0.5 by default; the end of the line there).
    let file = std::env::var("LMTE_CORE_FILE").ok();
    let at: f64 = std::env::var("LMTE_CORE_AT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.5);
    let sizes = if file.is_some() { vec![0] } else { sizes };
    for kb in sizes {
        let text = match &file {
            Some(p) => std::fs::read_to_string(p).expect("LMTE_CORE_FILE"),
            None => fixture(kb * 1024),
        };
        let chars = text.chars().count();
        let mut eng = engine_for(&text);
        println!("bench model shape: {:?}", eng.model.shape());
        let p0 = match &file {
            Some(_) => super::frame_bench::place_at(&text, at),
            None => middle_place(&text),
        };
        let (spans, blocks) = eng
            .doc
            .as_ref()
            .map_or((0, 0), |d| (d.span_count(), d.blocks().count()));
        // Typing: each keystroke is one insertion, mapped by the next fixup.
        let (mut edit, mut map, mut both) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..keys {
            let t0 = Instant::now();
            eng.on_edit(Edit::insert(p0 + i, 1));
            let t1 = Instant::now();
            eng.ensure_current();
            let t2 = Instant::now();
            edit.push(t1 - t0);
            map.push(t2 - t1);
            both.push(t2 - t0);
        }
        // Caret moves through the text after the typing place.
        let (mut diffs, mut updates) = (Vec::new(), Vec::new());
        let from = p0.saturating_sub(2000);
        for c in (from..(from + 6000).min(chars)).step_by(3) {
            let (d, all) = caret_move(&mut eng, c);
            if let Some(d) = d {
                diffs.push(d);
                updates.push(all);
            }
        }
        // The parse result after the typing, as the pipeline takes it: the
        // result itself, then its diff (whole, or chunk by chunk when the
        // changed blocks are large), each call timed.
        let typed: String = {
            let b = text.char_indices().nth(p0).map_or(text.len(), |(i, _)| i);
            let mut t = String::with_capacity(text.len() + keys);
            t.push_str(&text[..b]);
            t.extend(std::iter::repeat_n('x', keys));
            t.push_str(&text[b..]);
            t
        };
        let doc = lmte_md::parse(&typed, &lmte_md::ParseOptions::default()).expect("parse");
        let (extras, lkeys) = crate::layout::to_extras(crate::layout::compute(&typed, &doc));
        let doc = lmte_model::BlockDoc::with_extras(doc, extras);
        let seq = eng.log.seq();
        let t = Instant::now();
        let changed = eng.take_result(doc, seq, HashMap::new(), lkeys);
        let take = t.elapsed();
        let len = eng.doc.as_ref().map_or(0, |d| d.char_len());
        let mut diffs = Vec::new();
        if changed > eng.small_change() {
            eng.queue_all(len, p0.saturating_sub(2000)..(p0 + 2000).min(len));
            while let Some(r) = eng.queue.pop_front() {
                let t = Instant::now();
                let patches =
                    eng.model
                        .diff_blocks_in(eng.doc.as_ref().expect("doc"), &eng.doc_dirty, &r);
                diffs.push(t.elapsed());
                for p in &patches {
                    eng.model.record(&p.remove, &p.add);
                }
            }
        } else {
            let t = Instant::now();
            let patches = eng
                .model
                .diff_blocks(eng.doc.as_ref().expect("doc"), &eng.doc_dirty);
            diffs.push(t.elapsed());
            for p in &patches {
                eng.model.record(&p.remove, &p.add);
            }
        }
        println!(
            "CORE parse result: changed {changed} chars, take_result {:.1} us, {}",
            take.as_secs_f64() * 1e6,
            line("diff call", &mut diffs)
        );
        println!(
            "CORE {kb} KB ({chars} chars, {spans} spans, {blocks} blocks):\n  {}\n  {}\n  {}\n  {}\n  {}",
            line("keystroke on_edit", &mut edit),
            line("keystroke ensure_current", &mut map),
            line("keystroke mapping total", &mut both),
            line("caret move diff_in(reveal)", &mut diffs),
            line("caret move reveal update", &mut updates),
        );
    }
}

/// The real view on the 1 MB fixture at the app's default size: per
/// keystroke, the longest main-loop dispatch and the phases (release:
/// `cargo test --release -p lmte-view perf_keystrokes -- --ignored --nocapture`).
#[test]
#[ignore = "timing; run with --release"]
fn perf_keystrokes_on_the_fixture() {
    use super::{Fixture, spin_now};
    use gtk::prelude::*;
    use gtk4 as gtk;
    gtk::test_synced(|| {
        let text = fixture(1024 * 1024);
        let f = Fixture::sized(&text, 960, 580);
        f.wait_idle();
        let b = f.buf();
        let at = middle_place(&text);
        f.place(at);
        f.wait_idle();
        crate::prof::reset();
        let keys: usize = std::env::var("LMTE_CORE_KEYS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(200);
        let mut worst = Vec::new();
        let c = gtk::glib::MainContext::default();
        for i in 0..keys {
            b.insert_interactive_at_cursor(if i % 7 == 6 { " " } else { "x" }, true);
            // The fixup and whatever else is due, each dispatch timed.
            let mut w = Duration::ZERO;
            let end = Instant::now() + Duration::from_millis(33);
            while Instant::now() < end {
                let t = Instant::now();
                if !c.iteration(false) {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                w = w.max(t.elapsed());
            }
            worst.push(w);
        }
        spin_now();
        println!(
            "model shape (roles, chunks, intervals, segs, dead): {:?}",
            f.imp().eng.borrow().model.shape()
        );
        {
            // The same model on its own: edits only, nothing in between.
            let mut m = f.imp().eng.borrow().model.clone();
            let caret = f.imp().caret();
            let mut v = Vec::new();
            for i in 0..200 {
                let t = Instant::now();
                m.on_edit(&Edit::insert(caret + i, 1));
                v.push(t.elapsed());
            }
            println!("{}", line("cloned model on_edit", &mut v));
        }
        println!("{}", crate::prof::report());
        println!("{}", line("worst dispatch per keystroke", &mut worst));
        f.assert_model_matches("after typing");
    });
}

/// The worker's conversion keeps every real block: the line-layout items
/// lie inside the parser's blocks too, so no block loses its hash to an
/// unhashed storage block (which would make the applied-tag model compare it
/// span by span after every parse).
#[test]
fn layout_items_keep_the_block_contract() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spikes/fixtures");
    let mut texts = vec![super::sample_doc()];
    for name in ["agent-plan.md", "reporting-plan.md", "crlf.md"] {
        texts.push(std::fs::read_to_string(format!("{dir}/{name}")).expect("fixture"));
    }
    texts.push(fixture(200 * 1024));
    for text in texts {
        let doc = lmte_md::parse(&text, &lmte_md::ParseOptions::default()).expect("parse");
        let blocks = doc.blocks.len();
        let (extras, keys) = crate::layout::to_extras(crate::layout::compute(&text, &doc));
        assert!(extras.iter().all(|(_, t)| (*t as usize) < keys.len()));
        let n = extras.len();
        let bd = lmte_model::BlockDoc::with_extras(doc, extras);
        assert_eq!(
            bd.storage_block_count(),
            blocks,
            "a layout item left its block"
        );
        assert_eq!(bd.blocks().count(), blocks);
        assert_eq!(bd.extra_count(), n);
    }
}

/// The parse worker's phases on the 1 MB fixture: parse, link
/// classification, line layout, block-relative conversion (best of 10).
///
///   cargo test --release --offline -p lmte-view worker_phases -- --ignored --nocapture
#[test]
#[ignore = "timing; run with --release"]
fn worker_phases() {
    let text = fixture(1024 * 1024);
    let mut best = [Duration::MAX; 5];
    for _ in 0..10 {
        let t0 = Instant::now();
        let doc = lmte_md::parse(&text, &lmte_md::ParseOptions::default()).expect("parse");
        let t1 = Instant::now();
        let targets = crate::worker::classify_all(&doc, None);
        let t2 = Instant::now();
        let items = crate::layout::compute(&text, &doc);
        let t3 = Instant::now();
        let (extras, _keys) = crate::layout::to_extras(items);
        let t4 = Instant::now();
        let bd = lmte_model::BlockDoc::with_extras(doc, extras);
        let t5 = Instant::now();
        std::hint::black_box((&targets, &bd));
        for (b, d) in best
            .iter_mut()
            .zip([t1 - t0, t2 - t1, t3 - t2, t4 - t3, t5 - t4])
        {
            *b = (*b).min(d);
        }
    }
    println!(
        "worker phases, best of 10, {} bytes: parse {:?}, classify {:?}, layout {:?}, to_extras {:?}, blockdoc {:?}",
        text.len(),
        best[0],
        best[1],
        best[2],
        best[3],
        best[4]
    );
}

/// What `MarkdownView::new` costs once GTK is up (the app builds its
/// window first): each phase of the first view's construction, then of a
/// second one. Release: `cargo test --release -p lmte-view perf_view_new --
/// --ignored --nocapture`.
#[test]
#[ignore = "timing; run with --release"]
fn perf_view_new() {
    use gtk::prelude::*;
    use gtk4 as gtk;
    gtk::test_synced(|| {
        // GTK warmed as the app has it by the time the tab's view is made:
        // a window with a text view, styled and measured.
        let win = gtk::Window::new();
        let tv = gtk::TextView::new();
        win.set_child(Some(&tv));
        let _ = tv.measure(gtk::Orientation::Horizontal, -1);
        for round in ["first", "second"] {
            crate::prof::reset();
            let t = Instant::now();
            let v = crate::MarkdownView::new();
            let d = t.elapsed();
            println!("{round} MarkdownView::new: {d:?}");
            for l in crate::prof::report().lines().filter(|l| l.contains("new:")) {
                println!("  {}", l.trim());
            }
            let w2 = gtk::Window::new();
            w2.set_child(Some(&v));
            let t = Instant::now();
            v.set_text("# Title\n\nSome **bold** text.\n");
            let _ = v.measure(gtk::Orientation::Vertical, 800);
            println!("  then set_text + measure: {:?}", t.elapsed());
            w2.destroy();
        }
        win.destroy();
    });
}
