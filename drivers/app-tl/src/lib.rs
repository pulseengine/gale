#![no_std]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
extern crate alloc;
use core::alloc::{GlobalAlloc, Layout};
const ARENA: usize = 512;
static mut HEAP: [u8; ARENA] = [0; ARENA];
static mut OFF: usize = 0;
struct Bump;
unsafe impl GlobalAlloc for Bump {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let a=l.align(); let o=(OFF+(a-1))&!(a-1);
        if o+l.size()>ARENA { return core::ptr::null_mut(); }
        OFF=o+l.size(); (&raw mut HEAP as *mut u8).add(o)
    }
    unsafe fn dealloc(&self,_:*mut u8,_:Layout){}
}
#[global_allocator] static A: Bump = Bump;

wit_bindgen::generate!({ world: "gust:os/app-tl@0.1.0", path: ["../../wit/hal", "../../wit/os"], generate_all });
use crate::gust::os::time::{now, deadline, elapsed};
use crate::gust::os::log::line;
use alloc::vec::Vec;

// The time check is its own function so that no call passing a u64 reaches synth.
// synth 0.90.0 declines any call with an i64 argument (synth#929, #1785), so the
// build relies on loom inlining deadline/elapsed. loom 1.5.1 reverts an inline it
// cannot prove, and inside `run` the Vec's loads and stores push it over its
// memory-op threshold. This function has none, so the calls inline here and `run`
// calls it with no arguments. Same semantics as the single-function form.
#[inline(never)]
fn time_ok() -> bool {
    let t0 = now();
    let d = deadline(t0, 100);
    d == t0.wrapping_add(100) && !elapsed(t0, d) && elapsed(d, d)
}

struct App;
impl Guest for App {
    fn run() -> u32 {
        let mut m: Vec<u8> = Vec::new();
        m.extend_from_slice(b"gust:os up\n");
        line(&m);
        if time_ok() { 0xA } else { 0xBAD }
    }
}
export!(App);
