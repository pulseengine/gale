//! gust_f100_failsafe — the F100 IO-path image, sized against the 4,096 B window (gale#573).
//!
//! A purpose build of the IO path only, not gale-nano: the verified trip FSM,
//! IO-link decoder, SBUS frame check and boot order from `gale::failsafe_io`,
//! driving the committed thin-driver objects (pwm, timer, uart, wdg, adc; build.rs
//! links them with f100-failsafe-4k.x). `cargo xtask f100-fit` builds it, reports
//! its sections and fails if its static RAM exceeds 4,096 B; the linker ASSERT
//! fails it if the statics plus the declared stack reserve do not fit the window.
//!
//! This image exists to be SIZED. Nothing here has run on silicon or Renode, and
//! it is not flashed. It is compiled by LLVM, not dissolved through synth. What it
//! does NOT settle, each open in gale#573:
//! - Pin binding on the 6X-RT: no GPIO alternate-function setup is done, so the
//!   PWM timers are not routed to pins, and "line held low" is not established.
//!   The four outputs are channel 1 of TIM1/TIM15/TIM16/TIM17 (the F100 timers
//!   with a main-output-enable), chosen for the size build only.
//! - Clock tree: the image runs on the reset clock (HSI, 8 MHz). The IO-link BRR
//!   below therefore does NOT give 1.5 Mbaud; the 24 MHz PLL setup is not here.
//! - IO-link framing: the frame is taken as the bytes received between two loop
//!   ticks (header-based sync waits for the header layout). uart-thin addresses
//!   USART1 only (no base parameter); which USART carries the IO link is open.
//! - SBUS: USART3 is read by polled register access in this file (not a verified
//!   driver); the line inverter question is open, the F100 USART cannot invert.
//! - Re-arm source: the command's origin (an IO-link header field or an RC channel)
//!   is open; the image reads REARM_REQUEST, which nothing sets, so it stays tripped.
//! - VSERVO: the ADC raw code is published in VSERVO_RAW; the divider and the
//!   brownout threshold are unmeasured, so the FSM gets 0 mV and no threshold.
//! - IWDG timeout, loop period, boot-to-disarm time and stack depth: not measured.
//! - DMA receive (proposed for the IO link at 1.5 Mbaud) is not in this image:
//!   receive is polled.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use cortex_m_rt::entry;
use gale::failsafe_io::{
    boot_action, boot_state, iolink_decode, next_age, output, sbus_refreshes, step, BootAction, Inputs,
    TripState, DISARMED, IOLINK_FRAME_LEN, SBUS_FRAME_LEN, SBUS_HEADER, VSERVO_BROWNOUT_MV_UNMEASURED,
};
use gust_armv7m::{mmio_read32 as rd, mmio_write32 as wr};
use panic_halt as _;

#[cfg(not(feature = "target-f100"))]
compile_error!("gust_f100_failsafe: build with --no-default-features --features target-f100");
#[cfg(feature = "target-f100")]
#[path = "../../../../targets/generated/gust_target_stm32f100.rs"]
#[allow(dead_code)]
mod target;
use target::{periph, ADC_BASE, IWDG_BASE, RCC_APB2ENR, TIM2_BASE};

extern "C" {
    fn pwm_configure(base: u32, state: u32, psc: u32, period: u32) -> u32;
    fn pwm_set_duty(base: u32, state: u32, duty: u32, period: u32) -> u32;
    fn pwm_start(base: u32, state: u32) -> u32;
    fn pwm_failsafe(base: u32, state: u32) -> u32;
    fn timer_init(base: u32, psc: u32, arr: u32);
    fn timer_now(base: u32) -> u32;
    fn uart_init(brr: u32);
    fn uart_rx() -> u32;
    fn wdg_unlock(base: u32, state: u32) -> u32;
    fn wdg_configure(base: u32, state: u32, prescaler: u32, reload: u32) -> u32;
    fn wdg_lock(state: u32) -> u32;
    fn wdg_start(base: u32, state: u32) -> u32;
    fn wdg_refresh(base: u32, state: u32) -> u32;
    fn adc_enable(base: u32, state: u32, channel: u32, cr2_extra: u32) -> u32;
    fn adc_configure(base: u32, channel: u32, sample_code: u32);
    fn adc_start(base: u32, state: u32, cr2_extra: u32) -> u32;
    fn adc_poll(base: u32, state: u32) -> u32;
    fn adc_read(base: u32, state: u32) -> u32;
    fn adc_sample(state: u32) -> u32;
}

/// uart-thin imports `gust:hal/irq.poll`; this image polls, so no line ever fires.
#[export_name = "poll"]
pub extern "C" fn irq_poll(_line: u32) -> u32 {
    0
}

const PWM_FAULT: u32 = 0xFFFF_FFFF;
const ADC_FAULT: u32 = 0xFFFF_FFFF;
const RX_NONE: u32 = 0xFFFF_FFFF;

/// Reset clock: HSI 8 MHz on both APB buses (no PLL setup in this image).
const PCLK_HZ: u32 = 8_000_000;
/// Timer prescaler for 1 µs ticks at PCLK_HZ (PSC + 1 divides).
const PSC_1US: u32 = PCLK_HZ / 1_000_000 - 1;
/// Loop tick, in µs of TIM2 (the decided timeouts count 1 ms ticks).
const TICK_US: u32 = 1000;
/// PWM period in µs. Not decided by jess; a size-build value (open, gale#573).
const PWM_PERIOD_US: u32 = 2500;
/// IO-link baud (decided 1.5 Mbaud); at PCLK_HZ the BRR cannot reach it (see header).
const IOLINK_BAUD: u32 = 1_500_000;
/// SBUS: 100 kbaud, 8E2 (9-bit word incl. parity, even, 2 stop bits).
const SBUS_BAUD: u32 = 100_000;
/// IWDG prescaler code and reload: gale's choice for the size build; the timeout
/// on this F100 (LSI-dependent) is NOT measured (gale#573 open question).
const IWDG_PRESCALER: u32 = 0;
const IWDG_RELOAD: u32 = 100;
/// VSERVO on PA4 = ADC1 channel 4 (gale#573: the F100's analog inputs are PA4, PA5).
const VSERVO_ADC_CH: u32 = 4;
const ADC_SAMPLE_CODE: u32 = 7;

/// The four PWM outputs (see the header: a size-build choice, not the 6X-RT binding).
const PWM_BASES: [u32; 4] = [periph::TIM1, periph::TIM15, periph::TIM16, periph::TIM17];

// RCC enable bits (RM0041). APB1ENR sits one word above APB2ENR.
const RCC_APB1ENR: u32 = RCC_APB2ENR + 4;
const APB2_IOPA: u32 = 1 << 2;
const APB2_ADC1: u32 = 1 << 9;
const APB2_TIM1: u32 = 1 << 11;
const APB2_USART1: u32 = 1 << 14;
const APB2_TIM15: u32 = 1 << 16;
const APB2_TIM16: u32 = 1 << 17;
const APB2_TIM17: u32 = 1 << 18;
const APB1_TIM2: u32 = 1 << 0;
const APB1_USART3: u32 = 1 << 18;

// USART register offsets and bits (F1 USART).
const USART_SR: u32 = 0x00;
const USART_DR: u32 = 0x04;
const USART_BRR: u32 = 0x08;
const USART_CR1: u32 = 0x0C;
const USART_CR2: u32 = 0x10;
const SR_RXNE: u32 = 1 << 5;
const SR_ERR: u32 = 0b1111; // PE | FE | NE | ORE
const CR1_UE: u32 = 1 << 13;
const CR1_M: u32 = 1 << 12;
const CR1_PCE: u32 = 1 << 10;
const CR1_RE: u32 = 1 << 2;
const CR2_STOP_2: u32 = 0b10 << 12;

/// The re-arm request. Nothing in this image sets it (its source is open), so the
/// image stays tripped; an external agent (debugger) is the only writer.
#[no_mangle]
pub static REARM_REQUEST: AtomicBool = AtomicBool::new(false);

/// The last VSERVO ADC code, published for calibration (divider unmeasured).
#[no_mangle]
pub static VSERVO_RAW: AtomicU32 = AtomicU32::new(0);

/// gale#573 negative control: with `fit-overbudget`, a 4,096 B static that the
/// loop touches (so the linker keeps it). The fit ASSERT must then fail the link.
#[cfg(feature = "fit-overbudget")]
static mut OVERBUDGET: [u8; 4096] = [0; 4096];

struct Io {
    pwm: [u32; 4],
    wdg: u32,
    adc: u32,
}

/// Write the four output widths. A driver fault latches that channel in its
/// failsafe (outputs off) and it stays there; it never resumes on its own.
fn drive(io: &mut Io, widths: [u16; 4]) {
    let mut i = 0;
    while i < 4 {
        if io.pwm[i] != PWM_FAULT {
            let next = unsafe { pwm_set_duty(PWM_BASES[i], io.pwm[i], widths[i] as u32, PWM_PERIOD_US) };
            if next == PWM_FAULT {
                io.pwm[i] = unsafe { pwm_failsafe(PWM_BASES[i], io.pwm[i]) };
                io.pwm[i] = PWM_FAULT;
            } else {
                io.pwm[i] = next;
            }
        }
        i += 1;
    }
}

/// Boot step 0: clock the timers, configure each output with duty DISARMED and
/// start it, so the first thing the outputs carry is no pulse.
fn disarm_outputs(io: &mut Io) {
    wr(RCC_APB2ENR, rd(RCC_APB2ENR) | APB2_TIM1 | APB2_TIM15 | APB2_TIM16 | APB2_TIM17);
    let mut i = 0;
    while i < 4 {
        let s1 = unsafe { pwm_configure(PWM_BASES[i], 0, PSC_1US, PWM_PERIOD_US) };
        let s2 = unsafe { pwm_set_duty(PWM_BASES[i], s1, DISARMED as u32, PWM_PERIOD_US) };
        let s3 = unsafe { pwm_start(PWM_BASES[i], s2) };
        io.pwm[i] = if s1 == PWM_FAULT || s2 == PWM_FAULT || s3 == PWM_FAULT {
            unsafe { pwm_failsafe(PWM_BASES[i], 0) };
            PWM_FAULT
        } else {
            s3
        };
        i += 1;
    }
}

/// Boot step 1: start the IWDG (irreversible), after the outputs are disarmed.
fn start_iwdg(io: &mut Io) {
    let s1 = unsafe { wdg_unlock(IWDG_BASE, 0) };
    let s2 = unsafe { wdg_configure(IWDG_BASE, s1, IWDG_PRESCALER, IWDG_RELOAD) };
    let s3 = unsafe { wdg_lock(s2) };
    io.wdg = unsafe { wdg_start(IWDG_BASE, s3) };
}

/// Boot step 2: tick timer, IO-link USART (uart-thin), SBUS USART3, VSERVO ADC.
fn init_inputs(io: &mut Io) {
    wr(RCC_APB2ENR, rd(RCC_APB2ENR) | APB2_IOPA | APB2_ADC1 | APB2_USART1);
    wr(RCC_APB1ENR, rd(RCC_APB1ENR) | APB1_TIM2 | APB1_USART3);
    unsafe { timer_init(TIM2_BASE, PSC_1US, 0xFFFF) };
    unsafe { uart_init(PCLK_HZ / IOLINK_BAUD) };
    let u3 = periph::USART3;
    wr(u3 + USART_BRR, PCLK_HZ / SBUS_BAUD);
    wr(u3 + USART_CR2, CR2_STOP_2);
    wr(u3 + USART_CR1, CR1_UE | CR1_M | CR1_PCE | CR1_RE);
    let a = unsafe { adc_enable(ADC_BASE, 0, VSERVO_ADC_CH, 0) };
    if a != ADC_FAULT {
        unsafe { adc_configure(ADC_BASE, VSERVO_ADC_CH, ADC_SAMPLE_CODE) };
    }
    io.adc = a;
}

/// One VSERVO conversion; the code is published, not converted (divider unmeasured).
fn sample_vservo(io: &mut Io) {
    if io.adc == ADC_FAULT {
        return;
    }
    let s = unsafe { adc_start(ADC_BASE, io.adc, 0) };
    let s = if s == ADC_FAULT { s } else { unsafe { adc_poll(ADC_BASE, s) } };
    let s = if s == ADC_FAULT { s } else { unsafe { adc_read(ADC_BASE, s) } };
    if s != ADC_FAULT {
        VSERVO_RAW.store(unsafe { adc_sample(s) }, Ordering::Relaxed);
    }
    io.adc = s;
}

/// One polled SBUS byte from USART3, or RX_NONE (also on a line error).
fn sbus_rx() -> u32 {
    let u3 = periph::USART3;
    let sr = rd(u3 + USART_SR);
    if sr & SR_RXNE == 0 {
        return RX_NONE;
    }
    let b = rd(u3 + USART_DR) & 0xFF;
    if sr & SR_ERR != 0 {
        RX_NONE
    } else {
        b
    }
}

#[entry]
fn main() -> ! {
    let mut io = Io { pwm: [PWM_FAULT; 4], wdg: 0, adc: ADC_FAULT };

    // Boot, in the verified order: disarm first, then the IWDG, then the inputs.
    let mut n = 0u32;
    loop {
        match boot_action(n) {
            BootAction::DisarmOutputs => disarm_outputs(&mut io),
            BootAction::StartIwdg => start_iwdg(&mut io),
            BootAction::InitInputs => init_inputs(&mut io),
            BootAction::EnterLoop => break,
        }
        n += 1;
    }

    let mut state: TripState = boot_state();
    let mut cmd: [u16; 4] = [DISARMED; 4];
    let mut iolink_age: u32 = u32::MAX;
    let mut rc_age: u32 = u32::MAX;
    let mut io_buf = [0u8; IOLINK_FRAME_LEN];
    let mut io_len = 0usize;
    let mut sbus_buf = [0u8; SBUS_FRAME_LEN];
    let mut sbus_len = 0usize;
    let mut rc_ok = false;
    let mut last = unsafe { timer_now(TIM2_BASE) };

    loop {
        // IO-link bytes (uart-thin, USART1): collected until the tick boundary.
        let b = unsafe { uart_rx() };
        if b != RX_NONE && io_len < IOLINK_FRAME_LEN {
            io_buf[io_len] = b as u8;
            io_len += 1;
        }
        // SBUS bytes: a frame starts at the header byte and is 25 bytes long.
        let s = sbus_rx();
        if s != RX_NONE && (sbus_len > 0 || s as u8 == SBUS_HEADER) {
            sbus_buf[sbus_len] = s as u8;
            sbus_len += 1;
            if sbus_len == SBUS_FRAME_LEN {
                rc_ok |= sbus_refreshes(&sbus_buf);
                sbus_len = 0;
            }
        }

        let now = unsafe { timer_now(TIM2_BASE) };
        if (now.wrapping_sub(last) & 0xFFFF) < TICK_US {
            continue;
        }
        last = (last + TICK_US) & 0xFFFF;

        // One 1 ms tick: frame checks, ages, VSERVO, trip FSM, outputs, IWDG.
        let decoded = if io_len == IOLINK_FRAME_LEN { iolink_decode(&io_buf) } else { None };
        io_len = 0;
        if let Some(c) = decoded {
            cmd = c;
        }
        iolink_age = next_age(iolink_age, decoded.is_some());
        rc_age = next_age(rc_age, rc_ok);
        rc_ok = false;
        sample_vservo(&mut io);

        let inp = Inputs { iolink_age, rc_age, vservo_mv: 0, rearm: REARM_REQUEST.load(Ordering::Relaxed) };
        state = step(state, inp, VSERVO_BROWNOUT_MV_UNMEASURED);
        if state == TripState::Tripped {
            // A re-arm must not resume a command from before the trip.
            cmd = [DISARMED; 4];
        }
        drive(&mut io, output(state, cmd));
        io.wdg = unsafe { wdg_refresh(IWDG_BASE, io.wdg) };

        #[cfg(feature = "fit-overbudget")]
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(OVERBUDGET[4095]), state as u8);
        }
    }
}
