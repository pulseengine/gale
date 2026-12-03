# AArch64 EL2 port (first milestone)

The start of gale's separation monitor (gale#574): a monitor at EL2 that gives each
tenant its own stage-2 translation and contains a tenant that writes another
tenant's physical memory.

## What this milestone shows

On QEMU `virt` with `virtualization=on`, two bare tenants run at EL1. Each sees its
memory at the same IPA (`0x4000_0000`), mapped by stage-2 onto its own 2 MiB physical
block (A at `0x4040_0000`, B at `0x4060_0000`). Tenant A stores to tenant B's physical
address. The monitor runs with its own MMU off and reads B's slot physically before
and after A's attempt, so the verdict about B's memory never depends on what a tenant
reports. B's own read through its stage-2 map is a cross-check that must agree.

| arm | build | result (QEMU 11.1.1, cortex-a53) |
|-----|-------|----------------------|
| `on` | default | stage-2 translation fault to EL2 (ESR_EL2 `0x93810046`: write, level 2; IPA `0x40601000` = the target); B's physical slot still `0x0B0B5AFE`; verdict `0x600D1145` |
| `off` (control) | `--features stage2-off` (HCR_EL2.VM=0) | no fault; B's physical slot `0xBADDBADD`; verdict `0xBADD1145` |
| `leak` (control) | `--features stage2-leak` (stage-2 on, A's table also maps B's block) | no fault; B's physical slot `0xBADDBADD`; verdict `0xBADD1145` |

The two controls together show that stage-2 is really on and that the missing table
entry is what contains the write.

The verdict words are the ARMv7-M two-tenant words, with the same meaning
(`src/verdict.rs` has the table). One word is new: `0xBAD0FA17` (a trap that is not
the stage-2 fault at the escape target). ARMv7-M has no equivalent because it counts
any fault after the escape as containment.

```sh
cargo xtask el2-two-tenant check       # build all three arms from source, boot them, judge
cargo xtask el2-two-tenant self-test   # one planted fault per case, exact reason ids, mutation sweep
cargo xtask el2-two-tenant build       # build only
cargo xtask el2-two-tenant run         # build and boot, no verdict
```

`check` never judges a record from an earlier run. Each record carries the sha256
of the image it booted, and that hash must match the image the same `check` just
built.

Needs `rustup target add aarch64-unknown-none` and `qemu-system-aarch64`.

## What it does not show

- **Emulation only.** QEMU's stage-2 model is the oracle. Nothing here has run on
  silicon, and no board is covered.
- **Bare tenants only.** The tenants are a few position-independent instructions. No
  Linux or RTOS guest has run, and there is no stage-1 inside a tenant, no
  interrupts, no devices, no timer and no scheduling. Tenants run one after the
  other.
- **No DMA or IOMMU.** A bus master that is not behind an SMMU bypasses stage-2.
- **Hand-built tables.** Generating the tables from a partition model (gale#574)
  is later work.
- **Not verified.** The pure parts (`verdict.rs`, `stage2.rs`) have unit tests.
  The monitor (vectors, tenant entry, table construction) is unverified Rust and
  assembly, and no Verus, Rocq or Kani proof covers any of it.

## Monitor hygiene

- **At boot:** SCTLR_EL2 is written to its RES1 value `0x30C50830` (MMU, caches and
  alignment checks off; little-endian). CPTR_EL2 is `0x33FF`, so FP/SIMD is not
  trapped at EL2.
- **Before every tenant entry:** SCTLR_EL1 is set to its RES1 value (stage-1 off).
  VBAR_EL1, TTBR0_EL1, TTBR1_EL1, TCR_EL1, MAIR_EL1 and CPACR_EL1 are all set to 0;
  CPACR_EL1 = 0 traps FP/SIMD at EL1. VTTBR_EL2 is set to the tenant's table and the
  EL1&0 TLBs are invalidated. General-purpose registers x2 to x30 are cleared, and
  x0 and x1 carry the call's arguments. ELR_EL2, SPSR_EL2 (EL1h, DAIF masked) and
  SP_EL1 are set.
- **Not reset:** the FP/SIMD registers (q0 to q31, FPCR, FPSR), SP_EL0, TPIDR_EL0,
  TPIDR_EL1, TPIDRRO_EL0, CONTEXTIDR_EL1, AFSR0/1_EL1, ESR_EL1, FAR_EL1, PAR_EL1,
  AMAIR_EL1, the generic timer and counter registers, and the debug and PMU
  registers. The tenants here use none of them.

Traceability: REQ-OS-EL2-001 / VER-OS-EL2-001 in `artifacts/os_el2_monitor.yaml`.
