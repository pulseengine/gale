//! ARMv7-M port layer for gust: the platform side of the verified core's `mpu_write`
//! seam (gale `mpu_switch`). Rework step 3, docs/architecture/three-modes-two-axes.md.
//!
//! The verified region-programming core (`gale::mpu_switch`) ends at one trusted
//! extern, `mpu_write(rnr, rbar, rasr)`, and every image that links the core must
//! supply it. Until this crate existed, nine gust binaries each carried their own
//! copy of the same body; they now link this one.
//!
//! The MPU registers are architectural (the ARMv7-M PPB, the same on every part), so
//! their addresses live here, not in the SoC target model.
//!
//! It is its own crate, not a module of gust-armv7m (the `gust:hal/mmio` bridge), because
//! rustc links per crate: a binary that defines its own `read32`/`write32` (a logging
//! bridge) would otherwise get a second definition of each and fail to link.
//!
//! A binary that links the core must name this crate (`use gust_armv7m_mpu as _;`) so
//! rustc links it; otherwise `mpu_write` is undefined at link time.
#![no_std]

use core::ptr::write_volatile;
use gale::mpu_switch::MPU_CTRL_ID;

/// MPU Control Register.
pub const MPU_CTRL: *mut u32 = 0xE000_ED94 as *mut u32;
/// MPU Region Number Register.
pub const MPU_RNR: *mut u32 = 0xE000_ED98 as *mut u32;
/// MPU Region Base Address Register.
pub const MPU_RBAR: *mut u32 = 0xE000_ED9C as *mut u32;
/// MPU Region Attribute and Size Register.
pub const MPU_RASR: *mut u32 = 0xE000_EDA0 as *mut u32;

/// The verified core's trusted `mpu_write` seam, per its platform contract
/// (`gale::mpu_switch`): `rnr == MPU_CTRL_ID` stores `rasr` to MPU_CTRL and then
/// executes DSB+ISB (contract item 1); any other `rnr` stores RNR := rnr,
/// RBAR := rbar, RASR := rasr. Contract item 2 (refuse to start unless
/// `MPU_TYPE.DREGION == REQUIRED_DREGION`) is the caller's, at init.
#[no_mangle]
pub extern "C" fn mpu_write(rnr: u32, rbar: u32, rasr: u32) {
    unsafe {
        if rnr == MPU_CTRL_ID {
            write_volatile(MPU_CTRL, rasr);
            cortex_m::asm::dsb();
            cortex_m::asm::isb();
        } else {
            write_volatile(MPU_RNR, rnr);
            write_volatile(MPU_RBAR, rbar);
            write_volatile(MPU_RASR, rasr);
        }
    }
}
