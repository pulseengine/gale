#!/usr/bin/env bash
# Build the dissolved ISOLATION CORE (hm-thin + mpu-thin + switch-thin) as ONE
# Cortex-M3 object — correctly.
#
# WHY THIS SCRIPT EXISTS: until now the fused isolation core was built by hand from
# the reproduce lines in the three RESULTS.md files, with `meld fuse --memory shared`.
# That path merges memories WITHOUT rebasing, so all three components place static
# data at the same base and the emitted object had FOUR OVERLAPPING data-segment
# pairs (gale#266). It shipped anyway because it was the only build that FIT the
# STM32F100RB's 8 KB — the correct alternatives were 16x to 272x over budget.
#
# meld 0.48.0 closes that: --pack-rebase places each component at its true static
# extent (needs --emit-relocs AND a retained __heap_base), and --share-stack
# collapses the N per-component shadow stacks into one. The correct build now fits.
#
#   --memory shared --pack-rebase --share-stack   SRAM 4236 B of 8192 (51%), DISJOINT
#   --memory shared                (the old way)  SRAM 3704 B, 4 overlapping pairs
#
# --share-stack is sound here ONLY because the three components are non-reentrant,
# single-threaded and MUTUALLY NON-CALLING. That last one is checked below, not
# assumed: all four seams must remain UNDEFINED in the output. If a seam ever
# disappears from that set, a component is calling a sibling, the one-live-at-a-time
# premise is broken, and --share-stack must come off.
#
# Exit: 0 = built and gated; 1 = a stage failed; 2 = the seam set is wrong;
#       3 = the varve pin does not resolve a tool;
#       5 = data segments overlap (the gale#266 defect, now a HARD gate).
#
# OUT (default: this directory) is where the object is written. The default
# REGENERATES the committed object in place; `cargo xtask check object-rebuild`
# always sets OUT to a scratch directory and fails if a committed object moves.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
OUT="${OUT:-$HERE}"
OBJ="$OUT/iso-core-fused-cm3.o"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT

# Tools come from the varve pin ONLY: no PATH fallback and no per-tool override.
# The old defaults ($HOME/pe-toolchain/meld-0.48.0, synth-0.57.0, then whatever
# `meld`/`synth`/`loom` PATH held) built an object that binaries.toml does not
# record against the pin, and `cargo xtask check object-rebuild` compares this
# script's output with the committed bytes. Exit 3 = the pin does not resolve a
# tool (the gate reads that as REFUSE, not as a failed build).
REPO="$(cd "$HERE/.." && pwd)"
pinned() {
  local out
  if ! out="$(cd "$REPO" && varve which "$1" 2>/dev/null)" || [ -z "$out" ]; then
    echo "FATAL: the varve pin does not resolve '$1' (no PATH fallback)" >&2
    # Exit 3 alone is not a refusal to object-rebuild: under set -e any tool that
    # exits 3 would read the same. The gate names a marker file; writing it is
    # what makes this exit a REFUSE.
    [ -z "${GALE_REBUILD_REFUSAL:-}" ] || printf '%s\n' "$1" >> "$GALE_REBUILD_REFUSAL"
    exit 3
  fi
  printf '%s\n' "${out%%$'\n'*}"
}
WT="$(pinned wasm-tools)"
MELD="$(pinned meld)"
LOOM="$(pinned loom)"
SYNTH="$(pinned synth)"

# arm binutils only INSPECT the object (seam set, SRAM); they do not build it.
NM="${NM:-arm-none-eabi-nm}"
SIZE="${SIZE:-arm-none-eabi-size}"

printf 'tools: meld %s / loom %s / synth %s\n\n' \
  "$("$MELD" --version 2>/dev/null | awk '{print $2}')" \
  "$("$LOOM" --version 2>/dev/null | awk '{print $2}')" \
  "$("$SYNTH" --version 2>/dev/null | awk '{print $2}')"

echo "== 1. relocatable cores + components (--emit-relocs, __heap_base, 1-page arena) =="
# From $HERE: build-reloc-cores.sh takes crate directories relative to the cwd.
( cd "$HERE" && OUT="$T" WASM_TOOLS="$WT" bash "$HERE/build-reloc-cores.sh" hm-thin mpu-thin switch-thin )

echo ""
echo "== 2. meld fuse --memory shared --pack-rebase --share-stack =="
"$MELD" fuse "$T/hm-thin.comp.wasm" "$T/mpu-thin.comp.wasm" "$T/switch-thin.comp.wasm" \
  --memory shared --pack-rebase --share-stack -o "$T/iso.fused.wasm" 2>"$T/meld.err" \
  || { echo "  FAILED:"; sed 's/^/    /' "$T/meld.err" | head -20; exit 1; }
for f in hm-thin mpu-thin switch-thin; do
  if command -v sha256sum >/dev/null; then sha256sum "$T/$f.comp.wasm"; else shasum -a 256 "$T/$f.comp.wasm"; fi | awk -v n="$f" '{print "  sha256 " n ".comp.wasm: " $1}'
done
if command -v sha256sum >/dev/null; then sha256sum "$T/iso.fused.wasm"; else shasum -a 256 "$T/iso.fused.wasm"; fi | awk '{print "  sha256 iso.fused.wasm: " $1}'
pages="$("$WT" print "$T/iso.fused.wasm" 2>/dev/null | grep -oE '\(memory \(;0;\) [0-9]+' | grep -oE '[0-9]+$' | head -1)"
printf '  fused core: %s B, declared arena %s page(s)\n' "$(wc -c <"$T/iso.fused.wasm" | tr -d ' ')" "${pages:-?}"

echo ""
echo "== 3. GATE: data segments must be DISJOINT (gale#266) =="
# This is the gate that could not exist while the only fitting build was the one
# that failed it. check-data-overlap.py exits 5 on any overlapping pair.
# check-data-overlap.py calls `wasm-tools` by name: give it the pinned one, not
# whatever PATH has (the self-hosted runner has none, gale#580).
PATH="$(dirname "$WT"):$PATH" python3 "$HERE/check-data-overlap.py" "$T/iso.fused.wasm" || exit 5

echo ""
echo "== 4. loom optimize -> synth compile --target cortex-m3 =="
"$LOOM" optimize "$T/iso.fused.wasm" --passes inline --attestation false -o "$T/iso.loom.wasm" >/dev/null 2>&1 \
  || { echo "  loom FAILED"; exit 1; }
if command -v sha256sum >/dev/null; then sha256sum "$T/iso.loom.wasm"; else shasum -a 256 "$T/iso.loom.wasm"; fi | awk '{print "  sha256 iso.loom.wasm: " $1}'
"$SYNTH" compile "$T/iso.loom.wasm" --target cortex-m3 --all-exports --relocatable \
  --native-pointer-abi -o "$OBJ" 2>"$T/synth.err" \
  || { echo "  FAILED:"; sed 's/^/    /' "$T/synth.err" | head -20; exit 1; }

read -r text data bss _ <<<"$("$SIZE" "$OBJ" | awk 'NR==2{print $1, $2, $3}')"
printf '  text=%s data=%s bss=%s\n' "$text" "$data" "$bss"
printf '  -> SRAM %s B of the STM32F100RB'"'"'s 8192 (%s%%)\n' "$((data+bss))" "$(( (data+bss)*100/8192 ))"
[ "$((data+bss))" -le 8192 ] || { echo "  FAIL: over the 8192 B SRAM budget"; exit 1; }

echo ""
echo "== 5. GATE: the seam set must be EXACTLY the four declared native atoms =="
# Doubles as the --share-stack soundness check: a seam that vanishes from this set
# is a component that has started calling a sibling, which breaks one-live-at-a-time.
undef="$("$NM" -u "$OBJ" 2>/dev/null | awk '{print $NF}' | sort -u | tr '\n' ' ' | sed 's/ $//')"
want="ctx-resume ctx-save mpu-write region-swap"
printf '  undefined: %s\n' "$undef"
if [ "$undef" != "$want" ]; then
  echo "  FAIL: expected exactly [$want]" >&2
  echo "        A MISSING seam means a component now calls a sibling — --share-stack" >&2
  echo "        is then UNSOUND and must be removed. An EXTRA one is an undeclared" >&2
  echo "        dependency. Either way this object must not ship." >&2
  exit 2
fi
echo "  ok: exactly the four declared atoms, mutually-non-calling premise intact"
echo ""
echo "wrote $OBJ"
