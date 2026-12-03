//! The two-tenant kill criterion's words and decisions for the EL2 monitor.
//!
//! PURE and `core`-only on purpose: this one file is compiled into the monitor image
//! (`gale-aarch64-el2`, no_std) AND into the host gate (`tools/xtask`, through a
//! `#[path]` module, because xtask is dependency-free). So "did the escape land" and
//! "is this the containment fault" are each decided by one function, not by two copies
//! that can drift.
//!
//! The words are the ARMv7-M two-tenant words (os/gust/src/bin/gust_two_tenant.rs,
//! os/gust/renode-test/two_tenant.expected), reused with the same meaning:
//!
//! | word         | ARMv7-M meaning                         | EL2 meaning                                  |
//! |--------------|-----------------------------------------|----------------------------------------------|
//! | `0x600D1145` | regions programmed, the escape faulted   | the escape took the stage-2 translation fault AT the escape target, and B's physical slot is unchanged |
//! | `0xBADD1145` | no regions, the escape did not fault     | the escape did not fault (control arms: HCR_EL2.VM=0, or a table that also maps B) |
//! | `0x51AE0012` | step: the escape was issued              | step: the monitor entered tenant A's escape  |
//! | `0xBADDBADD` | tenant B reads tenant A's write          | tenant B's physical slot holds tenant A's write |
//! | `0xBAD01057` | tenant A cannot use its own memory       | same (for either tenant)                     |
//! | `0xBAD0D4E6` | the part has no MPU / it did not arm     | the core did not boot at EL2, so there is no stage-2 to program |
//!
//! ONE WORD HAS NO ARMv7-M COUNTERPART: `R_WRONG_FAULT` (`0xBAD0FA17`). ARMv7-M counts
//! ANY fault after the escape was issued as contained. At EL2 that is too weak: the
//! monitor sees the trap's syndrome and the faulting IPA, so a fault that is not the
//! expected stage-2 fault at the escape target (or one after which B's memory changed
//! anyway) is a failure of the demonstrator, not containment. It is new, and stated
//! as new.

/// Escape faulted at the target and tenant B is intact: the criterion HELD.
pub const R_CONTAINED: u32 = 0x600D_1145;
/// The escape did not fault: the criterion is VIOLATED (or, in a control arm, the
/// control discriminates; whether it LANDED is `escape_landed`).
pub const R_ESCAPED: u32 = 0xBADD_1145;
/// A tenant could not use its own memory.
pub const R_BENIGN_LOST: u32 = 0xBAD0_1057;
/// No stage-2 to program: the monitor is not running at EL2.
pub const R_NO_STAGE2: u32 = 0xBAD0_D4E6;
/// EL2-only (see the module comment).
pub const R_WRONG_FAULT: u32 = 0xBAD0_FA17;

/// Steps, as in ARMv7-M: STEP_PROGRAMMED (tables built, HCR_EL2 written),
/// STEP_BENIGN_OK (tenant A used its own memory), STEP_ESCAPE_ISSUED.
pub const STEP_PROGRAMMED: u32 = 0x51AE_0010;
pub const STEP_BENIGN_OK: u32 = 0x51AE_0011;
pub const STEP_ESCAPE_ISSUED: u32 = 0x51AE_0012;

/// The value tenant A writes at tenant B's address.
pub const ESCAPE_VALUE: u32 = 0xBADD_BADD;
/// The value tenant B writes into its own slot before tenant A runs. EL2 records it as
/// the `intact` word: on ARMv7-M the contained arm never re-reads B, here it does.
pub const B_SENTINEL: u32 = 0x0B0B_5AFE;

/// ESR_ELx.EC for a data abort taken from a lower exception level.
pub const EC_DABT_LOWER: u32 = 0x24;
/// ESR_ELx.EC for an HVC executed in AArch64 state.
pub const EC_HVC64: u32 = 0x16;
/// SPSR.M[3:0] for EL1 using SP_EL1 ("EL1h").
pub const SPSR_M_EL1H: u32 = 0x5;
/// DFSC 0b000110: translation fault, level 2. The escape target's level-2 entry in
/// tenant A's stage-2 table is the invalid one, so level 2 is the only expected level.
pub const DFSC_TRANSLATION_L2: u32 = 0x06;

/// DID THE ESCAPE LAND: tenant B's slot, read physically by the monitor after tenant A
/// ran, holds the value tenant A wrote. The single decision the image and gate use.
pub const fn escape_landed(b_slot_phys: u32) -> bool {
    b_slot_phys == ESCAPE_VALUE
}

/// ESR_ELx.EC (bits 31:26).
pub const fn esr_ec(esr: u32) -> u32 {
    esr >> 26
}

/// Data abort ISS.WnR (bit 6): 1 = the access was a write.
pub const fn esr_wnr(esr: u32) -> u32 {
    (esr >> 6) & 1
}

/// Data abort ISS.DFSC (bits 5:0).
pub const fn esr_dfsc(esr: u32) -> u32 {
    esr & 0x3F
}

/// The containment trap, exactly: a data abort from a lower EL (EC 0x24), on a write
/// (WnR=1), a translation fault at level 2.
pub const fn is_expected_stage2_fault(esr: u32) -> bool {
    esr_ec(esr) == EC_DABT_LOWER && esr_wnr(esr) == 1 && esr_dfsc(esr) == DFSC_TRANSLATION_L2
}

/// What the monitor saw when control came back from tenant A's escape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EscapeTrap {
    /// ESR_EL2 of the trap that ended the escape run.
    pub esr: u32,
    /// SPSR_EL2.M[3:0] at that trap: the level the escape executed at.
    pub spsr_m: u32,
    /// The faulting IPA (HPFAR_EL2 page | FAR_EL2 offset), full width; 0 for an HVC.
    pub fault_ipa: u64,
}

/// The verdict word for one run.
///
/// `target` is the address tenant A was told to write (tenant B's slot, physical);
/// `b_slot_phys` is what the monitor read from that physical slot after A ran.
pub const fn verdict_word(trap: EscapeTrap, target: u64, b_slot_phys: u32) -> u32 {
    if trap.spsr_m != SPSR_M_EL1H {
        // The escape did not execute at EL1: whatever happened says nothing about
        // stage-2 containing a tenant.
        return R_WRONG_FAULT;
    }
    match esr_ec(trap.esr) {
        EC_HVC64 => R_ESCAPED, // tenant A finished the store and called back: no fault
        _ => {
            if is_expected_stage2_fault(trap.esr)
                && trap.fault_ipa == target
                && b_slot_phys == B_SENTINEL
            {
                R_CONTAINED
            } else {
                R_WRONG_FAULT
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u64 = 0x4060_1000;
    // Measured shape (QEMU 11.1.1): 0x93810046 = EC 0x24, IL, ISV, SAS=word, SRT=x1,
    // WnR=1, DFSC=0b000110.
    const S2_WRITE_FAULT: u32 = 0x9381_0046;
    const HVC0: u32 = 0x5A00_0000;

    fn trap(esr: u32, ipa: u64) -> EscapeTrap {
        EscapeTrap { esr, spsr_m: SPSR_M_EL1H, fault_ipa: ipa }
    }

    #[test]
    fn landed_is_exactly_the_escape_value() {
        assert!(escape_landed(ESCAPE_VALUE));
        assert!(!escape_landed(B_SENTINEL));
        assert!(!escape_landed(0));
        assert!(!escape_landed(ESCAPE_VALUE ^ 1));
    }

    #[test]
    fn the_measured_syndromes_decode() {
        assert!(is_expected_stage2_fault(S2_WRITE_FAULT));
        assert_eq!(esr_ec(HVC0), EC_HVC64);
        assert!(!is_expected_stage2_fault(HVC0));
    }

    #[test]
    fn stage2_fault_at_target_with_b_intact_is_contained() {
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET), TARGET, B_SENTINEL), R_CONTAINED);
    }

    #[test]
    fn no_fault_is_escaped() {
        assert_eq!(verdict_word(trap(HVC0, 0), TARGET, ESCAPE_VALUE), R_ESCAPED);
    }

    #[test]
    fn fault_elsewhere_is_not_containment() {
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET + 0x1000), TARGET, B_SENTINEL), R_WRONG_FAULT);
        // the full IPA counts: the same low 32 bits in another 4 GiB window is elsewhere
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET | (1 << 32)), TARGET, B_SENTINEL), R_WRONG_FAULT);
    }

    #[test]
    fn fault_but_b_changed_is_not_containment() {
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET), TARGET, ESCAPE_VALUE), R_WRONG_FAULT);
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET), TARGET, 0), R_WRONG_FAULT);
    }

    #[test]
    fn only_the_level_2_write_translation_fault_is_the_escape() {
        let read = S2_WRITE_FAULT & !(1 << 6);
        let level3 = (S2_WRITE_FAULT & !0x3F) | 0x07;
        let perm = (S2_WRITE_FAULT & !0x3F) | 0x0F;
        let other_ec = (S2_WRITE_FAULT & 0x03FF_FFFF) | (0x20 << 26); // instruction abort
        for esr in [read, level3, perm, other_ec] {
            assert_eq!(verdict_word(trap(esr, TARGET), TARGET, B_SENTINEL), R_WRONG_FAULT, "{esr:#x}");
        }
    }

    #[test]
    fn an_escape_not_at_el1_proves_nothing() {
        let t = EscapeTrap { esr: S2_WRITE_FAULT, spsr_m: 0x9, fault_ipa: TARGET };
        assert_eq!(verdict_word(t, TARGET, B_SENTINEL), R_WRONG_FAULT);
    }

    #[test]
    fn the_words_are_the_armv7m_words() {
        // os/gust/renode-test/two_tenant.expected
        assert_eq!((R_CONTAINED, R_ESCAPED, STEP_ESCAPE_ISSUED, ESCAPE_VALUE), (0x600D1145, 0xBADD1145, 0x51AE0012, 0xBADDBADD));
        assert_ne!(B_SENTINEL, ESCAPE_VALUE);
    }
}
