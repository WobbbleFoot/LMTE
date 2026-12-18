mod common;

use common::{check, parse, render};
use lmte_edit::{MAX_TABLE_COLS, MAX_TABLE_ROWS, insert_table};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

fn table(m: &str, rows: usize, cols: usize, eol: &str) -> String {
    let (t, s) = parse(m);
    let r = insert_table(&t, s.head, rows, cols, eol);
    check(&t, &r);
    render(&r.apply(&t), r.selection.expect("selection"))
}

/// (body rows, cells per row, header texts) of every table.
fn tables(text: &str) -> Vec<(usize, Vec<usize>, Vec<String>)> {
    let mut out = Vec::new();
    let mut rows = 0;
    let mut cells: Vec<usize> = Vec::new();
    let mut heads: Vec<String> = Vec::new();
    let mut in_head = false;
    let mut cur = 0;
    for ev in Parser::new_ext(text, common::options()) {
        match ev {
            Event::Start(Tag::Table(_)) => {
                rows = 0;
                cells.clear();
                heads.clear();
            }
            Event::Start(Tag::TableHead) => {
                in_head = true;
                cur = 0;
            }
            Event::End(TagEnd::TableHead) => {
                in_head = false;
                cells.push(cur);
            }
            Event::Start(Tag::TableRow) => {
                rows += 1;
                cur = 0;
            }
            Event::End(TagEnd::TableRow) => cells.push(cur),
            Event::Start(Tag::TableCell) => cur += 1,
            Event::Text(t) if in_head => heads.push(t.to_string()),
            Event::End(TagEnd::Table) => out.push((rows, cells.clone(), heads.clone())),
            _ => {}
        }
    }
    out
}

const T33: &str = "| Column 1 | Column 2 | Column 3 |\n\
                   | -------- | -------- | -------- |\n\
                   |          |          |          |\n\
                   |          |          |          |\n";

#[test]
fn empty_document() {
    let out = table("‸", 3, 3, "\n");
    assert_eq!(out, T33.replacen("Column 1", "«Column 1»", 1));
    let t = out.replace(['«', '»'], "");
    assert_eq!(
        tables(&t),
        vec![(
            2,
            vec![3, 3, 3],
            vec!["Column 1".into(), "Column 2".into(), "Column 3".into()]
        )]
    );
}

#[test]
fn after_a_paragraph_line_with_blank_lines() {
    let out = table("para‸", 2, 2, "\n");
    assert_eq!(
        out,
        "para\n\n| «Column 1» | Column 2 |\n| -------- | -------- |\n|          |          |\n"
    );
    let out = table("pa‸ra\nnext", 1, 1, "\n");
    assert_eq!(out, "para\n\n| «Column 1» |\n| -------- |\n\nnext");
    let t = out.replace(['«', '»'], "");
    assert_eq!(tables(&t).len(), 1);
    let out = table("para\n‸", 1, 1, "\n");
    assert_eq!(out, "para\n\n| «Column 1» |\n| -------- |\n");
}

#[test]
fn after_a_blank_line_needs_no_extra_blank_line() {
    let out = table("para\n‸\nnext", 1, 2, "\n");
    assert_eq!(
        out,
        "para\n\n| «Column 1» | Column 2 |\n| -------- | -------- |\n\nnext"
    );
}

#[test]
fn caret_at_start_of_document() {
    let out = table("‸first\nsecond", 1, 1, "\n");
    assert_eq!(out, "first\n\n| «Column 1» |\n| -------- |\n\nsecond");
}

#[test]
fn crlf_and_lone_cr() {
    let out = table("a‸\r\n", 2, 1, "\r\n");
    assert_eq!(
        out,
        "a\r\n\r\n| «Column 1» |\r\n| -------- |\r\n|          |\r\n"
    );
    let t = out.replace(['«', '»'], "");
    assert_eq!(tables(&t), vec![(1, vec![1, 1], vec!["Column 1".into()])]);
    let out = table("a‸\rb", 1, 1, "\r");
    assert_eq!(out, "a\r\r| «Column 1» |\r| -------- |\r\rb");
}

#[test]
fn invalid_eol_falls_back_to_lf() {
    let out = table("‸", 1, 1, "");
    assert_eq!(out, "| «Column 1» |\n| -------- |\n");
    let out = table("‸", 1, 1, "x");
    assert_eq!(out, "| «Column 1» |\n| -------- |\n");
}

#[test]
fn multibyte_offsets() {
    let out = table("ä日‸", 1, 1, "\n");
    assert_eq!(out, "ä日\n\n| «Column 1» |\n| -------- |\n");
    let (t, s) = parse(&out);
    let sel: String = t.chars().skip(s.anchor).take(s.head - s.anchor).collect();
    assert_eq!(sel, "Column 1");
}

#[test]
fn never_inside_code_frontmatter_or_table() {
    let out = table("```\nco‸de\n```\nafter", 1, 1, "\n");
    assert_eq!(
        out,
        "```\ncode\n```\n\n| «Column 1» |\n| -------- |\n\nafter"
    );
    let out = table("---\nk: ‸v\n---\nbody", 1, 1, "\n");
    assert_eq!(
        out,
        "---\nk: v\n---\n\n| «Column 1» |\n| -------- |\n\nbody"
    );
    let out = table("| a‸ |\n|---|\n| b |\nafter", 1, 1, "\n");
    let t = out.replace(['«', '»'], "");
    assert!(t.starts_with("| a |\n|---|\n| b |\nafter"), "{t:?}");
    // The table ended at "after" (a lazy row); the new one goes after it.
    assert_eq!(tables(&t).len(), 2);
}

#[test]
fn sizes_are_clamped() {
    let out = table("‸", 0, 0, "\n");
    assert_eq!(out, "| «Column 1» |\n| -------- |\n");
    let r = insert_table("", 0, usize::MAX, usize::MAX, "\n");
    let t = r.apply("");
    let ts = tables(&t);
    assert_eq!(ts.len(), 1);
    assert_eq!(ts[0].0, MAX_TABLE_ROWS - 1);
    assert_eq!(ts[0].1[0], MAX_TABLE_COLS);
    assert_eq!(t.lines().count(), MAX_TABLE_ROWS + 1);
}

#[test]
fn rows_and_columns_match_the_request() {
    for rows in 1..6 {
        for cols in 1..6 {
            let r = insert_table("text", 2, rows, cols, "\n");
            let t = r.apply("text");
            let ts = tables(&t);
            assert_eq!(ts.len(), 1, "{t:?}");
            assert_eq!(ts[0].0, rows - 1);
            assert!(ts[0].1.iter().all(|&c| c == cols));
            let heads: Vec<String> = (1..=cols).map(|i| format!("Column {i}")).collect();
            assert_eq!(ts[0].2, heads);
        }
    }
}

#[test]
fn caret_past_end_is_clamped() {
    let r = insert_table("ab", 99, 1, 1, "\n");
    check("ab", &r);
    assert_eq!(r.apply("ab"), "ab\n\n| Column 1 |\n| -------- |\n");
}
