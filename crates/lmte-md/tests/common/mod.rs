//! Shared helpers for the lmte-md integration tests: a compact golden renderer and
//! an invariant checker that every parse result must satisfy.

#![allow(dead_code)]

use lmte_md::{ParseOptions, parse};
use lmte_model::{DecorationKind, Document, LinkKind, Role};
use std::collections::HashMap;
use std::fmt::Write;

pub fn doc(src: &str) -> Document {
    doc_with(src, &ParseOptions::default())
}

pub fn doc_with(src: &str, opts: &ParseOptions) -> Document {
    let d = parse(src, opts).expect("parse must not panic");
    check(src, &d);
    d
}

fn excerpt(chars: &[char], r: &std::ops::Range<usize>) -> String {
    chars
        .get(r.start..r.end.min(chars.len()))
        .unwrap_or(&[])
        .iter()
        .collect()
}

fn role_name(r: Role) -> String {
    match r {
        Role::Heading(n) => format!("Heading({n})"),
        Role::Quote(n) => format!("Quote({n})"),
        Role::ListItem(n) => format!("ListItem({n})"),
        Role::Callout(k) => format!("Callout({k:?})"),
        Role::CalloutTitle(k) => format!("CalloutTitle({k:?})"),
        other => format!("{other:?}"),
    }
}

/// Renders a document as one line per item, e.g. `Hidden 0..2 g0 "**"`. Group ids are
/// renumbered in order of first use by the (sorted) spans, so the output does not
/// depend on allocation order.
pub fn render(src: &str, d: &Document) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut gmap: HashMap<u32, usize> = HashMap::new();
    let mut order = Vec::new();
    for s in &d.spans {
        if let Some(g) = s.group
            && !gmap.contains_key(&g)
        {
            gmap.insert(g, order.len());
            order.push(g);
        }
    }
    let mut out = String::new();
    for s in &d.spans {
        let g = s
            .group
            .map(|g| format!(" g{}", gmap[&g]))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{} {}..{}{} {:?}",
            role_name(s.role),
            s.range.start,
            s.range.end,
            g,
            excerpt(&chars, &s.range)
        );
    }
    for (i, g) in order.iter().enumerate() {
        let t = &d.groups[*g as usize].trigger;
        let _ = writeln!(out, "group g{i} {}..{}", t.start, t.end);
    }
    for dec in &d.decorations {
        let k = match &dec.kind {
            DecorationKind::Bullet { depth } => format!("Bullet({depth})"),
            DecorationKind::TaskBox { task } => format!("TaskBox(#{task})"),
            DecorationKind::QuoteBar { depth } => format!("QuoteBar({depth})"),
            DecorationKind::CalloutBar { kind } => format!("CalloutBar({kind:?})"),
            DecorationKind::Rule => "Rule".to_string(),
            DecorationKind::TableGrid { table } => format!("TableGrid(#{table})"),
        };
        let _ = writeln!(out, "deco {k} {}..{}", dec.range.start, dec.range.end);
    }
    for l in &d.links {
        let _ = writeln!(
            out,
            "link {:?} text {}..{} full {}..{} {:?}",
            l.kind, l.text.start, l.text.end, l.full.start, l.full.end, l.dest
        );
    }
    for t in &d.tasks {
        let _ = writeln!(
            out,
            "task {}..{} {}",
            t.bracket.start,
            t.bracket.end,
            if t.checked { "checked" } else { "unchecked" }
        );
    }
    for c in &d.code_blocks {
        let _ = writeln!(
            out,
            "code {}..{} {}",
            c.content.start,
            c.content.end,
            c.lang.as_deref().unwrap_or("-")
        );
    }
    for t in &d.tables {
        let al: Vec<String> = t.align.iter().map(|a| format!("{a:?}")).collect();
        let _ = writeln!(
            out,
            "table {}..{} [{}]{}",
            t.range.start,
            t.range.end,
            al.join(","),
            if t.oversized { " oversized" } else { "" }
        );
        for r in &t.rows {
            let cells: Vec<String> = r
                .cells
                .iter()
                .map(|c| format!("{}..{}", c.start, c.end))
                .collect();
            let pipes: Vec<String> = r.pipes.iter().map(|p| p.to_string()).collect();
            let kind = if r.header {
                "header"
            } else if r.delimiter {
                "delim"
            } else {
                "body"
            };
            let _ = writeln!(
                out,
                "  row {kind} {}..{} cells [{}] pipes [{}]",
                r.line.start,
                r.line.end,
                cells.join(" "),
                pipes.join(" ")
            );
        }
    }
    if let Some(f) = &d.frontmatter {
        let _ = writeln!(out, "frontmatter {}..{}", f.start, f.end);
    }
    if d.depth_capped {
        let _ = writeln!(out, "depth_capped");
    }
    for b in &d.blocks {
        let _ = writeln!(out, "block {}..{}", b.range.start, b.range.end);
    }
    out
}

/// Parses `src` and compares the rendering with `expected` (leading/trailing blank
/// lines and indentation of the expectation are ignored).
#[track_caller]
pub fn golden(src: &str, expected: &str) {
    let d = doc(src);
    let got = render(src, &d);
    let want: Vec<&str> = expected
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let have: Vec<&str> = got.lines().map(str::trim).collect();
    if want != have {
        panic!(
            "golden mismatch for {src:?}\n--- expected\n{}\n--- actual\n{}",
            want.join("\n"),
            have.join("\n")
        );
    }
}

/// Character offsets where lines start (0 and after every `\n`, `\r\n`, lone `\r`),
/// and where they end after their line break (plus the end of text).
fn line_bounds(chars: &[char]) -> (Vec<usize>, Vec<usize>) {
    let mut starts = vec![0];
    let mut ends = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\n' => {
                starts.push(i + 1);
                ends.push(i + 1);
            }
            '\r' => {
                if chars.get(i + 1) == Some(&'\n') {
                    i += 1;
                }
                starts.push(i + 1);
                ends.push(i + 1);
            }
            _ => {}
        }
        i += 1;
    }
    ends.push(chars.len());
    (starts, ends)
}

fn whole_lines(r: &std::ops::Range<usize>, starts: &[usize], ends: &[usize]) -> bool {
    starts.binary_search(&r.start).is_ok() && ends.binary_search(&r.end).is_ok()
}

/// Every invariant the document contract promises. Panics with a description.
#[track_caller]
pub fn check(src: &str, d: &Document) {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let ctx = || {
        let mut s: String = src.chars().take(4000).collect();
        if n > 4000 {
            s.push('…');
        }
        s
    };
    assert_eq!(d.char_len, n, "char_len for {:?}", ctx());
    let (starts, ends) = line_bounds(&chars);

    // Spans.
    for w in d.spans.windows(2) {
        let (a, b) = (&w[0].range, &w[1].range);
        assert!(
            (a.start, a.end) <= (b.start, b.end),
            "spans not sorted: {a:?} then {b:?} in {:?}",
            ctx()
        );
    }
    let mut markers: Vec<&std::ops::Range<usize>> = Vec::new();
    for s in &d.spans {
        assert!(
            s.range.start < s.range.end && s.range.end <= n,
            "bad span {s:?} in {:?}",
            ctx()
        );
        if s.role == Role::Hidden {
            assert!(s.group.is_some(), "Hidden span without group {s:?}");
        }
        if let Some(g) = s.group {
            assert!((g as usize) < d.groups.len(), "dangling group {s:?}");
            let t = &d.groups[g as usize].trigger;
            assert!(
                t.start <= s.range.start && s.range.start <= t.end,
                "marker {s:?} starts outside its trigger {t:?} in {:?}",
                ctx()
            );
        }
        if s.role.is_hiding() {
            markers.push(&s.range);
        }
        if s.role.is_block() {
            assert!(
                whole_lines(&s.range, &starts, &ends),
                "block role not on whole lines: {s:?} {:?} in {:?}",
                excerpt(&chars, &s.range),
                ctx()
            );
        }
        match s.role {
            Role::Heading(l) => assert!((1..=6).contains(&l)),
            Role::Quote(l) | Role::ListItem(l) => {
                assert!((1..=lmte_model::MAX_ROLE_DEPTH).contains(&l))
            }
            _ => {}
        }
    }
    for w in markers.windows(2) {
        assert!(
            w[0].end <= w[1].start,
            "hiding markers overlap: {:?} {:?} in {:?}",
            w[0],
            w[1],
            ctx()
        );
    }
    for g in &d.groups {
        assert!(g.trigger.start <= g.trigger.end && g.trigger.end <= n);
    }

    // Decorations.
    for dec in &d.decorations {
        assert!(
            dec.range.start < dec.range.end && dec.range.end <= n,
            "{dec:?}"
        );
        match &dec.kind {
            DecorationKind::Bullet { depth } => {
                assert!((1..=lmte_model::MAX_ROLE_DEPTH).contains(depth));
                assert_eq!(dec.range.len(), 1);
                assert!(matches!(chars[dec.range.start], '-' | '*' | '+'));
                assert!(
                    d.spans
                        .iter()
                        .any(|s| s.range == dec.range && s.role == Role::Transparent),
                    "bullet without transparent marker"
                );
            }
            DecorationKind::QuoteBar { depth } => {
                assert!((1..=lmte_model::MAX_ROLE_DEPTH).contains(depth));
                assert!(whole_lines(&dec.range, &starts, &ends), "{dec:?}");
            }
            DecorationKind::TaskBox { task } => {
                let t = d.tasks.get(*task).expect("task index");
                assert_eq!(t.bracket, dec.range);
                assert!(
                    d.spans
                        .iter()
                        .any(|s| s.range == dec.range && s.role == Role::Transparent),
                    "task box without transparent bracket"
                );
            }
            DecorationKind::TableGrid { table } => {
                let t = d.tables.get(*table).expect("table index");
                assert!(!t.oversized, "grid on an oversized table");
                assert_eq!(t.range, dec.range);
            }
            DecorationKind::CalloutBar { .. } | DecorationKind::Rule => {
                assert!(whole_lines(&dec.range, &starts, &ends), "{dec:?}");
            }
        }
    }

    // Links.
    for l in &d.links {
        assert!(l.full.start < l.full.end && l.full.end <= n, "{l:?}");
        assert!(
            l.full.start <= l.text.start && l.text.end <= l.full.end,
            "{l:?}"
        );
        if l.kind == LinkKind::Bare {
            assert_eq!(l.text, l.full);
            let t = excerpt(&chars, &l.text);
            if t.starts_with("www.") {
                assert_eq!(l.dest, format!("http://{t}"));
            } else {
                assert_eq!(l.dest, t, "bare link dest must equal its text");
            }
        }
    }

    // Tasks.
    for t in &d.tasks {
        let s = excerpt(&chars, &t.bracket);
        assert!(
            matches!(s.as_str(), "[ ]" | "[x]" | "[X]"),
            "task bracket {s:?} in {:?}",
            ctx()
        );
        assert_eq!(t.checked, s != "[ ]");
    }

    // Code blocks.
    for c in &d.code_blocks {
        assert!(c.content.start <= c.content.end && c.content.end <= n);
        if let Some(l) = &c.lang {
            assert!(!l.is_empty() && *l == l.to_lowercase());
        }
    }

    // Tables.
    for t in &d.tables {
        assert!(whole_lines(&t.range, &starts, &ends), "table range {t:?}");
        for r in &t.rows {
            assert!(whole_lines(&r.line, &starts, &ends), "row line {r:?}");
            assert!(t.range.start <= r.line.start && r.line.end <= t.range.end);
            for c in &r.cells {
                assert!(r.line.start <= c.start && c.start <= c.end && c.end <= r.line.end);
                let s = excerpt(&chars, c);
                assert_eq!(s.trim_matches([' ', '\t']), s, "cell not trimmed");
            }
            for &p in &r.pipes {
                assert!(r.line.start <= p && p < r.line.end);
                assert_eq!(chars[p], '|', "pipe offset not on a pipe");
            }
            assert!(!(r.header && r.delimiter));
        }
    }

    // Blocks.
    for w in d.blocks.windows(2) {
        assert!(
            w[0].range.end <= w[1].range.start,
            "blocks overlap {:?}",
            ctx()
        );
    }
    let in_block = |r: &std::ops::Range<usize>| {
        let i = d.blocks.partition_point(|b| b.range.end <= r.start);
        d.blocks
            .get(i)
            .is_some_and(|b| b.range.start <= r.start && r.end <= b.range.end)
    };
    for b in &d.blocks {
        assert!(b.range.start < b.range.end && b.range.end <= n);
        assert_ne!(
            b.hash,
            lmte_model::BlockSpan::NO_HASH,
            "reserved hash value"
        );
    }
    for s in &d.spans {
        assert!(
            in_block(&s.range),
            "span outside blocks {s:?} in {:?}",
            ctx()
        );
    }
    for dec in &d.decorations {
        assert!(in_block(&dec.range), "decoration outside blocks {dec:?}");
    }
    for l in &d.links {
        assert!(in_block(&l.full), "link outside blocks {l:?}");
    }
    for t in &d.tasks {
        assert!(in_block(&t.bracket));
    }
    for t in &d.tables {
        assert!(in_block(&t.range));
    }
    // Empty items may sit at a block's end. The block-relative document
    // (`lmte_model::BlockDoc`) stores every item relative to its block.
    let in_block_closed = |r: &std::ops::Range<usize>| {
        let i = d.blocks.partition_point(|b| b.range.end < r.start);
        d.blocks[i..]
            .iter()
            .take(2)
            .any(|b| b.range.start <= r.start && r.end <= b.range.end)
    };
    for c in &d.code_blocks {
        assert!(
            in_block_closed(&c.content),
            "code block outside blocks {c:?} in {:?}",
            ctx()
        );
    }
    for g in &d.groups {
        assert!(
            in_block_closed(&g.trigger),
            "reveal group outside blocks {g:?} in {:?}",
            ctx()
        );
    }
    if let Some(f) = &d.frontmatter {
        assert_eq!(f.start, 0);
        assert!(f.end <= n);
    }
}

/// Seeded xorshift64* generator for randomized tests.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// [`golden`] with explicit parse options.
#[track_caller]
pub fn golden_with(src: &str, opts: &ParseOptions, expected: &str) {
    let d = doc_with(src, opts);
    let got = render(src, &d);
    let want: Vec<&str> = expected
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let have: Vec<&str> = got.lines().map(str::trim).collect();
    if want != have {
        panic!(
            "golden mismatch for {src:?}\n--- expected\n{}\n--- actual\n{}",
            want.join("\n"),
            have.join("\n")
        );
    }
}
