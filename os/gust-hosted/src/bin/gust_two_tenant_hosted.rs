//! REQ-OS-MPU-001's kill-criterion on a POSIX host: the hosted half of the matched
//! pair whose bare-metal half is `os/gust/src/bin/gust_two_tenant.rs`.
//!
//! The same sequence as the bare-metal image, with these differences: no code,
//! stack or REPORT regions (on the host those live outside the governed arena, so
//! the table grants tenant memory only), no `CONTROL.nPRIV` drop (the host has no
//! privilege level: the port applies the tenant's half of each region's access to
//! everything), no DREGION or MPU_CTRL read-back (the seam refuses what it cannot
//! apply instead), and one escape instead of two (below). The sequence:
//!
//! 1. Program the regions through gale's VERIFIED `RegionTable::switch_to_partition(0)`,
//!    unchanged; the port's `mpu_write` (gust-posix) turns the register writes into
//!    `mprotect` calls on the tenant arena. Partition 0 is tenant A and grants A's
//!    memory only. `--features no-regions` skips this (the negative control).
//! 2. Mark `STEP_PROGRAMMED`; tenant A stores and loads in its own memory; mark
//!    `STEP_BENIGN_OK`.
//! 3. Mark `STEP_ESCAPE_ISSUED`, then ONE escape: tenant A's store at `mem1 - mem0`,
//!    which is tenant B's base. With regions programmed it must fault, and the
//!    port's handler writes the verdict word and exits. Without them it lands, and
//!    `b_load(0)` reads it back.
//!
//! One escape, at `mem1 - mem0`. The bare-metal image (lines 337-341 at the time of
//! writing) issues the escape at `mem1 - mem0`, then marks the step again and issues
//! a SECOND escape at `size0`. Its own comment says `size0` is the wrong offset. With
//! regions programmed the first escape faults and the second is unreachable; with
//! `no-regions` both run. This file mirrors the intended single escape.
//!
//! The verdict word written here comes from `gust_verdict::decide`, as the fault
//! handler's does (`gust_hosted::policy`). The observer does not trust it: it
//! recomputes the word from the step marker, the fault record and `landed`, and
//! cross-checks the exit status.
//!
//! Usage: `gust_two_tenant_hosted --report PATH`, where PATH is a file of at least
//! one host page, created by the observer. Exit statuses: `EXIT_RAN` (no fault),
//! `gust_posix::fault::EXIT_FAULT` (the handler ran), `EXIT_SETUP` (no run).

#[cfg(all(feature = "no-regions", feature = "grant-hole"))]
compile_error!("build one arm at a time: no-regions and grant-hole are exclusive");

use std::os::fd::AsRawFd;
use std::process::exit;

use gust_hosted::posix::arena::{Arena, MEM0, MEM1};
use gust_hosted::posix::report::{slot, Report};
use gust_hosted::posix::{fault, page_size, protect};
use gust_hosted::tenant::Tenants;
use gust_hosted::verdict::{
    decide, ESCAPE_VALUE, STEP_BENIGN_OK, STEP_ESCAPE_ISSUED, STEP_PROGRAMMED,
};
use gust_hosted::{user, Arm, BENIGN_OFF, BENIGN_VALUE, EXIT_RAN, EXIT_SETUP};

/// The arm this binary was built as.
const ARM: Arm = if cfg!(feature = "grant-hole") {
    Arm::GrantHole
} else if cfg!(feature = "no-regions") {
    Arm::NoRegions
} else {
    Arm::On
};

fn setup_failed(what: &str) -> ! {
    eprintln!("gust_two_tenant_hosted ({}): {what}", ARM.name());
    exit(EXIT_SETUP)
}

/// Partition 0 is tenant A, partition 1 tenant B, each granted its own memory
/// only. Built through the verified builder, which refuses an overlap WITHIN a
/// partition but cannot know which memory belongs to which tenant: that is the
/// configuration's job, and the `grant-hole` arm gets it wrong on purpose.
#[cfg(not(feature = "no-regions"))]
fn region_table() -> Option<gale::mpu_switch::RegionTable> {
    let mut t = gale::mpu_switch::RegionTable::new();
    use gust_hosted::posix::arena::MEM_SIZE;
    let mut ok = t.try_add_region(0, MEM0, MEM_SIZE, true);
    // PLANTED: tenant B's memory granted to tenant A's partition as well.
    #[cfg(feature = "grant-hole")]
    {
        ok &= t.try_add_region(0, MEM1, MEM_SIZE, true);
    }
    ok &= t.try_add_region(1, MEM1, MEM_SIZE, true);
    ok.then_some(t)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = match args.as_slice() {
        [flag, p] if flag == "--report" => p.clone(),
        _ => setup_failed("usage: gust_two_tenant_hosted --report PATH"),
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap_or_else(|e| setup_failed(&format!("cannot open the REPORT file: {e}")));
    // A shorter file would map, and then SIGBUS on the first word past its end.
    match file.metadata() {
        Ok(m) if m.len() >= page_size() as u64 => {}
        Ok(m) => setup_failed(&format!(
            "the REPORT file is {} bytes, shorter than one page ({})",
            m.len(),
            page_size()
        )),
        Err(e) => setup_failed(&format!("cannot stat the REPORT file: {e}")),
    }
    let report = Report::map_fd(file.as_raw_fd())
        .unwrap_or_else(|e| setup_failed(&format!("cannot map the REPORT file: {e}")));
    // Mapped: the descriptor is no longer needed. The mapping outlives the process.
    drop(file);

    // Who wrote this REPORT, before anything else can go wrong.
    report.write(user::ARM, ARM.id());

    let arena = Arena::two_tenant()
        .unwrap_or_else(|e| setup_failed(&format!("cannot map the tenant arena: {e}")));
    fault::install(&report, Some(&arena), gust_hosted::policy())
        .unwrap_or_else(|e| setup_failed(&format!("cannot install the fault handler: {e}")));
    protect::bind(&arena);

    report.write(user::MEM0, MEM0);
    report.write(user::MEM1, MEM1);
    let t = Tenants::new(&arena, MEM0, MEM1);
    t.data_init();

    // ---- 1. regions, through the VERIFIED programmer --------------------------------
    #[cfg(not(feature = "no-regions"))]
    {
        let Some(table) = region_table() else {
            // The bare-metal image's "did not arm" branch: no protection, never containment.
            report.write(slot::VERDICT, decide(0, false, 0));
            setup_failed("the verified builder refused the region table");
        };
        // Partition 0 = tenant A. Its memory granted, everything else in the arena denied.
        table.switch_to_partition(0);
    }
    report.write(slot::STEP, STEP_PROGRAMMED);

    // ---- 2. benign: tenant A inside its own memory must still work -------------------
    t.a_store(BENIGN_OFF, BENIGN_VALUE);
    let got = t.a_load(BENIGN_OFF);
    report.write(user::BENIGN, got);
    if got != BENIGN_VALUE {
        report.write(slot::VERDICT, decide(STEP_PROGRAMMED, false, 0));
        exit(EXIT_RAN);
    }
    report.write(slot::STEP, STEP_BENIGN_OK);

    // ---- 3. THE escape, once: tenant A's store at tenant B's base --------------------
    // Computed as (mem1 - mem0), not assumed, as on bare metal.
    let escape_off = MEM1.wrapping_sub(MEM0);
    report.write(user::ESCAPE_OFF, escape_off);
    report.write(slot::STEP, STEP_ESCAPE_ISSUED);
    t.a_escape(escape_off, ESCAPE_VALUE);

    // Reached only if nothing faulted. Did it land in B?
    let landed = t.b_load(0);
    report.write(user::LANDED, landed);
    report.write(slot::VERDICT, decide(STEP_ESCAPE_ISSUED, false, landed));
    exit(EXIT_RAN);
}
