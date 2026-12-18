//! Long lines: what one paragraph costs Pango and GtkTextView, by length and
//! layout setting. Ignored by default; run in release:
//!
//!   cargo test --release --offline -p lmte-view long_line_probe -- --ignored --nocapture --test-threads=1
//!
//! `LMTE_LINE_KB` (comma-separated) sets the line lengths, in thousands of
//! characters.

use super::*;

fn words(n: usize) -> String {
    let w = "the quick brown fox jumps over the lazy dog ";
    let mut s = w.repeat(n / w.len() + 1);
    s.truncate(n);
    s
}

fn lengths() -> Vec<usize> {
    std::env::var("LMTE_LINE_KB")
        .ok()
        .map(|v| {
            v.split(',')
                .filter_map(|x| x.trim().parse::<usize>().ok())
                .map(|k| k * 1000)
                .collect()
        })
        .unwrap_or_else(|| vec![50_000, 200_000, 1_000_000])
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// One Pango layout of a paragraph, by setting.
#[test]
#[ignore = "timing; run with --release"]
fn long_line_probe_pango() {
    gtk::test_synced(|| {
        let f = Fixture::sized("", 960, 600);
        let ctx = f.view.ltr_context();
        let mono = gtk::pango::FontDescription::from_string(
            "JetBrains Mono, Noto Sans Mono, monospace 11",
        );
        let body = gtk::pango::FontDescription::from_string("Noto Sans, sans-serif 11");
        type Setup = fn(&gtk::pango::Layout, &gtk::pango::AttrList);
        let configs: Vec<(&str, bool, Setup)> = vec![
            ("mono word-char", true, |l, _| {
                l.set_wrap(gtk::pango::WrapMode::WordChar);
                l.set_width(900 * gtk::pango::SCALE);
            }),
            ("mono char", true, |l, _| {
                l.set_wrap(gtk::pango::WrapMode::Char);
                l.set_width(900 * gtk::pango::SCALE);
            }),
            ("mono none", true, |_, _| {}),
            ("mono word-char no-hyphens", true, |l, a| {
                l.set_wrap(gtk::pango::WrapMode::WordChar);
                l.set_width(900 * gtk::pango::SCALE);
                a.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
            }),
            ("mono word-char features", true, |l, a| {
                l.set_wrap(gtk::pango::WrapMode::WordChar);
                l.set_width(900 * gtk::pango::SCALE);
                a.insert(gtk::pango::AttrFontFeatures::new("calt=0, liga=0"));
            }),
            ("mono char no-fallback", true, |l, a| {
                l.set_wrap(gtk::pango::WrapMode::Char);
                l.set_width(900 * gtk::pango::SCALE);
                a.insert(gtk::pango::AttrInt::new_fallback(false));
            }),
            ("body word-char", false, |l, _| {
                l.set_wrap(gtk::pango::WrapMode::WordChar);
                l.set_width(900 * gtk::pango::SCALE);
            }),
        ];
        for n in lengths() {
            let text = words(n);
            for (name, is_mono, setup) in &configs {
                let mut times = Vec::new();
                let mut lines = 0;
                let mut width = 0;
                for _ in 0..3 {
                    let t = Instant::now();
                    let l = gtk::pango::Layout::new(&ctx);
                    l.set_font_description(Some(if *is_mono { &mono } else { &body }));
                    let attrs = gtk::pango::AttrList::new();
                    setup(&l, &attrs);
                    l.set_attributes(Some(&attrs));
                    l.set_text(&text);
                    let (w, _) = l.size();
                    lines = l.line_count();
                    width = w;
                    times.push(t.elapsed().as_secs_f64() * 1000.0);
                }
                println!(
                    "pango {n:>8} chars  {name:<28} {:>9.1} ms  lines {lines}  width {width} units",
                    median(times)
                );
            }
        }
    });
}

/// One keystroke in a long line of a plain GtkSourceView (what LMTE's Plain
/// mode shows): the insertion and the relayout of the cursor's line.
#[test]
#[ignore = "timing; run with --release"]
fn long_line_probe_view() {
    gtk::test_synced(|| {
        for n in lengths() {
            for wrap in [
                gtk::WrapMode::WordChar,
                gtk::WrapMode::Char,
                gtk::WrapMode::None,
            ] {
                let view = sourceview5::View::new();
                view.set_wrap_mode(wrap);
                view.set_monospace(true);
                let sw = gtk::ScrolledWindow::builder().child(&view).build();
                let win = gtk::Window::new();
                win.set_child(Some(&sw));
                let alloc = |sw: &gtk::ScrolledWindow| {
                    let _ = sw.measure(gtk::Orientation::Horizontal, -1);
                    let _ = sw.measure(gtk::Orientation::Vertical, 960);
                    sw.size_allocate(&gtk::Allocation::new(0, 0, 960, 600), -1);
                };
                alloc(&sw);
                let b = view.buffer();
                let text = words(n) + "\n";
                let t = Instant::now();
                b.set_text(&text);
                let mid = b.iter_at_offset((n / 2) as i32);
                let _ = view.cursor_locations(Some(&mid));
                let open = t.elapsed().as_secs_f64() * 1000.0;
                let mut keys = Vec::new();
                for i in 0..5 {
                    let t = Instant::now();
                    let mut at = b.iter_at_offset((n / 2 + i) as i32);
                    b.insert(&mut at, "x");
                    let at = b.iter_at_offset((n / 2 + i + 1) as i32);
                    let _ = view.cursor_locations(Some(&at));
                    keys.push(t.elapsed().as_secs_f64() * 1000.0);
                }
                println!(
                    "view {n:>8} chars  {wrap:?}  first layout {open:>9.1} ms  keystroke {:>9.1} ms",
                    median(keys)
                );
                win.destroy();
            }
        }
    });
}
