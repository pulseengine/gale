#!/usr/bin/env bash
# Build ONE crate-adjacent driver object: drivers/<crate>/<crate>-cm3.o (gale#506).
#
# Usage:  OUT=<dir> bash drivers/build-crate-object.sh <crate>
#         bash drivers/build-crate-object.sh --list
# Writes: $OUT/<crate>-cm3.o, and nothing else outside a private temp dir.
#
# OUT has NO default. A builder that writes the committed object by default is how
# build-iso-core.sh overwrote iso-core-fused-cm3.o in place; to regenerate a
# committed object, name its directory: OUT=drivers/wdg-thin.
#
# These objects had no builder: their recipe lived only in the "Reproduce" block of
# each RESULTS.md, as prose a reader had to retype. This script is that recipe, one
# case per crate, run by `cargo xtask check object-rebuild`, which compares what it
# writes with the committed bytes. Shell for orchestration only; the verdict is
# in Rust.
#
# Tools come from the varve pin only (no PATH fallback). cargo builds with the
# rustc that rust-toolchain.toml pins, --locked, into a private target dir. The
# repository root is remapped to "." for every crate in the graph (merged
# --config rustflags, so a crate's own .cargo rustflags such as --allow-undefined
# survive), as build-reloc-cores.sh does.
#
# Exit: 0 = built; 1 = a step failed; 2 = usage / no recipe for the crate;
#       3 = the pin does not resolve a tool.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/.." && pwd)"

# The crates this script has a recipe for. `cargo xtask check object-rebuild`
# reads this list (--list) and requires it to equal its CRATE_RECIPES, which in
# turn must equal the crate-adjacent objects binaries.toml records as fresh.
CRATES="dma-own hm-thin i2c-thin mpu-thin pwm-thin spi-thin switch-thin timer-thin uart-thin wdg-thin"

if [ "${1:-}" = "--list" ]; then
  printf '%s\n' $CRATES
  exit 0
fi
[ "$#" -eq 1 ] || { echo "usage: OUT=<dir> build-crate-object.sh <crate> | --list" >&2; exit 2; }
CRATE="$1"
case " $CRATES " in
  *" $CRATE "*) : ;;
  *) echo "FATAL: no recipe for '$CRATE' (have: $CRATES)" >&2; exit 2 ;;
esac
[ -n "${OUT:-}" ] || { echo "FATAL: OUT is not set (no default: see the header)" >&2; exit 2; }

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

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT

LIB="$(printf 'gust_%s' "$CRATE" | tr '-' '_')"
CORE="$T/target/wasm32-unknown-unknown/release/$LIB.wasm"
OBJ="$CRATE-cm3.o"

# Each intermediate's sha256 goes to the transcript, so a rebuild that differs
# across hosts names the stage where it diverged (gale#580: Linux x64 vs macOS).
digest() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi \
    | awk -v n="$2" '{print "  sha256 " n ": " $1}'
}

# A crate whose path dependency lies outside its workspace builds from a staged
# workspace, so its crate hash does not depend on the checkout path (gale#583).
. "$HERE/stage-crate.sh"
stage_crate "$REPO" "$HERE/$CRATE" "$T"
REMAP_CFG="target.wasm32-unknown-unknown.rustflags=[$STAGE_REMAP]"

echo "== cargo build $CRATE (wasm32, release, --locked)"
( cd "$STAGE_DIR" && CARGO_TARGET_DIR="$T/target" \
    cargo build --locked --release --target wasm32-unknown-unknown --quiet --config "$REMAP_CFG" )
[ -f "$CORE" ] || { echo "FATAL: cargo wrote no $CORE" >&2; exit 1; }
digest "$CORE" cargo-wasm
# The cargo wasm itself, base64 on one line, so a CI transcript carries the
# exact bytes for a cross-host diff (a few KB per crate; printed only when the
# gate shows the transcript, i.e. on failure).
echo "  wasm-b64 cargo-wasm: $(base64 < "$CORE" | tr -d '\n')"

# component new -> meld fuse --memory shared: the recipe of the three isolation
# cores when each is dissolved on its own (their RESULTS.md "Reproduce" blocks).
component_fuse() {
  echo "== wasm-tools component new; meld fuse --memory shared"
  "$WT" component new "$CORE" -o "$T/comp.wasm"
  "$MELD" fuse "$T/comp.wasm" --memory shared -o "$T/fused.wasm"
  digest "$T/fused.wasm" fused-wasm
  INLINE_IN="$T/fused.wasm"
}
inline() {
  echo "== loom optimize --passes inline"
  "$LOOM" optimize "$1" --passes inline --attestation false -o "$T/loom.wasm"
  digest "$T/loom.wasm" loom-wasm
}

case "$CRATE" in
  dma-own)
    # No loom: dma-own/RESULTS.md compiles the core module directly.
    SRC="$CORE"
    FLAGS=() ;;
  hm-thin)
    component_fuse; inline "$INLINE_IN"; SRC="$T/loom.wasm"
    FLAGS=(--embedder-data-init) ;;
  mpu-thin|switch-thin)
    component_fuse; inline "$INLINE_IN"; SRC="$T/loom.wasm"
    FLAGS=(--native-pointer-abi --shadow-stack-size 2048) ;;
  i2c-thin|pwm-thin|spi-thin|timer-thin|wdg-thin)
    inline "$CORE"; SRC="$T/loom.wasm"
    FLAGS=(--embedder-data-init) ;;
  uart-thin)
    inline "$CORE"; SRC="$T/loom.wasm"
    FLAGS=(--native-pointer-abi --embedder-data-init) ;;
esac

echo "== synth compile --target cortex-m3 --all-exports --relocatable ${FLAGS[*]:-}"
"$SYNTH" compile "$SRC" --target cortex-m3 --all-exports --relocatable ${FLAGS[@]+"${FLAGS[@]}"} -o "$T/$OBJ"

# Moved into OUT only when every step succeeded.
mkdir -p "$OUT"
mv "$T/$OBJ" "$OUT/$OBJ"
echo "wrote $OUT/$OBJ ($(wc -c < "$OUT/$OBJ" | tr -d ' ') bytes)"
