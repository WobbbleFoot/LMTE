//! pulldown-cmark events → [`Document`].
//!
//! One pass over `into_offset_iter()` with an explicit frame stack (never recursion
//! over nesting depth). Everything is collected in byte offsets and converted to
//! character offsets at the end, through [`CharIndex`] (OffsetMaps over short slices).
//!
//! pulldown-cmark does not report container markers (`>` on continuation lines, list
//! markers, fence lines), so line-level work is done from a per-line table filled while
//! the events of a top-level block arrive, and flushed when that block ends.

use crate::ParseOptions;
use crate::chars::CharIndex;
use crate::lines::Lines;
use crate::linkify;
use lmte_model::{
    Align, BlockSpan, CalloutKind, CodeBlockSpan, Decoration, DecorationKind, Document, GroupId,
    LinkKind, LinkSpan, MAX_ROLE_DEPTH, RevealGroup, Role, Span, TableRowSpan, TableSpan, TaskSpan,
};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, LinkType, MetadataBlockKind, Options, Parser,
    Tag, TagEnd,
};
use std::hash::{Hash, Hasher};
use std::ops::Range;

/// "No value" marker in the per-line `u32` tables.
const NONE: u32 = u32::MAX;

/// The parser options LMTE uses. Explicit on purpose: never `Options::all()`, no
/// wikilinks, no heading attributes (panics with task lists, upstream #1200), no
/// footnotes, no math, no smart punctuation.
pub(crate) fn options() -> Options {
    let mut o = Options::empty();
    o.insert(Options::ENABLE_TABLES);
    o.insert(Options::ENABLE_STRIKETHROUGH);
    o.insert(Options::ENABLE_TASKLISTS);
    o.insert(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    o.insert(Options::ENABLE_GFM);
    o
}

pub(crate) fn build(src: &str, opts: &ParseOptions) -> Document {
    let parser = Parser::new_ext(src, options());
    // The first pass runs inside `new_ext`, so every definition is known up front.
    let mut defs: Vec<Def> = parser
        .reference_definitions()
        .iter()
        .map(|(label, d)| Def {
            s: d.span.start,
            e: d.span.end,
            footnote: label.starts_with('^'),
        })
        .collect();
    defs.sort_by_key(|d| (d.s, d.e));
    let mut b = Builder::new(src, opts, defs);
    for (ev, r) in parser.into_offset_iter() {
        b.event(ev, r.start, r.end);
    }
    b.finish()
}

#[derive(Clone, Copy)]
struct Def {
    s: usize,
    e: usize,
    /// `[^label]: …` stays plain text: footnotes are not rendered.
    footnote: bool,
}

struct RawSpan {
    s: usize,
    e: usize,
    role: Role,
    group: Option<GroupId>,
}

struct RawDeco {
    s: usize,
    e: usize,
    kind: DecorationKind,
}

struct RawLink {
    text: (usize, usize),
    full: (usize, usize),
    dest: String,
    kind: LinkKind,
}

struct RawTask {
    s: usize,
    e: usize,
    checked: bool,
}

struct RawCode {
    s: usize,
    e: usize,
    lang: Option<String>,
}

#[derive(Clone)]
struct RawRow {
    line: usize,
    cells: Vec<(usize, usize)>,
    pipes: Vec<usize>,
    header: bool,
    delimiter: bool,
    /// Delimiter row: the characters made transparent.
    marker: Option<(usize, usize)>,
}

#[derive(Clone)]
struct RawTable {
    s: usize,
    e: usize,
    align: Vec<Align>,
    rows: Vec<RawRow>,
    oversized: bool,
}

/// A finished block: its byte range and the indices of the spans it generated.
struct RawBlock {
    s: usize,
    e: usize,
    from: usize,
    to: usize,
}

/// Lengths of the item lists when a block began (see [`Builder::marks`]).
#[derive(Clone, Copy, Default)]
struct Marks {
    groups: usize,
    decos: usize,
    links: usize,
    tasks: usize,
    codes: usize,
    tables: usize,
}

/// A line where nothing crosses starts a part of a large block (once the
/// part is an eighth of [`ParseOptions::split_block_bytes`] long, 2 KB by
/// default) when its hash is a multiple of this: about one line in 16, so
/// parts average a little over 3 KB of agent-style text. Past
/// `split_block_bytes` any such line starts one.
const PART_EVERY: u64 = 16;

struct TableFrame {
    t: RawTable,
    cells: usize,
    rows: usize,
}

enum Frame {
    Quote,
    List {
        ordered: bool,
        /// A top-level list stored as one block per top-level item
        /// ([`ParseOptions::split_list_bytes`]).
        split: bool,
    },
    Item {
        start: usize,
        ordered: bool,
        depth: u32,
        task: bool,
    },
    Code {
        start: usize,
        end: usize,
        fenced: bool,
        lang: Option<String>,
        text: Option<(usize, usize)>,
    },
    Meta {
        start: usize,
        end: usize,
        real: bool,
    },
    Html,
    Table(Box<TableFrame>),
    Row {
        start: usize,
        header: bool,
        cells: Vec<(usize, usize)>,
    },
    Cell {
        start: usize,
        end: usize,
    },
    Link {
        start: usize,
        end: usize,
        /// `None`: a `[^label]` footnote-style reference, rendered as plain text.
        kind: Option<LinkKind>,
        link_type: LinkType,
        dest: String,
        last: Option<usize>,
    },
    Image {
        start: usize,
        end: usize,
        link_type: LinkType,
        last: Option<usize>,
    },
    Other,
}

struct Builder<'a> {
    src: &'a str,
    b: &'a [u8],
    len: usize,
    opts: &'a ParseOptions,
    lines: Lines,

    // ----- per line (CommonMark lines) -----
    /// Unclamped blockquote depth of the innermost rendered quote on the line (0 = none).
    l_quote: Vec<u32>,
    /// Callout kind of that innermost quote.
    l_kind: Vec<Option<CalloutKind>>,
    /// Unclamped list depth of the innermost rendered list item on the line (0 = none).
    l_list: Vec<u32>,
    /// Leaf block role of the line.
    l_leaf: Vec<Option<Role>>,
    /// Earliest start of a non-container event on the line (`usize::MAX` = none).
    l_content: Vec<usize>,
    /// Reveal group of the line's block markers.
    l_group: Vec<u32>,

    // ----- event state -----
    stack: Vec<Frame>,
    link_frames: Vec<usize>,
    containers: usize,
    quote_depth: u32,
    list_depth: u32,
    in_code: u32,
    in_meta: u32,
    in_html: u32,
    in_link: u32,
    /// Inside a container past the nesting cap: count of open Start events skipped.
    skip: usize,
    capped: Vec<(usize, usize)>,
    /// Bytes before this offset belong to an earlier leaf or end event.
    gap_floor: usize,
    /// The next text starts an inline context or a line (linkifier boundary).
    boundary: bool,
    /// Pending run of contiguous plain text for the linkifier: (start, end, starts a context).
    run: Option<(usize, usize, bool)>,
    defs: Vec<Def>,
    di: usize,
    block_start: usize,
    /// First line not yet claimed by a block.
    lines_done: usize,

    // ----- output, in bytes -----
    spans: Vec<RawSpan>,
    groups: Vec<(usize, usize)>,
    decos: Vec<RawDeco>,
    links: Vec<RawLink>,
    tasks: Vec<RawTask>,
    codes: Vec<RawCode>,
    tables: Vec<RawTable>,
    blocks: Vec<RawBlock>,
    /// Number of spans when the current block began.
    mark: usize,
    /// Lengths of the other item lists when the current block began.
    marks: Marks,
    /// Furthest end of any span or decoration emitted since the current block began.
    block_reach: usize,
    /// In a split list: where the last top-level item ended (its block is
    /// closed when the next item starts).
    split_item_end: Option<usize>,
    frontmatter: Option<(usize, usize)>,
    depth_capped: bool,
}

fn clamp_depth(d: u32) -> u8 {
    d.clamp(1, MAX_ROLE_DEPTH as u32) as u8
}

fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

fn callout(k: BlockQuoteKind) -> CalloutKind {
    match k {
        BlockQuoteKind::Note => CalloutKind::Note,
        BlockQuoteKind::Tip => CalloutKind::Tip,
        BlockQuoteKind::Important => CalloutKind::Important,
        BlockQuoteKind::Warning => CalloutKind::Warning,
        BlockQuoteKind::Caution => CalloutKind::Caution,
    }
}

impl<'a> Builder<'a> {
    fn new(src: &'a str, opts: &'a ParseOptions, defs: Vec<Def>) -> Self {
        let b = src.as_bytes();
        let lines = Lines::new(b);
        let n = lines.count();
        Builder {
            src,
            b,
            len: b.len(),
            opts,
            l_quote: vec![0; n],
            l_kind: vec![None; n],
            l_list: vec![0; n],
            l_leaf: vec![None; n],
            l_content: vec![usize::MAX; n],
            l_group: vec![NONE; n],
            lines,
            stack: Vec::new(),
            link_frames: Vec::new(),
            containers: 0,
            quote_depth: 0,
            list_depth: 0,
            in_code: 0,
            in_meta: 0,
            in_html: 0,
            in_link: 0,
            skip: 0,
            capped: Vec::new(),
            gap_floor: 0,
            boundary: false,
            run: None,
            defs,
            di: 0,
            block_start: 0,
            lines_done: 0,
            // Sized for agent-style text (about one span per 14 bytes and one
            // group per 44), so a large document does not regrow them.
            spans: Vec::with_capacity(b.len() / 12 + 16),
            groups: Vec::with_capacity(b.len() / 32 + 16),
            decos: Vec::new(),
            links: Vec::new(),
            tasks: Vec::new(),
            codes: Vec::new(),
            tables: Vec::new(),
            blocks: Vec::with_capacity(n / 2 + 1),
            mark: 0,
            marks: Marks::default(),
            block_reach: 0,
            split_item_end: None,
            frontmatter: None,
            depth_capped: false,
        }
    }

    // ------------------------------------------------------------------ helpers

    /// Byte at `i`, or 0 past the end.
    fn at(&self, i: usize) -> u8 {
        self.b.get(i).copied().unwrap_or(0)
    }

    fn line_of(&self, byte: usize) -> usize {
        self.lines.line_of(byte)
    }

    fn lstart(&self, l: usize) -> usize {
        self.lines.start(l)
    }

    fn lend(&self, l: usize) -> usize {
        self.lines.end(l)
    }

    fn lcontent_end(&self, l: usize) -> usize {
        self.lines.content_end(self.b, l)
    }

    fn push(&mut self, s: usize, e: usize, role: Role, group: Option<GroupId>) {
        let e = e.min(self.len);
        if s < e {
            self.spans.push(RawSpan { s, e, role, group });
            self.block_reach = self.block_reach.max(e);
        }
    }

    fn hidden(&mut self, s: usize, e: usize, g: GroupId) {
        self.push(s, e, Role::Hidden, Some(g));
    }

    fn new_group(&mut self, s: usize, e: usize) -> GroupId {
        self.groups.push((s, e.max(s)));
        (self.groups.len() - 1) as GroupId
    }

    /// The reveal group of line `l`'s block markers: triggers on the whole line,
    /// line break excluded (so the caret at the start of the next line does not touch it).
    fn line_group(&mut self, l: usize) -> GroupId {
        if self.l_group[l] == NONE {
            let g = self.new_group(self.lstart(l), self.lcontent_end(l));
            self.l_group[l] = g;
        }
        self.l_group[l]
    }

    /// Sets the leaf role of lines `a..z`.
    fn set_leaf(&mut self, a: usize, z: usize, role: Role) {
        if let Some(lines) = self.l_leaf.get_mut(a..z) {
            lines.fill(Some(role));
        }
    }

    fn deco(&mut self, s: usize, e: usize, kind: DecorationKind) {
        if s < e {
            self.decos.push(RawDeco { s, e, kind });
            self.block_reach = self.block_reach.max(e);
        }
    }

    /// Moves `i` back over spaces and tabs, not below `floor`.
    fn ws_back(&self, mut i: usize, floor: usize) -> usize {
        while i > floor && is_ws(self.at(i - 1)) {
            i -= 1;
        }
        i
    }

    fn blank_line(&self, l: usize) -> bool {
        let (s, e) = (self.lstart(l), self.lcontent_end(l));
        self.b.get(s..e).is_none_or(|t| t.iter().all(|&c| is_ws(c)))
    }

    /// Last line of `s..e` that the range really reaches. pulldown-cmark sometimes ends
    /// a container just after the indentation of the following line; a line reached
    /// only through its leading spaces belongs to whatever comes next.
    fn range_last(&self, s: usize, e: usize) -> usize {
        let first = self.line_of(s);
        let last = self.lines.last_line_of(s, e);
        if last > first {
            let ls = self.lstart(last);
            let upto = e.min(self.lcontent_end(last));
            if self
                .b
                .get(ls..upto)
                .is_none_or(|t| t.iter().all(|&c| is_ws(c)))
            {
                return last - 1;
            }
        }
        last
    }

    /// Last line of `s..e`, ignoring trailing whitespace-only lines.
    fn trimmed_last(&self, s: usize, e: usize) -> usize {
        let first = self.line_of(s);
        let mut last = self.range_last(s, e);
        while last > first && self.blank_line(last) {
            last -= 1;
        }
        last
    }

    /// First byte of a line that is not part of its container prefix (`>`, indentation
    /// and list markers), considering only the line's own characters.
    fn prefix_scan(&self, l: usize) -> usize {
        let (mut i, ce) = (self.lstart(l), self.lcontent_end(l));
        loop {
            while i < ce && is_ws(self.at(i)) {
                i += 1;
            }
            if i >= ce {
                return i;
            }
            match self.at(i) {
                b'>' => i += 1,
                b'-' | b'+' | b'*' if i + 1 >= ce || is_ws(self.at(i + 1)) => i += 1,
                b'0'..=b'9' => {
                    let mut j = i;
                    while j < ce && j - i < 9 && self.at(j).is_ascii_digit() {
                        j += 1;
                    }
                    let delim = matches!(self.at(j), b'.' | b')');
                    if j < ce && delim && (j + 1 >= ce || is_ws(self.at(j + 1))) {
                        i = j + 1;
                    } else {
                        return i;
                    }
                }
                _ => return i,
            }
        }
    }

    /// Where the marker of the item pulldown-cmark reports at `s..e` is. The
    /// reported range starts in the indentation before the marker when the
    /// item sits deeper than its parent's content column (`- a\n    - b`: the
    /// range of `b` starts two spaces before its `-`), and at the line break
    /// before it when a tab indents it (`- a\n\t- b`); the container markers
    /// (`>`) of that next line come before the item's marker too. `s` itself
    /// when no marker follows.
    fn item_marker_at(&self, s: usize, e: usize) -> usize {
        let mut i = s;
        let mut next_line = false;
        while i < e {
            match self.at(i) {
                b' ' | b'\t' => i += 1,
                b'\n' | b'\r' => {
                    i += 1;
                    next_line = true;
                }
                b'>' if next_line => i += 1,
                _ => break,
            }
        }
        if i < e && matches!(self.at(i), b'-' | b'+' | b'*' | b'0'..=b'9') {
            i
        } else {
            s
        }
    }

    fn push_block(&mut self, s: usize, e: usize, from: usize) {
        let to = self.spans.len();
        self.blocks.push(RawBlock { s, e, from, to });
    }

    fn note_content(&mut self, s: usize) {
        let l = self.line_of(s);
        if s < self.l_content[l] {
            self.l_content[l] = s;
        }
    }

    // ------------------------------------------------------------------ events

    fn event(&mut self, ev: Event<'_>, s: usize, e: usize) {
        let s = s.min(self.len);
        let e = e.min(self.len).max(s);
        let is_text = matches!(ev, Event::Text(_));
        if !is_text {
            self.flush_run();
        }
        let container = matches!(
            ev,
            Event::Start(Tag::List(_) | Tag::Item | Tag::BlockQuote(_)) | Event::End(_)
        );
        if !container {
            self.note_content(s);
        }
        if self.skip > 0 {
            match ev {
                Event::Start(_) => self.skip += 1,
                Event::End(_) => self.skip -= 1,
                _ => {}
            }
            return;
        }
        let closes_link = matches!(ev, Event::End(TagEnd::Link | TagEnd::Image));
        if !closes_link
            && let Some(&i) = self.link_frames.last()
            && let Some(Frame::Link { last, .. } | Frame::Image { last, .. }) =
                self.stack.get_mut(i)
        {
            *last = Some(last.map_or(e, |l| l.max(e)));
        }
        if self.stack.is_empty() {
            self.begin_block(s);
        }
        let is_start = matches!(ev, Event::Start(_));
        let ends_item = matches!(ev, Event::End(TagEnd::Item));
        let sets_boundary = matches!(
            ev,
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::TableCell | Tag::Item)
                | Event::SoftBreak
                | Event::HardBreak
        );
        match ev {
            Event::Start(tag) => self.start(tag, s, e),
            Event::End(_) => self.end(),
            Event::Text(_) => self.text(s, e),
            Event::Code(_) => self.inline_code(s, e),
            Event::HardBreak => {
                if self.at(s) == b'\\' {
                    let g = self.new_group(s, s + 1);
                    self.hidden(s, s + 1, g);
                }
            }
            Event::Rule => self.rule(s),
            Event::TaskListMarker(checked) => self.task(s, e, checked),
            // Raw HTML stays literal text; footnotes and math are not enabled.
            Event::Html(_)
            | Event::InlineHtml(_)
            | Event::SoftBreak
            | Event::FootnoteReference(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_) => {}
        }
        if !is_start {
            self.gap_floor = self.gap_floor.max(e);
        }
        if ends_item && matches!(self.stack.as_slice(), [Frame::List { split: true, .. }]) {
            self.split_item_end = Some(e);
        }
        self.boundary = sets_boundary;
        if self.stack.is_empty() {
            self.end_block(e);
        }
    }

    fn start(&mut self, tag: Tag<'_>, s: usize, e: usize) {
        let frame = match tag {
            Tag::BlockQuote(kind) => {
                if self.cap(s, e) {
                    return;
                }
                self.quote(s, e, kind.map(callout));
                self.containers += 1;
                self.quote_depth += 1;
                Frame::Quote
            }
            Tag::List(first) => {
                if self.cap(s, e) {
                    return;
                }
                self.containers += 1;
                self.list_depth += 1;
                Frame::List {
                    ordered: first.is_some(),
                    split: self.stack.is_empty() && e - s > self.opts.split_list_bytes,
                }
            }
            Tag::Item => {
                // A split list: the previous top-level item's block ends, and
                // this item's begins.
                if matches!(self.stack.as_slice(), [Frame::List { split: true, .. }])
                    && let Some(prev) = self.split_item_end.take()
                {
                    self.end_block(prev);
                    self.begin_block(s);
                }
                let s = self.item_marker_at(s, e);
                let ordered = matches!(self.stack.last(), Some(Frame::List { ordered: true, .. }));
                let depth = self.list_depth;
                let (first, last) = (self.line_of(s), self.trimmed_last(s, e));
                if let Some(lines) = self.l_list.get_mut(first..=last) {
                    lines.fill(depth);
                }
                Frame::Item {
                    start: s,
                    ordered,
                    depth,
                    task: false,
                }
            }
            Tag::Heading { level, .. } => {
                self.heading(s, e, level as u8);
                Frame::Other
            }
            Tag::CodeBlock(kind) => {
                self.in_code += 1;
                let (fenced, lang) = match kind {
                    CodeBlockKind::Fenced(info) => (true, first_word(&info)),
                    CodeBlockKind::Indented => (false, None),
                };
                Frame::Code {
                    start: s,
                    end: e,
                    fenced,
                    lang,
                    text: None,
                }
            }
            Tag::HtmlBlock => {
                self.in_html += 1;
                Frame::Html
            }
            Tag::MetadataBlock(kind) => {
                self.in_meta += 1;
                // Only a YAML block at the very start is frontmatter. pulldown-cmark also
                // accepts `---` blocks further down; those stay literal text.
                let real =
                    s == 0 && self.stack.is_empty() && matches!(kind, MetadataBlockKind::YamlStyle);
                Frame::Meta {
                    start: s,
                    end: e,
                    real,
                }
            }
            Tag::Table(align) => {
                let (first, last) = (self.line_of(s), self.trimmed_last(s, e));
                self.set_leaf(first, last + 1, Role::TableRow);
                let align = align
                    .iter()
                    .map(|a| match a {
                        Alignment::None => Align::None,
                        Alignment::Left => Align::Left,
                        Alignment::Center => Align::Center,
                        Alignment::Right => Align::Right,
                    })
                    .collect();
                Frame::Table(Box::new(TableFrame {
                    t: RawTable {
                        s,
                        e,
                        align,
                        rows: Vec::new(),
                        oversized: false,
                    },
                    cells: 0,
                    rows: 0,
                }))
            }
            Tag::TableHead => Frame::Row {
                start: s,
                header: true,
                cells: Vec::new(),
            },
            Tag::TableRow => Frame::Row {
                start: s,
                header: false,
                cells: Vec::new(),
            },
            Tag::TableCell => Frame::Cell { start: s, end: e },
            Tag::Emphasis => {
                self.emphasis(s, e, 1, Role::Emphasis);
                Frame::Other
            }
            Tag::Strong => {
                self.emphasis(s, e, 2, Role::Strong);
                Frame::Other
            }
            Tag::Strikethrough => {
                let n = if e >= s + 5
                    && self.b.get(s..s + 2) == Some(b"~~")
                    && self.b.get(e - 2..e) == Some(b"~~")
                {
                    2
                } else {
                    1
                };
                self.emphasis(s, e, n, Role::Strikethrough);
                Frame::Other
            }
            Tag::Link {
                link_type,
                dest_url,
                id,
                ..
            } => {
                let kind = match link_type {
                    LinkType::Inline | LinkType::WikiLink { .. } => LinkKind::Inline,
                    LinkType::Reference
                    | LinkType::ReferenceUnknown
                    | LinkType::Collapsed
                    | LinkType::CollapsedUnknown
                    | LinkType::Shortcut
                    | LinkType::ShortcutUnknown => LinkKind::Reference,
                    LinkType::Autolink | LinkType::Email => LinkKind::Autolink,
                };
                let footnote = kind == LinkKind::Reference && id.starts_with('^');
                let dest = if link_type == LinkType::Email {
                    format!("mailto:{dest_url}")
                } else {
                    dest_url.to_string()
                };
                self.in_link += 1;
                self.link_frames.push(self.stack.len());
                Frame::Link {
                    start: s,
                    end: self.collapsed_end(link_type, e),
                    kind: (!footnote).then_some(kind),
                    link_type,
                    dest,
                    last: None,
                }
            }
            Tag::Image { link_type, .. } => {
                self.in_link += 1;
                self.link_frames.push(self.stack.len());
                Frame::Image {
                    start: s,
                    end: self.collapsed_end(link_type, e),
                    link_type,
                    last: None,
                }
            }
            // Paragraph, and constructs whose options are off.
            _ => Frame::Other,
        };
        self.stack.push(frame);
    }

    /// pulldown-cmark ends a collapsed reference (`[text][]`) before its `[]`; the
    /// construct includes them.
    fn collapsed_end(&self, link_type: LinkType, e: usize) -> usize {
        let collapsed = matches!(link_type, LinkType::Collapsed | LinkType::CollapsedUnknown);
        if collapsed && self.b.get(e..e + 2) == Some(b"[]") {
            e + 2
        } else {
            e
        }
    }

    /// Returns true (and starts skipping) when a container would exceed the nesting cap.
    fn cap(&mut self, s: usize, e: usize) -> bool {
        if self.containers < self.opts.max_depth {
            return false;
        }
        self.depth_capped = true;
        self.capped.push((s, e));
        self.skip = 1;
        true
    }

    fn end(&mut self) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        match frame {
            Frame::Quote => {
                self.containers -= 1;
                self.quote_depth -= 1;
            }
            Frame::List { split, .. } => {
                self.containers -= 1;
                self.list_depth -= 1;
                if split {
                    self.split_item_end = None;
                }
            }
            Frame::Item {
                start,
                ordered,
                depth,
                task,
            } => {
                if !task {
                    self.item_marker(start, ordered, depth);
                }
            }
            Frame::Code {
                start,
                end,
                fenced,
                lang,
                text,
            } => {
                self.in_code -= 1;
                self.code_block(start, end, fenced, lang, text);
            }
            Frame::Meta { start, end, real } => {
                self.in_meta -= 1;
                if real {
                    self.frontmatter(start, end);
                }
            }
            Frame::Html => self.in_html -= 1,
            Frame::Table(t) => self.table_end(*t),
            Frame::Row {
                start,
                header,
                cells,
            } => self.row_end(start, header, cells),
            Frame::Cell { start, end } => {
                if let Some(Frame::Row { cells, .. }) = self.stack.last_mut() {
                    cells.push((start, end));
                }
            }
            Frame::Link {
                start,
                end,
                kind,
                link_type,
                dest,
                last,
            } => {
                self.in_link -= 1;
                self.link_frames.pop();
                if let Some(kind) = kind {
                    self.link_end(start, end, kind, link_type, dest, last);
                }
            }
            Frame::Image {
                start,
                end,
                link_type,
                last,
            } => {
                self.in_link -= 1;
                self.link_frames.pop();
                self.image_end(start, end, link_type, last);
            }
            Frame::Other => {}
        }
    }

    // ------------------------------------------------------------------ blocks

    fn begin_block(&mut self, s: usize) {
        while self.di < self.defs.len() && self.defs[self.di].s < s {
            let d = self.defs[self.di];
            self.di += 1;
            self.def_block(d);
        }
        self.block_start = s;
        self.mark = self.spans.len();
        self.marks = Marks {
            groups: self.groups.len(),
            decos: self.decos.len(),
            links: self.links.len(),
            tasks: self.tasks.len(),
            codes: self.codes.len(),
            tables: self.tables.len(),
        };
        self.block_reach = 0;
    }

    /// A link reference definition outside any other block: its own block.
    fn def_block(&mut self, d: Def) {
        let first = self.line_of(d.s).max(self.lines_done);
        let last = self.lines.last_line_of(d.s, d.e);
        if last < first {
            return;
        }
        let from = self.spans.len();
        if !d.footnote {
            self.push(d.s, d.e, Role::Muted, None);
        }
        self.push_block(self.lstart(first), self.lend(last), from);
        self.lines_done = last + 1;
    }

    fn end_block(&mut self, e: usize) {
        let s = self.block_start;
        // Definitions inside this block (in a quote or list item).
        while self.di < self.defs.len() && self.defs[self.di].s < e {
            let d = self.defs[self.di];
            self.di += 1;
            let in_capped = self.capped.iter().any(|&(cs, ce)| cs <= d.s && d.s < ce);
            if !d.footnote && !in_capped {
                self.push(d.s, d.e, Role::Muted, None);
            }
        }
        let first = self.line_of(s).max(self.lines_done);
        let mut last = self.range_last(s, e);
        while last > first
            && self.blank_line(last)
            && self.l_quote[last] == 0
            && self.l_list[last] == 0
            && self.l_leaf[last].is_none()
            && self.block_reach <= self.lstart(last)
        {
            last -= 1;
        }
        if last < first {
            return;
        }
        for l in first..=last {
            if self.l_quote[l] > 0 {
                self.quote_markers(l);
            }
        }
        // Whatever was emitted for this block lies inside it.
        let mut reach = last;
        if self.block_reach > self.lend(last) {
            reach = self.line_of(self.block_reach - 1);
        }
        let cuts = if self.lend(reach) - self.lstart(first) > self.opts.split_block_bytes {
            self.choose_cuts(first, last)
        } else {
            Vec::new()
        };
        if cuts.is_empty() {
            self.role_runs(first, last);
            self.push_block(self.lstart(first), self.lend(reach), self.mark);
        } else {
            self.emit_parts(first, last, reach, &cuts);
        }
        self.lines_done = reach + 1;
    }

    /// Lines of `first + 1..=last` that start a part of the block on lines
    /// `first..=last` (see [`ParseOptions::split_block_bytes`]). A line can
    /// start one when no item of the block crosses its start (quote and
    /// callout bars and oversized tables are cut instead) and neither it nor
    /// the line before is blank. Which of those do is decided by their own
    /// text: a line whose hash is a multiple of [`PART_EVERY`] once the part
    /// is an eighth of `split_block_bytes` long, any line once it is
    /// `split_block_bytes` long. So an
    /// edit moves the cuts next to it only, and a keystroke changes one or
    /// two parts, not every part after it.
    fn choose_cuts(&self, first: usize, last: usize) -> Vec<usize> {
        if last <= first {
            return Vec::new();
        }
        // blocked[i]: items crossing the start of line first + i (a
        // difference array, summed below).
        let mut blocked = vec![0i32; last - first + 2];
        let mut cross = |s: usize, e: usize| {
            if e <= s + 1 {
                return;
            }
            // Lines whose start lies strictly inside (s, e).
            let a = self.line_of(s) + 1;
            let z = self.line_of(e - 1);
            let (a, z) = (a.max(first + 1), z.min(last));
            if a <= z {
                blocked[a - first] += 1;
                blocked[z - first + 1] -= 1;
            }
        };
        let m = self.marks;
        for sp in &self.spans[self.mark..] {
            cross(sp.s, sp.e);
        }
        for &(s, e) in &self.groups[m.groups..] {
            cross(s, e);
        }
        for d in &self.decos[m.decos..] {
            if !matches!(
                d.kind,
                DecorationKind::QuoteBar { .. } | DecorationKind::CalloutBar { .. }
            ) {
                cross(d.s, d.e);
            }
        }
        for l in &self.links[m.links..] {
            cross(l.text.0.min(l.full.0), l.text.1.max(l.full.1));
        }
        for t in &self.tasks[m.tasks..] {
            cross(t.s, t.e);
        }
        for c in &self.codes[m.codes..] {
            cross(c.s, c.e);
        }
        for t in &self.tables[m.tables..] {
            if !t.oversized {
                cross(t.s, t.e);
            }
        }
        let max = self.opts.split_block_bytes.max(1);
        let min = (max / 8).max(1);
        let end = self.lend(last);
        let mut cuts = Vec::new();
        let mut from = self.lstart(first);
        let mut depth = blocked[0];
        for l in first + 1..=last {
            depth += blocked[l - first];
            let at = self.lstart(l);
            if depth != 0 || at - from < min || end - at < min {
                continue;
            }
            if self.blank_line(l) || self.blank_line(l - 1) {
                continue;
            }
            if at - from >= max
                || line_hash(&self.b[at..self.lcontent_end(l)]).is_multiple_of(PART_EVERY)
            {
                cuts.push(l);
                from = at;
            }
        }
        cuts
    }

    /// Emits the block on lines `first..=last` (its items reach line
    /// `reach`) as one block per part, `cuts` being the first lines of the
    /// parts after the first: its spans go to the part they start in, the
    /// block roles run per part, and quote and callout bars and oversized
    /// tables are cut at the part boundaries.
    fn emit_parts(&mut self, first: usize, last: usize, reach: usize, cuts: &[usize]) {
        let bounds: Vec<usize> = cuts.iter().map(|&l| self.lstart(l)).collect();
        let part_of = |x: usize| bounds.partition_point(|&b| b <= x);
        // Bars: one piece per part they cross.
        let m = self.marks;
        let decos = self.decos.split_off(m.decos);
        for d in decos {
            let bar = matches!(
                d.kind,
                DecorationKind::QuoteBar { .. } | DecorationKind::CalloutBar { .. }
            );
            if !bar {
                self.decos.push(d);
                continue;
            }
            let mut s = d.s;
            for &b in &bounds[part_of(d.s)..] {
                if b >= d.e {
                    break;
                }
                self.decos.push(RawDeco {
                    s,
                    e: b,
                    kind: d.kind.clone(),
                });
                s = b;
            }
            self.decos.push(RawDeco {
                s,
                e: d.e,
                kind: d.kind,
            });
        }
        // Oversized tables: one table per part (their rows by line), and
        // the grid decorations of later tables renumbered.
        let tables = self.tables.split_off(m.tables);
        let mut new_index = Vec::with_capacity(tables.len());
        for t in tables {
            new_index.push(self.tables.len());
            if !t.oversized || part_of(t.s) == part_of(t.e.saturating_sub(1)) {
                self.tables.push(t);
                continue;
            }
            let mut pieces: Vec<RawTable> = Vec::new();
            for row in t.rows {
                let k = part_of(self.lstart(row.line));
                if pieces.last().is_none_or(|p| part_of(p.s) != k) {
                    let lo = if k == 0 { t.s } else { bounds[k - 1].max(t.s) };
                    let hi = bounds.get(k).map_or(t.e, |&b| b.min(t.e));
                    pieces.push(RawTable {
                        s: lo,
                        e: hi,
                        align: t.align.clone(),
                        rows: Vec::new(),
                        oversized: true,
                    });
                }
                pieces.last_mut().expect("pushed").rows.push(row);
            }
            self.tables.extend(pieces);
        }
        for d in &mut self.decos[m.decos..] {
            if let DecorationKind::TableGrid { table } = &mut d.kind
                && let Some(&n) = table.checked_sub(m.tables).and_then(|i| new_index.get(i))
            {
                *table = n;
            }
        }
        // Reveal groups in part order (the quote markers' line groups are
        // made when the block ends, after the groups of its content): the
        // block-relative document numbers groups by block, and the spans and
        // the line table refer to them by number.
        let groups = self.groups.split_off(m.groups);
        let mut order: Vec<usize> = (0..groups.len()).collect();
        order.sort_by_key(|&i| part_of(groups[i].0));
        let mut renumber = vec![0 as GroupId; groups.len()];
        for (n, &i) in order.iter().enumerate() {
            renumber[i] = (m.groups + n) as GroupId;
            self.groups.push(groups[i]);
        }
        let new_id = |g: GroupId| {
            (g as usize)
                .checked_sub(m.groups)
                .and_then(|i| renumber.get(i))
                .copied()
                .unwrap_or(g)
        };
        for sp in &mut self.spans[self.mark..] {
            if let Some(g) = &mut sp.group {
                *g = new_id(*g);
            }
        }
        for g in &mut self.l_group[first..=reach] {
            if *g != NONE {
                *g = new_id(*g);
            }
        }
        // Spans by the part they start in; then each part's block roles.
        let spans = self.spans.split_off(self.mark);
        let mut by_part: Vec<Vec<RawSpan>> = (0..=cuts.len()).map(|_| Vec::new()).collect();
        for sp in spans {
            by_part[part_of(sp.s)].push(sp);
        }
        for (k, part) in by_part.into_iter().enumerate() {
            let from = self.spans.len();
            self.spans.extend(part);
            let a = if k == 0 { first } else { cuts[k - 1] };
            let z = cuts.get(k).map_or(last, |&l| l - 1);
            self.role_runs(a, z);
            let end = cuts.get(k).map_or(self.lend(reach), |&l| self.lstart(l));
            self.push_block(self.lstart(a), end, from);
        }
    }

    /// Hides the `>` markers (and one following space or tab) of the quotes on line `l`.
    fn quote_markers(&mut self, l: usize) {
        let want = self.l_quote[l] as usize;
        let ls = self.lstart(l);
        let pend = self.prefix_scan(l).min(self.l_content[l]);
        let mut found = 0;
        let mut i = ls;
        while i < pend && found < want {
            if self.at(i) == b'>' {
                let mut j = i + 1;
                if j < pend && is_ws(self.at(j)) {
                    j += 1;
                }
                let g = self.line_group(l);
                self.hidden(i, j, g);
                found += 1;
                i = j;
            } else {
                i += 1;
            }
        }
    }

    /// Emits the block roles of lines `first..=last` as runs of equal roles.
    fn role_runs(&mut self, first: usize, last: usize) {
        for cat in 0..3 {
            let mut run: Option<(Role, usize)> = None;
            for l in first..=last + 1 {
                let role = if l > last {
                    None
                } else {
                    match cat {
                        0 => match (self.l_quote[l], self.l_kind[l]) {
                            (0, _) => None,
                            (_, Some(k)) => Some(Role::Callout(k)),
                            (d, None) => Some(Role::Quote(clamp_depth(d))),
                        },
                        1 => match self.l_list[l] {
                            0 => None,
                            d => Some(Role::ListItem(clamp_depth(d))),
                        },
                        _ => self.l_leaf[l],
                    }
                };
                match (run, role) {
                    (Some((r, _)), Some(n)) if r == n => {}
                    _ => {
                        if let Some((r, from)) = run {
                            let (a, z) = (self.lstart(from), self.lend(l - 1));
                            self.push(a, z, r, None);
                        }
                        run = role.map(|r| (r, l));
                    }
                }
            }
        }
    }

    fn quote(&mut self, s: usize, e: usize, kind: Option<CalloutKind>) {
        let depth = self.quote_depth + 1;
        let (first, last) = (self.line_of(s), self.trimmed_last(s, e));
        for l in first..=last {
            self.l_quote[l] = depth;
            self.l_kind[l] = kind;
        }
        let (a, z) = (self.lstart(first), self.lend(last));
        match kind {
            Some(k) => {
                let ce = self.lcontent_end(first);
                let mut i = s;
                if self.at(i) == b'>' {
                    i += 1;
                }
                while i < ce && is_ws(self.at(i)) {
                    i += 1;
                }
                if self.b.get(i..i + 2) == Some(b"[!") {
                    let mut j = i + 2;
                    while j < ce && self.at(j) != b']' {
                        j += 1;
                    }
                    if j < ce {
                        let g = self.line_group(first);
                        self.hidden(i, i + 2, g);
                        self.push(i + 2, j, Role::CalloutTitle(k), None);
                        self.hidden(j, j + 1, g);
                    }
                }
                self.deco(a, z, DecorationKind::CalloutBar { kind: k });
            }
            None => self.deco(
                a,
                z,
                DecorationKind::QuoteBar {
                    depth: clamp_depth(depth),
                },
            ),
        }
    }

    fn item_marker(&mut self, start: usize, ordered: bool, depth: u32) {
        let l = self.line_of(start);
        let ce = self.lcontent_end(l);
        if ordered {
            let mut i = start;
            while i < ce && self.at(i).is_ascii_digit() {
                i += 1;
            }
            if i > start && i < ce && matches!(self.at(i), b'.' | b')') {
                self.push(start, i + 1, Role::Muted, None);
            }
        } else if matches!(self.at(start), b'-' | b'+' | b'*') {
            let g = self.line_group(l);
            self.push(start, start + 1, Role::Transparent, Some(g));
            self.deco(
                start,
                start + 1,
                DecorationKind::Bullet {
                    depth: clamp_depth(depth),
                },
            );
        }
    }

    fn task(&mut self, s: usize, e: usize, checked: bool) {
        // The reported range can start with whitespace left over from tab expansion;
        // the bracket is the three characters `[ ]`, `[x]` or `[X]` inside it.
        let Some(s) = (s..e).find(|&i| self.at(i) == b'[') else {
            return;
        };
        let e = s + 3;
        if !matches!(self.b.get(s..e), Some(b"[ ]" | b"[x]" | b"[X]")) {
            return;
        }
        let l = self.line_of(s);
        let item = self.stack.iter_mut().rev().find_map(|f| match f {
            Frame::Item { start, task, .. } => {
                *task = true;
                Some(*start)
            }
            _ => None,
        });
        if let Some(start) = item {
            let il = self.line_of(start);
            let g = self.line_group(il);
            if il == l {
                self.hidden(start, s, g);
            } else {
                let mut m = start;
                while m < self.lcontent_end(il) && !is_ws(self.at(m)) {
                    m += 1;
                }
                self.hidden(start, m, g);
            }
        }
        let task = self.tasks.len();
        self.tasks.push(RawTask { s, e, checked });
        let g = self.line_group(l);
        self.push(s, e, Role::Transparent, Some(g));
        self.deco(s, e, DecorationKind::TaskBox { task });
    }

    fn heading(&mut self, s: usize, e: usize, level: u8) {
        let first = self.line_of(s);
        // A setext heading always ends on its underline line, so it spans at
        // least two lines; an ATX heading is one line. The first byte does not
        // tell them apart: setext text may start with `#` that opens no ATX
        // heading (`#1 priority`, `#tag`, seven `#`s).
        let last = self.range_last(s, e);
        if last == first {
            if self.at(s) != b'#' {
                return;
            }
            let ce = self.lcontent_end(first);
            let mut i = s;
            while i < ce && self.at(i) == b'#' {
                i += 1;
            }
            let mut j = i;
            while j < ce && is_ws(self.at(j)) {
                j += 1;
            }
            let g = self.line_group(first);
            self.hidden(s, j, g);
            // Optional closing sequence: a run of `#` preceded by a space or tab.
            let mut t = ce;
            while t > j && is_ws(self.at(t - 1)) {
                t -= 1;
            }
            let mut h = t;
            while h > j && self.at(h - 1) == b'#' {
                h -= 1;
            }
            if h < t && (h == j || is_ws(self.at(h - 1))) {
                let c = self.ws_back(h, j);
                self.hidden(c, ce, g);
            }
            self.l_leaf[first] = Some(Role::Heading(level));
        } else {
            // Setext: the last line of the range is the underline.
            let ul = last;
            self.set_leaf(first, ul, Role::Heading(level));
            let (us, uce) = (self.lstart(ul), self.lcontent_end(ul));
            let mut m = us;
            while m < uce && matches!(self.at(m), b' ' | b'\t' | b'>') {
                m += 1;
            }
            let hs = self.ws_back(m, us);
            let g = self.new_group(self.lstart(first), uce);
            self.hidden(hs, self.lend(ul), g);
        }
    }

    fn code_block(
        &mut self,
        s: usize,
        e: usize,
        fenced: bool,
        lang: Option<String>,
        text: Option<(usize, usize)>,
    ) {
        let first = self.line_of(s);
        let last = self.range_last(s, e);
        if !fenced {
            let (ts, te) = text.unwrap_or((s, s));
            let (a, z) = (self.line_of(ts), self.lines.last_line_of(ts, te));
            self.set_leaf(a, z + 1, Role::CodeBlock);
            self.codes.push(RawCode {
                s: ts,
                e: te,
                lang: None,
            });
            // The block must hold its code content too: the view stores every
            // item relative to the block that holds it.
            self.block_reach = self.block_reach.max(te);
            return;
        }
        // Closed when the range's last line is a closing fence: pulldown-cmark leaves some
        // trailing blank lines of an unclosed block out of its text events, so "a line
        // after the content" alone is not enough.
        let content_last = text.map(|(ts, te)| self.lines.last_line_of(ts, te));
        let fence = self.at(s);
        let mut fence_len = 0;
        while self.at(s + fence_len) == fence && matches!(fence, b'`' | b'~') {
            fence_len += 1;
        }
        let closed = last > first
            && content_last.is_none_or(|cl| last > cl)
            && self.closing_fence(last, fence, fence_len);
        let g = self.new_group(self.lstart(first), self.lcontent_end(last));
        let open_from = self.ws_back(s, self.lstart(first));
        self.hidden(open_from, self.lend(first), g);
        if closed {
            let (cs, cce) = (self.lstart(last), self.lcontent_end(last));
            let mut m = cs;
            while m < cce && matches!(self.at(m), b' ' | b'\t' | b'>') {
                m += 1;
            }
            let from = self.ws_back(m, cs);
            self.hidden(from, self.lend(last), g);
        }
        let content_end_line = if closed { last - 1 } else { last };
        self.set_leaf(first + 1, content_end_line + 1, Role::CodeBlock);
        let (cs, ce) = text.unwrap_or_else(|| {
            let p = self.lend(first).min(e.max(s));
            (p, p)
        });
        self.codes.push(RawCode { s: cs, e: ce, lang });
        self.block_reach = self.block_reach.max(ce);
    }

    /// Line `l` is a closing fence: after the container prefix, at least `n` × `ch` and
    /// then only spaces or tabs.
    fn closing_fence(&self, l: usize, ch: u8, n: usize) -> bool {
        let (ls, ce) = (self.lstart(l), self.lcontent_end(l));
        let mut m = ls;
        while m < ce && matches!(self.at(m), b' ' | b'\t' | b'>') {
            m += 1;
        }
        let mut k = m;
        while k < ce && self.at(k) == ch {
            k += 1;
        }
        n > 0 && k - m >= n && (k..ce).all(|i| is_ws(self.at(i)))
    }

    fn frontmatter(&mut self, s: usize, e: usize) {
        let first = self.line_of(s);
        let last = self.lines.last_line_of(s, e);
        if last <= first {
            return;
        }
        let g = self.new_group(self.lstart(first), self.lcontent_end(last));
        self.hidden(self.lstart(first), self.lend(first), g);
        self.hidden(self.lstart(last), self.lend(last), g);
        self.set_leaf(first + 1, last, Role::Frontmatter);
        self.frontmatter = Some((self.lstart(first), self.lend(last)));
    }

    fn rule(&mut self, s: usize) {
        let l = self.line_of(s);
        let ce = self.lcontent_end(l);
        let t = self.ws_back(ce, s);
        let g = self.line_group(l);
        self.push(s, t, Role::Transparent, Some(g));
        self.deco(self.lstart(l), self.lend(l), DecorationKind::Rule);
        self.l_leaf[l] = Some(Role::HorizontalRule);
    }

    // ------------------------------------------------------------------ tables

    fn row_end(&mut self, start: usize, header: bool, cells: Vec<(usize, usize)>) {
        let l = self.line_of(start);
        let ce = self.lcontent_end(l);
        // pulldown-cmark pads short rows with empty cells placed past the line's end.
        let cells: Vec<(usize, usize)> = cells.into_iter().filter(|c| c.0 < ce).collect();
        let mut pipes = Vec::new();
        let mut gaps: Vec<(usize, usize, bool)> = Vec::new();
        match (cells.first(), cells.last()) {
            (Some(f), Some(z)) => {
                gaps.push((start, f.0, false));
                for w in cells.windows(2) {
                    gaps.push((w[0].1, w[1].0, false));
                }
                gaps.push((z.1, ce, true));
            }
            _ => gaps.push((start, ce, false)),
        }
        for (a, z, first_only) in gaps {
            for p in a..z {
                if self.at(p) == b'|' {
                    pipes.push(p);
                    if first_only {
                        break;
                    }
                }
            }
        }
        let trimmed: Vec<(usize, usize)> = cells.iter().map(|&(a, z)| self.trim(a, z)).collect();
        if header {
            for &(a, z) in &trimmed {
                self.push(a, z, Role::TableHeader, None);
            }
        }
        let n = trimmed.len();
        let delim = if header {
            self.delimiter_row(l + 1)
        } else {
            None
        };
        if let Some(Frame::Table(t)) = self.stack.last_mut() {
            t.t.rows.push(RawRow {
                line: l,
                cells: trimmed,
                pipes,
                header,
                delimiter: false,
                marker: None,
            });
            t.cells += n;
            t.rows += 1;
            if let Some(d) = delim {
                t.t.rows.push(d);
            }
        }
    }

    /// Cell range trimmed of spaces and tabs; an all-blank cell becomes empty at its start.
    fn trim(&self, mut a: usize, mut z: usize) -> (usize, usize) {
        let start = a;
        while a < z && is_ws(self.at(a)) {
            a += 1;
        }
        while z > a && is_ws(self.at(z - 1)) {
            z -= 1;
        }
        if a == z { (start, start) } else { (a, z) }
    }

    fn delimiter_row(&self, l: usize) -> Option<RawRow> {
        if l >= self.lines.count() {
            return None;
        }
        let (ls, ce) = (self.lstart(l), self.lcontent_end(l));
        let mut a = ce;
        while a > ls && matches!(self.at(a - 1), b'|' | b'-' | b':' | b' ' | b'\t') {
            a -= 1;
        }
        while a < ce && is_ws(self.at(a)) {
            a += 1;
        }
        let z = self.ws_back(ce, a);
        if a >= z {
            return None;
        }
        let pipes: Vec<usize> = (a..z).filter(|&p| self.at(p) == b'|').collect();
        let mut bounds = Vec::with_capacity(pipes.len() + 2);
        bounds.push(a);
        for &p in &pipes {
            bounds.push(p);
        }
        bounds.push(z);
        let mut cells = Vec::new();
        for (i, w) in bounds.windows(2).enumerate() {
            let from = if i == 0 { w[0] } else { w[0] + 1 };
            let (x, y) = self.trim(from, w[1]);
            if x < y {
                cells.push((x, y));
            }
        }
        Some(RawRow {
            line: l,
            cells,
            pipes,
            header: false,
            delimiter: true,
            marker: Some((a, z)),
        })
    }

    fn table_end(&mut self, mut t: TableFrame) {
        let oversized = t.rows > self.opts.max_table_rows || t.cells > self.opts.max_table_cells;
        t.t.oversized = oversized;
        let first = self.line_of(t.t.s);
        let last =
            t.t.rows
                .iter()
                .map(|r| r.line)
                .max()
                .unwrap_or_else(|| self.trimmed_last(t.t.s, t.t.e));
        t.t.s = self.lstart(first);
        t.t.e = self.lend(last);
        if !oversized {
            for r in &t.t.rows {
                let g = self.line_group(r.line);
                if let Some((a, z)) = r.marker {
                    self.push(a, z, Role::Transparent, Some(g));
                } else {
                    for &p in &r.pipes {
                        self.push(p, p + 1, Role::Transparent, Some(g));
                    }
                }
            }
            let table = self.tables.len();
            self.deco(t.t.s, t.t.e, DecorationKind::TableGrid { table });
        }
        self.tables.push(t.t);
    }

    // ------------------------------------------------------------------ inline

    fn emphasis(&mut self, s: usize, e: usize, n: usize, role: Role) {
        if e < s + 2 * n + 1 {
            return;
        }
        let delim = |c: u8| matches!(c, b'*' | b'_' | b'~');
        let ok = (0..n).all(|k| delim(self.at(s + k)) && delim(self.at(e - 1 - k)));
        if !ok {
            return;
        }
        let g = self.new_group(s, e);
        self.hidden(s, s + n, g);
        self.hidden(e - n, e, g);
        self.push(s + n, e - n, role, None);
    }

    fn inline_code(&mut self, s: usize, e: usize) {
        let mut n = 0;
        while s + n < e && self.at(s + n) == b'`' {
            n += 1;
        }
        if n == 0 || e < s + 2 * n || !(e - n..e).all(|i| self.at(i) == b'`') {
            return;
        }
        let g = self.new_group(s, e);
        self.hidden(s, s + n, g);
        self.hidden(e - n, e, g);
        self.push(s + n, e - n, Role::InlineCode, None);
    }

    fn text(&mut self, s: usize, e: usize) {
        if self.in_code > 0 {
            if let Some(Frame::Code { text, .. }) = self.stack.last_mut() {
                *text = Some(text.map_or((s, e), |(a, z)| (a.min(s), z.max(e))));
            }
            return;
        }
        if self.in_meta > 0 || self.in_html > 0 {
            return;
        }
        // A backslash escape is the one-byte gap pulldown-cmark leaves before the text.
        if s > 0
            && s > self.gap_floor
            && self.at(s - 1) == b'\\'
            && self.at(s).is_ascii_punctuation()
        {
            let g = self.new_group(s - 1, s + 1);
            self.hidden(s - 1, s, g);
        }
        if self.in_link == 0 {
            match &mut self.run {
                Some((_, z, _)) if *z == s => *z = e,
                _ => {
                    self.flush_run();
                    self.run = Some((s, e, self.boundary));
                }
            }
        }
    }

    fn flush_run(&mut self) {
        let Some((rs, re, at_boundary)) = self.run.take() else {
            return;
        };
        let Some(text) = self.src.get(rs..re) else {
            return;
        };
        let prev = if at_boundary {
            None
        } else {
            self.src.get(..rs).and_then(|p| p.chars().next_back())
        };
        for u in linkify::find(text, prev) {
            let Some(url) = text.get(u.clone()) else {
                continue;
            };
            let dest = if url.starts_with("www.") {
                format!("http://{url}")
            } else {
                url.to_string()
            };
            let (a, z) = (rs + u.start, rs + u.end);
            self.push(a, z, Role::Link, None);
            self.links.push(RawLink {
                text: (a, z),
                full: (a, z),
                dest,
                kind: LinkKind::Bare,
            });
        }
    }

    /// Byte offset of the `]` closing a link text or image alt that opens at `open`.
    fn close_bracket(&self, open: usize, last: Option<usize>, e: usize) -> Option<usize> {
        let p = last.unwrap_or(open).max(open);
        if p < e && self.at(p) == b']' {
            return Some(p);
        }
        let mut i = p;
        while i < e {
            match self.at(i) {
                b'\\' => i += 2,
                b']' => return Some(i),
                _ => i += 1,
            }
        }
        None
    }

    fn link_end(
        &mut self,
        s: usize,
        e: usize,
        kind: LinkKind,
        link_type: LinkType,
        dest: String,
        last: Option<usize>,
    ) {
        let g = self.new_group(s, e);
        let text = if matches!(link_type, LinkType::Autolink | LinkType::Email) {
            if e >= s + 2 && self.at(s) == b'<' && self.at(e - 1) == b'>' {
                self.hidden(s, s + 1, g);
                self.hidden(e - 1, e, g);
                (s + 1, e - 1)
            } else {
                (s, e)
            }
        } else if self.at(s) == b'[' {
            self.hidden(s, s + 1, g);
            match self.close_bracket(s + 1, last, e) {
                Some(c) => {
                    self.hidden(c, e, g);
                    (s + 1, c)
                }
                None => (s + 1, e),
            }
        } else {
            (s, e)
        };
        self.push(text.0, text.1, Role::Link, None);
        self.links.push(RawLink {
            text,
            full: (s, e),
            dest,
            kind,
        });
    }

    fn image_end(&mut self, s: usize, e: usize, link_type: LinkType, last: Option<usize>) {
        if self.b.get(s..s + 2) != Some(b"![") {
            return;
        }
        let g = self.new_group(s, e);
        self.hidden(s, s + 2, g);
        let Some(c) = self.close_bracket(s + 2, last, e) else {
            self.push(s + 2, e, Role::ImageAlt, None);
            return;
        };
        self.push(s + 2, c, Role::ImageAlt, None);
        self.hidden(c, c + 1, g);
        match link_type {
            LinkType::Collapsed | LinkType::CollapsedUnknown => self.hidden(c + 1, e, g),
            _ => self.push(c + 1, e, Role::ImagePath, None),
        }
    }

    // ------------------------------------------------------------------ output

    fn finish(mut self) -> Document {
        self.flush_run();
        while self.di < self.defs.len() {
            let d = self.defs[self.di];
            self.di += 1;
            self.def_block(d);
        }
        let idx = CharIndex::new(self.src);
        let wins: Vec<(usize, usize)> = self.blocks.iter().map(|b| (b.from, b.to)).collect();
        let mut spans: Vec<Span> = self
            .spans
            .drain(..)
            .map(|r| Span {
                range: idx.range(r.s, r.e),
                role: r.role,
                group: r.group,
            })
            .collect();
        sort_spans(&mut spans, &wins);
        let groups: Vec<RevealGroup> = self
            .groups
            .drain(..)
            .map(|(s, e)| RevealGroup {
                trigger: idx.range(s, e),
            })
            .collect();
        let mut decorations: Vec<Decoration> = self
            .decos
            .drain(..)
            .map(|d| Decoration {
                range: idx.range(d.s, d.e),
                kind: d.kind,
            })
            .filter(|d| !d.range.is_empty())
            .collect();
        decorations.sort_by_key(|d| (d.range.start, d.range.end));
        let mut links: Vec<LinkSpan> = self
            .links
            .drain(..)
            .map(|l| LinkSpan {
                text: idx.range(l.text.0, l.text.1),
                full: idx.range(l.full.0, l.full.1),
                dest: l.dest,
                kind: l.kind,
            })
            .collect();
        links.sort_by_key(|l| (l.full.start, l.full.end));
        let tasks: Vec<TaskSpan> = self
            .tasks
            .drain(..)
            .map(|t| TaskSpan {
                bracket: idx.range(t.s, t.e),
                checked: t.checked,
            })
            .collect();
        let code_blocks: Vec<CodeBlockSpan> = self
            .codes
            .drain(..)
            .map(|c| CodeBlockSpan {
                content: idx.range(c.s, c.e),
                lang: c.lang,
            })
            .collect();
        let lines = &self.lines;
        let tables: Vec<TableSpan> = self
            .tables
            .drain(..)
            .map(|t| TableSpan {
                range: idx.range(t.s, t.e),
                align: t.align,
                oversized: t.oversized,
                rows: t
                    .rows
                    .into_iter()
                    .map(|r| TableRowSpan {
                        line: idx.range(lines.start(r.line), lines.end(r.line)),
                        cells: r.cells.iter().map(|&(a, z)| idx.range(a, z)).collect(),
                        pipes: r.pipes.iter().map(|&p| idx.char_of(p)).collect(),
                        header: r.header,
                        delimiter: r.delimiter,
                    })
                    .collect(),
            })
            .collect();

        let mut doc = Document {
            spans,
            groups,
            decorations,
            links,
            tasks,
            code_blocks,
            tables,
            blocks: Vec::with_capacity(self.blocks.len()),
            frontmatter: self.frontmatter.map(|(s, e)| idx.range(s, e)),
            depth_capped: self.depth_capped,
            char_len: idx.char_len(),
        };
        let mut blocks = Vec::with_capacity(self.blocks.len());
        let mut sw = Sweeps::new(&doc);
        for b in &self.blocks {
            let range = idx.range(b.s, b.e);
            if range.is_empty() {
                continue;
            }
            let hash = block_hash(&doc, &mut sw, self.b.get(b.s..b.e).unwrap_or(&[]), &range);
            blocks.push(BlockSpan { range, hash });
        }
        doc.blocks = blocks;
        doc
    }
}

fn span_key(s: &Span) -> (usize, usize, Role, Option<GroupId>) {
    (s.range.start, s.range.end, s.role, s.group)
}

/// Sorts spans by (start, end), drops empty and duplicate spans, and makes the hiding
/// markers (`Hidden`, `Transparent`) disjoint: where two overlap, the one that starts
/// first keeps the overlap. Every block's spans lie inside the block and blocks are in
/// order, so sorting each block's window sorts the whole vector; a final check falls
/// back to a full sort if that ever does not hold.
fn sort_spans(spans: &mut Vec<Span>, wins: &[(usize, usize)]) {
    let by_key = |a: &Span, b: &Span| span_key(a).cmp(&span_key(b));
    for &(a, z) in wins {
        if let Some(w) = spans.get_mut(a..z) {
            w.sort_by(by_key);
        }
    }
    if !spans.is_sorted_by(|a, b| by_key(a, b).is_le()) {
        spans.sort_by(by_key);
    }
    let mut reach = 0;
    let mut moved = false;
    for s in spans.iter_mut() {
        if s.role.is_hiding() && !s.range.is_empty() {
            if s.range.start < reach {
                s.range.start = reach.min(s.range.end);
                moved = true;
            }
            reach = reach.max(s.range.end);
        }
    }
    spans.retain(|s| !s.range.is_empty());
    if moved {
        spans.sort_by(by_key);
    }
    spans.dedup();
}

/// FNV-1a over a line's bytes: where a large block is cut into parts.
fn line_hash(line: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &c in line {
        h ^= u64::from(c);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // The low bits of FNV-1a mix poorly for short lines.
    h ^ (h >> 29)
}

fn first_word(info: &str) -> Option<String> {
    info.split(|c: char| c.is_whitespace() || c == ',')
        .find(|w| !w.is_empty())
        .map(str::to_lowercase)
}

/// Walks a list sorted by start alongside the (sorted, disjoint) blocks.
struct Sweep<'d, T> {
    items: &'d [T],
    pos: usize,
}

impl<'d, T> Sweep<'d, T> {
    fn new(items: &'d [T]) -> Self {
        Sweep { items, pos: 0 }
    }

    /// The items whose start lies in `range`; ranges must be given in increasing order.
    fn take(&mut self, range: &Range<usize>, start: impl Fn(&T) -> usize) -> &'d [T] {
        while self
            .items
            .get(self.pos)
            .is_some_and(|x| start(x) < range.start)
        {
            self.pos += 1;
        }
        let a = self.pos;
        while self
            .items
            .get(self.pos)
            .is_some_and(|x| start(x) < range.end)
        {
            self.pos += 1;
        }
        &self.items[a..self.pos]
    }
}

/// One cursor per side table, for hashing blocks in order.
struct Sweeps<'d> {
    spans: Sweep<'d, Span>,
    decos: Sweep<'d, Decoration>,
    links: Sweep<'d, LinkSpan>,
    tasks: Sweep<'d, TaskSpan>,
    codes: Sweep<'d, CodeBlockSpan>,
    tables: Sweep<'d, TableSpan>,
}

impl<'d> Sweeps<'d> {
    fn new(doc: &'d Document) -> Self {
        Sweeps {
            spans: Sweep::new(&doc.spans),
            decos: Sweep::new(&doc.decorations),
            links: Sweep::new(&doc.links),
            tasks: Sweep::new(&doc.tasks),
            codes: Sweep::new(&doc.code_blocks),
            tables: Sweep::new(&doc.tables),
        }
    }
}

/// Hash of a block's source and of everything inside it, relative to the block start.
/// Indices into other tables (group ids, task and table numbers) are left out so that
/// a block that only moved hashes the same.
fn block_hash(doc: &Document, sw: &mut Sweeps<'_>, source: &[u8], range: &Range<usize>) -> u64 {
    let base = range.start;
    let rel = |r: &Range<usize>| (r.start.wrapping_sub(base), r.end.wrapping_sub(base));
    let mut h = BlockHasher::new();
    source.hash(&mut h);
    for s in sw.spans.take(range, |s| s.range.start) {
        let (a, z) = rel(&s.range);
        h.write_u64(((a as u64) << 32) ^ z as u64);
        let trigger = s
            .group
            .and_then(|g| doc.groups.get(g as usize))
            .map_or(u64::MAX, |g| {
                let (ta, tz) = rel(&g.trigger);
                ((ta as u64) << 32) ^ tz as u64
            });
        h.write_u64(role_code(s.role));
        h.write_u64(trigger);
    }
    for d in sw.decos.take(range, |d| d.range.start) {
        rel(&d.range).hash(&mut h);
        match &d.kind {
            DecorationKind::Bullet { depth } => (0u8, *depth).hash(&mut h),
            DecorationKind::TaskBox { .. } => 1u8.hash(&mut h),
            DecorationKind::QuoteBar { depth } => (2u8, *depth).hash(&mut h),
            DecorationKind::CalloutBar { kind } => (3u8, *kind).hash(&mut h),
            DecorationKind::Rule => 4u8.hash(&mut h),
            DecorationKind::TableGrid { .. } => 5u8.hash(&mut h),
        }
    }
    for l in sw.links.take(range, |l| l.full.start) {
        (rel(&l.text), rel(&l.full), &l.dest, l.kind as u8).hash(&mut h);
    }
    for t in sw.tasks.take(range, |t| t.bracket.start) {
        (rel(&t.bracket), t.checked).hash(&mut h);
    }
    for c in sw.codes.take(range, |c| c.content.start) {
        (rel(&c.content), &c.lang).hash(&mut h);
    }
    for t in sw.tables.take(range, |t| t.range.start) {
        (rel(&t.range), t.oversized).hash(&mut h);
        for a in &t.align {
            (*a as u8).hash(&mut h);
        }
        for r in &t.rows {
            (rel(&r.line), r.header, r.delimiter).hash(&mut h);
            for c in &r.cells {
                rel(c).hash(&mut h);
            }
            for &p in &r.pipes {
                p.wrapping_sub(base).hash(&mut h);
            }
        }
    }
    not_reserved(h.finish())
}

/// [`BlockSpan::NO_HASH`] means "hash unknown" to the applied-tag model; a computed
/// hash never takes that value.
fn not_reserved(h: u64) -> u64 {
    if h == BlockSpan::NO_HASH { 1 } else { h }
}

/// A distinct number for every `Role` value.
fn role_code(r: Role) -> u64 {
    let (tag, arg): (u64, u64) = match r {
        Role::Strong => (0, 0),
        Role::Emphasis => (1, 0),
        Role::Strikethrough => (2, 0),
        Role::InlineCode => (3, 0),
        Role::Link => (4, 0),
        Role::ImageAlt => (5, 0),
        Role::ImagePath => (6, 0),
        Role::TableHeader => (7, 0),
        Role::Hidden => (8, 0),
        Role::Transparent => (9, 0),
        Role::Muted => (10, 0),
        Role::Heading(n) => (11, u64::from(n)),
        Role::Quote(n) => (12, u64::from(n)),
        Role::Callout(k) => (13, k as u64),
        Role::CalloutTitle(k) => (14, k as u64),
        Role::CodeBlock => (15, 0),
        Role::Frontmatter => (16, 0),
        Role::ListItem(n) => (17, u64::from(n)),
        Role::TableRow => (18, 0),
        Role::HorizontalRule => (19, 0),
    };
    (tag << 8) | arg
}

/// Small multiply-rotate hasher (FxHash-style) with a final avalanche. A change in any
/// single word of the hashed sequence always changes the result; std's SipHash was a
/// tenth of the whole parse time here.
struct BlockHasher(u64);

impl BlockHasher {
    const K: u64 = 0x517c_c1b7_2722_0a95;

    fn new() -> Self {
        BlockHasher(0x243f_6a88_85a3_08d3)
    }

    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(Self::K);
    }
}

impl Hasher for BlockHasher {
    fn finish(&self) -> u64 {
        // splitmix64 finalizer.
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for c in chunks {
            self.add(u64::from_le_bytes(*c));
        }
        if !rest.is_empty() {
            let mut w = [0u8; 8];
            w[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(w) ^ ((rest.len() as u64) << 59));
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    fn write_u16(&mut self, i: u16) {
        self.add(u64::from(i));
    }

    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computed_hashes_avoid_the_reserved_value() {
        assert_eq!(not_reserved(BlockSpan::NO_HASH), 1);
        assert_eq!(not_reserved(7), 7);
        assert_eq!(not_reserved(u64::MAX), u64::MAX);
    }

    #[test]
    fn hasher_separates_single_word_changes_and_lengths() {
        let hash = |b: &[u8]| {
            let mut h = BlockHasher::new();
            b.hash(&mut h);
            h.finish()
        };
        let base = b"# heading with some text\n".to_vec();
        let h0 = hash(&base);
        for i in 0..base.len() {
            let mut m = base.clone();
            m[i] ^= 1;
            assert_ne!(hash(&m), h0, "byte {i}");
        }
        assert_ne!(hash(b""), hash(b"\0"));
        assert_ne!(hash(b"a"), hash(b"a\0"));
    }
}
