//! Small helpers over sorted character-range sets.

use lmte_model::CharRange;

/// Sorts, merges overlapping and touching ranges, drops empty ones.
pub(crate) fn normalize(v: &mut Vec<CharRange>) {
    v.retain(|r| r.start < r.end);
    v.sort_unstable_by_key(|r| (r.start, r.end));
    let mut out: Vec<CharRange> = Vec::with_capacity(v.len());
    for r in v.drain(..) {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    *v = out;
}

/// True when some range of `set` (normalized) intersects `r`.
pub(crate) fn intersects(set: &[CharRange], r: &CharRange) -> bool {
    let i = set.partition_point(|d| d.end <= r.start);
    set.get(i).is_some_and(|d| d.start < r.end)
}

/// Edit footprints since a parse: a link or task is trusted only when no
/// footprint lies inside it. Empty ranges are points (a deletion).
pub(crate) fn footprint_inside(touched: &[CharRange], r: &CharRange) -> bool {
    touched.iter().any(|t| {
        if t.start == t.end {
            r.start < t.start && t.start < r.end
        } else {
            t.start < r.end && t.end > r.start
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::single_range_in_vec_init)]
    use super::*;

    #[test]
    fn normalize_merges() {
        let mut v = vec![5..7, 0..2, 2..3, 6..9, 10..10];
        normalize(&mut v);
        assert_eq!(v, vec![0..3, 5..9]);
    }

    #[test]
    fn intersect_and_footprints() {
        let set = vec![0..2, 5..9];
        assert!(intersects(&set, &(1..3)));
        assert!(!intersects(&set, &(2..5)));
        assert!(intersects(&set, &(8..20)));
        assert!(
            !footprint_inside(&[3..3], &(3..6)),
            "a point at the start is outside"
        );
        assert!(footprint_inside(&[4..4], &(3..6)));
        assert!(!footprint_inside(&[6..6], &(3..6)));
        assert!(footprint_inside(&[5..7], &(3..6)));
        assert!(!footprint_inside(&[6..7], &(3..6)));
    }
}
