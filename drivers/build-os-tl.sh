#!/usr/bin/env bash
# Build the gust:os v0.4.0 STEP-2 node: an app importing gust:os {time, log} --
# LOG IS THE FIRST BUFFER-CARRYING CAPABILITY (log.line takes list<u8>) -- wac-plugged
# with a time provider + a log provider, dissolved to ONE relocatable object with
# bounded SRAM (not 0: the canonical ABI needs real linear memory for the buffer).
# component new x3 -> wac plug -> meld fuse --memory shared --pack-rebase -> loom
# inline -> synth --native-pointer-abi -> os-node/os-tl-cm3.o. External symbols:
# read32/write32 only (the mmio seam).
#
# Tools: the varve pin only. Why the pipeline looks like this: lib-os-node.sh.
# No WAT surgery: the meld#334-era workarounds were retired at meld 0.41.0.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
source "$HERE/lib-os-node.sh"

guest "$HERE/app-tl"        gust_app_tl
guest "$HERE/time-provider" gust_time_provider
guest "$HERE/log-provider"  gust_log_provider

echo "== wac plug"
"$WAC" plug "$T/gust_app_tl.comp.wasm" \
  --plug "$T/gust_time_provider.comp.wasm" --plug "$T/gust_log_provider.comp.wasm" \
  -o "$T/composite.wasm"

dissolve "$T/composite.wasm" os-tl-cm3.o --native-pointer-abi
