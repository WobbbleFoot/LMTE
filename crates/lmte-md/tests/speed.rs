//! Parse speed on the 1 MB agent fixture (`spikes/fixtures/large-1mb.md`).
//! Ignored by default: timings only mean something in release builds.
//!
//!   cargo test --release --offline -p lmte-md --test speed -- --ignored --nocapture

use lmte_md::{ParseOptions, parse};
use std::time::{Duration, Instant};

fn fixture() -> String {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../spikes/fixtures/large-1mb.md"
    );
    std::fs::read_to_string(p).expect("fixture")
}

fn best_of(n: usize, mut f: impl FnMut()) -> Duration {
    f();
    let mut best = Duration::MAX;
    for _ in 0..n {
        let t = Instant::now();
        f();
        best = best.min(t.elapsed());
    }
    best
}

#[test]
#[ignore = "timing; run with --release"]
fn one_megabyte_fixture_parse_time() {
    let src = fixture();
    let opts = ParseOptions::default();
    // LMTE_MD_SPEED_ROUNDS: more rounds, for sampling profilers.
    let rounds = std::env::var("LMTE_MD_SPEED_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let full = best_of(rounds, || {
        std::hint::black_box(parse(&src, &opts).unwrap());
    });
    let cmark = best_of(10, || {
        let mut o = pulldown_cmark::Options::empty();
        o.insert(pulldown_cmark::Options::ENABLE_TABLES);
        o.insert(pulldown_cmark::Options::ENABLE_STRIKETHROUGH);
        o.insert(pulldown_cmark::Options::ENABLE_TASKLISTS);
        o.insert(pulldown_cmark::Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
        o.insert(pulldown_cmark::Options::ENABLE_GFM);
        let n = pulldown_cmark::Parser::new_ext(&src, o)
            .into_offset_iter()
            .count();
        std::hint::black_box(n);
    });
    let d = parse(&src, &opts).unwrap();
    // The parse worker converts every result to the block-relative form.
    let mut convert = Duration::MAX;
    for _ in 0..rounds {
        let copy = d.clone();
        let t = Instant::now();
        std::hint::black_box(lmte_model::BlockDoc::from_document(copy));
        convert = convert.min(t.elapsed());
    }
    println!("block-relative conversion best {convert:?}");
    println!(
        "{} bytes: lmte_md::parse best {full:?}, pulldown-cmark events alone best {cmark:?}; {} spans, {} groups, {} blocks",
        src.len(),
        d.spans.len(),
        d.groups.len(),
        d.blocks.len()
    );
}
