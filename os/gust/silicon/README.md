# On-silicon cycle bench — one TCB, two boards

True hardware cycle counts (DWT CYCCNT, not qemu `-icount`) for native (LLVM→thumb)
vs dissolved (wasm→loom→synth) `gust_mix`, on **both** PulseEngine silicon targets:

| board | MCU | target | dissolved `.o` | RAM | probe-rs chip |
|---|---|---|---|---|---|
| NUCLEO-G474RE | Cortex-M4 | `thumbv7em-none-eabi` | `gust_mix-cm4.o` | 96 KB used of 128 | `STM32G474RETx` |
| STM32VLDISCOVERY | Cortex-M3 / STM32F100 | `thumbv7m-none-eabi` | `gust_mix-cm3.o` | **8 KB** | `STM32F100RBTx` |

`silicon_bench` is one bare-metal TCB (`src/bin/silicon_bench.rs`); the board only
changes the memory map (`silicon/memory-*.x`), the target triple, and the dissolved
object. The DWT cycle counter is identical on M3 and M4, so the two boards' numbers
are directly comparable.

## Run

```sh
brew install probe-rs-tools          # one-time
cd os/gust
silicon/run.sh g474re                # board you have now (Cortex-M4)
silicon/run.sh f100                  # the STM32F100 (Cortex-M3), once connected
```

`run.sh` swaps in the board memory map, builds, then `probe-rs run` flashes +
streams semihosting (look for `silicon_bench,ratio_x1000,...`), and restores
`memory.x` on exit.

## qemu note

`silicon_bench` runs on qemu lm3s6965 too (harness self-check — correctness gate +
output structure), but qemu's Cortex-M3 model does **not** implement the DWT cycle
counter, so it reports `0` cycles there. The numbers are only meaningful on real
silicon. (For deterministic instruction-proportional numbers without hardware, use
`gust_codegen_bench` under qemu `-icount` instead.)

## Why two objects (the M3-into-M4 gotcha)

The dissolved object's ARMv7-M (`cortex-m3`) build attributes make `rust-lld`
silently emit an **empty ELF** when linked into a thumbv7em (M4) image — so the
G474RE needs a `synth --target cortex-m4` object and the F100 the `cortex-m3` one.
`build.rs` selects by the cargo `TARGET`. (The thumbv7em target also needs its own
`-Tlink.x` rustflag in `.cargo/config.toml`, else the link produces an empty ELF.)
The cortex-m4 object is also the correct artifact for the M4-vs-LLVM-thumbv7em
codegen comparison (synth#428).

## Fusion comparison (synth#428 precondition #2: the G474RE DWT no-regression)

To measure the `SYNTH_CMP_SELECT_FUSE` cmp→select fusion on real M4 silicon, build
a flag-on object and point `run.sh` at it:

```sh
# regenerate a flag-on cortex-m4 gust_mix (loom inline → synth flag-on):
SYNTH_CMP_SELECT_FUSE=1 synth compile <stripped gust_mix>.wasm \
  --target cortex-m4 --all-exports --relocatable -o /tmp/gust_mix-cm4-on.o
GUST_MIX_O=/tmp/gust_mix-cm4-on.o silicon/run.sh g474re
```

Compare the `ratio_x1000` flag-off vs flag-on on the G474RE — that's the on-silicon
DWT signal the synth default-on flip is gated on.

## Board hosts for `cargo xtask silicon`

`cargo xtask silicon {list|run|matrix}` (tools/xtask/src/silicon.rs) knows each board's
public metadata — part, target triple, openocd scripts, claim name — but **not where it is
plugged in**. The probe host and the USB port that pins a probe are bench topology, kept
out of the repo and read from the environment, per board:

| variable | needed for | value |
|---|---|---|
| `GALE_SILICON_<BOARD>_HOST` | every board | `local`, or an ssh destination (a `~/.ssh/config` alias works) |
| `GALE_SILICON_<BOARD>_USB_LOCATION` | `wl55jc`, `wb55rg`, `g031k8` | openocd `adapter usb location` path on that host |
| `BENCH_REGISTRY` | a `local` board | bench registry for the probe serial (default `~/.config/pulseengine/bench-devices.yaml`) |

`<BOARD>` is the board name upper-cased (`f100`, `wl55jc`, `wb55rg`, `g031k8`, `g474re`).
An unset or empty variable makes that board REFUSED (exit 3) with the variable's name; there
is no default host, because boards have moved between hosts and a default would attach to
the wrong one. Keep the exports in an untracked file and source it, for example:

```sh
# ~/.config/gale/silicon.env — NOT in the repo
export GALE_SILICON_F100_HOST=bench-a          # ssh alias
export GALE_SILICON_WL55JC_HOST=bench-b
export GALE_SILICON_WL55JC_USB_LOCATION=<bus>-<port>.<port>
export GALE_SILICON_G474RE_HOST=local

. ~/.config/gale/silicon.env && cargo xtask silicon list   # shows each board's resolved host
```

The shell scripts in this directory (`bench-claim.sh`, `run-adc.sh`, `run-wdg-f100.sh`)
predate xtask and read `GUST_BENCH_HOST` / `PI_HOST` / `OCD_HOST` instead; see their headers.

## Which bytes ran (evidence records, gale#586)

A silicon result is about the bytes that were flashed, so each run names them.
`evidence.toml` records every past run reported in this directory: the commit it was
made from, and the sha256 of each object linked into its image (recovered from git, with
how each mapping holds, or `unknown: <reason>`). `cargo xtask silicon run` and the
`run*.sh` scripts (through `cargo xtask silicon evidence`) now write a record for each run
next to its log under `os/gust/target/silicon-logs/`: the linked objects' and the ELF's
sha256, the commit, and (from `silicon run`) the verdict. To commit a result, copy its
record to `evidence/` and set `evidence` to the results file it backs (and `verdict`, for
a script run).

`cargo xtask check silicon-evidence` fails when a record that a `verified` artifact relies
on names no hash for the bytes that ran, names a committed object whose bytes have since
changed, or reports a FAIL/REFUSED run. Accepted exceptions, with reason and expiry, are in
`evidence-exceptions.toml`; the gate prints each one on every run.
