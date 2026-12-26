# LMTE

LMTE is a small, fast notepad for Linux that opens Markdown formatted. It has the layout of Windows 11 Notepad
(tabs in the title bar, File / Edit / View menus, a status bar) with one difference: `.md`, `.markdown` and `.txt`
files open as a readable document, and you edit them in place. One click on the status bar switches to the exact
bytes on disk, and saving never rewrites them.

It is built for reading and editing what AI agents write all day: plans, specs, `CLAUDE.md`, `SKILL.md`. It is
native GTK 4 with GtkSourceView 5: no WebView, no Electron, no libadwaita. It does no spell checking, has no AI
features, no plugins and no cloud, and makes no network connections of its own.

![LMTE showing an agent-written plan in Formatted view, light theme](docs/screenshots/light-formatted.png)

![Task lists, a nested quote and the five callout kinds, dark theme](docs/screenshots/dark-tasks-callouts.png)

More screenshots: [tasks and callouts (light)](docs/screenshots/light-tasks-callouts.png),
[tables and links (light)](docs/screenshots/light-tables-links.png),
[Syntax view](docs/screenshots/light-syntax-view.png), [code blocks (dark)](docs/screenshots/dark-code.png),
[Settings (dark)](docs/screenshots/dark-settings.png).

## What it does

- **Formatted view** (the default): headings, bold, italic, strikethrough, inline code, fenced code with syntax
  highlighting, ordered, bulleted and nested lists, task lists, tables, block quotes, GitHub callouts (NOTE, TIP,
  IMPORTANT, WARNING, CAUTION), links and bare URLs, horizontal rules and YAML frontmatter. Markdown markers are
  hidden, and the markers of the span under the caret reappear dimmed so you can edit them. The text in the file
  never changes: formatting is drawn on top of the raw Markdown.
- **Syntax view**: the raw Markdown in a monospace font with GtkSourceView's Markdown highlighting. The toggle is
  in the status bar and in View.
- **Task boxes** toggle with a click, which flips `[ ]` and `[x]` in the source as one undo step.
- **Formatting controls** in the menu row: Heading, List, Bold (Ctrl+B), Italic (Ctrl+I), Strikethrough,
  Link (Ctrl+K), Table and Clear formatting. Each one is a plain edit to the Markdown source.
- **Files are kept byte for byte**: the encoding (UTF-8 with or without BOM, UTF-16 LE/BE, Windows-1252), the line
  endings (LF, CRLF, CR, mixed) and the presence of a final newline are detected and written back unchanged.
  Enter, paste and drop insert the document's own line ending. Saves are atomic (temp file, fsync, rename) and keep
  the file's mode; symlinks stay links.
- **Session restore**: windows, tabs and unsaved text come back after quitting, after a crash and after
  `kill -9`. Drafts are written 2 seconds after the last edit and at least every 5 seconds while you type on (every
  30 seconds in texts over about 500,000 characters). When they cannot be written, for example on a full disk, the
  window says so and quitting asks before anything is lost. Only the tab that was
  active is read at start-up, right after the window appears; the other tabs show their names and unsaved-changes
  dots at once and read their file or draft the first time you show them. Until then their files and drafts are left
  exactly as they were, also when you quit. A tab whose draft and file can no longer be read is never saved over
  its file: it closes and says why.
- **Large and hostile files stay responsive**: files over 2 MB or with a line over 10,000 characters open in
  Syntax view, files over 8 MB or with a line over 100,000 characters open as plain text, and files over 64 MB or
  1,000,000 lines are refused. Before you open a file with a line over 20,000 characters, LMTE says how long the
  line is and that editing it will be slow, and asks **Open anyway** or **Cancel**. A tab with such a line that
  comes back with the session asks when you first show it (at start-up when it was the active tab); Cancel shows
  the tab you came from and leaves that tab as it was, to ask again next time. Files with NUL bytes or bytes that
  cannot be written back exactly open read-only.
- Light, dark and system themes, a document font and size setting, word wrap, zoom (Ctrl+Plus / Ctrl+Minus /
  Ctrl+0), find and replace, go to line, single instance (`lmte file.md` opens a tab in the running window).
- **Only local files** are opened, from the command line, the file dialogs, drag and drop, links and session
  restore. `https:`, `sftp:` and `smb:` addresses and `file://` URIs that name another host
  (`file://server/share/notes.md`) are never read. The window says why, in a short message such as **LMTE can't
  open “file://server/share/notes.md”** / *Files on other computers aren't supported.* (command-line files are
  also reported on stderr). `lmte file://server/x.md` sends it to the running window; with nothing else to open
  and no LMTE running, it opens a window with an Untitled tab to show the message.
- **Saves never follow a planted link**: a save whose path goes through a link another user made in a shared
  folder such as /tmp is refused, and the message offers **Save As…** to choose another name or folder. (In the
  Flatpak also a link the system's administrator made there: the sandbox cannot tell the two apart.)

## Keyboard

In the text, Tab types a tab character and Ctrl+Tab switches tabs, so F6 is the key that moves focus out of
the text. These keys are also listed in the View and Edit menus:

| Keys | Action |
|---|---|
| F6 / Shift+F6 | Move focus to the next / previous region: tab strip, menu row, text, status bar |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Ctrl+Enter | Open the link at the caret, or toggle the task box on the caret's line |
| F10 | Open the menus |
| Ctrl+B, Ctrl+I, Ctrl+K | Bold, italic, link |
| Escape | Leave the Settings page or the find bar |

The File, Edit and View menus show the other shortcuts (Notepad's: Ctrl+N, Ctrl+O, Ctrl+S, Ctrl+F, Ctrl+H,
Ctrl+G, F5 and so on).

When there are more tabs than fit, arrows appear at both ends of the tab strip, and the mouse wheel scrolls it.

## Link security

Windows Notepad's Markdown links once passed any URI to the system opener (CVE-2026-20841). LMTE checks every
link itself before anything is opened:

- A link opens only on **Ctrl+click**, Ctrl+Enter with the caret on it, or "Open link" in the context menu. A plain
  click only moves the caret. Hovering shows the exact target as plain text.
- Only **http**, **https** and **mailto** links open. A destination with a scheme is parsed strictly with
  `GUri`, its scheme lowercased and its host converted to ASCII (IDNA), and that one canonical string is what is
  checked, shown and opened.
- **Where a checked link goes.** On a normal install it is handed only to the application registered for its
  scheme (`x-scheme-handler/https`, ...), with `g_app_info_launch_uris`, never to a shell. LMTE refuses to hand it
  to LMTE itself or to an application that only opens files. With no handler, LMTE says so and opens nothing.
  LMTE never uses GIO's launch-default call (`g_app_info_launch_default_for_uri`): when no application is
  registered for a scheme, that call fetches the URL and lets the server's Content-Type pick a local program.
  Inside a Flatpak sandbox, where the host's applications are not visible, the link goes to the desktop's OpenURI
  portal (`org.freedesktop.portal.OpenURI`), called directly over D-Bus so nothing can fall back to another path.
  The portal on the host also picks the scheme's handler and starts it with `g_app_info_launch_uris`; it does not
  fetch the URL (checked against xdg-desktop-portal 1.22, which calls neither GIO's launch-default nor
  `g_file_query_default_handler`).
- **Refused**: every other scheme (`javascript:`, `data:`, `file:`, `ssh:`, `smb:` ...), mixed-case and
  percent-encoded tricks, `mailto:` with attachment parameters, user names in the host
  (`https://bank.example@evil.example/`), network paths (`//host/x`), control characters, spaces, backslashes,
  bidi controls and anything over 2,083 bytes. A refused link is shown muted with a dotted underline, its tooltip
  says why, and it can only be copied.
- A **relative link** (`notes.md`, `../plan.md#tasks`) is resolved against the document's folder and
  canonicalized. It opens in a new LMTE tab only if it is a regular `.md`, `.markdown` or `.txt` file; it never
  reaches the system opener. A query (`x.md?q=1`) is refused, and so is a path into an automounter's folder such as
  `/net`, where only looking at `/net/HOST` would contact that host. `#anchor` links scroll to the matching heading.
- Images are never loaded: LMTE shows the alt text and the path.

## Building

LMTE needs Rust 1.92 or newer, GTK 4.18 or newer, GtkSourceView 5.16 or newer, Pango 1.56 and GLib 2.84 (the
versions in Debian 13), plus `pkg-config` and a C toolchain.

### Arch Linux

```sh
sudo pacman -S --needed base-devel rust gtk4 gtksourceview5
```

### Fedora (42 or newer)

```sh
sudo dnf install gcc pkgconf-pkg-config gtk4-devel gtksourceview5-devel cargo rust
```

If `rustc --version` is older than 1.92, install Rust with [rustup](https://rustup.rs) instead of the packages.

### Debian 13 and Ubuntu

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libgtksourceview-5-dev
```

Debian 13 ships rustc 1.85, which is too old: install Rust with [rustup](https://rustup.rs), or rustc from
trixie-backports. **Ubuntu 24.04 LTS is not supported**: its GTK (4.14) and GtkSourceView are below the minimum
versions. Newer Ubuntu releases with GTK 4.18 or later should work but have not been tested.

### Build

```sh
cargo build --release --locked
```

The binary is `target/release/lmte`. Run it with `cargo run --release -- file.md`, or install it as below.

## Installing

### Arch Linux package

[packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) builds LMTE from the source of the v0.1.0 release, runs the
tests that need no display and makes a package that pacman can upgrade and remove. In an empty folder with a copy
of that file from the `main` branch (the copy inside the v0.1.0 source has no checksum yet):

```sh
makepkg -si
```

`rust` and `rustup` both work as the compiler. The package is not in the AUR.

### Flatpak

[packaging/flatpak/](packaging/flatpak/) has the manifest, for any distribution with Flatpak. It uses the GNOME 51
runtime. Use the manifest from the `main` branch: the copy inside the v0.1.0 source has no commit id yet. With the
`flathub` remote set up for your user:

```sh
flatpak install --user flathub org.flatpak.Builder
cd packaging/flatpak
flatpak run org.flatpak.Builder --user --install --install-deps-from=flathub --force-clean \
    build-dir io.github.wobbblefoot.LMTE.yml
flatpak run io.github.wobbblefoot.LMTE notes.md
```

The Flatpak may read and write your files and `/tmp` (`--filesystem=host`), because relative links and reopened
tabs need the real folder of a document. It has no network permission. What differs from a normal install:

- The window buttons follow the desktop's button layout, so GNOME's default shows only Close.
- Files the sandbox cannot see at their real path, such as those in `/var/tmp`, open and save, but their relative
  links do not work and their tabs are not reopened after you log out.
- Settings, open tabs and drafts are its own, in `~/.var/app/io.github.wobbblefoot.LMTE/`. Install either the
  Flatpak or a normal build: whichever starts second hands its files to the one already running.

After a change to `Cargo.lock`, run `./cargo-sources.py ../../Cargo.lock > cargo-sources.json` in that folder;
`ci/run-local.sh` fails when the two do not match.

### From a source build

For one user, under `~/.local` (make sure `~/.local/bin` is on your `PATH`):

```sh
PREFIX="$HOME/.local"
install -Dm755 target/release/lmte "$PREFIX/bin/lmte"
install -Dm644 data/io.github.wobbblefoot.LMTE.desktop \
    "$PREFIX/share/applications/io.github.wobbblefoot.LMTE.desktop"
install -Dm644 data/io.github.wobbblefoot.LMTE.metainfo.xml \
    "$PREFIX/share/metainfo/io.github.wobbblefoot.LMTE.metainfo.xml"
install -Dm644 data/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg \
    "$PREFIX/share/icons/hicolor/scalable/apps/io.github.wobbblefoot.LMTE.svg"
install -Dm644 data/icons/hicolor/symbolic/apps/io.github.wobbblefoot.LMTE-symbolic.svg \
    "$PREFIX/share/icons/hicolor/symbolic/apps/io.github.wobbblefoot.LMTE-symbolic.svg"
install -Dm644 -t "$PREFIX/share/lmte/fonts" data/fonts/*
update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
gtk-update-icon-cache -qtf "$PREFIX/share/icons/hicolor" 2>/dev/null || true
```

For a system-wide install use `PREFIX=/usr/local` with `sudo`. The layout is the standard one a package uses:

| File | Installed as |
|---|---|
| `target/release/lmte` | `<prefix>/bin/lmte` |
| `data/io.github.wobbblefoot.LMTE.desktop` | `<prefix>/share/applications/` (registered for `text/markdown` and `text/plain`) |
| `data/io.github.wobbblefoot.LMTE.metainfo.xml` | `<prefix>/share/metainfo/` |
| `data/icons/hicolor/...` | `<prefix>/share/icons/hicolor/scalable/apps/` and `.../symbolic/apps/` |
| `data/fonts/*` (Selawik and JetBrains Mono, with their OFL licence files) | `<prefix>/share/lmte/fonts/` |

Settings are stored in `~/.config/lmte/settings.ini`; open tabs and unsaved drafts in `~/.local/state/lmte/`
(folder mode 0700, files 0600). [data/INSTALL.md](data/INSTALL.md) also has the uninstall steps.

## Known limitations

- **Screen readers read the raw Markdown** in Formatted view, markers included.
- **Extended attributes are not kept** when a file is saved (the atomic save writes a new file with the old mode).
  Where a new file would lose the owner, the group or the access control list (ACL), or break a hard link, and in a
  read-only folder, LMTE asks to save in place instead. That is not atomic, but a failed write, such as on a full
  disk, puts the old contents back.
- **The document font is not bundled.** Selawik (window chrome) and JetBrains Mono (code) ship with LMTE; document
  text uses Noto Sans when it is installed, otherwise your system's default sans-serif.
- No file watching: if another program changes an open file, the last save wins.
- `kill -TERM`, `SIGHUP` and a compositor that exits (a Hyprland logout) end LMTE at once (no signal handler yet).
  Unsaved text is still recovered from the drafts: what you typed in the last 5 seconds can be missing, or in the
  last 30 seconds in texts over about 500,000 characters. A system shutdown (logind) and a logout that the desktop
  portal announces save everything first; both are tested against stand-ins, not in a real session.
- **Save As** adds `.md` to a name without an extension, also when "Text (*.txt)" is chosen (GTK does not tell LMTE
  which type was picked). Type `.txt` to save as text.
- `lmte file.md` hands the file to the running window and returns at once, so LMTE cannot be used as a blocking
  editor (for example for `git commit`).
- Math and footnotes are shown as plain text; raw HTML is always shown literally.
- Long lines are slow, because GTK lays out and redraws a whole line on every keystroke in it: from about 20,000
  characters a keystroke takes longer than one frame to paint, a 1 MB line takes 0.6-0.8 s per keystroke, and a
  5 MB file on one line takes about 8 s to appear and about 3.5 s per keystroke. LMTE asks before opening any file
  with a line over 20,000 characters.
- Start-up time and memory are dominated by GTK's renderer. On the development machine (ThinkPad T480, release
  build, GTK 4.24.2, quiet CPU, 2026-12-18) the first frame comes about 138 ms after start with GTK's default
  renderer (Vulkan; 137-139 ms over 10 launches) and 111 ms with `GSK_RENDERER=cairo lmte`; the first launch after
  the Vulkan shader cache was emptied took about 1 s. A restored session shows its window as fast (ten tabs, among
  them a 1 MB file and a 5 MB line: 126 ms), and the active tab's text follows right after. Ten seconds after
  start LMTE uses 79 MB (VmRSS) with a 100 KB file, 61 MB with an empty window and 82 MB with that session, with
  Vulkan; with Cairo 74, 55 and 75 MB. Most of it is GTK, Mesa and font pages shared with other programs. Before
  GTK starts, LMTE tells the Vulkan loader to skip the drivers of GPU vendors the machine does not have
  (`VK_LOADER_DRIVERS_DISABLE`, only when you set no Vulkan loader variable yourself; programs LMTE starts get your
  environment back), which saves about 24 MB and 20 ms on the T480. LMTE leaves the renderer to GTK: Cairo starts
  faster and uses less memory but drops frames while scrolling at 1.5x display scaling.
- Typing in a 1 MB file paints within one frame (p95 14 ms on the T480; in a paragraph about 2 ms), and the
  formatting follows within about 90 ms (p95), also while you type without stopping; in a table, columns
  re-align 300 ms after you stop typing in them. Replace All of thousands of matches in a 1 MB file does LMTE's
  part in slices under 8 ms, but GTK pauses the window for about 20-30 ms after it while it lays out the changed
  lines, and for about 85 ms after its undo. The undo is one step that holds the window until all its edits are
  made.
- Code blocks over 4,096 characters are highlighted in short steps, so typing in them does not pause the window for
  the whole block. After opening a large block, or after an edit that changes the rest of it (such as an opening
  `"""`), its colours fill in over a moment, and the first block in a language can pause the window for about 50 ms
  (measured on a loaded machine). Blocks over 256K characters are shown without colours.
- Large tables pause the window while their columns are re-aligned, 300 ms after you stop typing in them: about 0.2 s
  for 200 rows of 10 columns and 1-2 s for 1,900 rows (measured on a loaded machine).

## Development

```sh
ci/headless-run.sh     # before calling work done: ci/run-local.sh (fmt, clippy, all tests, data files) in a
                       # private headless display
```

| To | Run |
| --- | --- |
| see whether a change compiles | `cargo check --workspace --all-targets` |
| run one test | `cargo test -p lmte-model --lib NAME` (name the crate) |
| run the `lmte-view` tests | `ci/headless-run.sh ci/test-view.sh [NAME]` (several at a time; `cargo test` runs them one by one) |
| try the app | `cargo run -- file.md` |
| start in a new git worktree | `ci/seed-target.sh`, then build as usual |
| time the builds | `ci/build-bench.py OUTDIR [CASE...]` |

To keep builds fast:

- Give each worktree its own `target/`. Never point two worktrees at one `CARGO_TARGET_DIR` and never copy a whole
  `target/`: cargo goes by file times and can run the other worktree's code. `ci/seed-target.sh` copies only the
  dependencies (`ci/seed-target-test.sh` checks this).
- Use the same `RUSTFLAGS` and features everywhere; a different set compiles every dependency again. In an editor, let
  rust-analyzer use its own folder (`"rust-analyzer.cargo.targetDir": true`).
- When several builds run at once, `CARGO_BUILD_JOBS=4` keeps the machine usable.
- Build with `--release` only to measure or to ship.
- Dev builds keep file and line numbers but no variables for a debugger: `CARGO_PROFILE_DEV_DEBUG=full` adds them for
  LMTE's crates.

The GTK tests (`lmte-view`, parts of `lmte`) need a display; they never show a window. The workspace is split into
small crates: `lmte-model` (spans and the applied-tag model), `lmte-md` (Markdown to spans), `lmte-links` (link
checks), `lmte-file` (load and save), `lmte-edit` (formatting controls), `lmte-session` (settings, session,
drafts), `lmte-view` (the text view widget) and `lmte` (the application). See [PLAN.md](PLAN.md),
[DESIGN.md](DESIGN.md) and [DECISIONS.md](DECISIONS.md).

CI: `.github/workflows/ci.yml` runs `ci/run-local.sh` on every push and pull request, in a `debian:trixie`
container (the GTK 4.18 floor, with Rust 1.92 from rustup) and in `archlinux:latest`, under Xvfb with the Cairo
renderer.

`LMTE_TEST_INSTANCE=1 lmte` starts a separate instance (its own application id and its own `lmte-test` settings
and state folders) that never talks to a running LMTE.

Debug builds also have a scripted self-test: `LMTE_SELFTEST=script.txt` runs commands such as `open`, `type`,
`key <Control>b`, `click-task`, `click-link`, `toggle-view`, `theme dark` and `mark <label>` through the same code
paths as the UI (the list is in `crates/lmte/src/selftest.rs`). Release builds do not contain it.
`spikes/fixtures/` has the agent-style documents used for these checks (`make-large.py` writes the 1 MB one) and
`selftest-tour.txt`, a tour of every construct. On Hyprland, `ci/hyprland-selftest.sh spikes/fixtures/selftest-tour.txt
/tmp/lmte-tour` runs it on a temporary headless output, without focusing the test window, with a private home folder
and a dummy URL opener, and saves a screenshot for every `mark`. Adding and removing an output can still move the
mouse pointer, so run it when you are not using the mouse. `ci/headless-selftest.sh SCRIPT OUTDIR [FILE...]` runs
the same scripts in a private headless compositor (`mutter --headless`, on a private session bus) that touches
no running desktop; use the script's `png` command for pictures there (rendered at the monitor's scale).
`NO_OPENER=1` runs it with no application registered for http, https or mailto; `SCALE=1.25` (or 1.5, 2) sets the
virtual monitor's scale; `RENDERER=cairo` sets `GSK_RENDERER`; `KEEP_ENV=1` keeps the last run's session (to test
restore); `FAKE_PORTAL=1 LMTE_ENV=LMTE_TEST_PORTAL=1` sends links to a stand-in OpenURI portal, as inside Flatpak;
`FAKE_SESSION=1` adds a stand-in logind and logout (`logout.txt`).
`ci/selftest/` has scripts for these (the status bar (`status-bar.txt`), the long-line question, session restore,
lazily restored tabs (`lazy-restore-1.txt` to `-4.txt`), a restored tab that cannot be read and Save all
(`unreadable-restore-1.txt` and `-2.txt`), a restored caret that stays in view, find and replace, keyboard focus,
drafts that cannot be written, typing and undo during a save, logout, the Flatpak theme, refused files, portal, menus, renderer pictures, and
`screenshots.txt`, which makes `docs/screenshots/`). The script exits 0 only when every step passed, 1 when one
failed and 2 when LMTE could not run at all.
`ci/render-compare.sh OUTDIR` renders the same documents with each renderer at 1, 1.25, 1.5 and 2x and reports
where the pictures differ.

`ci/headless-run.sh [COMMAND...]` runs a command, `ci/run-local.sh` by default, with a private headless mutter as
its only display on a private session bus, so the GTK tests never connect to your desktop.

### Benchmarks

`ci/bench.sh OUTDIR [startup] [rss] [typing] [typing-code] [open] [scroll] [replace] [show] [restore] [session]`
measures a release build in the same private headless mutter, waiting before every launch until the CPU has been at
least 85 % idle for 2 s (`IDLE_MIN`, `IDLE_SECS`). It prints min / median / p95 / max and keeps the raw logs in
`OUTDIR/raw/`:

- `startup`: 10 launches per renderer (`RUNS`) after one warm-up, exec to first painted frame
  (`LMTE_TRACE_STARTUP=1`) and the start-up phases;
- `rss`: VmRSS, Pss and anonymous memory 10 s after start with a 100 KB file and with an empty window;
- `typing`: `LMTE_BENCH_TYPING` on the 1 MB fixture (keystroke to painted frame, LMTE's longest main-thread slice,
  time until formatted, frames (`paints=`) and frames that drew (`painted=`)); before each place it waits until GTK
  has laid out every line and the scrollbars have faded out; keystrokes come at 30 per second, each moved by a
  seeded 0-16.7 ms so they meet the frame clock at every phase (`LMTE_BENCH_JITTER=0` for a fixed rate);
  `TYPING_DOC` and `TYPING_OFFSETS` choose another document and character offsets;
- `typing-code`: typing in the middle of one 190 KB code block; `replace`: Replace All in the 1 MB file and its undo;
  `show`: showing the 1 MB tab of a restored session for the first time;
- `open`: `LMTE_BENCH_OPEN` on generated 1 MB, 2 MB, 10 MB and 5 MB-on-one-line files (first paint, longest stall,
  2 s of scrolling with dropped frames, typing);
- `scroll`: the 1 MB file only; `restore`: a restored session with the caret at the end of the 1 MB file (first
  frame, the scroll to the caret, and when every line is laid out with the caret in view);
- `session`: a restored session of ten tabs (a 100 KB file active, the 1 MB fixture, an Untitled draft, the
  5 MB-on-one-line file and six small documents): first frame and VmRSS 10 s after start.

`RENDERERS="vulkan cairo"` (default; `default` leaves `GSK_RENDERER` unset), `LMTE_BIN`, `SIZE` and `SCALE` choose what
is measured. `LMTE_BIN_B` pairs a second binary with it in `startup`, `session`, `typing`, `typing-code`, `replace` and
`show`: after each gate both are launched, in alternating order, so they meet the same load on a shared machine
(`LMTE_ENV_A` and `LMTE_ENV_B` add variables to either, for example `VK_LOADER_DRIVERS_SELECT=*` to leave the Vulkan
loader as it is).

## Licence

LMTE is free software under the GNU General Public License, version 3 or later (GPL-3.0-or-later); see
[LICENSE](LICENSE). Third-party components and their licences are listed in
[THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES). The bundled fonts in `data/fonts/` are under the SIL Open Font License 1.1,
so a build installed with them is `GPL-3.0-or-later AND OFL-1.1`.

LMTE is an independent project. It is not affiliated with Microsoft and uses no Microsoft name, icon or artwork. The
one exception is the window font: Selawik, Microsoft's open-source font under the SIL Open Font License, shipped
unmodified with its copyright notice.
