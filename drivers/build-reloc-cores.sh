#!/usr/bin/env bash
# gale#168 — produce RELOCATABLE gust:os cores that `meld fuse --memory shared` can
# rebase into the shared linear memory (the fix for meld#326's buffer/stateful
# corruption).
#
# ROOT CAUSE: the default `cargo build --target wasm32-unknown-unknown` FINAL-LINKS the
# core and strips the `linking` + `reloc.CODE`/`reloc.DATA` custom sections. meld then
# has no relocation metadata, so `--memory shared` cannot rebase dynamic/absolute
# addresses and corrupts them (log.line's list<u8> buffer, spawn's `static mut`).
#
# THE FIX IS ONE FLAG: `-C link-arg=--emit-relocs`. It keeps the reloc sections in the
# FINAL link — unlike `--relocatable`/`-r`, which (a) conflicts with rustc's injected
# `--gc-sections` (`-r and --gc-sections may not be used together`) and (b) leaves a
# dangling `env::__indirect_function_table` import that fails `wasm-tools component new`.
# `--emit-relocs` yields a VALID self-contained module (table + memory defined) that
# STILL carries `linking` v2 + `reloc.CODE`/`reloc.DATA`, and — verified here — those
# survive `wasm-tools component new` AND `wac plug` into the composite meld consumes.
# (No PIC/dylink: `component new` refuses a core importing `__memory_base`/`memory` as
# globals; this path imports neither.)
#
# Usage:  build-reloc-cores.sh <crate-dir> [<crate-dir> ...]
# Emits:  $OUT/<crate-basename>.comp.wasm                            (gated component)
#         The core wasm is built into a PRIVATE target dir (mktemp, removed on exit),
#         never <crate>/target: a stale core left there by an earlier build was
#         picked up by the old `find <crate>/target` when cargo wrote elsewhere
#         (CARGO_TARGET_DIR set), so the output could come from old sources.
# Env:    OUT (default: mktemp dir, printed), WASM_TOOLS (default: wasm-tools)
# Gate:   each emitted component MUST carry `linking` + `reloc.CODE`; the script exits
#         non-zero if either is missing (the gale#168 acceptance oracle).
set -euo pipefail

WT="${WASM_TOOLS:-wasm-tools}"
OUT="${OUT:-$(mktemp -d)}"
mkdir -p "$OUT"
TGT="$(mktemp -d)"
trap 'rm -rf "$TGT"' EXIT
[ "$#" -ge 1 ] || { echo "usage: build-reloc-cores.sh <crate-dir> [<crate-dir> ...]" >&2; exit 2; }

# Reproducible across checkout paths: the gale path dependency (`gale = { path =
# "../.." }`) bakes absolute source paths into panic locations, so an object built
# in one worktree differed from the same build in another (and committed that
# worktree's path). Remap the repository root to "." for EVERY crate in the graph:
# flags after `cargo rustc --` reach only the final crate, not the dependency whose
# locations leak. Passed as `--config target.<triple>.rustflags`, because cargo
# MERGES config arrays, so a crate's own .cargo/config.toml rustflags survive;
# RUSTFLAGS / CARGO_ENCODED_RUSTFLAGS would REPLACE them (dma-own's
# --allow-undefined is one such flag, and its link fails without it).
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# stage_crate (gale#583) sets the remap per crate: in place it is exactly this.
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/stage-crate.sh"

echo "# reloc cores -> $OUT"
fail=0
for crate in "$@"; do
  name="$(basename "$crate")"
  # FINAL link, but keep the relocation metadata meld needs.
  # FLAGS, and why each one is load-bearing for meld's compact rebasing:
  #   --emit-relocs        relocation metadata, so --address-rebase can rebase at all
  #   --export=__heap_base the TRUE static extent (top of data+bss). Without it meld
  #                        0.47+ cannot bound the footprint and falls back to
  #                        page-granular placement with a warning (meld#370).
  #   -zstack-size=2048    wasm-ld defaults to a 1 MB shadow stack under --stack-first
  #                        plus a 1 MB --global-base, so each core declares 17 pages
  #                        (1088 KB). The used extent is measured from address 0, so
  #                        that stack — not page granularity — dominates the packed
  #                        total. At 2048 the same three drivers pack into ONE page.
  #   --export=__stack_pointer  meld --share-stack has to LOCATE each component's
  #                        shadow stack. wasm-ld DROPS the __stack_pointer global
  #                        from a module whose code never touches one -- hm-thin is
  #                        such a module under rustc 1.99.0, and the fuse below then
  #                        refuses "component 0 module 0 has no __stack_pointer
  #                        marker" (gale#434). Exporting it makes the marker a
  #                        property of this build rather than of the runner's rustc.
  # The cdylib's file name is the package name with '-' -> '_'.
  lib="$(awk -F'"' '/^name *=/ {print $2; exit}' "$crate/Cargo.toml" | tr '-' '_')"
  [ -n "$lib" ] || { echo "  $name: FAIL — no package name in $crate/Cargo.toml" >&2; fail=1; continue; }
  # Staged when its path dependency lies outside its workspace (gale#583).
  stage_crate "$REPO_ROOT" "$(cd "$crate" && pwd)" "$TGT" || { fail=1; continue; }
  CRATE_REMAP="target.wasm32-unknown-unknown.rustflags=[$STAGE_REMAP]"
  ( cd "$STAGE_DIR" && CARGO_TARGET_DIR="$TGT/$name" cargo rustc --locked --config "$CRATE_REMAP" --release --target wasm32-unknown-unknown --lib \
      -- -C link-arg=--emit-relocs \
         -C link-arg=--export=__heap_base \
         -C link-arg=--export=__stack_pointer \
         -C link-arg=-zstack-size=2048 \
         -C link-arg=--initial-memory=65536 \
         -C link-arg=--max-memory=65536 >/dev/null 2>&1 )
  core="$TGT/$name/wasm32-unknown-unknown/release/$lib.wasm"
  [ -f "$core" ] || { echo "  $name: FAIL — no core wasm produced ($core)" >&2; fail=1; continue; }

  comp="$OUT/$name.comp.wasm"
  "$WT" component new "$core" -o "$comp"

  # GATE (gale#168 + meld#370): linking v2 + reloc.CODE must survive into the
  # component, AND __heap_base must survive with them — meld needs the marker to
  # pack to the true extent instead of silently falling back to page granularity.
  secs="$("$WT" objdump "$comp" 2>&1)"
  # NO PIPE into `grep -q` here. Under `set -o pipefail` that is a race, not a
  # style choice: grep -q exits on the first match, the producer takes SIGPIPE and
  # exits non-zero, and pipefail fails the condition even though it MATCHED. It
  # bites only when the producer is slow enough to still be writing — so the small
  # drivers passed and switch-thin failed, which reads exactly like a real defect.
  # Bash pattern matching has no pipe and no race.
  wat="$("$WT" print "$comp" 2>/dev/null || true)"
  if [[ "$wat" != *'(export "__stack_pointer" (global'* ]]; then
    echo "  $name: FAIL — component has no EXPORTED __stack_pointer (meld --share-stack cannot place a shared shadow stack; gale#434)" >&2
    fail=1; continue
  fi
  if [[ "$wat" != *__heap_base* ]]; then
    echo "  $name: FAIL — component lost __heap_base (meld would fall back to page-granular; meld#370)" >&2
    fail=1; continue
  fi
  if [[ "$secs" == *reloc.CODE* && "$secs" == *'"linking"'* ]]; then
    rc_bytes="$(echo "$secs" | grep 'reloc.CODE' | grep -oE '[0-9]+ bytes' | head -1)"
    printf "  %-16s OK  core=%sB  component carries linking+reloc.CODE (%s)\n" \
      "$name" "$(wc -c <"$core" | tr -d ' ')" "${rc_bytes:-?}"
  else
    echo "  $name: FAIL — component missing linking/reloc.CODE (meld cannot rebase it)" >&2
    fail=1
  fi
done
exit "$fail"
