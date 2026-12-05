//! gust-os-probe — LOCAL qemu-semihosting liveness probe of the gust:os v0.4.0
//! STEP-1 node (drivers/os-node/os-time-cm3.o): an app that imports ONLY gust:os/time,
//! wac-plugged with a time provider (backed by gust:hal/mmio), meld-fused + dissolved
//! to one object exporting `run` and importing only `read32`. Proves the syscall-seam
//! compose is functionally live end-to-end: we provide the read32 TCB atom, call the
//! app's `run`, and check its OS-time logic returns the ok code and that the call
//! crossed the mmio seam.
#![no_std]
#![no_main]
use core::ptr::addr_of_mut;
use cortex_m_rt::entry;
use cortex_m_semihosting::hprintln;
use gust_baremetal::exit;
use panic_halt as _;

// The whole TCB the gust:os/time node needs: one mmio read atom (the timer CNT).
// Counted, so the probe can tell that `now()` really reached the seam.
static mut READS: u32 = 0;

#[no_mangle]
pub extern "C" fn read32(_addr: u32) -> u32 {
    unsafe { *addr_of_mut!(READS) += 1 };
    1000
}

// The node is dissolved with synth --native-pointer-abi (drivers/build-os-time.sh),
// so its linear memory is reserved inside the object (`__synth_wasm_data`) and its
// accesses are relocated against that symbol at link time. r11 is the linmem base
// under that ABI, 0 at entry, as for the tl and ts nodes. The rebuilt object makes
// no r11-relative access (`[fp, ...]` count 0 in its disassembly); r11 is set to 0
// anyway so the probe does not depend on that.
//
// History: the object this replaced was built without --native-pointer-abi and did
// touch linear memory, the guard bytes at wasm 0x10_0008 and 0x10_000C addressed as
// [r11 + 0x10_0008]. With r11 unset that was a precise BusFault on every real part
// (G474: CFSR=0x8200, BFAR=0x0010_0008) while qemu read zeros and passed (gale#397).
core::arch::global_asm!(
    ".section .text.run_time",
    ".global run_time",
    ".thumb_func",
    "run_time:",
    "    push  {{r11, lr}}",
    "    mov.w r11, #0",
    "    bl    run",
    "    pop   {{r11, pc}}",
);

extern "C" { fn run_time() -> u32; }

#[entry]
fn main() -> ! {
    let r = unsafe { run_time() };
    let reads = unsafe { *addr_of_mut!(READS) };
    if r == 0xA && reads >= 1 {
        hprintln!("gust-os-probe OK: app ran on gust:os/time (run()={:#x}, read32 calls={})", r, reads);
        exit::exit(exit::SUCCESS);
    } else {
        hprintln!("gust-os-probe FAIL: run()={:#x} (want 0xA), read32 calls={} (want >= 1)", r, reads);
        exit::exit(exit::FAILURE);
    }
    loop {}
}
