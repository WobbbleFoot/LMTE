//! Shared data model for LMTE.
//!
//! The Markdown layer (`lmte-md`) turns source text into a [`Document`]: styled
//! [`Span`]s plus side tables (links, task boxes, code blocks, tables, drawn
//! decorations), all in **character offsets** (Unicode scalar values), which is
//! what `GtkTextBuffer` counts. The GTK view (`lmte-view`) turns spans into tags.
//!
//! Between a parse snapshot and the moment its result is applied, the buffer keeps
//! changing. [`edit`] records those edits and maps ranges through them with GTK's
//! own tag-gravity rule. [`applied`] keeps a model of the tags actually in the
//! buffer and diffs a new document against it, so only changed coverage is touched.
//!
//! The view keeps a parse result as a [`BlockDoc`] ([`blocks`]): the same items
//! stored relative to the block that holds them, so mapping an edit costs the
//! blocks it touches and a caret move's diff costs the blocks around it,
//! whatever the size of the document. [`Document`] stays the parser's output
//! and the reference: a [`BlockDoc`] resolves to exactly the [`Document`] that
//! [`Document::map_through`] gives.
//!
//! This crate has no GTK dependency; everything here is unit-testable.

pub mod applied;
pub mod blocks;
pub mod edit;
pub mod frontmatter;
pub mod offsets;

#[cfg(test)]
mod testkit;

pub use blocks::BlockDoc;
use std::ops::Range;

/// A half-open range of character offsets into the buffer text.
pub type CharRange = Range<usize>;

/// Index into [`Document::groups`].
pub type GroupId = u32;

/// GitHub callout kinds (`> [!NOTE]` and friends).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub const ALL: [CalloutKind; 5] = [
        CalloutKind::Note,
        CalloutKind::Tip,
        CalloutKind::Important,
        CalloutKind::Warning,
        CalloutKind::Caution,
    ];

    /// Title shown in Formatted view, e.g. "Note".
    pub fn title(self) -> &'static str {
        match self {
            CalloutKind::Note => "Note",
            CalloutKind::Tip => "Tip",
            CalloutKind::Important => "Important",
            CalloutKind::Warning => "Warning",
            CalloutKind::Caution => "Caution",
        }
    }
}

/// Maximum nesting level carried by parameterised roles. Deeper content is
/// clamped to this level (the design caps hanging indents at 8 levels).
pub const MAX_ROLE_DEPTH: u8 = 8;

/// A visual role. The view keeps exactly one GtkTextTag per distinct `Role`
/// value, so the tag table stays small and fixed.
///
/// Block roles (`Heading`, `Quote`, `Callout`, `CodeBlock`, `Frontmatter`,
/// `ListItem`, `TableRow`, `HorizontalRule`) always cover whole lines: their
/// range starts at column 0 of the first line and ends after the line break of
/// the last line (or at end of text), because GTK reads paragraph-level tag
/// properties from the first character of each line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    // ----- inline content -----
    Strong,
    Emphasis,
    Strikethrough,
    InlineCode,
    /// Link text (inline, reference, autolink or bare URL).
    Link,
    /// Alt text of an image (images are never loaded).
    ImageAlt,
    /// The `(path)` part of an image, kept visible in muted monospace.
    ImagePath,
    /// Header-row cell text of a table.
    TableHeader,

    // ----- syntax markers -----
    /// A syntax marker hidden with the shrink tag (scale 0, transparent). When the
    /// span's reveal group is active, the view shows it dimmed instead.
    /// A whole line covered by `Hidden` (line break included) collapses to zero height.
    Hidden,
    /// Characters kept at normal width with a transparent foreground, because a
    /// drawn decoration covers them (bullet, task box, rule, table delimiter).
    Transparent,
    /// Always-visible but muted text (ordered-list numbers, raw HTML is NOT muted).
    Muted,

    // ----- block roles (whole lines) -----
    /// Heading text and its line, level 1..=6.
    Heading(u8),
    /// Blockquote lines at nesting depth 1..=MAX_ROLE_DEPTH.
    Quote(u8),
    /// Callout lines (left margin + tinted background).
    Callout(CalloutKind),
    /// The type word on a callout's `[!TYPE]` line.
    CalloutTitle(CalloutKind),
    /// Fenced or indented code block lines (monospace + full-width background).
    CodeBlock,
    /// YAML frontmatter lines (small muted monospace + background).
    Frontmatter,
    /// List item lines at depth 1..=MAX_ROLE_DEPTH (left margin + hanging indent).
    ListItem(u8),
    /// Table row lines (no wrap).
    TableRow,
    /// Horizontal rule line (gives the drawn rule its line height).
    HorizontalRule,
}

impl Role {
    /// True for roles that must cover whole lines.
    pub fn is_block(self) -> bool {
        matches!(
            self,
            Role::Heading(_)
                | Role::Quote(_)
                | Role::Callout(_)
                | Role::CodeBlock
                | Role::Frontmatter
                | Role::ListItem(_)
                | Role::TableRow
                | Role::HorizontalRule
        )
    }

    /// True for the hiding and drawing roles that must be stripped from any
    /// freshly inserted text before it is painted (see design: "New text").
    pub fn is_hiding(self) -> bool {
        matches!(self, Role::Hidden | Role::Transparent)
    }
}

/// One styled range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: CharRange,
    pub role: Role,
    /// For `Role::Hidden` markers: the reveal group that shows them dimmed.
    pub group: Option<GroupId>,
}

/// Markers of a construct are revealed (dimmed) while the caret is inside or
/// touching `trigger` (inclusive of both ends).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealGroup {
    pub trigger: CharRange,
}

/// Things painted in the view's `snapshot_layer`, over `Transparent` text or in margins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecorationKind {
    /// A bullet drawn over the list marker character.
    Bullet { depth: u8 },
    /// A task box drawn over `[ ]` / `[x]`; index into [`Document::tasks`].
    TaskBox { task: usize },
    /// Vertical bar in the left margin of quote lines.
    QuoteBar { depth: u8 },
    /// Vertical bar of a callout, coloured by kind.
    CalloutBar { kind: CalloutKind },
    /// Horizontal rule across the text width.
    Rule,
    /// Grid lines of a table; index into [`Document::tables`].
    TableGrid { table: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoration {
    pub kind: DecorationKind,
    /// The characters or lines the decoration is drawn over / beside.
    pub range: CharRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Inline,
    Reference,
    /// `<https://…>`
    Autolink,
    /// A bare `https://…` / `www.…` found by the linkifier.
    Bare,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    /// The visible link text.
    pub text: CharRange,
    /// The whole construct including markers.
    pub full: CharRange,
    /// Destination as reported by pulldown-cmark (after its unescaping); for bare
    /// `www.` URLs the linkifier has already prefixed `http://`.
    pub dest: String,
    pub kind: LinkKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSpan {
    /// Exactly the three characters `[ ]`, `[x]` or `[X]`.
    pub bracket: CharRange,
    pub checked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBlockSpan {
    /// Code lines only (fence lines excluded).
    pub content: CharRange,
    /// Fence info string's first word, lowercased (`rust`, `mermaid`, …).
    pub lang: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableRowSpan {
    /// The row's line, line break included.
    pub line: CharRange,
    /// Cell content ranges, trimmed of surrounding spaces (may be empty ranges).
    pub cells: Vec<CharRange>,
    /// Offsets of the `|` delimiter characters on this line, in order.
    pub pipes: Vec<usize>,
    pub header: bool,
    /// The `|---|:--:|` row.
    pub delimiter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSpan {
    pub range: CharRange,
    pub align: Vec<Align>,
    pub rows: Vec<TableRowSpan>,
    /// True when the table exceeded the size caps: render as styled monospace source, unaligned.
    pub oversized: bool,
}

/// A top-level block; the unit of re-tagging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSpan {
    pub range: CharRange,
    /// Hash of the block's source text and of its spans relative to its start.
    /// [`BlockSpan::NO_HASH`] is reserved (see there).
    pub hash: u64,
}

impl BlockSpan {
    /// "Hash unknown." [`applied::AppliedModel::diff`] never skips such a block
    /// by hash; it always compares its spans. [`Document::map_through`] gives
    /// this value to every block whose text an edit changed (a deletion inside it
    /// or an insertion strictly inside it), because its hash no longer describes
    /// its text, and to every block that a span crosses. A parser whose hash
    /// function happens to return 0 must map it to another value.
    pub const NO_HASH: u64 = 0;
}

/// The result of parsing one snapshot of the buffer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    /// Sorted by `range.start`, then `range.end`.
    pub spans: Vec<Span>,
    pub groups: Vec<RevealGroup>,
    pub decorations: Vec<Decoration>,
    pub links: Vec<LinkSpan>,
    pub tasks: Vec<TaskSpan>,
    pub code_blocks: Vec<CodeBlockSpan>,
    pub tables: Vec<TableSpan>,
    /// Top-level blocks in order; blank lines between blocks are not covered.
    pub blocks: Vec<BlockSpan>,
    /// Frontmatter block, delimiters included.
    pub frontmatter: Option<CharRange>,
    /// Content deeper than the nesting cap was rendered as plain text.
    pub depth_capped: bool,
    /// Length of the source in characters.
    pub char_len: usize,
}

impl Document {
    /// Maps every range in the document through `edits` (oldest first) with
    /// [`edit::GTK_GRAVITY`]. Items whose range an edit cuts (a deleted range that
    /// contains the start or end) are dropped and the cut range is returned in
    /// `dirty` so the caller leaves existing tags alone there until the next parse.
    /// See [`edit::map_document`] for the details.
    pub fn map_through(&mut self, edits: &[edit::Edit]) -> Vec<CharRange> {
        edit::map_document(self, edits)
    }

    /// Index of the reveal groups whose trigger contains or touches `caret`.
    pub fn groups_at(&self, caret: usize) -> impl Iterator<Item = GroupId> + '_ {
        self.groups
            .iter()
            .enumerate()
            .filter(move |(_, g)| g.trigger.start <= caret && caret <= g.trigger.end)
            .map(|(i, _)| i as GroupId)
    }

    /// The link whose text or full range contains `offset`.
    pub fn link_at(&self, offset: usize) -> Option<&LinkSpan> {
        self.links
            .iter()
            .find(|l| l.full.start <= offset && offset < l.full.end)
    }

    /// The task whose bracket contains `offset`.
    pub fn task_at(&self, offset: usize) -> Option<(usize, &TaskSpan)> {
        self.tasks
            .iter()
            .enumerate()
            .find(|(_, t)| t.bracket.start <= offset && offset < t.bracket.end)
    }
}
