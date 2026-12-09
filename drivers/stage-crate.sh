# Sourced by build-crate-object.sh and build-reloc-cores.sh (gale#583).
#
# cargo hashes a path dependency that lies OUTSIDE the building workspace by its
# absolute path, and that hash reaches `-C metadata`, the mangled symbol names
# and, through them, the order rustc/wasm-ld lay functions out in. mpu-thin is
# its own workspace and depends on `gale = { path = "../.." }`, so its core wasm,
# and every object built from it, changed with the checkout path: each CI runner
# checks out to its own path, so the required object-rebuild check passed or
# failed by runner (gale#583). --remap-path-prefix does not touch that hash.
#
# stage_crate <repo> <crate-dir> <scratch>: for a crate with such a dependency,
# build a throwaway workspace in <scratch> whose `gale` entry is a symlink to the
# repo root, so the dependency lies inside the workspace and is hashed by its
# relative path ("gale"). cargo normalises the path lexically and does not
# resolve the symlink, so the hash is the same from every checkout path.
# Everything else in the crate directory is symlinked in unchanged (src, wit,
# .cargo, ...), and Cargo.lock is copied, so --locked still holds.
#
# Sets STAGE_DIR (where to run cargo) and STAGE_REMAP (the rustflags array body).
# A crate without such a dependency builds in place with the remap it had
# before, so its bytes do not move.
#
# The remaps keep every embedded source path what it was in-place: the staged
# crate maps to ./drivers/<crate>, and the later, more specific `gale` entry maps
# to "." (rustc applies the LAST matching remap).
stage_crate() {
  local repo="$1" dir="$2" scratch="$3" name
  name="$(basename "$dir")"
  if ! grep -q '^gale = { path = "\.\./\.\." }' "$dir/Cargo.toml"; then
    STAGE_DIR="$dir"
    STAGE_REMAP="\"--remap-path-prefix=$repo=.\""
    return 0
  fi
  grep -q '^\[workspace\]$' "$dir/Cargo.toml" \
    || { echo "FATAL: $dir/Cargo.toml has the gale path dependency but no [workspace] line to extend" >&2; return 1; }
  local w="$scratch/stage-$name"
  mkdir -p "$w"
  local e base
  for e in "$dir"/* "$dir"/.cargo; do
    [ -e "$e" ] || continue
    base="$(basename "$e")"
    case "$base" in target|Cargo.toml|Cargo.lock|gale) continue ;; esac
    ln -s "$e" "$w/$base"
  done
  cp "$dir/Cargo.lock" "$w/Cargo.lock"
  ln -s "$repo" "$w/gale"
  sed -e 's#^\[workspace\]$#[workspace]\nexclude = ["gale"]#' \
      -e 's#^gale = { path = "\.\./\.\." }#gale = { path = "gale" }#' \
      "$dir/Cargo.toml" > "$w/Cargo.toml"
  grep -q '^gale = { path = "gale" }' "$w/Cargo.toml" \
    || { echo "FATAL: staging $name did not rewrite its gale dependency" >&2; return 1; }
  STAGE_DIR="$w"
  STAGE_REMAP="\"--remap-path-prefix=$w=./drivers/$name\",\"--remap-path-prefix=$w/gale=.\""
}
