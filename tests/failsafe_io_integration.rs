//! Host vectors for the F100 failsafe IO core (gale#573): IO-link frames, SBUS
//! frames, and short trip/re-arm sequences through the public API.
#![allow(clippy::unwrap_used)]

use gale::failsafe_io::*;

fn iolink(widths: [u16; 4]) -> [u8; 12] {
    let mut f = [0xA5u8, 0x5A, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
    for (i, w) in widths.iter().enumerate() {
        let b = w.to_le_bytes();
        f[4 + 2 * i] = b[0];
        f[5 + 2 * i] = b[1];
    }
    f
}

fn sbus(flags: u8) -> [u8; 25] {
    let mut f = [0u8; 25];
    f[0] = 0x0F;
    f[23] = flags;
    f[24] = 0x00;
    f
}

fn healthy_inputs(rearm: bool) -> Inputs {
    Inputs { iolink_age: 0, rc_age: 0, vservo_mv: 0, rearm }
}

#[test]
fn iolink_accepts_in_range_and_disarmed_widths_byte_exact() {
    let f = iolink([1000, 1500, 2000, 0]);
    assert_eq!(iolink_decode(&f), Some([1000, 1500, 2000, 0]));
}

#[test]
fn iolink_header_bytes_are_not_interpreted() {
    let mut f = iolink([1200, 1200, 1200, 1200]);
    f[0] = 0;
    f[1] = 0xFF;
    f[2] = 0x13;
    f[3] = 0x37;
    assert_eq!(iolink_decode(&f), Some([1200; 4]));
}

#[test]
fn iolink_rejects_whole_frame_on_one_out_of_range_width() {
    for bad in [1, 999, 2001, 0xFFFF] {
        for ch in 0..4 {
            let mut w = [1500u16; 4];
            w[ch] = bad;
            assert_eq!(iolink_decode(&iolink(w)), None, "width {bad} on channel {ch}");
        }
    }
}

#[test]
fn iolink_byte_order_is_little_endian() {
    // 0x05DC = 1500: low byte first.
    let mut f = iolink([1500; 4]);
    assert_eq!(&f[4..6], &[0xDC, 0x05]);
    f.swap(4, 5); // 0xDC05 = 56325: out of range
    assert_eq!(iolink_decode(&f), None);
}

#[test]
fn sbus_shape_and_flags() {
    assert!(sbus_frame_ok(&sbus(0)));
    assert!(sbus_refreshes(&sbus(0)));
    let mut bad_header = sbus(0);
    bad_header[0] = 0x0E;
    assert!(!sbus_frame_ok(&bad_header));
    assert!(!sbus_refreshes(&bad_header));
    let mut bad_footer = sbus(0);
    bad_footer[24] = 0x04;
    assert!(!sbus_frame_ok(&bad_footer));
    assert!(!sbus_refreshes(&bad_footer));
    // Shape valid, but the receiver reports frame-lost / failsafe.
    assert!(sbus_frame_ok(&sbus(SBUS_FLAG_FRAME_LOST)));
    assert!(!sbus_refreshes(&sbus(SBUS_FLAG_FRAME_LOST)));
    assert!(!sbus_refreshes(&sbus(SBUS_FLAG_FAILSAFE)));
    assert!(!sbus_refreshes(&sbus(0x0C)));
    // Digital channel bits (0x01, 0x02) do not block a refresh.
    assert!(sbus_refreshes(&sbus(0x03)));
}

#[test]
fn boots_tripped_and_outputs_disarmed() {
    let s = boot_state();
    assert_eq!(s, TripState::Tripped);
    assert_eq!(output(s, [1500; 4]), [DISARMED; 4]);
    assert_eq!(boot_action(0), BootAction::DisarmOutputs);
    assert_eq!(boot_action(1), BootAction::StartIwdg);
    assert_eq!(boot_action(2), BootAction::InitInputs);
    assert_eq!(boot_action(BOOT_STEPS), BootAction::EnterLoop);
    assert_eq!(boot_action(u32::MAX), BootAction::EnterLoop);
}

#[test]
fn rearm_needs_command_and_health() {
    let thr = VSERVO_BROWNOUT_MV_UNMEASURED;
    assert_eq!(step(TripState::Tripped, healthy_inputs(false), thr), TripState::Tripped);
    assert_eq!(step(TripState::Tripped, healthy_inputs(true), thr), TripState::Armed);
    let stale = Inputs { iolink_age: IOLINK_TIMEOUT_TICKS, ..healthy_inputs(true) };
    assert_eq!(step(TripState::Tripped, stale, thr), TripState::Tripped);
}

#[test]
fn iolink_loss_trips_at_20_ticks_not_19() {
    let thr = None;
    let mut s = TripState::Armed;
    let mut age = 0u32;
    for tick in 1..=IOLINK_TIMEOUT_TICKS {
        age = next_age(age, false);
        s = step(s, Inputs { iolink_age: age, ..healthy_inputs(false) }, thr);
        if tick < IOLINK_TIMEOUT_TICKS {
            assert_eq!(s, TripState::Armed, "tick {tick}");
        }
    }
    assert_eq!(s, TripState::Tripped);
    // A fresh frame afterwards does not re-arm on its own.
    s = step(s, healthy_inputs(false), thr);
    assert_eq!(s, TripState::Tripped);
}

#[test]
fn rc_loss_trips_at_500_ticks() {
    let at = Inputs { rc_age: RC_TIMEOUT_TICKS - 1, ..healthy_inputs(false) };
    assert_eq!(step(TripState::Armed, at, None), TripState::Armed);
    let past = Inputs { rc_age: RC_TIMEOUT_TICKS, ..healthy_inputs(false) };
    assert_eq!(step(TripState::Armed, past, None), TripState::Tripped);
}

#[test]
fn brownout_trips_only_with_a_threshold() {
    let low = Inputs { vservo_mv: 4000, ..healthy_inputs(false) };
    assert_eq!(step(TripState::Armed, low, None), TripState::Armed);
    assert_eq!(step(TripState::Armed, low, Some(4001)), TripState::Tripped);
    assert_eq!(step(TripState::Armed, low, Some(4000)), TripState::Armed);
    // The fit image feeds 0 mV until the divider is measured: any threshold trips.
    let unscaled = healthy_inputs(true);
    assert_eq!(step(TripState::Tripped, unscaled, Some(1)), TripState::Tripped);
}

#[test]
fn age_saturates() {
    assert_eq!(next_age(u32::MAX, false), u32::MAX);
    assert_eq!(next_age(u32::MAX - 1, false), u32::MAX);
    assert_eq!(next_age(7, true), 0);
}
