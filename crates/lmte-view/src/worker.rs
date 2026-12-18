//! Parsing off the main thread.
//!
//! Each parse runs on its own `std::thread` with a 64 MB stack (deep nesting),
//! over a copy of the buffer text. The worker classifies every link
//! destination too (relative links touch the filesystem). It leaves the result
//! in the job and wakes the main thread with `glib::MainContext::invoke_with_priority`
//! (right after the redraw, see [`deliver_priority`]); the main thread finds the
//! view through a thread-local registry keyed by view id, so no GTK object ever
//! crosses threads.

use gtk::glib;
use gtk4 as gtk;
use lmte_links::LinkTarget;
use lmte_model::edit::{Edit, EditMap};
use lmte_model::{BlockDoc, BlockSpan, CharRange, Document};
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) struct Outcome {
    /// `None`: the parser (or the link classification) panicked. Its extras
    /// are the line-layout items, tagged with indices into `layout`.
    pub doc: Option<BlockDoc>,
    /// Time the parse itself took.
    pub elapsed: Duration,
    /// When the worker started, finished parsing and finished everything
    /// (link classification and line layout included), for the benchmark
    /// timeline.
    pub times: (Instant, Instant, Instant),
    pub targets: HashMap<String, LinkTarget>,
    /// Keys of the line-layout overlay items (`crate::layout`).
    pub layout: Vec<crate::layout::LayoutKey>,
    /// This parse's blocks, in the snapshot's coordinates: the next job's
    /// [`Base`].
    pub blocks: Arc<Vec<BlockSpan>>,
    /// Where this parse's blocks differ from the job's [`Base`] (sorted,
    /// merged, in the snapshot's coordinates); `None` without a base.
    pub changed: Option<Vec<CharRange>>,
    /// Tables whose source-mode markers are shelved already
    /// ([`crate::engine::shelve_source_ranges`]).
    pub shelved: Vec<usize>,
}

/// What a parse is compared with on the worker, so the main thread does
/// not walk every block of two documents to find the few that changed: the
/// blocks of the parse the view's document came from, in that parse's
/// snapshot coordinates, and the edits made between that snapshot and this
/// one.
pub(crate) struct Base {
    pub blocks: Arc<Vec<BlockSpan>>,
    pub edits: Vec<Edit>,
}

/// The blocks of `base` mapped through its edits the way the view's
/// document maps them (a block an edit touched loses its hash, one an edit
/// cut keeps its shrunk range without a hash), against `new`: the ranges of
/// the blocks either side has no identical, hashed block for (sorted,
/// merged).
pub(crate) fn changed_since(base: &Base, new: &[BlockSpan]) -> Vec<CharRange> {
    let m = EditMap::new(&base.edits);
    let old: Vec<BlockSpan> = base
        .blocks
        .iter()
        .map(|b| match m.range(&b.range) {
            Some(range) => BlockSpan {
                hash: if m.touched(&b.range) {
                    BlockSpan::NO_HASH
                } else {
                    b.hash
                },
                range,
            },
            None => BlockSpan {
                range: m.shrink(&b.range),
                hash: BlockSpan::NO_HASH,
            },
        })
        .collect();
    block_regions(&old, new)
}

/// The blocks of `a` that `b` has no identical, hashed block for (same
/// range and hash), and the other way round, as sorted, merged ranges.
pub(crate) fn block_regions(a: &[BlockSpan], b: &[BlockSpan]) -> Vec<CharRange> {
    fn unmatched(a: &[BlockSpan], b: &[BlockSpan], out: &mut Vec<CharRange>) {
        let mut j = 0;
        for x in a {
            while j < b.len() && (b[j].range.start, b[j].range.end) < (x.range.start, x.range.end) {
                j += 1;
            }
            let same = x.hash != BlockSpan::NO_HASH
                && b.get(j)
                    .is_some_and(|o| o.range == x.range && o.hash == x.hash);
            if !same && x.range.start < x.range.end {
                out.push(x.range.clone());
            }
        }
    }
    let mut out = Vec::new();
    unmatched(a, b, &mut out);
    unmatched(b, a, &mut out);
    crate::ranges::normalize(&mut out);
    out
}

/// One parse in flight.
pub(crate) struct Job {
    pub id: u64,
    pub view: u64,
    /// Edit-log sequence number of the snapshot.
    pub seq: u64,
    /// The view's text generation (bumped by `set_text`).
    pub generation: u64,
    /// Snapshot sequence number of the [`Base`] the parse is compared with.
    pub base_seq: Option<u64>,
    pub done: AtomicBool,
    slot: Mutex<Option<Outcome>>,
    cv: Condvar,
}

impl Job {
    /// Takes the outcome if it is there.
    pub fn take(&self) -> Option<Outcome> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Waits up to `limit` for the outcome and takes it.
    pub fn wait(&self, limit: Duration) -> Option<Outcome> {
        let deadline = Instant::now() + limit;
        let mut g = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(o) = g.take() {
                return Some(o);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            g = match self.cv.wait_timeout(g, deadline - now) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
    }
}

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
static NEXT_VIEW: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_view_id() -> u64 {
    NEXT_VIEW.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static VIEWS: RefCell<HashMap<u64, glib::WeakRef<crate::MarkdownView>>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn register(id: u64, view: &crate::MarkdownView) {
    use glib::prelude::*;
    VIEWS.with(|v| v.borrow_mut().insert(id, view.downgrade()));
}

pub(crate) fn unregister(id: u64) {
    VIEWS.with(|v| v.borrow_mut().remove(&id));
}

fn lookup(id: u64) -> Option<crate::MarkdownView> {
    VIEWS.with(|v| v.borrow().get(&id).and_then(|w| w.upgrade()))
}

/// Starts parsing `text`. Returns `None` if no thread could be started.
pub(crate) fn spawn(
    view: u64,
    seq: u64,
    generation: u64,
    text: String,
    dir: Option<PathBuf>,
    base: Option<(u64, Base)>,
    source: Vec<CharRange>,
) -> Option<Arc<Job>> {
    let (base_seq, base) = match base {
        Some((s, b)) => (Some(s), Some(b)),
        None => (None, None),
    };
    let job = Arc::new(Job {
        id: NEXT_JOB.fetch_add(1, Ordering::Relaxed),
        view,
        seq,
        generation,
        base_seq,
        done: AtomicBool::new(false),
        slot: Mutex::new(None),
        cv: Condvar::new(),
    });
    let j = job.clone();
    std::thread::Builder::new()
        .name("lmte-parse".into())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            let outcome = run(&text, dir.as_deref(), base, &source);
            drop(text);
            *j.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            j.done.store(true, Ordering::Release);
            j.cv.notify_all();
            let (view, id) = (j.view, j.id);
            drop(j);
            // Not `invoke`: that uses G_PRIORITY_DEFAULT_IDLE, below
            // GtkTextView's background line validation (HIGH_IDLE + 25),
            // so a result waited until a large buffer was laid out in full
            // (seconds, after a table re-pad on a 1 MB file). Right after the
            // redraw instead, before the validation and the tag slices.
            glib::MainContext::default()
                .invoke_with_priority(deliver_priority(), move || deliver(view, id));
        })
        .ok()?;
    Some(job)
}

/// Tests: when not 0, the [`lmte_md::ParseOptions::split_list_bytes`] the
/// worker parses with (so small documents get item blocks).
#[cfg(test)]
pub(crate) static SPLIT_LIST_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Tests: when not 0, the [`lmte_md::ParseOptions::split_block_bytes`] the
/// worker parses with (so small documents get parts).
#[cfg(test)]
pub(crate) static SPLIT_BLOCK_BYTES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn run(
    text: &str,
    dir: Option<&std::path::Path>,
    base: Option<Base>,
    source: &[CharRange],
) -> Outcome {
    let t0 = Instant::now();
    #[allow(unused_mut)]
    let mut opts = lmte_md::ParseOptions::default();
    #[cfg(test)]
    {
        let split = SPLIT_LIST_BYTES.load(Ordering::Relaxed);
        if split != 0 {
            opts.split_list_bytes = split;
        }
        let parts = SPLIT_BLOCK_BYTES.load(Ordering::Relaxed);
        if parts != 0 {
            opts.split_block_bytes = parts;
        }
    }
    let parsed = lmte_md::parse(text, &opts);
    let t1 = Instant::now();
    let elapsed = t1 - t0;
    let failed = |times| Outcome {
        doc: None,
        elapsed,
        times,
        targets: HashMap::new(),
        layout: Vec::new(),
        blocks: Arc::default(),
        changed: None,
        shelved: Vec::new(),
    };
    let Ok(doc) = parsed else {
        return failed((t0, t1, t1));
    };
    let extra = catch_unwind(AssertUnwindSafe(|| {
        let targets = classify_all(&doc, dir);
        let (extras, layout) = crate::layout::to_extras(crate::layout::compute(text, &doc));
        let changed = base.as_ref().map(|b| changed_since(b, &doc.blocks));
        let blocks = Arc::new(doc.blocks.clone());
        // Block-relative, so the main thread maps an edit by its block only.
        let mut doc = BlockDoc::with_extras(doc, extras);
        let shelved = crate::engine::shelve_source_ranges(&mut doc, source);
        (targets, layout, doc, blocks, changed, shelved)
    }));
    let times = (t0, t1, Instant::now());
    match extra {
        Ok((targets, layout, doc, blocks, changed, shelved)) => Outcome {
            doc: Some(doc),
            elapsed,
            times,
            targets,
            layout,
            blocks,
            changed,
            shelved,
        },
        Err(_) => failed(times),
    }
}

pub(crate) fn classify_all(
    doc: &Document,
    dir: Option<&std::path::Path>,
) -> HashMap<String, LinkTarget> {
    let mut out = HashMap::new();
    for l in &doc.links {
        if !out.contains_key(&l.dest) {
            out.insert(l.dest.clone(), lmte_links::classify(&l.dest, dir));
        }
    }
    out
}

/// Priority of a finished parse's delivery to the main thread: after GTK's
/// redraw (HIGH_IDLE + 20), before its line validation (+ 25) and LMTE's tag
/// slices (+ 24).
pub(crate) fn deliver_priority() -> glib::Priority {
    glib::Priority::from(glib::ffi::G_PRIORITY_HIGH_IDLE + 21)
}

/// Main thread: a parse finished.
fn deliver(view: u64, job: u64) {
    if let Some(v) = lookup(view) {
        crate::imp::on_parse_done(&v, job);
    }
}
