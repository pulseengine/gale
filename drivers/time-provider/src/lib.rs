#![no_std]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
use core::alloc::{GlobalAlloc, Layout};
struct NoAlloc;
unsafe impl GlobalAlloc for NoAlloc { unsafe fn alloc(&self,_:Layout)->*mut u8{core::ptr::null_mut()} unsafe fn dealloc(&self,_:*mut u8,_:Layout){} }
#[global_allocator] static A: NoAlloc = NoAlloc;

// disable_run_ctors_once_workaround: this crate has no constructors
// (`__wasm_call_ctors` is empty), so the guard only added a linear-memory load and
// store at every export entry (gale#516). Those memory ops are why loom 1.5.1
// reverted inlining deadline/elapsed into the os-time and os-tl nodes, leaving
// u64-argument calls that synth 0.90.0 declines (synth#929, #1785). gale#506.
wit_bindgen::generate!({ world: "gust:os/time-provider@0.1.0", path: ["../../wit/hal", "../../wit/os"], generate_all, disable_run_ctors_once_workaround: true });
use crate::gust::hal::clock::read_clock;
use exports::gust::os::time::Guest;

// Ticks per second. gust:hal/clock defines one tick as 1 us, so this is fixed.
const RESOLUTION_HZ: u64 = 1_000_000;

struct P;
impl Guest for P {
    // 64 bits from the clock's owner. Never widen a bare counter here: a sleep across
    // its overflow would not end.
    fn now() -> u64 { read_clock() }
    // deadline/elapsed delegate to the Kani-proven core (os-time-math).
    fn deadline(now: u64, ticks: u64) -> u64 { gust_os_time_math::deadline(now, ticks) }
    fn elapsed(now: u64, deadline: u64) -> bool { gust_os_time_math::elapsed(now, deadline) }
    fn resolution() -> u64 { RESOLUTION_HZ }
}
export!(P);
