# Shared orchestration for build-os-time.sh, build-os-tl.sh and build-os-ts.sh.
# Sourced, not run. It carries no verdict: whether an object is the build of its
# inputs is decided by `cargo xtask check object-freshness` and the probes.
#
# Why these builders were rewritten (gale#506). On the pin all three failed, and the
# old scripts sent every tool's stderr to /dev/null, so "no builder can produce it"
# hid three specific errors:
#   1. (all three) meld >= 0.48 refuses `fuse --memory shared` without a rebase:
#      every module puts its data at the same address (1048576), so the merged
#      segments overlap and one silently overwrites the other (gale#266). The
#      committed objects were fused before meld refused this.
#   2. (time, tl) loom 1.5.1 validates each inline and reverts the ones it cannot
#      prove ("memory-ops-over-threshold"). time-provider's wit-bindgen
#      run-ctors-once guard puts a linear-memory load and store in every export,
#      and app-tl's `run` builds a Vec, so deadline/elapsed stayed calls.
#   3. (time, tl) synth 0.90.0 declines a call that passes an i64 in a register
#      (synth#929, #1785), so `run` was skipped (#952) or left unlinkable (#1102).
# Fixes: for 1, --pack-rebase with the link flags below. For 2 and 3,
# disable_run_ctors_once_workaround in time-provider (its constructors are empty,
# as in gale#516) and the time check moved out of app-tl's `run`; loom then inlines
# the calls and no i64 argument reaches synth.
#
# Tools come from the varve pin ONLY: no PATH fallback and no per-tool environment
# override, because an object built by another meld or synth is not the object
# binaries.toml records against the pin. cargo builds with the rustc that
# rust-toolchain.toml pins.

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
WAC="$(pinned wac)"
MELD="$(pinned meld)"
LOOM="$(pinned loom)"
SYNTH="$(pinned synth)"

T="$(mktemp -d)"
# OSNODE_KEEP=1 keeps the intermediate wasm files for inspection and names the dir.
if [ -n "${OSNODE_KEEP:-}" ]; then
  trap 'echo "intermediates kept in $T"' EXIT
else
  trap 'rm -rf "$T"' EXIT
fi

# The committed objects are written here. Overridable so the pipeline can be run
# without touching the checked-in objects.
OSNODE="${OSNODE:-$HERE/os-node}"

# Every guest module is linked the same way, so meld --pack-rebase can place them:
#   --emit-relocs + __heap_base   meld needs both to find and move each module's data
#   __stack_pointer               exported so meld can always find the stack global
#   -zstack-size=256              each module's own shadow stack, below its data
#   one 64 KiB page               the declared memory, instead of wasm-ld's 17
# No --share-stack: the app calls its providers, and meld warns that a shared
# region sized to one module is then unsound (a live caller and callee need the
# sum). Each module keeps its own stack instead. 256 B is an ASSERTED budget, not a
# proven one: on this build the shadow-stack frames sum to 0 B in every module
# except app-tl (32 B) and exec-provider (80 B), and a frame sum bounds the depth
# only if the call graph does not recurse, which is not proven here (exec-provider
# makes indirect calls). The old builders had one aliased 2048 B region for all.
# These flags replace a crate's .cargo rustflags (spawn/exec-provider pin a 1 KiB
# stack for their single-component dissolves); here every module gets the above.
NODE_RUSTFLAGS="-C link-arg=--emit-relocs -C link-arg=--export=__heap_base -C link-arg=--export=__stack_pointer -C link-arg=-zstack-size=256 -C link-arg=--initial-memory=65536 -C link-arg=--max-memory=65536"

# A guest whose path dependency lies outside its workspace (time-provider, on
# os-time-math) builds from a staged workspace, so its crate hash, and with it the
# mangled names in its core wasm, do not depend on the checkout path (gale#583,
# gale#586). Every other guest builds in place. See stage-crate.sh.
. "$HERE/stage-crate.sh"

# guest <crate dir> <wasm name>: build one guest crate and wrap it as a component
# at $T/<wasm name>.comp.wasm. The target dir is private to this run, so nothing
# stale from an earlier build with other flags can be picked up. The flags go in
# CARGO_ENCODED_RUSTFLAGS (fields separated by 0x1f), which, like RUSTFLAGS,
# replaces a crate's .cargo rustflags, and keeps a remap path with a space whole.
guest() {
  local dir="$1" name="$2" flags
  stage_crate "$REPO" "$dir" "$T"
  # NODE_RUSTFLAGS is split on purpose: none of its flags contains a space.
  # shellcheck disable=SC2206
  local -a args=($NODE_RUSTFLAGS "${STAGE_REMAP_ARGS[@]}")
  flags="$(IFS=$'\x1f'; printf '%s' "${args[*]}")"
  echo "== cargo build $(basename "$dir") (wasm32, release, --locked)"
  ( cd "$STAGE_DIR" && CARGO_ENCODED_RUSTFLAGS="$flags" CARGO_TARGET_DIR="$T/target" \
      cargo build --locked --release --target wasm32-unknown-unknown --quiet )
  "$WT" component new "$T/target/wasm32-unknown-unknown/release/$name.wasm" -o "$T/$name.comp.wasm"
}

# dissolve <composite> <object name> [synth flags...]: fuse, inline, compile.
# The object is written to $T first and moved into $OSNODE only when every step
# succeeded, so a failed build never leaves a half-written committed object.
dissolve() {
  local composite="$1" obj="$2"; shift 2
  echo "== meld fuse --memory shared --pack-rebase --reproducible"
  "$MELD" fuse "$composite" --memory shared --pack-rebase --reproducible -o "$T/fused.wasm"
  echo "== loom optimize --passes inline"
  "$LOOM" optimize "$T/fused.wasm" --passes inline --attestation false -o "$T/loom.wasm"
  echo "== synth compile --target cortex-m3 --all-exports --relocatable $*"
  "$SYNTH" compile "$T/loom.wasm" --target cortex-m3 --all-exports --relocatable "$@" -o "$T/$obj"
  mkdir -p "$OSNODE"
  mv "$T/$obj" "$OSNODE/$obj"
  echo "wrote $OSNODE/$obj ($(wc -c < "$OSNODE/$obj" | tr -d ' ') bytes)"
}
