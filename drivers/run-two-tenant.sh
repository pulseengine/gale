#!/usr/bin/env bash
# REQ-OS-MPU-001's kill-criterion, both arms. Orchestration only: every decision is in
# tools/xtask/src/two_tenant.rs.
#
#   build   the two-tenant object from the PINNED synth (`varve which synth`, no
#           fallback; refused without synth's region table), then both images
#           (regions programmed, and `no-regions`) into os/gust/renode-test/.
#   run     both arms on Renode with renode-test from PATH, then `check` against
#           os/gust/renode-test/two_tenant.expected. CI runs the same arms as the
#           Bazel targets gust-two-tenant-renode / gust-two-tenant-noregions-renode.
#
# The object is at os/gust/target/renode-two-tenant/two_tenant.o; the silicon rows of
# `cargo xtask silicon` link it through GUST_TWO_TENANT_O.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
echo "== cargo xtask renode-two-tenant build"
cargo xtask renode-two-tenant build
echo "== cargo xtask renode-two-tenant run"
exec cargo xtask renode-two-tenant run
