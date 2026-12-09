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
//!   with a main-output-enable). The flight build routes no pins; the bench
//!   variant below does, for the STM32VLDISCOVERY, not the 6X-RT.
//! - Clock tree: the image runs on the reset clock (HSI, 8 MHz). The IO-link BRR
//!   below therefore does NOT give 1.5 Mbaud; the 24 MHz PLL setup is not here.
//! - IO-link framing: a frame starts at a 0x44 byte (the PWM count_code) and is
//!   the next 12 bytes received before the loop tick; partial frames are dropped
//!   at the tick. A misaligned window is then rejected by the header and CRC-8
//!   check except by a CRC collision: once a window's header bytes happen to pass
//!   (0x44, page 54, offset 0), a random CRC byte matches with probability 1/256.
//!   uart-thin addresses USART1 only (no base parameter); which USART carries
//!   the IO link is open.
//! - SBUS: USART3 is read by polled register access in this file (not a verified
//!   driver); the line inverter question is open, the F100 USART cannot invert.
//! - Re-arm source: an owner decision pending (jess decision 4fdbf5). The image
//!   consumes REARM_REQUEST once per tick (swap to false: a one-shot), which
//!   nothing in the image sets, so it stays tripped after boot. The FSM also
//!   needs a rising edge, so even a request held high would not re-arm twice.
//! - Trip to no-pulse: on every tripped tick the image writes duty 0 and then
//!   an update event (EGR.UG), so the preloaded CCR=0 takes effect at that write
//!   instead of at the end of the running PWM period (pwm-thin enables CCR
//!   preload). The output is low from that write on, in the tick that decided
//!   the trip; no time bound is claimed. pwm_failsafe is NOT used for a trip: it
//!   clears MOE, which floats the output instead of holding it low, and latches
//!   the driver so a re-arm could not resume.
//! - IWDG configuration: wdg-thin's wdg_configure spins on IWDG_SR.PVU/RVU with
//!   no bound, after the disarm and before the IWDG runs. The image first polls
//!   SR for at most IWDG_SR_POLL_LIMIT reads; if the flags do not clear it does
//!   NOT start the IWDG and halts with the outputs disarmed. With the flags clear
//!   the driver's loops exit on their first read (only writes to PR/RLR set them).
//! - adc-thin-cm3.o is stale against its source: its wit-bindgen export wrappers
//!   still carry the run-ctors-once guard ([r11 + 0x10000C], 16 accesses). The
//!   image calls only the raw adc_* functions, none of which reach that guard
//!   (checked from the object's call relocations: only gust:hal/adc#poll calls
//!   the guard function). Rebuilding the object is not this lane's.
//! - VSERVO: the ADC raw code is published in VSERVO_RAW; the divider and the
//!   brownout threshold are unmeasured, so the FSM gets 0 mV and no threshold.
//! - IWDG timeout, loop period, boot-to-disarm time and stack depth: not measured.
//! - DMA receive (proposed for the IO link at 1.5 Mbaud) is not in this image:
//!   receive is polled.
//!
//! BENCH variant (`--features bench-vldiscovery`, gale#573), for observing the
//! TRIP half on an STM32VLDISCOVERY (STM32F100RB) with a logic analyzer. jess
//! flashes it after the owner's go; gale flashes nothing. The flight build
//! (without the feature) is unchanged. It differs in two places only:
//! - Pins: TIM1_CH1 -> PA8, TIM15_CH1 -> PA2, TIM16_CH1 -> PB8, TIM17_CH1 -> PB9,
//!   each AF push-pull, 2 MHz (CNF = 10, MODE = 10), no AFIO remap. Source:
//!   targets/reference/stm32f100.pins.tsv lists each pin as a CH1 location of its
//!   timer; the upstream F100RB pinctrl table (hal_stm32
//!   dts/st/f1/stm32f100r(8-b)tx-pinctrl.dtsi, f52f2737) marks each as REMAP0,
//!   which is AFIO's reset value. None collides with the board's LEDs (PC8, PC9),
//!   button (PA0) or console (PA9, PA10) in stm32f100.board.tsv.
//! - IO link: USART1 RX on PA10 (no remap, the pin left as a floating input) at
//!   BENCH_IOLINK_BAUD = 500,000 on the 8 MHz reset HSI: BRR = 0x10, mantissa 1,
//!   fraction 0, exactly 500,000 (usart_brr_exact: Kani u2 on the literal, exhaustive host test). Flight is
//!   1,500,000, unreachable at 8 MHz; no PLL is added. PA10 is also TIM17_BKIN,
//!   inert because BDTR.BKE = 0.
//! - Re-arm stays undecided (jess decision 4fdbf5): nothing sets REARM_REQUEST,
//!   so the bench image boots tripped and STAYS tripped. M1 observes the trip
//!   half only: the four pins held low from boot on.
//! - Tripped pin state, per channel (RM0041 register bits): pwm-thin leaves
//!   CCMR1.OC1M = 110 (PWM mode 1) with OC1PE = 1, CCER.CC1E = 1 and CC1P = 0
//!   (active high), BDTR = MOE (bit 15) only, so OSSR = OSSI = 0 and BKE = 0, and
//!   CR1.CEN = 1. The image writes CCR1 = 0 and EGR.UG = 1, which loads CCR1 = 0
//!   at once and zeroes CNT. In PWM mode 1, OC1REF is high only while CNT < CCR1,
//!   never with CCR1 = 0, so OC1REF = 0; with MOE = 1 and CC1E = 1 the output
//!   OC1 = OC1REF (CC1P = 0), and the AF push-pull stage DRIVES the pin low. MOE
//!   stays set in the trip: the timer keeps driving the pin. Only the fault path
//!   (pwm_failsafe, a driver error) clears MOE; with OSSI = 0 that disables the
//!   output, so the pin is no longer driven (not held low). That path is not
//!   expected and is not what a trip does.
//! - Before bench_route_pwm_pins runs (the start of boot), the pins are in their
//!   reset state, floating inputs; their level then is the board's.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use cortex_m_rt::entry;
use gale::failsafe_io::{
    boot_action, boot_state, iolink_decode, next_age, output, sbus_refreshes, step, BootAction, Inputs,
    TripState, DISARMED, IOLINK_COUNT_CODE, IOLINK_FRAME_LEN, SBUS_FRAME_LEN, SBUS_HEADER,
    VSERVO_BROWNOUT_MV_UNMEASURED,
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
#[cfg(feature = "bench-vldiscovery")]
use target::GPIOA_BASE;
#[cfg(feature = "bench-vldiscovery")]
use gale::failsafe_io::usart_brr_exact;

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
/// BENCH ONLY (feature bench-vldiscovery): the IO-link baud on the 8 MHz reset
/// clock. 8,000,000 / 500,000 = 16 = BRR 0x10 (mantissa 1, fraction 0, USARTDIV
/// 1.0), exact (gale::failsafe_io::usart_brr_exact: Kani u2, host test). Not the flight
/// 1,500,000, which the reset clock cannot reach.
#[cfg(feature = "bench-vldiscovery")]
const BENCH_IOLINK_BAUD: u32 = 500_000;

/// BENCH ONLY: the four PWM outputs routed to pins, no AFIO remap (AFIO_MAPR and
/// MAPR2 reset to 0 = remap 0). Each pin is a CH1 location of its timer in
/// targets/reference/stm32f100.pins.tsv; the no-remap choice is the REMAP0 entry
/// of the upstream F100RB pinctrl table. (port base, CRL/CRH offset, bit shift):
/// TIM1_CH1 PA8 (CRH, bits 3:0), TIM15_CH1 PA2 (CRL, bits 11:8), TIM16_CH1 PB8
/// (CRH, bits 3:0), TIM17_CH1 PB9 (CRH, bits 7:4). None is a board LED, button
/// or console pin (targets/reference/stm32f100.board.tsv).
#[cfg(feature = "bench-vldiscovery")]
const BENCH_PWM_PINS: [(u32, u32, u32); 4] = [
    (GPIOA_BASE, GPIO_CRH, 0),
    (GPIOA_BASE, GPIO_CRL, 8),
    (periph::GPIOB, GPIO_CRH, 0),
    (periph::GPIOB, GPIO_CRH, 4),
];
/// GPIO port configuration registers (F1): CRL pins 0-7, CRH pins 8-15, four bits
/// per pin, MODE[1:0] then CNF[1:0].
#[cfg(feature = "bench-vldiscovery")]
const GPIO_CRL: u32 = 0x00;
#[cfg(feature = "bench-vldiscovery")]
const GPIO_CRH: u32 = 0x04;
/// MODE = 10 (output, 2 MHz), CNF = 10 (alternate-function push-pull).
#[cfg(feature = "bench-vldiscovery")]
const GPIO_AF_PP_2MHZ: u32 = 0b1010;
/// SBUS: 100 kbaud, 8E2 (9-bit word incl. parity, even, 2 stop bits).
const SBUS_BAUD: u32 = 100_000;
/// IWDG prescaler code and reload: gale's choice for the size build; the timeout
/// on this F100 (LSI-dependent) is NOT measured (gale#573 open question).
const IWDG_PRESCALER: u32 = 0;
const IWDG_RELOAD: u32 = 100;
/// IWDG status register (RM0041) and its update-in-progress flags (PVU | RVU).
const IWDG_SR: u32 = IWDG_BASE + 0x0C;
const IWDG_SR_BUSY: u32 = 0b11;
/// Most status reads before giving up on the IWDG (a count, not a time).
const IWDG_SR_POLL_LIMIT: u32 = 10_000;
/// Timer event-generation register and its update bit (UG).
const TIM_EGR: u32 = 0x14;
const EGR_UG: u32 = 1 << 0;
/// VSERVO on PA4 = ADC1 channel 4 (gale#573: the F100's analog inputs are PA4, PA5).
const VSERVO_ADC_CH: u32 = 4;
const ADC_SAMPLE_CODE: u32 = 7;

/// The four PWM outputs (see the header: a size-build choice, not the 6X-RT binding).
const PWM_BASES: [u32; 4] = [periph::TIM1, periph::TIM15, periph::TIM16, periph::TIM17];

// RCC enable bits (RM0041). APB1ENR sits one word above APB2ENR.
const RCC_APB1ENR: u32 = RCC_APB2ENR + 4;
const APB2_IOPA: u32 = 1 << 2;
#[cfg(feature = "bench-vldiscovery")]
const APB2_IOPB: u32 = 1 << 3;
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

/// The re-arm request, consumed once per tick (one-shot). Nothing in this image
/// sets it (its source is pending, jess decision 4fdbf5), so the image stays
/// tripped; an external agent (debugger) is the only writer.
#[no_mangle]
pub static REARM_REQUEST: AtomicBool = AtomicBool::new(false);

/// The last VSERVO ADC code, published for calibration (divider unmeasured).
#[no_mangle]
pub static VSERVO_RAW: AtomicU32 = AtomicU32::new(0);

/// gale#573 negative controls for the fit gate, a static the loop touches (so
/// the linker keeps it). `fit-overbudget`: 4,096 B, the whole window.
/// `fit-reserve-plant`: 3,073 B, one byte over 4,096 - F100_STACK_RESERVE, so it
/// fails only because the stack reserve is counted. The fit ASSERT must fail
/// the link in both cases.
#[cfg(feature = "fit-overbudget")]
static mut PLANT: [u8; 4096] = [0; 4096];
#[cfg(all(feature = "fit-reserve-plant", not(feature = "fit-overbudget")))]
static mut PLANT: [u8; 3073] = [0; 3073];

struct Io {
    pwm: [u32; 4],
    wdg: u32,
    adc: u32,
}

/// Write the four output widths. With `now` set (every tripped tick), follow
/// each write with an update event so the new CCR applies at once rather than
/// at the end of the PWM period. A driver fault latches that channel in its
/// failsafe (outputs off) and it stays there; it never resumes on its own.
fn drive(io: &mut Io, widths: [u16; 4], now: bool) {
    let mut i = 0;
    while i < 4 {
        if io.pwm[i] != PWM_FAULT {
            let next = unsafe { pwm_set_duty(PWM_BASES[i], io.pwm[i], widths[i] as u32, PWM_PERIOD_US) };
            if next == PWM_FAULT {
                unsafe { pwm_failsafe(PWM_BASES[i], io.pwm[i]) };
                io.pwm[i] = PWM_FAULT;
            } else {
                io.pwm[i] = next;
                if now {
                    wr(PWM_BASES[i] + TIM_EGR, EGR_UG);
                }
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
        wr(PWM_BASES[i] + TIM_EGR, EGR_UG); // CCR = 0 applies now, not at the period end
        io.pwm[i] = if s1 == PWM_FAULT || s2 == PWM_FAULT || s3 == PWM_FAULT {
            unsafe { pwm_failsafe(PWM_BASES[i], 0) };
            PWM_FAULT
        } else {
            s3
        };
        i += 1;
    }
    #[cfg(feature = "bench-vldiscovery")]
    bench_route_pwm_pins();
}

/// BENCH ONLY: hand the four pins to their timers as AF push-pull outputs. Runs
/// after the timers already output CCR1 = 0 (applied by UG), so the first level a
/// pin is driven to is low. Before this the pins are in their reset state
/// (floating input): the board, not the image, decides that level.
#[cfg(feature = "bench-vldiscovery")]
fn bench_route_pwm_pins() {
    wr(RCC_APB2ENR, rd(RCC_APB2ENR) | APB2_IOPA | APB2_IOPB);
    let mut i = 0;
    while i < 4 {
        let (port, reg, shift) = BENCH_PWM_PINS[i];
        let a = port + reg;
        wr(a, (rd(a) & !(0xF << shift)) | (GPIO_AF_PP_2MHZ << shift));
        i += 1;
    }
}

/// Boot step 1: start the IWDG (irreversible), after the outputs are disarmed.
/// The status flags are polled a bounded number of times first; if they never
/// clear, the IWDG is not started and the image halts with the outputs disarmed.
fn start_iwdg(io: &mut Io) {
    let mut n = 0;
    while rd(IWDG_SR) & IWDG_SR_BUSY != 0 {
        n += 1;
        if n >= IWDG_SR_POLL_LIMIT {
            loop {
                cortex_m::asm::wfi(); // outputs stay at duty 0; no IWDG, no loop
            }
        }
    }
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
    #[cfg(not(feature = "bench-vldiscovery"))]
    unsafe { uart_init(PCLK_HZ / IOLINK_BAUD) };
    // Bench: USART1 RX on PA10 (no remap; left in its reset state, floating
    // input, which is the F1's input configuration for a USART RX pin). If the
    // BRR were not exact the IO link stays off and the image stays tripped.
    #[cfg(feature = "bench-vldiscovery")]
    if let Some(brr) = usart_brr_exact(PCLK_HZ, BENCH_IOLINK_BAUD) {
        unsafe { uart_init(brr) };
    }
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

    let mut trip = boot_state();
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
        if b != RX_NONE && io_len < IOLINK_FRAME_LEN && (io_len > 0 || b as u8 == IOLINK_COUNT_CODE) {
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

        // One-shot: the request is consumed whether or not it re-arms.
        let inp = Inputs { iolink_age, rc_age, vservo_mv: 0, rearm: REARM_REQUEST.swap(false, Ordering::Relaxed) };
        trip = step(trip, inp, VSERVO_BROWNOUT_MV_UNMEASURED);
        let tripped = trip.state == TripState::Tripped;
        if tripped {
            // A re-arm must not resume a command from before the trip.
            cmd = [DISARMED; 4];
        }
        drive(&mut io, output(trip.state, cmd), tripped);
        io.wdg = unsafe { wdg_refresh(IWDG_BASE, io.wdg) };

        #[cfg(any(feature = "fit-overbudget", feature = "fit-reserve-plant"))]
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!(PLANT[0]), trip.state as u8);
        }
    }
}
