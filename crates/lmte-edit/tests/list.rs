mod common;

use common::{Rng, check, run, run_changed};
use lmte_edit::{ListKind, Selection, toggle_list};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

fn bul(m: &str) -> String {
    run(m, |t, s| toggle_list(t, s, ListKind::Bulleted))
}
fn num(m: &str) -> String {
    run(m, |t, s| toggle_list(t, s, ListKind::Numbered))
}
fn unchanged(kind: ListKind, m: &str) {
    let (out, changed) = run_changed(m, |t, s| toggle_list(t, s, kind));
    assert!(!changed, "expected no change for {m:?}, got {out:?}");
}

/// List structure: `[` / `]` around lists (with `o` for ordered), item text.
fn lists(text: &str) -> String {
    let mut out = String::new();
    for ev in Parser::new_ext(text, common::options()) {
        match ev {
            Event::Start(Tag::List(Some(n))) => out.push_str(&format!("[{n}:")),
            Event::Start(Tag::List(None)) => out.push('['),
            Event::End(TagEnd::List(_)) => out.push(']'),
            Event::Start(Tag::Item) => out.push('('),
            Event::End(TagEnd::Item) => out.push(')'),
            Event::TaskListMarker(c) => out.push_str(if c { "x " } else { "_ " }),
            Event::Text(t) => out.push_str(&t),
            Event::SoftBreak => out.push(' '),
            _ => {}
        }
    }
    out
}

#[test]
fn adds_and_removes_markers() {
    assert_eq!(bul("fo‸o"), "- fo‸o");
    assert_eq!(num("fo‸o"), "1. fo‸o");
    assert_eq!(bul("- fo‸o"), "fo‸o");
    assert_eq!(num("1. fo‸o"), "fo‸o");
    assert_eq!(bul("* fo‸o"), "fo‸o");
    assert_eq!(bul("+   fo‸o"), "fo‸o");
    assert_eq!(num("3) fo‸o"), "fo‸o");
}

#[test]
fn caret_at_start_end_and_empty() {
    assert_eq!(bul("‸"), "- ‸");
    assert_eq!(num("‸"), "1. ‸");
    assert_eq!(bul("‸foo"), "- ‸foo");
    assert_eq!(bul("foo‸"), "- foo‸");
    assert_eq!(bul("- ‸"), "‸");
    assert_eq!(bul("foo\n\n‸"), "foo\n\n- ‸");
}

#[test]
fn switches_kind() {
    assert_eq!(num("- fo‸o"), "1. fo‸o");
    assert_eq!(bul("1. fo‸o"), "- fo‸o");
    assert_eq!(bul("12. fo‸o"), "- fo‸o");
    assert_eq!(num("«- a\n- b\n- c»"), "«1. a\n2. b\n3. c»");
    assert_eq!(bul("«1. a\n2. b»"), "«- a\n- b»");
}

#[test]
fn numbers_lines() {
    assert_eq!(num("«a\nb\nc»"), "1. «a\n2. b\n3. c»");
    assert_eq!(num("«1. a\n2. b\n3. c»"), "«a\nb\nc»");
    assert_eq!(num("«a\n\nb»"), "1. «a\n\n2. b»");
    // Ten items: the marker width changes but each line is its own item.
    let text: String = (0..10).map(|i| format!("w{i}\n")).collect();
    let len = text.chars().count();
    let r = toggle_list(
        &text,
        Selection {
            anchor: 0,
            head: len,
        },
        ListKind::Numbered,
    );
    check(&text, &r);
    let out = r.apply(&text);
    assert!(out.starts_with("1. w0\n2. w1\n"));
    assert!(out.ends_with("9. w8\n10. w9\n"));
}

#[test]
fn renumbers_and_keeps_start() {
    assert_eq!(num("«1. a\n- b\n- c»"), "«1. a\n2. b\n3. c»");
    assert_eq!(num("«5. a\n- b»"), "«5. a\n6. b»");
    assert_eq!(num("«1) a\n- b»"), "«1) a\n2) b»");
    // Continues an ordered list right above.
    assert_eq!(num("1. a\n2. b\n\n‸c"), "1. a\n2. b\n\n3. ‸c");
    assert_eq!(num("9. a\n\n‸c\n   d"), "9. a\n\n10. ‸c\n   d");
    // A line right under an item is its lazy continuation: it acts on that item.
    assert_eq!(num("1. a\n2. b\n‸c"), "1. a\nb\n‸c");
}

#[test]
fn mixed_selection_adds_missing_markers() {
    assert_eq!(bul("«a\n- b»"), "- «a\n- b»");
    assert_eq!(num("«a\n\n- b»"), "1. «a\n\n2. b»");
    assert_eq!(bul("«- a\n\nb»"), "«- a\n\n- b»");
}

#[test]
fn keeps_indentation_and_quote_prefix() {
    assert_eq!(bul("  fo‸o"), "  - fo‸o");
    assert_eq!(bul("> fo‸o"), "> - fo‸o");
    assert_eq!(bul("> - fo‸o"), "> fo‸o");
    assert_eq!(num("> > - fo‸o"), "> > 1. fo‸o");
    assert_eq!(num("«> a\n> b»"), "«> 1. a\n> 2. b»");
}

#[test]
fn task_items_keep_their_box() {
    assert_eq!(num("- [ ] fo‸o"), "1. [ ] fo‸o");
    assert_eq!(bul("1. [x] fo‸o"), "- [x] fo‸o");
    // Removing the list keeps the box text so toggling back restores the task.
    assert_eq!(bul("- [ ] fo‸o"), "[ ] fo‸o");
    assert_eq!(bul("[ ] fo‸o"), "- [ ] fo‸o");
    assert_eq!(num("- [ ] ‸"), "1. [ ] ‸");
    assert_eq!(lists("1. [ ] foo"), "[1:(_ foo)]");
}

#[test]
fn nested_lists_keep_nesting() {
    let out = num("«- a\n  - b\n- c»");
    assert_eq!(out, "«1. a\n   1. b\n2. c»");
    assert_eq!(lists(&out.replace(['«', '»'], "")), "[1:(a[1:(b)])(c)]");
    let out = bul("«1. a\n   1. b\n2. c»");
    assert_eq!(out, "«- a\n  - b\n- c»");
    assert_eq!(num("«1. a\n   1. b\n2. c»"), "«a\nb\nc»");
    assert_eq!(bul("«- a\n  - b»"), "«a\nb»");
}

#[test]
fn marker_width_change_moves_continuation_lines() {
    let out = num("- a‸\n  cont\n  - nested");
    assert_eq!(out, "1. a‸\n   cont\n   - nested");
    assert_eq!(lists(&out.replace('‸', "")), "[1:(a cont[(nested)])]");
    let out = bul("10. a‸\n    cont");
    assert_eq!(out, "- a‸\n  cont");
    assert_eq!(lists(&out.replace('‸', "")), "[(a cont)]");
    // Lazy continuation lines need no indentation and are left alone.
    assert_eq!(num("- a‸\nlazy"), "1. a‸\nlazy");
}

#[test]
fn removal_strips_continuation_indentation() {
    assert_eq!(num("1. a‸\n\n   more"), "a‸\n\nmore");
    assert_eq!(bul("- a‸\n  b"), "a‸\nb");
    // Removing the parent only: the nested list moves out one level.
    let out = bul("- a‸\n  - b");
    assert_eq!(out, "a‸\n- b");
}

#[test]
fn continuation_lines_belong_to_their_item() {
    // Indented and lazy continuation lines are part of the item (the view
    // shows them inside it), so the item's own kind removes its marker.
    assert_eq!(bul("«- foo\n  bar»"), "«foo\nbar»");
    assert_eq!(bul("«- foo\nbar»"), "«foo\nbar»");
    assert_eq!(num("«1. foo\n   bar»"), "«foo\nbar»");
    assert_eq!(bul("«  - a\n    b»"), "«a\nb»");
    // A caret on a continuation line acts on its item.
    assert_eq!(bul("- foo\n  ba‸r"), "foo\nba‸r");
    assert_eq!(num("- foo\n  ba‸r"), "1. foo\n   ba‸r");
    assert_eq!(bul("1. a\n   b‸"), "- a\n  b‸");
    assert_eq!(bul("- a\n  - b\n    ‸c"), "- a\n  b\n  ‸c");
    // Numbering counts items, not lines.
    assert_eq!(num("«- a\n  more\n- b»"), "«1. a\n   more\n2. b»");
    // A blank line inside an item with a caret starts a new item.
    assert_eq!(bul("- a\n\n  ‸\n- b"), "- a\n\n  - ‸\n- b");
}

#[test]
fn skips_code_tables_and_blank_lines() {
    assert_eq!(bul("«a\n```\nx\n```\nb»"), "- «a\n```\nx\n```\n- b»");
    unchanged(ListKind::Bulleted, "```\nx‸\n```");
    unchanged(ListKind::Bulleted, "| a‸ |\n|---|");
    unchanged(ListKind::Numbered, "---\nk: v‸\n---\n");
    unchanged(ListKind::Bulleted, "«\n\n»");
    unchanged(ListKind::Bulleted, "Title\n==‸=");
}

#[test]
fn selection_ending_at_line_start() {
    assert_eq!(bul("«a\n»b"), "- «a\n»b");
}

#[test]
fn multibyte_and_crlf() {
    assert_eq!(num("«ä\nö»"), "1. «ä\n2. ö»");
    assert_eq!(bul("«a\r\nb»"), "- «a\r\n- b»");
    assert_eq!(bul("«- a\r\n- b»\r\n"), "«a\r\nb»\r\n");
    assert_eq!(num("- 日本‸\r\n  語"), "1. 日本‸\r\n   語");
    assert_eq!(bul("«x\ry»"), "- «x\r- y»");
}

#[test]
fn toggling_twice_is_identity_for_plain_lines() {
    let mut rng = Rng::new(31337);
    for _ in 0..1000 {
        let n = 1 + rng.below(6);
        let eol = if rng.chance(1, 2) { "\n" } else { "\r\n" };
        let quote = rng.chance(1, 4);
        let text: String = (0..n)
            .map(|_| {
                let w = ["foo", "bär", "日本", "x y", "😀"][rng.below(5)];
                if quote {
                    format!("> {w}")
                } else {
                    w.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(eol);
        let len = text.chars().count();
        let kind = if rng.chance(1, 2) {
            ListKind::Bulleted
        } else {
            ListKind::Numbered
        };
        let sel = Selection {
            anchor: 0,
            head: len,
        };
        let r = toggle_list(&text, sel, kind);
        check(&text, &r);
        let mid = r.apply(&text);
        let r2 = toggle_list(&mid, r.selection.unwrap(), kind);
        check(&mid, &r2);
        assert_eq!(r2.apply(&mid), text, "{mid:?}");
    }
}

#[test]
fn random_documents_stay_valid() {
    let mut rng = Rng::new(11);
    const PIECES: &[&str] = &[
        "a", "ü", "日", " ", "  ", "\n", "\n", "\r\n", "- ", "* ", "1. ", "10. ", "2) ", "> ",
        "[ ] ", "[x] ", "# ", "```", "|", "---", "    ", "\t", "-",
    ];
    for _ in 0..4000 {
        let text: String = (0..rng.below(30)).map(|_| *rng.pick(PIECES)).collect();
        let len = text.chars().count();
        let sel = Selection {
            anchor: rng.below(len + 1),
            head: rng.below(len + 1),
        };
        for kind in [ListKind::Bulleted, ListKind::Numbered] {
            let r = toggle_list(&text, sel, kind);
            check(&text, &r);
        }
    }
}
