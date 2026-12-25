#!/usr/bin/env bash
# Build the gust:os v0.4.0 STEP-1 node: an app importing only gust:os/time, wac-plugged
# with a time provider (backed by gust:hal/clock), dissolved to ONE relocatable object.
# component new x2 -> wac plug -> meld fuse --memory shared --pack-rebase -> loom
# inline -> synth --target cortex-m3 --all-exports --relocatable
# -> os-node/os-time-cm3.o. The only import (TCB atom) is read-clock.
#
# Tools: the varve pin only. Why the pipeline looks like this: lib-os-node.sh.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
source "$HERE/lib-os-node.sh"

guest "$HERE/app-time"      gust_app_time
guest "$HERE/time-provider" gust_time_provider

echo "== wac plug"
"$WAC" plug "$T/gust_app_time.comp.wasm" --plug "$T/gust_time_provider.comp.wasm" -o "$T/composite.wasm"

dissolve "$T/composite.wasm" os-time-cm3.o --native-pointer-abi
