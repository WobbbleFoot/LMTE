//! Bare-URL finder following the GFM extended-autolink rules (GFM spec 0.29, section
//! 6.9, as implemented by cmark-gfm's `autolink.c`):
//!
//! - `www.` is recognised at the start of the text, after whitespace, or after one of
//!   `*`, `_`, `~`, `(`; `http://` and `https://` (any case) when not preceded by an
//!   ASCII letter. `ftp://` and email autolinks are not linkified.
//! - A valid domain follows: letters, digits, `-`, `_` and `.`, with no `_` in its last
//!   two segments; `www.` domains need a period, which `www.` itself supplies.
//! - The URL then runs to the first whitespace, control character or `<`.
//! - Trailing `? ! . , : * _ ~ ' "` are trimmed; a trailing `)` is trimmed while the URL
//!   has more `)` than `(`; a trailing `&name;` entity-like run is trimmed.
//!
//! Every scan is bounded: a domain longer than 253 bytes is rejected without looking
//! further, and a run of domain characters is scanned once however many candidates it
//! holds, so the finder is linear in the input length.

use std::ops::Range;

/// Longest domain the finder accepts (the DNS limit). Bounds the work per candidate.
const MAX_DOMAIN: usize = 253;

/// Finds bare URLs in `text`. `prev` is the character before `text` in the source
/// (`None` when `text` starts a line or an inline context).
pub(crate) fn find(text: &str, prev: Option<char>) -> Vec<Range<usize>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut runs = RunCache::default();
    let mut i = 0;
    while i < b.len() {
        let scheme_len = match b[i] {
            b'w' if b[i..].starts_with(b"www.") => Some(0),
            b'h' | b'H' => {
                if starts_with_ci(&b[i..], b"https://") {
                    Some(8)
                } else if starts_with_ci(&b[i..], b"http://") {
                    Some(7)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(slen) = scheme_len {
            let before = if i == 0 {
                prev
            } else {
                text.get(..i).and_then(|t| t.chars().next_back())
            };
            let boundary_ok = if slen == 0 {
                before.is_none_or(|p| p.is_whitespace() || matches!(p, '*' | '_' | '~' | '('))
            } else {
                before.is_none_or(|p| !p.is_ascii_alphabetic())
            };
            if boundary_ok && let Some(end) = match_at(text, i, slen, &mut runs) {
                out.push(i..end);
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn starts_with_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

fn is_domain_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '-' | '_' | '.')
        || (!c.is_ascii() && c.is_alphanumeric())
}

/// The part of a run of domain characters scanned so far: `text[from..end]` holds only
/// domain characters. A later candidate inside that range continues the scan from
/// `end` instead of rescanning, so a long run (`www.a_www.a_…`) is scanned once.
#[derive(Default)]
struct RunCache {
    from: usize,
    end: usize,
}

impl RunCache {
    /// End of the run of domain characters starting at `ds`, scanning no further than
    /// `MAX_DOMAIN + 1` bytes past `ds` (enough to know the domain is too long).
    fn end(&mut self, text: &str, ds: usize) -> usize {
        let cached = self.from <= ds && ds <= self.end;
        let mut j = if cached { self.end } else { ds };
        if j - ds <= MAX_DOMAIN
            && let Some(rest) = text.get(j..)
        {
            for ch in rest.chars() {
                if !is_domain_char(ch) || j - ds > MAX_DOMAIN {
                    break;
                }
                j += ch.len_utf8();
            }
        }
        if !cached {
            self.from = ds;
        }
        self.end = j;
        j
    }
}

/// Matches a URL whose scheme (or `www.`) starts at byte `i`; returns its end.
fn match_at(text: &str, i: usize, scheme_len: usize, runs: &mut RunCache) -> Option<usize> {
    let b = text.as_bytes();
    let www = scheme_len == 0;
    let ds = i + scheme_len;
    let dlen = runs.end(text, ds) - ds;
    if dlen == 0 || dlen > MAX_DOMAIN {
        return None;
    }
    // Reject early, before scanning to the end of the URL, when the domain cannot become
    // valid: only trimming trailing `.`/`_` could fix it, and that needs everything after
    // the domain to be trimmed too. This keeps rejected candidates cheap, so the finder
    // stays linear on text such as `(www.a_?x(www.a_?x…` without spaces.
    let domain = text.get(ds..ds + dlen)?;
    if !valid_domain(domain, www) {
        let stripped = domain.trim_end_matches(['.', '_']);
        if stripped.len() == domain.len()
            || !valid_domain(stripped, www)
            || !tail_trimmable(text, ds + dlen)
        {
            return None;
        }
    }
    // The URL runs to whitespace, a control character or `<`.
    let mut k = ds + dlen;
    for ch in text.get(k..)?.chars() {
        if ch.is_whitespace() || ch.is_control() || ch == '<' {
            break;
        }
        k += ch.len_utf8();
    }
    // Trailing punctuation and parenthesis balancing.
    let (mut open, mut close) = (0usize, 0usize);
    for &c in b.get(i..k)? {
        match c {
            b'(' => open += 1,
            b')' => close += 1,
            _ => {}
        }
    }
    let floor = if www { i + 4 } else { ds };
    while k > floor {
        match b[k - 1] {
            b')' => {
                if close <= open {
                    break;
                }
                close -= 1;
                k -= 1;
            }
            b'?' | b'!' | b'.' | b',' | b':' | b'*' | b'_' | b'~' | b'\'' | b'"' => k -= 1,
            b';' => {
                let semi = k - 1;
                let mut p = semi;
                while p > floor && b[p - 1].is_ascii_alphanumeric() {
                    p -= 1;
                }
                if p < semi && p > floor && b[p - 1] == b'&' {
                    k = p - 1;
                } else {
                    k -= 1;
                }
            }
            _ => break,
        }
    }
    if k <= floor {
        return None;
    }
    // Validate the part of the domain that survived trimming.
    let domain = text.get(ds..(ds + dlen).min(k))?;
    valid_domain(domain, www).then_some(k)
}

/// True unless a character that the trailing-punctuation rules never remove appears
/// between `p` and the end of the URL (whitespace, a control character or `<`).
/// Conservative: `)` and `&name;` count as removable.
fn tail_trimmable(text: &str, mut p: usize) -> bool {
    let b = text.as_bytes();
    while let Some(&c) = b.get(p) {
        match c {
            b'?' | b'!' | b'.' | b',' | b':' | b'*' | b'_' | b'~' | b'\'' | b'"' | b')' | b';' => {
                p += 1
            }
            b'&' => {
                let mut q = p + 1;
                while b.get(q).is_some_and(u8::is_ascii_alphanumeric) {
                    q += 1;
                }
                if q > p + 1 && b.get(q) == Some(&b';') {
                    p = q + 1;
                } else {
                    return false;
                }
            }
            _ => {
                return text
                    .get(p..)
                    .and_then(|t| t.chars().next())
                    .is_some_and(|ch| ch.is_whitespace() || ch.is_control() || ch == '<');
            }
        }
    }
    true
}

fn valid_domain(d: &str, www: bool) -> bool {
    if www && !d.contains('.') {
        return false;
    }
    let mut segs = d.rsplit('.');
    let last = segs.next().unwrap_or("");
    let second = segs.next();
    if last.contains('_') || second.is_some_and(|s| s.contains('_')) {
        return false;
    }
    last.chars().any(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(t: &str) -> Vec<&str> {
        find(t, None).into_iter().map(|r| &t[r]).collect()
    }

    #[test]
    fn bounded_on_long_domains() {
        let d = "a".repeat(300);
        assert!(urls(&format!("www.{d}.com")).is_empty());
        let ok = "a".repeat(240);
        assert_eq!(urls(&format!("www.{ok}.com")).len(), 1);
    }

    #[test]
    fn prev_char_controls_www_boundary() {
        assert!(find("www.a.com", Some('x')).is_empty());
        assert_eq!(find("www.a.com", Some('(')).len(), 1);
        assert_eq!(find("www.a.com", Some(' ')).len(), 1);
        assert!(find("http://a.com", Some('x')).is_empty());
        assert_eq!(find("http://a.com", Some('1')).len(), 1);
    }
}
