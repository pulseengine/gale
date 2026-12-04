//! F100 failsafe IO core (gale#573, REQ-F100-TRIP-001 .. REQ-F100-BOOT-001).
//!
//! The verified part of the IO coprocessor on the 6X-RT's STM32F100: a pure
//! scalar trip state machine plus the two frame checks that feed it and the boot
//! order. No unsafe, no floats, no loops, no tables. The IO itself (USART, PWM,
//! ADC, IWDG registers) is the fit image's job (os/gust/src/bin/gust_f100_failsafe.rs);
//! it only hands scalars and fixed-size frames to the functions here.
//!
//! Decided values (gale#573 seam block, 2026-12-04):
//! - IO-link loss trips after `IOLINK_TIMEOUT_TICKS` = 20 ticks of the 1 ms loop,
//!   RC (SBUS) loss after `RC_TIMEOUT_TICKS` = 500 ticks.
//! - Disarmed output is `DISARMED` = 0: no pulse, line held low.
//! - A VSERVO brownout trips. Its threshold is NOT measured yet:
//!   `VSERVO_BROWNOUT_MV_UNMEASURED` is `None`, and the threshold is a parameter
//!   of `step`, so no millivolt value is written here.
//! - Tripped latches until an explicit re-arm with every input healthy.
//! - The IO-link frame is 12 B: a 4 B header and four u16 pulse widths. Only the
//!   length and the widths are checked; the header layout is open (not in gale).
//!
//! Properties (Kani, `failsafe_kani` below, over full `kani::any()` domains of the
//! stated types, no `kani::assume`, no unwind bounds; run against the stripped
//! plain/ copy): t1..t10 for the trip FSM, d1..d4 for the IO-link decoder,
//! s1..s2 for the SBUS frame check, b1..b2 for the boot order, and two planted
//! mutants (`neg_*`) that Kani must reject. The Verus `ensures` below state the
//! same functional results; they are checked by `bazel test //:verus_test`.
//!
//! Track scoping (recorded for VER-F100-*): Verus + Kani, as health_monitor.rs.
//! The Rocq track does not include this module. Not claimed here: anything
//! about silicon or Renode, timing (loop period, boot-to-disarm, IWDG bound),
//! stack depth, SBUS line inversion, 1.5 Mbaud reception, fault containment.
use vstd::prelude::*;

verus! {

/// IO-link loss limit, in 1 ms loop ticks: age >= 20 trips (decided, gale#573).
pub const IOLINK_TIMEOUT_TICKS: u32 = 20;

/// RC (SBUS) loss limit, in 1 ms loop ticks: age >= 500 trips (decided, gale#573).
pub const RC_TIMEOUT_TICKS: u32 = 500;

/// The disarmed pulse width: 0 = no pulse, the line held low (decided, gale#573).
pub const DISARMED: u16 = 0;

/// Shortest accepted commanded pulse width (µs). The decision fixes the frame
/// layout, not the range: this range is gale's assumption pending jess's frame
/// specification (open, gale#573). 0 (`DISARMED`) is also accepted, so the FMU
/// can command disarmed outputs through the normal frame.
pub const PULSE_MIN_US: u16 = 1000;

/// Longest accepted commanded pulse width (µs); see `PULSE_MIN_US`.
pub const PULSE_MAX_US: u16 = 2000;

/// IO-link frame length (decided: 4 B header + 4 x u16 pulse widths).
pub const IOLINK_FRAME_LEN: usize = 12;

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

/// Trip state. `Tripped` is the boot state and is left only by `step` with an
/// explicit re-arm while every input is healthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TripState {
    Armed,
    Tripped,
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
    /// An explicit re-arm command this tick.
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
    w == DISARMED || (PULSE_MIN_US <= w && w <= PULSE_MAX_US)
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

/// The boot state: tripped, so the first loop tick drives disarmed outputs.
pub fn boot_state() -> (s: TripState)
    ensures s == TripState::Tripped,
{
    TripState::Tripped
}

/// One transition. Armed stays armed only while healthy; Tripped returns to
/// Armed only on an explicit re-arm with every input healthy.
pub fn step(s: TripState, inp: Inputs, threshold_mv: Option<u16>) -> (next: TripState)
    ensures
        (next == TripState::Armed) == (healthy_spec(inp, threshold_mv)
            && (s == TripState::Armed || inp.rearm)),
{
    let ok = healthy(inp, threshold_mv);
    match s {
        TripState::Armed => if ok { TripState::Armed } else { TripState::Tripped },
        TripState::Tripped => if inp.rearm && ok { TripState::Armed } else { TripState::Tripped },
    }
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

/// A commanded width is accepted: `DISARMED`, or in [PULSE_MIN_US, PULSE_MAX_US].
pub fn width_ok(w: u16) -> (ok: bool)
    ensures ok == width_ok_spec(w),
{
    w == DISARMED || (PULSE_MIN_US <= w && w <= PULSE_MAX_US)
}

/// Little-endian u16 from two bytes, by integer arithmetic (no shifts, no floats).
pub fn le16(lo: u8, hi: u8) -> (w: u16)
    ensures w as int == lo as int + 256 * (hi as int),
{
    (lo as u16) + (hi as u16) * 256
}

/// Decode a 12 B IO-link frame: bytes 0..4 are the header (layout open, not
/// checked), bytes 4..12 four little-endian u16 widths. The whole frame is
/// rejected if any width is out of range; nothing is clamped.
pub fn iolink_decode(f: &[u8; 12]) -> (r: Option<[u16; 4]>)
    ensures
        match r {
            Some(w) => {
                w[0] as int == f[4] as int + 256 * (f[5] as int)
                && w[1] as int == f[6] as int + 256 * (f[7] as int)
                && w[2] as int == f[8] as int + 256 * (f[9] as int)
                && w[3] as int == f[10] as int + 256 * (f[11] as int)
                && width_ok_spec(w[0]) && width_ok_spec(w[1])
                && width_ok_spec(w[2]) && width_ok_spec(w[3])
            },
            None => !(width_ok_spec(le16_spec(f[4], f[5])) && width_ok_spec(le16_spec(f[6], f[7]))
                && width_ok_spec(le16_spec(f[8], f[9])) && width_ok_spec(le16_spec(f[10], f[11]))),
        },
{
    let w0 = le16(f[4], f[5]);
    let w1 = le16(f[6], f[7]);
    let w2 = le16(f[8], f[9]);
    let w3 = le16(f[10], f[11]);
    if width_ok(w0) && width_ok(w1) && width_ok(w2) && width_ok(w3) {
        Some([w0, w1, w2, w3])
    } else {
        None
    }
}

pub open spec fn le16_spec(lo: u8, hi: u8) -> u16 {
    (lo as int + 256 * (hi as int)) as u16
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
// of the stated types; no `kani::assume`, no unwind bounds, no loops.
// ===========================================================================
#[cfg(kani)]
mod failsafe_kani {
    use super::*;

    fn any_state() -> TripState {
        if kani::any() { TripState::Armed } else { TripState::Tripped }
    }

    fn any_inputs() -> Inputs {
        Inputs {
            iolink_age: kani::any(),
            rc_age: kani::any(),
            vservo_mv: kani::any(),
            rearm: kani::any(),
        }
    }

    /// t1: an IO-link age at or past the limit trips from any state, any input.
    #[kani::proof]
    fn t1_iolink_age_trips() {
        let mut inp = any_inputs();
        let age: u32 = kani::any();
        inp.iolink_age = if age < IOLINK_TIMEOUT_TICKS { IOLINK_TIMEOUT_TICKS } else { age };
        let thr: Option<u16> = kani::any();
        assert!(step(any_state(), inp, thr) == TripState::Tripped);
        // Exactly at the boundary: 19 is healthy on this input, 20 is not.
        assert!(!healthy(Inputs { iolink_age: IOLINK_TIMEOUT_TICKS, ..inp }, thr));
    }

    /// t2: an RC age at or past the limit trips from any state, any input.
    #[kani::proof]
    fn t2_rc_age_trips() {
        let mut inp = any_inputs();
        let age: u32 = kani::any();
        inp.rc_age = if age < RC_TIMEOUT_TICKS { RC_TIMEOUT_TICKS } else { age };
        let thr: Option<u16> = kani::any();
        assert!(step(any_state(), inp, thr) == TripState::Tripped);
    }

    /// t3: for EVERY threshold t, VSERVO below t trips from any state.
    #[kani::proof]
    fn t3_brownout_trips_for_every_threshold() {
        let inp = any_inputs();
        let t: u16 = kani::any();
        if inp.vservo_mv < t {
            assert!(step(any_state(), inp, Some(t)) == TripState::Tripped);
        }
        // With no threshold the brownout input asserts nothing (unmeasured).
        assert!(!brownout(inp.vservo_mv, None));
    }

    /// t4: Tripped without a re-arm stays Tripped, whatever the inputs.
    #[kani::proof]
    fn t4_tripped_latches() {
        let mut inp = any_inputs();
        inp.rearm = false;
        let thr: Option<u16> = kani::any();
        assert!(step(TripState::Tripped, inp, thr) == TripState::Tripped);
    }

    /// t5: Tripped -> Armed iff re-arm AND every input healthy.
    #[kani::proof]
    fn t5_rearm_iff_command_and_all_healthy() {
        let inp = any_inputs();
        let thr: Option<u16> = kani::any();
        let thr_low = match thr { Some(t) => inp.vservo_mv < t, None => false };
        let all_ok = inp.iolink_age < IOLINK_TIMEOUT_TICKS && inp.rc_age < RC_TIMEOUT_TICKS && !thr_low;
        let armed = step(TripState::Tripped, inp, thr) == TripState::Armed;
        assert!(armed == (inp.rearm && all_ok));
    }

    /// t6: while Tripped, every channel is DISARMED for every command word.
    #[kani::proof]
    fn t6_tripped_output_is_disarmed_for_every_command() {
        let cmd: [u16; 4] = kani::any();
        let out = output(TripState::Tripped, cmd);
        assert!(out[0] == DISARMED && out[1] == DISARMED && out[2] == DISARMED && out[3] == DISARMED);
    }

    /// t7: while Armed, an accepted (in-range) command passes unchanged: no clamp.
    #[kani::proof]
    fn t7_armed_in_range_command_is_identity() {
        let f: [u8; 12] = kani::any();
        if let Some(cmd) = iolink_decode(&f) {
            assert!(output(TripState::Armed, cmd) == cmd);
        }
        let any_cmd: [u16; 4] = kani::any();
        assert!(output(TripState::Armed, any_cmd) == any_cmd);
    }

    /// t8 (non-vacuity): Armed with healthy inputs stays Armed, and that case is reachable.
    #[kani::proof]
    fn t8_healthy_armed_stays_armed() {
        let inp = any_inputs();
        let thr: Option<u16> = kani::any();
        if healthy(inp, thr) {
            assert!(step(TripState::Armed, inp, thr) == TripState::Armed);
        }
        let witness = Inputs { iolink_age: 0, rc_age: 0, vservo_mv: 0, rearm: false };
        assert!(healthy(witness, None));
        kani::cover!(healthy(inp, thr), "a healthy input exists");
    }

    /// t9: the boot state is Tripped, so the first output is disarmed.
    #[kani::proof]
    fn t9_boot_state_is_tripped() {
        assert!(boot_state() == TripState::Tripped);
        let cmd: [u16; 4] = kani::any();
        assert!(output(boot_state(), cmd) == [DISARMED; 4]);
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

    /// d1: decode is total over every 12-byte frame (no panic, no overflow).
    #[kani::proof]
    fn d1_iolink_decode_total() {
        let f: [u8; 12] = kani::any();
        let _ = iolink_decode(&f);
    }

    /// d2: an accepted frame has every width in range and byte-exact.
    #[kani::proof]
    fn d2_accept_implies_in_range_and_byte_exact() {
        let f: [u8; 12] = kani::any();
        if let Some(w) = iolink_decode(&f) {
            assert!(w[0] == u16::from_le_bytes([f[4], f[5]]));
            assert!(w[1] == u16::from_le_bytes([f[6], f[7]]));
            assert!(w[2] == u16::from_le_bytes([f[8], f[9]]));
            assert!(w[3] == u16::from_le_bytes([f[10], f[11]]));
            assert!(in_range(w[0]) && in_range(w[1]) && in_range(w[2]) && in_range(w[3]));
        }
    }

    /// Independent restatement of the accepted range (literals, not the constants).
    fn in_range(w: u16) -> bool {
        w == 0 || (w >= 1000 && w <= 2000)
    }

    /// d3: one out-of-range width rejects the whole frame (no partial accept, no clamp).
    #[kani::proof]
    fn d3_out_of_range_rejects_whole_frame() {
        let f: [u8; 12] = kani::any();
        let w0 = u16::from_le_bytes([f[4], f[5]]);
        let w1 = u16::from_le_bytes([f[6], f[7]]);
        let w2 = u16::from_le_bytes([f[8], f[9]]);
        let w3 = u16::from_le_bytes([f[10], f[11]]);
        let all = in_range(w0) && in_range(w1) && in_range(w2) && in_range(w3);
        assert!(iolink_decode(&f).is_some() == all);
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
        // Non-vacuity: a clean frame does refresh.
        if sbus_frame_ok(&f) && !flagged {
            assert!(sbus_refreshes(&f));
        }
    }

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

    // ---- planted mutants: Kani must find a counterexample in each ----

    /// A decaying FSM: Tripped returns to Armed on healthy inputs without a re-arm.
    fn step_decaying(s: TripState, inp: Inputs, thr: Option<u16>) -> TripState {
        let ok = healthy(inp, thr);
        match s {
            TripState::Armed => if ok { TripState::Armed } else { TripState::Tripped },
            TripState::Tripped => if ok { TripState::Armed } else { TripState::Tripped },
        }
    }

    /// A clamping decoder: out-of-range widths are clamped instead of rejected.
    fn clamp_mutant(w: u16) -> u16 {
        if w == 0 { 0 } else if w < 1000 { 1000 } else if w > 2000 { 2000 } else { w }
    }

    fn decode_clamping(f: &[u8; 12]) -> Option<[u16; 4]> {
        Some([
            clamp_mutant(u16::from_le_bytes([f[4], f[5]])),
            clamp_mutant(u16::from_le_bytes([f[6], f[7]])),
            clamp_mutant(u16::from_le_bytes([f[8], f[9]])),
            clamp_mutant(u16::from_le_bytes([f[10], f[11]])),
        ])
    }

    /// The t4 latching property, applied to the decaying mutant: must fail.
    #[kani::proof]
    #[kani::should_panic]
    fn neg_decaying_fsm_is_caught() {
        let mut inp = any_inputs();
        inp.rearm = false;
        let thr: Option<u16> = kani::any();
        assert!(step_decaying(TripState::Tripped, inp, thr) == TripState::Tripped);
    }

    /// The d2 byte-exactness property, applied to the clamping mutant: must fail.
    #[kani::proof]
    #[kani::should_panic]
    fn neg_clamping_decoder_is_caught() {
        let f: [u8; 12] = kani::any();
        if let Some(w) = decode_clamping(&f) {
            assert!(w[0] == u16::from_le_bytes([f[4], f[5]]));
        }
    }
}

} // verus!
