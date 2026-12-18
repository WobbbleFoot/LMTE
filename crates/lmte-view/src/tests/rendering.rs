use super::*;
use crate::ViewMode;

#[test]
fn no_lmte_tag_ever_uses_invisible() {
    gtk::test_synced(|| {
        let f = Fixture::new(&sample_doc());
        f.wait_idle();
        // Reveal something too, so the Dim tag exists.
        f.place(f.offset_of("bold**") + 1);
        f.wait_idle();
        let table = f.buf().tag_table();
        let mut lmte = 0;
        table.foreach(|tag| {
            assert!(
                !tag.is_invisible_set() && !tag.is_invisible(),
                "tag {:?} uses invisible",
                tag.name()
            );
            if tag.name().is_some_and(|n| n.starts_with("lmte:")) {
                lmte += 1;
            }
        });
        assert!(lmte > 15, "expected many LMTE tags, got {lmte}");
        // Every role the sample needs got a tag.
        for role in [
            Role::Hidden,
            Role::Transparent,
            Role::Strong,
            Role::Emphasis,
            Role::Strikethrough,
            Role::InlineCode,
            Role::Link,
            Role::Heading(1),
            Role::Heading(2),
            Role::Quote(1),
            Role::CodeBlock,
            Role::Frontmatter,
            Role::ListItem(1),
            Role::TableRow,
            Role::TableHeader,
        ] {
            assert!(
                !f.tag_ranges(TagKind::Role(role)).is_empty(),
                "{role:?} is not applied anywhere"
            );
        }
        f.assert_model_matches("sample");
    });
}

#[test]
fn markers_are_hidden_and_revealed_dimmed_at_the_caret() {
    gtk::test_synced(|| {
        let f = Fixture::new("intro line\n\nSome **bold** text\n\n# Title here\n");
        f.wait_idle();
        let star = f.offset_of("**bold");
        assert!(f.kinds_at(star).contains(&TagKind::Role(Role::Hidden)));
        assert!(f.kinds_at(star + 2).contains(&TagKind::Role(Role::Strong)));
        let hash = f.offset_of("# Title");
        assert!(f.kinds_at(hash).contains(&TagKind::Role(Role::Hidden)));
        assert!(
            f.kinds_at(hash + 2)
                .contains(&TagKind::Role(Role::Heading(1)))
        );
        // Caret inside the bold span: its markers show dimmed, not hidden.
        f.place(star + 4);
        f.wait_idle();
        let k = f.kinds_at(star);
        assert!(k.contains(&TagKind::Dim), "{k:?}");
        assert!(!k.contains(&TagKind::Role(Role::Hidden)), "{k:?}");
        let close = f.offset_of("** text");
        assert!(f.kinds_at(close).contains(&TagKind::Dim));
        // The heading marker is still hidden.
        assert!(f.kinds_at(hash).contains(&TagKind::Role(Role::Hidden)));
        f.assert_model_matches("bold revealed");
        // Caret on the heading line: its `# ` shows, the bold hides again.
        f.place(hash + 5);
        f.wait_idle();
        assert!(f.kinds_at(hash).contains(&TagKind::Dim));
        assert!(f.kinds_at(hash + 1).contains(&TagKind::Dim));
        assert!(f.kinds_at(star).contains(&TagKind::Role(Role::Hidden)));
        assert!(!f.kinds_at(star).contains(&TagKind::Dim));
        f.assert_model_matches("heading revealed");
        // Back to the first line: nothing revealed.
        f.place(0);
        f.wait_idle();
        assert!(f.tag_ranges(TagKind::Dim).is_empty());
        f.assert_model_matches("nothing revealed");
    });
}

#[test]
fn typing_inside_styled_text_keeps_style_but_never_hides_the_new_character() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "# Heading words\n\nsome **bold words** here\n\nan `inline code` bit\n\n```\nfn body() {}\n```\n\n> quoted words\n",
        );
        f.wait_idle();
        let cases: [(&str, usize, Role); 5] = [
            ("Heading words", 3, Role::Heading(1)),
            ("bold words", 3, Role::Strong),
            ("inline code", 3, Role::InlineCode),
            ("fn body", 3, Role::CodeBlock),
            ("quoted words", 3, Role::Quote(1)),
        ];
        for (needle, k, role) in cases {
            let at = f.offset_of(needle) + k;
            f.place(at);
            f.wait_idle();
            f.buf().insert_interactive_at_cursor("Z", true);
            // Only the pre-redraw idle runs; the debounce has not fired.
            spin_now();
            let kinds = f.kinds_at(at);
            assert!(kinds.contains(&TagKind::Role(role)), "{needle}: {kinds:?}");
            for bad in [
                TagKind::Role(Role::Hidden),
                TagKind::Role(Role::Transparent),
                TagKind::Dim,
            ] {
                assert!(!kinds.contains(&bad), "{needle}: new char has {bad:?}");
            }
            f.assert_model_matches(needle);
            f.wait_idle();
            f.assert_model_matches(needle);
        }
    });
}

#[test]
fn typing_inside_a_revealed_marker_is_not_dimmed_or_hidden() {
    gtk::test_synced(|| {
        let f = Fixture::new("one **two** three\n");
        f.wait_idle();
        let open = f.offset_of("**two");
        f.place(open + 1); // between the two stars, which are revealed
        f.wait_idle();
        assert!(f.kinds_at(open).contains(&TagKind::Dim));
        f.buf().insert_interactive_at_cursor("*", true);
        spin_now();
        let kinds = f.kinds_at(open + 1);
        assert!(!kinds.contains(&TagKind::Dim), "{kinds:?}");
        assert!(!kinds.contains(&TagKind::Role(Role::Hidden)), "{kinds:?}");
        f.assert_model_matches("after typing in a marker");
        f.wait_idle();
        f.assert_model_matches("after the re-parse");
    });
}

#[test]
fn pasting_a_heading_line_into_a_paragraph_leaves_no_stray_tags() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Big Title\n\nplain paragraph text here\n");
        f.wait_idle();
        let b = f.buf();
        let hs = f.offset_of("# Big");
        let he = f.offset_of("\n\nplain");
        let at = f.offset_of("text here");
        // Copy the heading line (with its Heading, Hidden and maybe Dim tags)
        // into the paragraph, the way an in-buffer paste or drag does.
        let mut dst = b.iter_at_offset(at as i32);
        b.insert_range(
            &mut dst,
            &b.iter_at_offset(hs as i32),
            &b.iter_at_offset(he as i32),
        );
        spin_now();
        let len = he - hs;
        for o in at..at + len {
            let kinds = f.kinds_at(o);
            assert!(
                !kinds.iter().any(|k| matches!(
                    k,
                    TagKind::Role(Role::Heading(_) | Role::Hidden | Role::Transparent)
                        | TagKind::Dim
                )),
                "offset {o}: {kinds:?}"
            );
        }
        f.assert_model_matches("after insert_range");
        f.wait_idle();
        f.assert_model_matches("after re-parse");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

#[test]
fn bold_text_dragged_into_a_code_block_and_undo_inside_a_heading() {
    gtk::test_synced(|| {
        let f = Fixture::new("# Heading with words\n\nsome **bold** here\n\n```\ncode line\n```\n");
        f.wait_idle();
        let b = f.buf();
        // A drag of "**bold**" into the code block: insert_range_interactive.
        let s = f.offset_of("**bold**");
        let e = s + "**bold**".len();
        let at = f.offset_of("code line") + 4;
        let mut dst = b.iter_at_offset(at as i32);
        assert!(b.insert_range_interactive(
            &mut dst,
            &b.iter_at_offset(s as i32),
            &b.iter_at_offset(e as i32),
            true
        ));
        spin_now();
        f.assert_model_matches("after drag");
        for o in at..at + 8 {
            let k = f.kinds_at(o);
            assert!(!k.contains(&TagKind::Role(Role::Strong)), "{o}: {k:?}");
            assert!(!k.contains(&TagKind::Role(Role::Hidden)), "{o}: {k:?}");
        }
        f.wait_idle();
        f.assert_model_matches("after drag re-parse");
        // A deletion inside the heading, undone.
        let hs = f.offset_of("with words");
        b.begin_user_action();
        b.delete(
            &mut b.iter_at_offset(hs as i32),
            &mut b.iter_at_offset(hs as i32 + 5),
        );
        b.end_user_action();
        f.wait_idle();
        b.undo();
        spin_now();
        f.assert_model_matches("after undo");
        f.wait_idle();
        f.assert_model_matches("after undo re-parse");
        let fresh = Fixture::new(&f.text());
        fresh.place(f.imp().caret());
        fresh.wait_idle();
        assert_eq!(f.decoration(), fresh.decoration());
    });
}

/// About 300 KB of agent-style Markdown.
fn big_doc() -> String {
    let unit = "## Section heading\n\nA paragraph with **bold**, *italic*, `code` and a [link](https://example.com/p).\n\
- [ ] a task item\n- [x] done item\n  - nested bullet\n\n> quoted **text**\n\n```sh\necho hi\n```\n\n\
| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n";
    let mut s = String::from("# Big document\n\n");
    while s.len() < 300 * 1024 {
        s.push_str(unit);
    }
    s
}

#[test]
fn iter_at_location_on_every_line_of_a_large_decorated_document() {
    gtk::test_synced(|| {
        let f = Fixture::new(&big_doc());
        f.view.set_pixels_above_lines(1);
        f.wait_idle();
        assert_eq!(f.view.mode(), ViewMode::Formatted);
        // The whole document is decorated: the last heading's marker is hidden.
        let t = f.text();
        let last = t.rfind("## Section").expect("heading");
        let last = t[..last].chars().count();
        assert!(f.kinds_at(last).contains(&TagKind::Role(Role::Hidden)));
        let b = f.buf();
        let tv: &gtk::TextView = f.view.upcast_ref();
        let lines = b.line_count();
        assert!(lines > 8_000, "{lines} lines");
        let mut collapsed = 0;
        for l in 0..lines {
            let it = b.iter_at_line(l).expect("line");
            let (y, h) = tv.line_yrange(&it);
            if h <= 3 {
                collapsed += 1;
            }
            for yy in [y, y + h / 2, (y + h - 1).max(y)] {
                for x in [0, 30, 400, 790, 5000] {
                    let _ = tv.iter_at_location(x, yy);
                    let _ = tv.iter_at_position(x, yy);
                }
            }
        }
        // Fence lines collapse (only pixels-below-lines is left of them).
        assert!(collapsed > 1_000, "{collapsed} collapsed lines");
        f.assert_model_matches("300 KB");
    });
}

#[test]
fn copy_puts_raw_markdown_on_the_clipboard() {
    gtk::test_synced(|| {
        let src = "Some **bold** and [a link](https://example.com/x) and `code`\n# Head\n";
        let f = Fixture::new(src);
        f.wait_idle();
        // Reveal part of it, so Dim is in the selection too.
        f.place(f.offset_of("bold") + 1);
        f.wait_idle();
        let b = f.buf();
        let s = f.offset_of("**bold");
        let e = f.offset_of(" and `code`");
        b.select_range(&b.iter_at_offset(s as i32), &b.iter_at_offset(e as i32));
        let clip = f.view.clipboard();
        b.copy_clipboard(&clip);
        let got = glib::MainContext::default()
            .block_on(clip.read_text_future())
            .expect("clipboard read")
            .map(|g| g.to_string());
        assert_eq!(
            got.as_deref(),
            Some("**bold** and [a link](https://example.com/x)")
        );
        assert_eq!(f.text(), src);
    });
}

#[test]
fn table_columns_line_up() {
    gtk::test_synced(|| {
        let f = Fixture::new(
            "intro\n\n| Name | Value | Note |\n|------|------:|------|\n| a | 1 | x |\n| a much longer name | 22 | yy |\n| b | 333333 | z |\n\nafter\n",
        );
        f.wait_idle();
        let imp = f.imp();
        let (rows, state) = {
            let eng = imp.eng.borrow();
            let doc = eng.doc.as_ref().expect("doc");
            assert_eq!(doc.table_count(), 1);
            let t = doc.table(0).expect("table");
            let st = eng.tables.states().into_iter().find(|s| s.range == t.range);
            (t.rows, st)
        };
        let st = state.expect("table was padded");
        assert_eq!(st.mode, crate::engine::TableMode::Aligned);
        assert!(!st.anchors.is_empty());
        let tv: &gtk::TextView = f.view.upcast_ref();
        let b = f.buf();
        let x = |off: usize| {
            tv.cursor_locations(Some(&b.iter_at_offset(off as i32)))
                .0
                .x()
        };
        // Pipe k of every row sits at the same x (within one pixel). The
        // delimiter row is shrunk and drawn over (its lines come from the
        // rows around it), so its own pipes are left where they fall.
        let n = rows[0].pipes.len();
        for k in 0..n {
            let xs: Vec<i32> = rows
                .iter()
                .filter(|r| !r.delimiter)
                .map(|r| x(r.pipes[k]))
                .collect();
            let (lo, hi) = (xs.iter().min().unwrap(), xs.iter().max().unwrap());
            assert!(hi - lo <= 1, "pipe {k}: {xs:?}");
        }
        // Rows never wrap and the header is bold.
        assert!(!f.tag_ranges(TagKind::Role(Role::TableRow)).is_empty());
        assert!(!f.tag_ranges(TagKind::Role(Role::TableHeader)).is_empty());
        f.assert_model_matches("table");
        // Typing in a cell holds the widths, then re-pads.
        let at = f.offset_of("| a | 1") + 2;
        f.place(at);
        f.buf()
            .insert_interactive_at_cursor("WWWWWWWWWWWWWWWWWWWWWWWWW", true);
        f.wait_idle();
        let rows = {
            let eng = imp.eng.borrow();
            eng.doc.as_ref().expect("doc").table(0).expect("table").rows
        };
        for k in 0..n {
            let xs: Vec<i32> = rows
                .iter()
                .filter(|r| !r.delimiter)
                .map(|r| x(r.pipes[k]))
                .collect();
            let (lo, hi) = (xs.iter().min().unwrap(), xs.iter().max().unwrap());
            assert!(hi - lo <= 1, "after edit, pipe {k}: {xs:?}");
        }
        // The pool counts match the anchors in use.
        let used: usize = imp
            .eng
            .borrow()
            .tables
            .states()
            .iter()
            .map(|t| t.anchors.len())
            .sum();
        let counted: usize =
            imp.with_tags(|t| t.pad_tags().iter().map(|(u, _)| t.pad_count(*u)).sum());
        assert_eq!(used, counted);
        assert!(imp.with_tags(|t| t.pad_pool_len()) <= crate::tags::PAD_POOL_CAP);
    });
}

#[test]
fn a_table_wider_than_the_column_is_shown_as_wrapping_source() {
    gtk::test_synced(|| {
        let wide = "x".repeat(90);
        let f = Fixture::sized(
            &format!("| a | b |\n|---|---|\n| {wide} | {wide} |\n"),
            500,
            400,
        );
        f.wait_idle();
        let imp = f.imp();
        assert!(imp.eng.borrow().source_tables.contains(&0));
        assert!(!f.tag_ranges(TagKind::TableMono).is_empty());
        // Pipes are shown (dimmed), not transparent.
        let p = f.offset_of("| b");
        assert!(f.kinds_at(p).contains(&TagKind::Dim));
        assert!(!f.kinds_at(p).contains(&TagKind::Role(Role::Transparent)));
        f.assert_model_matches("source table");
    });
}

/// Padding a wide table leaves and re-enters source mode, which changes the
/// reveal and resets the block hash. If the pad state were keyed on the block
/// hash, the table would never look current again: every post pass that ran
/// out of budget (several tables, a slow machine, a debug build) started over
/// with it and the view never became idle (seen on a 1 MB file).
#[test]
fn padded_tables_stay_current_once_the_view_is_idle() {
    gtk::test_synced(|| {
        let wide = "x".repeat(90);
        let wide_table = format!("| a | b |\n|---|---|\n| {wide} | {wide} |\n");
        let narrow = "| k | v |\n|---|--:|\n| one | 1 |\n";
        let f = Fixture::sized(
            &format!("{wide_table}\ntext\n\n{narrow}\n{wide_table}\nend\n"),
            500,
            400,
        );
        f.wait_idle();
        let imp = f.imp();
        assert!(imp.eng.borrow().source_tables.contains(&0));
        assert!(imp.eng.borrow().source_tables.contains(&2));
        let reveals = imp.counters.get().2;
        // Nothing changed: a post pass with no time budget finds no work.
        for i in 0..3 {
            assert!(
                !imp.run_post(Duration::ZERO),
                "pass {i}: an unchanged table was padded again"
            );
        }
        assert_eq!(imp.counters.get().2, reveals, "the reveal changed");
        // An edit inside a table still makes it pad again.
        let p = f.offset_of("| one") + 2;
        f.place(p);
        f.buf().insert_interactive_at_cursor("z", true);
        f.place(f.text().chars().count());
        f.wait_idle();
        assert!(f.text().contains("| zone |"));
        assert!(!imp.run_post(Duration::ZERO));
        f.assert_model_matches("after the edit");
    });
}

/// Every table is padded in the end, not only those near the viewport: a
/// wide table never padded keeps its no-wrap rows, so one far down a
/// word-wrapped document gave the whole view a horizontal scrollbar.
#[test]
fn a_wide_table_far_below_the_viewport_does_not_scroll_the_view_sideways() {
    gtk::test_synced(|| {
        let wide = "x".repeat(120);
        let filler: String = (0..2000)
            .map(|i| format!("Paragraph {i} with some ordinary words in it.\n\n"))
            .collect();
        let text = format!("# Top\n\n{filler}| a | b |\n|---|---|\n| {wide} | {wide} |\n");
        let f = Fixture::sized(&text, 600, 400);
        f.wait_idle();
        let imp = f.imp();
        let far = imp
            .eng
            .borrow()
            .doc
            .as_ref()
            .map(|d| d.table_count())
            .unwrap_or(0);
        assert_eq!(far, 1);
        assert!(
            imp.eng.borrow().source_tables.contains(&0),
            "the far table was never measured"
        );
        let h = f.sw.hadjustment();
        assert!(
            h.upper() <= h.page_size() + 1.0,
            "horizontal overflow: upper {} > page {}",
            h.upper(),
            h.page_size()
        );
        f.assert_model_matches("far table");
    });
}

/// The `|---|` row of a drawn table is shrunk, so the header rule drawn
/// through it sits between header and body instead of a blank line; the row
/// the caret is on shows its markers at full size, and a table shown as
/// source keeps every line as it is.
#[test]
fn a_drawn_tables_delimiter_row_is_shrunk_except_at_the_caret() {
    gtk::test_synced(|| {
        let wide = "x".repeat(90);
        let text = format!(
            "| Name | Value |\n|------|------:|\n| a | 1 |\n\ntext\n\n| a | b |\n|---|---|\n| {wide} | {wide} |\n"
        );
        let f = Fixture::sized(&text, 500, 400);
        f.place(f.offset_of("text"));
        f.wait_idle();
        let tv: &gtk::TextView = f.view.upcast_ref();
        let b = f.buf();
        let height = |needle: &str| {
            tv.line_yrange(&b.iter_at_offset(f.offset_of(needle) as i32))
                .1
        };
        let delim = height("|------|");
        let body = height("| a | 1 |");
        assert!(
            f64::from(delim) < 0.6 * f64::from(body),
            "delimiter row {delim} px, body row {body} px"
        );
        assert!(
            f.kinds_at(f.offset_of("|------|"))
                .contains(&TagKind::DelimRow)
        );
        // The wide table is source: its delimiter row is left alone.
        assert!(f.imp().eng.borrow().source_tables.contains(&1));
        assert!(
            !f.kinds_at(f.offset_of("|---|---|"))
                .contains(&TagKind::DelimRow)
        );
        f.assert_model_matches("shrunk delimiter row");
        // The caret on the delimiter row: full size, markers dimmed.
        f.place(f.offset_of("|------|") + 2);
        f.wait_idle();
        let p = f.offset_of("|------|") + 2;
        assert!(!f.kinds_at(p).contains(&TagKind::DelimRow));
        assert!(f.kinds_at(p).contains(&TagKind::Dim));
        assert!(height("|------|") >= body - 1);
        // It has no pads, so at full size its pipes stay inside the table.
        let last_pipe_x = |needle: &str| {
            let line_start = f.offset_of(needle);
            let line = &f.text()[f.text().char_indices().nth(line_start).unwrap().0..];
            let end = line_start + line.chars().take_while(|c| *c != '\n').count();
            tv.cursor_locations(Some(&b.iter_at_offset(end as i32)))
                .0
                .x()
        };
        assert!(
            last_pipe_x("|------|") <= last_pipe_x("| a | 1 |") + 1,
            "the revealed delimiter row sticks out of the table"
        );
        let pads_on_delim = f.imp().eng.borrow().tables.states()[0]
            .anchors
            .iter()
            .filter(|(o, _)| {
                let s = f.offset_of("|------|");
                *o >= s && *o < s + 16
            })
            .count();
        assert_eq!(pads_on_delim, 0, "pads on the delimiter row");
        f.assert_model_matches("caret on the delimiter row");
        // Typing a dash on it: the new character never comes out shrunk.
        f.buf().insert_interactive_at_cursor("-", true);
        spin_now();
        assert!(!f.kinds_at(p).contains(&TagKind::DelimRow));
        f.place(f.text().chars().count());
        f.wait_idle();
        assert!(
            f.kinds_at(f.offset_of("|-------|"))
                .contains(&TagKind::DelimRow)
        );
        f.assert_model_matches("after typing in the delimiter row");
    });
}

/// A width change re-pads every table once, then the work ends even when
/// each post pass runs out of budget after one table (many tables, a slow
/// machine): a pass must never start over from the first table.
#[test]
fn a_resize_repads_every_table_once_and_then_stops() {
    gtk::test_synced(|| {
        let wide = "x".repeat(90);
        let mut text = String::new();
        for i in 0..6 {
            text.push_str(&format!(
                "| k{i} | v |\n|---|--:|\n| one | {i} |\n\npara {i}\n\n"
            ));
            text.push_str(&format!("| a | b |\n|---|---|\n| {wide} | {wide} |\n\n"));
        }
        let f = Fixture::sized(&text, 500, 400);
        f.wait_idle();
        let imp = f.imp();
        let n = imp.eng.borrow().tables.len();
        assert_eq!(n, 12, "every table was padded");
        assert!(!imp.run_post(Duration::ZERO), "nothing to do when idle");
        imp.repad_after_resize();
        let mut passes = 0;
        while imp.run_post(Duration::ZERO) {
            passes += 1;
            assert!(passes <= n + 1, "the re-pad never ends ({passes} passes)");
        }
        assert!(passes >= 1, "the resize re-padded nothing");
        assert!(!imp.run_post(Duration::ZERO));
        assert_eq!(imp.eng.borrow().tables.len(), n);
        f.wait_idle();
        f.assert_model_matches("after the resize re-pad");
    });
}

#[test]
fn fenced_code_is_highlighted_for_its_language() {
    gtk::test_synced(|| {
        let f = Fixture::new("text\n\n```rust\nfn main() { let x = \"s\"; }\n```\n");
        f.wait_idle();
        let at = f.offset_of("fn main");
        let hl = f.kinds_at(at).iter().any(|k| matches!(k, TagKind::Hl(_)));
        assert!(hl, "keyword not highlighted: {:?}", f.kinds_at(at));
        // Plain text outside is not.
        assert!(!f.kinds_at(0).iter().any(|k| matches!(k, TagKind::Hl(_))));
    });
}

#[test]
fn scroll_to_anchor_uses_github_slugs() {
    gtk::test_synced(|| {
        let f =
            Fixture::new("# Intro\n\ntext\n\n## Getting *Started*\n\nmore\n\n## Intro\n\nend\n");
        f.wait_idle();
        assert!(f.view.scroll_to_anchor("getting-started"));
        assert_eq!(f.imp().caret(), f.offset_of("## Getting"));
        assert!(f.view.scroll_to_anchor("intro-1"));
        assert_eq!(f.imp().caret(), f.offset_of("## Intro"));
        assert!(f.view.scroll_to_anchor("#intro"));
        assert_eq!(f.imp().caret(), 0);
        assert!(!f.view.scroll_to_anchor("nope"));
        // Also in Syntax view (parsed on demand).
        f.view.set_prefer_formatted(false);
        assert!(f.view.scroll_to_anchor("getting-started"));
        assert_eq!(f.imp().caret(), f.offset_of("## Getting"));
    });
}

#[test]
fn a_small_file_is_decorated_before_the_first_paint() {
    gtk::test_synced(|| {
        // No main-loop iteration between set_text and the check.
        let f = Fixture::new("# Title\n\nSome **bold** text\n");
        let hash = f.offset_of("# Title");
        let star = f.offset_of("**bold");
        assert!(f.kinds_at(hash).contains(&TagKind::Role(Role::Heading(1))));
        // The caret is at the start, on the heading line: its marker is revealed.
        assert!(f.kinds_at(hash).contains(&TagKind::Dim));
        assert!(f.kinds_at(star).contains(&TagKind::Role(Role::Hidden)));
        f.assert_model_matches("right after set_text");
    });
}

/// Hidden markers that hold characters the body font lacks (an emoji in a
/// fence info string, a link destination or a link title) must not make
/// Pango load a bitmap colour-emoji font at size 0: that raised
/// `pango_font_description_set_size: assertion 'size >= 0' failed`, which
/// aborts the app under `G_DEBUG=fatal-criticals`. Revealing them (Dim, full
/// size) must not either.
#[test]
fn hidden_emoji_raise_no_criticals() {
    gtk::test_synced(|| {
        let guard = LogGuard::new();
        let cases = [
            "```🙂\ncode\n```\n",
            "[t](https://e.x/🙂) after\n",
            "[t](https://e.x/a \"🚀 launch\") after\n",
            "```漢字\ncode\n```\n",
            "# 🙂 heading\n\n**🙂** and `🙂` and \\🙂\n",
        ];
        for case in cases {
            // The caret starts on the intro line, outside every construct.
            let text = format!("intro\n\n{case}");
            let text = text.as_str();
            let f = Fixture::new(text);
            f.wait_idle();
            // The marker really is shrunk (the case reaches the shrink tag).
            assert!(
                !f.tag_ranges(TagKind::Role(Role::Hidden)).is_empty(),
                "{text:?}: nothing hidden"
            );
            // Reveal every group in turn, then hide again.
            for off in 0..text.chars().count() {
                f.place(off);
                spin_now();
            }
            f.place(0);
            f.wait_idle();
            assert_eq!(guard.count(), 0, "{text:?}: GLib criticals or warnings");
            f.assert_model_matches(text);
        }
        let hidden = Fixture::new("x").imp().with_tags(|t| t.role(Role::Hidden));
        assert_eq!(hidden.scale(), 0.0, "the shrink tag keeps scale 0");
        assert!(!hidden.is_fallback(), "no font fallback for shrunk text");
    });
}

/// Copy in one tab and paste in another: GTK pastes in-process from the
/// source buffer and copies its tags, but each tab has its own tag table.
/// The pasted text must come out with no hiding tag and no stray LMTE tag,
/// raise no GLib criticals, and decorate like a fresh document once idle.
#[test]
fn pasting_from_another_tab_leaves_no_stray_tags() {
    gtk::test_synced(|| {
        let guard = LogGuard::new();
        let a = Fixture::new("# Heading A\n\nSome **bold** and `code` text\n\n- [ ] task\n");
        let bf = Fixture::new("plain target paragraph\n");
        a.wait_idle();
        bf.wait_idle();
        let ab = a.buf();
        ab.select_range(&ab.start_iter(), &ab.end_iter());
        let clip = a.view.clipboard();
        ab.copy_clipboard(&clip);
        let at = bf.offset_of("target");
        bf.place(at);
        let before = bf.text();
        bf.view.emit_paste_clipboard();
        // Check what the paste itself leaves (after the pre-redraw idle),
        // before the debounced re-parse decorates the new text properly.
        let c = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while bf.text() == before && Instant::now() < end {
            if !c.iteration(false) {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        while c.iteration(false) {}
        assert_eq!(bf.imp().counters.get().0, 1, "a re-parse ran already");
        let pasted = a.text().chars().count();
        assert!(bf.text().contains("# Heading A"), "{:?}", bf.text());
        for o in at..at + pasted {
            let k = bf.kinds_at(o);
            assert!(
                !k.iter().any(|k| k.is_hiding()),
                "offset {o} {:?}: {k:?}",
                bf.text().chars().nth(o)
            );
        }
        bf.assert_model_matches("after the cross-tab paste");
        bf.wait_idle();
        bf.assert_model_matches("after the re-parse");
        let fresh = Fixture::new(&bf.text());
        fresh.place(bf.imp().caret());
        fresh.wait_idle();
        assert_eq!(bf.decoration(), fresh.decoration());

        // The same tab: GTK's real paste path copies the source range's
        // tags (Heading, Hidden, Dim) through apply-tag.
        let s = a.offset_of("# Heading");
        let e = a.offset_of("\n\nSome");
        ab.select_range(&ab.iter_at_offset(s as i32), &ab.iter_at_offset(e as i32));
        ab.copy_clipboard(&clip);
        let at = a.offset_of("code` text") + 5;
        a.place(at);
        let before = a.text();
        let runs = a.imp().counters.get().0;
        a.view.emit_paste_clipboard();
        let c = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while a.text() == before && Instant::now() < end {
            if !c.iteration(false) {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        while c.iteration(false) {}
        assert_eq!(a.imp().counters.get().0, runs, "a re-parse ran already");
        assert!(a.text().contains("code`# Heading A text"), "{:?}", a.text());
        for o in at..at + (e - s) {
            let k = a.kinds_at(o);
            assert!(
                !k.iter()
                    .any(|k| k.is_hiding() || matches!(k, TagKind::Role(Role::Heading(_)))),
                "same tab, offset {o}: {k:?}"
            );
        }
        a.assert_model_matches("after the same-tab paste");
        a.wait_idle();
        let fresh = Fixture::new(&a.text());
        fresh.place(a.imp().caret());
        fresh.wait_idle();
        assert_eq!(a.decoration(), fresh.decoration());
        assert_eq!(guard.count(), 0, "GLib criticals or warnings");
    });
}

/// The default code font list names no patched Nerd Font build: fontconfig
/// does not match those to "JetBrains Mono", and naming one mapped its 10 MB
/// file (DECISIONS.md, 2026-12-17). The app passes the same list.
#[test]
fn the_default_code_fonts_name_no_nerd_font() {
    let a = crate::Appearance::default();
    assert!(!a.mono_family.contains("Nerd"), "{}", a.mono_family);
    assert_eq!(a.mono_family, "JetBrains Mono, Noto Sans Mono, monospace");
}
