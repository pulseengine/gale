# AArch64 EL2 port (first milestone)

The start of gale's separation monitor (gale#574): a monitor at EL2 that gives each
tenant its own stage-2 translation and contains a tenant that writes another
tenant's physical memory.

## What this milestone shows

On QEMU `virt` with `virtualization=on`, two bare tenants run at EL1. Each sees its
memory at the same IPA (`0x4000_0000`), mapped by stage-2 onto its own 2 MiB physical
block (A at `0x4040_0000`, B at `0x4060_0000`). Tenant A stores to tenant B's physical
address.

| arm | build | result (QEMU 11.1.1, cortex-a53 and cortex-a72) |
|-----|-------|----------------------|
| `on` | default | stage-2 data abort to EL2 (ESR_EL2 `0x93810046`, IPA `0x40601000`), B still reads `0x0B0B5AFE`, verdict `0x600D1145` |
| `off` (negative control) | `--features stage2-off` (HCR_EL2.VM=0) | no fault, B reads `0xBADDBADD`, verdict `0xBADD1145` |

The verdict words are the ARMv7-M two-tenant words, with the same meaning
(`src/verdict.rs` has the table). One word is new: `0xBAD0FA17` (a trap that is not
the stage-2 abort at the escape target). ARMv7-M has no equivalent because it counts
any fault after the escape as containment.

```sh
cargo xtask el2-two-tenant build       # both arms, aarch64-unknown-none
cargo xtask el2-two-tenant check       # boot both in QEMU, hold them to two_tenant.expected
cargo xtask el2-two-tenant self-test   # planted wrong records must come out red
```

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
- **Monitor hygiene is minimal.** Tenant entry clears the general-purpose registers
  but not the FP/SIMD registers. The tenants do not use FP/SIMD.

Traceability: REQ-OS-EL2-001 / VER-OS-EL2-001 in `artifacts/os_el2_monitor.yaml`.
