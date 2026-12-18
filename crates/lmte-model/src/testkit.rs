//! Test helpers: a seeded RNG and a per-character reference of GTK's tag rules.

use crate::edit::Edit;
use crate::{CharRange, Role};
use std::collections::BTreeSet;

/// xorshift64* — small, seeded, reproducible.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03);
        if r.0 == 0 {
            r.0 = 1;
        }
        for _ in 0..4 {
            r.next_u64();
        }
        r
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n` (0 when `n == 0`).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }

    /// Uniform in `lo..=hi`.
    pub fn between(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }

    /// True with probability `num / den`.
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.next_u64() % den < num
    }

    pub fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }

    /// A random sub-range of `0..len`, at most `max_len` long. Empty only when
    /// `allow_empty`, or when `len` or `max_len` is 0.
    pub fn range(&mut self, len: usize, max_len: usize, allow_empty: bool) -> CharRange {
        let s = if allow_empty || len == 0 || max_len == 0 {
            self.below(len + 1)
        } else {
            self.below(len)
        };
        let room = (len - s).min(max_len);
        let min = usize::from(!allow_empty).min(room);
        let l = self.between(min, room);
        s..s + l
    }

    /// A random edit of a buffer of `len` characters: mostly small inserts and
    /// deletes, sometimes replaces, sometimes large.
    pub fn edit(&mut self, len: usize) -> Edit {
        let offset = self.below(len + 1);
        let room = len - offset;
        let big = self.chance(1, 12);
        let removed = match self.below(3) {
            0 => 0,
            _ if big => self.below(room + 1),
            _ => self.below(room.min(4) + 1),
        };
        let inserted = match self.below(3) {
            0 if removed > 0 => 0,
            _ if big => self.below(24),
            _ => self.below(4) + usize::from(removed == 0),
        };
        Edit {
            offset,
            removed,
            inserted,
        }
    }
}

/// Small role pool, so ranges of one role overlap, touch and merge often.
pub const ROLES: [Role; 9] = [
    Role::Strong,
    Role::Emphasis,
    Role::Hidden,
    Role::Link,
    Role::Heading(1),
    Role::Heading(2),
    Role::Quote(1),
    Role::CodeBlock,
    Role::ListItem(3),
];

/// Per-character tag sets with GTK's rules: deleting characters deletes their
/// tags; an inserted character gets tag T iff both the character before the
/// insertion point and the character at it have T.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefBuf<T: Ord + Clone> {
    pub chars: Vec<BTreeSet<T>>,
}

impl<T: Ord + Clone> RefBuf<T> {
    pub fn new(len: usize) -> Self {
        RefBuf {
            chars: vec![BTreeSet::new(); len],
        }
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// Applies `e` (delete, then insert at the same offset).
    pub fn edit(&mut self, e: &Edit) {
        let a = e.offset;
        self.chars.drain(a..a + e.removed);
        let inherit: BTreeSet<T> = if a > 0 && a < self.chars.len() {
            self.chars[a - 1]
                .intersection(&self.chars[a])
                .cloned()
                .collect()
        } else {
            BTreeSet::new()
        };
        self.chars
            .splice(a..a, std::iter::repeat_n(inherit, e.inserted));
    }

    pub fn add(&mut self, r: &CharRange, t: &T) {
        for c in &mut self.chars[r.clone()] {
            c.insert(t.clone());
        }
    }

    pub fn remove(&mut self, r: &CharRange, t: &T) {
        for c in &mut self.chars[r.clone()] {
            c.remove(t);
        }
    }

    /// Positions that carry `t`.
    pub fn positions(&self, t: &T) -> Vec<usize> {
        (0..self.chars.len())
            .filter(|&i| self.chars[i].contains(t))
            .collect()
    }

    /// Coverage as maximal intervals, sorted by (tag, start).
    pub fn intervals(&self) -> Vec<(CharRange, T)> {
        let tags: BTreeSet<T> = self.chars.iter().flatten().cloned().collect();
        let mut out = Vec::new();
        for t in tags {
            let mut i = 0;
            while i < self.chars.len() {
                if self.chars[i].contains(&t) {
                    let s = i;
                    while i < self.chars.len() && self.chars[i].contains(&t) {
                        i += 1;
                    }
                    out.push((s..i, t.clone()));
                } else {
                    i += 1;
                }
            }
        }
        out
    }
}

/// Characters covered by any of `ranges`.
pub fn covered(ranges: &[CharRange], len: usize) -> Vec<bool> {
    let mut v = vec![false; len];
    for r in ranges {
        for x in &mut v[r.start.min(len)..r.end.min(len)] {
            *x = true;
        }
    }
    v
}

/// Turns a sorted list of positions into maximal ranges.
pub fn runs(pos: &[usize]) -> Vec<CharRange> {
    let mut out: Vec<CharRange> = Vec::new();
    for &p in pos {
        match out.last_mut() {
            Some(r) if r.end == p => r.end += 1,
            _ => out.push(p..p + 1),
        }
    }
    out
}
