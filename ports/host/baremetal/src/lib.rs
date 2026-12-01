//! Bare-metal host layer for gust (rework step 3, docs/architecture/three-modes-two-axes.md).
//!
//! What a gust binary needs from "no operating system underneath": the debug console
//! its demonstrators report through, and the exit that ends a run with its verdict.
//! Boot and fault entry follow.
#![no_std]

pub mod console;
pub mod exit;
