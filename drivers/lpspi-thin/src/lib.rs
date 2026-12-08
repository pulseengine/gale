//! gust:hal **thin-seam** RT1176 LPSPI driver (gale#572, IMU domain 2, rung 018).
//!
//! The LPSPI protocol a polled IMU burst read needs, in verified wasm: the TCR
//! command word and the CCR clock word as pure bit arithmetic, and a FIFO-aware
//! transfer state machine that decides, from one FSR read, how many bytes may be
//! pushed to the TX FIFO and popped from the RX FIFO without overrunning either.
//! It imports ONLY `gust:hal/mmio`. Nothing here waits on a status bit: every
//! export is straight-line, and the caller polls.
//!
//! Instance-agnostic: every register access is `base + offset`, and `base` is the
//! caller's. On the 6X-RT the IMU (domain 2) is on LPSPI2 with its chip select on
//! a GPIO, per the board-level source in targets/reference/rt1176.board.tsv (a
//! flight-stack board port, not the schematic). So the burst takes a `CsMode`:
//! `External` never encodes a held hardware chip select, and the embedder drives
//! the GPIO around the burst. The instance bases are in
//! targets/generated/gust_target_rt1176.rs.
//!
//! Register offsets and field positions are from the vendor SVD for the RT1176
//! CM7 core (LPSPI1; LPSPI2..6 are `derivedFrom` it), pinned in
//! targets/reference/rt1176.peripherals.tsv. The FIFO depth (16 words) is the
//! pinned devicetree's `tx-fifo-size`/`rx-fifo-size`, consistent with the SVD's
//! PARAM reset value (TXFIFO = RXFIFO = 4, i.e. 2^4).
//!
//! Build:  cargo build --release --target wasm32-unknown-unknown
//! Verify: cargo kani   (the pure config and FSM; mmio is stubbed)
#![cfg_attr(not(kani), no_std)]

#[cfg(not(kani))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

// wit-bindgen's canonical-ABI glue must link against a global allocator; this
// world is scalar-only, so nothing calls it, and a zero-state trapping allocator
// keeps the driver at 0 bytes of SRAM.
#[cfg(not(kani))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(not(kani))]
struct NoAlloc;
#[cfg(not(kani))]
unsafe impl GlobalAlloc for NoAlloc {
    unsafe fn alloc(&self, _: Layout) -> *mut u8 {
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
}
#[cfg(not(kani))]
#[global_allocator]
static ALLOC: NoAlloc = NoAlloc;

#[cfg(not(kani))]
wit_bindgen::generate!({ world: "gust:lpspi/lpspi-driver", path: ["../../wit/hal", "wit"], generate_all, disable_run_ctors_once_workaround: true });
#[cfg(not(kani))]
use crate::gust::hal::mmio::{read32, write32};

// Kani checks the pure config and FSM on the host, where no wasm bindings exist.
// No harness reaches an mmio call; a stub stands in for the import.
#[cfg(kani)]
fn read32(_addr: u32) -> u32 {
    0
}
#[cfg(kani)]
fn write32(_addr: u32, _val: u32) {}

// ── register map (offsets from an LPSPI instance base; vendor SVD, LPSPI1) ──
const CR: u32 = 0x10; // MEN bit0, RTF bit8, RRF bit9
const CFGR1: u32 = 0x24; // MASTER bit0
const CCR: u32 = 0x40; // SCKDIV[7:0] DBT[15:8] PCSSCK[23:16] SCKPCS[31:24]
const FCR: u32 = 0x58; // TXWATER[3:0] RXWATER[19:16]
const FSR: u32 = 0x5C; // TXCOUNT[4:0] RXCOUNT[20:16]
const TCR: u32 = 0x60; // the command word
const TDR: u32 = 0x64;
const RDR: u32 = 0x74;

const CR_MEN: u32 = 1 << 0;
const CR_RTF: u32 = 1 << 8; // reset (flush) TX FIFO
const CR_RRF: u32 = 1 << 9; // reset (flush) RX FIFO
const CFGR1_MASTER: u32 = 1 << 0;

// TCR fields (vendor SVD): FRAMESZ[11:0], WIDTH[17:16], TXMSK 18, RXMSK 19,
// CONTC 20, CONT 21, BYSW 22, LSBF 23, PCS[25:24], PRESCALE[29:27], CPHA 30, CPOL 31.
// Bits 12..=15 and 26 are not fields.
const TCR_FRAMESZ_MASK: u32 = 0xFFF;
const TCR_CONTC: u32 = 1 << 20;
const TCR_CONT: u32 = 1 << 21;
const TCR_PCS_SHIFT: u32 = 24;
const TCR_PRESCALE_SHIFT: u32 = 27;
const TCR_CPHA: u32 = 1 << 30;
const TCR_CPOL: u32 = 1 << 31;

const FSR_COUNT_MASK: u32 = 0x1F; // TXCOUNT and RXCOUNT are 5 bits wide
const FSR_RXCOUNT_SHIFT: u32 = 16;

/// TX and RX FIFO depth in words (pinned devicetree tx-/rx-fifo-size = 16).
pub const FIFO_DEPTH: u32 = 16;
/// Largest transfer the packed state carries (15-bit counters).
pub const MAX_LEN: u32 = (1 << 15) - 1;
/// Largest frame the 12-bit FRAMESZ field encodes (FRAMESZ = bits - 1).
pub const MAX_FRAME_BITS: u32 = 4096;

/// The all-ones fault sentinel. Never a valid TCR (bits 12..=15 and 26 are not
/// fields, so a well-formed TCR has them clear) and never a valid packed state.
pub const LPSPI_FAULT: u32 = 0xFFFF_FFFF;

// ───────────────────── pure config (table-free bit arithmetic) ─────────────────────

/// The TCR command word. `mode` is SPI mode 0..=3 (CPOL = bit 1, CPHA = bit 0),
/// `prescale` 0..=7 (divide by 2^prescale), `pcs` the chip select 0..=3, `bits`
/// the frame size 1..=4096 (FRAMESZ = bits - 1), `cont`/`contc` 0 or 1.
/// Anything out of range is LPSPI_FAULT, never masked into range.
#[inline]
pub fn tcr_value(mode: u32, prescale: u32, pcs: u32, bits: u32, cont: u32, contc: u32) -> u32 {
    if mode > 3 || prescale > 7 || pcs > 3 || bits == 0 || bits > MAX_FRAME_BITS || cont > 1 || contc > 1 {
        return LPSPI_FAULT;
    }
    let cpha = if mode & 1 != 0 { TCR_CPHA } else { 0 };
    let cpol = if mode & 2 != 0 { TCR_CPOL } else { 0 };
    let c = if cont != 0 { TCR_CONT } else { 0 };
    let cc = if contc != 0 { TCR_CONTC } else { 0 };
    cpol | cpha | (prescale << TCR_PRESCALE_SHIFT) | (pcs << TCR_PCS_SHIFT) | c | cc | (bits - 1)
}

/// The CCR clock word: SCKDIV, DBT, PCSSCK and SCKPCS, each the low 8 bits of
/// its argument. The four fields tile all 32 bits, so there is no fault value.
#[inline]
pub fn ccr_value(sckdiv: u32, dbt: u32, pcssck: u32, sckpcs: u32) -> u32 {
    (sckdiv & 0xFF) | ((dbt & 0xFF) << 8) | ((pcssck & 0xFF) << 16) | ((sckpcs & 0xFF) << 24)
}

/// How a bus frames its chip select.
///
/// On the 6X-RT the IMU's chip select is a GPIO (GPIO3_IO24 on pad GPIO_AD_25,
/// targets/reference/rt1176.board.tsv), not an LPSPI PCS, so its bus uses
/// `External`: the embedder drives that GPIO around the burst, and the driver's
/// command words never request a held hardware chip select.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CsMode {
    /// The LPSPI drives PCS[n] (n <= 3) and holds it across the burst (CONT = 1).
    HwPcs(u32),
    /// The embedder drives chip select (a GPIO). The command words carry CONT = 0,
    /// CONTC = 0 and PCS = 0. No TCR value stops the LPSPI toggling its internal
    /// PCS0 per frame; that the PCS0 pad is not routed to it is the embedder's
    /// pin-mux fact (on the 6X-RT, GPIO_AD_25 muxed as GPIO3_IO24), not the driver's.
    External,
}

/// The scalar ABI's encoding of `CsMode`: 0..=3 is HwPcs(n), CS_EXTERNAL is
/// External, anything else is not a mode.
pub const CS_EXTERNAL: u32 = 0xFF;

#[inline]
pub fn cs_mode(cs: u32) -> Option<CsMode> {
    if cs <= 3 {
        Some(CsMode::HwPcs(cs))
    } else if cs == CS_EXTERNAL {
        Some(CsMode::External)
    } else {
        None
    }
}

/// True when a command word asks the LPSPI to hold a hardware chip select
/// across frames (CONT = 1) or to continue a held one (CONTC = 1).
#[inline]
pub fn holds_hw_cs(tcr: u32) -> bool {
    tcr & (TCR_CONT | TCR_CONTC) != 0
}

/// The command word that opens an N-byte burst of 8-bit frames. HwPcs(n):
/// PCS = n, CONT = 1 (held between frames), CONTC = 0 (a new transfer).
/// External: PCS = 0, CONT = 0, CONTC = 0.
#[inline]
pub fn burst_begin_tcr(mode: u32, prescale: u32, cs: CsMode) -> u32 {
    match cs {
        CsMode::HwPcs(n) => tcr_value(mode, prescale, n, 8, 1, 0),
        CsMode::External => tcr_value(mode, prescale, 0, 8, 0, 0),
    }
}

/// The command word that closes the burst: CONT = 0, so a held PCS is released
/// after the frame in flight. External: the same word as the opening one.
#[inline]
pub fn burst_end_tcr(mode: u32, prescale: u32, cs: CsMode) -> u32 {
    match cs {
        CsMode::HwPcs(n) => tcr_value(mode, prescale, n, 8, 0, 0),
        CsMode::External => tcr_value(mode, prescale, 0, 8, 0, 0),
    }
}

// ───────────────────── transfer FSM ─────────────────────
//
// `to_push` bytes are still to be written to TDR; `to_pop` are still to be read
// from RDR. A byte pushed and not yet popped is in flight (TX FIFO, shifter or RX
// FIFO), so `to_pop - to_push` is the in-flight count, and keeping it at most
// FIFO_DEPTH means the RX FIFO can never overflow, whatever the hardware does.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Active,
    Complete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// `begin` when the bus is not Idle.
    BusBusy,
    /// `begin` with 0 bytes or more than MAX_LEN.
    BadLength,
    /// A step when no transfer is Active.
    NotActive,
    /// A state no transition produces (a corrupted scalar from the caller).
    Corrupt,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Xfer {
    pub phase: Phase,
    pub to_push: u32,
    pub to_pop: u32,
}

/// How many bytes to push and pop on this step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Plan {
    pub push: u32,
    pub pop: u32,
}

impl Xfer {
    pub const fn idle() -> Self {
        Xfer { phase: Phase::Idle, to_push: 0, to_pop: 0 }
    }
}

#[inline]
fn min(a: u32, b: u32) -> u32 {
    if a < b {
        a
    } else {
        b
    }
}

/// The states transitions produce, for a FIFO of `depth` words.
#[inline]
pub fn valid_with(x: Xfer, depth: u32) -> bool {
    match x.phase {
        Phase::Idle | Phase::Complete => x.to_push == 0 && x.to_pop == 0,
        Phase::Active => x.to_pop >= 1 && x.to_pop <= MAX_LEN && x.to_push <= x.to_pop && x.to_pop - x.to_push <= depth,
    }
}

#[inline]
pub fn valid(x: Xfer) -> bool {
    valid_with(x, FIFO_DEPTH)
}

/// Submit an `n`-byte transfer. Only from Idle; the bus is exclusive.
#[inline]
pub fn begin(x: Xfer, n: u32) -> Result<Xfer, Fault> {
    if x.phase != Phase::Idle {
        return Err(Fault::BusBusy);
    }
    if n == 0 || n > MAX_LEN {
        return Err(Fault::BadLength);
    }
    Ok(Xfer { phase: Phase::Active, to_push: n, to_pop: n })
}

/// The plan for one step, from an FSR value, for a FIFO of `depth` words.
/// Pops what the RX FIFO reports (never more than is in flight), then pushes
/// what both the TX FIFO room and the RX headroom allow.
#[inline]
pub fn plan_with(x: Xfer, fsr: u32, depth: u32) -> Result<Plan, Fault> {
    if x.phase != Phase::Active {
        return Err(Fault::NotActive);
    }
    if !valid_with(x, depth) {
        return Err(Fault::Corrupt);
    }
    let txc = fsr & FSR_COUNT_MASK;
    let rxc = (fsr >> FSR_RXCOUNT_SHIFT) & FSR_COUNT_MASK;
    let inflight = x.to_pop - x.to_push;
    let pop = min(rxc, inflight);
    let left = inflight - pop;
    let space = depth.saturating_sub(txc);
    let push = min(min(x.to_push, space), depth - left);
    Ok(Plan { push, pop })
}

/// Apply a step: the plan, and the state after it. Complete exactly when the
/// last byte has been popped.
#[inline]
pub fn step_with(x: Xfer, fsr: u32, depth: u32) -> Result<(Xfer, Plan), Fault> {
    let p = plan_with(x, fsr, depth)?;
    let to_push = x.to_push - p.push;
    let to_pop = x.to_pop - p.pop;
    let next = if to_pop == 0 {
        Xfer { phase: Phase::Complete, to_push: 0, to_pop: 0 }
    } else {
        Xfer { phase: Phase::Active, to_push, to_pop }
    };
    Ok((next, p))
}

#[inline]
pub fn step(x: Xfer, fsr: u32) -> Result<(Xfer, Plan), Fault> {
    step_with(x, fsr, FIFO_DEPTH)
}

/// Return the bus to Idle from any state.
#[inline]
pub const fn abort(_x: Xfer) -> Xfer {
    Xfer::idle()
}

// ── chip-select abstraction (for the burst obligation) ──
//
// The SVD's enumerated values name the semantics: CONT = 1 "continuous transfer
// is enabled", CONTC = 0 "command word for start of new transfer", CONTC = 1
// "command word for continuing transfer". Modelled: a command word that does not
// continue (CONTC = 0) ends any assertion in progress; a frame asserts the chip
// select if it is not asserted; with CONT = 0 the select is released after each
// frame. This is an abstraction of those field descriptions, not of the silicon.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cs {
    pub asserted: bool,
    pub cont: bool,
    pub assertions: u32,
}

#[inline]
pub fn cs_command(c: Cs, tcr: u32) -> Cs {
    let continuing = tcr & TCR_CONTC != 0;
    Cs { asserted: c.asserted && continuing, cont: tcr & TCR_CONT != 0, assertions: c.assertions }
}

#[inline]
pub fn cs_frame(c: Cs) -> Cs {
    let assertions = if c.asserted { c.assertions } else { c.assertions + 1 };
    Cs { asserted: c.cont, cont: c.cont, assertions }
}

// ───────────────────── dissolve ABI (scalar in, scalar out) ─────────────────────
//
// State: phase in bits 31:30, to_pop in 29:15, to_push in 14:0.
// Plan:  push in bits 7:0, pop in bits 15:8.

const PHASE_SHIFT: u32 = 30;
const POP_SHIFT: u32 = 15;
const CNT_MASK: u32 = (1 << 15) - 1;

#[inline]
fn pack(x: Xfer) -> u32 {
    let ph = match x.phase {
        Phase::Idle => 0,
        Phase::Active => 1,
        Phase::Complete => 2,
    };
    (ph << PHASE_SHIFT) | ((x.to_pop & CNT_MASK) << POP_SHIFT) | (x.to_push & CNT_MASK)
}

/// The inverse of `pack` on valid states. Phase code 3 and any state `valid`
/// rejects unpack to Corrupt, so a corrupted scalar can never drive a step.
#[inline]
fn unpack(s: u32) -> Result<Xfer, Fault> {
    let phase = match s >> PHASE_SHIFT {
        0 => Phase::Idle,
        1 => Phase::Active,
        2 => Phase::Complete,
        _ => return Err(Fault::Corrupt),
    };
    let x = Xfer { phase, to_push: s & CNT_MASK, to_pop: (s >> POP_SHIFT) & CNT_MASK };
    if valid(x) {
        Ok(x)
    } else {
        Err(Fault::Corrupt)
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

/// Bring the instance at `base` up as a master: disabled, both FIFOs flushed,
/// MASTER set, CCR written while disabled, watermarks 0, enabled, then the
/// first command word.
#[no_mangle]
pub extern "C" fn lpspi_configure(base: u32, ccr: u32, tcr: u32) {
    wr(base + CR, 0);
    wr(base + CR, CR_RTF | CR_RRF);
    wr(base + CFGR1, CFGR1_MASTER);
    wr(base + CCR, ccr);
    wr(base + FCR, 0);
    wr(base + CR, CR_MEN);
    wr(base + TCR, tcr);
}

#[no_mangle]
pub extern "C" fn lpspi_tcr_value(mode: u32, prescale: u32, pcs: u32, bits: u32, cont: u32, contc: u32) -> u32 {
    tcr_value(mode, prescale, pcs, bits, cont, contc)
}

#[no_mangle]
pub extern "C" fn lpspi_ccr_value(sckdiv: u32, dbt: u32, pcssck: u32, sckpcs: u32) -> u32 {
    ccr_value(sckdiv, dbt, pcssck, sckpcs)
}

/// The opening command word of a burst; `cs` is 0..=3 (HwPcs) or CS_EXTERNAL.
#[no_mangle]
pub extern "C" fn lpspi_burst_open_tcr(mode: u32, prescale: u32, cs: u32) -> u32 {
    match cs_mode(cs) {
        Some(c) => burst_begin_tcr(mode, prescale, c),
        None => LPSPI_FAULT,
    }
}

/// The closing command word of a burst; `cs` as for `lpspi_burst_open_tcr`.
#[no_mangle]
pub extern "C" fn lpspi_burst_close_tcr(mode: u32, prescale: u32, cs: u32) -> u32 {
    match cs_mode(cs) {
        Some(c) => burst_end_tcr(mode, prescale, c),
        None => LPSPI_FAULT,
    }
}

#[no_mangle]
pub extern "C" fn lpspi_write_tcr(base: u32, tcr: u32) {
    wr(base + TCR, tcr);
}

#[no_mangle]
pub extern "C" fn lpspi_fsr(base: u32) -> u32 {
    rd(base + FSR)
}

#[no_mangle]
pub extern "C" fn lpspi_push(base: u32, b: u32) {
    wr(base + TDR, b & 0xFF);
}

#[no_mangle]
pub extern "C" fn lpspi_pop(base: u32) -> u32 {
    rd(base + RDR) & 0xFF
}

#[no_mangle]
pub extern "C" fn lpspi_begin(state: u32, count: u32) -> u32 {
    match unpack(state).and_then(|x| begin(x, count)) {
        Ok(n) => pack(n),
        Err(_) => LPSPI_FAULT,
    }
}

#[no_mangle]
pub extern "C" fn lpspi_plan(state: u32, fsr: u32) -> u32 {
    match unpack(state).and_then(|x| plan_with(x, fsr, FIFO_DEPTH)) {
        Ok(p) => p.push | (p.pop << 8),
        Err(_) => LPSPI_FAULT,
    }
}

#[no_mangle]
pub extern "C" fn lpspi_advance(state: u32, fsr: u32) -> u32 {
    match unpack(state).and_then(|x| step(x, fsr)) {
        Ok((n, _)) => pack(n),
        Err(_) => LPSPI_FAULT,
    }
}

#[no_mangle]
pub extern "C" fn lpspi_is_complete(state: u32) -> u32 {
    matches!(unpack(state), Ok(Xfer { phase: Phase::Complete, .. })) as u32
}

#[no_mangle]
pub extern "C" fn lpspi_abort(_state: u32) -> u32 {
    pack(Xfer::idle())
}

#[cfg(not(kani))]
struct Driver;
#[cfg(not(kani))]
impl exports::gust::lpspi::lpspi::Guest for Driver {
    fn configure(base: u32, ccr: u32, tcr: u32) {
        lpspi_configure(base, ccr, tcr)
    }
    fn tcr_value(mode: u32, prescale: u32, pcs: u32, bits: u32, cont: u32, contc: u32) -> u32 {
        lpspi_tcr_value(mode, prescale, pcs, bits, cont, contc)
    }
    fn ccr_value(sckdiv: u32, dbt: u32, pcssck: u32, sckpcs: u32) -> u32 {
        lpspi_ccr_value(sckdiv, dbt, pcssck, sckpcs)
    }
    fn burst_open_tcr(mode: u32, prescale: u32, cs: u32) -> u32 {
        lpspi_burst_open_tcr(mode, prescale, cs)
    }
    fn burst_close_tcr(mode: u32, prescale: u32, cs: u32) -> u32 {
        lpspi_burst_close_tcr(mode, prescale, cs)
    }
    fn write_tcr(base: u32, tcr: u32) {
        lpspi_write_tcr(base, tcr)
    }
    fn fsr(base: u32) -> u32 {
        lpspi_fsr(base)
    }
    fn push(base: u32, b: u32) {
        lpspi_push(base, b)
    }
    fn pop(base: u32) -> u32 {
        lpspi_pop(base)
    }
    fn begin(state: u32, count: u32) -> u32 {
        lpspi_begin(state, count)
    }
    fn plan(state: u32, fsr: u32) -> u32 {
        lpspi_plan(state, fsr)
    }
    fn advance(state: u32, fsr: u32) -> u32 {
        lpspi_advance(state, fsr)
    }
    fn is_complete(state: u32) -> u32 {
        lpspi_is_complete(state)
    }
    fn abort(state: u32) -> u32 {
        lpspi_abort(state)
    }
}
#[cfg(not(kani))]
export!(Driver);

// ─────────────────────────────── Kani proofs ────────────────────────────────
#[cfg(kani)]
mod kani_proofs {
    use super::*;

    fn any_phase() -> Phase {
        match kani::any::<u8>() % 3 {
            0 => Phase::Idle,
            1 => Phase::Active,
            _ => Phase::Complete,
        }
    }
    fn any_xfer() -> Xfer {
        Xfer { phase: any_phase(), to_push: kani::any(), to_pop: kani::any() }
    }
    fn any_active_with(depth: u32) -> Xfer {
        let x = Xfer { phase: Phase::Active, to_push: kani::any(), to_pop: kani::any() };
        kani::assume(valid_with(x, depth));
        x
    }

    /// TCR: out-of-range input is FAULT; in range, every field decodes back to its
    /// input, FRAMESZ = bits - 1, PCS <= 3, the non-field bits are clear, and the
    /// result is never the fault value.
    #[kani::proof]
    fn tcr_fields_never_overlap_or_overflow() {
        let (mode, pre, pcs, bits, cont, contc): (u32, u32, u32, u32, u32, u32) =
            (kani::any(), kani::any(), kani::any(), kani::any(), kani::any(), kani::any());
        let v = tcr_value(mode, pre, pcs, bits, cont, contc);
        let in_range = mode <= 3 && pre <= 7 && pcs <= 3 && bits >= 1 && bits <= MAX_FRAME_BITS && cont <= 1 && contc <= 1;
        if !in_range {
            assert_eq!(v, LPSPI_FAULT);
            return;
        }
        assert!(v != LPSPI_FAULT);
        assert_eq!(v & TCR_FRAMESZ_MASK, bits - 1);
        assert_eq!((v >> TCR_PCS_SHIFT) & 0b11, pcs);
        assert_eq!((v >> TCR_PRESCALE_SHIFT) & 0b111, pre);
        assert_eq!((v >> 30) & 1, mode & 1); // CPHA
        assert_eq!((v >> 31) & 1, (mode >> 1) & 1); // CPOL
        assert_eq!((v >> 21) & 1, cont);
        assert_eq!((v >> 20) & 1, contc);
        // not fields: 12..=15 and 26; WIDTH/TXMSK/RXMSK/BYSW/LSBF are left 0.
        assert_eq!(v & (0xF << 12), 0);
        assert_eq!(v & (1 << 26), 0);
        assert_eq!(v & (0b1111 << 16), 0);
        assert_eq!(v & (0b11 << 22), 0);
    }

    /// CCR: each 8-bit field decodes to the low byte of its argument.
    #[kani::proof]
    fn ccr_fields_round_trip() {
        let (a, b, c, d): (u32, u32, u32, u32) = (kani::any(), kani::any(), kani::any(), kani::any());
        let v = ccr_value(a, b, c, d);
        assert_eq!(v & 0xFF, a & 0xFF);
        assert_eq!((v >> 8) & 0xFF, b & 0xFF);
        assert_eq!((v >> 16) & 0xFF, c & 0xFF);
        assert_eq!(v >> 24, d & 0xFF);
    }

    /// A 13-byte burst (the IMU's address byte and 12 data bytes) opened with
    /// CONT = 1, CONTC = 0 and closed with CONT = 0 asserts the chip select once,
    /// under the CS abstraction above, and leaves it released.
    #[kani::proof]
    #[kani::unwind(15)]
    fn burst_of_13_is_one_cs_assertion() {
        let mode: u32 = kani::any();
        let pre: u32 = kani::any();
        let pcs: u32 = kani::any();
        kani::assume(mode <= 3 && pre <= 7 && pcs <= 3);
        let open = burst_begin_tcr(mode, pre, CsMode::HwPcs(pcs));
        let close = burst_end_tcr(mode, pre, CsMode::HwPcs(pcs));
        assert!(open != LPSPI_FAULT && close != LPSPI_FAULT);
        let mut c = cs_command(Cs { asserted: false, cont: false, assertions: 0 }, open);
        let mut i = 0;
        while i < 13 {
            c = cs_frame(c);
            i += 1;
        }
        c = cs_command(c, close);
        assert_eq!(c.assertions, 1);
        assert!(!c.asserted);
        // Control: the same 13 frames without CONT assert it 13 times.
        let mut d = cs_command(Cs { asserted: false, cont: false, assertions: 0 }, close);
        let mut j = 0;
        while j < 13 {
            d = cs_frame(d);
            j += 1;
        }
        assert_eq!(d.assertions, 13);
    }

    /// Exclusive bus: `begin` succeeds only from Idle with 1..=MAX_LEN bytes; on
    /// an Active (or Complete) bus it is BusBusy, and the packed ABI then returns
    /// the fault value, not a new state.
    #[kani::proof]
    fn begin_while_active_is_busbusy() {
        let x = any_xfer();
        let n: u32 = kani::any();
        match begin(x, n) {
            Ok(y) => {
                assert_eq!(x.phase, Phase::Idle);
                assert!(n >= 1 && n <= MAX_LEN);
                assert_eq!(y, Xfer { phase: Phase::Active, to_push: n, to_pop: n });
            }
            Err(f) => {
                if x.phase != Phase::Idle {
                    assert_eq!(f, Fault::BusBusy);
                } else {
                    assert_eq!(f, Fault::BadLength);
                }
            }
        }
        let a = any_active_with(FIFO_DEPTH);
        assert_eq!(lpspi_begin(pack(a), n), LPSPI_FAULT);
    }

    /// No lost byte, one step from any valid Active state and any FSR: the plan
    /// pops no more than the RX FIFO reports and no more than is in flight;
    /// pushes no more than the TX FIFO has room for or the transfer has left;
    /// in flight after the step is at most FIFO_DEPTH; the remaining count
    /// (to_push + to_pop) drops by exactly push + pop, and by at least one
    /// whenever the FSR reports a received byte or TX room with RX headroom;
    /// Complete iff the last byte was popped.
    #[kani::proof]
    fn step_keeps_inflight_within_fifo_and_makes_progress() {
        let x = any_active_with(FIFO_DEPTH);
        let fsr: u32 = kani::any();
        let (y, p) = step(x, fsr).unwrap();
        let txc = fsr & 0x1F;
        let rxc = (fsr >> 16) & 0x1F;
        let inflight = x.to_pop - x.to_push;
        assert!(p.pop <= rxc && p.pop <= inflight);
        assert!(p.push <= x.to_push && p.push <= FIFO_DEPTH.saturating_sub(txc));
        assert!(inflight - p.pop + p.push <= FIFO_DEPTH);
        assert!(valid(y));
        let before = x.to_push + x.to_pop;
        let after = y.to_push + y.to_pop;
        assert_eq!(before - after, p.push + p.pop);
        let can_pop = rxc > 0 && inflight > 0;
        let can_push = x.to_push > 0 && txc < FIFO_DEPTH && inflight < FIFO_DEPTH;
        if can_pop || can_push {
            assert!(after < before);
        }
        assert_eq!(y.phase == Phase::Complete, x.to_pop == p.pop);
    }

    /// The step is total: for ANY state (including corrupted ones) and any FSR it
    /// returns a value, never panics or overflows; corrupted Active states are
    /// Corrupt, and non-Active states are NotActive.
    #[kani::proof]
    fn step_is_total_over_any_state_and_fsr() {
        let x = any_xfer();
        let fsr: u32 = kani::any();
        match step(x, fsr) {
            Ok(_) => assert!(x.phase == Phase::Active && valid(x)),
            Err(Fault::NotActive) => assert!(x.phase != Phase::Active),
            Err(Fault::Corrupt) => assert!(x.phase == Phase::Active && !valid(x)),
            Err(_) => panic!("step returns only NotActive or Corrupt"),
        }
        let s: u32 = kani::any();
        let _ = lpspi_advance(s, fsr);
        let _ = lpspi_plan(s, fsr);
        let _ = lpspi_is_complete(s);
    }

    /// A 13-byte transfer under an arbitrary FSR sequence (the hardware's answers
    /// are not trusted): at every step pushed - popped <= FIFO_DEPTH, and when it
    /// completes exactly 13 were pushed and 13 popped. Completion is reachable.
    #[kani::proof]
    #[kani::unwind(31)]
    fn run_of_13_completes_with_exactly_13() {
        let mut x = begin(Xfer::idle(), 13).unwrap();
        let (mut pushed, mut popped) = (0u32, 0u32);
        let mut i = 0;
        while i < 30 && x.phase == Phase::Active {
            let (y, p) = step(x, kani::any()).unwrap();
            pushed += p.push;
            popped += p.pop;
            assert!(popped <= pushed && pushed - popped <= FIFO_DEPTH);
            assert!(pushed <= 13);
            x = y;
            i += 1;
        }
        if x.phase == Phase::Complete {
            assert_eq!((pushed, popped), (13, 13));
        } else {
            assert_eq!(x.to_pop, 13 - popped);
            assert_eq!(x.to_push, 13 - pushed);
        }
        kani::cover!(x.phase == Phase::Complete);
    }

    /// The packed scalar carries every valid state losslessly; anything else
    /// unpacks to Corrupt.
    #[kani::proof]
    fn pack_round_trips_valid_states() {
        let x = any_xfer();
        if valid(x) {
            assert_eq!(unpack(pack(x)), Ok(x));
        }
        let s: u32 = kani::any();
        if let Ok(y) = unpack(s) {
            assert!(valid(y));
            assert_eq!(pack(y), s);
        }
    }

    /// External chip select: for every mode and prescale, neither command word of
    /// the burst holds a hardware chip select (CONT = CONTC = 0) and both select
    /// PCS0; under the CS abstraction no assertion outlives a frame, so the
    /// embedder's GPIO is the only thing framing the burst. Through the scalar ABI
    /// too, and a cs value that is neither 0..=3 nor CS_EXTERNAL is the fault value.
    #[kani::proof]
    #[kani::unwind(15)]
    fn external_cs_never_encodes_a_held_pcs() {
        let mode: u32 = kani::any();
        let pre: u32 = kani::any();
        kani::assume(mode <= 3 && pre <= 7);
        let open = burst_begin_tcr(mode, pre, CsMode::External);
        let close = burst_end_tcr(mode, pre, CsMode::External);
        for w in [open, close] {
            assert!(w != LPSPI_FAULT);
            assert!(!holds_hw_cs(w));
            assert_eq!((w >> TCR_PCS_SHIFT) & 0b11, 0);
        }
        assert_eq!(lpspi_burst_open_tcr(mode, pre, CS_EXTERNAL), open);
        assert_eq!(lpspi_burst_close_tcr(mode, pre, CS_EXTERNAL), close);
        let mut c = cs_command(Cs { asserted: false, cont: false, assertions: 0 }, open);
        let mut i = 0;
        while i < 13 {
            c = cs_frame(c);
            assert!(!c.asserted); // released after every frame: nothing held
            i += 1;
        }
        // HwPcs, by contrast, holds it: the opening word of a HwPcs burst does.
        let n: u32 = kani::any();
        kani::assume(n <= 3);
        assert!(holds_hw_cs(burst_begin_tcr(mode, pre, CsMode::HwPcs(n))));
        let bad: u32 = kani::any();
        kani::assume(bad > 3 && bad != CS_EXTERNAL);
        assert_eq!(lpspi_burst_open_tcr(mode, pre, bad), LPSPI_FAULT);
        assert_eq!(cs_mode(bad), None);
    }

    /// The planted mutant: an External encoder that sets CONT, as a HwPcs one does.
    fn mutant_external_begin(mode: u32, prescale: u32) -> u32 {
        tcr_value(mode, prescale, 0, 8, 1, 0)
    }

    /// PLANTED (must fail, and does): the mutant encoder holds a hardware chip
    /// select for an External bus, so the `holds_hw_cs` assertion fails;
    /// `should_panic` makes that the expected verdict.
    #[kani::proof]
    #[kani::should_panic]
    fn planted_external_cs_with_cont_is_caught() {
        let mode: u32 = kani::any();
        let pre: u32 = kani::any();
        kani::assume(mode <= 3 && pre <= 7);
        assert!(!holds_hw_cs(mutant_external_begin(mode, pre)));
    }

    /// PLANTED (must fail, and does): the same step with the FIFO bound off by one
    /// (depth 17). The in-flight bound of 16 is then violated, so this harness
    /// panics; `should_panic` makes that the expected verdict. If the FSM stopped
    /// depending on the bound, this harness would pass its asserts and Kani would
    /// report it as a failure.
    #[kani::proof]
    #[kani::should_panic]
    fn planted_fifo_bound_off_by_one_is_caught() {
        let x = any_active_with(FIFO_DEPTH + 1);
        let (y, _) = step_with(x, kani::any(), FIFO_DEPTH + 1).unwrap();
        assert!(y.to_pop - y.to_push <= FIFO_DEPTH);
    }
}
