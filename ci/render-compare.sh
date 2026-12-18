#!/bin/bash
# Renders the same agent-style documents (ci/selftest/render.txt) with each
# GSK renderer at each monitor scale in the private headless mutter
# (ci/headless-selftest.sh), then compares every picture with the first
# renderer's at the same scale.
#
#   ci/render-compare.sh OUTDIR
#
# OUTDIR/<scale>-<renderer>/*.png are the pictures (sizes are the window
# size times the scale); OUTDIR/compare.txt has, per picture, the share of
# pixels that differ by more than 64 of 255 in any channel and the mean
# difference. Look at the pictures too: the numbers only point at where.
#
# Environment: LMTE_BIN (default target/debug/lmte: `png` is a self-test
# command), SCALES ("1 1.25 1.5 2"), RENDERERS ("vulkan cairo").
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=$1
SCALES=${SCALES:-1 1.25 1.5 2}
RENDERERS=${RENDERERS:-vulkan cairo}
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
: > "$OUT/runs.txt"
for s in $SCALES; do
    for r in $RENDERERS; do
        d=$OUT/$s-$r
        SCALE=$s RENDERER=$r "$ROOT/ci/headless-selftest.sh" "$ROOT/ci/selftest/render.txt" "$d" > /dev/null
        echo "$s $r: $(grep -c ' FAIL ' "$d/selftest.txt") failures; $(grep -m1 'display ok' "$d/selftest.txt" | sed 's/.*display ok ([0-9]* ms) //')" |
            tee -a "$OUT/runs.txt"
    done
done
python3 -I - "$OUT" "$SCALES" "$RENDERERS" <<'PY' | tee "$OUT/compare.txt"
import pathlib, sys
import numpy as np
import gi
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf

out, scales, renderers = pathlib.Path(sys.argv[1]), sys.argv[2].split(), sys.argv[3].split()

def load(path):
    pb = GdkPixbuf.Pixbuf.new_from_file(str(path))
    a = np.frombuffer(pb.get_pixels(), dtype=np.uint8)
    a = a[: pb.get_rowstride() * pb.get_height()].reshape(pb.get_height(), pb.get_rowstride())
    return a[:, : pb.get_width() * pb.get_n_channels()].reshape(pb.get_height(), pb.get_width(), pb.get_n_channels())[:, :, :3].astype(int)

base = renderers[0]
for s in scales:
    for png in sorted((out / f"{s}-{base}").glob("*.png")):
        a = load(png)
        for r in renderers[1:]:
            other = out / f"{s}-{r}" / png.name
            if not other.exists():
                print(f"{s} {png.name}: no {r} picture")
                continue
            b = load(other)
            if a.shape != b.shape:
                print(f"{s} {png.name}: size {a.shape[1]}x{a.shape[0]} ({base}) vs {b.shape[1]}x{b.shape[0]} ({r})")
                continue
            d = np.abs(a - b).max(axis=2)
            print(f"{s} {png.name} {a.shape[1]}x{a.shape[0]}: {base} vs {r}: "
                  f"{100 * (d > 64).mean():.3f}% of pixels differ by > 64, mean difference {d.mean():.2f}")
PY
