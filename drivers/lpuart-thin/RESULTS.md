# lpuart-thin — RT1176 LPUART thin-seam driver (gale#572, IO link, rungs 019/020)

The LPUART protocol the 12-byte `ActuatorCmd.pwm` frame needs, in verified wasm.
World `lpuart-driver` (`drivers/lpuart-thin/wit/gust-lpuart.wit`): imports `gust:hal/mmio` only,
exports `gust:lpuart/lpuart`.

- `baud_fields(clk, baud)`: OSR and SBR with baud = clk / ((OSR + 1) * SBR) exactly,
  highest oversampling first. Inexact is `Fault::Inexact`; `init` then writes nothing.
  OSR stays in 7..=31: the SVD says field values 3..=6 (ratios 4..=7) need BOTHEDGE,
  and the driver never uses them.
- `init`: CTRL = 0, BAUD, FIFO (both on), CTRL = TE | RE.
- `tx_budget`: bytes that fit the TX FIFO now (depth 4, the SVD's FIFO reset value
  TXFIFOSIZE = 1, "FIFO_4"), capped by what the frame has left. Never waits.
- `rx_decide`: overrun, then framing, then noise, then data.

**The IO link's clock and rate** come from the board port (targets/reference/rt1176.board.tsv,
`clock` and `baud` rows): the port programs the LPUART6 clock root to 48 MHz (SYS_PLL2 / 11;
528 MHz for SYS_PLL2 is the port's comment) and the link to 1.5 Mbaud. That is what the port
programs, not a reset default; it holds only if gale's clock bring-up programs the same mux
and divider. At those values the search picks OSR = 31, SBR = 1 ((OSR + 1) * SBR = 32).

**Not claimed:** that gale's bring-up programs that clock (no clock bring-up exists in this
lane), 1.5 Mbaud on the wire, any timing. The clock stays the caller's argument. Nothing is
flashed.

Register offsets and fields: the vendor SVD for the RT1176 CM7 core (LPUART1;
LPUART2..12 are `derivedFrom` it).

## Verification — `cargo kani`

Kani proves the pure config, gating and budget functions; mmio is stubbed.

Run 2026-12-08 on the host (macOS arm64), `cargo kani`: **11 successfully verified
harnesses, 0 failures, 11 total** (150 s). Three of the 11 are planted and pass only
because they panic (`should_panic`).

| Harness | Property |
|---|---|
| `baud_fields_at_1500000_exact_or_fault_for_any_clock` | at 1.5 Mbaud, for every u32 clock: a returned (OSR, SBR) is exact with OSR in 7..=31, SBR in 1..=8191; a fault means no such pair exists |
| `baud_fields_at_24mhz_exact_or_fault_for_any_baud` | the same from a 24 MHz clock, for every u32 baud |
| `io_link_1500000_from_48mhz_is_osr31_sbr1` | the IO link as the port programs it: 1.5 Mbaud from 48 MHz is OSR 31, SBR 1, (OSR + 1) * SBR = 32, zero remainder |
| `io_link_1500000_from_24mhz_is_osr15_sbr1` | 1.5 Mbaud from 24 MHz is OSR 15, SBR 1 (arithmetic only; a second clock) |
| `init_writes_baud_only_while_disabled` | BAUD and FIFO written only while TE = RE = 0, the enable last, no DATA write in init |
| `tx_budget_within_room_and_frame` | never more than the FIFO room or the frame's remainder; non-zero when both allow |
| `frame_of_12_goes_out_once_in_order` | 12 bytes under any TXCOUNT sequence (24 polls): in index order, each once, never past the room; done is reachable (cover SATISFIED) |
| `rx_error_priority` | overrun, then framing, then noise, then data |
| `planted_1500000_from_46mhz_is_rejected` | PLANTED: 46 MHz cannot make 1.5 Mbaud exactly; fails in `unwrap_failed` (the fault) |
| `planted_1500000_from_80mhz_is_rejected` | PLANTED: fails in `unwrap_failed` (the fault) |
| `planted_data_write_with_te_clear_is_caught` | PLANTED: fails on `may_write(DATA, ctrl)` |

Host tests (`cargo test --lib`, 3 passed; not run by CI): the 48 MHz pair, the 46 MHz
clock refused, and `lpuart_init` returning the fault without writing for 46 MHz.

**Not proven:** exactness for an arbitrary (clock, baud) pair. With both symbolic, CBMC
did not finish in 14 minutes (the symbolic division), and a harness on `sbr_for` alone
with clock, baud and OSR symbolic did not finish in 12. Both were removed rather than
left to time out in CI. What is proven is the two slices above.

### Planted inputs

- `planted_1500000_from_46mhz_is_rejected`: 46e6 / 1.5e6 is not an integer, so a 46 MHz
  clock is refused (the IO link needs the 48 MHz the port programs).
- `planted_1500000_from_80mhz_is_rejected`: 80e6 / 1.5e6 is not an integer, so
  `baud_fields` faults and the `unwrap` panics.
- `planted_data_write_with_te_clear_is_caught`: a DATA write while TE = 0 breaks
  the gating rule.

All three are `#[kani::should_panic]`: Kani reports them successful only because the
driver refuses. A driver that rounded the divisor, or let DATA through with TE
clear, would make them stop panicking and fail.

## Dissolve and Renode

Not in PR 1. Per the gale#572 drop order the LPUART Renode gate goes first; the
committed dissolved object is deferred for the reason in drivers/lpspi-thin/RESULTS.md.
