# LMTE design system

The visual rules for LMTE. All UI work follows this file. Layout is fixed by the approved wireframe and the
design doc (kept outside the repository):
titlebar tab strip, menu row with formatting controls, text area, status bar.

## Character

A quiet, fast notepad that makes agent-written Markdown read like a document. Neutral warm greys and one ink-blue
accent. Nothing decorative: no gradients, no shadows inside the window, no rounded cards. Formatting appears as
typography (size, weight, colour, spacing) and a few thin drawn lines (quote bars, rules, table grid, task boxes).
LMTE uses no Microsoft name, icon, colour or artwork.

## Colour tokens

Every text colour meets WCAG 2.2 AA (4.5:1) against every background it can appear on; drawn non-text elements
(task box borders, quote bars, rules, table grid, focus rings) meet 3:1. The pairs below were measured.

| Token | Light | Dark | Use |
|---|---|---|---|
| `surface` | `#FFFFFF` | `#1C1C1B` | Text area, active tab |
| `chrome` | `#F3F3F1` | `#252524` | Titlebar, menu row, status bar, inactive tabs |
| `chrome-hover` | `#E8E8E5` | `#2F2F2D` | Hovered tab or button |
| `text` | `#1B1B1A` | `#E8E8E4` | Body text, menus |
| `muted` | `#5C5C58` | `#A6A6A0` | Status bar, frontmatter, image paths, ordered-list numbers, H6 |
| `marker` | `#6E6E69` | `#8F8F89` | Revealed (dimmed) syntax markers; Syntax-view punctuation |
| `accent` | `#1D5FA8` | `#74ADEB` | Links, focus ring, active-tab top line, selected toggle |
| `selection` | `#1D5FA8` at 22 % | `#74ADEB` at 30 % | Text selection background |
| `line` | `#8A8A84` | `#76766F` | Quote bar, rule, table grid, task box border, separators |
| `code-bg` | `#F5F5F2` | `#262625` | Code blocks, inline code, frontmatter background |
| `quote-bg` | `#F6F6F4` | `#232322` | Blockquote background |
| `refused-link` | `muted` with dotted underline | same | Links that will not open |

Callouts: the bar and the title use the kind colour; the background is the kind tint.

| Kind | Light colour / tint | Dark colour / tint |
|---|---|---|
| NOTE | `#1D5FA8` / `#EEF4FB` | `#74ADEB` / `#1E2733` |
| TIP | `#1C7A39` / `#EDF6EF` | `#5DBB74` / `#1D2A21` |
| IMPORTANT | `#7449C6` / `#F3EFFB` | `#AE92EE` / `#272236` |
| WARNING | `#8A5A00` / `#FAF4E4` | `#D9A53C` / `#2E281A` |
| CAUTION | `#C0262D` / `#FBEEEE` | `#F07272` / `#321F1F` |

Light `line` is `#8A8A84` (3.07:1 on the IMPORTANT and CAUTION tints); the earlier `#8C8C86` measured 2.99:1 there.

Code highlighting uses GtkSourceView's bundled `Adwaita` (light) and `Adwaita-dark` (dark) style schemes, in code
blocks and in Syntax view. A scheme colour that measures below 4.5:1 on the background it is drawn on (`code-bg` in
code blocks, `surface` in Syntax view) is moved toward black (light) or white (dark), keeping its hue, just far
enough to reach 4.6:1 (`tokens::readable` in lmte-view); colours that already pass are used unchanged.

## Type

| Role | Family | Notes |
|---|---|---|
| Chrome (tabs, menus, status bar, settings) | `Selawik, Noto Sans, Adwaita Sans, Cantarell, sans-serif` | Selawik Regular/Semibold/Bold when bundled; system UI font otherwise |
| Document text (Formatted view) | `Noto Sans, Adwaita Sans, Cantarell, sans-serif` | True italic, Greek and Cyrillic, OFL; user-changeable in Settings |
| Code, inline code, Syntax view, Plain mode | `JetBrains Mono, Noto Sans Mono, monospace` | Ligatures off: font-features `"calt" 0, "liga" 0`. Patched "Nerd Font" builds are not named: fontconfig does not match them to `JetBrains Mono`, and naming one maps 10 MB of glyphs |

Default document size 11 pt; Settings changes it; zoom multiplies it (10 % steps, 50–500 %).

Wrapping never inserts hyphens: document text carries a no-hyphens tag, so a long word that wraps breaks without a
`-` being drawn. Ordered-list numbers, and other `muted` text, use tabular figures (`tnum`), so 9. and 10. line up;
the font must have them (Noto Sans does).

Heading scale (relative to body size; line spacing in px at 100 % zoom, scaled with zoom):

| Level | Scale | Weight | Space above / below |
|---|---|---|---|
| H1 | 1.80 | 700 | 18 / 8 |
| H2 | 1.45 | 700 | 16 / 6 |
| H3 | 1.22 | 650 (Semibold) | 14 / 4 |
| H4 | 1.08 | 650 | 12 / 4 |
| H5 | 1.00 | 650 | 10 / 2 |
| H6 | 0.95 | 650, `muted` colour | 10 / 2 |

Body: pixels-inside-wrap 3, pixels-below-lines 2. Inline code: monospace at 0.92 scale with `code-bg`. Code blocks:
monospace at 0.92 scale, `code-bg` paragraph background, 12 px left/right inset. Frontmatter: monospace at 0.86
scale, `muted`, `code-bg`. Table header: weight 650. Strong: 700. Emphasis: italic. Strikethrough: strikethrough
plus `muted`.

## Spacing and layout

4 px base: 4, 8, 12, 16, 24, 32.

- Text column: 24 px left/right margins on narrow windows. When the window is wider than the column, the column is
  centered with a maximum width of 96 characters of the body font (about 820 px at 11 pt), so prose keeps a readable
  measure. Code blocks and tables may extend to the column edge, never past the margins (wide tables scroll).
- Top and bottom text padding: 16 px.
- Quote and callout: 16 px left margin per depth level; bar 3 px wide at 6 px from the margin start.
- Lists: 22 px per nesting level with a hanging indent so wrapped lines align with the item text. Bullet: a filled
  circle of 0.32 em (depth 1), ring (depth 2), small square (depth 3+), drawn in `text`.
- Task box: 0.9 em square, 1.5 px `line` border, 3 px radius; checked = `accent` fill with a white check mark
  (dark: `#1C1C1B` check). Checked task text is not struck through.
- Horizontal rule: 1 px `line`, full column width, vertically centered in a 20 px line.
- Tables: 1 px `line` grid, header row weight 650, 10 px cell padding left/right, rows no-wrap.

## Chrome

- Titlebar (tab strip), 38 px high, `chrome` background. Tabs: 120–240 px wide, label ellipsized in the middle,
  6 px top-corner radius; the active tab uses `surface` with a 2 px `accent` line along its top. Unsaved tabs show a
  6 px filled dot in place of the close button until hovered. The + button sits right after the last tab. Window
  buttons (GtkWindowControls) at the right edge.
- Tab overflow: when the tabs are wider than the strip, flat `pan-start` / `pan-end` arrow buttons appear at the
  strip's two ends; an arrow at the end it points to is insensitive (40 % opacity). A press scrolls at least 24 px,
  the mouse wheel scrolls the strip 48 px per notch, and a new or activated tab is always scrolled fully into view.
  Without overflow the arrows are hidden and take no room.
- `.tiled`, `.maximized`, `.fullscreen` windows (Hyprland reports every window as tiled on all edges): square window
  corners, no shadow, no extra border. `:backdrop`: tab labels use `muted`.
- Menu row, 34 px: File, Edit, View on the left; formatting controls centered as flat 28 px icon buttons with
  tooltips naming the shortcut; Settings (gear) at the right. Insensitive controls at 40 % opacity.
- Status bar, 26 px, 9 pt chrome font, `muted` text, items separated by 1 px `line` dividers at 50 % opacity:
  `Ln 12, Col 4` · `1,284 characters` · gap · view toggle · zoom · line ending · encoding. Hidden by View → Status bar.
- Focus ring: 2 px `accent`, 2 px offset, visible on every focusable control.
- Settings switches: no shadows or gradients. Off: a `surface` track with a 1 px `line` border and a `muted` knob
  (track `chrome-hover` on hover). On: an `accent` track and border with a `surface`-coloured knob. GTK's on/off glyphs
  inside the track are hidden; the knob position and the fill show the state. The parts that show the state reach
  3:1 in both themes (off border 3.47 light / 3.73 dark; knob against track 6.45-7.24).

## Formatted view details

- Hidden markers: shrink tag (`scale` 0, transparent foreground). Revealed markers: normal size, `marker` colour,
  normal weight and no italic of their own.
- Links: `accent` with single underline; hover cursor is the text cursor unless Ctrl is held (then pointer).
  Refused links: `muted`, dotted underline.
- Images: the alt text in italic `muted`, then the `(path)` visible in monospace `muted`. Nothing is loaded.
- Callout title line: the type word in the kind colour, weight 700, 0.92 scale, uppercase not forced.

## Icon

`data/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg`: a white page with a folded top-right corner on a
transparent background, a 2 px ink-blue (`#1D5FA8`) header band, and a bold `#` glyph above three grey text lines.
Symbolic variant: the same page outline and `#` in a single colour.

## Motion

None. LMTE turns GTK's animations off in its own windows (`gtk-enable-animations`), whatever the desktop's setting:
menus, tab switches, scrollbars and button states change at once. They repainted the window while typing: in a table
cell of a 1 MB file, keystrokes that took over 8 ms to paint fell from 162-207 to 70-121 of 300. Reduced-motion
settings are respected by having no motion.
