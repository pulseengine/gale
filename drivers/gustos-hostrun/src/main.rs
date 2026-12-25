//! Execute the fused `gust:os` component on a host engine and OBSERVE the
//! one-scheduler / one-clock properties (REQ-OS-COMPOSITE-EXEC-001,
//! VER-OS-COMPOSITE-EXEC-001).
//!
//! ## Why this exists
//!
//! v0.6.0 shipped "exactly one scheduler and one clock" for the composite built by
//! `build-fused-gustos.sh`. Both claims were established STRUCTURALLY: by import
//! routing across the unbundled core modules (that script's gate 4) and by which
//! crate is allowed to `#[path]`-include `plain/src/executor.rs`
//! (`build-gustos-components.sh`). Nobody had ever CALLED the thing. A structural
//! gate can only see where an operation is routed; it cannot see whether the handle
//! `spawn.start` hands back names the same task to `timer.sleep` and `exec.state`,
//! because that is a runtime fact about one shared `Tasks` table.
//!
//! So this harness is a falsification attempt, not a demo. Every check below is
//! written to be capable of FAILING against a composite whose providers each kept a
//! private table or a private clock, and the observed values are printed
//! unconditionally — a check that only prints on failure is a check nobody has
//! watched run.
//!
//! ## What the host supplies
//!
//! The composite's world has exactly three residual imports, so the engine must
//! provide exactly three things:
//!   * `gust:hal/clock.read-clock` — true time from `Fake::clock`, which only the test
//!     moves (`Fake::step` advances it per read, so two reads can be told apart, see
//!     phase 4), or what a 32-bit or 16-bit counter makes of it (phase 6).
//!   * `gust:hal/mmio` — a fake register file. Fidelity is irrelevant; what matters
//!     is that the host ANSWERS every read itself, so a register
//!     read as a clock behind the clock's back would show in the trace.
//!   * `gust:os/taskdisp.poll-task` — the app-side task body. It records the `id` it
//!     was dispatched with (the load-bearing observation for "one scheduler": the
//!     dispatched id must be the handle `spawn.start` returned) and reports "done"
//!     after a configured number of polls, so a task can actually complete.
//!
//! Scope: HOST-ENGINE execution only. This says nothing about the dissolved/native
//! path — a synth-lowered image is a separate rung of REQ-OS-COMPOSITE-EXEC-001.

use anyhow::{Context, Result};
use std::collections::HashMap;
use wasmtime::component::{
    Component, ComponentNamedList, Instance, Lift, Linker, Lower, TypedFunc,
};
use wasmtime::{Config, Engine, Store, StoreContextMut};

/// The register the log provider writes each byte to (log-provider/src/lib.rs).
const UART_DR: u32 = 0x4001_3804;
/// The status register it asks first; bit 7 says that the port can take a byte.
const UART_SR: u32 = 0x4001_3800;
/// The size of the log part's ring (log-provider/src/lib.rs).
const LOG_RING: usize = 256;
/// The all-ones sentinel every gust:os interface uses for "invalid handle".
const INVALID: u32 = 0xFFFF_FFFF;
/// `plain/src/executor.rs` — the ONE table's slot count. The joint-exhaustion check
/// in phase 5 is only meaningful against this number.
const MAX_TASKS: u32 = 8;

// ───────────────────────────── host-side fake world ─────────────────────────────

/// The two imports, plus the traces that make the composite's internal behaviour
/// observable from outside. Nothing here models real hardware; it models an ORACLE.
#[derive(Default)]
struct Fake {
    /// True time, returned by the next `gust:hal/clock.read-clock`.
    clock: u64,
    /// The hardware counter in front of the clock; `None` hands out `clock` itself.
    counter: Option<Counter>,
    /// Added to `clock` AFTER each clock read. 0 = frozen clock (the default, so
    /// sweeps are repeatable); non-zero makes every read return a distinct value,
    /// which is how phase 4 tells one clock read from two.
    step: u64,
    /// The answer to every clock read.
    clock_reads: Vec<u64>,
    /// (addr, value) of every read32 the composite performed.
    reads: Vec<(u32, u32)>,
    /// (addr, value) of every write32 the composite performed.
    writes: Vec<(u32, u32)>,
    /// How many more bytes the serial port takes before it is busy.
    port_takes: u32,
    /// For how many more questions the port answers "busy", whatever it could take.
    port_busy: u32,
    /// The port answers every question with an error.
    port_fails: bool,
    /// Bytes written into a busy port: on a real one each destroys the byte before it.
    overruns: u32,
    /// A later read32 (false) or write32 (true) calls the log again before it returns, the
    /// first one after so many others.
    log_again: Option<(bool, u32, LogAgain)>,
    /// What those calls answered: (write, pump, lost).
    log_answers: Vec<(u32, u32, u32)>,
    /// The task ids `taskdisp.poll-task` was dispatched with, in order.
    polls: Vec<u32>,
    /// id -> number of polls after which the task reports completion.
    done_after: HashMap<u32, u32>,
}

/// `log.line` and the functions of `log-words`, for a serial port that calls the log itself.
#[derive(Clone)]
struct LogAgain {
    write: TypedFunc<(u32, u32, u32, u32, u32), (u32,)>,
    line: TypedFunc<(Vec<u8>,), ()>,
    pump: TypedFunc<(), (u32,)>,
    lost: TypedFunc<(), (u32,)>,
}

/// The engine lets a provider call back into the instance that is calling it.
fn call_log_again(c: &mut StoreContextMut<'_, Fake>, writing: bool) -> wasmtime::Result<()> {
    match &mut c.data_mut().log_again {
        Some((w, 0, _)) if *w == writing => {}
        Some((w, n, _)) if *w == writing => {
            *n -= 1;
            return Ok(());
        }
        _ => return Ok(()),
    }
    let Some((_, _, log)) = c.data_mut().log_again.take() else {
        return Ok(());
    };
    let (taken,) = log
        .write
        .call(&mut *c, (4, u32::from_le_bytes(*b"WXYZ"), 0, 0, 0))?;
    for _ in 0..2 {
        log.line.call(&mut *c, (vec![b'Q'; 300],))?;
    }
    let (wait,) = log.pump.call(&mut *c, ())?;
    let (lost,) = log.lost.call(&mut *c, ())?;
    c.data_mut().log_answers.push((taken, wait, lost));
    Ok(())
}

/// A free-running counter of `bits` bits, and the last instant made from it.
#[derive(Clone, Copy)]
struct Counter {
    bits: u32,
    last: u64,
    /// false = hand out the bare counter, the fault this replaces.
    count_overflows: bool,
}

impl Fake {
    fn read_clock(&mut self) -> u64 {
        let t = self.clock;
        self.clock += self.step;
        let v = match &mut self.counter {
            None => t,
            Some(c) => {
                let raw = (t & ((1u64 << c.bits) - 1)) as u32;
                if c.count_overflows {
                    c.last = gust_os_time_math::widen(c.last, raw, c.bits);
                    c.last
                } else {
                    u64::from(raw)
                }
            }
        };
        self.clock_reads.push(v);
        v
    }
    fn read32(&mut self, addr: u32) -> u32 {
        let mut v = 0;
        if addr == UART_SR {
            // Every other status bit is set while TXE is not, so only TXE says "free".
            v = 0x37F;
            if self.port_busy > 0 {
                self.port_busy -= 1;
            } else if self.port_takes > 0 {
                v = 1 << 7;
            }
        }
        self.reads.push((addr, v));
        v
    }
    fn write32(&mut self, addr: u32, val: u32) {
        if addr == UART_DR {
            self.overruns += u32::from(self.port_takes == 0);
            self.port_takes = self.port_takes.saturating_sub(1);
        }
        self.writes.push((addr, val));
    }
    /// The trusted dispatch seam's contract: poll task `id` once, 1 = completed.
    fn poll_task(&mut self, id: u32) -> u32 {
        self.polls.push(id);
        let n = self.polls.iter().filter(|&&x| x == id).count() as u32;
        match self.done_after.get(&id) {
            Some(&k) if n >= k => 1,
            _ => 0,
        }
    }
    /// The bytes sent to the serial port since a mark.
    fn text_since(&self, mark: usize) -> Vec<u8> {
        let dr = self.writes[mark..].iter().filter(|(a, _)| *a == UART_DR);
        dr.map(|&(_, v)| v as u8).collect()
    }
    /// Reads performed since a mark — used to assert HOW MANY clock reads a single
    /// seam call performed, and with what answers.
    fn reads_since(&self, mark: usize) -> &[u64] {
        &self.clock_reads[mark..]
    }
}

// ─────────────────────────────── check bookkeeping ──────────────────────────────

/// Two buckets on purpose. `claim` failures refute REQ-OS-COMPOSITE-EXEC-001;
/// `contract` failures are deviations from the WIT's documented return contract that
/// do not bear on the one-scheduler/one-clock property. Conflating them would let a
/// docs-level bug masquerade as a refutation, or vice versa.
#[derive(Default)]
struct Report {
    claim_pass: u32,
    claim_fail: Vec<String>,
    contract_pass: u32,
    contract_fail: Vec<String>,
}

impl Report {
    fn claim(&mut self, id: &str, ok: bool, observed: String) {
        println!(
            "  [{}] {:<34} {}",
            if ok { "PASS" } else { "FAIL" },
            id,
            observed
        );
        if ok {
            self.claim_pass += 1;
        } else {
            self.claim_fail.push(format!("{id}: {observed}"));
        }
    }
    fn contract(&mut self, id: &str, ok: bool, observed: String) {
        println!(
            "  [{}] {:<34} {}",
            if ok { "pass" } else { "DEVIATION" },
            id,
            observed
        );
        if ok {
            self.contract_pass += 1;
        } else {
            self.contract_fail.push(format!("{id}: {observed}"));
        }
    }
    /// An observation with no pass/fail verdict — printed so the run is auditable.
    fn note(&self, text: String) {
        println!("  [note] {text}");
    }
}

// ────────────────────────────── the composite's exports ─────────────────────────

/// Every export of the composite, typed. Fields are `f_`-prefixed so the call
/// wrappers below can carry the interface's own names.
struct Os {
    f_now: TypedFunc<(), (u64,)>,
    f_resolution: TypedFunc<(), (u64,)>,
    f_deadline: TypedFunc<(u64, u64), (u64,)>,
    f_elapsed: TypedFunc<(u64, u64), (bool,)>,
    f_log_line: TypedFunc<(Vec<u8>,), ()>,
    f_log_write: TypedFunc<(u32, u32, u32, u32, u32), (u32,)>,
    f_log_pump: TypedFunc<(), (u32,)>,
    f_log_lost: TypedFunc<(), (u32,)>,
    f_spawn_start: TypedFunc<(u32,), (u32,)>,
    f_spawn_poll: TypedFunc<(u32,), (u32,)>,
    f_exec_admit: TypedFunc<(u32, u32, u32), (u32,)>,
    f_exec_poll_round: TypedFunc<(u32, u32), ()>,
    f_exec_state: TypedFunc<(u32,), (u32,)>,
    f_timer_sleep: TypedFunc<(u32, u32), (u32,)>,
    f_timer_slept: TypedFunc<(u32,), (u32,)>,
}

/// Look a function up by (interface, name) exactly as the composite exports it. A
/// missing name is a hard error, not a skipped check.
fn typed_fn<P, R>(
    store: &mut Store<Fake>,
    inst: &Instance,
    iface: &str,
    name: &str,
) -> Result<TypedFunc<P, R>>
where
    P: ComponentNamedList + Lower,
    R: ComponentNamedList + Lift,
{
    let i = inst
        .get_export_index(&mut *store, None, iface)
        .with_context(|| format!("composite exports no instance `{iface}`"))?;
    let f = inst
        .get_export_index(&mut *store, Some(&i), name)
        .with_context(|| format!("`{iface}` exports no func `{name}`"))?;
    // wasmtime has its own Error type (not a std::error::Error), so its results are
    // re-wrapped by hand rather than through anyhow's Context extension trait.
    inst.get_typed_func::<P, R>(&mut *store, &f)
        .map_err(|e| anyhow::anyhow!("`{iface}#{name}` has an unexpected signature: {e:?}"))
}

impl Os {
    fn link(store: &mut Store<Fake>, inst: &Instance) -> Result<Os> {
        const TIME: &str = "gust:os/time@0.1.0";
        const LOG: &str = "gust:os/log@0.1.0";
        const WORDS: &str = "gust:os/log-words@0.1.0";
        const SPAWN: &str = "gust:os/spawn@0.1.0";
        const EXEC: &str = "gust:os/exec@0.1.0";
        const TIMER: &str = "gust:os/timer@0.1.0";
        Ok(Os {
            f_now: typed_fn(store, inst, TIME, "now")?,
            f_resolution: typed_fn(store, inst, TIME, "resolution")?,
            f_deadline: typed_fn(store, inst, TIME, "deadline")?,
            f_elapsed: typed_fn(store, inst, TIME, "elapsed")?,
            f_log_line: typed_fn(store, inst, LOG, "line")?,
            f_log_write: typed_fn(store, inst, WORDS, "write")?,
            f_log_pump: typed_fn(store, inst, WORDS, "pump")?,
            f_log_lost: typed_fn(store, inst, WORDS, "lost")?,
            f_spawn_start: typed_fn(store, inst, SPAWN, "start")?,
            f_spawn_poll: typed_fn(store, inst, SPAWN, "poll")?,
            f_exec_admit: typed_fn(store, inst, EXEC, "admit")?,
            f_exec_poll_round: typed_fn(store, inst, EXEC, "poll-round")?,
            f_exec_state: typed_fn(store, inst, EXEC, "state")?,
            f_timer_sleep: typed_fn(store, inst, TIMER, "sleep")?,
            f_timer_slept: typed_fn(store, inst, TIMER, "slept")?,
        })
    }

    fn now(&self, s: &mut Store<Fake>) -> Result<u64> {
        let (v,) = self.f_now.call(&mut *s, ())?;
        Ok(v)
    }
    fn resolution(&self, s: &mut Store<Fake>) -> Result<u64> {
        let (v,) = self.f_resolution.call(&mut *s, ())?;
        Ok(v)
    }
    fn deadline(&self, s: &mut Store<Fake>, now: u64, ticks: u64) -> Result<u64> {
        let (v,) = self.f_deadline.call(&mut *s, (now, ticks))?;
        Ok(v)
    }
    fn elapsed(&self, s: &mut Store<Fake>, now: u64, deadline: u64) -> Result<bool> {
        let (v,) = self.f_elapsed.call(&mut *s, (now, deadline))?;
        Ok(v)
    }
    fn log_line(&self, s: &mut Store<Fake>, msg: &[u8]) -> Result<()> {
        self.f_log_line.call(&mut *s, (msg.to_vec(),))?;
        Ok(())
    }
    /// `log-words.write` of up to 16 bytes, claiming `len` of them.
    fn log_write(&self, s: &mut Store<Fake>, len: u32, text: &[u8]) -> Result<u32> {
        let mut b = [0u8; 16];
        b[..text.len()].copy_from_slice(text);
        let w = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let (v,) = self
            .f_log_write
            .call(&mut *s, (len, w(0), w(4), w(8), w(12)))?;
        Ok(v)
    }
    fn log_pump(&self, s: &mut Store<Fake>) -> Result<u32> {
        let (v,) = self.f_log_pump.call(&mut *s, ())?;
        Ok(v)
    }
    fn log_lost(&self, s: &mut Store<Fake>) -> Result<u32> {
        let (v,) = self.f_log_lost.call(&mut *s, ())?;
        Ok(v)
    }
    fn spawn_start(&self, s: &mut Store<Fake>, entry: u32) -> Result<u32> {
        let (v,) = self.f_spawn_start.call(&mut *s, (entry,))?;
        Ok(v)
    }
    fn spawn_poll(&self, s: &mut Store<Fake>, h: u32) -> Result<u32> {
        let (v,) = self.f_spawn_poll.call(&mut *s, (h,))?;
        Ok(v)
    }
    fn exec_admit(&self, s: &mut Store<Fake>, prio: u32, deadline: u64) -> Result<u32> {
        let (v,) = self
            .f_exec_admit
            .call(&mut *s, (prio, deadline as u32, (deadline >> 32) as u32))?;
        Ok(v)
    }
    fn exec_poll_round(&self, s: &mut Store<Fake>, now: u64) -> Result<()> {
        self.f_exec_poll_round
            .call(&mut *s, (now as u32, (now >> 32) as u32))?;
        Ok(())
    }
    fn exec_state(&self, s: &mut Store<Fake>, h: u32) -> Result<u32> {
        let (v,) = self.f_exec_state.call(&mut *s, (h,))?;
        Ok(v)
    }
    fn timer_sleep(&self, s: &mut Store<Fake>, h: u32, ticks: u32) -> Result<u32> {
        let (v,) = self.f_timer_sleep.call(&mut *s, (h, ticks))?;
        Ok(v)
    }
    fn timer_slept(&self, s: &mut Store<Fake>, h: u32) -> Result<u32> {
        let (v,) = self.f_timer_slept.call(&mut *s, (h,))?;
        Ok(v)
    }
}

/// Human-readable `exec.state` / `gust:sched.state` encoding.
fn state_name(v: u32) -> &'static str {
    match v {
        0 => "free",
        1 => "pending",
        2 => "done",
        INVALID => "INVALID",
        _ => "?",
    }
}

/// The exact instant at which `timer.slept(h)` flips 0 -> 1, found by moving the
/// FAKE CLOCK under a pure query (`slept_status` does not mutate the table), so the
/// probe cannot perturb what it measures. Requires p(lo)=0 and p(hi)=1.
fn deadline_boundary(
    os: &Os,
    s: &mut Store<Fake>,
    h: u32,
    lo: u64,
    hi: u64,
) -> Result<Option<u64>> {
    let saved = (s.data().clock, s.data().step);
    s.data_mut().step = 0; // freeze: the sweep must not advance the clock itself
    let probe = |s: &mut Store<Fake>, c: u64| -> Result<u32> {
        s.data_mut().clock = c;
        os.timer_slept(s, h)
    };
    let (a, b) = (probe(s, lo)?, probe(s, hi)?);
    let out = if a != 0 || b != 1 {
        None // not a clean 0->1 step over [lo,hi]; caller reports the raw endpoints
    } else {
        let (mut l, mut r) = (lo, hi);
        while r - l > 1 {
            let m = l + (r - l) / 2;
            if probe(s, m)? == 1 {
                r = m;
            } else {
                l = m;
            }
        }
        Some(r)
    };
    s.data_mut().clock = saved.0;
    s.data_mut().step = saved.1;
    Ok(out)
}

/// Arm `ticks` on task `h` at true time `start`, then let true time pass one tick per
/// round, 100 ticks beyond the deadline, with the clock made from a counter of `bits`
/// bits. Returns the instants at which `h` was polled and the last answers of
/// `timer.slept` and `time.elapsed`.
fn sleep_over(
    os: &Os,
    s: &mut Store<Fake>,
    h: u32,
    bits: u32,
    count_overflows: bool,
    start: u64,
    ticks: u32,
) -> Result<(Vec<u64>, u32, bool)> {
    let f = s.data_mut();
    (f.clock, f.step) = (start, 0);
    f.counter = Some(Counter {
        bits,
        last: 0,
        count_overflows,
    });
    let t0 = os.now(s)?;
    os.exec_poll_round(s, t0)?; // a fresh task is ready at once; that poll doesn't count
    let d = os.deadline(s, t0, u64::from(ticks))?;
    if os.timer_sleep(s, h, ticks)? != 0 {
        anyhow::bail!("timer.sleep({h}, {ticks}) refused");
    }
    let (mut polled, mut slept, mut elapsed) = (Vec::new(), 0, false);
    for t in start..=start + u64::from(ticks) + 100 {
        s.data_mut().clock = t;
        let now = os.now(s)?;
        let mark = s.data().polls.len();
        os.exec_poll_round(s, now)?;
        polled.extend(
            s.data().polls[mark..]
                .iter()
                .filter(|&&x| x == h)
                .map(|_| t),
        );
        (slept, elapsed) = (os.timer_slept(s, h)?, os.elapsed(s, now, d)?);
    }
    Ok((polled, slept, elapsed))
}

// ───────────────────────────────────── main ─────────────────────────────────────

fn main() -> Result<()> {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../gustos-components/fused-gustos.component.wasm"
        )
        .to_string()
    });
    println!("gustos-hostrun — executing the fused gust:os component on wasmtime");
    println!("  composite : {path}");
    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {path}"))?;
    println!("  size      : {} B", bytes.len());
    println!("  engine    : wasmtime {}\n", env!("WASMTIME_VERSION"));

    // ── phase 0: instantiate ────────────────────────────────────────────────────
    // "The composite cannot be instantiated" is itself a result, so this phase
    // reports its error verbatim rather than unwrapping.
    println!("== phase 0: instantiate ==");
    let engine = Engine::new(Config::new().wasm_component_model(true).consume_fuel(true))?;
    // Enough for the whole run; a loop that never ends traps instead of hanging.
    let new_store = |fake| -> Result<Store<Fake>> {
        let mut s = Store::new(&engine, fake);
        s.set_fuel(50_000_000_000)?;
        Ok(s)
    };
    let component = Component::from_binary(&engine, &bytes)
        .map_err(|e| anyhow::anyhow!("Component::from_binary failed: {e:?}"))?;
    let mut store = new_store(Fake {
        port_takes: u32::MAX,
        ..Fake::default()
    })?;
    let mut linker: Linker<Fake> = Linker::new(&engine);

    // gust:hal/mmio — only read32/write32 are in the composite's residual import
    // (its world lists exactly those two), so only those two are supplied. If the
    // composite ever grows a read8/write8 use, instantiation FAILS here rather than
    // silently trapping later, which is the behaviour we want from a gate.
    let mut mmio = linker.instance("gust:hal/mmio@0.1.0")?;
    mmio.func_wrap(
        "read32",
        |mut c: StoreContextMut<'_, Fake>, (addr,): (u32,)| {
            call_log_again(&mut c, false)?;
            if c.data().port_fails {
                return Err(wasmtime::Error::msg("the port reports an error"));
            }
            Ok((c.data_mut().read32(addr),))
        },
    )?;
    mmio.func_wrap(
        "write32",
        |mut c: StoreContextMut<'_, Fake>, (addr, val): (u32, u32)| {
            call_log_again(&mut c, true)?;
            c.data_mut().write32(addr, val);
            Ok(())
        },
    )?;
    let mut td = linker.instance("gust:os/taskdisp@0.1.0")?;
    td.func_wrap(
        "poll-task",
        |mut c: StoreContextMut<'_, Fake>, (id,): (u32,)| Ok((c.data_mut().poll_task(id),)),
    )?;

    // Until 0.10.0 gust:os read a counter register over gust:hal/mmio. A supplier that
    // knows only that, or hands out 32 bits, has to be refused here, not to run with half
    // a clock.
    let mut half = linker.clone();
    half.instance("gust:hal/clock@0.1.0")?
        .func_wrap("read-clock", |mut c: StoreContextMut<'_, Fake>, (): ()| {
            Ok((c.data_mut().read_clock() as u32,))
        })?;
    let old_suppliers = [&linker, &half].map(|l| {
        let mut s = Store::new(&engine, Fake::default());
        s.set_fuel(1_000_000).ok();
        match l.instantiate(&mut s, &component) {
            Ok(_) => "RUNS".to_string(),
            Err(e) => format!("{e:?}"),
        }
    });

    linker
        .instance("gust:hal/clock@0.1.0")?
        .func_wrap("read-clock", |mut c: StoreContextMut<'_, Fake>, (): ()| {
            Ok((c.data_mut().read_clock(),))
        })?;

    let instance = match linker.instantiate(&mut store, &component) {
        Ok(i) => {
            println!("  ok: instantiated (all three residual imports resolved by the host)");
            i
        }
        Err(e) => {
            println!("  COULD NOT INSTANTIATE: {e:?}");
            std::process::exit(2);
        }
    };
    let os = Os::link(&mut store, &instance).context("linking the composite's exports")?;
    println!("  ok: all 15 functions across the 6 exported gust:os interfaces resolved\n");

    let mut r = Report::default();

    // ── phase 1: the composite runs at all ──────────────────────────────────────
    println!("== phase 1: the composite executes, and the host answers its clock ==");
    r.claim(
        "an old supplier is refused",
        old_suppliers.iter().all(|e| e.contains("gust:hal/clock")),
        format!(
            "without a clock: {:.90}; with 32 bits: {:.90}",
            old_suppliers[0].replace('\n', " "),
            old_suppliers[1].replace('\n', " ")
        ),
    );
    store.data_mut().clock = 1000;
    store.data_mut().step = 0;
    let n0 = os.now(&mut store)?;
    r.claim(
        "time.now reads the host clock",
        n0 == 1000,
        format!("time.now() = {n0} (host clock = 1000)"),
    );
    let res = os.resolution(&mut store)?;
    r.claim(
        "one tick is one microsecond",
        res == 1_000_000,
        format!("time.resolution() = {res} Hz"),
    );
    let dl = os.deadline(&mut store, 1000, 500)?;
    let el_before = os.elapsed(&mut store, 1499, dl)?;
    let el_at = os.elapsed(&mut store, 1500, dl)?;
    r.claim(
        "elapsed exactly from the deadline on",
        dl == 1500 && !el_before && el_at,
        format!("deadline(1000,500) = {dl}; elapsed(1499) = {el_before}, elapsed(1500) = {el_at}"),
    );
    let wmark = store.data().writes.len();
    os.log_line(&mut store, b"gustos-hostrun")?;
    let w: Vec<u32> = store.data().writes[wmark..]
        .iter()
        .filter(|(a, _)| *a == UART_DR)
        .map(|(_, v)| *v)
        .collect();
    let want: Vec<u32> = b"gustos-hostrun".iter().map(|&b| b as u32).collect();
    r.claim(
        "log.line moves real bytes",
        w == want,
        format!(
            "{} write32 to UART_DR = {:?}",
            w.len(),
            String::from_utf8_lossy(&w.iter().map(|&v| v as u8).collect::<Vec<_>>())
        ),
    );
    println!();

    // ── phase 2: one handle, three interfaces ───────────────────────────────────
    // The core of REQ-OS-COMPOSITE-EXEC-001: a handle minted by spawn must be
    // ACCEPTED and understood by exec and timer.
    println!("== phase 2: the handle spawn.start returns, seen by exec and timer ==");
    let h = os.spawn_start(&mut store, 0xA5)?;
    r.claim(
        "2a. spawn.start returns a handle",
        h != INVALID,
        format!("spawn.start(0xA5) = {h} (invalid sentinel = 0x{INVALID:08X})"),
    );
    let st = os.exec_state(&mut store, h)?;
    r.claim(
        "2b. exec.state recognises it",
        st != INVALID && st == 1,
        format!("exec.state({h}) = {st} ({})", state_name(st)),
    );
    let sl0 = os.timer_slept(&mut store, h)?;
    r.claim(
        "2c. timer.slept accepts it",
        sl0 != INVALID,
        format!("timer.slept({h}) = {sl0} (0 = pending)"),
    );
    let rc = os.timer_sleep(&mut store, h, 500)?;
    r.claim(
        "2d. timer.sleep accepts the same h",
        rc != INVALID && rc == 0,
        format!("timer.sleep({h}, 500) = {rc} (0 = success)"),
    );
    let st = os.exec_state(&mut store, h)?;
    r.claim(
        "2e. exec still agrees after arming",
        st == 1,
        format!("exec.state({h}) = {st} ({})", state_name(st)),
    );
    println!();

    // ── phase 3: one lifecycle, observed through all three ──────────────────────
    // The dispatch id is the load-bearing observation. A second task table would
    // have handed `poll-task` an index into ITS numbering, not spawn's handle.
    println!("== phase 3: drive the lifecycle; the three interfaces must agree ==");
    store.data_mut().done_after.insert(h, 3); // completes on its 3rd poll
    let p0 = store.data().polls.len();
    os.exec_poll_round(&mut store, 1000)?;
    let d1 = store.data().polls[p0..].to_vec();
    r.claim(
        "3a. dispatched id == spawn's handle",
        d1 == vec![h],
        format!("poll-round(1000) dispatched poll-task{d1:?}, spawn.start returned {h}"),
    );
    let st = os.exec_state(&mut store, h)?;
    r.claim(
        "3b. still pending after 1 poll",
        st == 1,
        format!("exec.state({h}) = {st} ({})", state_name(st)),
    );

    let p1 = store.data().polls.len();
    os.exec_poll_round(&mut store, 1400)?;
    let d2 = store.data().polls[p1..].to_vec();
    store.data_mut().clock = 1400;
    let sl = os.timer_slept(&mut store, h)?;
    r.claim(
        "3c. before the deadline: no dispatch",
        d2.is_empty() && sl == 0,
        format!("poll-round(1400) dispatched {d2:?}; timer.slept({h}) @1400 = {sl}"),
    );

    let p2 = store.data().polls.len();
    os.exec_poll_round(&mut store, 1500)?;
    let d3 = store.data().polls[p2..].to_vec();
    store.data_mut().clock = 1500;
    let sl = os.timer_slept(&mut store, h)?;
    let st = os.exec_state(&mut store, h)?;
    r.claim(
        "3d. at the deadline: timer armed SPAWN's task",
        d3 == vec![h] && sl == 1 && st == 1,
        format!(
            "poll-round(1500) dispatched poll-task{d3:?}; timer.slept({h}) = {sl} (1 = elapsed); exec.state({h}) = {st} ({})",
            state_name(st)
        ),
    );

    // `timer.sleep` is a ONE-SHOT wake: later rounds do not poll the task again until
    // something wakes it. (Until 2026-12 a passed deadline woke it in every round.)
    let p3 = store.data().polls.len();
    for now in 1501..1550 {
        os.exec_poll_round(&mut store, now)?;
    }
    let again = store.data().polls[p3..].to_vec();
    r.claim(
        "3d'. one deadline, one wake",
        again.is_empty(),
        format!("49 rounds after the deadline dispatched {again:?}"),
    );
    store.data_mut().clock = 1550;
    let rc = os.timer_sleep(&mut store, h, 50)?;
    r.claim(
        "3d\". a new deadline is taken",
        rc == 0,
        format!("timer.sleep({h}, 50) = {rc}"),
    );

    let p3 = store.data().polls.len();
    os.exec_poll_round(&mut store, 1600)?;
    store.data_mut().clock = 1600;
    let d4 = store.data().polls[p3..].to_vec();
    let st = os.exec_state(&mut store, h)?;
    let sp = os.spawn_poll(&mut store, h)?;
    let sl = os.timer_slept(&mut store, h)?;
    r.claim(
        "3e. completion agreed by all three",
        d4 == vec![h] && st == 2 && sp == 1 && sl == 1,
        format!(
            "3rd poll{d4:?} returned done -> exec.state({h}) = {st} ({}), spawn.poll({h}) = {sp} (1 = done), timer.slept({h}) = {sl}",
            state_name(st)
        ),
    );
    r.note(format!(
        "full dispatch trace for handle {h}: {:?}",
        store.data().polls
    ));
    println!();

    // ── phase 4: one clock ──────────────────────────────────────────────────────
    // Vacuous version of this check: "time.now() moved, so the clock is shared".
    // That passes even with two independent clocks reading the same register. What
    // actually distinguishes them: make every read return a DIFFERENT value
    // (step != 0), then show (a) the arming call performed exactly ONE clock read,
    // and (b) the deadline it installed equals THAT read's answer + ticks — not the
    // next read's answer, and not any value the host never handed out.
    println!("== phase 4: one clock (the timer's deadline derives from time's read) ==");
    let h2 = os.spawn_start(&mut store, 0xB0)?;
    r.claim(
        "4a. second handle from the same space",
        h2 != INVALID && h2 == h + 1,
        format!("spawn.start(0xB0) = {h2} (previous handle was {h})"),
    );

    store.data_mut().clock = 4000;
    store.data_mut().step = 7; // every read now answers a distinct value
    let rmark = store.data().clock_reads.len();
    let rc = os.timer_sleep(&mut store, h2, 500)?;
    let reads: Vec<u64> = store.data().reads_since(rmark).to_vec();
    let one_read = reads.len() == 1;
    r.claim(
        "4b. arming does exactly one clock read",
        one_read && rc == 0,
        format!("timer.sleep({h2},500) = {rc}; clock reads during the call = {reads:?}"),
    );
    let served = reads.first().copied().unwrap_or(0);
    let b1 = deadline_boundary(&os, &mut store, h2, 4000, 5200)?;
    r.claim(
        "4c. deadline == THAT read + ticks",
        b1 == Some(served + 500),
        format!(
            "timer.slept flips 0->1 at clock {:?}; the host served {served} to the one read, ticks = 500 -> expected {}; next read would have served {}",
            b1,
            served + 500,
            served + 7
        ),
    );

    // The jump. A clock the composite does not share cannot follow this.
    let jump_to = 900_000u64;
    store.data_mut().clock = jump_to;
    store.data_mut().step = 0;
    let n = os.now(&mut store)?;
    store.data_mut().clock = jump_to;
    let sl = os.timer_slept(&mut store, h2)?;
    r.claim(
        "4d. both views observe the same jump",
        n == jump_to && sl == 1,
        format!(
            "after jumping the register {} -> {jump_to}: time.now() = {n}; timer.slept({h2}) = {sl} (1 = the pre-jump deadline is now past)",
            served + 7
        ),
    );

    store.data_mut().clock = jump_to;
    store.data_mut().step = 7;
    let rmark = store.data().clock_reads.len();
    let rc = os.timer_sleep(&mut store, h2, 1000)?;
    let reads: Vec<u64> = store.data().reads_since(rmark).to_vec();
    let served2 = reads.first().copied().unwrap_or(0);
    let b2 = deadline_boundary(&os, &mut store, h2, jump_to, jump_to + 2000)?;
    r.claim(
        "4e. re-arming tracks the jumped clock",
        rc == 0 && reads.len() == 1 && b2 == Some(served2 + 1000),
        format!(
            "re-armed at the jumped instant: one read served {served2}, ticks = 1000 -> timer.slept flips at {:?} (expected {})",
            b2,
            served2 + 1000
        ),
    );
    r.claim(
        "4f. no register is read as a clock",
        store.data().reads.iter().all(|&(a, _)| a == UART_SR),
        format!(
            "{} clock reads and {} read32 in the whole run, all of the serial port's status",
            store.data().clock_reads.len(),
            store.data().reads.len()
        ),
    );
    r.note(
        "NOT covered by phase 4: exec.poll-round's `now` is a CALLER argument — the composite \
         has no internal clock driving expiry, so the app is that time source by design."
            .to_string(),
    );
    println!();

    // ── phase 5: one TABLE, not merely one route ────────────────────────────────
    // Two 8-slot tables would let spawn and exec admit 8 tasks EACH. One table is
    // exhausted jointly. This is the check a per-provider private table fails
    // loudest, and it is independent of the handle-agreement checks above.
    println!("== phase 5: spawn and exec exhaust ONE {MAX_TASKS}-slot table ==");
    store.data_mut().step = 0;
    let mut handles = vec![h, h2];
    let mut alloc_log = format!("spawn={h}, spawn={h2}");
    let mut full_from: Option<&str> = None;
    for i in 0..(MAX_TASKS + 2) {
        let (via, hn) = if i % 2 == 0 {
            ("exec.admit", os.exec_admit(&mut store, 2, u64::MAX)?)
        } else {
            ("spawn.start", os.spawn_start(&mut store, 0xC0 + i)?)
        };
        alloc_log.push_str(&format!(", {}={}", via.split('.').next().unwrap(), hn));
        if hn == INVALID {
            if full_from.is_none() {
                full_from = Some(via);
            }
        } else {
            handles.push(hn);
        }
    }
    let distinct: std::collections::BTreeSet<u32> = handles.iter().copied().collect();
    r.claim(
        "5a. handles are one shared, distinct space",
        distinct.len() == handles.len() && handles.len() == MAX_TASKS as usize,
        format!(
            "{} handles admitted across BOTH interfaces, {} distinct: {alloc_log}",
            handles.len(),
            distinct.len()
        ),
    );
    r.claim(
        "5b. the table is exhausted JOINTLY",
        full_from.is_some() && handles.len() == MAX_TASKS as usize,
        format!(
            "first full-table sentinel came from {:?} after {} total admits (two private tables would allow {} each)",
            full_from,
            handles.len(),
            MAX_TASKS
        ),
    );
    let states: Vec<String> = handles
        .iter()
        .map(|&x| {
            let s = os.exec_state(&mut store, x).unwrap_or(INVALID);
            format!("{x}:{}", state_name(s))
        })
        .collect();
    r.claim(
        "5c. exec knows every handle either minted",
        !states
            .iter()
            .any(|s| s.contains("INVALID") || s.contains("free")),
        format!("exec.state over every handle: {}", states.join(" ")),
    );
    println!();

    // ── phase 6: the clock across an overflow ──────────────────────────────────
    // The hardware counter has 32 or 16 bits. With its overflows counted, a sleep that
    // crosses one ends on time. The control hands out the bare counter, as gust:os did
    // until v0.10.0: the same sleep must NOT end, or this phase could not see the fault.
    println!("== phase 6: a sleep across the overflow of a 32-bit and a 16-bit counter ==");
    for (bits, ticks) in [(32u32, 32u32), (16, 32), (16, 70_000)] {
        for count_overflows in [true, false] {
            let start = (1u64 << bits) - 16;
            let (woke_at, slept, elapsed) =
                sleep_over(&os, &mut store, h2, bits, count_overflows, start, ticks)?;
            let due = start + u64::from(ticks);
            let what = format!(
                "{bits}-bit counter, sleep {ticks} from {start:#x}: polled at {woke_at:x?}, slept = {slept}, elapsed = {elapsed}"
            );
            if count_overflows {
                r.claim(
                    "6a. the sleep ends once, on time",
                    woke_at == [due] && slept == 1 && elapsed,
                    what,
                );
            } else {
                r.claim(
                    "6b. control: the bare counter fails",
                    woke_at.is_empty() && slept == 0 && !elapsed,
                    what,
                );
            }
        }
    }
    store.data_mut().counter = None;
    println!();

    // ── phase 7: WIT return-contract observations ───────────────────────────────
    // Separate bucket: these check the documented return values in wit/os/gust-os.wit,
    // not the one-scheduler/one-clock property. A deviation here is a real defect but
    // does NOT refute REQ-OS-COMPOSITE-EXEC-001, and must not be reported as if it did.
    println!("== phase 7: WIT return-contract observations (separate from the claim) ==");
    for bad in [MAX_TASKS, 0xDEAD_BEEF] {
        let v = os.exec_state(&mut store, bad)?;
        r.contract(
            "exec.state rejects a bad handle",
            v == INVALID,
            format!("exec.state({bad}) = 0x{v:08X}"),
        );
        let v = os.spawn_poll(&mut store, bad)?;
        r.contract(
            "spawn.poll rejects a bad handle",
            v == INVALID,
            format!("spawn.poll({bad}) = 0x{v:08X}"),
        );
        let v = os.timer_slept(&mut store, bad)?;
        r.contract(
            "timer.slept rejects a bad handle",
            v == INVALID,
            format!("timer.slept({bad}) = 0x{v:08X}"),
        );
        // WIT: "Returns 0 on success, or 0xFFFF_FFFF if `handle` is invalid / not
        // Pending or `ticks` is out of range."
        let v = os.timer_sleep(&mut store, bad, 10)?;
        r.contract(
            "timer.sleep rejects a bad handle",
            v == INVALID,
            format!("timer.sleep({bad}, 10) = 0x{v:08X}"),
        );
    }
    let v = os.timer_sleep(&mut store, h, 10)?; // h is Done by now
    r.contract(
        "timer.sleep rejects a non-Pending handle",
        v == INVALID,
        format!(
            "timer.sleep({h}, 10) = 0x{v:08X} with exec.state({h}) = {}",
            state_name(os.exec_state(&mut store, h)?)
        ),
    );
    let v = os.timer_sleep(&mut store, h2, 1 << 31)?;
    r.contract(
        "timer.sleep rejects ticks >= 2^31",
        v == INVALID,
        format!("timer.sleep({h2}, 0x80000000) = 0x{v:08X}"),
    );
    println!();

    // ── phase 8: the log never stops anything ───────────────────────────────────
    println!("== phase 8: a full log stops nothing, and lost text is counted ==");
    let texts = 1600;
    let mark = store.data().writes.len();
    let mut taken = 0;
    while taken < texts && os.log_line(&mut store, &[b'A'; 64]).is_ok() {
        taken += 1;
    }
    let out = store.data().text_since(mark).len();
    let now = os.now(&mut store);
    r.claim(
        "8a. log.line gives its memory back",
        taken == texts && out == texts * 64 && now.is_ok(),
        format!("{taken} of {texts} texts of 64 bytes, {out} bytes out, then time.now() = {now:?}"),
    );

    let text: Vec<u8> = (0..1000u32).map(|i| b'a' + (i % 26) as u8).collect();
    let mark = store.data().writes.len();
    store.data_mut().port_takes = 0;
    os.log_line(&mut store, &text)?;
    let more = os.log_write(&mut store, 16, b"0123456789abcdef")?;
    let lost = os.log_lost(&mut store)?;
    let (now, state) = (os.now(&mut store), os.exec_state(&mut store, h2));
    r.claim(
        "8b. a busy port: counted, not waited for",
        more == 0
            && lost as usize == text.len() - LOG_RING + 16
            && store.data().text_since(mark).is_empty()
            && now.is_ok()
            && state.is_ok(),
        format!("1000 + 16 bytes offered, lost = {lost}; then time.now() = {now:?}, exec.state = {state:?}"),
    );
    store.data_mut().port_takes = 100;
    let left = os.log_pump(&mut store)?;
    store.data_mut().port_takes = 50;
    let taken = os.log_write(&mut store, 3, b"xyz")?;
    store.data_mut().port_takes = u32::MAX;
    let empty = os.log_pump(&mut store)?;
    let want: Vec<u8> = [&text[..LOG_RING], b"xyz"].concat();
    r.claim(
        "8c. the ring keeps the order",
        left as usize == LOG_RING - 100
            && taken == 3
            && empty == 0
            && store.data().text_since(mark) == want,
        format!("after 100 bytes {left} wait, 3 more taken = {taken}, at the end {empty} wait"),
    );

    let mark = store.data().writes.len();
    let mut lens_ok = true;
    for len in 0..=16u32 {
        lens_ok &= os.log_write(&mut store, len, b"0123456789abcdef")? == len;
    }
    let want: Vec<u8> = (0..=16)
        .flat_map(|n| b"0123456789abcdef"[..n].to_vec())
        .collect();
    let same = store.data().text_since(mark) == want;
    r.claim(
        "8d. log-words.write: 0 to 16 bytes",
        lens_ok && same && os.log_lost(&mut store)? == lost,
        format!("every length taken whole = {lens_ok}, right bytes in order = {same}"),
    );
    let refused = [17, 1 << 31, u32::MAX].map(|len| {
        let taken = os.log_write(&mut store, len, b"0123456789abcdef").ok();
        (taken, os.log_lost(&mut store).ok())
    });
    let want = [16, 32, 48].map(|l| (Some(0), Some(lost + l)));
    r.claim(
        "8e. too long: refused and counted",
        refused == want && store.data().text_since(mark).len() == 136,
        format!("(taken, lost) for 17, 2^31 and 2^32-1 bytes = {refused:?}, 16 more each time"),
    );
    let mark = store.data().writes.len();
    os.log_line(&mut store, &text)?;
    r.claim(
        "8f. a free port gets a long text whole",
        store.data().text_since(mark) == text,
        format!(
            "{} of {} bytes",
            store.data().text_since(mark).len(),
            text.len()
        ),
    );
    // The ring is full, and the port gets free only while the next text is being taken.
    let mark = store.data().writes.len();
    store.data_mut().port_takes = 0;
    os.log_line(&mut store, &text[..LOG_RING])?;
    store.data_mut().port_takes = u32::MAX;
    store.data_mut().port_busy = 2;
    let before = os.log_lost(&mut store)?;
    let taken = os.log_write(&mut store, 6, b"abcdef")?;
    let lost = os.log_lost(&mut store)? - before;
    os.log_pump(&mut store)?;
    let want = [&text[..LOG_RING], &b"abcdef"[..taken.min(6) as usize]].concat();
    r.claim(
        "8g. a text is cut at its end, not in it",
        taken < 6 && taken + lost == 6 && store.data().text_since(mark) == want,
        format!("6 bytes offered, {taken} taken, {lost} lost, and what came out fits that"),
    );
    let mark = store.data().writes.len();
    let before = os.log_lost(&mut store)?;
    let again = LogAgain {
        write: os.f_log_write.clone(),
        line: os.f_log_line.clone(),
        pump: os.f_log_pump.clone(),
        lost: os.f_log_lost.clone(),
    };
    let mut taken = Vec::new();
    for writing in [false, true] {
        store.data_mut().log_again = Some((writing, 0, again.clone()));
        taken.push(os.log_write(&mut store, 4, b"abcd")?);
    }
    taken.push(os.log_write(&mut store, 4, b"1234")?);
    let answers = store.data().log_answers.clone();
    r.claim(
        "8i. a second call while the log works is refused",
        taken == [4; 3]
            && answers == [(0, 0, before + 604), (0, 0, before + 1208)]
            && os.log_lost(&mut store)? == before + 1208
            && store.data().text_since(mark) == b"abcdabcd1234",
        format!("(taken, waiting, lost) from inside read32 and write32 = {answers:?}, {before} lost before"),
    );
    // A refused text gets its memory before the log can refuse it, and gives it back while the
    // first text is still being read. Two of them at every single read and write; the first
    // text is longer than the ring, so its end is still in that memory.
    let first = &text[..300];
    let (mut tried, mut whole) = (0, 0);
    for writing in [false, true] {
        for at in 0.. {
            let (mark, before) = (store.data().writes.len(), os.log_lost(&mut store)?);
            store.data_mut().log_again = Some((writing, at, again.clone()));
            os.log_line(&mut store, first)?;
            if store.data_mut().log_again.take().is_some() {
                break;
            }
            tried += 1;
            whole += u32::from(
                store.data().text_since(mark) == first && os.log_lost(&mut store)? == before + 604,
            );
        }
    }
    r.claim(
        "8j. a refused text leaves the first one whole",
        tried >= 600 && whole == tried,
        format!("{tried} second calls, one at every read and write of 300 bytes, {whole} first texts whole"),
    );
    // The first text loses bytes itself, and then what waits goes out with a pump: a second
    // call into each of them.
    let (mark, before) = (store.data().writes.len(), os.log_lost(&mut store)?);
    store.data_mut().port_takes = 20;
    store.data_mut().log_again = Some((false, 0, again.clone()));
    os.log_line(&mut store, first)?;
    let lost = os.log_lost(&mut store)? - before;
    store.data_mut().port_takes = u32::MAX;
    store.data_mut().log_again = Some((true, 0, again.clone()));
    let left = os.log_pump(&mut store)?;
    let lost_in_pump = os.log_lost(&mut store)? - before - lost;
    let out = store.data().text_since(mark);
    r.claim(
        "8k. both losses count, and a pump is not disturbed",
        lost as usize == 604 + first.len() - LOG_RING - 20
            && left == 0
            && lost_in_pump == 604
            && out == first[..LOG_RING + 20],
        format!(
            "lost {lost}, then {lost_in_pump} inside pump; {} bytes out, {left} wait",
            out.len()
        ),
    );
    r.claim(
        "8h. no byte into a busy port",
        store.data().overruns == 0,
        format!("{} in the whole run", store.data().overruns),
    );

    // The limit `log.line` keeps, on an instance of its own because it does not survive.
    let mut other = new_store(Fake::default())?;
    let instance = linker
        .instantiate(&mut other, &component)
        .map_err(|e| anyhow::anyhow!("second instance: {e:?}"))?;
    let os2 = Os::link(&mut other, &instance)?;
    let fits = os2.log_line(&mut other, &[b'A'; 1024]).is_ok();
    let traps = os2.log_line(&mut other, &[b'A'; 1025]).is_err();
    let dead = os2.now(&mut other).is_err();
    r.contract(
        "log.line: 1,024 bytes, not more",
        fits && traps && dead,
        format!("1024 bytes taken = {fits}; 1025 bytes trap = {traps} and stop the clock = {dead}"),
    );
    // On this engine an error of the port ends the whole instance, so no mark can stay behind.
    let mut other = new_store(Fake {
        port_fails: true,
        ..Fake::default()
    })?;
    let instance = linker
        .instantiate(&mut other, &component)
        .map_err(|e| anyhow::anyhow!("instance for the port's error: {e:?}"))?;
    let os2 = Os::link(&mut other, &instance)?;
    let failed = os2.log_write(&mut other, 4, b"abcd").is_err();
    other.data_mut().port_fails = false;
    let over = os2.log_write(&mut other, 4, b"abcd").is_err() && os2.now(&mut other).is_err();
    r.contract(
        "an error of the port ends the instance",
        failed && over,
        format!("the log call fails = {failed}; every later call too = {over}"),
    );
    println!();

    // ── phase 9: one program per gust:os ─────────────────────────────────────────
    println!("== phase 9: task numbers are not protected, and eight is the total ==");
    let mut fresh = new_store(Fake::default())?;
    let instance = linker
        .instantiate(&mut fresh, &component)
        .map_err(|e| anyhow::anyhow!("third instance: {e:?}"))?;
    let os3 = Os::link(&mut fresh, &instance)?;
    let mine = os3.spawn_start(&mut fresh, 0xA)?;
    let other = os3.spawn_start(&mut fresh, 0xB)?;
    os3.exec_poll_round(&mut fresh, 0)?; // both were ready from the start
    os3.timer_sleep(&mut fresh, mine, 100)?;
    os3.timer_sleep(&mut fresh, other, 100)?;
    // Nothing says who is calling: this could be the program that started `other`.
    let moved = os3.timer_sleep(&mut fresh, mine, 10_000)?;
    fresh.data_mut().clock = 100;
    let mark = fresh.data().polls.len();
    os3.exec_poll_round(&mut fresh, 100)?;
    let ran = fresh.data().polls[mark..].to_vec();
    r.contract(
        "a number reaches its task, whoever asks",
        moved == 0 && ran == vec![other],
        format!("both slept until 100, then sleep({mine}) from anywhere: at 100 ran {ran:?}"),
    );

    let mut all = vec![mine, other];
    for _ in 2..MAX_TASKS {
        all.push(os3.exec_admit(&mut fresh, 1, 0)?);
    }
    for &t in &all {
        fresh.data_mut().done_after.insert(t, 1);
        os3.timer_sleep(&mut fresh, t, 1)?;
    }
    fresh.data_mut().clock = 200;
    os3.exec_poll_round(&mut fresh, 200)?;
    let mut done = 0;
    for &t in &all {
        done += u32::from(os3.exec_state(&mut fresh, t)? == 2);
    }
    let again = [
        os3.spawn_start(&mut fresh, 0xC)?,
        os3.exec_admit(&mut fresh, 1, 0)?,
    ];
    r.contract(
        "a finished task's number is not reused",
        done == MAX_TASKS && again == [INVALID; 2],
        format!("{done} of {MAX_TASKS} done, then spawn.start and exec.admit = {again:X?}"),
    );

    // A deadline given to exec.admit itself, with both of its halves in use.
    let mut fresh = new_store(Fake::default())?;
    let instance = linker
        .instantiate(&mut fresh, &component)
        .map_err(|e| anyhow::anyhow!("fourth instance: {e:?}"))?;
    let os4 = Os::link(&mut fresh, &instance)?;
    let due = (1u64 << 32) + 7;
    let t = os4.exec_admit(&mut fresh, 1, due)?;
    let mut ran = Vec::new();
    for now in [0, 7, due - 1, due] {
        let mark = fresh.data().polls.len();
        os4.exec_poll_round(&mut fresh, now)?;
        if fresh.data().polls.len() > mark {
            ran.push(now);
        }
    }
    r.contract(
        "exec.admit keeps the deadline it is given",
        ran == vec![due],
        format!(
            "admit(1, {due:#x}) = {t}; rounds at 0, 7, {:#x}, {due:#x} ran it at {ran:x?}",
            due - 1
        ),
    );
    println!();

    // ── verdict ─────────────────────────────────────────────────────────────────
    println!("== verdict ==");
    println!(
        "  REQ-OS-COMPOSITE-EXEC-001 checks : {} passed, {} FAILED",
        r.claim_pass,
        r.claim_fail.len()
    );
    for f in &r.claim_fail {
        println!("    FAILED: {f}");
    }
    println!(
        "  WIT return-contract checks       : {} passed, {} deviating",
        r.contract_pass,
        r.contract_fail.len()
    );
    for f in &r.contract_fail {
        println!("    DEVIATION: {f}");
    }
    if !r.claim_fail.is_empty() {
        println!("\nRESULT: the executed composite REFUTES a shipped claim (see FAILED above).");
        std::process::exit(1);
    }
    if !r.contract_fail.is_empty() {
        println!(
            "\nRESULT: one-scheduler and one-clock HELD under execution; \
             {} WIT return-contract deviation(s) observed (not a refutation of \
             REQ-OS-COMPOSITE-EXEC-001).",
            r.contract_fail.len()
        );
        std::process::exit(3);
    }
    println!("\nRESULT: one-scheduler and one-clock HELD under execution; no deviations.");
    Ok(())
}
