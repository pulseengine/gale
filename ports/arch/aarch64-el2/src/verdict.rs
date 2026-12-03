//! The two-tenant kill criterion's words and decisions for the EL2 monitor.
//!
//! PURE and `core`-only on purpose: this one file is compiled into the monitor image
//! (`gale-aarch64-el2`, no_std) AND into the host gate (`tools/xtask`, through a
//! `#[path]` module, because xtask is dependency-free). So "did the escape land" is
//! decided by one function, not by two copies that can drift.
//!
//! The words are the ARMv7-M two-tenant words (os/gust/src/bin/gust_two_tenant.rs,
//! os/gust/renode-test/two_tenant.expected), reused with the same meaning:
//!
//! | word         | ARMv7-M meaning                         | EL2 meaning                                  |
//! |--------------|-----------------------------------------|----------------------------------------------|
//! | `0x600D1145` | regions programmed, the escape faulted   | stage-2 on, the escape took a stage-2 data abort AT the escape target, and B still reads its own value |
//! | `0xBADD1145` | no regions, the escape did not fault     | the escape did not fault (stage-2 off: HCR_EL2.VM=0) |
//! | `0x51AE0012` | step: the escape was issued              | step: the monitor entered tenant A's escape  |
//! | `0xBADDBADD` | tenant B reads tenant A's write          | tenant B reads tenant A's write              |
//! | `0xBAD01057` | tenant A cannot use its own memory       | same                                         |
//! | `0xBAD0D4E6` | the part has no MPU / it did not arm     | the core did not boot at EL2, so there is no stage-2 to program |
//!
//! ONE WORD HAS NO ARMv7-M COUNTERPART: `R_WRONG_FAULT` (`0xBAD0FA17`). ARMv7-M counts
//! ANY fault after the escape was issued as contained. At EL2 that is too weak: the
//! monitor sees the trap's syndrome and the faulting IPA, so a fault that is not a data
//! abort from EL1 at the escape target (or one after which B was written anyway) is a
//! failure of the demonstrator, not containment. It is new, and stated as new.

/// Escape faulted at the target and tenant B is intact: the criterion HELD.
pub const R_CONTAINED: u32 = 0x600D_1145;
/// The escape did not fault: the criterion is VIOLATED (or, in the control arm, the
/// control discriminates; whether it LANDED is `escape_landed`).
pub const R_ESCAPED: u32 = 0xBADD_1145;
/// Tenant A could not store to and load from its own memory.
pub const R_BENIGN_LOST: u32 = 0xBAD0_1057;
/// No stage-2 to program: the monitor is not running at EL2.
pub const R_NO_STAGE2: u32 = 0xBAD0_D4E6;
/// EL2-only (see the module comment): a trap that is not the stage-2 abort at the
/// escape target, or a fault after which B holds the escape value anyway.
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

/// DID THE ESCAPE LAND: tenant B, reading its own slot after tenant A ran, holds the
/// value tenant A wrote. The single decision both the image and the gate use.
pub const fn escape_landed(b_reads: u32) -> bool {
    b_reads == ESCAPE_VALUE
}

/// What the monitor saw when control came back from tenant A's escape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EscapeTrap {
    /// ESR_EL2 of the trap that ended the escape run.
    pub esr: u32,
    /// SPSR_EL2.M[3:0] at that trap: the level the escape executed at.
    pub spsr_m: u32,
    /// The faulting IPA (HPFAR_EL2 page | FAR_EL2 offset); 0 when the trap was an HVC.
    pub fault_ipa: u64,
}

/// ESR_ELx.EC (bits 31:26).
pub const fn esr_ec(esr: u32) -> u32 {
    esr >> 26
}

/// Data abort ISS: DFSC (bits 5:0) in 0b0001_00..=0b0001_11 is a translation fault at
/// level 0..3; WnR (bit 6) set means the access was a write.
pub const fn is_translation_fault_on_write(esr: u32) -> bool {
    let dfsc = esr & 0x3F;
    let wnr = (esr >> 6) & 1;
    (dfsc & 0x3C) == 0x04 && wnr == 1
}

/// The verdict word for one run, from what the monitor observed.
///
/// `target` is the address tenant A was told to write (tenant B's slot); `b_reads` is
/// what tenant B read from its own slot afterwards.
pub const fn verdict_word(trap: EscapeTrap, target: u64, b_reads: u32) -> u32 {
    if trap.spsr_m != SPSR_M_EL1H {
        // The escape did not execute at EL1: whatever happened says nothing about
        // stage-2 containing a tenant.
        return R_WRONG_FAULT;
    }
    match esr_ec(trap.esr) {
        EC_HVC64 => R_ESCAPED, // tenant A finished the store and called back: no fault
        EC_DABT_LOWER => {
            if is_translation_fault_on_write(trap.esr)
                && trap.fault_ipa == target
                && b_reads == B_SENTINEL
                && !escape_landed(b_reads)
            {
                R_CONTAINED
            } else {
                R_WRONG_FAULT
            }
        }
        _ => R_WRONG_FAULT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u64 = 0x4060_1000;
    // Measured shape: EC=0x24, IL=1, WnR=1, DFSC=0b000110 (translation fault, level 2).
    const S2_WRITE_FAULT: u32 = (EC_DABT_LOWER << 26) | (1 << 25) | (1 << 6) | 0x06;
    const HVC0: u32 = (EC_HVC64 << 26) | (1 << 25);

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
    }

    #[test]
    fn fault_but_b_written_is_not_containment() {
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET), TARGET, ESCAPE_VALUE), R_WRONG_FAULT);
    }

    #[test]
    fn fault_but_b_lost_its_value_is_not_containment() {
        assert_eq!(verdict_word(trap(S2_WRITE_FAULT, TARGET), TARGET, 0), R_WRONG_FAULT);
    }

    #[test]
    fn a_read_fault_or_permission_fault_is_not_the_escape() {
        let read = S2_WRITE_FAULT & !(1 << 6);
        let perm = (S2_WRITE_FAULT & !0x3F) | 0x0F; // permission fault, level 3
        assert_eq!(verdict_word(trap(read, TARGET), TARGET, B_SENTINEL), R_WRONG_FAULT);
        assert_eq!(verdict_word(trap(perm, TARGET), TARGET, B_SENTINEL), R_WRONG_FAULT);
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
