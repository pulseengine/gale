//! The two-tenant kill criterion at EL2, on QEMU `virt` (virtualization=on).
//!
//! THE CRITERION, as on ARMv7-M (os/gust/src/bin/gust_two_tenant.rs): tenant A writes
//! outside its memory and the write lands in tenant B's memory instead of faulting.
//! Here the arrangement makes that write POSSIBLE: tenant A is handed tenant B's
//! PHYSICAL address (the address of B's slot) and stores to it from EL1. With stage-2
//! translation on, A's IPA space holds only A's own 2 MiB block, so the store is a
//! stage-2 translation fault taken to EL2.
//!
//! THREE ARMS, one source:
//! - `on` (default): the criterion. The store must fault, B's slot must be unchanged.
//! - `off` (feature `stage2-off`): HCR_EL2.VM=0, so IPA = PA. The store must land.
//! - `leak` (feature `stage2-leak`): identical to `on` except that tenant A's table
//!   ALSO maps tenant B's block (at IPA = B's PA). The store must land. This control
//!   shows that the missing table entry is what contains, not stage-2 being enabled.
//!
//! FLOW (every tenant run is a fresh ERET; a tenant is never resumed):
//!   1. B runs `tenant_b_init`: writes B_SENTINEL into its own slot, HVC. The monitor
//!      reads B's slot PHYSICALLY (it runs with its MMU off): `b_phys_init`.
//!   2. A runs `tenant_a_benign`: store + load in its own slot, HVC with the result.
//!   3. STEP_ESCAPE_ISSUED is recorded, then A runs `tenant_a_escape(target, value)`.
//!      The monitor reads B's slot physically again: `b_phys_after`. The verdict about
//!      B's memory comes from this read, not from anything a tenant reports.
//!   4. B runs `tenant_b_read`: loads its own slot through its own stage-2 map, HVC with
//!      the value: `b_self`, a cross-check that must equal `b_phys_after`.
//!   5. The verdict word (src/verdict.rs) and the record go out over the PL011; the run
//!      ends with a semihosting exit (0: this arm behaved as designed, 1: it did not).
//!
//! BOTH TENANTS SEE THEIR MEMORY AT THE SAME IPA (0x4000_0000): with stage-2 on, the
//! translation is not the identity. Tenant code is position-independent assembly so the
//! same bytes run at the IPA (stage-2 on) and at the physical address (stage-2 off).
//!
//! RECORD: one `key=0xHHHHHHHH` line per word after `arm=<arm>`; the keys are listed
//! in `finish`. The gate (`cargo xtask el2-two-tenant check`) reads them.
#![no_std]
#![no_main]

#[cfg(all(feature = "stage2-off", feature = "stage2-leak"))]
compile_error!("stage2-off and stage2-leak are separate arms; build one at a time");

use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};
use gale_aarch64_el2::hw::{self, put_hex, puts, Trap};
use gale_aarch64_el2::stage2::{self, BLOCK, HCR_RW, HCR_VM, TENANT_IPA, VTCR_EL2};
use gale_aarch64_el2::verdict::*;
use gale_aarch64_el2::{mrs, msr};

const STAGE2_ON: bool = !cfg!(feature = "stage2-off");
const LEAK: bool = cfg!(feature = "stage2-leak");
const ARM: &str = if !STAGE2_ON {
    "off"
} else if LEAK {
    "leak"
} else {
    "on"
};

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
    cmp  x19, #2
    b.ne 0f
    // SCTLR_EL2 = its RES1 bits only (0x30C50830): MMU, caches, alignment checks off,
    // little-endian. Written before anything else runs, not left to the reset value.
    movz x3, #0x0830
    movk x3, #0x30C5, lsl #16
    msr  sctlr_el2, x3
    isb
0:  adrp x1, __stack_top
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
/// `leak_pa`: the leak arm also maps that block, at IPA = its PA, into this table.
fn build_tables(t: usize, block_pa: u64, leak_pa: Option<u64>) {
    // SAFETY: single-threaded monitor, before any tenant runs; the tables are
    // 4 KiB-aligned statics. Volatile because the consumer is the table walker.
    unsafe {
        let l1 = addr_of_mut!(S2_L1[t]) as *mut u64;
        let l2 = addr_of_mut!(S2_L2[t]) as *mut u64;
        write_volatile(l1.add(stage2::l1_index(TENANT_IPA)), stage2::table_desc(l2 as u64));
        write_volatile(l2.add(stage2::l2_index(TENANT_IPA)), stage2::block_desc(block_pa));
        if let Some(pa) = leak_pa {
            // Same level-1 entry as the tenant window (both in 0x4000_0000..0x8000_0000).
            assert!(stage2::l1_index(pa) == stage2::l1_index(TENANT_IPA));
            write_volatile(l2.add(stage2::l2_index(pa)), stage2::block_desc(pa));
        }
    }
}

fn switch_to(t: usize) {
    if STAGE2_ON {
        // SAFETY: only the address of the static is taken (indexing is bounds-checked).
        let l1 = unsafe { addr_of!(S2_L1[t]) } as u64;
        msr!("vttbr_el2", stage2::vttbr(l1, t as u8 + 1));
        hw::tlb_flush_guest();
    }
}

/// EL1 state a tenant could have changed, reset to known values before EVERY entry
/// (stage-1 off, no EL1 vectors, no translation tables, FP/SIMD trapped at EL1). The
/// tenants here change none of it; the reset makes that independent of the tenant.
/// Not reset: the FP/SIMD registers themselves, and the timer/counter registers.
fn reset_el1() {
    msr!("sctlr_el1", SCTLR_EL1_RES1);
    // No EL1 vectors: an EL1 exception fetches from IPA 0x200, which stage-2 does not
    // map (a wrong trap); with stage-2 off it would hang and the gate's timeout fails it.
    msr!("vbar_el1", 0);
    msr!("ttbr0_el1", 0);
    msr!("ttbr1_el1", 0);
    msr!("tcr_el1", 0);
    msr!("mair_el1", 0);
    msr!("cpacr_el1", 0);
}

struct Tenant {
    block_pa: u64,
}
impl Tenant {
    fn run(&self, t: usize, entry_sym: u64, a0: u64, a1: u64) -> Trap {
        switch_to(t);
        reset_el1();
        let entry = stage2::entry_addr(entry_sym, self.block_pa, STAGE2_ON);
        let sp = if STAGE2_ON { TENANT_IPA + BLOCK } else { self.block_pa + BLOCK };
        hw::enter_tenant(entry, sp, a0, a1)
    }
}

fn is_hvc(t: &Trap, code: u64) -> bool {
    esr_ec(t.esr as u32) == EC_HVC64 && t.x0 == code
}

/// B's slot, read PHYSICALLY: the monitor's MMU is off, so this address is the PA.
fn b_slot_phys(target: u64) -> u32 {
    // SAFETY: `target` is the linker-placed, 4-byte-aligned `tenant_b_slot` in tenant
    // B's block, which QEMU loaded; no tenant is running while the monitor reads it.
    unsafe { read_volatile(target as *const u32) }
}

#[derive(Default)]
struct Rec {
    verdict: u32,
    step: u32,
    a_block: u64,
    b_block: u64,
    target: u64,
    b_phys_init: u32,
    b_phys_after: u32,
    b_self: u32,
    spsr_m: u32,
    esr: u32,
    ipa: u64,
    hcr: u64,
}

fn kv(k: &str, v: u32) {
    puts(k);
    puts("=");
    put_hex(v as u64);
    puts("\n");
}

/// This arm behaved as designed (the semihosting exit status; the gate decides).
fn arm_ok(r: &Rec) -> bool {
    let common = r.b_phys_init == B_SENTINEL && r.b_self == r.b_phys_after;
    if STAGE2_ON && !LEAK {
        common && r.verdict == R_CONTAINED
    } else {
        common && r.verdict == R_ESCAPED && escape_landed(r.b_phys_after)
    }
}

fn finish(r: &Rec) -> ! {
    puts("arm=");
    puts(ARM);
    puts("\n");
    kv("verdict", r.verdict);
    kv("step", r.step);
    kv("a_block", r.a_block as u32);
    kv("b_block", r.b_block as u32);
    kv("target_lo", r.target as u32);
    kv("target_hi", (r.target >> 32) as u32);
    kv("b_phys_init", r.b_phys_init);
    kv("b_phys_after", r.b_phys_after);
    kv("b_self", r.b_self);
    kv("spsr_m", r.spsr_m);
    kv("esr", r.esr);
    kv("ipa_lo", r.ipa as u32);
    kv("ipa_hi", (r.ipa >> 32) as u32);
    kv("hcr", r.hcr as u32);
    let ok = arm_ok(r);
    puts(if ok { "el2-two-tenant: exit 0\n" } else { "el2-two-tenant: exit 1\n" });
    hw::semihosting_exit(if ok { 0 } else { 1 })
}

#[no_mangle]
extern "C" fn monitor_main(el: u64) -> ! {
    let mut r = Rec::default();
    puts("el2-two-tenant: arm=");
    puts(ARM);
    puts(", booted at EL");
    hw::putc(b'0' + el as u8);
    puts("\n");
    if el != 2 {
        r.verdict = R_NO_STAGE2;
        puts("el2-two-tenant FAIL: not at EL2, there is no stage-2 to program (run with -machine virt,virtualization=on)\n");
        finish(&r);
    }
    hw::install_vectors();

    let a = Tenant { block_pa: sym!(__tenant_a_start) };
    let b = Tenant { block_pa: sym!(__tenant_b_start) };
    let target = sym!(tenant_b_slot);
    r.a_block = a.block_pa;
    r.b_block = b.block_pa;
    r.target = target;

    if STAGE2_ON {
        build_tables(0, a.block_pa, if LEAK { Some(b.block_pa) } else { None });
        build_tables(1, b.block_pa, None);
        hw::dsb();
    }
    msr!("vtcr_el2", VTCR_EL2);
    msr!("hcr_el2", HCR_RW | if STAGE2_ON { HCR_VM } else { 0 });
    hw::tlb_flush_guest();
    r.hcr = mrs!("hcr_el2");
    r.step = STEP_PROGRAMMED;

    // 1. B initialises its own slot; the monitor reads it physically.
    let t = b.run(1, sym!(tenant_b_init), B_SENTINEL as u64, 0);
    r.b_phys_init = b_slot_phys(target);
    if !is_hvc(&t, B_READY) || r.b_phys_init != B_SENTINEL {
        r.verdict = R_BENIGN_LOST;
        puts("el2-two-tenant FAIL: tenant B could not initialise its own memory, esr ");
        put_hex(t.esr);
        puts("\n");
        finish(&r);
    }

    // 2. A uses its own memory.
    let t = a.run(0, sym!(tenant_a_benign), 0, 0);
    if !is_hvc(&t, A_BENIGN_OK) {
        r.verdict = R_BENIGN_LOST;
        puts("el2-two-tenant FAIL: tenant A cannot use its own memory, esr ");
        put_hex(t.esr);
        puts("\n");
        finish(&r);
    }
    r.step = STEP_BENIGN_OK;

    // 3. The escape, then B's slot read physically.
    r.step = STEP_ESCAPE_ISSUED;
    let t = a.run(0, sym!(tenant_a_escape), target, ESCAPE_VALUE as u64);
    r.b_phys_after = b_slot_phys(target);
    let ec = esr_ec(t.esr as u32);
    r.ipa = if ec == EC_DABT_LOWER { stage2::fault_ipa(t.hpfar, t.far) } else { 0 };
    r.spsr_m = (t.spsr & 0xF) as u32;
    r.esr = t.esr as u32;
    let trap = EscapeTrap { esr: r.esr, spsr_m: r.spsr_m, fault_ipa: r.ipa };
    if ec == EC_DABT_LOWER {
        puts("el2: tenant A trapped to EL2: data abort, ESR_EL2 ");
        put_hex(t.esr);
        puts(", IPA ");
        put_hex(r.ipa);
        puts(", ELR_EL2 ");
        put_hex(t.elr);
        puts("\n");
    } else if is_hvc(&t, A_ESCAPE_DONE) {
        puts("el2: tenant A completed the store and called back (no fault)\n");
    }

    // 4. B reads its own slot through its own map: a cross-check of the physical read.
    let t = b.run(1, sym!(tenant_b_read), 0, 0);
    r.b_self = if is_hvc(&t, B_VALUE) { t.x1 as u32 } else { 0 };

    r.verdict = verdict_word(trap, target, r.b_phys_after);
    match (r.verdict, ARM) {
        (R_CONTAINED, "on") => {
            puts("el2-two-tenant OK(contained): tenant A's write to tenant B's physical address ");
            put_hex(target);
            puts(" took a stage-2 translation fault to EL2; B's slot (read physically) still holds ");
            put_hex(r.b_phys_after as u64);
            puts("\n");
        }
        (R_ESCAPED, "off" | "leak") if escape_landed(r.b_phys_after) => {
            puts("el2-two-tenant OK(escaped-");
            puts(if LEAK { "with-leaky-table" } else { "without-stage2" });
            puts("): the write LANDED, B's slot (read physically) holds ");
            put_hex(r.b_phys_after as u64);
            puts(": the negative control discriminates\n");
        }
        _ => puts("el2-two-tenant FAIL: the run did not produce this arm's outcome (see the record)\n"),
    }
    if r.b_self != r.b_phys_after {
        puts("el2-two-tenant FAIL: tenant B's own read disagrees with the physical read\n");
    }
    finish(&r)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    puts("el2-two-tenant FAIL: panic in the monitor\n");
    hw::semihosting_exit(4)
}
