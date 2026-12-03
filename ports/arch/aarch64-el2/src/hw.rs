//! The machine-facing part of the EL2 port. Everything `unsafe` in the crate is here.
//!
//! Contract for [`enter_tenant`]: the monitor runs at EL2 on SP_EL2 with its own MMU
//! off. A tenant is entered by ERET into EL1h with DAIF masked; it comes back ONLY by
//! a synchronous exception to EL2 (an HVC it issues, or an abort stage-2 raises). The
//! vector for "lower EL, AArch64, synchronous" records the trap in [`EL2_TRAP`] and
//! returns from `el2_enter_tenant` as if it were an ordinary call: SP_EL2 still points
//! at the frame `el2_enter_tenant` pushed, because nothing at EL1 can change SP_EL2.
//! A tenant is never resumed; each entry is a fresh call. Tenant code must not use the
//! FP/SIMD registers (d8-d15 are not saved across the tenant run).

use core::arch::{asm, global_asm};
use core::ptr::{addr_of, read_volatile, write_volatile};

/// What the lower-EL synchronous vector saw. Written by the vector (assembly), read
/// by the monitor after `enter_tenant` returns.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Trap {
    pub x0: u64,
    pub x1: u64,
    pub esr: u64,
    pub far: u64,
    pub hpfar: u64,
    pub elr: u64,
    pub spsr: u64,
}

/// The vector writes this; offsets are fixed by `Trap`'s repr(C) layout (8 bytes each).
#[no_mangle]
static mut EL2_TRAP: Trap = Trap { x0: 0, x1: 0, esr: 0, far: 0, hpfar: 0, elr: 0, spsr: 0 };

global_asm!(
    r#"
    .section .text.el2_vectors, "ax"
    .balign 2048
    .global el2_vectors
el2_vectors:
    // Current EL with SP_EL0, then current EL with SP_ELx: the monitor itself faulted.
    .irp n, 0,1,2,3,4,5,6,7
    .balign 128
    mov x0, #\n
    b el2_unexpected_entry
    .endr
    // Lower EL, AArch64: synchronous (offset 0x400) is the only expected entry.
    .balign 128
    b el2_lower_sync
    .irp n, 9,10,11
    .balign 128
    mov x0, #\n
    b el2_unexpected_entry
    .endr
    // Lower EL, AArch32: never (HCR_EL2.RW=1).
    .irp n, 12,13,14,15
    .balign 128
    mov x0, #\n
    b el2_unexpected_entry
    .endr

el2_unexpected_entry:
    mrs x1, esr_el2
    mrs x2, elr_el2
    mrs x3, far_el2
    bl el2_unexpected_trap

el2_lower_sync:
    adrp x9, EL2_TRAP
    add  x9, x9, :lo12:EL2_TRAP
    stp  x0, x1, [x9, #0]
    mrs  x10, esr_el2
    mrs  x11, far_el2
    stp  x10, x11, [x9, #16]
    mrs  x10, hpfar_el2
    mrs  x11, elr_el2
    stp  x10, x11, [x9, #32]
    mrs  x10, spsr_el2
    str  x10, [x9, #48]
    // Return from el2_enter_tenant to its caller.
    ldp  x19, x20, [sp, #16]
    ldp  x21, x22, [sp, #32]
    ldp  x23, x24, [sp, #48]
    ldp  x25, x26, [sp, #64]
    ldp  x27, x28, [sp, #80]
    ldp  x29, x30, [sp], #96
    ret

    // el2_enter_tenant(entry, sp_el1, a0, a1): ERET to EL1h at `entry` with x0=a0,
    // x1=a1. "Returns" through el2_lower_sync.
    .section .text.el2_enter_tenant, "ax"
    .global el2_enter_tenant
el2_enter_tenant:
    stp  x29, x30, [sp, #-96]!
    stp  x19, x20, [sp, #16]
    stp  x21, x22, [sp, #32]
    stp  x23, x24, [sp, #48]
    stp  x25, x26, [sp, #64]
    stp  x27, x28, [sp, #80]
    msr  elr_el2, x0
    msr  sp_el1, x1
    mov  x9, #0x3c5          // SPSR: D,A,I,F masked; M = EL1h
    msr  spsr_el2, x9
    mov  x0, x2
    mov  x1, x3
    // The tenant sees nothing of the monitor's registers.
    .irp r, 2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    mov  x\r, xzr
    .endr
    isb
    eret
"#
);

extern "C" {
    fn el2_enter_tenant(entry: u64, sp_el1: u64, a0: u64, a1: u64);
    static el2_vectors: u8;
}

/// The monitor itself took an exception: report it and fail the run.
#[no_mangle]
extern "C" fn el2_unexpected_trap(vector: u64, esr: u64, elr: u64, far: u64) -> ! {
    crate::hw::puts("el2: UNEXPECTED exception at EL2, vector ");
    put_hex(vector);
    puts(" esr ");
    put_hex(esr);
    puts(" elr ");
    put_hex(elr);
    puts(" far ");
    put_hex(far);
    puts("\n");
    semihosting_exit(3)
}

/// Run a tenant from `entry` until it traps to EL2, and return the trap.
pub fn enter_tenant(entry: u64, sp_el1: u64, a0: u64, a1: u64) -> Trap {
    // SAFETY: el2_enter_tenant follows the AAPCS64 callee-saved contract (see the
    // module comment). EL2_TRAP is written only by the vector, which runs before this
    // call returns; it is read with a volatile load so the compiler cannot reuse a
    // value from before the call.
    unsafe {
        el2_enter_tenant(entry, sp_el1, a0, a1);
        read_volatile(addr_of!(EL2_TRAP))
    }
}

/// Read a system register by name.
#[macro_export]
macro_rules! mrs {
    ($reg:literal) => {{
        let v: u64;
        // SAFETY: reading a system register has no memory effect.
        unsafe { core::arch::asm!(concat!("mrs {}, ", $reg), out(reg) v, options(nomem, nostack)) };
        v
    }};
}

/// Write a system register by name, then ISB.
#[macro_export]
macro_rules! msr {
    ($reg:literal, $v:expr) => {{
        let v: u64 = $v;
        // SAFETY: the caller is the monitor at EL2 configuring EL2/EL1 state; each
        // call site states which register and why.
        unsafe { core::arch::asm!(concat!("msr ", $reg, ", {}"), "isb", in(reg) v, options(nostack)) };
    }};
}

/// CurrentEL.EL (bits 3:2).
pub fn current_el() -> u64 {
    (mrs!("CurrentEL") >> 2) & 3
}

/// Install the EL2 vector table.
pub fn install_vectors() {
    let v = addr_of!(el2_vectors) as u64;
    msr!("vbar_el2", v);
}

/// Invalidate all stage-1&2 EL1&0 TLB entries after a stage-2 table or VTTBR change.
pub fn tlb_flush_guest() {
    // SAFETY: TLB maintenance at EL2; no memory is accessed.
    unsafe { asm!("dsb ishst", "tlbi alle1is", "dsb ish", "isb", options(nostack)) };
}

/// Full barrier, so table stores are visible to the walker before it is used.
pub fn dsb() {
    // SAFETY: a barrier.
    unsafe { asm!("dsb sy", "isb", options(nostack)) };
}

// ---- PL011 console (QEMU virt: 0x0900_0000) ------------------------------------

const UART_DR: *mut u32 = 0x0900_0000 as *mut u32;
const UART_FR: *const u32 = 0x0900_0018 as *const u32;

pub fn putc(c: u8) {
    // SAFETY: the PL011 data and flag registers of the QEMU virt board.
    unsafe {
        while read_volatile(UART_FR) & (1 << 5) != 0 {}
        write_volatile(UART_DR, c as u32);
    }
}

pub fn puts(s: &str) {
    for b in s.bytes() {
        putc(b);
    }
}

/// `0x` and eight (or sixteen, when it does not fit) upper-case hex digits.
pub fn put_hex(v: u64) {
    puts("0x");
    let digits = if v >> 32 == 0 { 8 } else { 16 };
    for i in (0..digits).rev() {
        let d = ((v >> (i * 4)) & 0xF) as u8;
        putc(if d < 10 { b'0' + d } else { b'A' + d - 10 });
    }
}

// ---- semihosting exit (QEMU -semihosting) ---------------------------------------

/// SYS_EXIT with ADP_Stopped_ApplicationExit and `code` as the exit status.
pub fn semihosting_exit(code: u32) -> ! {
    let block: [u64; 2] = [0x2_0026, code as u64];
    // SAFETY: the AArch64 semihosting call (HLT #0xF000, w0 = op, x1 = parameter
    // block). Needs QEMU's -semihosting; without it HLT is an undefined instruction
    // and the run ends in the xtask timeout, which the gate reports as a failure.
    unsafe {
        asm!("hlt #0xf000", in("x0") 0x18u64, in("x1") block.as_ptr() as u64, options(nostack));
    }
    loop {
        core::hint::spin_loop();
    }
}
