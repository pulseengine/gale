//! gust:hal **thin-seam** RT1176 LPUART driver (gale#572, the IO link, rungs 019/020).
//!
//! The LPUART protocol the 12-byte `ActuatorCmd.pwm` frame needs, in verified
//! wasm, importing ONLY `gust:hal/mmio`:
//!   * `baud_fields` picks OSR and SBR so that baud = clk / ((OSR + 1) * SBR)
//!     holds EXACTLY. An inexact request is a fault; it is never rounded.
//!   * `init` writes BAUD and FIFO only while CTRL has TE = RE = 0, then enables.
//!   * `tx_budget` is how many bytes may be written now: the TX FIFO room, capped
//!     by what the frame has left. It never waits; the caller comes back.
//!   * `rx_decide` ranks the receive errors as uart-thin does (overrun, then
//!     framing, then noise, then data).
//!
//! Instance-agnostic (`base` is the caller's). The IO link is LPUART6 (TX pad
//! GPIO_EMC_B1_40, RX pad GPIO_EMC_B1_41, per the board port in
//! targets/reference/rt1176.board.tsv); its base is in
//! targets/generated/gust_target_rt1176.rs. The board port programs the LPUART6
//! clock root to 48 MHz (SYS_PLL2 / 11) and the link to 1.5 Mbaud; that is what the
//! port programs, not a reset default, so it holds only if gale's clock bring-up
//! programs the same mux and divider. `clk_hz` stays the caller's argument: this
//! crate claims exactness for whatever clock it is given.
//!
//! Register offsets and fields are from the vendor SVD for the RT1176 CM7 core
//! (LPUART1; LPUART2..12 are `derivedFrom` it). The TX FIFO depth (4 words) is the
//! SVD's FIFO reset value (TXFIFOSIZE = 1, "FIFO_4").
//!
//! Build:  cargo build --release --target wasm32-unknown-unknown
//! Verify: cargo kani   (the pure config, gating and budget; mmio is stubbed)
#![cfg_attr(not(any(kani, test)), no_std)]

#[cfg(not(any(kani, test)))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[cfg(not(any(kani, test)))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(not(any(kani, test)))]
struct NoAlloc;
#[cfg(not(any(kani, test)))]
unsafe impl GlobalAlloc for NoAlloc {
    unsafe fn alloc(&self, _: Layout) -> *mut u8 {
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
}
#[cfg(not(any(kani, test)))]
#[global_allocator]
static ALLOC: NoAlloc = NoAlloc;

#[cfg(not(any(kani, test)))]
wit_bindgen::generate!({ world: "gust:lpuart/lpuart-driver", path: ["../../wit/hal", "wit"], generate_all, disable_run_ctors_once_workaround: true });
#[cfg(not(any(kani, test)))]
use crate::gust::hal::mmio::{read32, write32};

#[cfg(any(kani, test))]
fn read32(_addr: u32) -> u32 {
    0
}
#[cfg(any(kani, test))]
fn write32(_addr: u32, _val: u32) {}

// ── register map (offsets from an LPUART instance base; vendor SVD, LPUART1) ──
pub const BAUD: u32 = 0x10; // SBR[12:0], BOTHEDGE 17, OSR[28:24]
pub const STAT: u32 = 0x14; // FE 17, NF 18, OR 19, RDRF 21 (FE/NF/OR write-1-to-clear)
pub const CTRL: u32 = 0x18; // RE 18, TE 19
pub const DATA: u32 = 0x1C;
pub const FIFO: u32 = 0x28; // RXFE 3, TXFE 7
pub const WATER: u32 = 0x2C; // TXCOUNT[10:8], RXCOUNT[26:24]

const BAUD_OSR_SHIFT: u32 = 24;
const STAT_FE: u32 = 1 << 17;
const STAT_NF: u32 = 1 << 18;
const STAT_OR: u32 = 1 << 19;
const STAT_RDRF: u32 = 1 << 21;
pub const CTRL_RE: u32 = 1 << 18;
pub const CTRL_TE: u32 = 1 << 19;
const FIFO_RXFE: u32 = 1 << 3;
const FIFO_TXFE: u32 = 1 << 7;
const WATER_TXCOUNT_SHIFT: u32 = 8;
const WATER_COUNT_MASK: u32 = 0b111;

/// TX FIFO depth in words (vendor SVD FIFO reset: TXFIFOSIZE = 1, "FIFO_4").
pub const TX_FIFO_DEPTH: u32 = 4;
/// OSR field range used. The SVD: field value n is an oversampling ratio of n + 1;
/// values 3..=6 (ratios 4..=7) require BOTHEDGE. The driver never uses them, so
/// it never needs BOTHEDGE.
pub const OSR_MIN: u32 = 7;
pub const OSR_MAX: u32 = 31;
/// SBR is 13 bits; 0 disables the baud generator.
pub const SBR_MAX: u32 = (1 << 13) - 1;

pub const LPUART_FAULT: u32 = 0xFFFF_FFFF;
/// `rx` results that are not a byte.
pub const RX_NONE: u32 = 0xFFFF_FFFF;
pub const RX_OVERRUN: u32 = 0xFFFF_FFFE;
pub const RX_FRAMING: u32 = 0xFFFF_FFFD;
pub const RX_NOISE: u32 = 0xFFFF_FFFC;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// No OSR in OSR_MIN..=OSR_MAX and SBR in 1..=SBR_MAX gives the baud exactly.
    Inexact,
}

// ───────────────────── baud (exact or nothing) ─────────────────────

/// The SBR for one OSR, if it is exact and in range.
#[inline]
pub fn sbr_for(clk_hz: u32, baud: u32, osr: u32) -> Option<u32> {
    // 32-bit arithmetic: a divisor that overflows u32 exceeds any u32 clock, so no
    // SBR >= 1 exists for it and None is the exact answer.
    let Some(d) = osr.checked_add(1).and_then(|r| r.checked_mul(baud)) else {
        return None;
    };
    if d == 0 || clk_hz % d != 0 {
        return None;
    }
    let sbr = clk_hz / d;
    if sbr >= 1 && sbr <= SBR_MAX {
        Some(sbr)
    } else {
        None
    }
}

/// (OSR, SBR) with baud = clk / ((OSR + 1) * SBR) exactly, preferring the
/// highest oversampling ratio. Inexact is a fault.
#[inline]
pub fn baud_fields(clk_hz: u32, baud: u32) -> Result<(u32, u32), Fault> {
    let mut osr = OSR_MAX;
    loop {
        if let Some(sbr) = sbr_for(clk_hz, baud, osr) {
            return Ok((osr, sbr));
        }
        if osr == OSR_MIN {
            return Err(Fault::Inexact);
        }
        osr -= 1;
    }
}

/// The BAUD register word: OSR and SBR, every other field 0 (one stop bit,
/// no BOTHEDGE, no DMA, no match).
#[inline]
pub fn baud_value(osr: u32, sbr: u32) -> u32 {
    ((osr & 0x1F) << BAUD_OSR_SHIFT) | (sbr & SBR_MAX)
}

// ───────────────────── init: gated register sequence ─────────────────────

pub const INIT_WRITES: u32 = 4;

/// The i-th write of `init` as (offset, value): CTRL = 0 (TE = RE = 0), BAUD,
/// FIFO (both FIFOs on), CTRL = TE | RE. If-chains, not a table: a dissolved
/// lookup table would be read from linear memory.
#[inline]
pub fn init_write(i: u32, baud_word: u32) -> (u32, u32) {
    if i == 0 {
        (CTRL, 0)
    } else if i == 1 {
        (BAUD, baud_word)
    } else if i == 2 {
        (FIFO, FIFO_TXFE | FIFO_RXFE)
    } else {
        (CTRL, CTRL_TE | CTRL_RE)
    }
}

/// The gating rule: BAUD and FIFO only while CTRL has TE = RE = 0; DATA only
/// while TE = 1. `ctrl` is the CTRL value last written.
#[inline]
pub fn may_write(off: u32, ctrl: u32) -> bool {
    if off == BAUD || off == FIFO {
        ctrl & (CTRL_TE | CTRL_RE) == 0
    } else if off == DATA {
        ctrl & CTRL_TE != 0
    } else {
        true
    }
}

// ───────────────────── transmit budget (non-blocking) ─────────────────────

/// How many bytes may be written now: the TX FIFO room, capped by what the frame
/// has left. `txcount` is WATER.TXCOUNT (3 bits; a value above the depth means
/// no room). 0 when the frame is done or `sent` is past `len`.
#[inline]
pub fn tx_budget(txcount: u32, sent: u32, len: u32) -> u32 {
    if sent >= len {
        return 0;
    }
    let room = TX_FIFO_DEPTH.saturating_sub(txcount & WATER_COUNT_MASK);
    let left = len - sent;
    if room < left {
        room
    } else {
        left
    }
}

// ───────────────────── receive decision ─────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RxStatus {
    Idle,
    Ready,
    Overrun,
    FramingError,
    Noise,
}

/// Overrun, then framing, then noise, then data: an error flag always wins
/// over RDRF, as in uart-thin's `usart_rx_decide`.
#[inline]
pub fn rx_decide(stat: u32) -> RxStatus {
    if stat & STAT_OR != 0 {
        RxStatus::Overrun
    } else if stat & STAT_FE != 0 {
        RxStatus::FramingError
    } else if stat & STAT_NF != 0 {
        RxStatus::Noise
    } else if stat & STAT_RDRF != 0 {
        RxStatus::Ready
    } else {
        RxStatus::Idle
    }
}

#[inline(always)]
fn rd(a: u32) -> u32 {
    read32(a)
}
#[inline(always)]
fn wr(a: u32, v: u32) {
    write32(a, v)
}

// ───────────────────── dissolve ABI ─────────────────────

/// Configure the instance at `base` for `baud` from a `clk_hz` functional clock.
/// Returns 0, or LPUART_FAULT without writing anything if the baud is inexact.
#[no_mangle]
pub extern "C" fn lpuart_init(base: u32, clk_hz: u32, baud: u32) -> u32 {
    let Ok((osr, sbr)) = baud_fields(clk_hz, baud) else {
        return LPUART_FAULT;
    };
    let w = baud_value(osr, sbr);
    let mut i = 0;
    while i < INIT_WRITES {
        let (off, v) = init_write(i, w);
        wr(base + off, v);
        i += 1;
    }
    0
}

#[no_mangle]
pub extern "C" fn lpuart_tx_budget(base: u32, sent: u32, len: u32) -> u32 {
    let txcount = (rd(base + WATER) >> WATER_TXCOUNT_SHIFT) & WATER_COUNT_MASK;
    tx_budget(txcount, sent, len)
}

#[no_mangle]
pub extern "C" fn lpuart_put(base: u32, b: u32) {
    wr(base + DATA, b & 0xFF);
}

/// One receive poll: a byte, RX_NONE, or the error sentinel (the error flag is
/// written back to clear it, since FE/NF/OR are write-1-to-clear).
#[no_mangle]
pub extern "C" fn lpuart_rx(base: u32) -> u32 {
    let s = rd(base + STAT);
    match rx_decide(s) {
        RxStatus::Ready => rd(base + DATA) & 0xFF,
        RxStatus::Idle => RX_NONE,
        RxStatus::Overrun => {
            wr(base + STAT, STAT_OR);
            RX_OVERRUN
        }
        RxStatus::FramingError => {
            wr(base + STAT, STAT_FE);
            RX_FRAMING
        }
        RxStatus::Noise => {
            wr(base + STAT, STAT_NF);
            RX_NOISE
        }
    }
}

#[cfg(not(any(kani, test)))]
struct Driver;
#[cfg(not(any(kani, test)))]
impl exports::gust::lpuart::lpuart::Guest for Driver {
    fn init(base: u32, clk_hz: u32, baud: u32) -> u32 {
        lpuart_init(base, clk_hz, baud)
    }
    fn tx_budget(base: u32, sent: u32, len: u32) -> u32 {
        lpuart_tx_budget(base, sent, len)
    }
    fn put(base: u32, b: u32) {
        lpuart_put(base, b)
    }
    fn rx(base: u32) -> u32 {
        lpuart_rx(base)
    }
}
#[cfg(not(any(kani, test)))]
export!(Driver);

// ─────────────────────────────── Kani proofs ────────────────────────────────
#[cfg(kani)]
mod kani_proofs {
    use super::*;

    /// The baud search at the IO link's 1.5 Mbaud, for EVERY clock: whatever it
    /// returns is exact with OSR in 7..=31 and SBR in 1..=8191, and a fault means no
    /// such pair exists. Never rounded. NOT proven for an arbitrary
    /// (clock, baud) pair: with both symbolic CBMC did not finish in 14 minutes (the
    /// symbolic division), and neither did `sbr_for` alone in 12. Proven: every clock
    /// at 1.5 Mbaud (here) and every baud from 24 MHz (below).
    #[kani::proof]
    #[kani::unwind(27)]
    fn baud_fields_at_1500000_exact_or_fault_for_any_clock() {
        let clk: u32 = kani::any();
        let baud: u32 = 1_500_000;
        match baud_fields(clk, baud) {
            Ok((osr, sbr)) => {
                assert!(osr >= OSR_MIN && osr <= OSR_MAX);
                assert!(sbr >= 1 && sbr <= SBR_MAX);
                assert_eq!((osr as u64 + 1) * sbr as u64 * baud as u64, clk as u64);
            }
            Err(Fault::Inexact) => {
                let (o, s): (u32, u32) = (kani::any(), kani::any());
                kani::assume(o >= OSR_MIN && o <= OSR_MAX && s >= 1 && s <= SBR_MAX);
                assert!((o as u64 + 1) * s as u64 * baud as u64 != clk as u64);
            }
        }
    }

    /// The same search from a 24 MHz clock, for EVERY baud: exact or fault.
    #[kani::proof]
    #[kani::unwind(27)]
    fn baud_fields_at_24mhz_exact_or_fault_for_any_baud() {
        let clk: u32 = 24_000_000;
        let baud: u32 = kani::any();
        match baud_fields(clk, baud) {
            Ok((osr, sbr)) => {
                assert!(osr >= OSR_MIN && osr <= OSR_MAX);
                assert!(sbr >= 1 && sbr <= SBR_MAX);
                assert_eq!((osr as u64 + 1) * sbr as u64 * baud as u64, clk as u64);
            }
            Err(Fault::Inexact) => {
                let (o, s): (u32, u32) = (kani::any(), kani::any());
                kani::assume(o >= OSR_MIN && o <= OSR_MAX && s >= 1 && s <= SBR_MAX);
                assert!((o as u64 + 1) * s as u64 * baud as u64 != clk as u64);
            }
        }
    }

    /// The IO link as the board port programs it: 1.5 Mbaud from the 48 MHz LPUART6
    /// clock root (SYS_PLL2 / 11, targets/reference/rt1176.board.tsv). The search
    /// picks the highest oversampling: OSR = 31, SBR = 1, (OSR + 1) * SBR = 32, zero
    /// remainder. Holds for the hardware only if gale's clock bring-up programs the
    /// same mux and divider; that is not a reset default.
    #[kani::proof]
    #[kani::unwind(27)]
    fn io_link_1500000_from_48mhz_is_osr31_sbr1() {
        let r = baud_fields(48_000_000, 1_500_000);
        assert_eq!(r, Ok((31, 1)));
        let (osr, sbr) = r.unwrap();
        assert!(osr >= OSR_MIN && osr <= OSR_MAX);
        assert_eq!((osr + 1) * sbr, 32);
        assert_eq!((osr + 1) * sbr * 1_500_000, 48_000_000);
        let w = baud_value(osr, sbr);
        assert_eq!((w >> 24, w & SBR_MAX), (31, 1));
    }

    /// PLANTED (must fail, and does): a 46 MHz clock cannot make 1.5 Mbaud exactly
    /// (46e6 / 1.5e6 is not an integer), so the search faults and the unwrap panics.
    #[kani::proof]
    #[kani::unwind(27)]
    #[kani::should_panic]
    fn planted_1500000_from_46mhz_is_rejected() {
        let _ = baud_fields(46_000_000, 1_500_000).unwrap();
    }

    /// The IO link's rate: 1.5 Mbaud from a 24 MHz clock is OSR = 15, SBR = 1, with
    /// zero remainder. (Arithmetic only; a second clock, not the one the port programs.)
    #[kani::proof]
    #[kani::unwind(27)]
    fn io_link_1500000_from_24mhz_is_osr15_sbr1() {
        assert_eq!(baud_fields(24_000_000, 1_500_000), Ok((15, 1)));
        let w = baud_value(15, 1);
        assert_eq!(w >> 24, 15);
        assert_eq!(w & SBR_MAX, 1);
    }

    /// BAUD and FIFO are written only while TE = RE = 0; the last write enables
    /// both; no DATA write happens during init.
    #[kani::proof]
    #[kani::unwind(6)]
    fn init_writes_baud_only_while_disabled() {
        let w: u32 = kani::any();
        let mut ctrl: u32 = kani::any(); // whatever CTRL held before init
        let mut i = 0;
        let mut baud_written = false;
        while i < INIT_WRITES {
            let (off, v) = init_write(i, w);
            assert!(off != DATA);
            if off == BAUD || off == FIFO {
                assert!(may_write(off, ctrl));
            }
            if off == BAUD {
                assert_eq!(v, w);
                baud_written = true;
            }
            if off == CTRL {
                // the enabling write comes only after BAUD
                assert!(v & (CTRL_TE | CTRL_RE) == 0 || baud_written);
                ctrl = v;
            }
            i += 1;
        }
        assert_eq!(ctrl & (CTRL_TE | CTRL_RE), CTRL_TE | CTRL_RE);
        assert!(may_write(DATA, ctrl));
    }

    /// The transmit budget never exceeds the FIFO room or the frame's remainder,
    /// and is non-zero whenever there is room and bytes left (no needless wait).
    #[kani::proof]
    fn tx_budget_within_room_and_frame() {
        let (txc, sent, len): (u32, u32, u32) = (kani::any(), kani::any(), kani::any());
        let n = tx_budget(txc, sent, len);
        let room = TX_FIFO_DEPTH.saturating_sub(txc & 0b111);
        assert!(n <= room);
        if sent >= len {
            assert_eq!(n, 0);
        } else {
            assert!(n <= len - sent);
            if room > 0 {
                assert!(n > 0);
            }
        }
    }

    /// A 12-byte frame under any sequence of TXCOUNT readings: bytes go out in
    /// index order, each exactly once, never more than the FIFO room at a time;
    /// when the frame is done exactly 12 were written. Done is reachable.
    #[kani::proof]
    #[kani::unwind(26)]
    fn frame_of_12_goes_out_once_in_order() {
        const LEN: u32 = 12;
        let mut sent = 0u32;
        let mut next_index = 0u32; // the index the next written byte must have
        let mut i = 0;
        while i < 24 && sent < LEN {
            let txc: u32 = kani::any();
            let n = tx_budget(txc, sent, LEN);
            assert!(n <= TX_FIFO_DEPTH.saturating_sub(txc & 0b111));
            let mut k = 0;
            while k < n {
                // the byte written is frame[sent + k]
                assert_eq!(sent + k, next_index);
                assert!(sent + k < LEN);
                next_index += 1;
                k += 1;
            }
            sent += n;
            i += 1;
        }
        assert!(sent <= LEN);
        assert_eq!(next_index, sent);
        kani::cover!(sent == LEN);
    }

    /// Receive priority: overrun beats framing beats noise beats data.
    #[kani::proof]
    fn rx_error_priority() {
        let s: u32 = kani::any();
        let d = rx_decide(s);
        if s & STAT_OR != 0 {
            assert_eq!(d, RxStatus::Overrun);
        } else if s & STAT_FE != 0 {
            assert_eq!(d, RxStatus::FramingError);
        } else if s & STAT_NF != 0 {
            assert_eq!(d, RxStatus::Noise);
        } else if s & STAT_RDRF != 0 {
            assert_eq!(d, RxStatus::Ready);
        } else {
            assert_eq!(d, RxStatus::Idle);
        }
    }

    /// PLANTED (must fail, and does): 1.5 Mbaud from an 80 MHz clock has no exact
    /// divisor (80e6 / 1.5e6 is not an integer), so `baud_fields` faults and the
    /// unwrap panics. If the driver rounded instead, this would not panic and
    /// Kani would report the harness as failed.
    #[kani::proof]
    #[kani::unwind(27)]
    #[kani::should_panic]
    fn planted_1500000_from_80mhz_is_rejected() {
        let _ = baud_fields(80_000_000, 1_500_000).unwrap();
    }

    /// PLANTED (must fail, and does): a DATA write while TE is clear violates the
    /// gating rule.
    #[kani::proof]
    #[kani::should_panic]
    fn planted_data_write_with_te_clear_is_caught() {
        let ctrl: u32 = kani::any();
        kani::assume(ctrl & CTRL_TE == 0);
        assert!(may_write(DATA, ctrl));
    }
}

// Host tests (`cargo test`): the same literal facts as the Kani harnesses, run
// without a model checker, plus the planted 46 MHz clock.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_link_1500000_from_48mhz_is_osr31_sbr1() {
        let (osr, sbr) = baud_fields(48_000_000, 1_500_000).unwrap();
        assert_eq!((osr, sbr), (31, 1));
        assert_eq!((osr + 1) * sbr, 32);
        assert_eq!(48_000_000 % ((osr + 1) * sbr * 1_500_000), 0);
    }

    #[test]
    fn planted_1500000_from_46mhz_is_refused() {
        assert_eq!(baud_fields(46_000_000, 1_500_000), Err(Fault::Inexact));
    }

    #[test]
    fn init_writes_nothing_for_an_inexact_baud() {
        assert_eq!(lpuart_init(0x4009_0000, 46_000_000, 1_500_000), LPUART_FAULT);
        assert_eq!(lpuart_init(0x4009_0000, 48_000_000, 1_500_000), 0);
    }
}
