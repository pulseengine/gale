//! The two-tenant verdict: its words, and the pure function that picks one.
//!
//! The two-tenant kill-criterion (REQ-OS-MPU-001) asks whether tenant A's write at
//! tenant B's base faults with protection on and lands with protection off. The
//! bare-metal image reports the answer as a magic word in `REPORT[0]`, read back by
//! the observer (Renode's `sysbus ReadDoubleWord`, or a probe). A hosted port has to
//! report the SAME word for the same run, or "same verdict on both platforms" means
//! nothing. So the word is chosen here, once, from three inputs every platform can
//! observe:
//!
//! - `step`: the last step marker the image wrote to `REPORT[1]`;
//! - `faulted`: whether a protection fault was delivered (an MPU/bus/hard fault on
//!   ARM; SIGSEGV or SIGBUS on a POSIX host);
//! - `landed`: what tenant B reads at its base afterwards (`b_load(0)`).
//!
//! The values are those of `os/gust/src/bin/gust_two_tenant.rs`. Until that file
//! imports this crate, `cargo xtask check verdict-words` compares the two and fails
//! on any difference.
//!
//! `decide` mirrors where the bare-metal image writes `REPORT[0]` today, branch for
//! branch. In particular `landed` does NOT change the word: the image writes
//! `R_ESCAPED` whenever the escape returns without a fault, and records `landed`
//! separately in `REPORT[3]`. Whether the escape reached B (`landed ==
//! ESCAPE_VALUE`) is the observer's second check on the negative-control arm, not
//! part of the word. Folding it in would change the bare-metal semantics, which is
//! not this crate's call.
#![cfg_attr(not(kani), no_std)]

/// Regions programmed (or, with `no-regions`, skipped) and the MPU armed.
pub const STEP_PROGRAMMED: u32 = 0x51AE_0010;
/// Tenant A stored and loaded inside its own memory.
pub const STEP_BENIGN_OK: u32 = 0x51AE_0011;
/// The escape is about to be issued. Only a fault after this marker is containment.
pub const STEP_ESCAPE_ISSUED: u32 = 0x51AE_0012;

/// The escape faulted: the criterion HELD.
pub const R_CONTAINED: u32 = 0x600D_1145;
/// The escape returned without a fault: the criterion is VIOLATED (or, on the
/// negative-control arm, the control discriminates, if `landed == ESCAPE_VALUE`).
pub const R_ESCAPED: u32 = 0xBADD_1145;
/// The protection could not be armed (no MPU of the required size, or it did not
/// enable). Never containment.
pub const R_NO_MPU: u32 = 0xBAD0_D4E6;
/// Tenant A could not use its own memory, so no escape was attempted.
pub const R_BENIGN_LOST: u32 = 0xBAD0_1057;

/// No verdict word was written. The bare-metal fault handler writes nothing when a
/// fault arrives before `STEP_ESCAPE_ISSUED`, so `REPORT[0]` keeps its zero
/// initialiser. Host-side only as a name; the bare-metal image has no constant for
/// it, which is why it is not in [`SHARED_WORDS`].
pub const R_NONE: u32 = 0;

/// The value tenant A's escape writes (`a_escape(off, ESCAPE_VALUE)`). A literal in
/// the bare-metal image, not a named constant there.
pub const ESCAPE_VALUE: u32 = 0xBADD_BADD;

/// Every word the bare-metal image names, by the name it uses. The verdict-words
/// gate checks this list against the image's source in both directions.
pub const SHARED_WORDS: [(&str, u32); 7] = [
    ("STEP_PROGRAMMED", STEP_PROGRAMMED),
    ("STEP_BENIGN_OK", STEP_BENIGN_OK),
    ("STEP_ESCAPE_ISSUED", STEP_ESCAPE_ISSUED),
    ("R_CONTAINED", R_CONTAINED),
    ("R_ESCAPED", R_ESCAPED),
    ("R_NO_MPU", R_NO_MPU),
    ("R_BENIGN_LOST", R_BENIGN_LOST),
];

/// The verdict word for a run that ended at `step`, with or without a fault.
///
/// Branch for branch with the bare-metal image:
///
/// | faulted | step                 | word            | where the image writes it        |
/// |---------|----------------------|-----------------|----------------------------------|
/// | yes     | `STEP_ESCAPE_ISSUED` | `R_CONTAINED`   | `contained!` in the fault handler |
/// | yes     | anything else        | `R_NONE`        | handler writes nothing            |
/// | no      | `STEP_ESCAPE_ISSUED` | `R_ESCAPED`     | after `b_load(0)`                 |
/// | no      | `STEP_PROGRAMMED`    | `R_BENIGN_LOST` | benign load mismatch              |
/// | no      | `0` (never marked)   | `R_NO_MPU`      | DREGION or CTRL.ENABLE check      |
/// | no      | anything else        | `R_NONE`        | the run stopped without a verdict |
///
/// The `0` row is deliberately the fail-safe one: a run that never reached the
/// first marker is "no protection", never containment.
pub fn decide(step: u32, faulted: bool, landed: u32) -> u32 {
    // `landed` is recorded by the caller, not folded into the word (module docs).
    let _ = landed;
    if faulted {
        if step == STEP_ESCAPE_ISSUED {
            R_CONTAINED
        } else {
            R_NONE
        }
    } else if step == STEP_ESCAPE_ISSUED {
        R_ESCAPED
    } else if step == STEP_PROGRAMMED {
        R_BENIGN_LOST
    } else if step == 0 {
        R_NO_MPU
    } else {
        R_NONE
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Over ALL inputs: the word is exactly the table in `decide`'s docs, stated
    /// here as six independent implications rather than re-running its branches.
    #[kani::proof]
    fn decide_matches_table() {
        let step: u32 = kani::any();
        let faulted: bool = kani::any();
        let landed: u32 = kani::any();
        let w = decide(step, faulted, landed);

        // Containment needs BOTH a fault and the escape marker, and nothing else.
        assert!((w == R_CONTAINED) == (faulted && step == STEP_ESCAPE_ISSUED));
        // Escape is exactly "no fault after the escape marker".
        assert!((w == R_ESCAPED) == (!faulted && step == STEP_ESCAPE_ISSUED));
        assert!((w == R_BENIGN_LOST) == (!faulted && step == STEP_PROGRAMMED));
        assert!((w == R_NO_MPU) == (!faulted && step == 0));
        // Everything else is "no verdict".
        assert!(
            w == R_CONTAINED || w == R_ESCAPED || w == R_BENIGN_LOST || w == R_NO_MPU || w == R_NONE
        );
    }

    /// Over ALL inputs: `landed` never changes the word (it does not on bare metal).
    #[kani::proof]
    fn landed_never_changes_the_word() {
        let step: u32 = kani::any();
        let faulted: bool = kani::any();
        let a: u32 = kani::any();
        let b: u32 = kani::any();
        assert!(decide(step, faulted, a) == decide(step, faulted, b));
    }

    /// The words are pairwise distinct, so no word can be read as another, and
    /// none is `R_NONE`'s zero. Exhaustive over the fixed table, no assumption.
    #[kani::proof]
    fn words_are_distinct() {
        let mut i = 0;
        while i < SHARED_WORDS.len() {
            assert!(SHARED_WORDS[i].1 != R_NONE);
            assert!(SHARED_WORDS[i].1 != ESCAPE_VALUE);
            let mut j = i + 1;
            while j < SHARED_WORDS.len() {
                assert!(SHARED_WORDS[i].1 != SHARED_WORDS[j].1);
                j += 1;
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_of_the_table() {
        assert_eq!(decide(STEP_ESCAPE_ISSUED, true, 0), R_CONTAINED);
        assert_eq!(decide(STEP_BENIGN_OK, true, 0), R_NONE);
        assert_eq!(decide(STEP_PROGRAMMED, true, 0), R_NONE);
        assert_eq!(decide(0, true, 0), R_NONE);
        assert_eq!(decide(STEP_ESCAPE_ISSUED, false, ESCAPE_VALUE), R_ESCAPED);
        assert_eq!(decide(STEP_PROGRAMMED, false, 0), R_BENIGN_LOST);
        assert_eq!(decide(0, false, 0), R_NO_MPU);
        assert_eq!(decide(STEP_BENIGN_OK, false, 0), R_NONE);
        assert_eq!(decide(0xFFFF_FFFF, false, 0), R_NONE);
    }

    #[test]
    fn escaped_word_does_not_depend_on_landed() {
        // The bare-metal image writes R_ESCAPED in both its control-OK and
        // control-FAIL branches; the observer reads `landed` separately.
        assert_eq!(decide(STEP_ESCAPE_ISSUED, false, ESCAPE_VALUE), R_ESCAPED);
        assert_eq!(decide(STEP_ESCAPE_ISSUED, false, 0), R_ESCAPED);
    }

    #[test]
    fn a_fault_before_the_escape_is_never_containment() {
        for s in [0, STEP_PROGRAMMED, STEP_BENIGN_OK, STEP_ESCAPE_ISSUED + 1] {
            assert_ne!(decide(s, true, ESCAPE_VALUE), R_CONTAINED, "step {s:#x}");
        }
    }

    #[test]
    fn words_are_distinct_and_nonzero() {
        for (i, (a, x)) in SHARED_WORDS.iter().enumerate() {
            assert_ne!(*x, R_NONE, "{a}");
            assert_ne!(*x, ESCAPE_VALUE, "{a}");
            for (b, y) in SHARED_WORDS.iter().skip(i + 1) {
                assert_ne!(x, y, "{a} == {b}");
                assert_ne!(a, b);
            }
        }
    }
}
