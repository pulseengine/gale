//! AArch64 EL2 port of gale: the start of a separation monitor (gale#574).
//!
//! FIRST MILESTONE ONLY. Two bare tenants on QEMU `virt` (virtualization=on), each
//! given its own physical 2 MiB block through a stage-2 translation the monitor builds
//! by hand; tenant A writes tenant B's physical address; with stage-2 on the write is a
//! stage-2 data abort taken to EL2 and B is unchanged, with stage-2 off (the negative
//! control) it lands in B. See README.md for what this does NOT show.
//!
//! - [`verdict`]: the kill criterion's words and the pure decisions (shared with the
//!   host gate in tools/xtask through a `#[path]` module).
//! - [`stage2`]: descriptor and register encodings, pure.
//! - [`hw`]: the only code that touches the machine (target_os = "none" only): system
//!   registers, the EL2 vector table, entering a tenant, the PL011 console and the
//!   semihosting exit.
//!
//! The monitor is NOT verified. The pure modules have unit tests; nothing here has a
//! Verus, Rocq or Kani proof yet.
#![cfg_attr(not(test), no_std)]

pub mod stage2;
pub mod verdict;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub mod hw;
