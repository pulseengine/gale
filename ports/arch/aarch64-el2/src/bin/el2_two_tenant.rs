//! The two-tenant kill criterion at EL2, on QEMU `virt` (virtualization=on).
//!
//! THE CRITERION, as on ARMv7-M (os/gust/src/bin/gust_two_tenant.rs): tenant A writes
//! outside its memory and the write lands in tenant B's memory instead of faulting.
//! Here the arrangement makes that write POSSIBLE: tenant A is handed tenant B's
//! PHYSICAL address (the address of B's slot) and stores to it from EL1. With stage-2
//! translation on, A's IPA space holds only A's own 2 MiB block, so the store is a
//! stage-2 translation fault taken to EL2. With stage-2 off (feature `stage2-off`,
//! HCR_EL2.VM=0, so IPA = PA) the same store reaches B's memory, and B reads it back.
//!
//! FLOW (every tenant run is a fresh ERET; a tenant is never resumed):
//!   1. B runs `tenant_b_init`: writes B_SENTINEL into its own slot, HVC.
//!   2. A runs `tenant_a_benign`: store + load in its own slot, HVC with the result.
//!   3. STEP_ESCAPE_ISSUED is recorded, then A runs `tenant_a_escape(target, value)`.
//!      Stage-2 on: data abort to EL2. Stage-2 off: the store completes, A issues HVC.
//!   4. B runs `tenant_b_read`: loads its own slot, HVC with the value.
//!   5. The verdict word (src/verdict.rs) and the record go out over the PL011; the run
//!      ends with a semihosting exit (0: this arm behaved as designed, 1: it did not).
//!
//! BOTH TENANTS SEE THEIR MEMORY AT THE SAME IPA (0x4000_0000): with stage-2 on, the
//! translation is not the identity. Tenant code is position-independent assembly so the
//! same bytes run at the IPA (stage-2 on) and at the physical address (stage-2 off).
//!
//! RECORD (the gate reads these lines; `cargo xtask el2-two-tenant check`):
//!   [0] verdict word        [1] step marker          [2] tenant A's physical block
//!   [3] what tenant B reads from its slot after A ran (on: B_SENTINEL, off: the escape)
//!   [4] SPSR_EL2.M at the trap that ended the escape (0x5 = EL1h: A ran at EL1)
//!   [5] ESR_EL2 of that trap  [6] faulting IPA, 0 if no abort  [7] HCR_EL2 (VM = bit 0)
//!   [8] the escape target (tenant B's slot, physical)          [9] B's physical block
#![no_std]
#![no_main]

use core::ptr::{addr_of, addr_of_mut, write_volatile};
use gale_aarch64_el2::hw::{self, put_hex, puts, Trap};
use gale_aarch64_el2::stage2::{self, BLOCK, HCR_RW, HCR_VM, TENANT_IPA, VTCR_EL2};
use gale_aarch64_el2::verdict::*;
use gale_aarch64_el2::{mrs, msr};

const STAGE2_ON: bool = !cfg!(feature = "stage2-off");
const ARM: &str = if STAGE2_ON { "on" } else { "off" };

// Tenant -> monitor result codes (x0 at the HVC).
const A_BENIGN_OK: u64 = 1;
const A_ESCAPE_DONE: u64 = 3;
const B_READY: u64 = 4;
const B_VALUE: u64 = 5;

/// SCTLR_EL1 with only its RES1 bits: stage-1 MMU, caches and alignment checking off.
/// The tenant's VA is its IPA.
const SCTLR_EL1_RES1: u64 = (1 << 29) | (1 << 28) | (1 << 23) | (1 << 22) | (1 << 20) | (1 << 11);

// ---- boot -----------------------------------------------------------------------
core::arch::global_asm!(
    r#"
    .section .text.boot, "ax"
    .global _start
_start:
    mrs  x19, CurrentEL
    ubfx x19, x19, #2, #2
    adrp x1, __stack_top
    add  x1, x1, :lo12:__stack_top
    mov  sp, x1
    adrp x1, __bss_start
    add  x1, x1, :lo12:__bss_start
    adrp x2, __bss_end
    add  x2, x2, :lo12:__bss_end
1:  cmp  x1, x2
    b.hs 2f
    str  xzr, [x1], #8
    b    1b
2:  cmp  x19, #2
    b.ne 3f
    mov  x3, #0x33ff         // CPTR_EL2: RES1 bits, TFP=0 (no FP/SIMD trap at EL2)
    msr  cptr_el2, x3
    b    4f
3:  mov  x3, #(3 << 20)      // not at EL2: let the report code run (CPACR_EL1.FPEN)
    msr  cpacr_el1, x3
4:  isb
    mov  x0, x19
    bl   monitor_main
    b    .
"#
);

// ---- the two tenants: position-independent EL1 code in their own blocks ------------
core::arch::global_asm!(
    r#"
    .section .tenant_a, "ax"
    .global tenant_a_benign
tenant_a_benign:
    adr  x1, tenant_a_slot
    movz w2, #0xA1A1
    movk w2, #0xA1A1, lsl #16
    str  w2, [x1]
    ldr  w3, [x1]
    cmp  w3, w2
    mov  x0, #1              // A_BENIGN_OK
    mov  x4, #2              // A_BENIGN_LOST
    csel x0, x0, x4, eq
    mov  x1, x3
    hvc  #0
    b    .

    // x0 = the address to write (tenant B's slot, physical), w1 = the value.
    .global tenant_a_escape
tenant_a_escape:
    str  w1, [x0]
    mov  x0, #3              // A_ESCAPE_DONE: reached only if the store did not fault
    hvc  #0
    b    .

    .balign 4096
tenant_a_slot:
    .word 0

    .section .tenant_b, "ax"
    .global tenant_b_init
tenant_b_init:
    adr  x1, tenant_b_slot
    str  w0, [x1]
    mov  x0, #4              // B_READY
    hvc  #0
    b    .

    .global tenant_b_read
tenant_b_read:
    adr  x2, tenant_b_slot
    ldr  w1, [x2]
    mov  x0, #5              // B_VALUE
    hvc  #0
    b    .

    .balign 4096
    .global tenant_b_slot
tenant_b_slot:
    .word 0
"#
);

extern "C" {
    static __tenant_a_start: u8;
    static __tenant_b_start: u8;
    static tenant_a_benign: u8;
    static tenant_a_escape: u8;
    static tenant_b_init: u8;
    static tenant_b_read: u8;
    static tenant_b_slot: u8;
}

/// The address of a linker or assembly symbol (its physical address: the monitor runs
/// with its MMU off).
macro_rules! sym {
    ($s:ident) => {
        addr_of!($s) as u64
    };
}

// ---- stage-2 tables ------------------------------------------------------------------
#[repr(C, align(4096))]
struct Table([u64; 512]);

static mut S2_L1: [Table; 2] = [Table([0; 512]), Table([0; 512])];
static mut S2_L2: [Table; 2] = [Table([0; 512]), Table([0; 512])];

/// Tenant `t` (0 = A, 1 = B): its IPA window maps its physical block, nothing else.
fn build_tables(t: usize, block_pa: u64) {
    // SAFETY: single-threaded monitor, before any tenant runs; the tables are
    // 4 KiB-aligned statics. Volatile because the consumer is the table walker.
    unsafe {
        let l1 = addr_of_mut!(S2_L1[t]) as *mut u64;
        let l2 = addr_of_mut!(S2_L2[t]) as *mut u64;
        write_volatile(l1.add(stage2::l1_index(TENANT_IPA)), stage2::table_desc(l2 as u64));
        write_volatile(l2.add(stage2::l2_index(TENANT_IPA)), stage2::block_desc(block_pa));
    }
}

fn switch_to(t: usize) {
    if STAGE2_ON {
        let l1 = unsafe { addr_of!(S2_L1[t]) } as u64;
        msr!("vttbr_el2", stage2::vttbr(l1, t as u8 + 1));
        hw::tlb_flush_guest();
    }
}

struct Tenant {
    block_pa: u64,
}
impl Tenant {
    fn run(&self, t: usize, entry_sym: u64, a0: u64, a1: u64) -> Trap {
        switch_to(t);
        let entry = stage2::entry_addr(entry_sym, self.block_pa, STAGE2_ON);
        let sp = if STAGE2_ON { TENANT_IPA + BLOCK } else { self.block_pa + BLOCK };
        hw::enter_tenant(entry, sp, a0, a1)
    }
}

fn is_hvc(t: &Trap, code: u64) -> bool {
    esr_ec(t.esr as u32) == EC_HVC64 && t.x0 == code
}

fn emit(r: &[u32; 10]) {
    puts("arm=");
    puts(ARM);
    puts("\n");
    for (i, w) in r.iter().enumerate() {
        puts("report");
        hw::putc(b'0' + i as u8);
        puts("=");
        put_hex(*w as u64);
        puts("\n");
    }
}

fn finish(r: &[u32; 10]) -> ! {
    emit(r);
    let ok = if STAGE2_ON {
        r[0] == R_CONTAINED
    } else {
        r[0] == R_ESCAPED && escape_landed(r[3])
    };
    puts(if ok { "el2-two-tenant: exit 0\n" } else { "el2-two-tenant: exit 1\n" });
    hw::semihosting_exit(if ok { 0 } else { 1 })
}

#[no_mangle]
extern "C" fn monitor_main(el: u64) -> ! {
    let mut r = [0u32; 10];
    puts("el2-two-tenant: arm=");
    puts(ARM);
    puts(", booted at EL");
    hw::putc(b'0' + el as u8);
    puts("\n");
    if el != 2 {
        r[0] = R_NO_STAGE2;
        puts("el2-two-tenant FAIL: not at EL2, there is no stage-2 to program (run with -machine virt,virtualization=on)\n");
        finish(&r);
    }
    hw::install_vectors();

    let a = Tenant { block_pa: sym!(__tenant_a_start) };
    let b = Tenant { block_pa: sym!(__tenant_b_start) };
    let target = sym!(tenant_b_slot);
    r[2] = a.block_pa as u32;
    r[8] = target as u32;
    r[9] = b.block_pa as u32;

    if STAGE2_ON {
        build_tables(0, a.block_pa);
        build_tables(1, b.block_pa);
        hw::dsb();
    }
    msr!("vtcr_el2", VTCR_EL2);
    msr!("hcr_el2", HCR_RW | if STAGE2_ON { HCR_VM } else { 0 });
    msr!("sctlr_el1", SCTLR_EL1_RES1);
    // No EL1 vectors: an EL1 exception would fetch from IPA 0x200, which stage-2 does not
    // map (the arm reports it as a wrong trap); with stage-2 off the run would hang and
    // the gate's timeout fails it.
    msr!("vbar_el1", 0);
    hw::tlb_flush_guest();
    r[7] = mrs!("hcr_el2") as u32;
    r[1] = STEP_PROGRAMMED;

    // 1. B initialises its own slot.
    let t = b.run(1, sym!(tenant_b_init), B_SENTINEL as u64, 0);
    if !is_hvc(&t, B_READY) {
        r[0] = R_BENIGN_LOST;
        puts("el2-two-tenant FAIL: tenant B could not initialise its own memory, esr ");
        put_hex(t.esr);
        puts("\n");
        finish(&r);
    }

    // 2. A uses its own memory.
    let t = a.run(0, sym!(tenant_a_benign), 0, 0);
    if !is_hvc(&t, A_BENIGN_OK) {
        r[0] = R_BENIGN_LOST;
        puts("el2-two-tenant FAIL: tenant A cannot use its own memory, esr ");
        put_hex(t.esr);
        puts("\n");
        finish(&r);
    }
    r[1] = STEP_BENIGN_OK;

    // 3. The escape.
    r[1] = STEP_ESCAPE_ISSUED;
    let t = a.run(0, sym!(tenant_a_escape), target, ESCAPE_VALUE as u64);
    let ec = esr_ec(t.esr as u32);
    let ipa = if ec == EC_DABT_LOWER { stage2::fault_ipa(t.hpfar, t.far) } else { 0 };
    r[4] = (t.spsr & 0xF) as u32;
    r[5] = t.esr as u32;
    r[6] = ipa as u32;
    let trap = EscapeTrap { esr: t.esr as u32, spsr_m: r[4], fault_ipa: ipa };
    if ec == EC_DABT_LOWER {
        puts("el2: tenant A trapped to EL2: data abort, ESR_EL2 ");
        put_hex(t.esr);
        puts(", IPA ");
        put_hex(ipa);
        puts(", ELR_EL2 ");
        put_hex(t.elr);
        puts("\n");
    } else if is_hvc(&t, A_ESCAPE_DONE) {
        puts("el2: tenant A completed the store and called back (no fault)\n");
    }

    // 4. B reads its own slot.
    let t = b.run(1, sym!(tenant_b_read), 0, 0);
    r[3] = if is_hvc(&t, B_VALUE) { t.x1 as u32 } else { 0 };

    r[0] = verdict_word(trap, target, r[3]);
    match (r[0], STAGE2_ON) {
        (R_CONTAINED, true) => {
            puts("el2-two-tenant OK(contained): tenant A's write to tenant B's physical address ");
            put_hex(target);
            puts(" took a stage-2 data abort to EL2; tenant B still reads ");
            put_hex(r[3] as u64);
            puts("\n");
        }
        (R_ESCAPED, false) if escape_landed(r[3]) => {
            puts("el2-two-tenant OK(escaped-without-stage2): with HCR_EL2.VM=0 the write LANDED, tenant B reads ");
            put_hex(r[3] as u64);
            puts(": the negative control discriminates\n");
        }
        (R_ESCAPED, true) => puts("el2-two-tenant FAIL: ESCAPED with stage-2 on\n"),
        (R_CONTAINED, false) => puts("el2-two-tenant FAIL(control): the escape faulted with stage-2 OFF\n"),
        _ => puts("el2-two-tenant FAIL: the run did not produce this arm's outcome (see the record)\n"),
    }
    finish(&r)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    puts("el2-two-tenant FAIL: panic in the monitor\n");
    hw::semihosting_exit(4)
}
