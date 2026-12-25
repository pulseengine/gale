#!/usr/bin/env bash
# E2 of the v0.7.0 ladder (REQ-OS-COMPOSITE-DISSOLVE-001): lower the FUSED gust:os
# composite to a native relocatable object, and measure it.
#
# Why this script exists: v0.6.0 reports the composed OS as 20 741 bytes. That is a
# WASM figure and implies nothing about code size, SRAM or cycles — no native object
# for the OS as a whole has ever existed. build-fused-gustos.sh says so itself
# ("NOT done here: lowering the composite to native"). Everything else left in
# v0.7.0 waits on this: object-code verification (REQ-OS-OBJVERIFY-001) has nothing
# to verify, and per-function WCET (REQ-OS-WCET-001) has nothing to bound.
#
# Pipeline (the same one every driver already goes through):
#   fused-gustos.component.wasm
#     -> meld fuse --memory shared        (component graph -> ONE core module)
#     -> loom optimize --passes inline
#     -> synth compile --target cortex-m3 --all-exports --relocatable
#     -> gustos-dissolved-cm3.o
#
#   bash drivers/build-dissolve-gustos.sh      # compose + dissolve + gate
#   SKIP_BUILD=1 bash .../build-dissolve-gustos.sh          # reuse an existing composite
#
# THE GATE, and the direction that matters: the dissolved object's undefined symbols
# must be EXACTLY the seam the composite declares — gust:hal/mmio (read32/write32)
# plus its own dispatch (gust:os/taskdisp -> poll-task). A LARGER set means the OS
# depends on something we never declared. An EMPTY set is the failure mode people
# mistake for the win: it means the seam was inlined away, and an OS whose hardware
# seam has been swallowed is no longer swappable — the whole thesis is that you
# change the tires, not the car.
#
# Exit: 0 = dissolved and the seam is intact; 1 = a stage failed;
#       2 = the seam is wrong (empty, or carrying something undeclared);
#       4 = the NEGATIVE CONTROL passed, i.e. the gate has stopped discriminating
#           and any green it reports means nothing.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
OUT="${OUT:-$HERE/gustos-components}"
# Pin meld too, not just synth. Until now this script took whatever meld was on
# PATH (0.41.3) while the isolation core used 0.48.0 — half the pipeline on one
# version and half on another, which is exactly the mixed-toolchain hazard.
MELD="${MELD:-$HOME/pe-toolchain/meld-0.48.0/meld}"; [ -x "$MELD" ] || MELD="meld"
LOOM="${LOOM:-loom}"

# The version is pinned in TWO places — this default and MELD_VERSION in
# .github/workflows/gustos-dissolve.yml — and they DID drift: the local default
# moved to 0.48.0 while CI still installed 0.41.3, so CI fell through to a meld
# with no --pack-rebase and failed deep inside the fuse with "unexpected
# argument". Check up front instead of discovering it there.
meld_ver="$("$MELD" --version 2>/dev/null | awk '{print $2}')"
case "$meld_ver" in
  0.4[89].*|0.[5-9][0-9].*|[1-9].*) : ;;
  *) echo "FATAL: meld $meld_ver is too old — this build needs >= 0.48.0 for" >&2
     echo "       --pack-rebase / --share-stack. Set \$MELD, or bump MELD_VERSION" >&2
     echo "       in .github/workflows/gustos-dissolve.yml if this is CI." >&2
     exit 1 ;;
esac

# Default to gale's PIN (0.52.0, #208), not whatever is on PATH — a dissolve measured
# with a different compiler is not comparable to the numbers already recorded.
SYNTH="${SYNTH:-$HOME/pe-toolchain/synth-0.57.0/synth}"
[ -x "$SYNTH" ] || SYNTH="synth"
NM="${NM:-arm-none-eabi-nm}"
SIZE="${SIZE:-arm-none-eabi-size}"
FUSED="$OUT/fused-gustos.component.wasm"
# Overridable, because this writes a COMMITTED object IN PLACE. `OUT` moves the
# components but not this, so merely running the script to VERIFY a change
# regenerates the committed artifact and `git add -A` then commits it — which
# is how an unreviewed object regeneration reached a PR and staled gust_iso.elf
# (gale#438). The default is unchanged; `OBJ=<scratch>/x.o` makes a
# verification run non-destructive, as build-iso-core.sh already allows via OUT.
OBJ="${OBJ:-$HERE/os-node/gustos-dissolved-cm3.o}"
T="$(mktemp -d)"

for t in "$MELD" "$LOOM" "$SYNTH"; do
  command -v "$t" >/dev/null 2>&1 || [ -x "$t" ] || { echo "missing tool: $t"; exit 1; }
done
printf 'tools: meld %s / loom %s / synth %s\n\n' \
  "$("$MELD" --version 2>/dev/null | awk '{print $2}')" \
  "$("$LOOM" --version 2>/dev/null | awk '{print $2}')" \
  "$("$SYNTH" --version 2>/dev/null | awk '{print $2}')"

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  OUT="$OUT" bash "$HERE/build-fused-gustos.sh" | tail -3
  [ "${PIPESTATUS[0]}" -eq 0 ] || { echo "build-fused-gustos.sh FAILED — see above"; exit 1; }
  echo ""
fi
[ -f "$FUSED" ] || { echo "no composite at $FUSED"; exit 1; }
printf '%-28s %8s B  (wasm component)\n' "$(basename "$FUSED")" "$(wc -c < "$FUSED" | tr -d ' ')"

# ── the dissolve ────────────────────────────────────────────────────────────────
echo ""
echo "== meld fuse --memory shared --pack-rebase --share-stack =="
# --pack-rebase --share-stack, not bare --memory shared. The bare form merges
# memories WITHOUT rebasing: this composite came out with TEN overlapping
# data-segment pairs, and meld 0.48 now refuses it outright ("this silently
# corrupts data"). --pack-rebase needs --emit-relocs + a retained __heap_base,
# both supplied by build-gustos-components.sh; --share-stack collapses the
# per-provider shadow stacks, which otherwise dominate the packed extent.
if ! "$MELD" fuse "$FUSED" --memory shared --pack-rebase --share-stack \
      -o "$T/gustos.fused.wasm" 2>"$T/meld.err"; then
  echo "  FAILED:"; sed 's/^/    /' "$T/meld.err" | head -20; exit 1
fi
printf '  %-26s %8s B  (core module)\n' "gustos.fused.wasm" "$(wc -c < "$T/gustos.fused.wasm" | tr -d ' ')"

echo ""
echo "== GATE: data segments must be DISJOINT (gale#266) =="
python3 "$HERE/check-data-overlap.py" "$T/gustos.fused.wasm" || exit 5

echo "== loom optimize --passes inline =="
if ! "$LOOM" optimize "$T/gustos.fused.wasm" --passes inline --attestation false \
      -o "$T/gustos.loom.wasm" 2>"$T/loom.err"; then
  echo "  FAILED:"; sed 's/^/    /' "$T/loom.err" | head -20; exit 1
fi
printf '  %-26s %8s B\n' "gustos.loom.wasm" "$(wc -c < "$T/gustos.loom.wasm" | tr -d ' ')"

echo "== synth compile --target cortex-m3 --all-exports --relocatable =="
mkdir -p "$(dirname "$OBJ")"
# --native-pointer-abi: reserve the linear memory IN the object. Without it the
# object is not self-contained — data/bss read 0 while the module still declares an
# arena the embedder must supply, and nothing supplied it, so the composite could
# not execute at all (gale#275). With the arena capped to one page upstream, the
# reservation is 3 608 B of the F100's 8 192 and the object runs (gust_osfused_probe).
if ! "$SYNTH" compile "$T/gustos.loom.wasm" --target cortex-m3 --all-exports \
      --relocatable --native-pointer-abi -o "$OBJ" 2>"$T/synth.err"; then
  echo "  FAILED:"; sed 's/^/    /' "$T/synth.err" | head -20; exit 1
fi

# ── the measurement E2 exists to produce ────────────────────────────────────────
echo ""
echo "== the whole OS, dissolved =="
"$SIZE" "$OBJ" | sed 's/^/  /'
read -r text data bss _ <<<"$("$SIZE" "$OBJ" | awk 'NR==2{print $1, $2, $3}')"
printf '  -> text=%s data=%s bss=%s   total=%s B\n' "$text" "$data" "$bss" "$((text+data+bss))"
printf '  -> against the STM32F100RB budget: %s B of 8192 SRAM (%s%%)\n' \
  "$((data+bss))" "$(( (data+bss)*100/8192 ))"
# Cross-check the reservation against the arena the module DECLARES. Without
# --native-pointer-abi the linear memory is not reserved in the object, so
# data/bss read 0 while the module still needs an embedder-supplied arena —
# "0 B of 8192 SRAM" then reads as "this OS needs no RAM", the same 136x error
# mpu-thin/RESULTS.md caught for itself (gale#275). We now pass the flag, so the
# two should agree; shout if they ever diverge again.
pages="$(wasm-tools print "$T/gustos.loom.wasm" 2>/dev/null \
  | grep -oE '\(memory \(;0;\) [0-9]+' | grep -oE '[0-9]+$' | head -1)"
if [ -n "${pages:-}" ]; then
  kb=$((pages * 64))
  printf '  -> declared linear-memory arena: %s wasm page(s) = %s KB\n' "$pages" "$kb"
  if [ "$((data+bss))" -eq 0 ]; then
    echo "  WARNING: the object reserves NOTHING while the module declares ${kb} KB —"
    echo "           it is not self-contained and cannot execute standalone (gale#275)."
  fi
fi

# ── the gate ────────────────────────────────────────────────────────────────────
echo ""
echo "== seam gate: undefined symbols must be EXACTLY the declared seam =="
undef="$("$NM" -u "$OBJ" 2>/dev/null | awk '{print $NF}' | sort -u)"
n=$(printf '%s' "$undef" | grep -c . || true)
printf '  undefined (%s): %s\n' "$n" "$(printf '%s' "$undef" | tr '\n' ' ')"

if [ "$n" -eq 0 ]; then
  echo "  FAIL: NO undefined symbols. The gust:hal seam was inlined away — this looks"
  echo "        like a smaller object but the OS is no longer swappable. That is the"
  echo "        failure mode, not the win."
  exit 2
fi
# Everything left must be seam. read32/write32 = gust:hal/mmio; read-clock =
# gust:hal/clock; poll-task = taskdisp.
stray="$(printf '%s' "$undef" | grep -vE '(^|[^a-z])(read32|write32|read[-_]clock|poll[-_]task)$' || true)"
if [ -n "$stray" ]; then
  echo "  FAIL: undefined symbols outside the declared seam:"
  printf '%s\n' "$stray" | sed 's/^/          /'
  echo "        The composite declares gust:hal/mmio, gust:hal/clock and gust:os/taskdisp only."
  exit 2
fi
echo "  ok: the seam is intact and is exactly what the composite declares"

# ── negative control ────────────────────────────────────────────────────────────
# A gate nobody has watched fail is not a gate. The control is an object with NO
# undefined symbols -- exactly the "seam swallowed" shape -- so the gate MUST reject
# it. If this control ever passes, the gate above has stopped discriminating and the
# green it reports means nothing.
#
# The control OWNS its fixture, built here, and a control that cannot run FAILS.
# It used to borrow wasm-kernel/fused.wasm and print "SKIPPED" when that would not
# compile -- and synth stopped compiling it (#1041: its data segment is refused on
# the --relocatable path without --native-pointer-abi), so on main this gate had
# been reporting green with its negative control silently skipped. Found while
# re-verifying the layer 2026.10.35 bump; it skipped on 2026.10.30 as well.
echo ""
echo "== negative control: an object with no seam MUST be refused =="
printf '%s' '(module (func (export "f") (result i32) i32.const 7))' > "$T/control.wat"
wasm-tools parse "$T/control.wat" -o "$T/control.wasm" \
  || { echo "  CONTROL COULD NOT BE BUILT (wasm-tools parse) -- refusing to report green" >&2; exit 4; }
"$SYNTH" compile "$T/control.wasm" --target cortex-m3 --all-exports --relocatable \
      -o "$T/control.o" >/dev/null 2>&1 \
  || { echo "  CONTROL COULD NOT BE COMPILED by $SYNTH -- refusing to report green" >&2; exit 4; }
cu="$("$NM" -u "$T/control.o" 2>/dev/null | awk '{print $NF}' | sort -u)"
cn=$(printf '%s' "$cu" | grep -c . || true)
if [ "$cn" -eq 0 ]; then
  echo "  ok: control has 0 undefined symbols and the gate refuses it -- the gate bites"
else
  echo "  CONTROL DID NOT FAIL: it has $cn undefined symbols [$(printf '%s' "$cu" | tr '\n' ' ')]"
  echo "        The control is no longer a seam-swallowed object, so it no longer"
  echo "        exercises the gate. Pick a new control."
  exit 4
fi

echo ""
echo "wrote $OBJ"
