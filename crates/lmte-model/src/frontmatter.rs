//! Where a YAML frontmatter block at the start of a document ends.
//!
//! LMTE finds it itself instead of enabling pulldown-cmark's metadata blocks:
//! that option also takes any later `---` rule followed by text for the start
//! of a block and leaves everything up to the next `---` unformatted.

/// The frontmatter at the start of a text, in byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frontmatter {
    /// After the closing fence's text, before its line ending.
    pub end: usize,
    /// Start of the line after the closing fence: Markdown begins here.
    pub body: usize,
}

/// The YAML block at offset 0 of `text`, by pulldown-cmark's rules: `---` alone
/// on the first line, a next line that is neither blank nor a closing fence,
/// and later a line that is exactly `---` or `...` (trailing spaces allowed).
pub fn frontmatter(text: &str) -> Option<Frontmatter> {
    let b = text.as_bytes();
    let first = line_end(b, 3.min(b.len()));
    let rest = b.strip_prefix(b"---")?.get(..first - 3)?;
    if !rest.iter().all(|c| matches!(c, b' ' | b'\t' | 0x0b | 0x0c)) {
        return None;
    }
    let mut start = after_eol(b, first);
    let blank = |l: &[u8]| l.iter().all(|c| matches!(c, b' ' | b'\t' | 0x0b | 0x0c));
    if start == first || blank(&b[start..line_end(b, start)]) {
        return None;
    }
    let mut first_line = true;
    loop {
        let end = line_end(b, start);
        let next = after_eol(b, end);
        if is_closing(&b[start..end]) {
            return (!first_line).then_some(Frontmatter { end, body: next });
        }
        if next == end {
            return None;
        }
        first_line = false;
        start = next;
    }
}

fn is_closing(line: &[u8]) -> bool {
    line.strip_prefix(b"---")
        .or_else(|| line.strip_prefix(b"..."))
        .is_some_and(|rest| rest.iter().all(|&c| c == b' '))
}

/// End of the line holding `from`, before its line ending (`\n`, `\r\n`, `\r`).
fn line_end(b: &[u8], from: usize) -> usize {
    b[from..]
        .iter()
        .position(|c| matches!(c, b'\n' | b'\r'))
        .map_or(b.len(), |i| from + i)
}

fn after_eol(b: &[u8], end: usize) -> usize {
    match b[end..] {
        [b'\r', b'\n', ..] => end + 2,
        [_, ..] => end + 1,
        [] => end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_a_closed_block_at_the_start() {
        let at = |t: &str| frontmatter(t).map(|f| (f.end, f.body));
        assert_eq!(at("---\nk: v\n---\n# H\n"), Some((12, 13)));
        assert_eq!(at("---\nk: v\n---"), Some((12, 12)));
        assert_eq!(at("--- \t\r\nk: v\r\n...  \r\nx"), Some((18, 20)));
        assert_eq!(at("---\rk: v\r---\rx"), Some((12, 13)));
        assert_eq!(
            at("---\nk\n\n----\n ---\n---x\n---\t\n---\n"),
            Some((30, 31))
        );
        for none in [
            "",
            "-",
            "---",
            "---\n",
            "----\nk\n---\n",
            "---x\nk\n---\n",
            " ---\nk\n---\n",
            "\n---\nk\n---\n",
            // Empty, or starting with a blank line.
            "---\n---\n",
            "---\n...\nk\n---\n",
            "---\n\nk\n---\n",
            "---\n \t\nk\n---\n",
            // Never closed.
            "---\nk: v\n",
            "---\nk: v\n----\n",
        ] {
            assert_eq!(at(none), None, "{none:?}");
        }
    }
}
