#!/usr/bin/env bash
# Build gale's Zephyr module source as a deterministic archive (gale#463).
#
#   scripts/zephyr-module-archive.sh <version> <out-dir> [<rev>]
#
# Writes <out-dir>/gale-zephyr-module-<version>.tar.gz from <rev> (default HEAD)
# and prints its path. The release workflow runs this before SHA256SUMS, so the
# cosign signature over SHA256SUMS covers the archive, and it is a SLSA
# provenance subject.
#
# This script only orchestrates. The archive is written by
# `xtask zephyr-module-archive` (tools/xtask/src/module_archive.rs), which also
# holds the module path list: no host tar or gzip touches the bytes, so they are
# a function of the commit alone, not of the runner's git/tar/gzip (gale#586
# item 10). `xtask check zephyr-module-archive` judges the result.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
exec cargo run --locked --quiet --manifest-path "$root/tools/xtask/Cargo.toml" -- \
  zephyr-module-archive "$@"
