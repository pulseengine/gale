//! Gale — a Rust reimplementation of Zephyr kernel primitives.
//!
//! Aimed at ASIL-D safety-critical use. Not certified to any standard.
//! What the proofs cover and what not: docs/safety/verification-honesty.md.
//!
//! Verification tracks:
//! - **Verus (this crate)**: SMT-checked contracts on the Rust source;
//!   `external_body` functions are trusted, not checked.
//! - **Rocq (proofs/ directory)**: invariants of hand-written abstract
//!   models, not connected to this code by a proof.
//!
//! ## Modules
//!
//! - [`error`] — Zephyr-compatible error codes
//! - [`priority`] — Bounded thread priority type
//! - [`thread`] — Thread state machine model
//! - [`wait_queue`] — Priority-ordered wait queue
//! - [`sem`] — Counting semaphore (port of kernel/sem.c)
//! - [`mutex`] — Reentrant mutex (port of kernel/mutex.c)
//! - [`condvar`] — Condition variable (port of kernel/condvar.c)
//! - [`cpu_mask`] — CPU affinity mask (port of kernel/cpu_mask.c)
//! - [`mpu`] — ARM MPU v7 region validation (port of arch/arm/core/mpu/)

#![no_std]
#![allow(unused_imports)]
// Verus-verified code: arithmetic safety and index bounds are proven by the
// SMT solver (requires/ensures clauses). These clippy lints are redundant
// for formally verified code and would require #[allow] on every function.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::self_assignment,
    clippy::absurd_extreme_comparisons,
    clippy::wildcard_enum_match_arm,
    clippy::checked_conversions
)]

#[cfg(kani)]
extern crate kani;

pub mod error;
pub mod executor;
pub mod health_monitor;
pub mod failsafe_io;
pub mod partition_switch;
pub mod priority;
pub mod thread;
pub mod wait_queue;
pub mod sem;
pub mod mutex;
pub mod condvar;
pub mod cpu_mask;
pub mod msgq;
pub mod pipe;
pub mod stack;
pub mod fifo;
pub mod lifo;
pub mod timer;
pub mod event;
pub mod mem_slab;
pub mod queue;
pub mod futex;
pub mod mbox;
pub mod timeout;
pub mod poll;
pub mod sched;
#[allow(clippy::suspicious_else_formatting)]
pub mod thread_lifecycle;
pub mod timeslice;
pub mod heap;
pub mod kheap;
pub mod work;
pub mod fatal;
pub mod fault_decode;
pub mod mempool;
pub mod dynamic;
pub mod smp_state;
pub mod pm;
pub mod ipi;
pub mod ipc;
pub mod stack_config;
pub mod device_init;
pub mod mem_domain;
pub mod spinlock;
pub mod spinlock_validate;
pub mod atomic;
pub mod userspace;
pub mod ring_buf;
pub mod zms;
pub mod systick;
pub mod mpu;
pub mod mpu_switch;
#[allow(clippy::many_single_char_names, clippy::too_many_lines)]
pub mod partition_check;
pub mod mmu;
pub mod usage;
pub mod net_buf;
pub mod cbprintf;
