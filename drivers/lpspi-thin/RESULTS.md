# lpspi-thin — RT1176 LPSPI thin-seam driver (gale#572, IMU domain 2, rung 018)

The LPSPI protocol a polled IMU burst read needs, in verified wasm: the TCR command
word and the CCR clock word as bit arithmetic, and a FIFO-aware transfer FSM that
decides from one FSR read how many bytes to push and pop. World `lpspi-driver`
(`drivers/lpspi-thin/wit/gust-lpspi.wit`): imports `gust:hal/mmio` only, exports `gust:lpspi/lpspi`.
No export waits on a status bit.

**Board facts** (targets/reference/rt1176.board.tsv, a flight-stack board port, not
the schematic, not observed on the unit): the IMU of domain 2 is on LPSPI2 and its chip
select is a GPIO (GPIO3_IO24, pad GPIO_AD_25), not an LPSPI PCS. So the burst takes a
chip-select mode, `cs = HwPcs(0..=3) | External` (`CS_EXTERNAL` = 0xFF in the scalar
ABI). `External` encodes CONT = CONTC = 0 and PCS = 0 in both command words, and the
embedder drives the GPIO around the burst. No TCR value stops the LPSPI toggling its
internal PCS0 per frame; that the PCS0 pad is not routed is the embedder's pin-mux
fact. The driver still takes `base` as an argument; the IMU part (it differs by board
revision) is not fixed.

Register offsets and fields: the vendor SVD for the RT1176 CM7 core (LPSPI1;
LPSPI2..6 are `derivedFrom` it). FIFO depth 16: the pinned devicetree's
`tx-fifo-size`/`rx-fifo-size`, consistent with the SVD PARAM reset value (TXFIFO =
RXFIFO = 4, i.e. 2^4).

## Verification — `cargo kani`

Kani proves the pure config and FSM functions; mmio is stubbed, so this is evidence
about neither register effects nor the silicon.

Run 2026-12-08 on the host (macOS arm64), `cargo kani`: **11 successfully verified
harnesses, 0 failures, 11 total** (about 28 s). Two of the 11 are planted and pass only
because they panic (`should_panic`).

| Harness | Property |
|---|---|
| `tcr_fields_never_overlap_or_overflow` | out of range is the fault value; in range every field decodes back, FRAMESZ = bits - 1, PCS <= 3, non-field bits clear |
| `ccr_fields_round_trip` | each 8-bit CCR field is the low byte of its argument |
| `burst_of_13_is_one_cs_assertion` | HwPcs(n): a 13-byte burst is one chip-select assertion under the CS abstraction (control: without CONT, 13) |
| `external_cs_never_encodes_a_held_pcs` | External: neither command word sets CONT or CONTC, both select PCS0, nothing is held across a frame; same through the scalar ABI; a cs value that is no mode faults |
| `begin_while_active_is_busbusy` | `begin` only from Idle with 1..=MAX_LEN; Active is BusBusy; the packed ABI returns the fault value |
| `step_keeps_inflight_within_fifo_and_makes_progress` | one step from any valid state and FSR: pops <= RXCOUNT and in flight, pushes <= TX room, in flight <= 16 after, remaining drops by exactly push + pop and by >= 1 when progress is possible, Complete iff the last byte popped |
| `step_is_total_over_any_state_and_fsr` | no panic or overflow for any state or FSR; corrupt states are Corrupt |
| `run_of_13_completes_with_exactly_13` | 13 bytes under arbitrary FSR answers (30 steps): in flight <= 16 throughout, Complete means 13 pushed and 13 popped; completion reachable (cover SATISFIED) |
| `pack_round_trips_valid_states` | the packed scalar carries every valid state; anything else is Corrupt |
| `planted_fifo_bound_off_by_one_is_caught` | PLANTED: depth 17 breaks the 16 bound; fails on `y.to_pop - y.to_push <= FIFO_DEPTH` |
| `planted_external_cs_with_cont_is_caught` | PLANTED: an External encoder that sets CONT; fails on `!holds_hw_cs(...)` |

The 13-byte burst obligation is proven under an abstraction of the CONT/CONTC
semantics taken from the SVD's enumerated-value descriptions ("continuous transfer
is enabled", "command word for start of new transfer" / "for continuing
transfer"), not under a model of the silicon.

### Planted input and mutant note

`planted_fifo_bound_off_by_one_is_caught` runs the same step with a FIFO depth of 17
and asserts that in flight stays at most 16. It is `#[kani::should_panic]`: Kani
reports it successful only because the assertion fails. If the FSM stopped depending
on its bound, the harness would stop panicking and Kani would report it failed.

Mutant (by hand, not committed): replacing `depth - left` with `depth + 1 - left` in
`plan_with` makes `step_keeps_inflight_within_fifo_and_makes_progress` fail.
Run 2026-12-08: with that mutation, `cargo kani --harness step_keeps_inflight_within_fifo_and_makes_progress`
FAILS on `inflight - p.pop + p.push <= FIFO_DEPTH`. `run_of_13_completes_with_exactly_13`
still passes under the mutant (13 bytes can never put 17 in flight), so the one-step
harness is the one that holds the bound; the bounded run does not.

## Dissolve

Not committed in this PR. The objects gale commits must equal CI's Linux x64 build
(`cargo xtask check object-freshness`), and a locally built object may differ; the
plan for gale#572 prefers no committed object in PR 1. When dissolved, it is as
`cortex-m3` like every other `*-cm3.o`: ARMv7-M Thumb-2 integer code is a subset of
the M7's ARMv7E-M and the driver uses no FPU. The listed `cortex-m7` synth profile
is not validated and not used.

## Renode

Not built in PR 1 (see VER-DRV-LPSPI-002). `os/gust/renode-test/rt1176.repl` places
`SPI.IMXRT_LPSPI` at all six generated bases and loads in Renode 1.17.0. Observed
while loading it: the Renode model's PARAM reads 0x202 (a 4-word FIFO) and TCR reads 0,
where the SVD gives PARAM 0x40404 (16 words) and TCR reset 0x1F. A Renode run of this
FSM at depth 16 against that model is therefore not a faithful FIFO test.
