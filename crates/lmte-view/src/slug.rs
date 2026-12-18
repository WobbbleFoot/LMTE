//! GitHub-style heading anchors (the github-slugger rules): lowercase, drop
//! punctuation and symbols, keep letters, digits, combining marks, `-` and `_`,
//! turn each space into `-`, and number repeats `-1`, `-2`, ….

use std::collections::HashMap;

fn is_combining_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A
        | 0x064B..=0x065F | 0x0900..=0x0903 | 0x093A..=0x094F | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
}

/// The slug of one heading text, before de-duplication.
pub fn slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.trim().chars().flat_map(char::to_lowercase) {
        if c == ' ' {
            out.push('-');
        } else if c == '-' || c == '_' || c.is_alphanumeric() || is_combining_mark(c) {
            out.push(c);
        }
    }
    out
}

/// Assigns slugs to headings in document order the way GitHub does: the first
/// `foo` is `foo`, the next `foo-1`, and so on (also when `foo-1` itself was a
/// heading earlier).
#[derive(Default)]
pub struct Slugger {
    seen: HashMap<String, usize>,
}

impl Slugger {
    pub fn next(&mut self, text: &str) -> String {
        let base = slug(text);
        let mut result = base.clone();
        while self.seen.contains_key(&result) {
            let n = self.seen.entry(base.clone()).or_insert(0);
            *n += 1;
            result = format!("{base}-{n}");
        }
        self.seen.insert(result.clone(), 0);
        result
    }
}

/// True when `fragment` (percent-decoded, without `#`) names `slug`.
pub fn matches(slug: &str, fragment: &str) -> bool {
    let f = fragment.strip_prefix("user-content-").unwrap_or(fragment);
    slug == f || slug == f.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_examples() {
        assert_eq!(slug("Hello World"), "hello-world");
        assert_eq!(slug("  Trim me  "), "trim-me");
        assert_eq!(slug("API: v2.0 (beta)!"), "api-v20-beta");
        assert_eq!(slug("foo_bar-baz"), "foo_bar-baz");
        assert_eq!(slug("Two  spaces"), "two--spaces");
        assert_eq!(slug("Ünïcödé Straße"), "ünïcödé-straße");
        assert_eq!(slug("日本語 見出し"), "日本語-見出し");
        assert_eq!(slug("🙂 smile"), "-smile");
        assert_eq!(slug("C++ & Rust"), "c--rust");
        assert_eq!(slug("`code` and *emph*"), "code-and-emph");
        assert_eq!(slug(""), "");
    }

    #[test]
    fn duplicates_are_numbered() {
        let mut s = Slugger::default();
        assert_eq!(s.next("Intro"), "intro");
        assert_eq!(s.next("Intro"), "intro-1");
        assert_eq!(s.next("Intro"), "intro-2");
        assert_eq!(s.next("Intro 1"), "intro-1-1");
        assert_eq!(s.next("Other"), "other");
    }

    #[test]
    fn fragment_matching() {
        assert!(matches("hello-world", "hello-world"));
        assert!(matches("hello-world", "Hello-World"));
        assert!(matches("hello-world", "user-content-hello-world"));
        assert!(!matches("hello-world", "hello"));
    }
}
