#!/bin/bash
# Release benchmarks of LMTE in a private headless mutter (see
# ci/headless-lib.sh): nothing appears on screen and the desktop is not
# touched. Every launch waits until the CPU is quiet first.
#
#   ci/bench.sh OUTDIR [SECTION...]
#
# Sections (default: startup rss typing open):
#   startup  LMTE_TRACE_STARTUP=1, RUNS launches per renderer after one
#            discarded warm-up launch (it fills the private Mesa shader
#            cache): exec to first painted frame, main() to first frame.
#   rss      RSS_RUNS launches per renderer with a 100 KB file and one with
#            an empty window: VmRSS, Pss and anonymous memory 10 s after
#            exec, and how much of the JetBrainsMono Nerd Font is mapped.
#   typing   LMTE_BENCH_TYPING on spikes/fixtures/large-1mb.md, once per
#            renderer (300 keys at 30/s at four places, then 20 single keys).
#   open     LMTE_BENCH_OPEN on 1 MB, 2 MB, 10 MB and 5 MB-on-one-line
#            files generated into OUTDIR, for each renderer: first paint,
#            settled, longest stall, jumps, 2 s of scrolling, 30 keys.
#   scroll   LMTE_BENCH_OPEN on the 1 MB file only, for each renderer.
#   typing-code  LMTE_BENCH_TYPING at the middle of one 190 KB Rust code
#            block (doc-code-190k.md, generated into OUTDIR).
#   replace  LMTE_BENCH_REPLACE on the 1 MB file: Replace All and its undo.
#   show     RUNS launches per renderer that restore the ten-tab session
#            below and show its 1 MB tab (LMTE_BENCH_SHOW).
#   session  RUNS launches per renderer that restore a session of ten tabs:
#            doc-100k.md (active), the 1 MB fixture, an Untitled draft, the
#            5 MB-on-one-line file and six small documents. main() to first
#            frame, and VmRSS 10 s after exec.
#   restore  RUNS launches per renderer that restore a session with the 1 MB
#            file and the caret at its end: first frame, when the view first
#            scrolled to the caret (`lmte-trace: caret-scroll`; builds before
#            2026-12-17 do not print it), and when GTK had laid out every line
#            with the caret in view (`caret-shown`; from 2026-12-18). That
#            every painted frame in between shows the caret is checked by
#            ci/selftest/restore-caret.txt in a debug build.
#
# Results: OUTDIR/results.txt (min / median / p95 / max per measure), raw
# logs in OUTDIR/raw/.
#
# Environment:
#   LMTE_BIN    the binary (default target/release/lmte)
#   RENDERERS   GSK_RENDERER values to compare (default "vulkan cairo";
#               "default" leaves the variable unset)
#   RUNS        startup launches per renderer (10); RSS_RUNS (3)
#   LMTE_BIN_B  a second binary (it may be the same file): `startup` and
#               `session` (and `typing`, `typing-code`, `replace` and `show`,
#               RUNS pairs) then launch the two one after the other after
#               each gate, alternating which goes first, so both meet the
#               same load. LMTE_ENV_A / LMTE_ENV_B add VAR=VALUE words for
#               each. Raw logs and results are kept per binary (`-a`, `-b`).
#   WARMUP=0    no discarded warm-up launch in `startup` and `rss` (with
#               KEEP_ENV=1 and the same OUTDIR the shader cache is warm
#               already); RSS_EMPTY=0 skips the empty-window memory sample.
#               Repeated runs into the same OUTDIR keep their raw logs as
#               raw/*-<time>.txt as well
#   IDLE_MIN    % of CPU idle required over IDLE_SECS before each launch
#               (85 over 2 s); IDLE_WAIT gives up waiting after that many
#               seconds (900) and runs anyway, marked "busy"
#   RUN_IDLE    a typing/open/scroll run during which the CPU was less than
#               this % idle (60; LMTE itself uses about 12 %) is repeated, up
#               to RETRIES (3) more times
#   TYPING_DOC, TYPING_OFFSETS  the document `typing` uses and the character
#               offsets it types at (LMTE_BENCH_OFFSETS; default: a paragraph
#               at the top and in the middle, a table cell, a code line)
#   SIZE, SCALE logical monitor size and scale (1280x860, 1)
#   TIMEOUT     seconds per benchmark launch (300)
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/ci/headless-lib.sh"

if [ "${1:-}" = --inside ]; then
    INSIDE=1
    shift
fi
OUT=$1
shift
SECTIONS=${*:-startup rss typing open}
BIN=${LMTE_BIN:-$ROOT/target/release/lmte}
RENDERERS=${RENDERERS:-vulkan cairo}
RUNS=${RUNS:-10}
RSS_RUNS=${RSS_RUNS:-3}
IDLE_MIN=${IDLE_MIN:-85}
IDLE_SECS=${IDLE_SECS:-2}
IDLE_WAIT=${IDLE_WAIT:-900}
TIMEOUT=${TIMEOUT:-300}
RUN_IDLE=${RUN_IDLE:-60}
RETRIES=${RETRIES:-3}
WARMUP=${WARMUP:-1}
RSS_EMPTY=${RSS_EMPTY:-1}
FIRST_RUN=$([ "$WARMUP" = 0 ] && echo 1 || echo 0)
FIXTURE=$ROOT/spikes/fixtures/large-1mb.md

if [ -z "${INSIDE:-}" ]; then
    hl_need || exit 2
    hl_mode >/dev/null || { echo "SIZE times SCALE must be whole pixels" >&2; exit 2; }
    [ -x "$BIN" ] || { echo "no lmte binary at $BIN (cargo build --release)" >&2; exit 2; }
    mkdir -p "$OUT"
    OUT=$(cd "$OUT" && pwd)
    hl_env "$OUT" || exit 2
    hl_bus_conf "$OUT" || exit 2
    trap hl_bus_cleanup EXIT
    mkdir -p "$OUT/raw" "$OUT/docs"
    # Generated documents.
    python3 -I - "$FIXTURE" "$OUT/docs" <<'EOF'
import pathlib, sys
src = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
out = pathlib.Path(sys.argv[2])
cut = src.rfind("\n", 0, 100 * 1024) + 1
(out / "doc-100k.md").write_text(src[:cut], encoding="utf-8")
(out / "doc-2mb.md").write_text(src * 2, encoding="utf-8")
(out / "doc-10mb.md").write_text(src * 10, encoding="utf-8")
words = "the quick brown fox jumps over the lazy dog "
n = 5 * 1024 * 1024
(out / "doc-5mb-line.md").write_text((words * (n // len(words) + 1))[:n] + "\n", encoding="utf-8")
small = (pathlib.Path(sys.argv[1]).parent / "agent-plan.md").read_text(encoding="utf-8")
for i in range(1, 7):
    (out / f"doc-small-{i}.md").write_text(f"# Small {i}\n\n" + small, encoding="utf-8")
kinds = ["u8", "u16", "u32", "u64", "usize", "i64"]
code, n, i = ["```rust\n"], 0, 0
while n < 190 * 1024:
    k = kinds[i % len(kinds)]
    line = [
        f"/// Adds {i} to every item of a slice.\n",
        f"pub fn step_{i}(items: &mut [{k}]) -> Option<{k}> {{\n",
        f"    let mut sum = 0; // round {i}\n",
        f"    for x in items.iter_mut() {{ *x += {i % 200}; sum += *x; }}\n",
        f"    if sum > {i * 7} {{ return Some(sum); }}\n",
        f"    println!(\"step {{}} of {i}\", sum);\n",
        "    None\n",
        "}\n",
    ][i % 8]
    code.append(line)
    n += len(line)
    i += 1
code.append("```\n")
(out / "doc-code-190k.md").write_text("".join(code), encoding="utf-8")
# A line end in the middle of the block, in characters.
(out / "doc-code-190k.offset").write_text(str(len("".join(code[: len(code) // 2])) - 1))
drafts = out / "drafts"
drafts.mkdir(exist_ok=True)
(drafts / "bench-draft.md").write_text(src[:src.rfind("\n", 0, 20 * 1024) + 1], encoding="utf-8")
EOF
    {
        echo "# ci/bench.sh $(date -Is)"
        echo "# binary $BIN ($(sha256sum "$BIN" | cut -c1-12))${LMTE_BIN_B:+; binary b $LMTE_BIN_B ($(sha256sum "$LMTE_BIN_B" | cut -c1-12))}"
        echo "# monitor ${SIZE:-1280x860} logical at scale ${SCALE:-1} ($(hl_mode)); renderers: $RENDERERS"
        echo "# $(uname -r); $(grep -m1 'model name' /proc/cpuinfo | sed 's/.*: //'); governor $(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null || echo ?)"
        echo "# gate: >= $IDLE_MIN % idle over $IDLE_SECS s before each launch; runs below $RUN_IDLE % idle repeated"
    } > "$OUT/results.txt"
    SIZE=${SIZE:-1280x860} SCALE=${SCALE:-1} RENDERERS=$RENDERERS RUNS=$RUNS \
        RSS_RUNS=$RSS_RUNS IDLE_MIN=$IDLE_MIN IDLE_SECS=$IDLE_SECS IDLE_WAIT=$IDLE_WAIT \
        TIMEOUT=$TIMEOUT RUN_IDLE=$RUN_IDLE RETRIES=$RETRIES LMTE_BIN=$BIN \
        WARMUP=$WARMUP RSS_EMPTY=$RSS_EMPTY LMTE_BIN_B=${LMTE_BIN_B:-} \
        TYPING_DOC=${TYPING_DOC:-} TYPING_OFFSETS=${TYPING_OFFSETS:-} \
        LMTE_ENV_A=${LMTE_ENV_A:-} LMTE_ENV_B=${LMTE_ENV_B:-} \
        dbus-run-session --config-file="$OUT/bus.conf" -- "$0" --inside "$OUT" $SECTIONS
    cat "$OUT/results.txt"
    exit 0
fi

# ---- Inside the private session bus ------------------------------------------

NAME=lmte-bench-$$
hl_mutter_start "$OUT" "$NAME" || exit 2
trap 'stop_lmte; hl_mutter_stop' EXIT
. "$OUT/env/env.sh"
export WAYLAND_DISPLAY=$NAME GDK_BACKEND=wayland LMTE_TEST_INSTANCE=1
R=$OUT/results.txt
PID=

say() { echo "$*" | tee -a "$R"; }

# CPU idle % over IDLE_SECS, from /proc/stat.
idle_pct() {
    local a b c d e f g h t1 i1 t2 i2
    read -r _ a b c d e f g h _ < /proc/stat; t1=$((a+b+c+d+e+f+g+h)); i1=$((d+e))
    sleep "$IDLE_SECS"
    read -r _ a b c d e f g h _ < /proc/stat; t2=$((a+b+c+d+e+f+g+h)); i2=$((d+e))
    echo $(( 100 * (i2 - i1) / (t2 - t1) ))
}

# Waits for a quiet CPU; prints "idle=N%" (or "busy=N%" after IDLE_WAIT).
quiet() {
    local start s
    start=$(date +%s)
    while :; do
        s=$(idle_pct)
        [ "$s" -ge "$IDLE_MIN" ] && { echo "idle=$s%"; return 0; }
        [ $(( $(date +%s) - start )) -ge "$IDLE_WAIT" ] && { echo "busy=$s%"; return 1; }
    done
}

# min / median / p95 / max (nearest rank) of the numbers on stdin.
stats() {
    sort -g | awk '{ v[NR] = $1 } END {
        if (NR == 0) { print "n=0"; exit }
        m = int((NR + 1) / 2); p = int(0.95 * NR + 0.999999); if (p < 1) p = 1
        printf "min %s  median %s  p95 %s  max %s  (n=%d)\n", v[1], v[m], v[p], v[NR], NR }'
}

stop_lmte() {
    [ -n "$PID" ] || return 0
    if kill -0 "$PID" 2>/dev/null; then
        kill -TERM "$PID" 2>/dev/null
        for _ in $(seq 50); do kill -0 "$PID" 2>/dev/null || break; sleep 0.1; done
        kill -KILL "$PID" 2>/dev/null
    fi
    wait "$PID" 2>/dev/null
    PID=
}

# start RENDERER LOG [VAR=VALUE...] [-- ARGS...]: a fresh lmte-test state,
# then lmte in the background (PID); T0 is the wall-clock time just before.
start() {
    local renderer=$1 log=$2
    shift 2
    local vars=()
    while [ $# -gt 0 ] && [ "$1" != -- ]; do vars+=("$1"); shift; done
    [ "${1:-}" = -- ] && shift
    rm -rf "$XDG_STATE_HOME/lmte-test" "$XDG_CONFIG_HOME/lmte-test"
    if [ -n "${SESSION_INI:-}" ]; then
        mkdir -p "$XDG_STATE_HOME" && mkdir -m 700 "$XDG_STATE_HOME/lmte-test"
        printf '%s' "$SESSION_INI" > "$XDG_STATE_HOME/lmte-test/session.ini"
        chmod 600 "$XDG_STATE_HOME/lmte-test/session.ini"
        # Drafts the session lists (SESSION_DRAFTS: a folder of <id>.md).
        if [ -n "${SESSION_DRAFTS:-}" ]; then
            mkdir -m 700 "$XDG_STATE_HOME/lmte-test/drafts"
            cp "$SESSION_DRAFTS"/*.md "$XDG_STATE_HOME/lmte-test/drafts/"
            chmod 600 "$XDG_STATE_HOME/lmte-test/drafts/"*.md
        fi
    fi
    [ "$renderer" = default ] || vars+=("GSK_RENDERER=$renderer")
    local extra=()
    [ -n "${CUR_ENV:-}" ] && read -ra extra <<< "$CUR_ENV"
    T0=$(date +%s.%N)
    env ${vars[@]+"${vars[@]}"} ${extra[@]+"${extra[@]}"} "${CUR_BIN:-$LMTE_BIN}" "$@" > "$log" 2>&1 &
    PID=$!
}

# Waits until LOG has a line matching PATTERN or lmte exits (SECS at most).
wait_for() {
    local log=$1 pattern=$2 secs=$3 start
    start=$(date +%s)
    while ! grep -q "$pattern" "$log" 2>/dev/null; do
        kill -0 "$PID" 2>/dev/null || return 1
        [ $(( $(date +%s) - start )) -ge "$secs" ] && return 1
        sleep 0.05
    done
}

field() { sed -n "s/.*[ ]$1=\([^ ]*\).*/\1/p" <<<"$2" | head -1; }

# Paired runs (LMTE_BIN_B): the arms in the order run N launches them, and
# what an arm sets (CUR_BIN, CUR_ENV, SFX for file names).
ARMS=${LMTE_BIN_B:+a b}
arm_order() {
    if [ -z "$ARMS" ]; then echo one
    elif [ $(( $1 % 2 )) = 0 ]; then echo a b
    else echo b a
    fi
}
arm_set() {
    case $1 in
        a) CUR_BIN=$LMTE_BIN CUR_ENV=${LMTE_ENV_A:-} SFX=-a ;;
        b) CUR_BIN=$LMTE_BIN_B CUR_ENV=${LMTE_ENV_B:-} SFX=-b ;;
        *) CUR_BIN=$LMTE_BIN CUR_ENV= SFX= ;;
    esac
}

section_startup() {
    local r run line e2f m2f gate log arm f
    for r in $RENDERERS; do
        say ""
        say "## startup renderer=$r ($RUNS launches after one warm-up${ARMS:+, binaries a and b paired})"
        for arm in ${ARMS:-one}; do arm_set "$arm"; : > "$OUT/raw/startup-$r$SFX.txt"; done
        for run in $(seq "$FIRST_RUN" "$RUNS"); do
            gate=$(quiet)
            for arm in $(arm_order "$run"); do
                arm_set "$arm"
                log=$OUT/raw/startup-$r$SFX-$run.log
                start "$r" "$log" LMTE_TRACE_STARTUP=1
                if ! wait_for "$log" 'lmte-trace: startup' 30; then
                    say "run $run$SFX: no start-up line (see $log)"
                    stop_lmte
                    continue
                fi
                line=$(grep -m1 'lmte-trace: startup' "$log")
                stop_lmte
                e2f=$(awk -v a="$T0" -v b="$(field frame_unix "$line")" 'BEGIN { printf "%.1f", (b - a) * 1000 }')
                m2f=$(field main_to_frame_ms "$line")
                [ "$run" = 0 ] && { say "warm-up$SFX: exec_to_frame_ms=$e2f renderer=$(field renderer "$line") [$gate]"; continue; }
                echo "run=$run [$gate] exec_to_frame_ms=$e2f main_to_frame_ms=$m2f renderer=$(field renderer "$line") vk_disable=$(field vk_disable "$line") phases=$(field phases "$line")" >> "$OUT/raw/startup-$r$SFX.txt"
            done
        done
        for arm in ${ARMS:-one}; do
            arm_set "$arm"
            f=$OUT/raw/startup-$r$SFX.txt
            [ -n "$SFX" ] && say "binary ${SFX#-}: $CUR_BIN ${CUR_ENV:+($CUR_ENV)}"
            say "exec to first frame, ms:  $(sed -n 's/.*exec_to_frame_ms=\([0-9.]*\).*/\1/p' "$f" | stats)"
            say "main() to first frame, ms: $(sed -n 's/.*main_to_frame_ms=\([0-9.]*\).*/\1/p' "$f" | stats)"
            say "renderer: $(sed -n 's/.*renderer=\([^ ]*\).*/\1/p' "$f" | sort | uniq -c | tr -s ' ' | tr '\n' ' ')"
            say "gates: $(grep -o '\[[a-z]*=[0-9]*%\]' "$f" | tr '\n' ' ')"
            # Median time of each start-up phase (ms after main()).
            say "phases (median ms after main()): $(sed -n 's/.*phases=\([^ ]*\).*/\1/p' "$f" |
                tr ',' '\n' | sed 's/:\([0-9.]*\)$/ \1/' |
                awk '{ if (!($1 in seen)) { order[++n] = $1; seen[$1] = 1 } v[$1] = v[$1] " " $2 }
                END { for (i = 1; i <= n; i++) print order[i], v[order[i]] }' |
                while read -r name vals; do
                    printf '%s:%s ' "$name" "$(tr ' ' '\n' <<<"$vals" | grep . | sort -g | awk '{ a[NR] = $1 } END { print a[int((NR + 1) / 2)] }')"
                done)"
        done
    done
    arm_set one
}

# One memory sample 10 s after exec: VmRSS, Pss, anonymous, Nerd Font
# resident/mapped (kB).
rss_sample() {
    local r=$1 tag=$2 log=$3
    shift 3
    local gate rss pss anon nerd
    gate=$(quiet)
    start "$r" "$log" -- "$@"
    sleep "$(awk -v a="$T0" -v n="$(date +%s.%N)" 'BEGIN { d = 10 - (n - a); if (d < 0) d = 0; printf "%.2f", d }')"
    if ! kill -0 "$PID" 2>/dev/null; then
        say "$tag: lmte exited (see $log)"
        PID=
        return
    fi
    rss=$(awk '/^VmRSS/ { print $2 }' "/proc/$PID/status")
    pss=$(awk '/^Pss:/ { print $2 }' "/proc/$PID/smaps_rollup")
    anon=$(awk '/^Anonymous:/ { print $2 }' "/proc/$PID/smaps_rollup")
    # Resident / mapped kB of the JetBrainsMono Nerd Font files.
    nerd=$(awk '/^[0-9a-f]+-[0-9a-f]+ / { f = ($6 ~ /NerdFont/) }
        f && /^Rss:/ { r += $2 } f && /^Size:/ { m += $2 } END { printf "%d/%d", r, m }' "/proc/$PID/smaps")
    cp "/proc/$PID/smaps" "$log.smaps" 2>/dev/null
    stop_lmte
    echo "$tag [$gate] vmrss_kb=$rss pss_kb=$pss anon_kb=$anon nerd_font_kb=$nerd" | tee -a "$OUT/raw/rss-$r.txt" >> "$R"
}

section_rss() {
    local r run
    for r in $RENDERERS; do
        say ""
        say "## idle memory renderer=$r (10 s after exec)"
        : > "$OUT/raw/rss-$r.txt"
        # The first launch fills the shader cache; not counted.
        if [ "$WARMUP" != 0 ]; then
            start "$r" "$OUT/raw/rss-$r-warm.log"; sleep 3; stop_lmte
        fi
        for run in $(seq 1 "$RSS_RUNS"); do
            rss_sample "$r" "100k-$run" "$OUT/raw/rss-$r-100k-$run.log" "$OUT/docs/doc-100k.md"
        done
        [ "$RSS_EMPTY" = 0 ] || rss_sample "$r" "empty" "$OUT/raw/rss-$r-empty.log"
        say "100 KB file, VmRSS MB: $(grep '^100k' "$OUT/raw/rss-$r.txt" | sed -n 's/.*vmrss_kb=\([0-9]*\).*/\1/p' | awk '{ printf "%.1f\n", $1 / 1024 }' | stats)"
        say "100 KB file, Pss MB:   $(grep '^100k' "$OUT/raw/rss-$r.txt" | sed -n 's/.*pss_kb=\([0-9]*\).*/\1/p' | awk '{ printf "%.1f\n", $1 / 1024 }' | stats)"
        say "100 KB file, anonymous MB: $(grep '^100k' "$OUT/raw/rss-$r.txt" | sed -n 's/.*anon_kb=\([0-9]*\).*/\1/p' | awk '{ printf "%.1f\n", $1 / 1024 }' | stats)"
    done
}

# One LMTE_BENCH_* run; its LMTE-BENCH lines go to the results. Other
# programs can load the CPU after the gate let a run start, so a run during
# which the CPU (LMTE included, about one of 8 threads) was less than
# RUN_IDLE % idle is repeated, up to RETRIES times; the last one counts.
bench_run() {
    local r=$1 tag=$2
    shift 2
    local log=$OUT/raw/$tag-$r${SFX:-}${RUN_TAG:-}.log gate i1 t1 i2 t2 a b c d e f g h during try=0
    while :; do
        try=$((try + 1))
        gate=$(quiet)
        read -r _ a b c d e f g h _ < /proc/stat; t1=$((a+b+c+d+e+f+g+h)); i1=$((d+e))
        start "$r" "$log" "$@"
        if ! wait_for "$log" 'LMTE-BENCH done' "$TIMEOUT"; then
            kill -0 "$PID" 2>/dev/null && say "timeout after $TIMEOUT s"
        fi
        stop_lmte
        read -r _ a b c d e f g h _ < /proc/stat; t2=$((a+b+c+d+e+f+g+h)); i2=$((d+e))
        during=$(( 100 * (i2 - i1) / (t2 - t1) ))
        if [ "$during" -ge "$RUN_IDLE" ] || [ "$try" -gt "$RETRIES" ]; then
            break
        fi
        say "[busy: $during% idle during the run; run $try discarded]"
        cp "$log" "$log.busy-$try"
    done
    say "[$gate before; $during% idle during the run, LMTE included; run $try]"
    grep 'LMTE-BENCH' "$log" | grep -v 'LMTE-BENCH done' | sed 's/^LMTE-BENCH //' >> "$R"
    grep 'LMTE-BENCH' "$log" | grep -v 'LMTE-BENCH done' | sed 's/^LMTE-BENCH //'
}

# paired RENDERER TAG VAR=VALUE...: one bench_run, or with LMTE_BIN_B RUNS
# of each binary, one after the other, alternating which goes first.
paired() {
    local r=$1 tag=$2 run arm
    shift 2
    [ -n "$ARMS" ] || { bench_run "$r" "$tag" "$@" > /dev/null; return; }
    for run in $(seq 1 "$RUNS"); do
        for arm in $(arm_order "$run"); do
            arm_set "$arm"
            RUN_TAG=-$run
            say "binary $arm, run $run: $CUR_BIN ${CUR_ENV:+($CUR_ENV)} load $(cut -d' ' -f1 /proc/loadavg)"
            bench_run "$r" "$tag" "$@" > /dev/null
        done
    done
    RUN_TAG=
    arm_set one
}

section_typing() {
    local r doc=${TYPING_DOC:-$FIXTURE} vars=()
    [ -n "${TYPING_OFFSETS:-}" ] && vars=("LMTE_BENCH_OFFSETS=$TYPING_OFFSETS")
    for r in $RENDERERS; do
        say ""
        say "## typing renderer=$r ($(basename "$doc"))"
        paired "$r" typing LMTE_BENCH_TYPING="$doc" LMTE_BENCH_KEYS="${LMTE_BENCH_KEYS:-300}" \
            LMTE_BENCH_SETTLE_KEYS=20 ${vars[@]+"${vars[@]}"}
    done
}

section_typing_code() {
    local r
    for r in $RENDERERS; do
        say ""
        say "## typing-code renderer=$r (doc-code-190k.md)"
        paired "$r" typing-code LMTE_BENCH_TYPING="$OUT/docs/doc-code-190k.md" LMTE_BENCH_KEYS=300 \
            LMTE_BENCH_SETTLE_KEYS=20 LMTE_BENCH_OFFSETS="$(cat "$OUT/docs/doc-code-190k.offset")"
    done
}

section_replace() {
    local r
    for r in $RENDERERS; do
        say ""
        say "## replace renderer=$r (large-1mb.md)"
        paired "$r" replace LMTE_BENCH_REPLACE="$FIXTURE"
    done
}

section_open() {
    local r f
    for r in $RENDERERS; do
        for f in "$FIXTURE" "$OUT/docs/doc-2mb.md" "$OUT/docs/doc-10mb.md" "$OUT/docs/doc-5mb-line.md"; do
            say ""
            say "## open renderer=$r $(basename "$f") ($(stat -c %s "$f") bytes)"
            bench_run "$r" "open-$(basename "$f" .md)" LMTE_BENCH_OPEN="$f" > /dev/null
        done
    done
}

section_scroll() {
    local r
    for r in $RENDERERS; do
        say ""
        say "## scroll renderer=$r large-1mb.md"
        bench_run "$r" scroll LMTE_BENCH_OPEN="$FIXTURE" > /dev/null
    done
}

section_restore() {
    local r run log line ff cs
    local caret
    caret=$(python3 -I -c 'import sys; print(len(open(sys.argv[1], encoding="utf-8").read()))' "$FIXTURE")
    for r in $RENDERERS; do
        say ""
        say "## restore renderer=$r (large-1mb.md, caret at the end; $RUNS launches)"
        : > "$OUT/raw/restore-$r.txt"
        for run in $(seq 1 "$RUNS"); do
            gate=$(quiet)
            log=$OUT/raw/restore-$r-$run.log
            SESSION_INI="[window-0]
tabs=1
active=0
width=960
height=680
maximized=false
tab-0-id=bench1
tab-0-path=$FIXTURE
tab-0-has-draft=false
tab-0-caret=$caret

[session]
version=1
windows=1
" start "$r" "$log" LMTE_TRACE_STARTUP=1
            # caret-shown: GTK has laid out every line and the caret is in
            # view, where it stays (builds before 2026-12-18 do not print it).
            wait_for "$log" 'lmte-trace: caret-\(shown\|follow-stop\)' 30 ||
                wait_for "$log" 'lmte-trace: caret-scroll' 5
            line=$(grep -m1 'lmte-trace: startup' "$log")
            ff=$(field main_to_frame_ms "$line")
            cs=$(sed -n 's/.*lmte-trace: caret-scroll ms=\([0-9.]*\).*/\1/p' "$log" | head -1)
            shown=$(sed -n 's/.*lmte-trace: caret-shown ms=\([0-9.]*\).*/\1/p' "$log" | head -1)
            stop_lmte
            echo "run=$run [$gate] first_frame_ms=${ff:--} caret_scroll_ms=${cs:--} caret_shown_ms=${shown:--}" >> "$OUT/raw/restore-$r.txt"
        done
        say "main() to first frame, ms: $(sed -n 's/.*first_frame_ms=\([0-9.]*\).*/\1/p' "$OUT/raw/restore-$r.txt" | stats)"
        say "main() to caret scroll, ms: $(sed -n 's/.*caret_scroll_ms=\([0-9.]*\).*/\1/p' "$OUT/raw/restore-$r.txt" | stats)"
        say "main() to every line laid out with the caret in view, ms: $(sed -n 's/.*caret_shown_ms=\([0-9.]*\).*/\1/p' "$OUT/raw/restore-$r.txt" | stats)"
    done
}

# The session file of ten tabs (see the header), in `ini`.
ten_tabs() {
    local i
    ini="[window-0]
tabs=10
active=0
width=960
height=680
maximized=false
tab-0-id=bench0
tab-0-path=$OUT/docs/doc-100k.md
tab-0-has-draft=false
tab-0-caret=0
tab-1-id=bench1
tab-1-path=$FIXTURE
tab-1-has-draft=false
tab-1-caret=0
tab-2-id=bench-draft
tab-2-has-draft=true
tab-2-caret=0
tab-3-id=bench3
tab-3-path=$OUT/docs/doc-5mb-line.md
tab-3-has-draft=false
tab-3-caret=0
"
    for i in 1 2 3 4 5 6; do
        ini="${ini}tab-$((i + 3))-id=bench$((i + 3))
tab-$((i + 3))-path=$OUT/docs/doc-small-$i.md
tab-$((i + 3))-has-draft=false
tab-$((i + 3))-caret=0
"
    done
    ini="$ini
[session]
version=1
windows=1
"
}

# First frame and memory of the ten-tab session.
section_session() {
    local r run log line ff rss ini
    ten_tabs
    local arm f e2f
    for r in $RENDERERS; do
        say ""
        say "## session renderer=$r (ten tabs: 100 KB active, 1 MB, a draft, a 5 MB line, six small; $RUNS launches${ARMS:+, binaries a and b paired})"
        for arm in ${ARMS:-one}; do arm_set "$arm"; : > "$OUT/raw/session-$r$SFX.txt"; done
        for run in $(seq 1 "$RUNS"); do
            gate=$(quiet)
            for arm in $(arm_order "$run"); do
                arm_set "$arm"
                log=$OUT/raw/session-$r$SFX-$run.log
                SESSION_INI=$ini SESSION_DRAFTS=$OUT/docs/drafts start "$r" "$log" LMTE_TRACE_STARTUP=1
                if ! wait_for "$log" 'lmte-trace: startup' 60; then
                    say "run $run$SFX: no start-up line (see $log)"
                    stop_lmte
                    continue
                fi
                line=$(grep -m1 'lmte-trace: startup' "$log")
                ff=$(field main_to_frame_ms "$line")
                e2f=$(awk -v a="$T0" -v b="$(field frame_unix "$line")" 'BEGIN { printf "%.1f", (b - a) * 1000 }')
                sleep "$(awk -v a="$T0" -v n="$(date +%s.%N)" 'BEGIN { d = 10 - (n - a); if (d < 0) d = 0; printf "%.2f", d }')"
                rss=$(awk '/^VmRSS/ { print $2 }' "/proc/$PID/status" 2>/dev/null)
                stop_lmte
                echo "run=$run [$gate] first_frame_ms=${ff:--} exec_to_frame_ms=$e2f vmrss_kb=${rss:--} phases=$(field phases "$line")" >> "$OUT/raw/session-$r$SFX.txt"
            done
        done
        for arm in ${ARMS:-one}; do
            arm_set "$arm"
            f=$OUT/raw/session-$r$SFX.txt
            [ -n "$SFX" ] && say "binary ${SFX#-}: $CUR_BIN ${CUR_ENV:+($CUR_ENV)}"
            say "main() to first frame, ms: $(sed -n 's/.*first_frame_ms=\([0-9.]*\).*/\1/p' "$f" | stats)"
            say "exec to first frame, ms: $(sed -n 's/.*exec_to_frame_ms=\([0-9.]*\).*/\1/p' "$f" | stats)"
            say "VmRSS 10 s after exec, MB: $(sed -n 's/.*vmrss_kb=\([0-9]*\).*/\1/p' "$f" | awk '{ printf "%.1f\n", $1 / 1024 }' | stats)"
            say "gates: $(grep -o '\[[a-z]*=[0-9]*%\]' "$f" | tr '\n' ' ')"
        done
    done
    arm_set one
}

# The 1 MB tab of the ten-tab session, shown for the first time.
section_show() {
    local r run ini
    ten_tabs
    for r in $RENDERERS; do
        say ""
        say "## show renderer=$r (ten-tab session, its 1 MB tab)"
        for run in $(seq 1 "$([ -n "$ARMS" ] && echo 1 || echo "$RUNS")"); do
            RUN_TAG=-$run # each launch keeps its log (pairs set their own)
            SESSION_INI=$ini SESSION_DRAFTS=$OUT/docs/drafts paired "$r" show LMTE_BENCH_SHOW="${SHOW_TAB:-1}"
        done
        RUN_TAG=
    done
}

for s in $SECTIONS; do
    case $s in
        startup | rss | typing | open | scroll | restore | session) "section_$s" ;;
        replace | show) "section_$s" ;;
        typing-code) section_typing_code ;;
        *) say "unknown section $s" ;;
    esac
done
say ""
say "# end $(date -Is)"
# Keep this run's raw summaries when the same OUTDIR is used again.
stamp=$(date +%H%M%S)
for f in "$OUT"/raw/startup-*.txt "$OUT"/raw/rss-*.txt "$OUT"/raw/session-*.txt "$OUT"/raw/restore-*.txt; do
    case $f in *-[0-9][0-9][0-9][0-9][0-9][0-9].txt) continue ;; esac
    [ -f "$f" ] && cp "$f" "${f%.txt}-$stamp.txt"
done
