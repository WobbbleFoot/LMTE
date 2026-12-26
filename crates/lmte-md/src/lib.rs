//! Markdown → [`lmte_model::Document`].
//!
//! Wraps pulldown-cmark (0.13.6+, explicit options, never `Options::all()`,
//! no wikilinks, no heading attributes) and turns its offset iterator into
//! character-offset spans, reveal groups, drawn decorations and side tables.
//! Also holds the linkifier for bare URLs, which pulldown-cmark reports as text.
//!
//! # What the document contains
//!
//! Enabled syntax: CommonMark plus GFM tables, strikethrough, task lists, callouts
//! (`> [!NOTE]` …) and YAML frontmatter. Footnotes, math, raw HTML and smart
//! punctuation produce no spans (literal text). `[^label]` references and `[^label]:`
//! definitions stay plain even when they would form a CommonMark reference link.
//!
//! Block roles are emitted per line, one value per line and per category, for the
//! innermost construct: `Quote(depth)` or `Callout(kind)` (depth counts every
//! enclosing blockquote, callouts included); `ListItem(depth)` (depth counts enclosing
//! lists); and one leaf role (`Heading`, `CodeBlock`, `Frontmatter`, `TableRow`,
//! `HorizontalRule`). Consecutive lines with the same role in one top-level block share
//! one span. Line-based decorations (`QuoteBar`, `CalloutBar`, `Rule`, `TableGrid`)
//! use the same whole-line ranges (start of the first line to after the last line
//! break); `Bullet` and `TaskBox` cover the marker characters.
//!
//! Reveal groups: inline constructs (emphasis, code, links, images, escapes, the
//! backslash of a hard break) trigger on the whole construct; block markers (ATX `#`
//! runs and closing `#`s, list markers, `>` markers, callout `[!`/`]`, bullets, task
//! boxes, rule characters, table pipes and delimiter rows) trigger on their line, line
//! break excluded; fence, frontmatter and setext-underline lines trigger on the whole
//! construct. Every `Hidden` span has a group; `Transparent` markers have one too, so
//! the view can reveal them; `Muted` text (ordered-list numbers, reference
//! definitions) has none. `Hidden` and `Transparent` spans never overlap each other.
//!
//! Whole hidden lines: fence lines, frontmatter delimiters and setext underlines are
//! `Hidden` from their first character through their line break (container markers on
//! those lines are hidden by their own spans), so they collapse. List indentation is
//! left as typed; only the marker is styled.
//!
//! Only a YAML block that starts at offset 0 is frontmatter; further down, `---` is
//! a rule (or a setext underline), whatever follows it. Email autolinks get a
//! `mailto:` destination; `www.` bare URLs get `http://`.
//!
//! Caps: a quote or list nested deeper than [`ParseOptions::max_depth`] (quotes and
//! lists counted together) produces no spans or side-table entries of its own; its
//! lines keep the roles of the deepest rendered container around them, and
//! [`Document::depth_capped`] is set. A table with more rows (header plus body) or
//! cells than the caps is `oversized`: it keeps its `TableRow`/`TableHeader` roles,
//! inline styles and row data, but gets no `TableGrid` and no transparent pipes or
//! delimiter row, so its source stays readable.
//!
//! Blocks: one [`lmte_model::BlockSpan`] per top-level block and per top-level
//! reference definition, in order, on whole lines, with trailing blank lines left out.
//! A long top-level list gives one per top-level item
//! ([`ParseOptions::split_list_bytes`]), and any other long block several, its
//! parts ([`ParseOptions::split_block_bytes`]), cut where no item crosses; parts
//! touch, and their block roles and quote bars are cut with them.
//! Every span, reveal group, decoration and side-table entry (code block contents
//! included) lies inside a block, so the view can store each relative to its block
//! ([`lmte_model::BlockDoc`]); an empty one may sit at a block's end. The hash covers
//! the block's source bytes and everything inside it relative to the block start
//! (group triggers by range, not by id), and is never
//! [`lmte_model::BlockSpan::NO_HASH`].

mod build;
mod chars;
mod lines;
mod linkify;

use lmte_model::Document;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Limits that keep hostile input bounded. Content beyond them renders as plain
/// text or as unaligned source; the parse itself never fails because of them.
#[derive(Clone, Debug)]
pub struct ParseOptions {
    /// Container nesting (quotes + lists) beyond this renders as plain text.
    pub max_depth: usize,
    /// Tables with more rows are marked `oversized`.
    pub max_table_rows: usize,
    /// Tables with more cells are marked `oversized`.
    pub max_table_cells: usize,
    /// A top-level list longer than this many bytes is stored as one block
    /// per top-level item instead of one block for the whole list, so an
    /// edit in it maps, hashes and re-diffs that item only (a 1 MB changelog
    /// written as one list cost 2 ms per keystroke to map and 13 ms per
    /// parse result to re-diff as one block).
    pub split_list_bytes: usize,
    /// A top-level block (or a top-level item of a split list) longer than
    /// this many bytes is stored as several blocks, *parts*, cut at line
    /// starts that no item crosses: a 1 MB quote, paragraph or oversized
    /// table, as one block, cost a keystroke a mapping of all of it and a
    /// parse result a re-diff of all of it. The cuts depend on the lines'
    /// own text (see `build::Builder::choose_cuts`), so an edit moves only
    /// the cuts next to it. Quote and callout bars are cut into one piece
    /// per part and an oversized table into one table per part; a code
    /// block, a table drawn as a grid and any other item that spans lines
    /// is never cut.
    pub split_block_bytes: usize,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            max_depth: 32,
            max_table_rows: 2_000,
            max_table_cells: 20_000,
            split_list_bytes: 16 * 1024,
            split_block_bytes: 16 * 1024,
        }
    }
}

/// The parser panicked. The caller forces the tab into Syntax view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsePanicked;

/// Parse `src` (the whole buffer text). Panics inside pulldown-cmark or LMTE's
/// own mapping are caught and reported as [`ParsePanicked`].
pub fn parse(src: &str, opts: &ParseOptions) -> Result<Document, ParsePanicked> {
    catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        tests::maybe_panic();
        build::build(src, opts)
    }))
    .map_err(|_| ParsePanicked)
}

/// Bare-URL finder (GFM extended autolinks): `http://`, `https://` and `www.`
/// URLs in a run of plain text. Returns byte ranges into `text`, with trailing
/// punctuation trimmed and parentheses balanced as GFM specifies.
pub fn find_bare_urls(text: &str) -> Vec<Range<usize>> {
    linkify::find(text, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static FORCE_PANIC: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn maybe_panic() {
        if FORCE_PANIC.with(Cell::get) {
            panic!("forced test panic inside the mapping");
        }
    }

    #[test]
    fn panic_inside_mapping_is_contained() {
        FORCE_PANIC.with(|f| f.set(true));
        let r = parse("# hi", &ParseOptions::default());
        FORCE_PANIC.with(|f| f.set(false));
        assert_eq!(r, Err(ParsePanicked));
        // The next parse on the same thread works normally.
        assert!(parse("# hi", &ParseOptions::default()).is_ok());
    }

    #[test]
    fn parser_options_are_the_safe_set() {
        use pulldown_cmark::Options;
        let o = build::options();
        let want = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM;
        assert_eq!(o, want);
        for bad in [
            Options::ENABLE_WIKILINKS,
            Options::ENABLE_HEADING_ATTRIBUTES,
            Options::ENABLE_FOOTNOTES,
            Options::ENABLE_OLD_FOOTNOTES,
            Options::ENABLE_MATH,
            Options::ENABLE_SMART_PUNCTUATION,
            Options::ENABLE_YAML_STYLE_METADATA_BLOCKS,
            Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS,
            Options::ENABLE_DEFINITION_LIST,
            Options::ENABLE_SUPERSCRIPT,
            Options::ENABLE_SUBSCRIPT,
        ] {
            assert!(!o.intersects(bad), "{bad:?} must stay off");
        }
    }
}
