//! The two-tenant kill-criterion (REQ-OS-MPU-001) on a POSIX host, milestone 1 of
//! step 4 (`docs/architecture/three-modes-two-axes.md`).
//!
//! The runner binary (`src/bin/gust_two_tenant_hosted.rs`) mirrors the bare-metal
//! image `os/gust/src/bin/gust_two_tenant.rs`: it programs gale's verified
//! `RegionTable::switch_to_partition(0)` through the port's `mpu_write` seam
//! (`gust-posix`), has tenant A store and load in its own memory, then issues ONE
//! escape at tenant B's base. The observer (`cargo xtask hosted two-tenant`) reads
//! the REPORT page after the process exits and decides the verdict with
//! `gust_verdict::decide`. The bare-metal image does not call `decide`: it has its own
//! copies of the words, held equal to `gust_verdict`'s by `cargo xtask check
//! verdict-words`, and writes them in branches that `decide` is argued (not proven)
//! to mirror.
//!
//! This library holds only what the runner and the observer must agree on: the
//! REPORT words the runner adds after the port's header, the arm ids, and the
//! tenant stand-in. The observer builds it with `default-features = false`, so it
//! does not build gale.
//!
//! What the result claims, and what it does not (owner decisions, 2026-12-01):
//!
//! - The hosted run reports with the shared words and `decide` (os/gust-verdict). The
//!   bare-metal image uses its own constants, held equal to those words by the
//!   verdict-words gate; it does not call `decide` until lane L5. It does not claim the same health-monitor state: the
//!   two-tenant image does not call `Hm` on either platform.
//! - The hosted port declares FAULT containment only. Tenant code shares the
//!   process's address space and system-call authority; the containment rests on
//!   tenant code addressing memory only as `base + u32` (see [`tenant`]).
//! - Page granularity, no privilege level, only the arena governed, and no timing
//!   evidence of any kind (`ports/host/posix/README.md`).

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("gust-hosted runs on Linux and macOS only (it is built on gust-posix)");

pub use gust_posix as posix;
pub use gust_verdict as verdict;

pub mod tenant;

use gust_posix::report::slot;

/// REPORT words the runner writes after the port's header (`slot::USER` on).
pub mod user {
    use super::slot;
    /// The arm the binary was BUILT as ([`super::Arm::id`]). Written first, so a
    /// REPORT that was never touched, or was written by another build, is caught.
    pub const ARM: usize = slot::USER;
    /// Arena offset of tenant A's memory.
    pub const MEM0: usize = slot::USER + 1;
    /// Arena offset of tenant B's memory.
    pub const MEM1: usize = slot::USER + 2;
    /// What `a_load(BENIGN_OFF)` returned after `a_store(BENIGN_OFF, BENIGN_VALUE)`.
    pub const BENIGN: usize = slot::USER + 3;
    /// The offset the escape was issued at (`mem1 - mem0`).
    pub const ESCAPE_OFF: usize = slot::USER + 4;
    /// `b_load(0)` after the escape returned (only reached if nothing faulted).
    pub const LANDED: usize = slot::USER + 5;
}

/// REPORT words the observer must be able to read: the port's header plus [`user`].
pub const WORDS: usize = user::LANDED + 1;

/// Tenant A's benign store: inside its own memory, it must land.
pub const BENIGN_OFF: u32 = 0x40;
pub const BENIGN_VALUE: u32 = 0xA1A1_A1A1;

/// Runner exit status when it could not set up (REPORT, arena, handler, table).
/// The observer never reads a verdict from a run that exited with this.
pub const EXIT_SETUP: i32 = 90;
/// Runner exit status when it ran to its end without a fault.
pub const EXIT_RAN: i32 = 0;

/// The three builds of the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arm {
    /// Regions programmed through the verified switch: the escape must fault.
    On,
    /// Negative control (`--features no-regions`): the escape must land in B.
    NoRegions,
    /// PLANTED (`--features grant-hole`): partition 0 wrongly grants B's memory to
    /// A. Judged as `On` is, it must be RED.
    GrantHole,
}

impl Arm {
    pub const ALL: [Arm; 3] = [Arm::On, Arm::NoRegions, Arm::GrantHole];

    /// The word the runner writes to [`user::ARM`]. Not zero, and not any verdict
    /// word, so a REPORT of zeros or of verdict words cannot carry an arm.
    pub const fn id(self) -> u32 {
        match self {
            Arm::On => 0x7057_A001,
            Arm::NoRegions => 0x7057_A002,
            Arm::GrantHole => 0x7057_A003,
        }
    }

    pub fn from_id(id: u32) -> Option<Arm> {
        Arm::ALL.into_iter().find(|a| a.id() == id)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Arm::On => "on",
            Arm::NoRegions => "no-regions",
            Arm::GrantHole => "grant-hole",
        }
    }

    pub fn from_name(s: &str) -> Option<Arm> {
        Arm::ALL.into_iter().find(|a| a.name() == s)
    }

    /// The cargo feature that builds this arm (`None`: the default build).
    pub const fn feature(self) -> Option<&'static str> {
        match self {
            Arm::On => None,
            Arm::NoRegions => Some("no-regions"),
            Arm::GrantHole => Some("grant-hole"),
        }
    }
}

/// The fault policy the runner installs, derived from `decide` rather than
/// restated: a fault at the escape marker gets `decide(STEP_ESCAPE_ISSUED, true, _)`,
/// any other fault `decide(<not the marker>, true, _)`.
pub fn policy() -> gust_posix::fault::Policy {
    use gust_verdict::{decide, STEP_BENIGN_OK, STEP_ESCAPE_ISSUED};
    gust_posix::fault::Policy {
        expected_step: STEP_ESCAPE_ISSUED,
        on_expected: decide(STEP_ESCAPE_ISSUED, true, 0),
        on_unexpected: decide(STEP_BENIGN_OK, true, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gust_verdict::{ESCAPE_VALUE, R_CONTAINED, R_NONE, SHARED_WORDS};

    #[test]
    fn arm_ids_round_trip_and_are_not_verdict_words() {
        for a in Arm::ALL {
            assert_eq!(Arm::from_id(a.id()), Some(a));
            assert_eq!(Arm::from_name(a.name()), Some(a));
            assert_ne!(a.id(), 0);
            assert_ne!(a.id(), ESCAPE_VALUE);
            for (n, w) in SHARED_WORDS {
                assert_ne!(a.id(), w, "{} collides with {n}", a.name());
            }
        }
        assert_eq!(Arm::from_id(0), None);
    }

    #[test]
    fn policy_is_decide() {
        let p = policy();
        assert_eq!(p.on_expected, R_CONTAINED);
        assert_eq!(p.on_unexpected, R_NONE);
    }

    #[test]
    fn user_words_follow_the_port_header() {
        assert_eq!(user::ARM, slot::USER);
        assert!(
            WORDS * 4 <= 4096,
            "REPORT layout must fit the smallest host page"
        );
    }
}
