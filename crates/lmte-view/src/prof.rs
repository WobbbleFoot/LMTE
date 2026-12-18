//! Timing of pipeline phases (`prof::time("name", || ...)`): always in
//! tests, and in any build while the benchmark instrumentation
//! ([`crate::bench`]) is enabled. Otherwise each call costs one flag check.

type Totals =
    std::collections::BTreeMap<&'static str, (std::time::Duration, u64, std::time::Duration)>;

thread_local! {
    static TOTALS: std::cell::RefCell<Totals> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

#[inline]
fn recording() -> bool {
    cfg!(test) || crate::bench::enabled()
}

#[inline]
pub(crate) fn time<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    if !recording() {
        return f();
    }
    let t = std::time::Instant::now();
    let r = f();
    let d = t.elapsed();
    TOTALS.with(|m| {
        let mut m = m.borrow_mut();
        let e = m.entry(name).or_default();
        e.0 += d;
        e.1 += 1;
        e.2 = e.2.max(d);
    });
    r
}

/// Times the rest of a scope (when recording).
pub(crate) struct Scope {
    name: &'static str,
    start: Option<std::time::Instant>,
}

impl Scope {
    pub(crate) fn new(name: &'static str) -> Self {
        Scope {
            name,
            start: recording().then(std::time::Instant::now),
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(t) = self.start {
            add(self.name, t.elapsed());
        }
    }
}

/// Adds a duration measured elsewhere (the worker's parse time).
#[inline]
pub(crate) fn add(name: &'static str, d: std::time::Duration) {
    if !recording() {
        return;
    }
    TOTALS.with(|m| {
        let mut m = m.borrow_mut();
        let e = m.entry(name).or_default();
        e.0 += d;
        e.1 += 1;
        e.2 = e.2.max(d);
    });
}

pub(crate) fn report() -> String {
    TOTALS.with(|m| {
        let m = m.borrow();
        let mut out = String::new();
        for (k, (d, n, mx)) in m.iter() {
            out.push_str(&format!(
                "  {k:<24} total {d:>12?}  calls {n:>7}  max {mx:?}\n"
            ));
        }
        out
    })
}

#[cfg(test)]
pub(crate) fn calls(name: &str) -> u64 {
    TOTALS.with(|m| m.borrow().get(name).map_or(0, |e| e.1))
}

/// The longest single call of each phase, except those not run in one
/// main-loop dispatch of their own (the worker's parse, per-edit handlers
/// and GTK's own allocation).
#[cfg(test)]
pub(crate) fn longest_dispatch_phase() -> (String, std::time::Duration) {
    const NOT_A_DISPATCH: &[&str] = &[
        "parse(worker)",
        // The designed wait for the parse when a file opens (set_text).
        "sync_wait",
        "size_allocate(gtk)",
        "after_insert",
        "after_delete",
        "before_insert",
        "before_delete",
        "on_edit(models)",
        "on_foreign_tag",
        "schedule_parse",
        // Parts of a dispatch measured on their own too.
        "map_through",
        "map_layout",
        "pad_table",
        "highlight",
        "table_hash",
        "groups_at",
        "set_reveal",
        "diff_in(reveal)",
        "fit_chunk",
        "take: map",
        "take: links",
        "take: drop",
        "take: swap",
        "take: targets",
        "take: source",
        "changed: hint",
        "changed: walk",
        "strip_pending",
    ];
    TOTALS.with(|m| {
        m.borrow()
            .iter()
            .filter(|(k, _)| !NOT_A_DISPATCH.contains(k))
            .map(|(k, v)| (k.to_string(), v.2))
            .max_by_key(|(_, d)| *d)
            .unwrap_or_default()
    })
}

pub(crate) fn reset() {
    TOTALS.with(|m| m.borrow_mut().clear());
}
