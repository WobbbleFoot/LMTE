#!/usr/bin/env python3
"""Times LMTE's builds: medians of wall and CPU time per everyday case.

  ci/build-bench.py OUTDIR [CASE...]        (no CASE: all; --list prints them)

It exports a commit into OUTDIR/src and builds into OUTDIR/target, so your
working tree and target/ are not touched. "Change one line" rewrites a
constant in a large source file of that copy and moves the code below it by a
few lines, as an inserted line does. Keep OUTDIR on a disk, not in a RAM /tmp.
Nothing is downloaded (--offline --locked).

Environment:
  REF        commit to measure (HEAD)
  RUNS       undisturbed runs wanted per case (3); at most 2 more are tried
  IDLE_MIN   % of CPU that must be idle over 2 s before each run (85)
  TEMP_MAX   and the CPU package at or below this, in C (70)
  IDLE_WAIT  seconds to wait for both, then run anyway (60)
  FOREIGN    a run during which other programs used more than this % of the
             CPU is marked "*" and left out of the median (15), unless no
             more than two clean runs exist
Any cargo variable (RUSTFLAGS, CARGO_PROFILE_DEV_DEBUG...) passes through, to
compare settings: use another OUTDIR for each.

CPU time is user + system of cargo and everything it started. It is the number
to trust on a busy machine, though a shared core still inflates it.
Results are printed and appended to OUTDIR/results.txt.
"""
import glob, os, pathlib, re, shutil, statistics, subprocess, sys, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
ENV = os.environ
RUNS = int(ENV.get("RUNS", 3))
IDLE_MIN = float(ENV.get("IDLE_MIN", 85))
IDLE_WAIT = float(ENV.get("IDLE_WAIT", 60))
TEMP_MAX = int(ENV.get("TEMP_MAX", 70))
FOREIGN = float(ENV.get("FOREIGN", 15))
MODEL, APP = "crates/lmte-model/src/applied.rs", "crates/lmte/src/window.rs"

CHECK = "check --workspace --all-targets"
TESTS = "test --workspace --no-run"
CLIPPY = "clippy --workspace --all-targets -- -D warnings"
ONE_MODEL = "test -p lmte-model --lib conversion_round_trips"
ONE_APP = "test -p lmte accelerator_display"

# name: (setup steps, measured command). A setup step is a cargo command,
# "edit:FILE", "clean:PROFILE_DIR" or "retouch" (new file times, as after a
# checkout). Setup is not timed.
CASES = {
    "noop-check": ([CHECK], CHECK),
    "noop-test-build": ([TESTS], TESTS),
    "model-check": ([CHECK, f"edit:{MODEL}"], CHECK),
    "model-one-test": ([ONE_MODEL, f"edit:{MODEL}"], ONE_MODEL),
    "model-test-build": ([TESTS, f"edit:{MODEL}"], TESTS),
    "app-check": ([CHECK, f"edit:{APP}"], CHECK),
    "app-one-test": ([ONE_APP, f"edit:{APP}"], ONE_APP),
    "app-test-build": ([TESTS, f"edit:{APP}"], TESTS),
    "app-run-build": (["build", f"edit:{APP}"], "build"),
    "clippy-after-test": ([CLIPPY, f"edit:{MODEL}", TESTS], CLIPPY),
    "test-after-clippy": ([TESTS, f"edit:{MODEL}", CLIPPY], TESTS),
    "retouched-test-build": ([TESTS, "retouch"], TESTS),
    "clean-dev": (["clean:debug"], "build"),
    "clean-test-build": (["clean:debug"], TESTS),
    "clean-release": (["clean:release"], "build --release"),
    "release-model-edit": (["build --release", f"edit:{MODEL}"], "build --release"),
}


def cpu():
    v = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    idle = v[3] + v[4]
    return sum(v) - idle, idle


def quiet():
    start = time.time()
    while True:
        b0, i0 = cpu()
        time.sleep(2)
        b1, i1 = cpu()
        idle = 100 * (i1 - i0) / max(1, b1 - b0 + i1 - i0)
        cool = temperature() == "?" or temperature() <= TEMP_MAX
        if (idle >= IDLE_MIN and cool) or time.time() - start >= IDLE_WAIT:
            return idle


def temperature():
    for zone in glob.glob("/sys/class/thermal/thermal_zone*"):
        try:
            if open(zone + "/type").read().strip() == "x86_pkg_temp":
                return int(open(zone + "/temp").read()) // 1000
        except OSError:
            pass
    return "?"


def free_mb():
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable"):
            return int(line.split()[1]) // 1024


class Bench:
    def __init__(self, out):
        self.src, self.target, self.n = out / "src", out / "target", time.time_ns() // 10**6
        self.env = {**ENV, "CARGO_TARGET_DIR": str(self.target)}
        shutil.rmtree(self.src, ignore_errors=True)
        self.src.mkdir(parents=True)
        archive = subprocess.Popen(
            ["git", "-C", str(ROOT), "archive", ENV.get("REF", "HEAD")], stdout=subprocess.PIPE)
        subprocess.run(["tar", "x", "-C", str(self.src)], stdin=archive.stdout, check=True)
        if archive.wait():
            sys.exit("git archive failed")
        self.text = {f: (self.src / f).read_text() for f in (MODEL, APP)}
        for f in self.text:
            self.edit(f)

    def edit(self, name):
        self.n += 1
        item = re.search(r"^((///|#\[).*\n)*(pub(\(\w+\))? )?(fn|struct|enum|impl)\b", self.text[name], re.M)
        blank = "\n" * (self.n % 5)
        (self.src / name).write_text(
            f"{self.text[name][:item.start()]}{blank}#[used]\nstatic BUILD_BENCH: u64 = {self.n};\n\n"
            f"{self.text[name][item.start():]}")

    def cargo(self, command):
        head, *tail = command.split(" -- ")
        argv = ["cargo", *head.split(), "--offline", "--locked"]
        argv += ["--", *tail[0].split()] if tail else []
        proc = subprocess.Popen(argv, cwd=self.src, env=self.env,
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        err = proc.stderr.read()
        _, status, usage = os.wait4(proc.pid, 0)
        proc.returncode = status
        if status:
            sys.exit(f"cargo {command} failed:\n{err.decode()[-3000:]}")
        return usage.ru_utime + usage.ru_stime

    def step(self, step):
        kind, _, arg = step.partition(":")
        if kind == "edit":
            self.edit(arg)
        elif kind == "clean":
            shutil.rmtree(self.target / arg, ignore_errors=True)
        elif kind == "retouch":
            for f in self.src.rglob("*"):
                if f.is_file():
                    os.utime(f)
        else:
            self.cargo(step)

    def run(self, case):
        setup, command = CASES[case]
        rows = []
        while sum(r["ok"] for r in rows) < RUNS and len(rows) < RUNS + 2:
            for step in setup:
                self.step(step)
            idle, temp, mem, load = quiet(), temperature(), free_mb(), os.getloadavg()[0]
            (b0, i0), t0 = cpu(), time.monotonic()
            own = self.cargo(command)
            wall, (b1, i1) = time.monotonic() - t0, cpu()
            ticks = os.sysconf("SC_CLK_TCK")
            foreign = 100 * max(0, (b1 - b0) - own * ticks) / max(1, b1 - b0 + i1 - i0)
            rows.append(dict(wall=wall, own=own, ok=foreign <= FOREIGN, text=(
                f"{wall:.2f}/{own:.2f}s{'' if foreign <= FOREIGN else '*'}"
                f"(other {foreign:.0f}%, idle before {idle:.0f}%, load {load:.1f}, {temp}C, {mem}MB)")))
        good = [r for r in rows if r["ok"]]
        used = good if len(good) >= min(RUNS, 3) else rows
        return (f"{case:22} wall {statistics.median(r['wall'] for r in used):7.2f} s  "
                f"cpu {statistics.median(r['own'] for r in used):7.2f} s  "
                f"clean {len(good)}/{len(rows)}  | " + " ".join(r["text"] for r in rows))


def main():
    args = sys.argv[1:]
    if args == ["--list"]:
        print("\n".join(CASES))
        return
    if not args or args[0].startswith("-"):
        sys.exit(__doc__)
    unknown = [c for c in args[1:] if c not in CASES]
    if unknown:
        sys.exit(f"unknown case: {' '.join(unknown)} (see --list)")
    out = pathlib.Path(args[0]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    bench = Bench(out)
    with open(out / "results.txt", "a") as log:
        def say(line):
            print(line, flush=True)
            print(line, file=log, flush=True)
        settings = " ".join(f"{k}={v}" for k, v in sorted(ENV.items())
                            if k in ("RUSTFLAGS", "RUSTC_WRAPPER") or k.startswith("CARGO_"))
        rustc = subprocess.run(["rustc", "-V"], capture_output=True, text=True).stdout.strip()
        ref = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "--short", ENV.get("REF", "HEAD")],
                             capture_output=True, text=True).stdout.strip()
        say(f"# {time.strftime('%F %T')} {ref} {rustc} {os.cpu_count()} threads {settings}")
        for case in args[1:] or CASES:
            say(bench.run(case))


if __name__ == "__main__":
    main()
