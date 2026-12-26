//! Keystroke to painted frame in a presented window, for any file and any
//! place: the app's typing benchmark (`LMTE_BENCH_TYPING`) needs a paragraph,
//! a table and a code block after the middle, so it cannot type inside a
//! document that is one 1 MB quote, table, paragraph or code block. Ignored
//! by default; it presents a window, so it runs only on a private headless
//! compositor (`WAYLAND_DISPLAY` named `lmte-*`, as `ci/headless-lib.sh`
//! names them), never on the desktop:
//!
//!   LMTE_FB_FILE=doc.md LMTE_FB_AT=0.5 cargo test --release --offline \
//!     -p lmte-view frame_bench -- --ignored --nocapture --test-threads=1
//!
//! `LMTE_FB_AT`: comma-separated fractions of the text; at each, the caret
//! goes to the end of the line there (inside the first cell of a table row,
//! after its first two characters). `LMTE_FB_KEYS` (300) keystrokes at 30 per
//! second, each moved later by a seeded random 0-16.7 ms, as the app's
//! benchmark types. Per keystroke: `frame` (keystroke to the end of the next
//! painted frame), `slice` (the longest LMTE dispatch until the next
//! keystroke), `fmt` (keystroke to the end of the tag work of a parse result
//! that includes it). Also the pipeline phases (`map_through` is the
//! document's mapping per keystroke) and the worker's parse time per second
//! of typing.

use super::{Fixture, Rng, spin_for};
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

const TEXT: &str = "the quick brown fox jumps over the lazy dog ";

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn stat(name: &str, v: &[f64]) -> String {
    if v.is_empty() {
        return format!("{name} n=0");
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let at = |q: f64| s[((q * s.len() as f64).ceil() as usize).clamp(1, s.len()) - 1];
    format!(
        "{name} p50 {:.2} p95 {:.2} max {:.2} (n={})",
        at(0.5),
        at(0.95),
        s[s.len() - 1],
        s.len()
    )
}

/// The character offset to type at for fraction `f` of `text`.
pub(crate) fn place_at(text: &str, f: f64) -> usize {
    let total = text.chars().count();
    let want = ((total as f64) * f) as usize;
    let mut off = 0usize;
    for l in text.split_inclusive('\n') {
        let n = l.chars().count();
        if off + n > want || off + n == total {
            let body = l.trim_end_matches(['\n', '\r']);
            if let Some(bar) = body.find('|')
                && body.trim_start().starts_with('|')
            {
                let cell = &body[bar + 1..];
                let lead = cell.len() - cell.trim_start().len();
                return off + body[..bar + 1 + lead].chars().count() + 2;
            }
            return off + body.chars().count();
        }
        off += n;
    }
    total
}

pub(crate) fn private_display() -> bool {
    std::env::var("WAYLAND_DISPLAY").is_ok_and(|d| d.starts_with("lmte-"))
}

#[test]
#[ignore = "timing; presents a window: private headless compositor only"]
fn frame_bench() {
    if !private_display() {
        eprintln!("frame_bench: WAYLAND_DISPLAY is not a private lmte-* compositor; skipped");
        return;
    }
    let path = std::env::var("LMTE_FB_FILE").expect("LMTE_FB_FILE");
    let at: Vec<f64> = std::env::var("LMTE_FB_AT")
        .unwrap_or_else(|_| "0.5".into())
        .split(',')
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    let keys: usize = std::env::var("LMTE_FB_KEYS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let text = std::fs::read_to_string(&path).expect("read LMTE_FB_FILE");
    gtk::test_synced(move || {
        crate::bench::set_enabled(true);
        let f = Fixture::sized("", 1100, 800);
        f.win.set_default_size(1100, 800);
        f.win.present();
        let paints: Rc<RefCell<Vec<Instant>>> = Rc::default();
        let t_open = Instant::now();
        f.view.set_text(&text);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !(f.view.formatting_settled() && f.win.frame_clock().is_some()) {
            assert!(Instant::now() < deadline, "never settled");
            spin_for(Duration::from_millis(5));
        }
        {
            let p = paints.clone();
            f.win
                .frame_clock()
                .expect("frame clock")
                .connect_after_paint(move |_| p.borrow_mut().push(Instant::now()));
        }
        println!(
            "FB file={path} chars={} settled_ms={:.1} mode={:?} view={}x{}",
            f.view.buffer().char_count(),
            ms(t_open.elapsed()),
            f.view.mode(),
            f.view.width(),
            f.view.height()
        );
        println!("  open {} rss_kb={}", longest_since_last(), rss_kb());
        long_phases();
        let b = f.buf();
        let mut places: Vec<(f64, usize)> = at
            .iter()
            .map(|&x| (x, place_at(&f.view.text(), x)))
            .collect();
        // Bottom up, so typing at one place does not move the next.
        places.sort_by_key(|(_, o)| std::cmp::Reverse(*o));
        let paint_after = |t: Instant| -> Option<Instant> {
            let p = paints.borrow();
            let i = p.partition_point(|x| *x <= t);
            p.get(i).copied()
        };
        for (frac, offset) in places {
            b.place_cursor(&b.iter_at_offset(offset as i32));
            f.view.scroll_mark_onscreen(&b.get_insert());
            let deadline = Instant::now() + Duration::from_secs(30);
            spin_for(Duration::from_millis(300));
            while !f.view.formatting_settled() {
                assert!(Instant::now() < deadline, "not settled before typing");
                spin_for(Duration::from_millis(5));
            }
            crate::bench::take_longest();
            crate::bench::take_formatted();
            crate::bench::take_phase_report();
            longest_since_last();
            let mut rng = Rng::new(offset as u64);
            let start = Instant::now() + Duration::from_millis(20);
            let interval = Duration::from_nanos(1_000_000_000 / 30);
            let mut log: Vec<(Instant, Instant, u64, Option<Duration>)> = Vec::new();
            let c = glib::MainContext::default();
            for i in 0..keys {
                let jitter = Duration::from_micros(rng.below(16_700) as u64);
                let due = start + interval * i as u32 + jitter;
                while Instant::now() < due {
                    if !c.iteration(false) {
                        std::thread::sleep(Duration::from_micros(200));
                    }
                }
                if let Some(prev) = log.last_mut() {
                    prev.3 = crate::bench::take_longest().map(|(_, d)| d);
                }
                let ch = &TEXT[i % TEXT.len()..][..1];
                let t0 = Instant::now();
                b.begin_user_action();
                b.delete_selection(true, true);
                b.insert_interactive_at_cursor(ch, true);
                b.end_user_action();
                f.view.scroll_mark_onscreen(&b.get_insert());
                log.push((t0, Instant::now(), f.view.edit_seq(), None));
            }
            let t_last = log.last().map_or_else(Instant::now, |k| k.0);
            let typing = t_last - log.first().map_or(t_last, |k| k.0);
            let deadline = Instant::now() + Duration::from_secs(30);
            while !f.view.formatting_settled() {
                assert!(Instant::now() < deadline, "never settled after typing");
                spin_for(Duration::from_millis(2));
            }
            spin_for(Duration::from_millis(50));
            if let Some(prev) = log.last_mut() {
                prev.3 = crate::bench::take_longest().map(|(_, d)| d);
            }
            let formatted = crate::bench::take_formatted();
            let timeline = crate::bench::take_timeline();
            let worker: Duration = timeline
                .iter()
                .filter(|(n, at, _)| n.ends_with("(worker)") && *at <= t_last)
                .map(|(_, _, d)| *d)
                .sum();
            let (mut frame, mut key, mut slice, mut fmt) =
                (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut unformatted = 0;
            for (t0, t1, seq, sl) in &log {
                if let Some(p) = paint_after(*t1) {
                    frame.push(ms(p - *t0));
                }
                key.push(ms(*t1 - *t0));
                slice.push(sl.map_or(0.0, ms));
                match formatted.iter().find(|x| x.seq >= *seq && x.at >= *t0) {
                    Some(x) => fmt.push(ms(x.at - *t0)),
                    None => unformatted += 1,
                }
            }
            let first = log.first().map_or(t_last, |k| k.0);
            let n_paints = paints
                .borrow()
                .iter()
                .filter(|x| **x >= first && **x <= t_last)
                .count();
            println!("FB place={frac} offset={offset} keys={keys} paints={n_paints}");
            println!("  {}", stat("frame_ms", &frame));
            println!("  {}", stat("key_ms", &key));
            println!("  {}", stat("slice_ms", &slice));
            let mut cpu: Vec<f64> = crate::bench::take_cpu().into_iter().map(ms).collect();
            cpu.retain(|c| *c >= 0.5);
            println!("  {} (dispatches over 0.5 ms)", stat("slice_cpu_ms", &cpu));
            println!("  {} unformatted={unformatted}", stat("fmt_ms", &fmt));
            println!(
                "  worker_ms={:.1} over typing_s={:.2}: {:.1} % of one core",
                ms(worker),
                typing.as_secs_f64(),
                100.0 * worker.as_secs_f64() / typing.as_secs_f64().max(1e-9)
            );
            for line in crate::bench::take_phase_report().lines() {
                println!("  phase {}", line.trim());
            }
        }
        // `LMTE_FB_TOGGLE`: text put before the line at each place, and taken
        // out again (an opened string or comment changes all that follows).
        if let Ok(t) = std::env::var("LMTE_FB_TOGGLE") {
            for &frac in &at {
                let offset = place_at(&f.view.text(), frac);
                let mut i = b.iter_at_offset(offset as i32);
                i.set_line_offset(0);
                b.place_cursor(&i);
                let from = i.offset();
                for what in ["in", "out"] {
                    longest_since_last();
                    let t0 = Instant::now();
                    if what == "in" {
                        b.insert(&mut b.iter_at_offset(from), &t);
                    } else {
                        b.delete(
                            &mut b.iter_at_offset(from),
                            &mut b.iter_at_offset(from + t.chars().count() as i32),
                        );
                    }
                    let deadline = Instant::now() + Duration::from_secs(60);
                    while !f.view.formatting_settled() {
                        assert!(Instant::now() < deadline, "never settled");
                        spin_for(Duration::from_millis(1));
                    }
                    println!(
                        "FB toggle {t:?} {what} at {frac}: formatted_ms={:.1} {}",
                        ms(t0.elapsed()),
                        longest_since_last()
                    );
                    long_phases();
                }
            }
            println!("  rss_kb={}", rss_kb());
        }
        crate::bench::set_enabled(false);
    });
}

/// The phases since the last call with a call over 5 ms.
fn long_phases() {
    for l in crate::bench::take_phase_report().lines() {
        let max = l.rsplit("max ").next().unwrap_or("");
        let long = match max.strip_suffix("ms").and_then(|v| v.parse::<f64>().ok()) {
            Some(v) => v > 5.0,
            None => !max.contains('µ') && !max.contains('n'),
        };
        if long {
            println!("  long {}", l.trim());
        }
    }
}

/// The LMTE dispatches since the last call: the longest, and how many.
fn longest_since_last() -> String {
    let all: Vec<f64> = crate::bench::take_timeline()
        .into_iter()
        .filter(|(n, ..)| !n.ends_with("(worker)"))
        .map(|(_, _, d)| ms(d))
        .collect();
    let cpu: Vec<f64> = crate::bench::take_cpu().into_iter().map(ms).collect();
    format!(
        "{} {} cpu_total {:.0}",
        stat("dispatch_ms", &all),
        stat("cpu_ms", &cpu),
        cpu.iter().sum::<f64>()
    )
}

fn rss_kb() -> String {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .map_or_else(String::new, |v| {
            v.trim().trim_end_matches(" kB").to_string()
        })
}
