//! F100 failsafe IO core (gale#573, REQ-F100-TRIP-001 .. REQ-F100-BOOT-001).
//!
//! The verified part of the IO coprocessor on the 6X-RT's STM32F100: a pure
//! scalar trip state machine plus the two frame checks that feed it and the boot
//! order. No unsafe, no floats, no tables, and no loops in the shipped functions.
//! The IO itself (USART, PWM, ADC, IWDG registers) is the fit image's job
//! (os/gust/src/bin/gust_f100_failsafe.rs); it only hands scalars and fixed-size
//! frames to the functions here.
//!
//! Decided values (gale#573 seam block, 2026-12-04):
//! - IO-link loss trips after `IOLINK_TIMEOUT_TICKS` = 20 ticks of the 1 ms loop,
//!   RC (SBUS) loss after `RC_TIMEOUT_TICKS` = 500 ticks.
//! - Disarmed output is `DISARMED` = 0: no pulse, line held low.
//! - A VSERVO brownout trips. Its threshold is NOT measured yet:
//!   `VSERVO_BROWNOUT_MV_UNMEASURED` is `None`, and the threshold is a parameter
//!   of `step`, so no millivolt value is written here.
//! - Tripped latches until a re-arm EVENT (the request rising from low to high)
//!   arrives while every input is healthy. A request held high across a trip
//!   never re-arms; it has to drop and rise again.
//! - The IO-link frame is 12 B (jess, abb440, px4io protocol): byte 0
//!   count_code (count 4 in the low 6 bits, code 0x40 = FMU->IO write in the top
//!   2, so 0x44), byte 1 CRC-8 (poly 0x07, init 0, no reflection, no final xor,
//!   over all 12 bytes with byte 1 taken as 0), byte 2 page 54 (DIRECT_PWM), byte
//!   3 offset 0, then four little-endian u16 pulse widths.
//! - The width range 1000..=2000 µs is PROVISIONAL (unmeasured, jess owes it).
//!
//! Properties (Kani, `failsafe_kani` below, over full `kani::any()` domains of the
//! stated types, no `kani::assume`, no unwind attributes; run against the
//! stripped plain/ copy). Planted mutants live inside the real functions, behind
//! `cfg(kani)`, and the SAME property bodies are run against them as
//! `should_panic` harnesses. The Verus `ensures` below state the functional
//! results; they are checked by `bazel test //:verus_test`.
//!
//! Track scoping (recorded for VER-F100-*): Verus + Kani, as health_monitor.rs.
//! The Rocq track does not include this module. Not claimed here: anything
//! about silicon or Renode, timing (loop period, boot-to-disarm, IWDG bound),
//! stack depth, SBUS line inversion, 1.5 Mbaud reception, fault containment.
use vstd::prelude::*;

verus! {

/// Kani-only planted mutants of the real functions (gale#573 review B4). The
/// shipped code never reads this: every use is behind `cfg(kani)`.
#[cfg(kani)]
pub mod mutant {
    use core::sync::atomic::{AtomicU8, Ordering};
    pub const NONE: u8 = 0;
    /// `step`: Tripped returns to Armed on healthy inputs without a re-arm event.
    pub const DECAYING: u8 = 1;
    /// `step`: a re-arm LEVEL (held request) re-arms, not only a rising edge.
    pub const LEVEL_REARM: u8 = 2;
    /// `iolink_decode`: out-of-range widths are clamped instead of rejected.
    pub const CLAMPING: u8 = 3;
    /// `iolink_decode`: the CRC byte is not compared.
    pub const CRC_SKIPPED: u8 = 4;
    pub static ACTIVE: AtomicU8 = AtomicU8::new(NONE);
    pub fn is(m: u8) -> bool {
        ACTIVE.load(Ordering::Relaxed) == m
    }
    pub fn set(m: u8) {
        ACTIVE.store(m, Ordering::Relaxed)
    }
}

/// IO-link loss limit, in 1 ms loop ticks: age >= 20 trips (decided, gale#573).
pub const IOLINK_TIMEOUT_TICKS: u32 = 20;

/// RC (SBUS) loss limit, in 1 ms loop ticks: age >= 500 trips (decided, gale#573).
pub const RC_TIMEOUT_TICKS: u32 = 500;

/// The disarmed pulse width: 0 = no pulse, the line held low (decided, gale#573).
pub const DISARMED: u16 = 0;

/// Shortest accepted commanded pulse width (µs). PROVISIONAL, UNMEASURED: jess
/// owes the number (gale#573); replace it only from jess's value. 0 (`DISARMED`)
/// is also accepted, so the FMU can command disarmed outputs through the frame.
pub const PULSE_MIN_US_PROVISIONAL: u16 = 1000;

/// Longest accepted commanded pulse width (µs). PROVISIONAL, UNMEASURED; see
/// `PULSE_MIN_US_PROVISIONAL`.
pub const PULSE_MAX_US_PROVISIONAL: u16 = 2000;

/// IO-link frame length (decided: 4 B header + 4 x u16 pulse widths).
pub const IOLINK_FRAME_LEN: usize = 12;
/// Header byte 0: register count (low 6 bits) must be 4.
pub const IOLINK_COUNT: u8 = 4;
/// Header byte 0: code (top 2 bits) must be 0x40, an FMU->IO write.
pub const IOLINK_CODE_WRITE: u8 = 0x40;
/// Header byte 0 of a PWM frame (code | count).
pub const IOLINK_COUNT_CODE: u8 = 0x44;
/// Header byte 2: page 54, DIRECT_PWM.
pub const IOLINK_PAGE_DIRECT_PWM: u8 = 54;
/// Header byte 3: offset 0.
pub const IOLINK_OFFSET: u8 = 0;
/// CRC-8 polynomial (x^8 + x^2 + x + 1), init 0, no reflection, no final xor.
pub const CRC8_POLY: u8 = 0x07;

/// SBUS frame length, header byte, footer byte and the two flag bits in byte 23.
pub const SBUS_FRAME_LEN: usize = 25;
pub const SBUS_HEADER: u8 = 0x0F;
pub const SBUS_FOOTER: u8 = 0x00;
pub const SBUS_FLAG_FRAME_LOST: u8 = 0x04;
pub const SBUS_FLAG_FAILSAFE: u8 = 0x08;

/// The VSERVO brownout threshold in millivolts: UNMEASURED (gale#573 open
/// question, owner jess). Never replace this with a guessed value; it becomes
/// `Some(mv)` only from jess's bench measurement.
pub const VSERVO_BROWNOUT_MV_UNMEASURED: Option<u16> = None;

/// Trip state. `Tripped` is the boot state and is left only by `step` on a
/// re-arm event while every input is healthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TripState {
    Armed,
    Tripped,
}

/// The FSM: the trip state plus the re-arm request level seen on the last
/// tick, so a re-arm needs a rising edge, never a held level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trip {
    pub state: TripState,
    pub rearm_prev: bool,
}

/// One loop tick's inputs to the trip FSM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inputs {
    /// Ticks since the last accepted IO-link frame (saturating).
    pub iolink_age: u32,
    /// Ticks since the last accepted SBUS frame (saturating).
    pub rc_age: u32,
    /// VSERVO in millivolts. The fit image passes 0 until the divider is measured,
    /// so a threshold set without a divider trips rather than passes.
    pub vservo_mv: u16,
    /// The re-arm request LEVEL this tick. Only a rising edge (low on the last
    /// tick, high now) counts as a re-arm event.
    pub rearm: bool,
}

/// The ordered boot steps. `DisarmOutputs` is first, so a reset (including an
/// IWDG reset) comes up with the outputs disarmed before anything else runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootAction {
    DisarmOutputs,
    StartIwdg,
    InitInputs,
    EnterLoop,
}

/// Number of boot steps before the loop (`boot_action(BOOT_STEPS)` is `EnterLoop`).
pub const BOOT_STEPS: u32 = 3;

pub open spec fn brownout_spec(vservo_mv: u16, threshold_mv: Option<u16>) -> bool {
    match threshold_mv {
        Some(t) => vservo_mv < t,
        None => false,
    }
}

pub open spec fn healthy_spec(inp: Inputs, threshold_mv: Option<u16>) -> bool {
    inp.iolink_age < IOLINK_TIMEOUT_TICKS
        && inp.rc_age < RC_TIMEOUT_TICKS
        && !brownout_spec(inp.vservo_mv, threshold_mv)
}

pub open spec fn width_ok_spec(w: u16) -> bool {
    w == DISARMED || (PULSE_MIN_US_PROVISIONAL <= w && w <= PULSE_MAX_US_PROVISIONAL)
}

/// VSERVO is below the brownout threshold. With no threshold (`None`) nothing is
/// asserted here; see `VSERVO_BROWNOUT_MV_UNMEASURED`.
pub fn brownout(vservo_mv: u16, threshold_mv: Option<u16>) -> (low: bool)
    ensures low == brownout_spec(vservo_mv, threshold_mv),
{
    match threshold_mv {
        Some(t) => vservo_mv < t,
        None => false,
    }
}

/// Every input is inside its limit.
pub fn healthy(inp: Inputs, threshold_mv: Option<u16>) -> (ok: bool)
    ensures ok == healthy_spec(inp, threshold_mv),
{
    inp.iolink_age < IOLINK_TIMEOUT_TICKS
        && inp.rc_age < RC_TIMEOUT_TICKS
        && !brownout(inp.vservo_mv, threshold_mv)
}

/// The boot state: tripped, with the request taken as already high, so a
/// request asserted at boot has to drop and rise before it re-arms.
pub fn boot_state() -> (t: Trip)
    ensures t.state == TripState::Tripped, t.rearm_prev,
{
    Trip { state: TripState::Tripped, rearm_prev: true }
}

/// One transition. Armed stays armed only while healthy; Tripped returns to
/// Armed only on a re-arm event (request low last tick, high now) with every
/// input healthy.
pub fn step(t: Trip, inp: Inputs, threshold_mv: Option<u16>) -> (next: Trip)
    ensures
        next.rearm_prev == inp.rearm,
        (next.state == TripState::Armed) == (healthy_spec(inp, threshold_mv)
            && (t.state == TripState::Armed || (inp.rearm && !t.rearm_prev))),
{
    let ok = healthy(inp, threshold_mv);
    let edge = inp.rearm && !t.rearm_prev;
    #[cfg(kani)]
    {
        if t.state == TripState::Tripped && crate::failsafe_io::mutant::is(crate::failsafe_io::mutant::DECAYING) {
            return Trip { state: if ok { TripState::Armed } else { TripState::Tripped }, rearm_prev: inp.rearm };
        }
        if t.state == TripState::Tripped && crate::failsafe_io::mutant::is(crate::failsafe_io::mutant::LEVEL_REARM) {
            return Trip { state: if ok && inp.rearm { TripState::Armed } else { TripState::Tripped }, rearm_prev: inp.rearm };
        }
    }
    let state = match t.state {
        TripState::Armed => if ok { TripState::Armed } else { TripState::Tripped },
        TripState::Tripped => if edge && ok { TripState::Armed } else { TripState::Tripped },
    };
    Trip { state, rearm_prev: inp.rearm }
}

/// The four output widths: the command unchanged while armed, `DISARMED` on
/// every channel while tripped. No clamp here (REQ-OS-FAILSAFE-PASSTHRU-001).
pub fn output(s: TripState, cmd: [u16; 4]) -> (out: [u16; 4])
    ensures
        s == TripState::Armed ==> out == cmd,
        s == TripState::Tripped ==> (out[0] == DISARMED && out[1] == DISARMED
            && out[2] == DISARMED && out[3] == DISARMED),
{
    match s {
        TripState::Armed => cmd,
        TripState::Tripped => [DISARMED, DISARMED, DISARMED, DISARMED],
    }
}

/// Age after one tick: 0 if a frame was accepted this tick, else one more,
/// saturating at `u32::MAX` (never wraps back to a healthy age).
pub fn next_age(age: u32, refreshed: bool) -> (a: u32)
    ensures
        refreshed ==> a == 0,
        !refreshed && age < u32::MAX ==> a == age + 1,
        !refreshed && age == u32::MAX ==> a == u32::MAX,
{
    if refreshed {
        0
    } else if age < u32::MAX {
        age + 1
    } else {
        age
    }
}

/// A commanded width is accepted: `DISARMED`, or in the provisional range.
pub fn width_ok(w: u16) -> (ok: bool)
    ensures ok == width_ok_spec(w),
{
    w == DISARMED || (PULSE_MIN_US_PROVISIONAL <= w && w <= PULSE_MAX_US_PROVISIONAL)
}

/// Little-endian u16 from two bytes, by integer arithmetic (no shifts, no floats).
pub fn le16(lo: u8, hi: u8) -> (w: u16)
    ensures w as int == lo as int + 256 * (hi as int),
{
    (lo as u16) + (hi as u16) * 256
}

pub open spec fn le16_spec(lo: u8, hi: u8) -> u16 {
    (lo as int + 256 * (hi as int)) as u16
}

// ---- CRC-8 (poly 0x07, init 0, MSB first, no reflection, no final xor) ----

pub open spec fn crc8_bit_spec(c: u8) -> u8 {
    if c & 0x80u8 != 0 { (c << 1u8) ^ CRC8_POLY } else { c << 1u8 }
}

pub open spec fn crc8_byte_spec(c: u8, b: u8) -> u8 {
    let x = c ^ b;
    crc8_bit_spec(crc8_bit_spec(crc8_bit_spec(crc8_bit_spec(
        crc8_bit_spec(crc8_bit_spec(crc8_bit_spec(crc8_bit_spec(x))))))))
}

/// The CRC of the 12 B packet with byte 1 (the CRC field) taken as 0.
pub open spec fn iolink_crc_spec(f: [u8; 12]) -> u8 {
    let c0 = crc8_byte_spec(0u8, f[0]);
    let c1 = crc8_byte_spec(c0, 0u8);
    let c2 = crc8_byte_spec(c1, f[2]);
    let c3 = crc8_byte_spec(c2, f[3]);
    let c4 = crc8_byte_spec(c3, f[4]);
    let c5 = crc8_byte_spec(c4, f[5]);
    let c6 = crc8_byte_spec(c5, f[6]);
    let c7 = crc8_byte_spec(c6, f[7]);
    let c8 = crc8_byte_spec(c7, f[8]);
    let c9 = crc8_byte_spec(c8, f[9]);
    let c10 = crc8_byte_spec(c9, f[10]);
    crc8_byte_spec(c10, f[11])
}

pub open spec fn iolink_header_ok_spec(f: [u8; 12]) -> bool {
    f[0] & 0x3Fu8 == IOLINK_COUNT
        && f[0] & 0xC0u8 == IOLINK_CODE_WRITE
        && f[1] == iolink_crc_spec(f)
        && f[2] == IOLINK_PAGE_DIRECT_PWM
        && f[3] == IOLINK_OFFSET
}

/// One CRC-8 bit step.
pub fn crc8_bit(c: u8) -> (r: u8)
    ensures r == crc8_bit_spec(c),
{
    if c & 0x80u8 != 0 { (c << 1u8) ^ CRC8_POLY } else { c << 1u8 }
}

/// Fold one byte into a running CRC-8 (eight unrolled bit steps, no loop).
pub fn crc8_update(c: u8, b: u8) -> (r: u8)
    ensures r == crc8_byte_spec(c, b),
{
    let x = c ^ b;
    let x = crc8_bit(x);
    let x = crc8_bit(x);
    let x = crc8_bit(x);
    let x = crc8_bit(x);
    let x = crc8_bit(x);
    let x = crc8_bit(x);
    let x = crc8_bit(x);
    crc8_bit(x)
}

/// The IO-link CRC: CRC-8 over the 12 B packet with byte 1 taken as 0.
pub fn iolink_crc(f: &[u8; 12]) -> (r: u8)
    ensures r == iolink_crc_spec(*f),
{
    let c = crc8_update(0u8, f[0]);
    let c = crc8_update(c, 0u8);
    let c = crc8_update(c, f[2]);
    let c = crc8_update(c, f[3]);
    let c = crc8_update(c, f[4]);
    let c = crc8_update(c, f[5]);
    let c = crc8_update(c, f[6]);
    let c = crc8_update(c, f[7]);
    let c = crc8_update(c, f[8]);
    let c = crc8_update(c, f[9]);
    let c = crc8_update(c, f[10]);
    crc8_update(c, f[11])
}

/// The 4 B header: count 4, code 0x40, CRC matches, page 54, offset 0.
pub fn iolink_header_ok(f: &[u8; 12]) -> (ok: bool)
    ensures ok == iolink_header_ok_spec(*f),
{
    let crc_ok = f[1] == iolink_crc(f);
    #[cfg(kani)]
    let crc_ok = crc_ok || crate::failsafe_io::mutant::is(crate::failsafe_io::mutant::CRC_SKIPPED);
    f[0] & 0x3Fu8 == IOLINK_COUNT
        && f[0] & 0xC0u8 == IOLINK_CODE_WRITE
        && crc_ok
        && f[2] == IOLINK_PAGE_DIRECT_PWM
        && f[3] == IOLINK_OFFSET
}

/// Decode a 12 B IO-link frame. Rejected (None) unless the header holds
/// (`iolink_header_ok`) and every width is in range; nothing is clamped.
pub fn iolink_decode(f: &[u8; 12]) -> (r: Option<[u16; 4]>)
    ensures
        r.is_some() == (iolink_header_ok_spec(*f)
            && width_ok_spec(le16_spec(f[4], f[5])) && width_ok_spec(le16_spec(f[6], f[7]))
            && width_ok_spec(le16_spec(f[8], f[9])) && width_ok_spec(le16_spec(f[10], f[11]))),
        match r {
            Some(w) => {
                w[0] as int == f[4] as int + 256 * (f[5] as int)
                && w[1] as int == f[6] as int + 256 * (f[7] as int)
                && w[2] as int == f[8] as int + 256 * (f[9] as int)
                && w[3] as int == f[10] as int + 256 * (f[11] as int)
            },
            None => true,
        },
{
    let w0 = le16(f[4], f[5]);
    let w1 = le16(f[6], f[7]);
    let w2 = le16(f[8], f[9]);
    let w3 = le16(f[10], f[11]);
    if !iolink_header_ok(f) {
        return None;
    }
    #[cfg(kani)]
    {
        if crate::failsafe_io::mutant::is(crate::failsafe_io::mutant::CLAMPING) {
            return Some([clamp_mutant(w0), clamp_mutant(w1), clamp_mutant(w2), clamp_mutant(w3)]);
        }
    }
    if width_ok(w0) && width_ok(w1) && width_ok(w2) && width_ok(w3) {
        Some([w0, w1, w2, w3])
    } else {
        None
    }
}

/// Kani-only: the CLAMPING mutant's clamp.
#[cfg(kani)]
fn clamp_mutant(w: u16) -> u16 {
    if w == 0 { 0 } else if w < 1000 { 1000 } else if w > 2000 { 2000 } else { w }
}

/// STM32F1 USART BRR for an EXACT baud rate, or None. On this part
/// USARTDIV = DIV_Mantissa + DIV_Fraction / 16 with BRR = Mantissa << 4 | Fraction
/// and baud = f_ck / (16 * USARTDIV), so f_ck / baud = 16 * Mantissa + Fraction =
/// BRR read as one integer. A rate is exact iff baud divides f_ck; the mantissa
/// must be at least 1 (BRR >= 16) and BRR fits 16 bits. Checked by Kani u2 on the
/// bench/flight literals and by an exhaustive host test over every baud for the
/// 8 MHz and 24 MHz clocks; no Verus ensures (the division facts are not stated
/// to Verus).
pub fn usart_brr_exact(pclk_hz: u32, baud: u32) -> Option<u32> {
    if baud == 0 {
        return None;
    }
    if pclk_hz % baud != 0 {
        return None;
    }
    let brr = pclk_hz / baud;
    if brr < 16 || brr > 0xFFFF {
        None
    } else {
        Some(brr)
    }
}

/// SBUS frame shape: header byte 0x0F and footer byte 0x00.
pub fn sbus_frame_ok(f: &[u8; 25]) -> (ok: bool)
    ensures ok == (f[0] == SBUS_HEADER && f[24] == SBUS_FOOTER),
{
    f[0] == SBUS_HEADER && f[24] == SBUS_FOOTER
}

/// An SBUS frame refreshes the RC age only if its shape is valid AND the
/// receiver reports neither frame-lost nor failsafe in byte 23.
pub fn sbus_refreshes(f: &[u8; 25]) -> (ok: bool)
    ensures ok == (f[0] == SBUS_HEADER && f[24] == SBUS_FOOTER
        && f[23] & (SBUS_FLAG_FRAME_LOST | SBUS_FLAG_FAILSAFE) == 0),
{
    sbus_frame_ok(f) && f[23] & (SBUS_FLAG_FRAME_LOST | SBUS_FLAG_FAILSAFE) == 0
}

/// The boot step at index `n`: disarm, then start the IWDG, then the inputs,
/// then the loop for every later index.
pub fn boot_action(n: u32) -> (a: BootAction)
    ensures
        n == 0 ==> a == BootAction::DisarmOutputs,
        n == 1 ==> a == BootAction::StartIwdg,
        n == 2 ==> a == BootAction::InitInputs,
        n >= BOOT_STEPS ==> a == BootAction::EnterLoop,
{
    if n == 0 {
        BootAction::DisarmOutputs
    } else if n == 1 {
        BootAction::StartIwdg
    } else if n == 2 {
        BootAction::InitInputs
    } else {
        BootAction::EnterLoop
    }
}

// ===========================================================================
// Kani harnesses, against the stripped plain/ copy. Full `kani::any()` domains
// of the stated types; no `kani::assume`, no unwind attributes. Each property
// is a `p_*` body; the `neg_*` harnesses run the SAME body with a planted
// mutant of the real function switched on, and must fail.
// ===========================================================================
#[cfg(kani)]
mod failsafe_kani {
    use super::*;

    fn any_state() -> TripState {
        if kani::any() { TripState::Armed } else { TripState::Tripped }
    }

    fn any_trip() -> Trip {
        Trip { state: any_state(), rearm_prev: kani::any() }
    }

    fn any_inputs() -> Inputs {
        Inputs {
            iolink_age: kani::any(),
            rc_age: kani::any(),
            vservo_mv: kani::any(),
            rearm: kani::any(),
        }
    }

    /// Independent restatement of health with the decided LITERALS (20, 500).
    fn healthy_lit(inp: Inputs, thr: Option<u16>) -> bool {
        let low = match thr { Some(t) => inp.vservo_mv < t, None => false };
        inp.iolink_age < 20 && inp.rc_age < 500 && !low
    }

    /// Independent bitwise CRC-8 reference (loops with constant bounds; a
    /// different shape from the unrolled implementation).
    fn crc8_ref(bytes: &[u8; 12]) -> u8 {
        let mut c: u8 = 0;
        let mut i = 0;
        while i < 12 {
            let b = if i == 1 { 0 } else { bytes[i] };
            let mut k = 0;
            let mut acc: u16 = (c ^ b) as u16;
            while k < 8 {
                acc <<= 1;
                if acc & 0x100 != 0 {
                    acc ^= 0x107;
                }
                k += 1;
            }
            c = acc as u8;
            i += 1;
        }
        c
    }

    /// Independent restatement of the accepted width range (literals).
    fn in_range(w: u16) -> bool {
        w == 0 || (w >= 1000 && w <= 2000)
    }

    /// Independent restatement of the header rules (literals).
    fn header_lit(f: &[u8; 12]) -> bool {
        (f[0] & 0x3F) == 4 && (f[0] & 0xC0) == 0x40 && f[1] == crc8_ref(f) && f[2] == 54 && f[3] == 0
    }

    // ---- property bodies ----

    fn p_tripped_latches() {
        let mut inp = any_inputs();
        inp.rearm = false;
        let thr: Option<u16> = kani::any();
        let t = Trip { state: TripState::Tripped, rearm_prev: kani::any() };
        assert!(step(t, inp, thr).state == TripState::Tripped);
    }

    fn p_held_rearm_never_rearms() {
        // After a trip (any step that ends Tripped with the request high), a
        // request HELD high on the next tick never re-arms, whatever the inputs.
        let t = any_trip();
        let thr: Option<u16> = kani::any();
        let mut a = any_inputs();
        a.rearm = true;
        let t1 = step(t, a, thr);
        if t1.state == TripState::Tripped {
            let mut b = any_inputs();
            b.rearm = true;
            assert!(step(t1, b, thr).state == TripState::Tripped);
        }
    }

    fn p_accept_byte_exact_in_range() {
        let f: [u8; 12] = kani::any();
        if let Some(w) = iolink_decode(&f) {
            assert!(w[0] == u16::from_le_bytes([f[4], f[5]]));
            assert!(w[1] == u16::from_le_bytes([f[6], f[7]]));
            assert!(w[2] == u16::from_le_bytes([f[8], f[9]]));
            assert!(w[3] == u16::from_le_bytes([f[10], f[11]]));
            assert!(in_range(w[0]) && in_range(w[1]) && in_range(w[2]) && in_range(w[3]));
        }
    }

    fn p_accept_iff_header_and_widths() {
        let f: [u8; 12] = kani::any();
        let all = in_range(u16::from_le_bytes([f[4], f[5]]))
            && in_range(u16::from_le_bytes([f[6], f[7]]))
            && in_range(u16::from_le_bytes([f[8], f[9]]))
            && in_range(u16::from_le_bytes([f[10], f[11]]));
        assert!(iolink_decode(&f).is_some() == (header_lit(&f) && all));
    }

    // ---- trip FSM ----

    /// t0: the decided values, pinned as literals (review B1).
    #[kani::proof]
    fn t0_decided_values_are_literal() {
        assert!(IOLINK_TIMEOUT_TICKS == 20);
        assert!(RC_TIMEOUT_TICKS == 500);
        assert!(DISARMED == 0);
        assert!(VSERVO_BROWNOUT_MV_UNMEASURED.is_none());
    }

    /// t1: an IO-link age at or past 20 trips from any state, any input.
    #[kani::proof]
    fn t1_iolink_age_trips() {
        let mut inp = any_inputs();
        let age: u32 = kani::any();
        inp.iolink_age = if age < 20 { 20 } else { age };
        let thr: Option<u16> = kani::any();
        assert!(step(any_trip(), inp, thr).state == TripState::Tripped);
        // At 19 the IO-link input alone does not trip.
        assert!(healthy(Inputs { iolink_age: 19, rc_age: 0, vservo_mv: 0, rearm: false }, None));
    }

    /// t2: an RC age at or past 500 trips from any state, any input.
    #[kani::proof]
    fn t2_rc_age_trips() {
        let mut inp = any_inputs();
        let age: u32 = kani::any();
        inp.rc_age = if age < 500 { 500 } else { age };
        let thr: Option<u16> = kani::any();
        assert!(step(any_trip(), inp, thr).state == TripState::Tripped);
        assert!(healthy(Inputs { iolink_age: 0, rc_age: 499, vservo_mv: 0, rearm: false }, None));
    }

    /// t3: for EVERY threshold t, VSERVO below t trips from any state.
    #[kani::proof]
    fn t3_brownout_trips_for_every_threshold() {
        let inp = any_inputs();
        let t: u16 = kani::any();
        if inp.vservo_mv < t {
            assert!(step(any_trip(), inp, Some(t)).state == TripState::Tripped);
        }
        assert!(!brownout(inp.vservo_mv, None));
    }

    /// t4: Tripped without a re-arm request stays Tripped, whatever the inputs.
    #[kani::proof]
    fn t4_tripped_latches() {
        p_tripped_latches();
    }

    /// t5: Tripped -> Armed iff a re-arm EDGE (low last tick, high now) AND every
    /// input healthy, restated with the literals 20 and 500.
    #[kani::proof]
    fn t5_rearm_iff_edge_and_all_healthy() {
        let inp = any_inputs();
        let thr: Option<u16> = kani::any();
        let prev: bool = kani::any();
        let t = Trip { state: TripState::Tripped, rearm_prev: prev };
        let armed = step(t, inp, thr).state == TripState::Armed;
        assert!(armed == (inp.rearm && !prev && healthy_lit(inp, thr)));
    }

    /// t5b: a re-arm request held high across a trip never re-arms (review B2).
    #[kani::proof]
    fn t5b_held_rearm_never_rearms() {
        p_held_rearm_never_rearms();
    }

    /// t6: while Tripped, every channel is DISARMED for every command word.
    #[kani::proof]
    fn t6_tripped_output_is_disarmed_for_every_command() {
        let cmd: [u16; 4] = kani::any();
        let out = output(TripState::Tripped, cmd);
        assert!(out[0] == 0 && out[1] == 0 && out[2] == 0 && out[3] == 0);
    }

    /// t7: while Armed, the command passes unchanged: no clamp.
    #[kani::proof]
    fn t7_armed_command_is_identity() {
        let any_cmd: [u16; 4] = kani::any();
        assert!(output(TripState::Armed, any_cmd) == any_cmd);
    }

    /// t8 (non-vacuity): Armed with healthy inputs stays Armed, and that case is reachable.
    #[kani::proof]
    fn t8_healthy_armed_stays_armed() {
        let inp = any_inputs();
        let thr: Option<u16> = kani::any();
        let t = Trip { state: TripState::Armed, rearm_prev: kani::any() };
        if healthy_lit(inp, thr) {
            assert!(step(t, inp, thr).state == TripState::Armed);
        }
        kani::cover!(healthy(inp, thr), "a healthy input exists");
        // A real re-arm is reachable: from boot, request low then high, healthy.
        let quiet = Inputs { iolink_age: 0, rc_age: 0, vservo_mv: 0, rearm: false };
        let t1 = step(boot_state(), quiet, None);
        let t2 = step(t1, Inputs { rearm: true, ..quiet }, None);
        assert!(t2.state == TripState::Armed);
    }

    /// t9: the boot state is Tripped, its output disarmed, and a request already
    /// high at boot is not a re-arm event.
    #[kani::proof]
    fn t9_boot_state_is_tripped() {
        assert!(boot_state().state == TripState::Tripped);
        let cmd: [u16; 4] = kani::any();
        assert!(output(boot_state().state, cmd) == [0u16; 4]);
        let mut inp = any_inputs();
        inp.rearm = true;
        assert!(step(boot_state(), inp, kani::any()).state == TripState::Tripped);
    }

    /// t10: an un-refreshed age never wraps back below its previous value.
    #[kani::proof]
    fn t10_age_saturates_never_wraps() {
        let age: u32 = kani::any();
        let a = next_age(age, false);
        assert!(a >= age);
        assert!(a == age.saturating_add(1));
        assert!(next_age(age, true) == 0);
    }

    // ---- IO-link decoder ----

    /// d1: decode is total over every 12-byte frame (no panic, no overflow).
    #[kani::proof]
    fn d1_iolink_decode_total() {
        let f: [u8; 12] = kani::any();
        let _ = iolink_decode(&f);
    }

    /// d2: an accepted frame has every width byte-exact and in range.
    #[kani::proof]
    fn d2_accept_implies_in_range_and_byte_exact() {
        p_accept_byte_exact_in_range();
    }

    /// d3: decode accepts iff every header rule holds (count 4, code 0x40, CRC,
    /// page 54, offset 0) AND every width is in range, all restated with literals
    /// and the independent CRC reference.
    #[kani::proof]
    fn d3_accept_iff_header_and_widths() {
        p_accept_iff_header_and_widths();
    }

    /// d4: a rejected frame does not refresh the IO-link age.
    #[kani::proof]
    fn d4_reject_does_not_refresh_age() {
        let f: [u8; 12] = kani::any();
        let age: u32 = kani::any();
        let a = next_age(age, iolink_decode(&f).is_some());
        if iolink_decode(&f).is_none() {
            assert!(a != 0);
            assert!(a >= age);
        }
    }

    /// d5: the unrolled CRC equals the independent bitwise reference on every
    /// 12-byte input.
    #[kani::proof]
    fn d5_crc_matches_bitwise_reference() {
        let f: [u8; 12] = kani::any();
        assert!(iolink_crc(&f) == crc8_ref(&f));
    }

    /// d6: a well-formed frame is accepted (non-vacuity of d3), and the PWM
    /// frame's count_code byte is 0x44.
    #[kani::proof]
    fn d6_wellformed_frame_is_accepted() {
        assert!(IOLINK_COUNT_CODE == 0x44 && IOLINK_PAGE_DIRECT_PWM == 54);
        let w: [u16; 4] = [0, 1000, 1500, 2000];
        let mut f = [0x44u8, 0, 54, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut i = 0;
        while i < 4 {
            let b = w[i].to_le_bytes();
            f[4 + 2 * i] = b[0];
            f[5 + 2 * i] = b[1];
            i += 1;
        }
        f[1] = crc8_ref(&f);
        assert!(iolink_decode(&f) == Some(w));
    }

    // ---- SBUS ----

    /// s1: the SBUS shape check accepts iff header 0x0F and footer 0x00.
    #[kani::proof]
    fn s1_sbus_accept_iff_header_footer() {
        let f: [u8; 25] = kani::any();
        assert!(sbus_frame_ok(&f) == (f[0] == 0x0F && f[24] == 0x00));
    }

    /// s2: a failsafe or frame-lost flag never refreshes the RC age.
    #[kani::proof]
    fn s2_failsafe_or_frame_lost_does_not_refresh_rc_age() {
        let f: [u8; 25] = kani::any();
        let age: u32 = kani::any();
        let flagged = (f[23] & 0x04) != 0 || (f[23] & 0x08) != 0;
        if flagged || !sbus_frame_ok(&f) {
            assert!(!sbus_refreshes(&f));
            assert!(next_age(age, sbus_refreshes(&f)) != 0);
        }
        if sbus_frame_ok(&f) && !flagged {
            assert!(sbus_refreshes(&f));
        }
    }

    // ---- USART baud ----

    // u1 (the BRR rule over every u32 clock and baud) was dropped from Kani: the
    // symbolic 32-bit division ran > 18 min without finishing, past the CI step's
    // 45 min budget. The rule is checked exhaustively over every baud for the 8 MHz
    // and 24 MHz clocks by tests/failsafe_io_integration.rs instead (a test, not
    // a proof).

    /// u2: the bench and flight literals: 8 MHz / 500,000 is BRR 0x10 (mantissa 1,
    /// fraction 0, USARTDIV 1.0); 8 MHz cannot give 1,500,000 exactly.
    #[kani::proof]
    fn u2_bench_and_flight_literals() {
        assert!(usart_brr_exact(8_000_000, 500_000) == Some(0x10));
        assert!(usart_brr_exact(8_000_000, 1_500_000).is_none());
        assert!(usart_brr_exact(8_000_000, 100_000) == Some(80));
        assert!(usart_brr_exact(24_000_000, 1_500_000) == Some(16));
    }

    // ---- boot ----

    /// b1: boot step 0 is the disarm.
    #[kani::proof]
    fn b1_boot_action_zero_is_disarm() {
        assert!(boot_action(0) == BootAction::DisarmOutputs);
        let n: u32 = kani::any();
        if n != 0 {
            assert!(boot_action(n) != BootAction::DisarmOutputs);
        }
    }

    /// b2: the IWDG starts at exactly one step, and it is after the disarm.
    #[kani::proof]
    fn b2_iwdg_start_after_disarm() {
        let n: u32 = kani::any();
        if boot_action(n) == BootAction::StartIwdg {
            assert!(n == 1);
            assert!(boot_action(n - 1) == BootAction::DisarmOutputs);
        }
        let m: u32 = kani::any();
        if m >= BOOT_STEPS {
            assert!(boot_action(m) == BootAction::EnterLoop);
        }
    }

    // ---- planted mutants of the REAL functions, same property bodies ----

    /// step with DECAYING: t4's body must fail.
    #[kani::proof]
    #[kani::should_panic]
    fn neg_decaying_fsm_is_caught() {
        crate::failsafe_io::mutant::set(crate::failsafe_io::mutant::DECAYING);
        p_tripped_latches();
    }

    /// step with LEVEL_REARM: t5b's body must fail.
    #[kani::proof]
    #[kani::should_panic]
    fn neg_level_rearm_is_caught() {
        crate::failsafe_io::mutant::set(crate::failsafe_io::mutant::LEVEL_REARM);
        p_held_rearm_never_rearms();
    }

    /// iolink_decode with CLAMPING: d2's body (every width) must fail.
    #[kani::proof]
    #[kani::should_panic]
    fn neg_clamping_decoder_is_caught() {
        crate::failsafe_io::mutant::set(crate::failsafe_io::mutant::CLAMPING);
        p_accept_byte_exact_in_range();
    }

    /// iolink_header_ok with CRC_SKIPPED: d3's body must fail.
    #[kani::proof]
    #[kani::should_panic]
    fn neg_crc_skipped_is_caught() {
        crate::failsafe_io::mutant::set(crate::failsafe_io::mutant::CRC_SKIPPED);
        p_accept_iff_header_and_widths();
    }
}

} // verus!
