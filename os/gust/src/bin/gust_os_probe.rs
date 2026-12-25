//! gust-os-probe: LOCAL qemu-semihosting probe of the gust:os v0.4.0 STEP-1 node
//! (drivers/os-node/os-time-cm3.o): an app that imports ONLY gust:os/time, wac-plugged
//! with the time provider, meld-fused and dissolved to one object that exports `run` and
//! the time interface and imports only `read-clock`. It shows that `run` reaches the clock
//! the probe supplies, and that a deadline set before the hardware counter overflows is
//! due after it (gale#611), for a 32-bit and a 16-bit counter.
//!
//! The committed object is older than gust:hal/clock and fails the overflow checks. Build
//! it again with drivers/build-os-time.sh first.
#![no_std]
#![no_main]
use cortex_m_rt::entry;
use cortex_m_semihosting::hprintln;
use gust_baremetal::exit;
use panic_halt as _;

#[path = "../clock_seam.rs"]
mod clock_seam;
#[macro_use]
#[path = "../linmem_calls.rs"]
mod linmem_calls;

// Dissolved with synth --native-pointer-abi (drivers/build-os-time.sh): r11 = 0.
//
// History: the object this replaced was built without --native-pointer-abi and did
// touch linear memory, the guard bytes at wasm 0x10_0008 and 0x10_000C addressed as
// [r11 + 0x10_0008]. With r11 unset that was a precise BusFault on every real part
// (G474: CFSR=0x8200, BFAR=0x0010_0008) while qemu read zeros and passed (gale#397).
linmem_calls!(base = "0";
    "run_time" => "run",
    "os_now_r11" => "gust:os/time@0.1.0#now",
    "os_deadline_r11" => "gust:os/time@0.1.0#deadline",
    "os_elapsed_r11" => "gust:os/time@0.1.0#elapsed",
);

extern "C" {
    fn run_time() -> u32;
    #[link_name = "os_now_r11"]
    fn os_now() -> u64;
    #[link_name = "os_deadline_r11"]
    fn os_deadline(now: u64, ticks: u64) -> u64;
    #[link_name = "os_elapsed_r11"]
    fn os_elapsed(now: u64, deadline: u64) -> u32;
}

/// A deadline 100 ticks ahead, set 50 ticks before the counter overflows: pending 49 ticks
/// after the overflow, due at 50. True if all of it holds, with one clock read per `now`.
fn across_overflow(bits: u32, counting: bool) -> bool {
    let range = 1u64 << bits;
    let first = (range - 50) as u32;
    clock_seam::start(bits, first, counting);
    let before = clock_seam::reads();
    let n0 = unsafe { os_now() };
    let d = unsafe { os_deadline(n0, 100) };
    clock_seam::set(49);
    let n1 = unsafe { os_now() };
    clock_seam::set(50);
    let n2 = unsafe { os_now() };
    let reads = clock_seam::reads() - before;
    let (e1, e2) = unsafe { (os_elapsed(n1, d), os_elapsed(n2, d)) };
    hprintln!(
        "  [{} bits, counting={}] now={:#x},{:#x},{:#x} deadline={:#x} elapsed={},{} reads={}",
        bits,
        counting,
        n0,
        n1,
        n2,
        d,
        e1,
        e2,
        reads
    );
    n0 == range - 50 && n1 == range + 49 && n2 == range + 50 && (e1, e2, reads) == (0, 1, 3)
}

#[entry]
fn main() -> ! {
    clock_seam::start(32, 1000, true);
    let r = unsafe { run_time() };
    let reads = clock_seam::reads();
    let wide = across_overflow(32, true);
    let narrow = across_overflow(16, true);
    // The fault put back: the bare counter value. Both must fail.
    let missed = !across_overflow(32, false) && !across_overflow(16, false);
    if r == 0xA && reads >= 1 && wide && narrow && missed {
        hprintln!(
            "gust-os-probe OK: run()={:#x}, reads={}, 32 and 16 bits across an overflow",
            r,
            reads
        );
        exit::exit(exit::SUCCESS);
    } else {
        hprintln!(
            "gust-os-probe FAIL: run()={:#x} (want 0xA), reads={} (want >= 1), 32 bits ok={}, 16 bits ok={}, fault noticed={}",
            r, reads, wide, narrow, missed
        );
        exit::exit(exit::FAILURE);
    }
    loop {}
}
