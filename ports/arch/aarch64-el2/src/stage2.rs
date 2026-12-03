//! Stage-2 translation encodings (VMSAv8-64, 4 KiB granule), as pure functions.
//!
//! The monitor builds, per tenant, one level-1 table and one level-2 table and maps
//! exactly ONE 2 MiB block: the tenant's IPA window onto the tenant's own physical
//! block. Every other descriptor is 0 (invalid), so any other IPA is a stage-2
//! translation fault taken to EL2. Hand-built here; generation from a partition model
//! (gale#574) is later work.

/// The IPA every tenant sees its memory at. Both tenants use the SAME IPA and get
/// different physical blocks: the translation is not the identity.
pub const TENANT_IPA: u64 = 0x4000_0000;
/// One level-2 block.
pub const BLOCK: u64 = 0x20_0000;

/// VTCR_EL2: T0SZ=32 (4 GiB IPA space), SL0=1 (walk starts at level 1), IRGN0/ORGN0=0
/// (walks non-cacheable: the monitor runs with its own MMU off), SH0=0, TG0=0 (4 KiB),
/// PS=0 (32-bit PA; the virt RAM used here is below 4 GiB), RES1 bit 31.
pub const VTCR_EL2: u64 = (1 << 31) | (1 << 6) | 32;

/// HCR_EL2.RW: EL1 is AArch64.
pub const HCR_RW: u64 = 1 << 31;
/// HCR_EL2.VM: stage-2 translation enabled for EL1&0.
pub const HCR_VM: u64 = 1 << 0;

/// Level-1 table descriptor pointing at a level-2 table.
pub const fn table_desc(next_table_pa: u64) -> u64 {
    (next_table_pa & 0x0000_FFFF_FFFF_F000) | 0b11
}

/// Level-2 block descriptor, 2 MiB: MemAttr=0b1111 (Normal write-back), S2AP=0b11
/// (read/write), SH=0b11 (inner shareable), AF=1, XN=0 (executable: the tenant's code
/// lives in its block), valid block = 0b01.
pub const fn block_desc(pa: u64) -> u64 {
    (pa & 0x0000_FFFF_FFE0_0000) | (1 << 10) | (0b11 << 8) | (0b11 << 6) | (0b1111 << 2) | 0b01
}

/// Index of `ipa` in a level-1 table (1 GiB per entry, 32-bit IPA: 4 entries).
pub const fn l1_index(ipa: u64) -> usize {
    ((ipa >> 30) & 0x1FF) as usize
}

/// Index of `ipa` in a level-2 table (2 MiB per entry).
pub const fn l2_index(ipa: u64) -> usize {
    ((ipa >> 21) & 0x1FF) as usize
}

/// VTTBR_EL2: the level-1 table base and the VMID (bits 55:48, 8-bit VMID).
pub const fn vttbr(l1_pa: u64, vmid: u8) -> u64 {
    ((vmid as u64) << 48) | (l1_pa & 0x0000_FFFF_FFFF_FFFE)
}

/// The faulting IPA of a stage-2 abort: HPFAR_EL2.FIPA (bits 43:4 hold IPA[51:12])
/// gives the page, FAR_EL2 the offset in it.
pub const fn fault_ipa(hpfar: u64, far: u64) -> u64 {
    ((hpfar >> 4) << 12) | (far & 0xFFF)
}

/// Where the monitor enters a tenant symbol linked at physical `sym` in the block at
/// `block_pa`: through the tenant's IPA window when stage-2 is on, at the physical
/// address itself when it is off (HCR_EL2.VM=0 means IPA = PA).
pub const fn entry_addr(sym: u64, block_pa: u64, stage2_on: bool) -> u64 {
    if stage2_on {
        TENANT_IPA + (sym - block_pa)
    } else {
        sym
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_descriptor_fields() {
        let d = block_desc(0x4040_0000);
        assert_eq!(d & 0b11, 0b01, "block, valid");
        assert_eq!(d & 0x0000_FFFF_FFE0_0000, 0x4040_0000);
        assert_eq!((d >> 10) & 1, 1, "AF");
        assert_eq!((d >> 6) & 0b11, 0b11, "S2AP read/write");
        assert_eq!((d >> 53) & 0b11, 0, "XN clear");
    }

    #[test]
    fn indices_for_the_tenant_window_and_the_escape_target() {
        assert_eq!((l1_index(TENANT_IPA), l2_index(TENANT_IPA)), (1, 0));
        // Tenant B's slot at PA 0x4060_1000, used as an IPA by tenant A: L2 entry 3,
        // which tenant A's table leaves invalid.
        assert_eq!((l1_index(0x4060_1000), l2_index(0x4060_1000)), (1, 3));
    }

    #[test]
    fn fault_ipa_recombines_page_and_offset() {
        assert_eq!(fault_ipa((0x4060_1000u64 >> 12) << 4, 0x4060_1000), 0x4060_1000);
        assert_eq!(fault_ipa((0x4060_1000u64 >> 12) << 4, 0x0000_0ABC), 0x4060_1ABC);
    }

    #[test]
    fn entry_is_translated_only_with_stage2_on() {
        assert_eq!(entry_addr(0x4040_0040, 0x4040_0000, true), 0x4000_0040);
        assert_eq!(entry_addr(0x4040_0040, 0x4040_0000, false), 0x4040_0040);
    }

    #[test]
    fn vtcr_and_vttbr() {
        assert_eq!(VTCR_EL2 & 0x3F, 32);
        assert_eq!((VTCR_EL2 >> 6) & 0b11, 1);
        assert_eq!(vttbr(0x4021_0000, 2), (2u64 << 48) | 0x4021_0000);
    }
}
