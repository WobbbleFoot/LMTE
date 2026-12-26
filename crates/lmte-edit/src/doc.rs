//! One parse of the source, arranged for source edits.
//!
//! pulldown-cmark gives the block tree (leaf blocks, blockquotes, list items)
//! and the inline tree (emphasis, links, code spans) with byte ranges. On top
//! of that this module finds, per line, the container prefix (`> `, `- `,
//! continuation indentation), which pulldown-cmark does not report.
//!
//! Lines follow CommonMark: they end at `\n`, `\r\n` or a lone `\r`.

use crate::text::is_blank;
use lmte_model::frontmatter::frontmatter;
use pulldown_cmark::{Event, LinkType, MetadataBlockKind, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// The parser options LMTE renders with (design: "Parser"). Never `Options::all()`.
fn options() -> Options {
    let mut o = Options::empty();
    o.insert(Options::ENABLE_TABLES);
    o.insert(Options::ENABLE_STRIKETHROUGH);
    o.insert(Options::ENABLE_TASKLISTS);
    o.insert(Options::ENABLE_GFM);
    o
}

/// The parser's events with their byte ranges in `text`, as LMTE renders it:
/// frontmatter (only at the very start) is one metadata block, and the rest
/// is parsed on its own.
pub(crate) fn events(text: &str) -> impl Iterator<Item = (Event<'_>, Range<usize>)> {
    let front = frontmatter(text);
    let body = front.map_or(0, |f| f.body);
    let kind = MetadataBlockKind::YamlStyle;
    front
        .into_iter()
        .flat_map(move |f| {
            [
                (Event::Start(Tag::MetadataBlock(kind)), 0..f.end),
                (Event::End(TagEnd::MetadataBlock(kind)), 0..f.end),
            ]
        })
        .chain(
            Parser::new_ext(&text[body..], options())
                .into_offset_iter()
                .map(move |(ev, r)| (ev, body + r.start..body + r.end)),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub start: usize,
    /// End of the line's text, before its line ending.
    pub content_end: usize,
    /// After the line ending (equals `content_end` on the last line).
    pub end: usize,
}

/// Splits into lines. There is always at least one line; text ending in a line
/// break has a final empty line.
pub(crate) fn split_lines(text: &str) -> Vec<Line> {
    let b = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\n' => {
                lines.push(Line {
                    start,
                    content_end: i,
                    end: i + 1,
                });
                i += 1;
                start = i;
            }
            b'\r' => {
                let end = if b.get(i + 1) == Some(&b'\n') {
                    i + 2
                } else {
                    i + 1
                };
                lines.push(Line {
                    start,
                    content_end: i,
                    end,
                });
                i = end;
                start = i;
            }
            _ => i += 1,
        }
    }
    lines.push(Line {
        start,
        content_end: b.len(),
        end: b.len(),
    });
    lines
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeafKind {
    Para,
    Heading { level: u8, setext: bool },
    Code,
    Html,
    Meta,
    Table,
    Rule,
}

#[derive(Clone, Debug)]
pub(crate) struct Leaf {
    pub kind: LeafKind,
    pub range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContKind {
    Quote,
    Item { ordered: bool },
}

/// How a list item's first line is laid out.
#[derive(Clone, Debug)]
pub(crate) struct ItemInfo {
    /// The marker itself (`-`, `*`, `+`, `12.`, `3)`).
    pub marker: Range<usize>,
    /// Content indentation in columns, counted from `piece_start`.
    pub width: usize,
    /// Number written in the marker (ordered lists).
    pub number: Option<u64>,
    /// `.` / `)` for ordered items, the bullet character otherwise.
    pub delim: u8,
}

#[derive(Clone, Debug)]
pub(crate) struct Container {
    pub kind: ContKind,
    pub range: Range<usize>,
    pub parent: Option<usize>,
    pub first_line: usize,
    pub last_line: usize,
    /// `[ ]` / `[x]` of a task item.
    pub task: Option<Range<usize>>,
    pub item: Option<ItemInfo>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NodeKind {
    Strong,
    Emph,
    Strike,
    Link {
        ty: LinkType,
        dest: String,
        title: String,
        id: String,
    },
    Image,
    Code,
    Html,
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub kind: NodeKind,
    /// The whole construct, markers included.
    pub full: Range<usize>,
    /// From the first child's start to the last child's end.
    pub inner: Option<Range<usize>>,
    /// Inside an image's alt text.
    pub in_image: bool,
}

impl Node {
    /// Code spans, raw HTML, autolinks and images: never split by an edit.
    pub(crate) fn is_atomic(&self) -> bool {
        match &self.kind {
            NodeKind::Code | NodeKind::Html | NodeKind::Image => true,
            NodeKind::Link { ty, .. } => matches!(ty, LinkType::Autolink | LinkType::Email),
            _ => false,
        }
    }

    pub(crate) fn inner_or_empty(&self) -> Range<usize> {
        self.inner.clone().unwrap_or(self.full.end..self.full.end)
    }

    /// Opening markers (e.g. `**`, `[`, `<`).
    pub(crate) fn open(&self) -> Range<usize> {
        match &self.inner {
            Some(i) => self.full.start..i.start,
            None => self.full.clone(),
        }
    }

    /// Closing markers (e.g. `**`, `](url)`, `>`).
    pub(crate) fn close(&self) -> Range<usize> {
        match &self.inner {
            Some(i) => i.end..self.full.end,
            None => self.full.end..self.full.end,
        }
    }
}

/// A run of inline content: content characters, in source order.
#[derive(Clone, Debug)]
pub(crate) struct Seg {
    pub range: Range<usize>,
    /// The source is not the literal text (entity, NUL): never split.
    pub atomic: bool,
}

/// The inline content of one block: a paragraph, a heading, a table cell, or
/// the text of a tight list item.
#[derive(Clone, Debug)]
pub(crate) struct Region {
    /// The block's range (for a table cell, the cell between its pipes).
    pub block: Range<usize>,
    pub segs: Vec<Seg>,
    pub nodes: Vec<usize>,
    pub cell: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineKind {
    /// Nothing after the container prefix.
    Blank,
    Para,
    Atx,
    SetextText,
    SetextUnderline,
    /// Code block, HTML block or frontmatter.
    Verbatim,
    Table,
    Rule,
    /// Text outside any leaf block: link reference definitions, callout titles.
    Other,
}

/// One container's share of a line's prefix.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub owner: usize,
    pub range: Range<usize>,
    /// The container starts on this line (`>` or the list marker is here).
    pub first: bool,
    /// For item continuation pieces: all the indentation the item needs is there.
    pub full: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Prefix {
    pub pieces: Vec<Piece>,
    /// End of the container prefix.
    pub end: usize,
    /// Containers open on the line, outermost first (including lazily continued ones).
    pub open: Vec<usize>,
}

impl Prefix {
    /// The innermost item whose marker is on this line.
    pub(crate) fn marker_item(&self, doc: &Doc) -> Option<usize> {
        self.pieces
            .iter()
            .rev()
            .find(|p| p.first && matches!(doc.containers[p.owner].kind, ContKind::Item { .. }))
            .map(|p| p.owner)
    }

    pub(crate) fn piece_of(&self, owner: usize) -> Option<&Piece> {
        self.pieces.iter().find(|p| p.owner == owner)
    }
}

pub(crate) struct Doc<'a> {
    pub text: &'a str,
    pub lines: Vec<Line>,
    pub leaves: Vec<Leaf>,
    pub containers: Vec<Container>,
    pub nodes: Vec<Node>,
    pub regions: Vec<Region>,
}

enum Frame {
    Container {
        idx: usize,
        /// (region, leaf) of a tight item's text.
        implicit: Option<(usize, usize)>,
    },
    List {
        ordered: bool,
    },
    Leaf {
        region: Option<usize>,
    },
    Inline {
        node: usize,
    },
    Other,
}

impl<'a> Doc<'a> {
    pub(crate) fn parse(text: &'a str) -> Self {
        let mut doc = Doc {
            text,
            lines: split_lines(text),
            leaves: Vec::new(),
            containers: Vec::new(),
            nodes: Vec::new(),
            regions: Vec::new(),
        };
        let mut stack: Vec<Frame> = Vec::new();
        let mut image_depth = 0usize;
        for (ev, r) in events(text) {
            match ev {
                Event::Start(tag) => doc.start(tag, r, &mut stack, &mut image_depth),
                Event::End(_) => {
                    if let Some(Frame::Inline { node }) = stack.pop()
                        && doc.nodes[node].kind == NodeKind::Image
                    {
                        image_depth = image_depth.saturating_sub(1);
                    }
                }
                Event::Text(t) => {
                    let atomic = text.get(r.clone()) != Some(t.as_ref());
                    doc.content(r, atomic, None, &mut stack, image_depth);
                }
                Event::Code(_) => {
                    doc.content(r, true, Some(NodeKind::Code), &mut stack, image_depth)
                }
                Event::InlineHtml(_) => {
                    doc.content(r, true, Some(NodeKind::Html), &mut stack, image_depth)
                }
                Event::Html(_)
                | Event::InlineMath(_)
                | Event::DisplayMath(_)
                | Event::FootnoteReference(_) => {
                    doc.content(r, true, None, &mut stack, image_depth)
                }
                Event::SoftBreak | Event::HardBreak => doc.brk(r, &mut stack),
                Event::TaskListMarker(_) => doc.task(r, &mut stack),
                Event::Rule => {
                    close_implicit(&mut stack);
                    doc.leaves.push(Leaf {
                        kind: LeafKind::Rule,
                        range: r,
                    });
                }
            }
        }
        debug_assert!(
            doc.leaves
                .windows(2)
                .all(|w| w[0].range.start <= w[1].range.start)
        );
        debug_assert!(
            doc.regions
                .windows(2)
                .all(|w| w[0].block.end <= w[1].block.start),
            "regions out of order"
        );
        doc.finish_containers();
        doc
    }

    fn current_container(stack: &[Frame]) -> Option<usize> {
        stack.iter().rev().find_map(|f| match f {
            Frame::Container { idx, .. } => Some(*idx),
            _ => None,
        })
    }

    fn start(
        &mut self,
        tag: Tag,
        r: Range<usize>,
        stack: &mut Vec<Frame>,
        image_depth: &mut usize,
    ) {
        match tag {
            Tag::BlockQuote(_) | Tag::Item => {
                close_implicit(stack);
                let kind = if matches!(tag, Tag::Item) {
                    let ordered = stack.iter().rev().find_map(|f| match f {
                        Frame::List { ordered } => Some(*ordered),
                        _ => None,
                    });
                    ContKind::Item {
                        ordered: ordered.unwrap_or(false),
                    }
                } else {
                    ContKind::Quote
                };
                let parent = Self::current_container(stack);
                self.containers.push(Container {
                    kind,
                    range: r,
                    parent,
                    first_line: 0,
                    last_line: 0,
                    task: None,
                    item: None,
                });
                stack.push(Frame::Container {
                    idx: self.containers.len() - 1,
                    implicit: None,
                });
            }
            Tag::List(start) => {
                close_implicit(stack);
                stack.push(Frame::List {
                    ordered: start.is_some(),
                });
            }
            Tag::Paragraph | Tag::Heading { .. } => {
                close_implicit(stack);
                let kind = match tag {
                    Tag::Heading { level, .. } => LeafKind::Heading {
                        level: level as u8,
                        setext: !is_atx_start(self.text, r.start),
                    },
                    _ => LeafKind::Para,
                };
                self.leaves.push(Leaf {
                    kind,
                    range: r.clone(),
                });
                self.regions.push(Region {
                    block: r,
                    segs: Vec::new(),
                    nodes: Vec::new(),
                    cell: false,
                });
                stack.push(Frame::Leaf {
                    region: Some(self.regions.len() - 1),
                });
            }
            Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::MetadataBlock(_) | Tag::Table(_) => {
                close_implicit(stack);
                let kind = match tag {
                    Tag::CodeBlock(_) => LeafKind::Code,
                    Tag::HtmlBlock => LeafKind::Html,
                    Tag::MetadataBlock(_) => LeafKind::Meta,
                    _ => LeafKind::Table,
                };
                self.leaves.push(Leaf { kind, range: r });
                stack.push(Frame::Leaf { region: None });
            }
            Tag::TableCell => {
                self.regions.push(Region {
                    block: r,
                    segs: Vec::new(),
                    nodes: Vec::new(),
                    cell: true,
                });
                stack.push(Frame::Leaf {
                    region: Some(self.regions.len() - 1),
                });
            }
            Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Link { .. }
            | Tag::Image { .. } => {
                let mut r = r;
                let kind = match tag {
                    Tag::Emphasis => NodeKind::Emph,
                    Tag::Strong => NodeKind::Strong,
                    Tag::Strikethrough => NodeKind::Strike,
                    Tag::Image { link_type, .. } => {
                        if matches!(link_type, LinkType::Collapsed | LinkType::CollapsedUnknown)
                            && self.text[r.end..].starts_with("[]")
                        {
                            r.end += 2;
                        }
                        NodeKind::Image
                    }
                    Tag::Link {
                        link_type,
                        dest_url,
                        title,
                        id,
                    } => {
                        if matches!(link_type, LinkType::Collapsed | LinkType::CollapsedUnknown)
                            && self.text[r.end..].starts_with("[]")
                        {
                            r.end += 2;
                        }
                        NodeKind::Link {
                            ty: link_type,
                            dest: dest_url.to_string(),
                            title: title.to_string(),
                            id: id.to_string(),
                        }
                    }
                    _ => unreachable!(),
                };
                let Some(region) = self.region_for(&r, stack) else {
                    stack.push(Frame::Other);
                    return;
                };
                self.note_child(&r, stack);
                let is_image = kind == NodeKind::Image;
                self.nodes.push(Node {
                    kind,
                    full: r,
                    inner: None,
                    in_image: *image_depth > 0,
                });
                let node = self.nodes.len() - 1;
                self.regions[region].nodes.push(node);
                stack.push(Frame::Inline { node });
                if is_image {
                    *image_depth += 1;
                }
            }
            _ => {
                close_implicit(stack);
                stack.push(Frame::Other);
            }
        }
    }

    /// The region inline content at `r` belongs to, creating the implicit
    /// paragraph of a tight list item when needed.
    fn region_for(&mut self, r: &Range<usize>, stack: &mut [Frame]) -> Option<usize> {
        let frame = stack
            .iter_mut()
            .rev()
            .find(|f| !matches!(f, Frame::Inline { .. }))?;
        match frame {
            Frame::Leaf { region } => *region,
            Frame::Container { idx, implicit } => {
                if !matches!(self.containers[*idx].kind, ContKind::Item { .. }) {
                    return None;
                }
                match implicit {
                    Some((reg, leaf)) => {
                        let (reg, leaf) = (*reg, *leaf);
                        let leaf = &mut self.leaves[leaf];
                        leaf.range.end = leaf.range.end.max(r.end);
                        self.regions[reg].block.end = self.regions[reg].block.end.max(r.end);
                        Some(reg)
                    }
                    None => {
                        self.leaves.push(Leaf {
                            kind: LeafKind::Para,
                            range: r.clone(),
                        });
                        self.regions.push(Region {
                            block: r.clone(),
                            segs: Vec::new(),
                            nodes: Vec::new(),
                            cell: false,
                        });
                        let reg = self.regions.len() - 1;
                        *implicit = Some((reg, self.leaves.len() - 1));
                        Some(reg)
                    }
                }
            }
            _ => None,
        }
    }

    /// Records `r` as a child of the innermost open inline node.
    fn note_child(&mut self, r: &Range<usize>, stack: &[Frame]) {
        if let Some(Frame::Inline { node }) = stack.last() {
            let n = &mut self.nodes[*node];
            n.inner = Some(match n.inner.take() {
                None => r.clone(),
                Some(i) => i.start.min(r.start)..i.end.max(r.end),
            });
        }
    }

    fn content(
        &mut self,
        r: Range<usize>,
        atomic: bool,
        node: Option<NodeKind>,
        stack: &mut [Frame],
        image_depth: usize,
    ) {
        let Some(region) = self.region_for(&r, stack) else {
            return;
        };
        self.note_child(&r, stack);
        let mut seg = r.clone();
        // A backslash escape: the backslash belongs to the escaped character.
        if seg.start > 0
            && self.text.as_bytes()[seg.start - 1] == b'\\'
            && self
                .text
                .as_bytes()
                .get(seg.start)
                .is_some_and(|b| b.is_ascii_punctuation())
            && self.regions[region]
                .segs
                .last()
                .is_none_or(|s| s.range.end < seg.start)
        {
            seg.start -= 1;
        }
        self.regions[region].segs.push(Seg { range: seg, atomic });
        if let Some(kind) = node {
            self.nodes.push(Node {
                kind,
                full: r,
                inner: None,
                in_image: image_depth > 0,
            });
            let n = self.nodes.len() - 1;
            self.regions[region].nodes.push(n);
        }
    }

    fn brk(&mut self, r: Range<usize>, stack: &mut [Frame]) {
        if self.region_for(&r, stack).is_some() {
            self.note_child(&r, stack);
        }
    }

    fn task(&mut self, r: Range<usize>, stack: &mut [Frame]) {
        if let Some(c) = Self::current_container(stack) {
            self.containers[c].task = Some(r);
        }
    }

    fn finish_containers(&mut self) {
        for i in 0..self.containers.len() {
            let r = self.containers[i].range.clone();
            let first = self.line_of(r.start);
            let last = self.line_of(r.end.saturating_sub(1).max(r.start));
            self.containers[i].first_line = first;
            self.containers[i].last_line = last;
        }
        // Item layouts, outermost first (containers are in document order, so
        // an item's ancestors come before it).
        for i in 0..self.containers.len() {
            if matches!(self.containers[i].kind, ContKind::Item { .. }) {
                let line = self.containers[i].first_line;
                let (_, info) = self.scan_line(line, Some(i));
                self.containers[i].item = info;
            }
        }
    }

    /// Index of the line containing byte `p` (the last line for `p == len`).
    pub(crate) fn line_of(&self, p: usize) -> usize {
        match self.lines.binary_search_by(|l| l.start.cmp(&p)) {
            Ok(i) => {
                // Several lines can start at `p` only for the final empty line.
                let mut i = i;
                while i + 1 < self.lines.len() && self.lines[i + 1].start == p {
                    i += 1;
                }
                i
            }
            Err(i) => i - 1,
        }
    }

    pub(crate) fn line_text(&self, li: usize) -> &'a str {
        let l = self.lines[li];
        &self.text[l.start..l.content_end]
    }

    /// Containers open on line `li`, outermost first.
    fn open_containers(&self, li: usize) -> Vec<usize> {
        let line = self.lines[li];
        let limit = if line.end > line.start {
            line.end
        } else {
            line.start + 1
        };
        // Last container starting before the end of the line.
        let n = self.containers.partition_point(|c| c.range.start < limit);
        let mut out = Vec::new();
        if n == 0 {
            return out;
        }
        let mut cur = Some(n - 1);
        while let Some(c) = cur {
            let cont = &self.containers[c];
            if cont.range.end > line.start {
                break;
            }
            cur = cont.parent;
        }
        while let Some(c) = cur {
            out.push(c);
            cur = self.containers[c].parent;
        }
        out.reverse();
        out
    }

    /// The container prefix of line `li`.
    pub(crate) fn prefix(&self, li: usize) -> Prefix {
        self.scan_line(li, None).0
    }

    /// Scans line `li` for container prefixes. When `want` names an item that
    /// starts on this line, also returns its layout.
    fn scan_line(&self, li: usize, want: Option<usize>) -> (Prefix, Option<ItemInfo>) {
        let line = self.lines[li];
        let b = self.text.as_bytes();
        let open = self.open_containers(li);
        let mut pieces = Vec::new();
        let mut pos = line.start;
        let mut col = 0usize;
        let mut wanted = None;
        let end = line.content_end;
        for &c in &open {
            let cont = &self.containers[c];
            let starts_here = cont.first_line == li;
            match cont.kind {
                ContKind::Quote => {
                    let (p2, col2) = skip_spaces(b, pos, end, col, 3);
                    if p2 < end && b[p2] == b'>' {
                        let mut p3 = p2 + 1;
                        let mut col3 = col2 + 1;
                        if p3 < end && (b[p3] == b' ' || b[p3] == b'\t') {
                            col3 = if b[p3] == b'\t' {
                                next_tab(col3)
                            } else {
                                col3 + 1
                            };
                            p3 += 1;
                        }
                        pieces.push(Piece {
                            owner: c,
                            range: pos..p3,
                            first: starts_here,
                            full: true,
                        });
                        pos = p3;
                        col = col3;
                    } else {
                        break;
                    }
                }
                ContKind::Item { .. } => {
                    if starts_here {
                        // The marker: pulldown-cmark's item range starts at it
                        // or at the indentation before it.
                        let mut ms = cont.range.start;
                        if ms < pos
                            || ms > end
                            || !b[pos..ms].iter().all(|&x| x == b' ' || x == b'\t')
                        {
                            ms = pos;
                        }
                        ms = skip_ws(b, ms, end);
                        let ms_col = col_after(b, pos, ms, col);
                        let me = marker_end(b, ms, end);
                        if me == ms {
                            break;
                        }
                        let me_col = ms_col + (me - ms);
                        let mut sp = me;
                        let mut sp_col = me_col;
                        while sp < end && (b[sp] == b' ' || b[sp] == b'\t') {
                            sp_col = if b[sp] == b'\t' {
                                next_tab(sp_col)
                            } else {
                                sp_col + 1
                            };
                            sp += 1;
                        }
                        let spacing = sp_col - me_col;
                        let (content_start, width) = if sp >= end {
                            (sp, me_col + 1 - col)
                        } else if (1..=4).contains(&spacing) {
                            (sp, sp_col - col)
                        } else {
                            (me + 1, me_col + 1 - col)
                        };
                        if want == Some(c) {
                            let (number, delim) = if b[ms].is_ascii_digit() {
                                (self.text[ms..me - 1].parse::<u64>().ok(), b[me - 1])
                            } else {
                                (None, b[ms])
                            };
                            wanted = Some(ItemInfo {
                                marker: ms..me,
                                width,
                                number,
                                delim,
                            });
                        }
                        pieces.push(Piece {
                            owner: c,
                            range: pos..content_start,
                            first: true,
                            full: true,
                        });
                        col = if content_start == sp {
                            sp_col
                        } else {
                            me_col + 1
                        };
                        pos = content_start;
                    } else {
                        let Some(info) = &cont.item else {
                            break;
                        };
                        let need = col + info.width;
                        let mut p = pos;
                        let mut cc = col;
                        while p < end && cc < need && (b[p] == b' ' || b[p] == b'\t') {
                            cc = if b[p] == b'\t' { next_tab(cc) } else { cc + 1 };
                            p += 1;
                        }
                        let full = cc >= need;
                        if full || p >= end {
                            pieces.push(Piece {
                                owner: c,
                                range: pos..p,
                                first: false,
                                full,
                            });
                            pos = p;
                            col = cc;
                            if !full {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
            }
        }
        (
            Prefix {
                pieces,
                end: pos,
                open,
            },
            wanted,
        )
    }

    /// The leaf block on line `li`, if any.
    pub(crate) fn leaf_at_line(&self, li: usize) -> Option<usize> {
        let line = self.lines[li];
        if line.end == line.start {
            return None;
        }
        let n = self.leaves.partition_point(|l| l.range.start < line.end);
        if n == 0 {
            return None;
        }
        let l = &self.leaves[n - 1];
        (l.range.end > line.start).then_some(n - 1)
    }

    pub(crate) fn line_kind(&self, li: usize) -> LineKind {
        match self.leaf_at_line(li) {
            None => {
                // Blank after the prefix, or after an empty task item's box.
                let p = self.prefix(li);
                let line = self.lines[li];
                let mut pos = p.end;
                if let Some(item) = p.marker_item(self)
                    && let Some(task) = &self.containers[item].task
                    && task.start >= pos
                    && task.end <= line.content_end
                    && is_blank(&self.text[pos..task.start])
                {
                    pos = task.end;
                }
                if is_blank(&self.text[pos..line.content_end]) {
                    LineKind::Blank
                } else {
                    LineKind::Other
                }
            }
            Some(l) => {
                let leaf = &self.leaves[l];
                match leaf.kind {
                    LeafKind::Para => LineKind::Para,
                    LeafKind::Heading { setext: false, .. } => LineKind::Atx,
                    LeafKind::Heading { setext: true, .. } => {
                        if li == self.line_of(leaf.range.end - 1) {
                            LineKind::SetextUnderline
                        } else {
                            LineKind::SetextText
                        }
                    }
                    LeafKind::Code | LeafKind::Html | LeafKind::Meta => LineKind::Verbatim,
                    LeafKind::Table => LineKind::Table,
                    LeafKind::Rule => LineKind::Rule,
                }
            }
        }
    }

    /// Where the line's text starts: after container prefixes, a task box and
    /// an ATX heading marker.
    pub(crate) fn text_start(&self, li: usize) -> usize {
        let p = self.prefix(li);
        let line = self.lines[li];
        let mut pos = p.end;
        if let Some(item) = p.marker_item(self)
            && let Some(task) = &self.containers[item].task
            && task.start >= pos
            && task.end <= line.content_end
            && self.text[pos..task.start].trim().is_empty()
        {
            pos = skip_ws(self.text.as_bytes(), task.end, line.content_end);
        }
        if self.line_kind(li) == LineKind::Atx
            && let Some(atx) = parse_atx(self.text, pos, line.content_end)
        {
            pos = atx.text_start;
        }
        pos
    }

    /// Lines touched by a selection of bytes `s..e`. A non-empty selection that
    /// ends at the very start of a line does not touch that line.
    pub(crate) fn touched_lines(&self, s: usize, e: usize) -> Range<usize> {
        let first = self.line_of(s);
        let mut last = self.line_of(e);
        if e > s && last > first && self.lines[last].start == e {
            last -= 1;
        }
        first..last + 1
    }

    /// Regions whose block intersects `s..e` (or contains the caret `s` when
    /// empty). Regions are disjoint and in document order.
    pub(crate) fn regions_in(&self, s: usize, e: usize) -> impl Iterator<Item = usize> + '_ {
        let first = self.regions.partition_point(|r| r.block.end < s);
        self.regions[first..]
            .iter()
            .enumerate()
            .take_while(move |(_, r)| {
                if s == e {
                    r.block.start <= s
                } else {
                    r.block.start < e
                }
            })
            .filter(move |(_, r)| {
                if s == e {
                    r.block.start <= s && s <= r.block.end
                } else {
                    r.block.start < e && r.block.end > s
                }
            })
            .map(move |(i, _)| first + i)
    }

    /// True when byte `p` lies inside a table (for clear formatting).
    pub(crate) fn in_table(&self, p: usize) -> bool {
        let n = self.leaves.partition_point(|l| l.range.start <= p);
        n > 0 && {
            let l = &self.leaves[n - 1];
            l.kind == LeafKind::Table && p < l.range.end
        }
    }
}

fn close_implicit(stack: &mut [Frame]) {
    if let Some(Frame::Container { implicit, .. }) = stack.last_mut() {
        *implicit = None;
    }
}

fn next_tab(col: usize) -> usize {
    (col / 4 + 1) * 4
}

/// Skips up to `max` columns of spaces/tabs.
fn skip_spaces(b: &[u8], mut p: usize, end: usize, mut col: usize, max: usize) -> (usize, usize) {
    let start_col = col;
    while p < end && (b[p] == b' ' || b[p] == b'\t') {
        let nc = if b[p] == b'\t' {
            next_tab(col)
        } else {
            col + 1
        };
        if nc - start_col > max {
            break;
        }
        col = nc;
        p += 1;
    }
    (p, col)
}

fn col_after(b: &[u8], from: usize, to: usize, mut col: usize) -> usize {
    for &x in &b[from..to] {
        col = if x == b'\t' { next_tab(col) } else { col + 1 };
    }
    col
}

pub(crate) fn skip_ws(b: &[u8], mut p: usize, end: usize) -> usize {
    while p < end && (b[p] == b' ' || b[p] == b'\t') {
        p += 1;
    }
    p
}

/// End of a list marker starting at `p` (`p` itself when there is none).
fn marker_end(b: &[u8], p: usize, end: usize) -> usize {
    if p >= end {
        return p;
    }
    match b[p] {
        b'-' | b'*' | b'+' => p + 1,
        b'0'..=b'9' => {
            let mut q = p;
            while q < end && q - p < 9 && b[q].is_ascii_digit() {
                q += 1;
            }
            if q < end && (b[q] == b'.' || b[q] == b')') {
                q + 1
            } else {
                p
            }
        }
        _ => p,
    }
}

/// An ATX heading marker.
#[derive(Clone, Debug)]
pub(crate) struct Atx {
    pub hashes: Range<usize>,
    pub level: usize,
    /// Start of the heading text (after the hashes and their spaces).
    pub text_start: usize,
    /// Optional closing sequence, with the spaces before it, to the line end.
    pub closing: Option<Range<usize>>,
}

fn is_atx_start(text: &str, p: usize) -> bool {
    let end = text[p..].find(['\n', '\r']).map_or(text.len(), |i| p + i);
    parse_atx(text, p, end).is_some()
}

/// Parses an ATX heading marker at `from` (up to 3 spaces of indentation).
pub(crate) fn parse_atx(text: &str, from: usize, end: usize) -> Option<Atx> {
    let b = text.as_bytes();
    let mut i = from;
    let mut sp = 0;
    while i < end && b[i] == b' ' && sp < 3 {
        i += 1;
        sp += 1;
    }
    let hs = i;
    while i < end && b[i] == b'#' {
        i += 1;
    }
    let level = i - hs;
    if level == 0 || level > 6 || (i < end && b[i] != b' ' && b[i] != b'\t') {
        return None;
    }
    let he = i;
    let ts = skip_ws(b, i, end);
    let mut e = end;
    while e > ts && (b[e - 1] == b' ' || b[e - 1] == b'\t') {
        e -= 1;
    }
    let mut c = e;
    while c > ts && b[c - 1] == b'#' {
        c -= 1;
    }
    let closing = if c < e && (c == ts || b[c - 1] == b' ' || b[c - 1] == b'\t') {
        let mut w = c;
        while w > ts && (b[w - 1] == b' ' || b[w - 1] == b'\t') {
            w -= 1;
        }
        Some(w..end)
    } else {
        None
    };
    Some(Atx {
        hashes: hs..he,
        level,
        text_start: ts,
        closing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_on_all_commonmark_endings() {
        let l = split_lines("a\nb\r\nc\rd");
        let spans: Vec<_> = l.iter().map(|l| (l.start, l.content_end, l.end)).collect();
        assert_eq!(spans, vec![(0, 1, 2), (2, 3, 5), (5, 6, 7), (7, 8, 8)]);
        let l = split_lines("");
        assert_eq!(l.len(), 1);
        let l = split_lines("x\n");
        assert_eq!(l.last().unwrap().start, 2);
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn prefixes_of_nested_containers() {
        let text = "> - a\n>   b\n> c\n";
        let doc = Doc::parse(text);
        let p0 = doc.prefix(0);
        assert_eq!(p0.end, 4);
        assert_eq!(p0.pieces.len(), 2);
        let p1 = doc.prefix(1);
        assert_eq!(p1.end, 10);
        assert!(p1.pieces.iter().all(|p| !p.first));
        // Lazy line: the item piece is missing.
        let p2 = doc.prefix(2);
        assert_eq!(p2.end, 14);
        assert_eq!(p2.pieces.len(), 1);
    }

    #[test]
    fn item_layout() {
        let text = "10.  x\n     y\n-      code\n";
        let doc = Doc::parse(text);
        let items: Vec<_> = doc
            .containers
            .iter()
            .filter_map(|c| c.item.clone())
            .collect();
        assert_eq!(items[0].number, Some(10));
        assert_eq!(items[0].width, 5);
        assert_eq!(doc.prefix(0).end, 5);
        assert_eq!(doc.prefix(1).end, 12);
        // Five or more spaces: content is indented code, width is marker + 1.
        assert_eq!(items[1].width, 2);
        assert_eq!(items[1].delim, b'-');
    }

    #[test]
    fn line_kinds() {
        let text = "# A\n\nSetext\n===\n\n```\nx\n```\n\n| a |\n|---|\n\n---\n\n[r]: /u\n";
        let doc = Doc::parse(text);
        let kinds: Vec<_> = (0..doc.lines.len()).map(|i| doc.line_kind(i)).collect();
        use LineKind::*;
        assert_eq!(
            kinds,
            vec![
                Atx,
                Blank,
                SetextText,
                SetextUnderline,
                Blank,
                Verbatim,
                Verbatim,
                Verbatim,
                Blank,
                Table,
                Table,
                Blank,
                Rule,
                Blank,
                Other,
                Blank
            ]
        );
    }

    #[test]
    fn atx_parsing() {
        let t = "## Foo ##  ";
        let a = parse_atx(t, 0, t.len()).unwrap();
        assert_eq!(a.level, 2);
        assert_eq!(a.text_start, 3);
        assert_eq!(a.closing, Some(6..11));
        let t = "#";
        let a = parse_atx(t, 0, 1).unwrap();
        assert_eq!(a.text_start, 1);
        assert!(a.closing.is_none());
        assert!(parse_atx("#foo", 0, 4).is_none());
        assert!(parse_atx("####### x", 0, 9).is_none());
        let t = "# foo \\#";
        assert!(parse_atx(t, 0, t.len()).unwrap().closing.is_none());
    }
}
