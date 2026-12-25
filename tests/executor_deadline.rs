//! One deadline wakes its task once (`exec_poll_round` = `expire` then `poll_round`).
#![allow(unsafe_code, clippy::indexing_slicing, clippy::arithmetic_side_effects)]
use gale::executor::{TaskState, Tasks};
use std::cell::Cell;

thread_local! {
    static POLLS: Cell<u32> = const { Cell::new(0) };
    static DONE: Cell<u32> = const { Cell::new(0) };
}

/// The task body behind the trusted seam: counts its polls; done once `DONE` is 1.
#[unsafe(no_mangle)]
pub extern "C" fn poll_task(_id: u32) -> u32 {
    POLLS.with(|p| p.set(p.get() + 1));
    DONE.with(Cell::get)
}

fn rounds(t: &mut Tasks, from: u64, to: u64) -> u32 {
    POLLS.with(|p| p.set(0));
    for now in from..to {
        t.expire(now);
        t.poll_round();
    }
    POLLS.with(Cell::get)
}

#[test]
fn a_task_that_sleeps_once_is_polled_once() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    t.set_deadline(h, 10);
    assert_eq!(rounds(&mut t, 0, 10), 0, "before the deadline");
    assert_eq!(rounds(&mut t, 10, 100), 1, "from the deadline on");
    assert_eq!(t.slept_status(h, 100), 1, "still reported as elapsed");
}

#[test]
fn a_new_deadline_wakes_again_even_the_same_instant() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    for d in [10, 10, 5, 30] {
        t.set_deadline(h, d);
        assert_eq!(rounds(&mut t, 30, 40), 1, "deadline {d}");
    }
}

#[test]
fn a_fired_deadline_neither_hides_nor_repeats_the_next_alarm() {
    let mut t = Tasks::new();
    let (a, b) = (t.admit(1), t.admit(2));
    t.set_deadline(a, 10);
    t.set_deadline(b, 50);
    assert_eq!(t.next_deadline(), 10);
    assert_eq!(rounds(&mut t, 10, 11), 1);
    assert_eq!(t.next_deadline(), 50);
    assert_eq!(rounds(&mut t, 11, 60), 1);
    assert_eq!(t.next_deadline(), u64::MAX);
}

#[test]
fn a_wake_still_polls_a_task_whose_deadline_has_fired() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    t.set_deadline(h, 10);
    assert_eq!(rounds(&mut t, 10, 20), 1);
    t.wake(h);
    assert_eq!(rounds(&mut t, 20, 30), 1);
}

#[test]
fn a_deadline_written_right_after_admit_fires() {
    // the shape of `exec_admit`: admit, then the plain `deadline` field
    for d in [0, 7] {
        let mut t = Tasks::new();
        let h = t.admit(1);
        t.deadline[h as usize] = d;
        assert_eq!(rounds(&mut t, d, d + 20), 1, "deadline {d}");
    }
}

#[test]
fn a_fresh_task_has_no_deadline() {
    let mut t = Tasks::new();
    t.deadline = [0; 8];
    t.fired = [true; 8];
    let h = t.admit(1);
    assert_eq!(rounds(&mut t, 0, 20), 0);
    t.deadline[h as usize] = 20;
    assert_eq!(rounds(&mut t, 20, 40), 1);
}

#[test]
fn sleeping_keeps_a_wake_that_is_already_there() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    t.wake(h);
    t.set_deadline(h, 50);
    assert_eq!(rounds(&mut t, 0, 10), 1, "the wake");
    assert_eq!(rounds(&mut t, 10, 60), 1, "the deadline");
}

#[test]
fn a_new_deadline_does_not_rearm_another_task() {
    let mut t = Tasks::new();
    let (a, b) = (t.admit(1), t.admit(2));
    t.set_deadline(a, 10);
    assert_eq!(rounds(&mut t, 10, 20), 1);
    t.set_deadline(b, 30);
    assert_eq!(rounds(&mut t, 20, 40), 1, "only task b");
}

#[test]
fn all_eight_tasks_wake_at_the_same_instant() {
    let mut t = Tasks::new();
    for _ in 0..8 {
        let h = t.admit(1);
        t.set_deadline(h, 10);
    }
    t.wake(3);
    t.expire(10);
    assert_eq!(t.ready, 0xFF, "in one step, and the earlier wake stays");
    assert_eq!(rounds(&mut t, 10, 40), 8);
}

#[test]
fn a_finished_task_neither_wakes_nor_takes_a_deadline() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    t.set_deadline(h, 10);
    t.state[h as usize] = TaskState::Done;
    assert_eq!(rounds(&mut t, 0, 20), 0);
    t.set_deadline(h, 30);
    assert_eq!((t.deadline[h as usize], rounds(&mut t, 20, 40)), (10, 0));
}

#[test]
fn a_ready_task_uses_up_its_passed_deadline() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    t.set_deadline(h, 10);
    t.wake(h);
    assert_eq!(rounds(&mut t, 10, 40), 1);
}

#[test]
fn a_task_that_reports_done_is_not_polled_again() {
    let mut t = Tasks::new();
    let h = t.admit(1);
    t.set_deadline(h, 10);
    DONE.with(|d| d.set(1));
    assert_eq!(rounds(&mut t, 10, 20), 1);
    assert!(matches!(t.state[h as usize], TaskState::Done));
    t.wake(h);
    t.set_deadline(h, 30);
    assert_eq!(rounds(&mut t, 20, 40), 0);
    DONE.with(|d| d.set(0));
}

#[test]
fn every_slot_takes_the_limits() {
    let mut t = Tasks::new();
    assert_eq!((t.next_deadline(), t.deadline), (u64::MAX, [u64::MAX; 8]));
    for want in 0..8 {
        assert_eq!(t.admit(1), want);
    }
    assert_eq!(t.admit(1), 0xFFFF_FFFF, "full");
    for h in 0..8 {
        t.set_deadline(h, 0);
        assert_eq!((t.deadline[h as usize], t.next_deadline()), (0, 0));
        t.expire(0);
        assert_eq!((t.ready, t.next_deadline()), (1 << h, u64::MAX));
        t.consume(h);
        t.wake(h);
        assert_eq!(t.ready, 1 << h);
        t.consume(h);
        t.set_deadline(h, u64::MAX);
        t.expire(u64::MAX - 1);
        assert_eq!(t.ready, 0, "u64::MAX is no timer");
    }
}

#[test]
fn a_finished_task_sets_no_alarm() {
    let mut t = Tasks::new();
    let (a, b) = (t.admit(1), t.admit(1));
    t.set_deadline(a, 10);
    t.set_deadline(b, 20);
    t.state[a as usize] = TaskState::Done;
    assert_eq!(t.next_deadline(), 20);
}
