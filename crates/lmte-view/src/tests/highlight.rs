//! Incremental highlighting of large code blocks ([`crate::hl_inc`]).
//!
//! The `probe_*` tests check, on a bare `sourceview5::Buffer`, what the
//! incremental path assumes of GtkSourceView: a version of it that behaves
//! differently fails here, not in the colours.

use super::reparse::highlight;
use super::{Fixture, Rng, cpu_time, spin_now, tag_ranges};
use crate::hl_inc::{TEST_CHUNK, TEST_LARGE};
use crate::tags::TagKind;
use gtk::glib;
use gtk4 as gtk;
use sourceview5::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(crate) fn python(chars: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < chars {
        s.push_str(&format!(
            "def step_{i}(value, other=None):\n    \"\"\"Return the sum of item {i}.\"\"\"\n    # a comment about {i}\n    total = value + {i} * 2.5\n    if other is not None and total > 10:\n        return [str(x) for x in range(total)]\n    return 'text %d' % total\n\n"
        ));
        i += 1;
    }
    s
}

struct Probe {
    b: sourceview5::Buffer,
    seen: Rc<RefCell<Vec<(i32, i32)>>>,
}

impl Probe {
    fn new(lang: &str) -> Self {
        let l = sourceview5::LanguageManager::default()
            .language(lang)
            .expect("language");
        let b = crate::highlight::scratch_buffer(&l, false);
        let seen: Rc<RefCell<Vec<(i32, i32)>>> = Rc::default();
        let s = seen.clone();
        b.connect_local("highlight-updated", false, move |v| {
            let a = v[1].get::<gtk::TextIter>().expect("start").offset();
            let z = v[2].get::<gtk::TextIter>().expect("end").offset();
            s.borrow_mut().push((a, z));
            None
        });
        Probe { b, seen }
    }
    fn append(&self, t: &str) {
        self.b.insert(&mut self.b.end_iter(), t);
    }
    fn ensure(&self, a: i32, z: i32) {
        self.b
            .ensure_highlight(&self.b.iter_at_offset(a), &self.b.iter_at_offset(z));
    }
    fn take(&self) -> Vec<(i32, i32)> {
        self.seen.borrow_mut().drain(..).collect()
    }
    /// Every change of style. GtkSourceView also marks code, strings and
    /// comments with tags that have no style; those can differ on a line end.
    fn dump(&self) -> Vec<(i32, String)> {
        let mut out: Vec<(i32, String)> = Vec::new();
        let mut it = self.b.start_iter();
        loop {
            let mut names: Vec<String> = it
                .tags()
                .iter()
                .filter(|t| t.is_foreground_set() || t.is_weight_set() || t.is_style_set())
                .map(|t| {
                    format!(
                        "{:?}/{}",
                        t.foreground_rgba().map(|c| c.to_str()),
                        t.weight()
                    )
                })
                .collect();
            names.sort();
            let n = names.join("+");
            if out.last().is_none_or(|(_, p)| *p != n) {
                out.push((it.offset(), n));
            }
            if !it.forward_to_tag_toggle(None::<&gtk::TextTag>) {
                break;
            }
        }
        out
    }
}

/// `ensure_highlight` analyses up to the end asked for (not the rest), and
/// `highlight-updated` fires exactly when text was analysed.
#[test]
fn probe_the_signal_fires_only_for_analysed_text() {
    gtk::test_synced(|| {
        let p = Probe::new("python3");
        let text = python(20_000);
        p.append(&text);
        p.ensure(0, 2_000);
        let s = p.take();
        eprintln!("first 2000: {s:?}");
        assert!(!s.is_empty());
        let reached = s.iter().map(|x| x.1).max().unwrap_or(0);
        assert!((2_000..8_000).contains(&reached), "analysed to {reached}");
        // Again: valid, silent.
        p.ensure(0, 2_000);
        assert_eq!(p.take(), []);
        let end = p.b.char_count();
        p.ensure(2_000, end);
        assert!(!p.take().is_empty());
        p.ensure(0, end);
        assert_eq!(p.take(), []);
        // One changed line: only near it is analysed; the rest stays valid.
        let at = p.b.iter_at_line(200).expect("line").offset();
        p.b.insert(&mut p.b.iter_at_offset(at + 6), "x");
        let line_end = p.b.iter_at_line(201).expect("line").offset();
        p.ensure(at, line_end);
        let s = p.take();
        eprintln!("one line {at}..{line_end}: {s:?}");
        assert!(!s.is_empty());
        p.ensure(line_end, end + 1);
        let s = p.take();
        eprintln!("rest: {s:?}");
        assert_eq!(s, [], "a harmless edit left text to analyse");
        // An opened string: the probe of the text after it is analysed.
        p.b.insert(&mut p.b.iter_at_offset(at), "\"\"\"");
        let line_end = p.b.iter_at_line(201).expect("line").offset();
        p.ensure(at, line_end);
        p.take();
        let next = p.b.iter_at_line(202).expect("line").offset();
        p.ensure(line_end, next);
        let s = p.take();
        eprintln!("after the open string: {s:?}");
        assert!(!s.is_empty(), "the changed state was not reported");
    });
}

/// With everything analysed after each append, GtkSourceView's own idle
/// sources find nothing to do, and undo stores nothing.
#[test]
fn probe_nothing_is_left_for_the_idle_worker() {
    gtk::test_synced(|| {
        for lang in ["python3", "rust", "c", "html"] {
            let p = Probe::new(lang);
            let text = python(12_000);
            let c = glib::MainContext::default();
            while c.iteration(false) {}
            for (n, line) in text.split_inclusive('\n').enumerate() {
                let from = p.b.char_count();
                p.append(line);
                if n % 7 == 0 {
                    p.ensure(from, p.b.char_count());
                    p.take();
                    let t = Instant::now();
                    let worst = Cell::new(Duration::ZERO);
                    for _ in 0..50 {
                        let t = Instant::now();
                        if !c.iteration(false) {
                            break;
                        }
                        worst.set(worst.get().max(t.elapsed()));
                    }
                    let s = p.take();
                    assert!(
                        s.iter().all(|(a, z)| z <= a),
                        "{lang}: the idle worker analysed {s:?} ({:?}, worst {:?})",
                        t.elapsed(),
                        worst.get()
                    );
                }
            }
            assert!(!p.b.can_undo(), "undo is stored");
        }
    });
}

/// Text appended line group by line group, and edited in place, has the tags
/// of text set at once.
#[test]
fn probe_appending_equals_setting_at_once() {
    gtk::test_synced(|| {
        let text = python(12_000);
        for lang in ["python3", "rust", "c", "html"] {
            let p = Probe::new(lang);
            let lines: Vec<&str> = text.split_inclusive('\n').collect();
            for g in lines.chunks(11) {
                let from = p.b.char_count();
                p.append(&g.concat());
                p.ensure(from, p.b.char_count());
            }
            let q = Probe::new(lang);
            q.append(&text);
            q.ensure(0, q.b.char_count());
            let (a, b) = (p.dump(), q.dump());
            if let Some(i) = (0..a.len().max(b.len())).find(|&i| a.get(i) != b.get(i)) {
                panic!("{lang}: {:?}\n  against {:?}", a.get(i), b.get(i));
            }
        }
    });
}

/// What the calls cost on a 190 KB block (printed).
#[test]
#[ignore = "timing"]
fn probe_costs() {
    gtk::test_synced(|| {
        let text = python(190_000);
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        for group in [1usize, 10, 40, 160, 100_000] {
            let p = Probe::new("python3");
            let (mut ins, mut ens) = (Vec::new(), Vec::new());
            for g in lines.chunks(group.min(lines.len())) {
                let from = p.b.char_count();
                let t = g.concat();
                let a = cpu_time();
                p.append(&t);
                let z = cpu_time();
                p.ensure(from, p.b.char_count());
                ins.push(z - a);
                ens.push(cpu_time() - z);
            }
            let k = ens.len();
            eprintln!(
                "group {group}: insert total {:?} max {:?}; ensure total {:?} first tenth {:?} last tenth {:?} max {:?}",
                ins.iter().sum::<Duration>(),
                ins.iter().max().unwrap(),
                ens.iter().sum::<Duration>(),
                ens[..k / 10].iter().sum::<Duration>(),
                ens[k - k / 10..].iter().sum::<Duration>(),
                ens.iter().max().unwrap()
            );
            if group == 40 {
                for line in [10, 2000, 4000] {
                    let at = p.b.iter_at_line(line).map_or(0, |i| i.offset());
                    p.take();
                    let t = cpu_time();
                    p.b.insert(&mut p.b.iter_at_offset(at + 4), "x");
                    let t1 = cpu_time() - t;
                    let e = p.b.iter_at_line(line + 1).map_or(0, |i| i.offset());
                    p.ensure(at, e);
                    let t2 = cpu_time() - t;
                    p.ensure(e, p.b.char_count());
                    eprintln!(
                        "  edit at line {line}: insert {t1:?} +line {t2:?} +rest {:?} {:?}",
                        cpu_time() - t,
                        p.take()
                    );
                }
                for frac in [0.9, 0.5, 0.02] {
                    let from = (f64::from(p.b.char_count()) * frac) as i32;
                    let from = p.b.iter_at_offset(from).line();
                    let mut s = p.b.iter_at_line(from).expect("line");
                    let n = p.b.char_count() - s.offset();
                    let t = cpu_time();
                    p.b.delete(&mut s, &mut p.b.end_iter());
                    let d = cpu_time() - t;
                    let t = cpu_time();
                    p.ensure(0, p.b.char_count());
                    eprintln!(
                        "  truncate {n} chars: {d:?}, ensure after {:?}",
                        cpu_time() - t
                    );
                }
                let t = cpu_time();
                drop(p);
                eprintln!("  drop {:?}", cpu_time() - t);
            }
        }
    });
}

/// Small documents take the path of large blocks, in many steps.
struct Steps;

impl Steps {
    fn new(large: usize, chunk: usize) -> Self {
        TEST_LARGE.store(large, Ordering::Relaxed);
        TEST_CHUNK.store(chunk, Ordering::Relaxed);
        Steps
    }
}

impl Drop for Steps {
    fn drop(&mut self) {
        TEST_LARGE.store(0, Ordering::Relaxed);
        TEST_CHUNK.store(0, Ordering::Relaxed);
    }
}

/// The colours are those a new view gives the text in one go, and the
/// scratch holds the text of the block it was last used for.
fn assert_as_at_once(f: &Fixture, ctx: &str) {
    let large = TEST_LARGE.swap(usize::MAX, Ordering::Relaxed);
    let fresh = Fixture::new("");
    fresh.view.set_appearance(&f.imp().appearance.borrow());
    fresh.view.set_text(&f.text());
    fresh.wait_idle();
    TEST_LARGE.store(large, Ordering::Relaxed);
    let (got, want) = (highlight(f), highlight(&fresh));
    if got != want {
        let i = (0..got.len().max(want.len()))
            .find(|&i| got.get(i) != want.get(i))
            .unwrap_or(0);
        let at = got
            .get(i)
            .map_or(usize::MAX, |x| x.0.start)
            .min(want.get(i).map_or(usize::MAX, |x| x.0.start));
        let near: String = f
            .text()
            .chars()
            .skip(at.saturating_sub(120))
            .take(240)
            .collect();
        panic!(
            "{ctx}: {:?}\n  at once: {:?}\n near {near:?}\n blocks {:?}\n built {:?}",
            got.get(i),
            want.get(i),
            f.imp().eng.borrow().hl_blocks,
            f.imp().eng.borrow().hl_built
        );
    }
    let eng = f.imp().eng.borrow();
    // (A built part whose block became small or went away is out of use.)
    if let Some(b) = &eng.hl_built
        && eng
            .hl_blocks
            .iter()
            .any(|h| h.range == (b.start..b.end) && h.large.as_ref().is_some_and(|l| l.done))
    {
        assert!(b.whole(), "{ctx}: {b:?}");
        let text: String = f.text().chars().skip(b.start).take(b.len).collect();
        let sc = f.imp().scratch.borrow();
        assert_eq!(sc.large.as_ref().expect("scratch").text(), text, "{ctx}");
    }
}

fn code(lang: &str, chars: usize) -> String {
    let unit = match lang {
        "python" => return python(chars),
        "rust" => {
            "/// Adds.\nfn add(a: u32, b: &str) -> u32 {\n    /* a\n       comment */\n    let s = \"text\"; // note\n    a + 1\n}\n\n"
        }
        "c" => {
            "#include <stdio.h>\n/* a comment\n   of two lines */\nint main(void)\n{\n    char *s = \"text %d\"; // note\n    return 1 + 0x2f;\n}\n\n"
        }
        _ => {
            "<!-- a note -->\n<div class=\"a b\">\n  <script>\n    var x = 'text'; // note\n  </script>\n  <b>Text &amp; more</b>\n</div>\n\n"
        }
    };
    unit.repeat(chars / unit.len() + 1)
}

fn insert(f: &Fixture, at: usize, text: &str) {
    let b = f.buf();
    b.begin_user_action();
    b.insert(&mut b.iter_at_offset(at as i32), text);
    b.end_user_action();
}

fn delete(f: &Fixture, a: usize, z: usize) {
    let b = f.buf();
    b.begin_user_action();
    b.delete(
        &mut b.iter_at_offset(a as i32),
        &mut b.iter_at_offset(z as i32),
    );
    b.end_user_action();
}

/// Lines beyond one GtkSourceView analysed at a time on its own since the
/// last call: its idle work runs before LMTE's, for up to 10 ms at a time
/// when it finds text to analyse. (It can look at the last line again.)
fn unasked() -> usize {
    crate::hl_inc::UNASKED.with(|c| c.replace(0))
}

/// One random change of the kinds that move, cut, join or recolour code.
fn change(f: &Fixture, rng: &mut Rng) -> String {
    let text: Vec<char> = f.text().chars().collect();
    let n = text.len();
    let at = rng.below(n + 1);
    let line = |at: usize| {
        text[..at]
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |i| i + 1)
    };
    let fences: Vec<usize> = (0..n.saturating_sub(3))
        .filter(|&i| line(i) == i && text[i..i + 3] == ['`'; 3])
        .collect();
    match rng.below(17) {
        0..=2 => {
            insert(f, at, ["x", "1", " ", "\n", "(", "\r\n"][rng.below(6)]);
            format!("type at {at}")
        }
        3 => {
            let q = ["\"\"\"", "'", "\"", "/*", "*/", "<!--", "-->", "\\", "#"][rng.below(9)];
            insert(f, at, q);
            format!("{q} at {at}")
        }
        4 => {
            let z = (at + rng.below(300)).min(n);
            delete(f, at, z);
            format!("delete {at}..{z}")
        }
        5 => {
            let z = (at + 1 + rng.below(3)).min(n);
            delete(f, at, z);
            format!("delete {at}..{z}")
        }
        6 => {
            let t = code(
                ["python", "rust", "c", "html"][rng.below(4)],
                100 + rng.below(1500),
            );
            insert(f, line(at), &t);
            format!("paste {} at {}", t.len(), line(at))
        }
        7..=9 => {
            f.buf().undo();
            "undo".into()
        }
        10 => {
            f.buf().redo();
            "redo".into()
        }
        11 => {
            // Replace All.
            let b = f.buf();
            b.begin_user_action();
            for i in (0..n).rev().filter(|&i| text[i] == 'e').step_by(3) {
                b.delete(
                    &mut b.iter_at_offset(i as i32),
                    &mut b.iter_at_offset(i as i32 + 1),
                );
                b.insert(&mut b.iter_at_offset(i as i32), "ae");
            }
            b.end_user_action();
            "replace all".into()
        }
        12 => {
            insert(
                f,
                line(at),
                ["```\n", "```python\n", "```\n\ntext\n\n```c\n"][rng.below(3)],
            );
            format!("fence at {}", line(at))
        }
        13 if !fences.is_empty() => {
            let i = fences[rng.below(fences.len())];
            delete(f, i, i + 1 + rng.below(3));
            format!("cut the fence at {i}")
        }
        14 | 15 if !fences.is_empty() => {
            // The info string: another language, none, an unknown one.
            let i = fences[rng.below(fences.len())] + 3;
            let e = text[i..]
                .iter()
                .position(|c| *c == '\n')
                .map_or(n, |k| i + k);
            let new = ["python", "rust", "c", "html", "", "nolang"][rng.below(6)];
            let b = f.buf();
            b.begin_user_action();
            b.delete(
                &mut b.iter_at_offset(i as i32),
                &mut b.iter_at_offset(e as i32),
            );
            b.insert(&mut b.iter_at_offset(i as i32), new);
            b.end_user_action();
            format!("language {new:?} at {i}")
        }
        _ => {
            let mut a = f.imp().appearance.borrow().clone();
            a.dark = !a.dark;
            f.view.set_appearance(&a);
            "theme".into()
        }
    }
}

/// Whatever is done to a document with large code blocks, also while they
/// are being highlighted, the colours end up those a new view gives the text
/// in one go. `LMTE_HL_SEEDS`: how many documents (8), from number
/// `LMTE_HL_FIRST` (1) on.
#[test]
fn large_blocks_always_get_the_colours_of_a_fresh_view() {
    let seeds: u64 = std::env::var("LMTE_HL_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let first: u64 = std::env::var("LMTE_HL_FIRST")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    gtk::test_synced(move || {
        for seed in first..first + seeds {
            let mut rng = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let _steps = Steps::new(400, 150 + rng.below(1200));
            let mut text = String::from("# Notes\n\n");
            for _ in 0..1 + rng.below(3) {
                let lang = ["python", "rust", "c", "html"][rng.below(4)];
                let chars = 300 + rng.below(4_000);
                text.push_str(&format!("```{lang}\n{}```\n\nText.\n\n", code(lang, chars)));
            }
            let f = Fixture::new(&text);
            if rng.chance(1, 2) {
                f.wait_idle();
                assert_as_at_once(&f, &format!("seed {seed}, opened"));
            }
            let mut log = Vec::new();
            for round in 0..10 {
                for _ in 0..1 + rng.below(4) {
                    log.push(change(&f, &mut rng));
                    // Leave the work wherever it is after some dispatches.
                    match rng.below(3) {
                        0 => {}
                        1 => {
                            for _ in 0..rng.below(40) {
                                glib::MainContext::default().iteration(false);
                            }
                        }
                        _ => super::spin_for(Duration::from_millis(rng.below(130) as u64)),
                    }
                }
                f.wait_idle();
                assert_as_at_once(&f, &format!("seed {seed}, round {round}, {log:?}"));
                assert_eq!(unasked(), 0, "seed {seed}, round {round}, {log:?}");
            }
        }
    });
}

/// The same with the shipped sizes, on a few larger blocks.
#[test]
fn shipped_sizes_give_the_colours_of_a_fresh_view() {
    gtk::test_synced(|| {
        for (lang, open) in [("python", "\"\"\""), ("c", "/*")] {
            let f = Fixture::new(&format!("```{lang}\n{}```\n", code(lang, 28_000)));
            f.wait_idle();
            assert_as_at_once(&f, "opened");
            let at = f.offset_of("\n\n") + 1;
            insert(&f, at, open);
            f.wait_idle();
            assert_as_at_once(&f, "opened a comment or string near the top");
            // Closed while the rest is still being built.
            delete(&f, at, at + open.len());
            super::spin_for(Duration::from_millis(80));
            insert(&f, at, open);
            super::spin_for(Duration::from_millis(80));
            insert(&f, at + open.len(), &format!("a{open}\n"));
            f.wait_idle();
            assert_as_at_once(&f, "closed it again");
        }
    });
}

/// A paste of many lines is not analysed in one step.
#[test]
fn a_paste_goes_in_in_steps() {
    gtk::test_synced(|| {
        let f = Fixture::new(&format!("```python\n{}```\n", python(20_000)));
        f.wait_idle();
        crate::prof::reset();
        insert(&f, f.offset_of("def step_9("), &python(7_000));
        f.wait_idle();
        assert_eq!(
            crate::prof::calls("hl: ensure") - crate::prof::calls("hl: trim"),
            crate::prof::calls("hl: append"),
            "the paste was spliced"
        );
        assert_as_at_once(&f, "pasted");
    });
}

/// Deleting whole lines leaves no new text, only a new state for the text
/// after them: here a comment loses its opening line, or its closing one.
#[test]
fn deleted_lines_recolour_what_follows() {
    gtk::test_synced(|| {
        let _steps = Steps::new(400, 600);
        let body = format!("/*\nint a;\n*/\n{}", code("c", 3_000));
        for (cut, len) in [("/*\nint a", 3), ("*/\n#inc", 3)] {
            let f = Fixture::new(&format!("```c\n{body}```\n"));
            f.wait_idle();
            unasked();
            let at = f.offset_of(cut);
            delete(&f, at, at + len);
            f.wait_idle();
            assert_as_at_once(&f, cut);
            assert_eq!(unasked(), 0, "{cut}");
            f.buf().undo();
            f.wait_idle();
            assert_as_at_once(&f, "undone");
        }
    });
}

/// A character deleted at the end of a token and put back by undo before
/// the next parse had no colour: the block's text was the one highlighted
/// before, so its colours counted as current.
#[test]
fn undo_before_the_parse_gives_the_character_its_colour_back() {
    gtk::test_synced(|| {
        for n in [1, 1_000] {
            let c = "int a; // note\n".repeat(n);
            let f = Fixture::new(&format!("```c\n{c}```\n"));
            f.wait_idle();
            let before = highlight(&f);
            let at = f.offset_of("note") + 3;
            delete(&f, at, at + 1);
            f.buf().undo();
            f.wait_idle();
            assert_eq!(highlight(&f), before);
        }
    });
}

/// Text put back between two blocks joined by a deletion took the colour on
/// both sides of the cut and kept it: it lies in no block.
#[test]
fn undoing_a_cut_across_two_blocks_colours_no_text() {
    gtk::test_synced(|| {
        for n in [1, 1_000] {
            let c = "/* one\n   two */\n".repeat(n);
            let f = Fixture::new(&format!("```c\n{c}```\n\nText.\n\n```c\n{c}```\n"));
            f.wait_idle();
            let at = f.offset_of("Text.");
            delete(&f, at - 13, at + 16);
            // Before the next parse.
            f.buf().undo();
            f.wait_idle();
            let hl = highlight(&f);
            assert!(!hl.is_empty());
            let text = at - 5..at + 11;
            for (r, ..) in &hl {
                assert!(
                    r.end <= text.start || r.start >= text.end,
                    "{r:?} is coloured, the text is {text:?}"
                );
            }
        }
    });
}

fn hl_chars(f: &Fixture) -> usize {
    f.imp()
        .with_tags(|t| t.all())
        .into_iter()
        .filter(|(k, _)| matches!(k, TagKind::Hl(_)))
        .flat_map(|(_, t)| tag_ranges(&f.buf(), &t))
        .map(|r| r.len())
        .sum()
}

/// Removing the info string left the colours of the old language.
#[test]
fn a_block_without_a_language_any_more_loses_its_colours() {
    gtk::test_synced(|| {
        for chars in [300, 9_000] {
            let f = Fixture::new(&format!("Text\n\n```python\n{}```\n", python(chars)));
            f.wait_idle();
            assert!(hl_chars(&f) > 0);
            let at = f.offset_of("python");
            delete(&f, at, at + 6);
            f.wait_idle();
            assert_eq!(hl_chars(&f), 0, "{chars} characters");
            // And its memory goes with them.
            assert!(f.imp().scratch.borrow().large.is_none());
        }
    });
}

/// A block that grew past `MAX_BLOCK` kept the colours it had, and the text
/// typed in it none.
#[test]
fn a_block_grown_past_the_limit_loses_its_colours() {
    gtk::test_synced(|| {
        let f = Fixture::new(&format!("```python\n{}```\n", python(9_000)));
        f.wait_idle();
        assert!(hl_chars(&f) > 0);
        insert(&f, 10, &python(crate::highlight::MAX_BLOCK));
        f.wait_idle();
        assert_eq!(hl_chars(&f), 0);
        f.buf().undo();
        f.wait_idle();
        assert_as_at_once(&f, "small enough again");
        assert!(hl_chars(&f) > 0);
    });
}

/// A keystroke in a highlighted large block reads its line, not the block;
/// a pass that finds nothing changed reads nothing.
#[test]
fn a_keystroke_in_a_large_block_reads_a_few_lines() {
    gtk::test_synced(|| {
        let f = Fixture::new(&format!("```python\n{}```\n", python(100_000)));
        f.wait_idle();
        let read = || std::mem::take(&mut f.imp().scratch.borrow_mut().chars_read);
        assert!(read() >= 100_000);
        f.imp().schedule_post();
        f.wait_idle();
        assert_eq!(read(), 0, "an unchanged pass read code");
        for frac in [0.1, 0.5, 0.9] {
            let at = super::frame_bench::place_at(&f.text(), frac);
            for _ in 0..3 {
                f.place(at);
                f.buf().insert_interactive_at_cursor("x", true);
                f.wait_idle();
            }
            let n = read();
            assert!((3..3_000).contains(&n), "{n} characters read at {frac}");
        }
        // An opened string changes everything after it: in many passes.
        crate::prof::reset();
        let at = f.offset_of("def step_3(");
        insert(&f, at, "\"\"\"");
        spin_now();
        f.wait_idle();
        assert!(read() > 90_000);
        assert!(crate::prof::calls("hl: trim") >= 1);
        assert_eq!(crate::prof::calls("hl: cut"), 0, "cut 90 KB in one step");
        assert!(crate::prof::calls("run_post") > 5);
        let first = highlight(&f);
        let whole = Fixture::new(&f.text());
        whole.wait_idle();
        assert_eq!(first, highlight(&whole));
        assert_eq!(unasked(), 0, "text was left to GtkSourceView's idle work");
    });
}

/// A large block that became small is painted without its scratch: when it
/// grows again before another parse, the scratch does not know the colours it
/// has by then.
#[test]
fn a_block_small_for_one_parse_gets_all_its_colours_back() {
    gtk::test_synced(|| {
        let _s = Steps::new(400, 0);
        let (a, z) = (python(420), python(900));
        let text = format!("```python\n{a}```\n\ntext\n\n```python\n{z}```\n");
        let f = Fixture::new(&text);
        f.wait_idle();
        // The block changed last has the scratch: the first one.
        let at = f.offset_of("def step_0");
        insert(&f, at, "x");
        f.wait_idle();
        delete(&f, at, at + 1);
        f.wait_idle();
        let built = f.imp().eng.borrow().hl_built.clone().expect("built");
        assert_eq!(built.start, at, "the scratch is the first block's");
        let large = |f: &Fixture| {
            let eng = f.imp().eng.borrow();
            eng.hl_blocks.iter().filter(|h| h.large.is_some()).count()
        };
        assert_eq!(large(&f), 2);
        // Whole lines, from the second of the block on.
        let from = f.offset_of("    # a comment about 0");
        let to = f.offset_of("    return 'text %d' % total\n\ndef step_1");
        delete(&f, from, to);
        insert(&f, from, "    \"\"\"\n");
        f.wait_idle();
        assert_eq!(large(&f), 1, "the first block is small now");
        assert_as_at_once(&f, "small");
        f.buf().undo();
        f.buf().undo();
        assert_eq!(f.text(), text);
        f.wait_idle();
        assert_as_at_once(&f, "large again");
    });
}
