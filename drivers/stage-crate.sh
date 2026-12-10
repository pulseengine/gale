# Sourced by build-crate-object.sh, build-reloc-cores.sh (gale#583) and
# lib-os-node.sh (gale#586).
#
# cargo hashes a path dependency that lies OUTSIDE the building workspace by its
# absolute path, and that hash reaches `-C metadata`, the mangled symbol names
# and, through them, the order rustc/wasm-ld lay functions out in. mpu-thin is
# its own workspace and depends on `gale = { path = "../.." }`, so its core wasm,
# and every object built from it, changed with the checkout path: each CI runner
# checks out to its own path, so the required object-rebuild check passed or
# failed by runner (gale#583). --remap-path-prefix does not touch that hash.
# time-provider (`gust-os-time-math = { path = "../os-time-math" }`) has the same
# leak: its core wasm's mangled names changed with the checkout path (gale#586).
#
# stage_crate <repo> <crate-dir> <scratch>: for a crate with such dependencies,
# build a throwaway workspace in <scratch> where each one, `<key> = { path =
# "../..." }`, is an entry named <key> that symlinks to its directory, so the
# dependency lies inside the workspace and is hashed by its relative path
# (<key>). cargo normalises the path lexically and does not resolve the
# symlink, so the hash is the same from every checkout path. Each entry is
# excluded from the workspace. Everything else in the crate directory is
# symlinked in unchanged (src, wit, .cargo, ...), and Cargo.lock is copied, so
# --locked still holds. A `path = "../` written in any other form is refused:
# building it in place would bring the leak back without a word.
#
# Sets STAGE_DIR (where to run cargo), STAGE_REMAP (the remaps as a TOML array
# body, for --config) and STAGE_REMAP_ARGS (the same remaps as a bash array, for
# CARGO_ENCODED_RUSTFLAGS). A crate without such a dependency builds in place
# with the repository root remapped to ".", so its bytes do not move.
#
# The remaps keep every embedded source path what it was in place: the staged
# crate maps to ./drivers/<crate>, and each later, more specific <key> entry
# maps to its directory relative to the repository root ("." for the root
# itself; rustc applies the LAST matching remap).
stage_crate() {
  local repo="$1" dir="$2" scratch="$3" name
  name="$(basename "$dir")"
  local -a keys=() rels=()
  local line
  while IFS= read -r line; do
    keys+=("${line%% = *}")
    line="${line#*path = \"}"
    rels+=("${line%%\"*}")
  done < <(grep -E '^[A-Za-z0-9_-]+ = \{ path = "\.\./[^"]*" \}$' "$dir/Cargo.toml" || true)
  if [ "$(grep -c 'path = "\.\./' "$dir/Cargo.toml" || true)" != "${#keys[@]}" ]; then
    echo "FATAL: $dir/Cargo.toml has a path dependency outside the crate that is not of the form <key> = { path = \"../...\" }" >&2
    return 1
  fi
  if [ "${#keys[@]}" -eq 0 ]; then
    STAGE_DIR="$dir"
    STAGE_REMAP="\"--remap-path-prefix=$repo=.\""
    STAGE_REMAP_ARGS=("--remap-path-prefix=$repo=.")
    return 0
  fi
  grep -q '^\[workspace\]$' "$dir/Cargo.toml" \
    || { echo "FATAL: $dir/Cargo.toml has an outside path dependency but no [workspace] line to extend" >&2; return 1; }
  # The staged crate sits where it sits in the repository, drivers/<crate>, under
  # a mirror whose every other entry links to the real one, so what the crate
  # reaches by a relative path still resolves (wit-bindgen's "../../wit/..."),
  # and the rust-toolchain.toml and .cargo/ cargo finds by searching up from
  # the crate are the repository's. Staged straight under <scratch>, the
  # toolchain file was out of reach and rustup used its default toolchain.
  [ "$dir" = "$repo/drivers/$name" ] \
    || { echo "FATAL: staging is for a crate at drivers/<crate>, not $dir" >&2; return 1; }
  local root="$scratch/stage-$name"
  local w="$root/drivers/$name"
  mkdir -p "$w"
  local m
  for m in "$repo"/* "$repo"/.[!.]*; do
    [ -e "$m" ] || continue
    [ "$(basename "$m")" = drivers ] || ln -s "$m" "$root/$(basename "$m")"
  done
  for m in "$repo"/drivers/* "$repo"/drivers/.[!.]*; do
    [ -e "$m" ] || continue
    [ "$(basename "$m")" = "$name" ] || ln -s "$m" "$root/drivers/$(basename "$m")"
  done
  STAGE_REMAP="\"--remap-path-prefix=$w=./drivers/$name\""
  STAGE_REMAP_ARGS=("--remap-path-prefix=$w=./drivers/$name")
  local -a rewrite=()
  local i k t sub exclude=""
  for i in "${!keys[@]}"; do
    k="${keys[$i]}"
    t="$(cd "$dir/${rels[$i]}" && pwd)" \
      || { echo "FATAL: $name's dependency $k (${rels[$i]}) does not exist" >&2; return 1; }
    case "$t/" in
      "$repo/"*) ;;
      *) echo "FATAL: $name's dependency $k lies outside the repository ($t)" >&2; return 1 ;;
    esac
    sub="${t#"$repo"}"
    sub=".$sub"
    ln -s "$t" "$w/$k"
    exclude="${exclude:+$exclude, }\"$k\""
    rewrite+=(-e "s#^$k = { path = \"${rels[$i]//./\\.}\" }#$k = { path = \"$k\" }#")
    STAGE_REMAP="$STAGE_REMAP,\"--remap-path-prefix=$w/$k=$sub\""
    STAGE_REMAP_ARGS+=("--remap-path-prefix=$w/$k=$sub")
  done
  local e base
  for e in "$dir"/* "$dir"/.cargo; do
    [ -e "$e" ] || continue
    base="$(basename "$e")"
    case "$base" in target|Cargo.toml|Cargo.lock) continue ;; esac
    [ -e "$w/$base" ] && { echo "FATAL: staging $name: $base is both a crate entry and a dependency key" >&2; return 1; }
    ln -s "$e" "$w/$base"
  done
  cp "$dir/Cargo.lock" "$w/Cargo.lock"
  sed -e "s#^\[workspace\]\$#[workspace]\nexclude = [$exclude]#" "${rewrite[@]}" \
      "$dir/Cargo.toml" > "$w/Cargo.toml"
  for k in "${keys[@]}"; do
    grep -q "^$k = { path = \"$k\" }" "$w/Cargo.toml" \
      || { echo "FATAL: staging $name did not rewrite its $k dependency" >&2; return 1; }
  done
  STAGE_DIR="$w"
}
