//! Long top-level lists are stored as one block per top-level item
//! (`ParseOptions::split_list_bytes`), so a keystroke in a 1 MB changelog
//! written as one list maps, hashes and re-diffs one item, not the list.
//! Splitting changes where blocks are, never what is drawn.

mod common;

use common::{Rng, check, doc_with};
use lmte_md::ParseOptions;
use lmte_model::{CharRange, Document, GroupId, Role};
use std::collections::BTreeMap;

fn whole() -> ParseOptions {
    ParseOptions {
        split_list_bytes: usize::MAX,
        ..Default::default()
    }
}

fn split(bytes: usize) -> ParseOptions {
    ParseOptions {
        split_list_bytes: bytes,
        ..Default::default()
    }
}

/// A group by what it is (its trigger), not by its number: blocks that end
/// earlier create the quote-marker groups in another order.
fn group_key(d: &Document, g: Option<GroupId>) -> Option<(usize, usize)> {
    g.map(|g| {
        let t = &d.groups[g as usize].trigger;
        (t.start, t.end)
    })
}

/// Coverage per (role, group trigger).
type Coverage = BTreeMap<(String, Option<(usize, usize)>), Vec<CharRange>>;

/// Every span's coverage, per role and group (role runs split at block
/// boundaries cover the same text).
fn coverage(d: &Document) -> Coverage {
    let mut m = Coverage::new();
    for s in &d.spans {
        m.entry((format!("{:?}", s.role), group_key(d, s.group)))
            .or_default()
            .push(s.range.clone());
    }
    for v in m.values_mut() {
        v.sort_by_key(|r| (r.start, r.end));
        let mut out: Vec<CharRange> = Vec::new();
        for r in v.drain(..) {
            match out.last_mut() {
                Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
                _ => out.push(r),
            }
        }
        *v = out;
    }
    m
}

/// The two parses draw the same: same coverage per role and group, and the
/// same groups, decorations, links, tasks, code blocks and tables.
fn assert_same_drawing(src: &str, a: &Document, b: &Document) {
    let (ca, cb) = (coverage(a), coverage(b));
    if ca != cb {
        let keys: std::collections::BTreeSet<_> = ca.keys().chain(cb.keys()).collect();
        let diff: Vec<String> = keys
            .into_iter()
            .filter(|k| ca.get(*k) != cb.get(*k))
            .map(|k| format!("{k:?}: split {:?}, whole {:?}", ca.get(k), cb.get(k)))
            .collect();
        panic!("spans of {src:?} differ:\n  {}", diff.join("\n  "));
    }
    let triggers = |d: &Document| {
        let mut v: Vec<(usize, usize)> = d
            .groups
            .iter()
            .map(|g| (g.trigger.start, g.trigger.end))
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(triggers(a), triggers(b), "groups of {src:?}");
    assert_eq!(a.decorations, b.decorations, "decorations of {src:?}");
    assert_eq!(a.links, b.links, "links of {src:?}");
    assert_eq!(a.tasks, b.tasks, "tasks of {src:?}");
    assert_eq!(a.code_blocks, b.code_blocks, "code blocks of {src:?}");
    assert_eq!(a.tables, b.tables, "tables of {src:?}");
    assert_eq!(a.frontmatter, b.frontmatter);
    assert_eq!(a.char_len, b.char_len);
}

fn changelog(items: usize) -> String {
    let mut s = String::from("# Release log\n\nA paragraph before the list.\n\n");
    for i in 0..items {
        s.push_str(&format!(
            "- **item {i}** fixes `parse_{i}()` in [module {i}](https://example.com/m/{i}) and *tidies* it\n  continuation of item {i}, plain words\n"
        ));
        if i % 7 == 3 {
            s.push_str("  - [x] nested task with ~~old~~ text\n");
        }
    }
    s.push_str("\nA paragraph after the list.\n");
    s
}

#[test]
fn a_long_list_is_one_block_per_item() {
    let src = changelog(400);
    let d = doc_with(&src, &ParseOptions::default());
    assert!(src.len() > ParseOptions::default().split_list_bytes);
    // Heading, paragraph, 400 items, paragraph.
    assert_eq!(d.blocks.len(), 2 + 400 + 1, "blocks");
    let chars: Vec<char> = src.chars().collect();
    for (i, b) in d.blocks[2..402].iter().enumerate() {
        let text: String = chars[b.range.clone()].iter().collect();
        assert!(
            text.starts_with(&format!("- **item {i}**")),
            "block {i} is {text:?}"
        );
    }
    // A short list stays one block.
    let short = changelog(3);
    assert_eq!(doc_with(&short, &ParseOptions::default()).blocks.len(), 4);
    // Split or whole, the list is drawn the same.
    assert_same_drawing(&src, &d, &doc_with(&src, &whole()));
}

/// Typing in one item changes that item's block only: every other block
/// keeps its hash (the view skips them when it compares parses).
#[test]
fn a_keystroke_changes_one_item_block() {
    let src = changelog(400);
    let at = src.find("continuation of item 201,").unwrap() + "continuation".len();
    let mut edited = src.clone();
    edited.insert(at, 'x');
    let (a, b) = (
        doc_with(&src, &ParseOptions::default()),
        doc_with(&edited, &ParseOptions::default()),
    );
    assert_eq!(a.blocks.len(), b.blocks.len());
    let at_char = src[..at].chars().count();
    let mut changed = Vec::new();
    for (x, y) in a.blocks.iter().zip(&b.blocks) {
        if x.hash != y.hash {
            changed.push(x.range.clone());
        }
    }
    assert_eq!(changed.len(), 1, "changed blocks {changed:?}");
    assert!(changed[0].start <= at_char && at_char <= changed[0].end);
}

const PIECES: &[&str] = &[
    "- a **b** c\n",
    "- [ ] task `x`\n",
    "* star item\n",
    "+ plus item\n",
    "1. one\n",
    "2) two\n",
    "  - nested\n",
    "    - deeper *it*\n",
    "  continuation line\n",
    "lazy line\n",
    "\n",
    "  > quoted in item\n",
    "  ```\n  code in item\n  ```\n",
    "- item with [link](https://example.com) and <https://auto.example>\n",
    "| a | b |\n|---|---|\n| 1 | 2 |\n",
    "> quote\n",
    "Paragraph text.\n",
    "# Heading\n",
    "[ref]: https://example.com/ref\n",
    "- see [ref]\n",
    "---\n",
    "  1. ordered nested\n",
    "- \n",
];

/// Random lists of every shape: split at a few bytes or kept whole, the
/// parse keeps its contract (every item inside its block, checked by
/// `common::check`) and draws the same.
#[test]
fn split_lists_draw_the_same() {
    let mut r = Rng::new(0x5B11_7000);
    for case in 0..3000 {
        let mut src = String::new();
        for _ in 0..1 + r.below(30) {
            src.push_str(PIECES[r.below(PIECES.len())]);
        }
        let bytes = [0, 8, 32, 200][case % 4];
        let a = lmte_md::parse(&src, &split(bytes)).expect("parse");
        check(&src, &a);
        let b = lmte_md::parse(&src, &whole()).expect("parse");
        assert_same_drawing(&src, &a, &b);
        // Blocks are sorted and disjoint.
        for w in a.blocks.windows(2) {
            assert!(w[0].range.end <= w[1].range.start, "blocks of {src:?}");
        }
    }
}

/// Every span of an item block lies in its item (the hash covers exactly
/// what the item draws): no role run crosses from one item into the next.
#[test]
fn role_runs_stop_at_item_blocks() {
    let src = changelog(400);
    let d = doc_with(&src, &ParseOptions::default());
    for s in &d.spans {
        if matches!(s.role, Role::ListItem(_)) {
            let inside = d
                .blocks
                .iter()
                .any(|b| b.range.start <= s.range.start && s.range.end <= b.range.end);
            assert!(inside, "{s:?} crosses a block boundary");
        }
    }
}
