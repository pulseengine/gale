//! Kani model-checking harnesses for the semaphore.
//!
//! Run with: cargo kani --harness <name>
//! These are bounded model checks that exhaustively verify properties
//! within the specified bounds.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::wildcard_enum_match_arm,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

#[cfg(kani)]
mod kani_proofs {
    use gale::error::*;
    use gale::sem::{Semaphore, TakeResult};

    /// Exhaustively verify init rejects invalid parameters.
    #[kani::proof]
    fn init_validates_parameters() {
        let count: u32 = kani::any();
        let limit: u32 = kani::any();

        // Bound the search space
        kani::assume(count <= 20);
        kani::assume(limit <= 20);

        match Semaphore::init(count, limit) {
            Ok(sem) => {
                assert!(limit > 0);
                assert!(count <= limit);
                assert!(sem.count_get() <= sem.limit_get());
            }
            Err(e) => {
                assert_eq!(e, EINVAL);
                assert!(limit == 0 || count > limit);
            }
        }
    }

    /// Verify give preserves invariant for all reachable states.
    #[kani::proof]
    fn give_preserves_invariant() {
        let count: u32 = kani::any();
        let limit: u32 = kani::any();

        kani::assume(limit > 0 && limit <= 10);
        kani::assume(count <= limit);

        let mut sem = Semaphore::init(count, limit).unwrap();
        sem.give();

        assert!(sem.count_get() <= sem.limit_get());
        assert!(sem.limit_get() == limit);
    }

    /// Verify try_take preserves invariant for all reachable states.
    #[kani::proof]
    fn try_take_preserves_invariant() {
        let count: u32 = kani::any();
        let limit: u32 = kani::any();

        kani::assume(limit > 0 && limit <= 10);
        kani::assume(count <= limit);

        let mut sem = Semaphore::init(count, limit).unwrap();
        let result = sem.try_take();

        assert!(sem.count_get() <= sem.limit_get());
        if count > 0 {
            assert_eq!(result, TakeResult::Acquired);
            assert_eq!(sem.count_get(), count - 1);
        } else {
            assert_eq!(result, TakeResult::WouldBlock);
            assert_eq!(sem.count_get(), 0);
        }
    }

    /// Verify reset brings semaphore to clean state.
    #[kani::proof]
    fn reset_clears_count() {
        let count: u32 = kani::any();
        let limit: u32 = kani::any();

        kani::assume(limit > 0 && limit <= 10);
        kani::assume(count <= limit);

        let mut sem = Semaphore::init(count, limit).unwrap();
        sem.reset();

        assert_eq!(sem.count_get(), 0);
        assert_eq!(sem.limit_get(), limit);
    }

    /// Verify give-take roundtrip returns to original count.
    #[kani::proof]
    fn give_take_roundtrip() {
        let count: u32 = kani::any();
        let limit: u32 = kani::any();

        kani::assume(limit > 0 && limit <= 10);
        kani::assume(count < limit);

        let mut sem = Semaphore::init(count, limit).unwrap();
        sem.give();
        sem.try_take();

        assert_eq!(sem.count_get(), count);
    }

    /// Verify a sequence of N operations maintains the invariant.
    #[kani::proof]
    #[kani::unwind(6)]
    fn operation_sequence_maintains_invariant() {
        let limit: u32 = kani::any();
        kani::assume(limit > 0 && limit <= 5);

        let count: u32 = kani::any();
        kani::assume(count <= limit);

        let mut sem = Semaphore::init(count, limit).unwrap();

        // 5 arbitrary operations
        for _ in 0..5 {
            let op: u8 = kani::any();
            kani::assume(op < 4);
            match op {
                0 => {
                    sem.give();
                }
                1 => {
                    sem.try_take();
                }
                2 => {
                    sem.reset();
                }
                _ => {
                    sem.count_get();
                }
            }
            assert!(sem.count_get() <= sem.limit_get());
        }
    }
}

// ---------------------------------------------------------------------------
// Mutex harnesses
// ---------------------------------------------------------------------------

#[cfg(kani)]
mod kani_mutex_proofs {
    use gale::error::*;
    use gale::mutex::{LockResult, Mutex, UnlockResult};
    use gale::thread::ThreadId;

    /// M1: invariant holds after init.
    #[kani::proof]
    fn mutex_init_invariant() {
        let m = Mutex::init();
        assert!(!m.is_locked());
        assert_eq!(m.lock_count_get(), 0);
        assert!(m.owner_get().is_none());
    }

    /// M3: lock on unlocked mutex acquires.
    #[kani::proof]
    fn mutex_lock_unlocked() {
        let thread_id: u32 = kani::any();
        let mut m = Mutex::init();

        assert_eq!(m.try_lock(ThreadId { id: thread_id }), LockResult::Acquired);
        assert_eq!(m.owner_get(), Some(ThreadId { id: thread_id }));
        assert_eq!(m.lock_count_get(), 1);
    }

    /// M4: reentrant lock increments count.
    #[kani::proof]
    #[kani::unwind(6)]
    fn mutex_lock_reentrant() {
        let thread_id: u32 = kani::any();
        let mut m = Mutex::init();
        m.try_lock(ThreadId { id: thread_id });

        let depth: u32 = kani::any();
        kani::assume(depth > 0 && depth <= 5);

        for _ in 0..depth {
            assert_eq!(m.try_lock(ThreadId { id: thread_id }), LockResult::Acquired);
        }
        assert_eq!(m.lock_count_get(), depth + 1);
        assert_eq!(m.owner_get(), Some(ThreadId { id: thread_id }));
    }

    /// M5: different thread gets WouldBlock.
    #[kani::proof]
    fn mutex_lock_contended() {
        let owner: u32 = kani::any();
        let other: u32 = kani::any();
        kani::assume(owner != other);

        let mut m = Mutex::init();
        m.try_lock(ThreadId { id: owner });

        assert_eq!(m.try_lock(ThreadId { id: other }), LockResult::WouldBlock);
        assert_eq!(m.owner_get(), Some(ThreadId { id: owner }));
        assert_eq!(m.lock_count_get(), 1);
    }

    /// M6a: unlock with no owner returns EINVAL.
    #[kani::proof]
    fn mutex_unlock_not_locked() {
        let thread_id: u32 = kani::any();
        let mut m = Mutex::init();
        assert!(matches!(m.unlock(ThreadId { id: thread_id }), Err(EINVAL)));
    }

    /// M6b: unlock by non-owner returns EPERM.
    #[kani::proof]
    fn mutex_unlock_not_owner() {
        let owner: u32 = kani::any();
        let other: u32 = kani::any();
        kani::assume(owner != other);

        let mut m = Mutex::init();
        m.try_lock(ThreadId { id: owner });
        assert!(matches!(m.unlock(ThreadId { id: other }), Err(EPERM)));
        assert_eq!(m.lock_count_get(), 1);
    }

    /// M7: reentrant unlock decrements count.
    #[kani::proof]
    fn mutex_unlock_reentrant() {
        let thread_id: u32 = kani::any();
        let mut m = Mutex::init();
        m.try_lock(ThreadId { id: thread_id });
        m.try_lock(ThreadId { id: thread_id });
        m.try_lock(ThreadId { id: thread_id });

        assert!(matches!(
            m.unlock(ThreadId { id: thread_id }),
            Ok(UnlockResult::Released)
        ));
        assert_eq!(m.lock_count_get(), 2);
        assert_eq!(m.owner_get(), Some(ThreadId { id: thread_id }));
    }

    /// M9: final unlock fully releases mutex.
    #[kani::proof]
    fn mutex_unlock_final() {
        let thread_id: u32 = kani::any();
        let mut m = Mutex::init();
        m.try_lock(ThreadId { id: thread_id });

        assert!(matches!(
            m.unlock(ThreadId { id: thread_id }),
            Ok(UnlockResult::Unlocked)
        ));
        assert!(!m.is_locked());
        assert_eq!(m.lock_count_get(), 0);
        assert!(m.owner_get().is_none());
    }

    /// Lock-unlock roundtrip returns to init state.
    #[kani::proof]
    fn mutex_lock_unlock_roundtrip() {
        let thread_id: u32 = kani::any();
        let mut m = Mutex::init();
        m.try_lock(ThreadId { id: thread_id });
        m.unlock(ThreadId { id: thread_id }).unwrap();
        assert!(!m.is_locked());
        assert_eq!(m.lock_count_get(), 0);
    }

    /// Reentrant full unwind: N locks followed by N unlocks.
    #[kani::proof]
    #[kani::unwind(6)]
    fn mutex_reentrant_full_unwind() {
        let thread_id: u32 = kani::any();
        let depth: u32 = kani::any();
        kani::assume(depth > 0 && depth <= 5);

        let mut m = Mutex::init();
        let mut i: u32 = 0;
        while i < depth {
            m.try_lock(ThreadId { id: thread_id });
            i += 1;
        }
        assert_eq!(m.lock_count_get(), depth);

        i = 0;
        while i < depth {
            m.unlock(ThreadId { id: thread_id }).unwrap();
            i += 1;
        }
        assert!(!m.is_locked());
    }

    /// M1 invariant holds after arbitrary operation sequence.
    #[kani::proof]
    #[kani::unwind(6)]
    fn mutex_operation_sequence_m1() {
        let mut m = Mutex::init();

        for _ in 0..5 {
            let op: u8 = kani::any();
            let tid: u32 = kani::any();
            kani::assume(op < 3);

            match op {
                0 => {
                    m.try_lock(ThreadId { id: tid });
                }
                1 => {
                    let _ = m.unlock(ThreadId { id: tid });
                }
                _ => {
                    m.is_locked();
                }
            }

            // M1 check
            assert!((m.lock_count_get() > 0) == m.owner_get().is_some());
        }
    }
}

// ---------------------------------------------------------------------------
// Message queue harnesses
// ---------------------------------------------------------------------------

#[cfg(kani)]
mod kani_msgq_proofs {
    use gale::error::*;
    use gale::msgq::MsgQ;

    /// MQ2: init rejects invalid parameters.
    #[kani::proof]
    fn msgq_init_validates_parameters() {
        let msg_size: u32 = kani::any();
        let max_msgs: u32 = kani::any();

        kani::assume(msg_size <= 256);
        kani::assume(max_msgs <= 64);

        match MsgQ::init(msg_size, max_msgs) {
            Ok(mq) => {
                assert!(msg_size > 0);
                assert!(max_msgs > 0);
                assert!(msg_size.checked_mul(max_msgs).is_some());
                assert_eq!(mq.num_used_get(), 0);
                assert_eq!(mq.num_free_get(), max_msgs);
            }
            Err(e) => {
                assert_eq!(e, EINVAL);
                assert!(msg_size == 0 || max_msgs == 0 || msg_size.checked_mul(max_msgs).is_none());
            }
        }
    }

    /// MQ5/MQ6: put preserves invariant.
    #[kani::proof]
    #[kani::unwind(9)]
    fn msgq_put_preserves_invariant() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 8);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        // Put some messages
        let n: u32 = kani::any();
        kani::assume(n <= max_msgs);

        let mut i: u32 = 0;
        while i < n {
            mq.put().unwrap();
            i += 1;
        }

        // Try one more
        let result = mq.put();
        if n < max_msgs {
            assert!(result.is_ok());
            assert_eq!(mq.num_used_get(), n + 1);
        } else {
            assert!(result.is_err());
            assert_eq!(mq.num_used_get(), n);
        }
        assert!(mq.num_used_get() <= mq.max_msgs_get());
    }

    /// MQ8/MQ9: get preserves invariant.
    #[kani::proof]
    #[kani::unwind(9)]
    fn msgq_get_preserves_invariant() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 8);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        let n: u32 = kani::any();
        kani::assume(n <= max_msgs);

        let mut i: u32 = 0;
        while i < n {
            mq.put().unwrap();
            i += 1;
        }

        let result = mq.get();
        if n > 0 {
            assert!(result.is_ok());
            assert_eq!(mq.num_used_get(), n - 1);
        } else {
            assert!(result.is_err());
            assert_eq!(mq.num_used_get(), 0);
        }
    }

    /// MQ7: put_front retreats read_idx correctly.
    #[kani::proof]
    #[kani::unwind(9)]
    fn msgq_put_front_preserves_invariant() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 8);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        let n: u32 = kani::any();
        kani::assume(n < max_msgs);

        let mut i: u32 = 0;
        while i < n {
            mq.put().unwrap();
            i += 1;
        }

        let result = mq.put_front();
        assert!(result.is_ok());
        assert_eq!(mq.num_used_get(), n + 1);
        assert!(mq.num_used_get() <= mq.max_msgs_get());
    }

    /// MQ10: peek_at returns valid slot.
    #[kani::proof]
    #[kani::unwind(9)]
    fn msgq_peek_at_valid_slot() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 8);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        let n: u32 = kani::any();
        kani::assume(n > 0 && n <= max_msgs);

        let mut i: u32 = 0;
        while i < n {
            mq.put().unwrap();
            i += 1;
        }

        let idx: u32 = kani::any();
        kani::assume(idx < n);
        let slot = mq.peek_at(idx).unwrap();
        assert!(slot < max_msgs);
    }

    /// MQ11: purge resets queue.
    #[kani::proof]
    #[kani::unwind(9)]
    fn msgq_purge_resets() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 8);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        let n: u32 = kani::any();
        kani::assume(n <= max_msgs);

        let mut i: u32 = 0;
        while i < n {
            mq.put().unwrap();
            i += 1;
        }

        let old_used = mq.purge();
        assert_eq!(old_used, n);
        assert_eq!(mq.num_used_get(), 0);
        assert!(mq.is_empty());
        assert_eq!(mq.read_idx_get(), mq.write_idx_get());
    }

    /// MQ13: ring consistency after operation sequence.
    #[kani::proof]
    #[kani::unwind(6)]
    fn msgq_operation_sequence_ring_consistency() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 4);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        for _ in 0..5 {
            let op: u8 = kani::any();
            kani::assume(op < 4);
            match op {
                0 => {
                    let _ = mq.put();
                }
                1 => {
                    let _ = mq.get();
                }
                2 => {
                    let _ = mq.put_front();
                }
                _ => {
                    mq.purge();
                }
            }
            assert!(mq.num_used_get() <= mq.max_msgs_get());
            let expected = (mq.read_idx_get() + mq.num_used_get()) % mq.max_msgs_get();
            assert_eq!(mq.write_idx_get(), expected);
        }
    }

    /// Fill-drain roundtrip returns to empty.
    #[kani::proof]
    #[kani::unwind(6)]
    fn msgq_fill_drain_roundtrip() {
        let max_msgs: u32 = kani::any();
        kani::assume(max_msgs > 0 && max_msgs <= 5);

        let mut mq = MsgQ::init(4, max_msgs).unwrap();

        let mut i: u32 = 0;
        while i < max_msgs {
            mq.put().unwrap();
            i += 1;
        }
        assert!(mq.is_full());

        i = 0;
        while i < max_msgs {
            mq.get().unwrap();
            i += 1;
        }
        assert!(mq.is_empty());
    }
}

// ---------------------------------------------------------------------------
// Event harnesses
// ---------------------------------------------------------------------------

#[cfg(kani)]
mod kani_event_proofs {
    use gale::event::Event;

    /// EV7: init creates event with all bits cleared.
    #[kani::proof]
    fn event_init() {
        let ev = Event::init();
        assert_eq!(ev.events_get(), 0);
    }

    /// EV8: post is monotonic — never clears bits.
    #[kani::proof]
    fn event_post_monotonic() {
        let initial: u32 = kani::any();
        let new_bits: u32 = kani::any();

        let mut ev = Event::init();
        ev.set(initial);
        let before = ev.events_get();

        ev.post(new_bits);
        let after = ev.events_get();

        // All bits set before are still set
        assert_eq!(before & after, before);
        // Result is OR of both
        assert_eq!(after, initial | new_bits);
    }

    /// EV2+EV3: set then clear roundtrip yields 0.
    #[kani::proof]
    fn event_set_clear() {
        let value: u32 = kani::any();

        let mut ev = Event::init();
        ev.set(value);
        assert_eq!(ev.events_get(), value);

        ev.clear(value);
        assert_eq!(ev.events_get(), 0);
    }

    /// EV5: wait_check_any returns true when any desired bit is set.
    #[kani::proof]
    fn event_wait_any() {
        let events: u32 = kani::any();
        let desired: u32 = kani::any();

        let mut ev = Event::init();
        ev.set(events);

        let result = ev.wait_check_any(desired);
        assert_eq!(result, (events & desired) != 0);
    }

    /// EV6: wait_check_all returns true when all desired bits are set.
    #[kani::proof]
    fn event_wait_all() {
        let events: u32 = kani::any();
        let desired: u32 = kani::any();

        let mut ev = Event::init();
        ev.set(events);

        let result = ev.wait_check_all(desired);
        assert_eq!(result, (events & desired) == desired);
    }
}
