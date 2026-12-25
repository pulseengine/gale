//! `gust:hal/clock` for the qemu probes: a counter the probe sets by hand, made into a
//! 64-bit clock the way wit/hal/gust-hal.wit asks. With `counting(false)` it hands out the
//! bare counter value instead, the fault of gale#611, so a probe can show that its checks
//! notice it.
//!
//! `read32` stays for the committed objects from before gust:hal/clock, which still read the
//! counter register themselves.
use core::ptr::{read_volatile, write_volatile};

static mut RAW: u32 = 0;
static mut BITS: u32 = 32;
static mut COUNTING: bool = true;
static mut LAST: u64 = 0;
static mut READS: u32 = 0;

/// One read of the clock.
#[export_name = "read-clock"]
pub extern "C" fn read_clock() -> u64 {
    unsafe {
        write_volatile(&raw mut READS, read_volatile(&raw const READS) + 1);
        let raw = read_volatile(&raw const RAW);
        if !read_volatile(&raw const COUNTING) {
            return raw as u64;
        }
    }
    if unsafe { read_volatile(&raw const BITS) } == 16 {
        gust_os_time_math::read_clock(&Hand::<16>)
    } else {
        gust_os_time_math::read_clock(&Hand::<32>)
    }
}

/// The counter set by hand, with the core's real interrupt mask.
struct Hand<const BITS: u32>;

impl<const BITS: u32> gust_os_time_math::Counter for Hand<BITS> {
    const BITS: u32 = BITS;
    fn mask(&self) -> u32 {
        let before = u32::from(cortex_m::register::primask::read().is_inactive());
        cortex_m::interrupt::disable();
        before
    }
    fn restore(&self, before: u32) {
        if before == 0 {
            // SAFETY: the interrupts were open when `mask` was called.
            unsafe { cortex_m::interrupt::enable() }
        }
    }
    fn count(&self) -> u32 {
        unsafe { read_volatile(&raw const RAW) }
    }
    fn last(&self) -> u64 {
        unsafe { read_volatile(&raw const LAST) }
    }
    fn keep(&self, now: u64) {
        unsafe { write_volatile(&raw mut LAST, now) }
    }
}

#[export_name = "read32"]
pub extern "C" fn read32(_addr: u32) -> u32 {
    unsafe {
        write_volatile(&raw mut READS, read_volatile(&raw const READS) + 1);
        read_volatile(&raw const RAW)
    }
}

/// Start a clock on a counter of `bits` bits that shows `raw`.
#[allow(dead_code)]
pub fn start(bits: u32, raw: u32, counting: bool) {
    unsafe {
        write_volatile(&raw mut BITS, bits);
        write_volatile(&raw mut COUNTING, counting);
        write_volatile(&raw mut LAST, raw as u64);
    }
    set(raw);
}

/// The counter shows `raw` from now on.
#[allow(dead_code)]
pub fn set(raw: u32) {
    unsafe { write_volatile(&raw mut RAW, raw) }
}

/// Reads of the clock (or of the counter register) so far.
#[allow(dead_code)]
pub fn reads() -> u32 {
    unsafe { read_volatile(&raw const READS) }
}
