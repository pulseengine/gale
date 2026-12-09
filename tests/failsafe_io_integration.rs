//! Host vectors for the F100 failsafe IO core (gale#573): IO-link frames (px4io
//! header + CRC-8), SBUS frames, and trip/re-arm sequences through the public API.
//!
//! The CRC bytes below (0xBA, 0xA5, 0x90) were computed outside this crate with an
//! independent bitwise CRC-8 (poly 0x07, init 0, MSB first, byte 1 taken as 0);
//! the "123456789" -> 0xF4 check value is the published CRC-8/SMBUS check.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use gale::failsafe_io::*;

/// A frame with the given widths and the given CRC byte (header 0x44 / 54 / 0).
fn frame(widths: [u16; 4], crc: u8) -> [u8; 12] {
    let mut f = [0x44u8, crc, 54, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for (i, w) in widths.iter().enumerate() {
        let b = w.to_le_bytes();
        f[4 + 2 * i] = b[0];
        f[5 + 2 * i] = b[1];
    }
    f
}

/// A frame with a CRC computed by the crate (for rejection tests where only one
/// field differs from a valid frame).
fn sealed(mut f: [u8; 12]) -> [u8; 12] {
    f[1] = iolink_crc(&f);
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
fn decided_values_are_literal() {
    assert_eq!(IOLINK_TIMEOUT_TICKS, 20);
    assert_eq!(RC_TIMEOUT_TICKS, 500);
    assert_eq!(DISARMED, 0);
    assert_eq!(VSERVO_BROWNOUT_MV_UNMEASURED, None);
    assert_eq!(IOLINK_COUNT_CODE, 0x44);
    assert_eq!(IOLINK_PAGE_DIRECT_PWM, 54);
}

#[test]
fn crc8_check_value() {
    let mut c = 0u8;
    for b in b"123456789" {
        c = crc8_update(c, *b);
    }
    assert_eq!(c, 0xF4);
}

#[test]
fn iolink_known_good_crc_vectors() {
    assert_eq!(iolink_decode(&frame([1000, 1500, 2000, 0], 0xBA)), Some([1000, 1500, 2000, 0]));
    assert_eq!(iolink_decode(&frame([1200; 4], 0xA5)), Some([1200; 4]));
    assert_eq!(iolink_decode(&frame([0; 4], 0x90)), Some([0; 4]));
    // The crate's CRC agrees with the independently computed bytes.
    assert_eq!(iolink_crc(&frame([1000, 1500, 2000, 0], 0)), 0xBA);
    // The CRC field's own value does not enter the CRC.
    assert_eq!(iolink_crc(&frame([1200; 4], 0x5A)), 0xA5);
}

#[test]
fn iolink_rejects_wrong_crc() {
    for bad in [0x00u8, 0xBB, 0xB9, 0x45] {
        assert_eq!(iolink_decode(&frame([1000, 1500, 2000, 0], bad)), None, "crc {bad:#x}");
    }
}

#[test]
fn iolink_rejects_each_header_rule() {
    let good = frame([1500; 4], 0);
    assert!(iolink_decode(&sealed(good)).is_some());
    let cases: [(usize, u8); 6] = [
        (0, 0x43), // count 3
        (0, 0x45), // count 5
        (0, 0x04), // code 0x00
        (0, 0xC4), // code 0xC0
        (2, 55),   // page
        (3, 1),    // offset
    ];
    for (idx, v) in cases {
        let mut f = good;
        f[idx] = v;
        assert_eq!(iolink_decode(&sealed(f)), None, "byte {idx} = {v:#x}");
    }
}

#[test]
fn iolink_rejects_whole_frame_on_one_out_of_range_width() {
    for bad in [1, 999, 2001, 0xFFFF] {
        for ch in 0..4 {
            let mut w = [1500u16; 4];
            w[ch] = bad;
            assert_eq!(iolink_decode(&sealed(frame(w, 0))), None, "width {bad} on channel {ch}");
        }
    }
}

#[test]
fn iolink_byte_order_is_little_endian() {
    let f = sealed(frame([1500; 4], 0));
    assert_eq!(&f[4..6], &[0xDC, 0x05]);
    let mut g = f;
    g.swap(4, 5); // 0xDC05 = 56325: out of range
    assert_eq!(iolink_decode(&sealed(g)), None);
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
    assert!(sbus_frame_ok(&sbus(SBUS_FLAG_FRAME_LOST)));
    assert!(!sbus_refreshes(&sbus(SBUS_FLAG_FRAME_LOST)));
    assert!(!sbus_refreshes(&sbus(SBUS_FLAG_FAILSAFE)));
    assert!(!sbus_refreshes(&sbus(0x0C)));
    assert!(sbus_refreshes(&sbus(0x03)));
}

#[test]
fn boots_tripped_and_outputs_disarmed() {
    let t = boot_state();
    assert_eq!(t.state, TripState::Tripped);
    assert_eq!(output(t.state, [1500; 4]), [DISARMED; 4]);
    assert_eq!(boot_action(0), BootAction::DisarmOutputs);
    assert_eq!(boot_action(1), BootAction::StartIwdg);
    assert_eq!(boot_action(2), BootAction::InitInputs);
    assert_eq!(boot_action(BOOT_STEPS), BootAction::EnterLoop);
    assert_eq!(boot_action(u32::MAX), BootAction::EnterLoop);
}

#[test]
fn rearm_needs_a_rising_edge_and_health() {
    let thr = VSERVO_BROWNOUT_MV_UNMEASURED;
    // A request already high at boot is not an edge.
    let t = step(boot_state(), healthy_inputs(true), thr);
    assert_eq!(t.state, TripState::Tripped);
    // Drop, then rise: re-arms.
    let t = step(t, healthy_inputs(false), thr);
    assert_eq!(t.state, TripState::Tripped);
    let t = step(t, healthy_inputs(true), thr);
    assert_eq!(t.state, TripState::Armed);
    // An edge while unhealthy does not re-arm.
    let t0 = Trip { state: TripState::Tripped, rearm_prev: false };
    let stale = Inputs { iolink_age: 20, ..healthy_inputs(true) };
    assert_eq!(step(t0, stale, thr).state, TripState::Tripped);
}

#[test]
fn held_request_does_not_rearm_after_a_trip() {
    let thr = None;
    // Armed with the request held high, then IO-link is lost: trip.
    let t = Trip { state: TripState::Armed, rearm_prev: true };
    let lost = Inputs { iolink_age: 20, ..healthy_inputs(true) };
    let t = step(t, lost, thr);
    assert_eq!(t.state, TripState::Tripped);
    // Link back, request still held high for many ticks: stays tripped.
    let mut t = t;
    for _ in 0..1000 {
        t = step(t, healthy_inputs(true), thr);
        assert_eq!(t.state, TripState::Tripped);
    }
}

#[test]
fn iolink_loss_trips_at_20_ticks_not_19() {
    let mut t = Trip { state: TripState::Armed, rearm_prev: false };
    let mut age = 0u32;
    for tick in 1..=20u32 {
        age = next_age(age, false);
        t = step(t, Inputs { iolink_age: age, ..healthy_inputs(false) }, None);
        if tick < 20 {
            assert_eq!(t.state, TripState::Armed, "tick {tick}");
        }
    }
    assert_eq!(t.state, TripState::Tripped);
    t = step(t, healthy_inputs(false), None);
    assert_eq!(t.state, TripState::Tripped);
}

#[test]
fn rc_loss_trips_at_500_ticks() {
    let armed = Trip { state: TripState::Armed, rearm_prev: false };
    let at = Inputs { rc_age: 499, ..healthy_inputs(false) };
    assert_eq!(step(armed, at, None).state, TripState::Armed);
    let past = Inputs { rc_age: 500, ..healthy_inputs(false) };
    assert_eq!(step(armed, past, None).state, TripState::Tripped);
}

#[test]
fn brownout_trips_only_with_a_threshold() {
    let armed = Trip { state: TripState::Armed, rearm_prev: false };
    let low = Inputs { vservo_mv: 4000, ..healthy_inputs(false) };
    assert_eq!(step(armed, low, None).state, TripState::Armed);
    assert_eq!(step(armed, low, Some(4001)).state, TripState::Tripped);
    assert_eq!(step(armed, low, Some(4000)).state, TripState::Armed);
    // The fit image feeds 0 mV until the divider is measured: any threshold trips.
    let t0 = Trip { state: TripState::Tripped, rearm_prev: false };
    assert_eq!(step(t0, healthy_inputs(true), Some(1)).state, TripState::Tripped);
}

#[test]
fn age_saturates() {
    assert_eq!(next_age(u32::MAX, false), u32::MAX);
    assert_eq!(next_age(u32::MAX - 1, false), u32::MAX);
    assert_eq!(next_age(7, true), 0);
}

#[test]
fn usart_brr_exact_values() {
    // Bench: 500,000 baud on the 8 MHz reset HSI -> BRR 0x10 (USARTDIV 1.0).
    let b = usart_brr_exact(8_000_000, 500_000).unwrap();
    assert_eq!(b, 0x10);
    let (mant, frac) = (b >> 4, b & 0xF);
    assert_eq!((mant, frac), (1, 0));
    assert_eq!(8_000_000 / (16 * mant + frac), 500_000);
    assert_eq!(8_000_000 % (16 * mant + frac), 0);
    // Flight 1.5 Mbaud is not reachable on 8 MHz; it is on 24 MHz.
    assert_eq!(usart_brr_exact(8_000_000, 1_500_000), None);
    assert_eq!(usart_brr_exact(24_000_000, 1_500_000), Some(16));
    // SBUS 100 kbaud on 8 MHz.
    assert_eq!(usart_brr_exact(8_000_000, 100_000), Some(80));
    // Below mantissa 1, zero baud, over 16 bits.
    assert_eq!(usart_brr_exact(8_000_000, 600_000), None);
    assert_eq!(usart_brr_exact(8_000_000, 0), None);
    assert_eq!(usart_brr_exact(8_000_000, 100), None);
}

/// Exhaustive over every baud 1..=clock for both clocks: a returned BRR decodes
/// (mantissa = BRR >> 4, fraction = BRR & 0xF) to exactly the requested baud, and
/// None is returned exactly when no in-range exact BRR exists.
#[test]
fn usart_brr_exact_is_exact_for_every_baud() {
    for pclk in [8_000_000u32, 24_000_000] {
        for baud in 1..=pclk {
            let exact = pclk % baud == 0 && (16..=0xFFFF).contains(&(pclk / baud));
            match usart_brr_exact(pclk, baud) {
                Some(b) => {
                    assert!(exact, "{pclk} {baud}");
                    let div = 16 * (b >> 4) + (b & 0xF);
                    assert_eq!(div as u64 * baud as u64, pclk as u64, "{pclk} {baud}");
                    assert!(b >> 4 >= 1);
                }
                None => assert!(!exact, "{pclk} {baud}"),
            }
        }
    }
}
