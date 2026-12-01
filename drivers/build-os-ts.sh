#!/usr/bin/env bash
# Build the gust:os v0.4.0 STEP-3 node: an app importing gust:os {time, spawn} --
# SPAWN IS THE FIRST EXECUTOR-BACKED CAPABILITY (start/poll marshal onto the
# Verus+Kani-proven executor, plain/src/executor.rs, compiled verbatim by
# exec-provider) -- composed with a time provider, a spawn provider and the
# executor's owner, dissolved to ONE relocatable object with bounded SRAM.
# component new x4 -> wac compose -> meld fuse --memory shared --pack-rebase -> loom
# inline -> synth --native-pointer-abi -> os-node/os-ts-cm3.o.
#
# The executor's trusted `poll_task` dispatch crosses the WIT-typed gust:os/taskdisp
# seam, so the dissolved node's external symbols are read32 (the mmio seam, from
# time-provider) + poll-task (the trusted dispatch seam), each resolved by the
# node's bridge/probe at final native link (gust_os_ts_probe locally).
#
# exec-provider is in the node because spawn-provider is STATELESS: it holds no
# executor and imports gust:sched/tasks, which only the executor's owner exports
# (one scheduler, one clock).
#
# Tools: the varve pin only. Why the pipeline looks like this: lib-os-node.sh.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
source "$HERE/lib-os-node.sh"

guest "$HERE/app-ts"         gust_app_ts
guest "$HERE/time-provider"  gust_time_provider
guest "$HERE/spawn-provider" gust_spawn_provider
guest "$HERE/exec-provider"  gust_exec_provider

# `wac plug` wires plugs into the SOCKET's imports only, never plug to plug, so
# spawn's gust:sched/tasks import would survive as a residual. The spawn -> exec
# edge has to be named, so this is a `wac compose` script.
echo "== wac compose"
cat > "$T/os-ts.wac" <<'WAC'
package gale:os-ts@0.1.0;
let x = new gust:exec-provider  { ... };
let t = new gust:time-provider  { ... };
let s = new gust:spawn-provider { "gust:sched/tasks@0.1.0": x["gust:sched/tasks@0.1.0"], ... };
let a = new gust:app-ts { "gust:os/time@0.1.0":  t["gust:os/time@0.1.0"],
                          "gust:os/spawn@0.1.0": s["gust:os/spawn@0.1.0"], ... };
export a["run"];
WAC
"$WAC" compose "$T/os-ts.wac" \
  --dep gust:app-ts="$T/gust_app_ts.comp.wasm" \
  --dep gust:time-provider="$T/gust_time_provider.comp.wasm" \
  --dep gust:spawn-provider="$T/gust_spawn_provider.comp.wasm" \
  --dep gust:exec-provider="$T/gust_exec_provider.comp.wasm" \
  -o "$T/composite.wasm"

dissolve "$T/composite.wasm" os-ts-cm3.o --native-pointer-abi
