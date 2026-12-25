//! Verified wrap-safe time math for the **gust:os `time`** capability seam
//! (REQ-OS-SYSCALL-001 / REQ-OS-TIMER-001). The `time` interface in
//! `wit/os/gust-os.wit` documents its deadline/elapsed helpers as
//! *wrap-safe over the counter domain, widened to u64* — this crate is the
//! single implementation of that math, Kani-proven, so the time-provider is a
//! thin binding over a verified core rather than carrying the arithmetic inline.
//!
//! The clock behind the seam is `gust:hal/clock`: 64 bits, and it never goes back.
//! `widen` makes such a clock from a 32-bit or 16-bit hardware counter.
//! `elapsed` is written wrap-safe (a wrapping-difference half-range test) so it
//! stays correct even across a single wrap of the domain — not merely in the
//! non-wrapping window a plain `now >= deadline` would cover.
#![cfg_attr(not(kani), no_std)]

/// Half of the u64 domain — the wrap-safe "reached" boundary. A deadline is
/// considered reached once `now` is within the trailing half-domain of it
/// (`now - deadline` small), and still pending while it is within the leading
/// half (`deadline - now` small). This is the standard tick-comparison idiom.
const HALF: u64 = 1 << 63;

/// Deadline = `now + ticks`, wrapping over the u64 domain (never panics/overflows).
/// `ticks` is the caller's requested delay; the seam contract is that meaningful
/// delays are `< HALF` (astronomically large at any real tick rate).
#[inline]
pub const fn deadline(now: u64, ticks: u64) -> u64 {
    now.wrapping_add(ticks)
}

/// Has `deadline` been reached, given the current `now`? Wrap-safe: true once
/// `now` has advanced to or past `deadline` (within the trailing half-domain),
/// false while `deadline` is still ahead (within the leading half-domain).
/// Equivalent to `now >= deadline` in the non-wrapping window, but correct across
/// one wrap — which a plain comparison is not.
#[inline]
pub const fn elapsed(now: u64, deadline: u64) -> bool {
    now.wrapping_sub(deadline) < HALF
}

/// Count on from `last` to the 64-bit instant whose low `bits` bits equal the counter value
/// `raw`: the overflow-counting step for whoever provides `gust:hal/clock`. [`read_clock`]
/// is the whole step around it.
///
/// Right for a counter that counts up through its full range, if less than three quarters
/// of that range passed since `last`. The last quarter is kept for a reading that is OLDER
/// than `last` (taken before somebody else moved the clock on): that gives `last` again
/// instead of a jump by a whole range. An older reading has to lie after instant 0, so a
/// `last` that starts at 0 takes over whatever the counter shows first. `bits` above 32
/// counts as 32, and has to be the counter's real width.
#[inline]
pub const fn widen(last: u64, raw: u32, bits: u32) -> u64 {
    let mask = if bits >= 32 { u32::MAX as u64 } else { (1u64 << bits) - 1 };
    let behind = last.wrapping_sub(raw as u64) & mask;
    if behind <= (mask + 1) / 4 && behind <= last {
        last
    } else {
        last.wrapping_add((raw as u64).wrapping_sub(last) & mask)
    }
}

/// What a board gives [`read_clock`]: its counter, a place for the last instant, and its
/// interrupt mask. The three rules of `gust:hal/clock` apply: the counter counts UP through
/// its full range, and less than three quarters of it pass between two calls. One core only:
/// a mask does not keep another core out.
pub trait Counter {
    /// The counter's real width, 32 at most.
    const BITS: u32;
    /// Mask EVERY interrupt that can call `read-clock` or change the stored instant, and
    /// return how the mask was before. Never open one that the caller had masked (with
    /// BASEPRI on ARM: write BASEPRI_MAX).
    fn mask(&self) -> u32;
    /// Put the mask back to what `mask` returned. Not "unmask": the caller may have masked
    /// the interrupts itself.
    fn restore(&self, before: u32);
    /// One reading. A counter in another clock domain has to be read until two readings
    /// agree. Limit the tries, the interrupts are masked: when they run out, return the last
    /// good reading, so time stands still for this one call, and count such calls: too many
    /// in a row break rule 1 (three quarters of the range without a good reading).
    fn count(&self) -> u32;
    /// The stored instant. It starts at 0 and only `keep` changes it.
    fn last(&self) -> u64;
    /// Store the instant.
    fn keep(&self, now: u64);
}

/// The whole of `gust:hal/clock.read-clock`: everything between the mask and the restore.
#[inline]
pub fn read_clock<C: Counter>(c: &C) -> u64 {
    let before = c.mask();
    let now = widen(c.last(), c.count(), C::BITS);
    c.keep(now);
    c.restore(before);
    now
}

// ───────────────────────────── proofs ─────────────────────────────
#[cfg(kani)]
mod proofs {
    use super::*;

    /// `deadline` is total (never panics/overflows) and `deadline(now, 0) == now`.
    #[kani::proof]
    fn deadline_total_and_zero_is_now() {
        let now: u64 = kani::any();
        let ticks: u64 = kani::any();
        let _ = deadline(now, ticks); // no panic for any inputs
        assert_eq!(deadline(now, 0), now);
    }

    /// A deadline is NOT yet elapsed the instant it is set, for any real
    /// (half-domain-bounded, non-zero) delay — the wrap-safe "in the future" property.
    #[kani::proof]
    fn fresh_deadline_not_elapsed() {
        let now: u64 = kani::any();
        let ticks: u64 = kani::any();
        kani::assume(ticks > 0 && ticks < HALF);
        assert!(!elapsed(now, deadline(now, ticks)));
    }

    /// Exactly at the deadline, it IS elapsed (`elapsed(d, d)` is true).
    #[kani::proof]
    fn at_deadline_is_elapsed() {
        let d: u64 = kani::any();
        assert!(elapsed(d, d));
    }

    /// Once `now` has advanced by the full delay, the deadline IS elapsed —
    /// wrap-safe across the domain. Monotone completion of a set deadline.
    #[kani::proof]
    fn advanced_to_deadline_is_elapsed() {
        let base: u64 = kani::any();
        let ticks: u64 = kani::any();
        kani::assume(ticks < HALF);
        let d = deadline(base, ticks);
        assert!(elapsed(base.wrapping_add(ticks), d));
    }

    /// For every width from 1 to 32 and every start, `widen` gives the true instant after a
    /// step of less than three quarters of the range, and `last` for a reading that is
    /// older by up to a quarter and not from before instant 0.
    #[kani::proof]
    fn widen_returns_the_true_instant() {
        let bits = 1 + (kani::any::<u8>() % 32) as u32;
        let mask = if bits == 32 { u32::MAX as u64 } else { (1u64 << bits) - 1 };
        let quarter = (mask + 1) / 4;
        let last: u64 = kani::any();
        let step = kani::any::<u64>() & mask;
        let t = last.wrapping_add(step);
        let now = widen(last, (t & mask) as u32, bits);
        kani::cover!(bits == 32 && step <= mask - quarter && last >> 32 != t >> 32, "a 32-bit counter overflows");
        kani::cover!(bits == 16 && step <= mask - quarter && last >> 16 != t >> 16, "a 16-bit counter overflows");
        kani::cover!(bits == 16 && step == mask, "a reading one tick older");
        kani::cover!(bits == 16 && last == 0 && step == mask, "the first call, late in the range");
        let older = step > mask - quarter && mask + 1 - step <= last;
        assert_eq!(now, if older { last } else { t });
    }

    /// `elapsed` agrees with a plain `>=` comparison whenever no wrap occurs
    /// (the practical regime) — so the wrap-safe form is a strict superset, not a
    /// behavior change for real values.
    #[kani::proof]
    fn matches_plain_compare_without_wrap() {
        let now: u64 = kani::any();
        let d: u64 = kani::any();
        // No wrap in either direction of the difference within the half-domain.
        kani::assume(now >= d);
        kani::assume(now - d < HALF);
        assert!(elapsed(now, d));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::cell::Cell;
    use std::vec::Vec;

    /// A machine that moves on by `tick` at every load, store, reading and mask operation.
    /// An overflow interrupt becomes pending at step `irq_at` and runs as soon as the mask
    /// lets it; its handler makes a complete call of its own.
    struct Board<const BITS: u32> {
        time: Cell<u64>,
        tick: u64,
        steps: Cell<u32>,
        irq_at: u32,
        masked: Cell<u32>,
        ran: Cell<bool>,
        last: [Cell<u32>; 2],
        read_at: Cell<u64>,
    }

    impl<const BITS: u32> Board<BITS> {
        fn new(start: u64, tick: u64, irq_at: u32, masked: u32) -> Self {
            Board {
                time: Cell::new(start),
                tick,
                steps: Cell::new(0),
                irq_at,
                masked: Cell::new(masked),
                ran: Cell::new(false),
                last: [Cell::new(start as u32), Cell::new((start >> 32) as u32)],
                read_at: Cell::new(0),
            }
        }
        fn step(&self) {
            self.time.set(self.time.get() + self.tick);
            self.steps.set(self.steps.get() + 1);
            if !self.ran.get() && self.steps.get() >= self.irq_at && self.masked.get() == 0 {
                self.ran.set(true);
                let main_read = self.read_at.get();
                read_clock(self);
                self.read_at.set(main_read);
            }
        }
    }

    impl<const BITS: u32> Counter for Board<BITS> {
        const BITS: u32 = BITS;
        fn mask(&self) -> u32 {
            self.step();
            let before = self.masked.replace(1);
            self.step();
            before
        }
        fn restore(&self, before: u32) {
            self.masked.set(before);
            self.step();
        }
        fn count(&self) -> u32 {
            self.step();
            self.read_at.set(self.time.get());
            (self.time.get() & ((1u64 << BITS) - 1)) as u32
        }
        fn last(&self) -> u64 {
            self.step();
            let low = self.last[0].get();
            self.step();
            u64::from(self.last[1].get()) << 32 | u64::from(low)
        }
        fn keep(&self, now: u64) {
            self.step();
            self.last[0].set(now as u32);
            self.step();
            self.last[1].set((now >> 32) as u32);
        }
    }

    // The ways to get it wrong that this repository has seen written down or built.
    fn no_mask<C: Counter>(c: &C) -> u64 {
        let now = widen(c.last(), c.count(), C::BITS);
        c.keep(now);
        now
    }
    fn last_before_mask<C: Counter>(c: &C) -> u64 {
        let last = c.last();
        let before = c.mask();
        let now = widen(last, c.count(), C::BITS);
        c.keep(now);
        c.restore(before);
        now
    }
    fn count_before_mask<C: Counter>(c: &C) -> u64 {
        let raw = c.count();
        let before = c.mask();
        let now = widen(c.last(), raw, C::BITS);
        c.keep(now);
        c.restore(before);
        now
    }
    fn unmask_at_the_end<C: Counter>(c: &C) -> u64 {
        c.mask();
        let now = widen(c.last(), c.count(), C::BITS);
        c.keep(now);
        c.restore(0);
        now
    }
    fn stored_value_read_again<C: Counter>(c: &C) -> u64 {
        read_clock(c);
        c.last()
    }

    /// Every step of the call as the moment of the interrupt, starts around the counter's
    /// overflow and around 2^32, slow and fast counters, called with the interrupts open
    /// and masked. Counts the runs in which the call returned anything but the instant of
    /// its own reading, a later call was wrong, or the mask had changed.
    fn wrong<const BITS: u32>(call: fn(&Board<BITS>) -> u64) -> (u32, u32) {
        let range = 1u64 << BITS;
        let (mut runs, mut bad) = (0, 0);
        for base in [range, 3 * range, 1 << 32, 5 << 32] {
            for back in 0..=40u64 {
                for tick in [1, 3, range / 64, range / 40] {
                    for irq_at in 1..=24 {
                        for masked in [0, 1] {
                            let Some(start) = base.checked_sub(back * tick) else { continue };
                            let b = Board::<BITS>::new(start, tick, irq_at, masked);
                            let first = call(&b) == b.read_at.get();
                            let kept = b.masked.get() == masked;
                            b.masked.set(0);
                            let later = read_clock(&b) == b.read_at.get();
                            runs += 1;
                            bad += u32::from(!(first && kept && later));
                        }
                    }
                }
            }
        }
        (runs, bad)
    }

    fn all_widths(name: &str, calls: (fn(&Board<16>) -> u64, fn(&Board<24>) -> u64, fn(&Board<32>) -> u64)) -> Vec<u32> {
        let r = [wrong(calls.0), wrong(calls.1), wrong(calls.2)];
        std::println!("{name}: wrong runs of all, 16/24/32 bits: {r:?}");
        assert!(r.iter().all(|x| x.0 > 10_000));
        r.iter().map(|x| x.1).collect()
    }

    #[test]
    fn an_interrupt_at_every_step_does_no_harm() {
        assert_eq!(all_widths("read_clock", (read_clock, read_clock, read_clock)), [0, 0, 0]);
    }

    #[test]
    fn every_known_mistake_is_noticed() {
        for (name, bad) in [
            ("no mask", all_widths("no mask", (no_mask, no_mask, no_mask))),
            ("last before the mask", all_widths("last before the mask", (last_before_mask, last_before_mask, last_before_mask))),
            ("counter before the mask", all_widths("counter before the mask", (count_before_mask, count_before_mask, count_before_mask))),
            ("unmask instead of restore", all_widths("unmask instead of restore", (unmask_at_the_end, unmask_at_the_end, unmask_at_the_end))),
            ("stored value read again", all_widths("stored value read again", (stored_value_read_again, stored_value_read_again, stored_value_read_again))),
        ] {
            assert!(bad.iter().all(|&b| b > 0), "{name}: not noticed at some width");
        }
    }

    #[test]
    fn the_first_call_takes_what_the_counter_shows() {
        for bits in [16, 24, 32] {
            let top = ((1u64 << bits) - 1) as u32;
            for raw in [0, 1, top / 4, top / 2, top - top / 4, top - 1, top] {
                assert_eq!(widen(0, raw, bits), u64::from(raw));
            }
        }
    }

    #[test]
    fn an_older_reading_holds_the_clock() {
        for bits in [16, 24, 32] {
            let quarter = 1u64 << (bits - 2);
            for last in [5000 + (1u64 << bits), (1 << 32) + 3, 7 << 33] {
                let at = |t: u64| widen(last, (t & ((1u64 << bits) - 1)) as u32, bits);
                assert_eq!([at(last - 1), at(last - quarter)], [last, last]);
                assert_eq!([at(last + 1), at(last + 3 * quarter - 1)], [last + 1, last + 3 * quarter - 1]);
            }
        }
    }
}
