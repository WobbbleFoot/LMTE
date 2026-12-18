mod common;

use common::check;
use lmte_edit::toggle_task;

fn flip(text: &str, start: usize) -> Option<String> {
    let r = toggle_task(text, start..start + 3)?;
    check(text, &r);
    assert!(
        r.selection.is_none(),
        "task toggles leave the selection alone"
    );
    assert_eq!(r.replacements.len(), 1);
    assert_eq!(r.replacements[0].range, start + 1..start + 2);
    Some(r.apply(text))
}

#[test]
fn flips_boxes() {
    assert_eq!(flip("- [ ] a", 2).as_deref(), Some("- [x] a"));
    assert_eq!(flip("- [x] a", 2).as_deref(), Some("- [ ] a"));
    assert_eq!(flip("- [X] a", 2).as_deref(), Some("- [ ] a"));
    assert_eq!(flip("[ ]", 0).as_deref(), Some("[x]"));
}

#[test]
fn multibyte_and_crlf() {
    assert_eq!(flip("ä\r\n- [ ] ö", 5).as_deref(), Some("ä\r\n- [x] ö"));
    assert_eq!(flip("日本 [x]", 3).as_deref(), Some("日本 [ ]"));
}

#[test]
fn refuses_anything_else() {
    assert_eq!(toggle_task("- [y] a", 2..5), None);
    assert_eq!(toggle_task("- [ ] a", 1..4), None);
    assert_eq!(toggle_task("- [ ] a", 2..4), None);
    assert_eq!(toggle_task("- [ ] a", 2..6), None);
    assert_eq!(toggle_task("- [ ] a", 5..8), None);
    assert_eq!(toggle_task("- [ ] a", 100..103), None);
    assert_eq!(toggle_task("", 0..3), None);
    assert_eq!(toggle_task("[ ", 0..3), None);
    assert_eq!(toggle_task("- [xx] a", 2..5), None);
    assert_eq!(toggle_task("- [ä] a", 2..5), None);
    #[allow(clippy::reversed_empty_ranges)]
    let backwards = 5..2;
    assert_eq!(toggle_task("- [ ] a", backwards), None);
}

#[test]
fn apply_handles_multibyte_and_clamps() {
    use lmte_edit::{EditResult, Replace};
    let r = EditResult {
        replacements: vec![
            Replace {
                range: 0..1,
                text: "A".into(),
            },
            Replace {
                range: 2..2,
                text: "ß".into(),
            },
            Replace {
                range: 3..9,
                text: "!".into(),
            },
        ],
        selection: None,
    };
    assert_eq!(r.apply("äö日本"), "Aöß日!");
    assert_eq!(EditResult::default().apply("x"), "x");
    assert!(EditResult::default().is_empty());
}
