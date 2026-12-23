# Gale

**Gale is a Rust reimplementation of the Zephyr RTOS kernel primitives, with
machine-checked proofs on its source** — semaphores, mutexes, queues, scheduler,
and more — aimed at ASIL-D safety-critical embedded. The same primitives also compile to WebAssembly and
*dissolve* to bare-metal native code (no runtime ships): that's **gust**, gale's
smallest mini-OS, which runs on a tiny trusted native shim (just the mmio + irq
capability). Verification runs on three independent engines — Verus (SMT/Z3), Rocq,
and Lean. What "verified" does and does not cover is spelled out in the
[claims ledger](docs/safety/verification-honesty.md); the honest bounds are below.

<sub><b>House jargon, once:</b> <i>dissolve</i> = statically compile the wasm away
into native so nothing interprets at runtime · <i>meld → loom → synth</i> = the
dissolve pipeline (fuse components → inline → AOT-compile to the MCU) ·
<i>thin-seam driver</i> = a driver whose whole protocol is verified wasm importing
only a small mmio capability (<code>gust:hal</code>) · <i>TCB</i> = trusted computing
base, the native code you must trust.</sub>

> **Known faults in gust's partition switch and memory protection** in v0.4.0 to v0.10.0 and
> on `main`; (3) since v0.7.0:
> (1) If your region-swap function reports that the memory protection couldn't be set, the switch
> ignores this and starts the next partition anyway, usually with the previous one's memory rights.
> In that case, don't return from your function: bring your outputs to a safe state and stop there.
> (2) Memory that a partition may write can also be executed as code (see `src/mpu_switch.rs`). You
> can mark it as never executable in your own `mpu_write` function.
> (3) If you link `iso-core-fused-cm3.o`, register r11 must be 0 in every call into it. Otherwise the
> memory protection table may not be set up. There is no fixed release yet.
>
> gust:os (gale-nano 0.6.0 to 0.10.0, and the sources since v0.4.0): after 1,024 bytes of log text
> in total, or one longer text, the whole component stops, including its clock and tasks. There is
> no fixed version yet; until there is, don't use its log function in a program that has to keep
> running.

**Build & test**
[![Rust CI](https://github.com/pulseengine/gale/actions/workflows/bazel-tests.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/bazel-tests.yml)
[![Zephyr Tests](https://github.com/pulseengine/gale/actions/workflows/zephyr-tests.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/zephyr-tests.yml)
[![Renode Tests](https://github.com/pulseengine/gale/actions/workflows/renode-tests.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/renode-tests.yml)
[![codecov](https://codecov.io/gh/pulseengine/gale/graph/badge.svg)](https://codecov.io/gh/pulseengine/gale)

**Verification & dynamic analysis**
[![Formal Verification](https://github.com/pulseengine/gale/actions/workflows/formal-verification.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/formal-verification.yml)
[![Sanitizers](https://github.com/pulseengine/gale/actions/workflows/sanitizers.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/sanitizers.yml)
[![Fuzz Smoke](https://github.com/pulseengine/gale/actions/workflows/fuzz-smoke.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/fuzz-smoke.yml)
[![Nightly](https://github.com/pulseengine/gale/actions/workflows/nightly.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/nightly.yml)

Rust replacement for Zephyr RTOS kernel primitives, ASIL-D targeted (not certified). Proofs are on the source: Verus (SMT/Z3) contracts on 56 modules, 10 fully proven Rocq files over abstract models, Lean for scheduling theory and abstract models. A green formal-verification run certifies the checked subset, not total proof; the limits are below.

> **Honest reading of "formally verified"** (full claims ledger:
> [docs/safety/verification-honesty.md](docs/safety/verification-honesty.md)):
> the proofs are on the Rust/wasm **source** — Verus SMT on 56 modules (subject to
> 135 named `external_body` trust units; 5 modules -- ipc, net_buf, pm, mmu,
> usage -- are wholly `external_body`, so nothing in them is checked), 10 Rocq abstract-model invariant proofs
> (incl. the gust executor's no-lost-wakeups), partial proofs for the abstract
> scheduler model, and Lean scheduling theory. Two limits stated up front: **(1)** Rocq/Lean reason about
> abstract models, not the Rust directly; **(2)** the *shipped* artifact for the
> wasm-dissolve line is native code from `meld→loom→synth` and is **differentially
> tested against a reference wasm semantics, not proven equivalent** — there is no
> translation-validation yet, so "end-to-end verified pipeline" is not claimed. The
> engineering below is real; these bounds are what make each claim defensible.

Part of the [PulseEngine](https://github.com/pulseengine) WebAssembly Component Model engine.

## Modules

56 Rust modules in the Verus target (`VERUS_SRCS` in `BUILD.bazel`); the tables list the ones that port a Zephyr kernel primitive, and the rest are named after them. Verus checks their bodies against their contracts¹, except the `external_body` functions, which it trusts; 5 modules (ipc, net_buf, pm, mmu, usage) are wholly `external_body`, so nothing in them is verified (gale#509):

¹ "Verified" here = the bodies Verus checked against requires/ensures
contracts. The Verus job (`bazel test //:verus_test`) prints how many it
verified; this README does not restate that count, because no gate compares
it with the log. That count includes 72 vacuous proof fns (`ensures true` or
none, empty body) listed by `cargo xtask check vacuous-lemmas`, which check nothing.
Trusted-base inventory (135 `#[verifier::external_body]`
shims + 2 `assume_specification` calls): see
[docs/safety/verification-honesty.md](docs/safety/verification-honesty.md).
Every verification count in this README (modules, trust units, proof files,
harnesses) is measured from the tree by `cargo xtask check verification-figures`,
which fails when one differs.

**Synchronization**

| Module | Zephyr Source | Properties | Status |
|--------|---------------|------------|--------|
| sem | kernel/sem.c | P01-P10 | Verified + Zephyr tested |
| mutex | kernel/mutex.c | M01-M11 | Verified + Zephyr tested |
| condvar | kernel/condvar.c | C01-C08 | Verified + Zephyr tested |
| spinlock | kernel/spinlock | SL01-SL05 | Verified |
| futex | kernel/futex.c | FX01-FX06 | Verified |
| atomic | kernel/atomic.c | AT01-AT06 | Verified |

**IPC**

| Module | Zephyr Source | Properties | Status |
|--------|---------------|------------|--------|
| msgq | kernel/msg_q.c | MQ01-MQ13 | Verified + Zephyr tested |
| stack (k_stack) | kernel/stack.c | SK01-SK09 | Verified + Zephyr tested |
| pipe | kernel/pipe.c | PP01-PP10 | Verified + Zephyr tested |
| mbox | kernel/mailbox.c | MB01-MB06 | Verified |
| fifo | kernel/fifo | FI01-FI06 | Verified |
| lifo | kernel/lifo | LI01-LI06 | Verified |
| queue | kernel/queue.c | QU01-QU06 | Verified |
| ring_buf | sys/ring_buffer | RB01-RB08 | Verified |
| poll | kernel/poll.c | PL01-PL08 | Partial: 2 array helpers are `external_body` |

**Timing**

| Module | Zephyr Source | Properties | Status |
|--------|---------------|------------|--------|
| timer | kernel/timer.c | TM01-TM08 | Verified |
| event | kernel/events.c | EV01-EV08 | Verified |
| timeout | kernel/timeout.c | TO01-TO08 | Verified |
| timeslice | kernel/timeslice | TS01-TS06 | Verified |
| work | kernel/work.c | WK01-WK06 | Verified |

**Memory**

| Module | Zephyr Source | Properties | Status |
|--------|---------------|------------|--------|
| mem_slab | kernel/mem_slab.c | MS01-MS08 | Verified |
| heap | lib/os/heap | HP01-HP08 | Verified |
| kheap | kernel/kheap | KH01-KH06 | Verified |
| mempool | kernel/mempool | MP01-MP06 | Verified |
| mem_domain | kernel/mem_domain.c | MD01-MD06 | Verified |
| stack_config | arch/stack | SKS01-SKS05 | Verified |

**Scheduling**

| Module | Zephyr Source | Properties | Status |
|--------|---------------|------------|--------|
| sched | kernel/sched.c | SC01-SC16 | Partial: 4 functions are `external_body` (`RunQueue::add`, `RunQueue::remove_best`, `runq_shift_left`, `runq_shift_and_insert`), `remove_best` does not ensure the invariant, Rocq proves SC1–SC3 on the abstract ready queue; Lean scheduling theory is separate |
| thread | kernel/thread.c | TH01-TH06 | Verified |
| thread_lifecycle | kernel/thread.c | TL01-TL06 | Verified |
| priority | kernel/priority | - | Verified + Lean proofs |
| wait_queue | kernel/waitq | - | Verified |
| smp_state | kernel/smp | SM01-SM04 | Verified |

**Safety**

| Module | Zephyr Source | Properties | Status |
|--------|---------------|------------|--------|
| error | kernel/errno | - | Verified |
| fatal | kernel/fatal.c | FT01-FT04 | Verified |
| fault_decode | arch/fault | FD/FH01-FH03 | Verified |
| device_init | drivers/init | DI01-DI05 | Verified |
| dynamic | kernel/dynamic.c | DY01-DY04 | Verified |
| userspace | kernel/userspace.c | US01-US08 | Verified |

Also in the Verus target, not tabulated: `cbprintf`, `cpu_mask`, `executor`, `failsafe_io`, `health_monitor`, `ipc`, `ipi`, `mmu`, `mpu`, `mpu_switch`, `net_buf`, `partition_check`, `partition_switch`, `pm`, `spinlock_validate`, `systick`, `usage`, `zms`.

## Architecture

```
src/*.rs          Verus-annotated Rust (56 modules, single source of truth)
    |
    +---> Verus verification (56 modules, SMT/Z3; 5 wholly external_body)
    |
    +---> verus-strip ---> plain/src/*.rs (auto-generated plain Rust)
    |       |                |
    |       |                +---> cargo test (unit + integration + proptest)
    |       |                +---> Kani BMC (root + ffi/)   
    |       |                +---> clippy ASIL-D lint profile
    |       |
    |       +--standalone--> plain/*.rs ---> Rocq proofs (9 primitive files)
    |
    +---> proofs/executor_proofs.v ---> Rocq model proof (gust executor, no-lost-wakeups)
    |
    +---> proofs/lean/*.lean ---> Lean 4 proofs (8 files)
    |
    +---> ffi/ ---> C shim ---> Zephyr kernel (qemu_cortex_m3/m4f/m33)
```

## Verification

### Formal verification (via Bazel + Nix, CI-gated on source changes):

- **Verus (SMT/Z3):** `bazel test //:verus_test` checks the contracts on 56 modules; it does not restate the verified count its log prints (see ¹ above). That count includes 72 vacuous proof fns, and 135 functions are `external_body` (assumed): all of ipc, net_buf, pm, mmu and usage, plus helpers in poll, sched and the hardware seams (gale#509).
- **Rocq:** 13 files under `proofs/`, each a `rocq_proof_test`; 10 of them with no `Admitted.`: 9 over Z-valued math for the Zephyr primitives, plus `executor_proofs.v` — an N-bitmask model of the gust executor proving no-lost-wakeups (see below). NOT connected to the Rust code — proofs reason about hand-written mathematical models, not the rocq-of-rust translation. The other 3 (poll, sched, thread_lifecycle) contain admits: the scheduler model has proofs for its ready queue and still contains admits; poll and thread lifecycle remain `Admitted` stubs.
- **Lean 4:** 8 files, each a `lean_proof_test`: mathematical proofs — RMA bound, priority ceiling protocol, priority queue ordering, partition supply — and abstract models of the MPU region, SysTick, ring buffer and atomics. Theory and models, not implementation proofs.
- **Kani BMC:** bounded model checking: each harness is checked up to its bounds, not for all executions. The Formal Verification workflow runs `cargo kani` on up to 405 harnesses in the root package and `ffi/` (job "Kani BMC"), and on the 123 harnesses in the 16 crates under `drivers/` plus `os/gust-verdict` (job "Kani BMC (driver crates)"). These are `#[kani::proof]` counts in each crate's compiled roots, an upper bound on what runs: `cargo xtask check kani-coverage` reads which crates a job runs, not whether each harness is reachable.

### Executor no-lost-wakeups: one property, three independent tracks

The gust executor's load-bearing liveness-support property — **a wakeup delivered
to a Pending task is never lost**: its ready bit stays set across any interleaving
of `wake`/`consume`/`pick_next` until that task itself is consumed — is discharged
on all three verification tracks:

| Track | Artifact | What it checks | Engine |
|---|---|---|---|
| Verus | `src/executor.rs` (`lemma_no_lost_wakeup` + per-mutator `ensures`) | the property on the Rust source itself | SMT (Z3) |
| Rocq | `proofs/executor_proofs.v` (`no_lost_wakeups`, `delivered_wake_survives`) | the property on a hand-written model of the same state machine, over arbitrary finite operation traces | Rocq kernel (type theory, no SMT) |
| Kani | `src/executor.rs` `#[cfg(kani)]` harnesses | the executable scheduler loop (drain + bounded-poll) on the shipped code path | BMC (CBMC/SAT) |

**What the Rocq proof is:** a fully-`Qed` theorem (no `Admitted`; the file ends
with `Print Assumptions`, and its compile log printed "Closed under the global
context" when read by hand. No CI gate reads that output yet, and an in-file
`Print Assumptions` can be forged by the file it audits, so "no axioms" is not
a gated claim until the axiom audit (docs/design/axioms-trusted-audit.md)
lands) about an abstract state machine that mirrors
`src/executor.rs` field-by-field and operation-by-operation, with the
correspondence documented inline. It quantifies over *all finite interleavings*
of the modeled operations — something neither the per-function Verus contracts
nor the bounded Kani harnesses state in that form. Gate:
`bazel test //proofs:executor_proofs_test` (in the Formal Verification workflow).

**What it is NOT:** a proof about the compiled binary. There is no extraction,
no refinement, and no translation-validation connecting the Rocq model to the
Rust source or to the dissolved native artifact — the model-to-source
correspondence is a structural argument (readable, but human-checked). The
value of the Rocq track here is **diverse redundancy**: the same property
formalized twice, independently, and checked by two engines with disjoint
trusted bases (Z3's SMT core vs Rocq's kernel), plus a third bounded check on
the executable path. A spec-encoding mistake or soundness bug in any single
track alone can no longer silently invalidate the property.

### Functional testing (CI-enforced on every commit):

- **cargo test:** runtime tests on stripped (non-Verus) code — current pass/fail via the Rust CI badge above (`cargo test --workspace`)
- **Zephyr integration:** the upstream kernel test suites on QEMU (M3 + MPS2/AN385 with MPU) — current pass/fail via the Zephyr Tests badge above
- **Renode emulation:** 3 boards (Cortex-M4F, M33, R5)
- **Coverage:** Rust + Zephyr C line coverage → Codecov

> **Honesty note:** Formal verification requires Bazel + Nix and runs via the Formal Verification
> workflow (triggered on src/proofs/ffi changes + weekly cron). Functional tests run on every commit.
> See [verification honesty assessment](docs/safety/verification-honesty.md) for the full gap analysis.
- **Kani BMC:** bounded model checking harnesses (repo root, `ffi/`, `drivers/` and `os/gust-verdict`, in the Formal Verification workflow)
- **Differential testing:** POSIX/FreeRTOS reference models validate spec independence
- **Property-based testing:** Proptest with random operation sequences
- **Fuzz testing:** Coverage-guided mutation via cargo-fuzz
- **Miri:** Undefined behavior detection

## CI

The main workflows:

| Workflow | Scope | Status |
|----------|-------|--------|
| Rust CI | cargo test, clippy, verus-strip gate | see Rust CI badge above |
| Zephyr Kernel Tests | upstream kernel test suites on qemu_cortex_m3 | see Zephyr Tests badge above |
| Renode Emulation Tests | Cortex-M4F (STM32F4) + Cortex-M33 (STM32L552) + Cortex-R5 (ZynqMP) | 3 boards |

## Traceability

ASPICE V-model traceability managed by [Rivet](https://github.com/pulseengine/rivet):

```
rivet validate    # schema + traceability validation (the PASS gate)
rivet coverage    # per-rule V-model coverage
rivet stats       # artifact counts
```

## Known Gaps

`rivet validate` reports traceability warnings; run it, or `rivet stats`, for the
live counts. This README states none of them: no gate would keep a stated count
current. The warning categories, by rivet rule:

- `commit-ref-shape`: artifact IDs such as `SWREQ-AT-AT01` that cannot be used as
  a commit-trailer reference.
- `prose-mention-without-typed-link`: an artifact named in another's text with no
  typed link.
- `swe1-has-verification`, `swe3-has-verification`, `sys2-has-verification`:
  requirements with no requirement-level verification measure linked to them.
  Some are covered by measures on their design artifacts (SWDD/SWARCH) instead;
  others have no measure yet.

`rivet stats` lists the orphan artifacts (no links).

## Build

```bash
# Rust tests
cargo test

# Verus verification
bazel test //:verus_test

# verus-strip gate (plain/ sync check; its file list covers 45 of the 57 src/ files, gale#509)
cargo test --manifest-path tools/verus-strip/Cargo.toml --test gate

# Zephyr integration (requires west + Zephyr SDK)
source .venv/bin/activate
export ZEPHYR_BASE=/path/to/zephyr
west build -b qemu_cortex_m3 zephyr/tests/kernel/semaphore/semaphore \
  -- -DZEPHYR_EXTRA_MODULES=$(pwd) -DOVERLAY_CONFIG=$(pwd)/zephyr/gale_overlay.conf
west build -t run
```

## License

Apache-2.0
