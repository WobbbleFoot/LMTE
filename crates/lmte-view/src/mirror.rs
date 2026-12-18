//! A chunked copy of the buffer text, kept in step with every edit (character
//! offsets, like the buffer). Taking a parse snapshot from it is a memory
//! copy; `gtk_text_buffer_get_text` on a 1 MB tagged buffer costs about 20 ms
//! of main-thread time. The view checks the copy's length against the buffer
//! before each use and rebuilds it from the buffer if they ever disagree.

/// Chunks are split when they grow past twice this many bytes.
const TARGET: usize = 4096;

#[derive(Clone, Debug, Default)]
struct Chunk {
    text: String,
    chars: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Mirror {
    chunks: Vec<Chunk>,
    chars: usize,
    bytes: usize,
}

/// Byte index of character `n` in `s` (the length when `n` is past the end).
fn byte_of(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(i, _)| i)
}

fn split(text: &str) -> Vec<Chunk> {
    let mut out = Vec::with_capacity(text.len() / TARGET + 1);
    let mut rest = text;
    while !rest.is_empty() {
        let mut cut = rest.len().min(TARGET);
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        let (a, b) = rest.split_at(cut);
        out.push(Chunk {
            text: a.to_owned(),
            chars: a.chars().count(),
        });
        rest = b;
    }
    out
}

impl Mirror {
    pub fn new(text: &str) -> Self {
        Mirror {
            chunks: split(text),
            chars: text.chars().count(),
            bytes: text.len(),
        }
    }

    pub fn chars(&self) -> usize {
        self.chars
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The chunk holding character `off` and the character offset inside it.
    /// An offset at a chunk boundary belongs to the earlier chunk's end.
    fn locate(&self, off: usize) -> (usize, usize) {
        let mut left = off;
        for (i, c) in self.chunks.iter().enumerate() {
            if left <= c.chars {
                return (i, left);
            }
            left -= c.chars;
        }
        (self.chunks.len(), 0)
    }

    pub fn insert(&mut self, off: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        let n = text.chars().count();
        self.chars += n;
        self.bytes += text.len();
        let (ci, inner) = self.locate(off.min(self.chars - n));
        if ci == self.chunks.len() {
            self.chunks.push(Chunk::default());
        }
        let c = &mut self.chunks[ci];
        let at = byte_of(&c.text, inner);
        c.text.insert_str(at, text);
        c.chars += n;
        if c.text.len() > 2 * TARGET {
            let parts = split(&c.text);
            self.chunks.splice(ci..=ci, parts);
        }
    }

    pub fn delete(&mut self, off: usize, n: usize) {
        let n = n.min(self.chars.saturating_sub(off));
        if n == 0 {
            return;
        }
        let (mut ci, mut inner) = self.locate(off);
        let mut left = n;
        while left > 0 && ci < self.chunks.len() {
            let c = &mut self.chunks[ci];
            let take = left.min(c.chars - inner);
            let a = byte_of(&c.text, inner);
            let b = a + byte_of(&c.text[a..], take);
            self.bytes -= b - a;
            c.text.replace_range(a..b, "");
            c.chars -= take;
            left -= take;
            ci += 1;
            inner = 0;
        }
        self.chars -= n - left;
        self.chunks.retain(|c| !c.text.is_empty());
    }

    /// The content statistics of the text, read in place.
    pub fn content_stats(&self) -> crate::force::ContentStats {
        let mut c = crate::force::LineCounter::default();
        for ch in &self.chunks {
            c.feed(&ch.text);
        }
        c.finish()
    }

    pub fn text(&self) -> String {
        let mut s = String::with_capacity(self.bytes);
        for c in &self.chunks {
            s.push_str(&c.text);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_match_a_plain_string() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let pieces = [
            "a",
            "é",
            "漢字",
            "🙂",
            "\r\n",
            "\n",
            "word ",
            &"x".repeat(9000),
        ];
        let mut model: Vec<char> = "start text\n".chars().collect();
        let mut m = Mirror::new("start text\n");
        for _ in 0..5_000 {
            let len = model.len();
            if next() % 3 == 0 && len > 0 {
                let at = (next() as usize) % len;
                let n = 1 + (next() as usize) % 30.min(len - at);
                model.drain(at..at + n);
                m.delete(at, n);
            } else {
                let at = (next() as usize) % (len + 1);
                let p = pieces[(next() as usize) % pieces.len()];
                model.splice(at..at, p.chars());
                m.insert(at, p);
            }
            if model.len() > 60_000 {
                model.truncate(30_000);
                let n = m.chars() - 30_000;
                m.delete(30_000, n);
            }
            assert_eq!(m.chars(), model.len());
        }
        assert_eq!(m.text(), model.iter().collect::<String>());
        assert!(
            m.chunks
                .iter()
                .all(|c| c.text.len() <= 2 * TARGET + 9000 * 4)
        );
    }

    #[test]
    fn deletes_across_chunks_and_at_the_end() {
        let s: String = "0123456789".repeat(2000);
        let mut m = Mirror::new(&s);
        m.delete(4000, 9000);
        let mut want = s.clone();
        want.replace_range(4000..13000, "");
        assert_eq!(m.text(), want);
        m.delete(m.chars() - 5, 100);
        want.truncate(want.len() - 5);
        assert_eq!(m.text(), want);
        m.insert(m.chars(), "end");
        want.push_str("end");
        assert_eq!(m.text(), want);
        m.insert(0, "é");
        assert_eq!(m.text(), format!("é{want}"));
    }
}
