# LMTE plan

Goal: a Windows 11 Notepad-style editor for Linux where Markdown is the default format (Rust, GTK4, GtkSourceView 5,
pulldown-cmark). Full design: the approved design doc (kept outside the repository).
Visual rules: `DESIGN.md`. Decisions: `DECISIONS.md`.

## Workspace

| Crate | Role | GTK? |
|---|---|---|
| `lmte-model` | Shared spans/side tables in char offsets, edit log, GTK-gravity mapping, applied-tag model and diff | no |
| `lmte-md` | pulldown-cmark → `Document`, linkifier for bare URLs, nesting and table caps, panic containment | no |
| `lmte-links` | Link classification, canonicalization, allowlist, relative-file resolution | no (GLib only) |
| `lmte-file` | Encoding/line-ending detection, byte-exact load/save, limits, atomic save edge cases | no (GLib only) |
| `lmte-edit` | Formatting-control source edits | no |
| `lmte-session` | Settings, session file, drafts (KeyFile, 0600/0700) | no (GLib only) |
| `lmte-view` | `MarkdownView` widget: tags, reveal, decorations, tables, code highlight, links, tasks | yes |
| `lmte` | App shell: window, tab strip titlebar, menus, controls, status bar, dialogs, single instance, session | yes |

## Milestones

Owner approved building milestones 1–4 in one run (2026-12-17), then a review.

| # | Scope | Status |
|---|---|---|
| 0 | Probes (hiding, re-tag speed, tables) | Done on Arch (GTK 4.24.2) as lmte-view tests and the release benchmarks below; the test suite also passes on Debian 13 (GTK 4.18) |
| 1 | Window shell, open/save/Save As, atomic save, single instance, .desktop | Built and tested; CI runs on GitHub (Debian 13 and Arch) and locally (`ci/run-local.sh`) |
| 2 | Formatted view core, links with security rules, Formatted/Syntax toggle | Built and tested (unit and GTK tests, Hyprland self-test runs); owner review pending |
| 3 | Tables, task lists, callouts, frontmatter, formatting controls | Built and tested (unit and GTK tests, Hyprland self-test runs); owner review pending |
| 4 | Session restore, settings and theme, fonts with fallback, performance pass | Built; Selawik and JetBrains Mono bundled 2026-12-18 ("Bundled fonts"). Performance pass 1 and pass 2 done 2026-12-18 ("Measurements, pass 2"): cold start (Vulkan 138 ms), a restored session's first frame (99 ms for ten tabs), typing frame p95, main-thread slices, formatting within 100 ms also while typing nonstop (p95 90-91 ms), mapping, caret moves, open and scroll met; idle RAM missed (79 MB VmRSS with Vulkan, 74 MB with Cairo, against the 60 MB aim); large code blocks are highlighted in steps since pass 3; single multi-megabyte lines still slow (behind the 20,000-character question) |
| 5 | Flatpak manifest, PKGBUILD | Written and built from the working tree; the checksum and the commit id are filled in after the v0.1.0 tag |

## Blocked or waiting on the owner

Nothing blocks v0.1.0. Open after it, each needing the owner's word or a real session:

- The `glib-unix` crate, to save on `SIGTERM` and `SIGHUP` instead of relying on the 5 s drafts.
- Re-aligning a large table in slices (about 0.2 s in one go for 200 rows of 10 columns).
- A logout, shutdown, full disk and slow drive in a real session; tests use stand-ins.
- Submitting to the AUR and Flathub.

## Measurements

2026-12-17, the owner's ThinkPad T480 (i5-8350U, UHD 620, 16 GB, `powersave` governor), Arch, Hyprland 0.57.2,
GTK 4.24.2. The AC adapter read offline at 17:45 and online from 18:14; the power state was not controlled.
Build: `cargo build --release --locked` (thin LTO, one codegen unit, symbols stripped).

Method. The release binary runs on the LMTE-SELFTEST headless output (1280x860@60, scale 1) the way
`ci/hyprland-selftest.sh` runs it: monitor rule `auto-down` added before the output exists, a window rule for the
`io.github.wobbblefoot.LMTE.Test` class only (its workspace, silent, no initial focus), launched with
`hl.exec_cmd`, private HOME and XDG folders, `LMTE_TEST_INSTANCE=1`. The page cache stays warm (no sudo), so
"cold" means a new process. Release builds have three environment-gated probes:

- `LMTE_TRACE_STARTUP=1`: one stderr line at the first frame clock `after-paint` of the first window, with the
  time since process start (`/proc/self/stat` starttime, 10 ms steps), the wall-clock time of the paint (the
  launcher notes the time just before `exec`), the renderer and named start-up phases.
- `LMTE_BENCH_TYPING=<file>`: opens the file in Formatted view and, at four places (a paragraph at the top, one
  in the middle, a table cell, a code block line), types 300 characters at 30 per second through the buffer the
  way GtkTextView commits text, then 20 single keystrokes, each once the view has settled. It records the time
  to the next painted frame, the keystroke's own dispatch, the longest LMTE main-loop dispatch until the next
  keystroke, the time until the tag work of a parse that includes the keystroke finished, and the time until
  the view is settled (no work left, formatting from a parse of exactly the current text).
- `LMTE_BENCH_OPEN=<file>`: time to the first painted frame, to settled, the longest main-thread stall (5 ms
  heartbeat), jumps to the middle and the end, 2 s of smooth scrolling at 40 px per frame, and 30 keystrokes.

Other jobs (other projects' test runs and headless browsers) loaded the machine for most of the session, so every
launch waited until the CPU had been idle for a second (start-up and memory: at least 88 %, mostly 92-98 %;
benchmarks: at least 78 % at the start, and the load could return during a run). Typing numbers are given for
two runs to show that spread.

| Target (design doc) | Result | Met? |
|---|---|---|
| Window visible < 200 ms cold | Exec to first painted frame, 10 launches (min / median / max): GTK's default renderer (Vulkan) 182 / 187 / 199 ms; `GSK_RENDERER=cairo` 134 / 139 / 146 ms. Before the Settings page was made lazy: Vulkan 196 / 204 / 222, Cairo 145 / 149 / 157, `ngl` 218 / 219 / 232 ms. The first Vulkan launch with an empty Mesa shader cache: 439-582 ms | Yes (warm shader cache) |
| Idle RAM "tens of MB" (task: VmRSS < 60 MB) with a 100 KB file, 10 s after start | VmRSS: Vulkan 109-115 MB (PSS 94-99, anonymous 37 MB), Cairo 81 MB (PSS 51-63, anonymous 32 MB). An empty window: Vulkan 84 MB, Cairo 56 MB. Earlier in the day, under more memory pressure elsewhere, the same runs read 136 / 96 MB: VmRSS counts shared GTK, Mesa and font pages and moves with the page cache. LMTE's heap in use: 7.6 MB empty, 14.1 MB with the file (glibc keeps another 7.8 MB of freed heap) | No (Cairo empty window yes) |
| 1 MB parse < 20 ms (else range re-parse) | `lmte_md::parse` on the 1 MB fixture, best of 10: 19.1 ms (was 32.5 ms; pulldown-cmark alone 6.9 ms). On the app's worker under load: 19-31 ms, plus 5-9 ms link classification and line layout | Yes (in isolation); range re-parse not needed |
| Typing on 1 MB, keystroke to painted frame p95 < 16.7 ms | 1,200 keystrokes, run 1 / run 2: p50 5.8 / 6.8, p95 17.1 / 17.7, max 98 / 30 ms. Per place (run 1 p95): top 14.3, code 13.2, middle 17.1, table 21.0. Single keystrokes p50 3.3-11 ms. Cairo (run 1): p95 17.5 ms. Paints follow the 60 Hz frame clock, so p95 sits at one frame interval | Narrowly no |
| No main-thread slice of LMTE work > 8 ms | Run 1 / run 2: p50 2.5 / 2.8, p95 5.9 / 8.4, max 10.2 / 17.3 ms (before this pass: p95 17.9, max 28 ms). Keystroke dispatch p95 0.4 ms. The longest are the pre-redraw fixup after a parse result and table padding | p95 yes / borderline; max no |
| Formatting updated within 100 ms of the last keystroke, p95 | Single keystrokes, until settled, run 1 (p50 / p95): top 93 / 112, middle 89 / 117, code 88 / 94 ms; run 2: 80 / 88, 111 / 123, 131 / 168 ms (before this pass: p50 about 125 ms). About 50 ms of it is the design's debounce, 20-30 ms the parse. Table cell 313-315 ms (the designed 300 ms width hold). While typing continuously at 30/s, until a parse including the keystroke is applied: p50 127-150, p95 205-229 ms (the design's 150 ms cap plus one parse) | Median yes, p95 no; tables by design |
| Large and hostile input stays responsive | 1 MB Formatted: first paint 170 ms, longest stall 116 ms, fully decorated after 2.0 s, scrolling 2 of 120 frames dropped. 2 MB (forced Syntax): 213 ms, stall 145 ms, no dropped frames. 10 MB (Plain): 345 ms, stall 269 ms, 1 dropped frame. 5 MB on one line (Plain): first paint 9.7 s, 4.7 s stall, 26 of 27 scroll frames dropped, about 8 s per keystroke; a 200 KB line costs about 200 ms per keystroke, a 1 MB line 1.5 s | Yes except single multi-megabyte lines (owner decision, DECISIONS.md) |

Start-up phases (ms after `main()`; process start to `main()` is about 28 ms, mostly dynamic linking of about
110 libraries): GTK initialisation to `startup` 35, GTK's theme reload when LMTE sets the colour scheme 13, window
12 (menus 6.5), first text view 12, realize 8 (Cairo) / 47-49 (Vulkan), first frame 23-25 (Cairo) / 32-35
(Vulkan). Building the Settings page on first use took 5 ms off the window and 8-10 ms off the first frame.

Renderer at other sizes (1 MB file, scrolling 2 s): 1920x1080 scale 1, no dropped frames with either renderer;
3840x2160 scale 2, Vulkan none, Cairo 4 dropped (p95 23 ms). Fractional scales were not tested.

Changes from this pass: one byte-to-character table with O(1) ASCII lookups, a word-at-a-time line scan and
pre-sized vectors in lmte-md (parse 32.5 → 19.1 ms); parse results delivered above GtkTextView's line validation
(they waited up to 4.5 s after a table re-pad); source tables revealed inside the parse result and reveal changes
re-diffed per block instead of across the whole document; the revealed-span list searched by binary search
instead of scanned per table and per decoration; the Settings page built lazily.

## Measurements, performance pass (2026-12-18)

The pass of 2026-12-17/18: block-relative spans (owner decision 4), the windowed overlay refresh, the renderer test
(owner decision 1), links through the portal in Flatpak (decision 2), the long-line question (decision 3), then a
review and this final round of fixes. The numbers above ("Measurements", 2026-12-17) are the morning's.

Method. The owner's ThinkPad T480 (i5-8350U, UHD 620, 16 GB, `powersave` governor), Arch, GTK 4.24.2. Release build
(`cargo build --release --offline --locked`, thin LTO). Everything ran in a private headless mutter on a private
session bus (`ci/bench.sh`, `ci/headless-selftest.sh`): virtual monitor 1280x860 at scale 1, window 960x680,
private home and XDG folders, `LMTE_TEST_INSTANCE=1`; nothing touched the desktop. Every launch waited until the CPU
had been at least 85 % idle for 2 s (the gates read 92-99 %), and the CPU stayed 93-96 % idle during the runs
(LMTE included), so no run was repeated for load. The morning's numbers came from the live Hyprland harness under
heavier load from other sessions, so part of each difference is the quieter machine. Typing now moves each keystroke
later by a seeded 0-16.7 ms, so keystrokes meet the 60 Hz frame clock at every phase (DECISIONS.md, 2026-12-18);
the morning's runs typed at a fixed phase. Spread: start-up and memory are min / median / max of 10 and 3 launches;
typing is four runs (two Vulkan, one Cairo, one more Vulkan).

| Target | 2026-12-17 (morning) | 2026-12-18 (now) | Met? |
|---|---|---|---|
| Window visible < 200 ms cold (exec to first painted frame, median of 10) | Vulkan 187, Cairo 139 ms | Vulkan 161.4 ms (159.5-163.0), Cairo 112.0 ms (110.7-113.4). `main()` to first frame 133.7 / 84.5 ms. A first launch with an empty Mesa shader cache: 990 ms | Yes |
| Idle memory "tens of MB" (VmRSS < 60 MB), 100 KB file, 10 s after start | Vulkan 109-115 MB, Cairo 81 MB; LMTE's heap 14 MB; the Nerd Font mapped 9 MB | Vulkan 102.4 MB (Pss 68.6, anonymous 31.0), Cairo 72.9 MB (Pss 52.7, anonymous 26.0); empty window 83.5 / 54.5 MB; no Nerd Font mapped | No |
| 1 MB parse < 20 ms | 19.1 ms | 18.93-18.99 ms best of 10 (3 runs); pulldown-cmark alone 6.8 ms; block-relative conversion on the worker 1.57 ms | Yes |
| Typing on 1 MB, keystroke to painted frame p95 < 16.7 ms | 17.1-17.7 ms; table cells 18-21 ms | All places 15.33-16.07 ms (p50 1.80-1.85, max 19.5-22.7, one 69 ms outlier in 4,800 keystrokes); by place: top 12.6-13.6, code 13.8-14.5, middle 15.9-16.4, table cells 16.2-16.8 | Yes (table cells borderline) |
| No main-thread slice of LMTE work > 8 ms | p95 5.9-8.4, max 10-17 ms | p95 1.15-1.21 ms, max 4.68-4.95 ms (16-20 "post" dispatches over 4 ms per 1,200 keystrokes) | Yes |
| Formatting within 100 ms of the last keystroke, p95 | Single keystrokes: median 80-131, p95 88-168 ms | Single keystrokes p50 78.5-80.9, p95 79.1-82.6 ms; table cells 302.5-303.8 ms (the designed 300 ms width hold). While typing continuously at 30/s: p50 113-115, p95 179-181 ms (the design's 150 ms debounce cap plus one parse) | Single keystrokes yes; continuous typing no; tables by design |
| Keystroke mapping (proportional work) | 1.3-2 ms per keystroke on 1 MB, growing with the file | 4.0 µs (100 KB), 5.6-5.7 µs (1 MB), 4.9 µs (2 MB) p50; in the app 1.1-1.3 ms per 300 keystrokes on 1 MB | Yes |
| Caret move (reveal diff) | up to 16 ms at 1 MB | p95 12.6-12.7 µs at 1 MB, 19.1-19.4 µs at 2 MB (whole reveal update p95 16.8-22.9 µs) | Yes |
| Replace All, 5,323 matches on 1 MB, and its undo | Mapping 35-46 ms; undo 2.1-2.8 s (plain buffer 0.7-1.1 s), about 400 ms of it LMTE handlers | Replace All 323-325 ms (plain GtkSourceView 181-183 ms); mapping 9.6 ms; worst dispatch after it 21.5-21.7 ms (`strip_inserted`, GTK's `remove_tag` on inherited Hidden ranges: 19.7-20.0 ms). Undo 1.55-1.56 s (plain 0.63 s), LMTE handlers 75 ms; worst dispatch after it 84-85 ms (GTK's line validation) | Mapping yes; the 8 ms slice cap no (20 ms strip, 85 ms GTK) |
| Open, first paint (Vulkan / Cairo) | 1 MB 170 ms, 2 MB 213 ms, 10 MB 345 ms | 1 MB 148.6 / 157.4 ms (settled 1.13 / 1.14 s, longest stall 103 / 102 ms); 2 MB (Syntax) 187.1 / 189.3 ms; 10 MB (Plain) 294.2 / 288.8 ms (stall 246 / 244 ms); 2 s of smooth scrolling: 0 dropped frames for all three | Yes |
| A 5 MB file on one line | First paint 9.7 s, 4.7-8 s freezes | First paint 7.68 / 7.86 s, longest stall 3.4 / 3.5 s, 31 of 32 / 14 of 15 scroll frames dropped, each keystroke about 3.2 s; asked about before opening (20,000-character limit) | No (warned) |
| Restored 1 MB tab, caret at its end | (scrolled after 3.2 s; then fast but wrong, see DECISIONS.md) | First frame 273.8 ms after `main()` (Vulkan; Cairo 222.4 ms, median of 10), the scroll to the caret right after it, and the caret in every later frame while GTK lays out the rest (debug build, `ci/selftest/restore-caret.txt`: 0 of 332 frames without it, 255 of 255 before); every line laid out 2.76 / 2.77 s after `main()` | Yes |

A 1 MB changelog written as one list (6,024 items, one top-level block before this round), typing at its middle,
release, fixed-phase typing, before / after storing long lists one block per item: mapping 582 → 1.4 ms per 300
keystrokes (1.94 ms → 4.6 µs each); LMTE slice p50 13.2 → 0.05 ms, p95 13.8 → 3.4 ms; drawing 144 → 24 ms per 300
keystrokes; keystroke to frame p95 16.8 → 11.3 ms. Taking a parse result costs 3.3 ms there (6,000 item blocks).

Typing while the frame clock runs: during a 10 s burst at 30 keys/s the window painted 605-663 frames, one per 60 Hz
vblank, also with cursor blinking off. A keystroke then waits for the next vblank, so the frame p95 sits near one
frame interval (about 16 ms) whatever LMTE's own work costs (key dispatch p95 0.24 ms, slice p95 1.2 ms). The source
of the continuous frames was found in pass 2: the benchmark itself ("Measurements, pass 2"). Typing at a fixed phase, the pre-pass build measured lower p95 at some
places (top 3.5-6.8 ms against 14-16 ms now) and higher p50 (3.0-3.2 against 1.45 ms); with the phase spread out,
as now, the latency is roughly uniform over one frame interval.

Not re-measured in this round: the long-line costs per keystroke (the earlier runs: 12,000 characters 9.4-9.5
ms, 20,000 15.0-15.2 ms, 200,000 about 120-147 ms stalls, 1 MB 0.6-0.8 s; DECISIONS.md, 2026-12-17).

Changes in this round (DECISIONS.md, 2026-12-18): the overlay window after a parse result is complete (storage
blocks, both documents' dirty ranges, re-classified links); long top-level lists are one block per item and layout
items are cut at block ends; a restored caret is followed until GTK has laid out every line; the stale-highlight and
stale-table checks cost the highlighted blocks, not the document; the code-font default names no Nerd Font build;
the benchmark spreads keystrokes over the frame phase and no longer types into a code block as its "middle"
paragraph; the headless harness reports a run that never happened as a failure.

## Measurements, view and core pass 2 (2026-12-18)

Owner decision (a) and the view and core work of pass 2: the 60 ms parse cap, large blocks stored as parts, parse
results diffed and post-checked where they changed, diff chunks sized by span density, Replace All's inherited
hiding tags stripped on screen first, the body font measured lazily (DECISIONS.md, 2026-12-18).

Method. T480, release, private headless mutter only. The machine was shared with other sessions the whole time:
runs were gated on 50-85 % idle (the 85 % gate of `ci/bench.sh` timed out for an hour), so the numbers carry that
noise; before and after were run back to back. `ci/bench.sh typing startup` with the app, two rounds each of the
pass-1 binary and this one. The app's typing benchmark needs a paragraph, a table and a code block after the middle,
so documents that are one block were typed in `lmte-view`'s `frame_bench` (a presented window on the private mutter,
300 keys at 30/s with the app benchmark's jitter), and their bookkeeping timed by `core_bench`.

| Measure | Pass 1 | Now |
|---|---|---|
| Formatting while typing nonstop, 1 MB fixture, p95 (app, per place) | 201-233 ms | 121-146 ms, one place 240 ms in a busier run (worker parse 34 ms on average under the load, 19 ms when quiet). On a quiet machine 88.5-94.3 ms per place: met (the review's runs and "Measurements, pass 2") |
| Parse worker while typing (app, 10 s) | 18-31 % of one core | 39-60 % |
| Formatting while typing nonstop, 1 MB single quote / table / paragraph, p95 | 7,327 / 172 / 2,324 ms | 106 / 109 / 94 ms |
| Mapping per keystroke, 1 MB single quote / table / paragraph / code block | 2.35 / 3.11 / 1.80 ms / 4.5 µs | 8.9 / 16 / 6.9 / 5.1 µs |
| Longest LMTE slice, same documents | 22.2 / 30.8 / 19.0 / 0.8 ms | 0.72 / 0.96 / 0.81 / 0.77 ms |
| Keystroke to frame p95, same documents | 21.4 / 15.5 / 18.0 / 17.2 ms | 15.8 / 15.8 / 15.0 / 16.6 ms |
| Parse-result diff, same documents (largest call) | 24.0 / 5.3 / 11.1 ms | 0.09 / 0.04 / 0.07 ms |
| take_result per parse result, 1 MB fixture (mean / max) | 1.32 / 2.47 ms | 0.46 / 0.72 ms |
| Post pass, 1 MB fixture, 300 keys: tables checked; stale-table check | 125,519; 33.8 ms (max 12.4) | 215; 0.4 ms (max 0.1) |
| Post pass with nothing changed, 4,599 padded tables | 2.97 ms | 0.38 ms |
| Replace All, 5,323 matches, 1 MB: longest LMTE dispatch | 20.2-22.6 ms (fixup) | 6.2-7.6 ms (strip slices, overlay refresh); fixup 1.6-2.5 ms, mapping 3.7-6.5 ms |
| Its undo: total (plain view) | 1.8-2.0 s (0.69-0.75 s) | 1.7-1.9 s, one busier run 3.5 s (0.66-0.81 s) |
| `MarkdownView::new` in the start-up trace | 17.3 / 18.1 ms | 6.0 / 9.2 ms |
| Table cell, keystroke to frame p95 (frame bench) | 17.70 / 17.88 ms | 16.65 / 17.18 ms |

Undo. Of a 1.7-2.0 s undo of the 5,323-match Replace All, LMTE's buffer handlers take 85-200 ms (the models'
`on_edit` most of it); with them off the view's undo still takes 1.97 s. A plain view takes 0.69-0.89 s, a plain
view whose buffer carries the view's 181,150 tag ranges (without their styles) 1.29 s, a bare buffer 0.09 s: GTK's
per-edit work in the view, made heavier by the tags and their styles, is the floor. The 85-142 ms dispatch after the
undo is GTK's line validation (no LMTE work in it).

Table cells. Keystroke to frame stays near one frame interval at a table cell: the frames are vblank-bound (see the
60 Hz paints above), and a keystroke in a table row redraws about 1.75 frames against 1 elsewhere. With rows allowed
to wrap (no `wrap-mode none` on the TableRow tag), p50 fell 7.75-8.3 → 5.1-5.5 ms in the frame bench, p95 stayed
16.6-16.8 ms; the grid drawing costs 0.3 ms a frame.

## Measurements, pass 2 (2026-12-18)

All of pass 2: owner decisions (a)-(f) of 2026-12-18, the view and core work above, the app work (Vulkan drivers,
lazy restore, refusals, Save As on a refused save), the diagnosis of the 60 Hz paints, the two reviews and the
fixes of their findings (DECISIONS.md, 2026-12-18).

Method. The T480 (i5-8350U, UHD 620, 16 GB, `powersave` governor), Arch, GTK 4.24.2. Release build
(`cargo build --release --offline --locked`, thin LTO). `ci/bench.sh startup rss typing open scroll restore session`
with both renderers, in a private headless mutter on a private session bus (monitor 1280x860 at scale 1, window
960x680); nothing touched the desktop. Every launch waited until the CPU had been at least 85 % idle for 2 s: the
gates read 93-99 %, and 85-95 % idle during the runs (LMTE included), so no run was repeated. Start-up: median of
10 launches after a warm-up (min-max in brackets); memory: 3 launches; typing: 300 keys at 30/s at four places,
one run per renderer plus a second Vulkan run. Paired runs (`LMTE_BIN_B`) launch two binaries one after the other
after each gate. "Pass 1" is the column of "Measurements, performance pass".

| Target | Pass 1 | Pass 2 | Met? |
|---|---|---|---|
| Window visible < 200 ms cold (exec to first painted frame) | Vulkan 161 ms, Cairo 112 ms | Vulkan 137.6 ms (136.5-138.9), Cairo 111.1 ms (110.0-112.6); `main()` to frame 109.8 / 83.3 ms. Paired with the pass-1 binary: 137.7 against 180.5 ms. `MarkdownView::new` in the trace (`t:new` → `t:view`) 14.8 → 5.8 ms. A first launch with an empty shader cache: 948 ms | Yes |
| A restored session, first frame (`main()` to frame) | ten tabs: 4,277 ms (before lazy restore); 1 MB tab with the caret at its end: 274 ms | ten tabs: 98.5 ms (98.1-100.9) Vulkan, 70.5 ms Cairo; paired with the pass-2 build before the final fixes: 98.8 against 218.1 ms. 1 MB tab, caret at its end: 95.3 ms Vulkan, 67.0 ms Cairo (240.9 ms before the final fixes); the scroll to the caret at 258 ms, every line laid out 2.71 s | Yes |
| Idle memory "tens of MB" (VmRSS < 60 MB), 100 KB file, 10 s after start | Vulkan 102 MB, Cairo 73 MB | Vulkan 79.4 MB (79.2-79.5; Pss 63.7, anonymous 28.8), Cairo 73.5 MB (Pss 56.9, anonymous 26.0); empty window 60.7 / 54.6 MB; ten-tab session 81.9 / 75.3 MB | No (tens of MB yes; the 60 MB aim no) |
| 1 MB parse < 20 ms | 18.9 ms | 18.84-18.89 ms, best of 10, three runs (pulldown-cmark alone 6.79 ms; block-relative conversion 1.60 ms) | Yes |
| Typing on 1 MB, keystroke to painted frame p95 < 16.7 ms | 15.3-16.1 ms; table cells 16.2-16.8 ms | All places 13.6-13.9 ms Vulkan, 14.3 ms Cairo (p50 1.7 ms); paragraph places 1.7-2.2 ms (299 painted frames per 300 keys); code 12.7-12.9 ms; table cells 16.2-16.3 ms Vulkan, 16.8 ms Cairo | Yes (table cells borderline) |
| No main-thread slice of LMTE work > 8 ms | max 4.95 ms | typing: p95 0.73 ms, max 2.96 ms; Replace All: every LMTE dispatch under 8 ms (strip slices up to 7.55 ms, longest other phase 4.9 ms) | Yes, except typing in a code block of 100 KB or more (below) |
| Formatting within 100 ms, p95 | one keystroke 79-83 ms; typing nonstop 179-181 ms | one keystroke 80.4-85.9 ms (p50 79-80); typing nonstop 90.0-91.1 ms per place (p50 64-67), owner decision (a); table cells 302 ms (the designed 300 ms width hold) | Yes; tables by design |
| Keystroke mapping (proportional work) | 5.7 µs at 1 MB | 4.3 µs (100 KB), 6.1 µs (1 MB), 5.0 µs (2 MB) p50; one 1 MB quote / table / paragraph 6.6-21 µs (was 1.8-3.1 ms) | Yes |
| Caret move (reveal update) | p95 12.7 µs at 1 MB | p95 12.3 µs (100 KB), 16.7 µs (1 MB), 23.1 µs (2 MB) | Yes |
| Open, first paint (Vulkan / Cairo) | 1 MB 149, 2 MB 187, 10 MB 294 ms | 1 MB 149.6 / 156.0 ms (settled 1.13 / 1.14 s, longest stall 102 / 104 ms); 2 MB 189.8 / 191.3 ms; 10 MB 291.4 / 312.9 ms; scrolling 2 s: 0 of 122 frames dropped (1 MB, both renderers); jump to the end 6.0 / 5.8 ms | Yes |
| Replace All, 5,323 matches in 1 MB, and its undo | worst dispatch 21.5-21.7 ms (`strip_inserted` 19.7-20.0); undo 1.55 s (plain 0.63 s), worst dispatch after it 84-85 ms | Replace All 316-318 ms (plain GtkSourceView 179-181 ms); `strip_inserted` 1.57-1.61 ms; every LMTE dispatch under 8 ms; the worst dispatch after it 17.2-27.4 ms is GTK's own (line validation, no LMTE work). Undo 1.56-1.59 s (plain 0.63-0.64 s); worst dispatch after it 84.3-85.1 ms, GTK's | LMTE's slices yes; GTK's own dispatches no |
| A 5 MB file on one line (Plain) | 7.7 s first paint, 3.4 s stall, about 3.2 s a keystroke | 7.69 / 7.83 s first paint, longest stall 3.39 / 3.47 s, 31 of 32 / 14 of 15 scroll frames dropped, a keystroke 3.4 s; asked about before opening | No (warned) |
| Paints while typing 300 keys at 30/s | 605-663 frames per 10 s, "source not found" | 589-592 frames, of which 299 paint, at the paragraph places (the rest are GtkTextView's layout-only frames after each key, as in a plain GtkSourceView); table 537 painted (the row scrolls sideways, animated); code 447-451 (each result colours the letters typed after a comment) | Found: the benchmark |
| Leaked `/tmp/lmte-*` after a full test run | 16 | 0 after `ci/run-local.sh` (732 tests) | Yes |

The 60 Hz paints. The diagnosis found no frame request of LMTE's. Its typing benchmark started 300 ms after
scrolling to each place, while GTK was still laying out the 1 MB file: the caret was 335-398 kpx off screen, so the
first keystroke started an animated scroll that kept the frame clock running for seconds, and every scroll faded
the overlay scrollbars in and out, painting at each vblank. The benchmark now waits for both (DECISIONS.md). Same
build, two rounds each: middle p95 15.5-15.9 → 2.5 ms, top 11.7-12.5 → 2.2 ms, all places 15.7-15.9 →
13.4-14.2 ms, painted frames 456 → 299 at the middle.

Code blocks. Highlighting copies a whole code block into a scratch GtkSourceBuffer for each parse result that changed
it, on the main thread. Typing in a 190 KB Python block (`lmte-view` `frame_bench`, release): each re-highlight
takes 200-210 ms, so slices reach 204 ms (p95) and formatting 412 ms (p95); keystroke to frame p95 10.0 ms (13.2 ms
before only the changed stretches were applied). Blocks over 256 KB are not highlighted. Cost scales at about
1.1 ms per KB, so a block over about 8 KB exceeds the 8 ms slice. Not changed in this pass (see the owner question
in the pass report).

Fixed after the reviews, each with a test (DECISIONS.md, 2026-12-18): Save all never writes an empty file over a
restored tab that cannot be read; refused items cannot add lines or reorder the message; bar pieces of split quotes
and callouts are drawn as one (no seams at 1.25x and 1.5x); table pads after undo and redo equal a fresh view's;
debounce timers no longer spin; code highlighting changes only what differs; a restored session's active tab is
read after the first frame.

## Bundled fonts (2026-12-18)

Selawik 1.01 (Regular, Semibold, Bold) and JetBrains Mono 2.304 (Regular, Bold, Italic, Bold Italic), 1.24 MB of
font files in `data/fonts/`, installed to `<prefix>/share/lmte/fonts/` and added to Pango's font map before the
first window (`crates/lmte/src/fonts.rs`). Method: one release binary installed in two prefixes, without and with
`share/lmte/fonts`; `ci/bench.sh startup` paired (`LMTE_BIN_B`, 10 launches per renderer after a warm-up) and
`ci/bench.sh rss` (3 launches each), every gate 93-99 % idle.

| Measure | Without fonts | With fonts |
|---|---|---|
| Loading the fonts (trace `startup` → `fonts`) | 0.1 ms | 6.0 ms (Vulkan), 6.0 ms (Cairo) |
| Exec to first frame, Vulkan | 140.3 ms (136.4-155.2) | 142.2 ms (138.5-149.2) |
| Exec to first frame, Cairo | 112.0 ms (110.3-116.0) | 112.9 ms (112.6-115.5) |
| VmRSS 10 s after start, 100 KB file, Vulkan / Cairo | 79.3 / 73.2 MB | 80.0 / 73.8 MB |
| Anonymous memory, same | 28.8 / 26.0 MB | 29.2 / 26.4 MB |
| VmRSS, empty window, Vulkan / Cairo | 62.2 / 55.7 MB | 61.0 / 54.7 MB |

The 6 ms of loading costs 1-2 ms of time to the first frame (the phases after it ran 2-4 ms faster with the fonts;
not investigated) and about 0.6 MB of memory. Pss moved by more than VmRSS (62.6 → 51.2 MB with Vulkan) because
the shared pages are counted against whatever else maps them; it is not used as a measure here. The screenshots in
`docs/screenshots/` were taken again with the bundled fonts (`ci/selftest/screenshots.txt`); the window chrome is
now Selawik, and code was already JetBrains Mono on this machine.
