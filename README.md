# gale

gale is a set of operating system parts for microcontrollers, written in Rust and
compiled through WebAssembly to native code. gust, a small operating system, is built
from them; not every part is used in it yet.

No WebAssembly runtime ships on the device. gust runs on a small native layer that
gives access to hardware registers and interrupts. The parts are aimed at safety-critical
use, but not certified. What the proofs cover and what not is spelled out in the
[claims ledger](docs/safety/verification-honesty.md); the bounds are also below.

gale no longer supports Zephyr. The last release with that support is v0.10.0; its
[release page](https://github.com/pulseengine/gale/releases/tag/v0.10.0) says what is
missing in it.

<sub><b>House jargon, once:</b> <i>dissolve</i> = statically compile the wasm away
into native so nothing interprets at runtime · <i>meld → loom → synth</i> = the
dissolve pipeline (fuse components → inline → AOT-compile to the MCU) ·
<i>thin-seam driver</i> = a driver whose whole protocol is verified wasm importing
only a small mmio capability (<code>gust:hal</code>) · <i>TCB</i> = trusted computing
base, the native code you must trust.</sub>

> Don't rely on the partition switch or memory protection yet. Their checks have known gaps that
> we're working on.
>
> **Known faults in gust's partition switch and memory protection** in v0.4.0 to v0.11.0 and
> on `main`; (3) since v0.7.0. The gust:os package of v0.11.0 contains neither:
> (1) If your region-swap function reports that the memory protection couldn't be set, the switch
> ignores this and starts the next partition anyway, usually with the previous one's memory rights.
> In that case, don't return from your function: bring your outputs to a safe state and stop there.
> (2) Memory that a partition may write can also be executed as code (see `src/mpu_switch.rs`). You
> can mark it as never executable in your own `mpu_write` function.
> (3) If you link `iso-core-fused-cm3.o`, register r11 must be 0 in every call into it. Otherwise the
> memory protection table may not be set up. There is no fixed release yet.
>
> The `.o` files in this repository that synth compiled for ARM were built with synth versions before
> 0.92.2, which can produce wrong code. We haven't checked whether these files are affected. Don't use
> them in a product. See synth's
> [security notice](https://github.com/pulseengine/synth/security/advisories/GHSA-m23h-4866-jmhj).
>
> **Known faults in gust:os before v0.11.0** (gale-nano 0.6.0 to 0.10.0, and the sources since
> v0.4.0), repaired in v0.11.0: after 1,024 bytes of log text in total, the whole component stops,
> including its clock and tasks; and a sleep or deadline that crosses the overflow of the clock's
> counter never ends (#611). Still open in v0.11.0: one text above 1,024 bytes passed to
> `log.line` stops the component. Use `log-words` in a program that has to keep running.

**Build & test**
[![Rust CI](https://github.com/pulseengine/gale/actions/workflows/bazel-tests.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/bazel-tests.yml)
[![gust on Renode](https://github.com/pulseengine/gale/actions/workflows/gust-renode.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/gust-renode.yml)
[![codecov](https://codecov.io/gh/pulseengine/gale/graph/badge.svg)](https://codecov.io/gh/pulseengine/gale)

**Verification & dynamic analysis**
[![Formal Verification](https://github.com/pulseengine/gale/actions/workflows/formal-verification.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/formal-verification.yml)
[![Sanitizers](https://github.com/pulseengine/gale/actions/workflows/sanitizers.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/sanitizers.yml)
[![Fuzz Smoke](https://github.com/pulseengine/gale/actions/workflows/fuzz-smoke.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/fuzz-smoke.yml)
[![Nightly](https://github.com/pulseengine/gale/actions/workflows/nightly.yml/badge.svg)](https://github.com/pulseengine/gale/actions/workflows/nightly.yml)

> **Honest reading of "formally verified"** (full claims ledger:
> [docs/safety/verification-honesty.md](docs/safety/verification-honesty.md)):
> the proofs are on the Rust/wasm **source** — Verus SMT on 17 modules (subject to
> 6 named `external_body` trust units), 5 Rocq abstract-model invariant proofs
> (incl. the gust executor's no-lost-wakeups), and Lean scheduling theory. Two limits stated up front: **(1)** Rocq/Lean reason about
> abstract models, not the Rust directly; **(2)** the *shipped* artifact for the
> wasm-dissolve line is native code from `meld→loom→synth` and is **differentially
> tested against a reference wasm semantics, not proven equivalent** — there is no
> translation-validation yet, so "end-to-end verified pipeline" is not claimed. The
> engineering below is real; these bounds are what make each claim defensible.

Part of the [PulseEngine](https://github.com/pulseengine) WebAssembly Component Model engine.

## Modules

17 Rust modules in the Verus target (`VERUS_SRCS` in `BUILD.bazel`). Verus checks their bodies against their contracts¹, except the `external_body` functions, which it trusts:

¹ "Verified" here = the bodies Verus checked against requires/ensures
contracts. The Verus job (`bazel test //:verus_test`) prints how many it
verified; this README does not restate that count, because no gate compares
it with the log. That count includes 13 vacuous proof fns (`ensures true` or
none, empty body) listed by `cargo xtask check vacuous-lemmas`, which check nothing.
Trusted-base inventory (6 `#[verifier::external_body]`
shims): see
[docs/safety/verification-honesty.md](docs/safety/verification-honesty.md).
Every verification count in this README (modules, trust units, proof files,
harnesses) is measured from the tree by `cargo xtask check verification-figures`,
which fails when one differs.

**Scheduling and time**

| Module | What it does |
|--------|--------------|
| executor | runs the tasks of one program and wakes them |
| partition_switch | switches between programs on a fixed plan |
| partition_check | checks a partition table (no user yet; meant for checking the table while an image is built) |
| health_monitor | decides what happens after a fault |
| thread | thread states and their transitions |
| priority | bounded priority type |
| wait_queue | waiting threads in priority order |
| ring_buf | byte ring indices, used by the log |

**Memory protection and faults**

| Module | What it does |
|--------|--------------|
| mpu | checks ARMv7-M memory protection regions |
| mpu_switch | works out the region values for a switch |
| fault_decode | reads the Cortex-M fault registers (no user yet) |
| failsafe_io | decides when outputs have to go to their safe value |
| error | error codes |

**Between tasks**

| Module | What it does |
|--------|--------------|
| sem | counting semaphore (not used by gust yet) |
| mutex | reentrant mutex (not used by gust yet) |
| msgq | message queue |
| event | event flags (not used by gust yet) |

## Architecture

```
src/*.rs          Verus-annotated Rust (17 modules, single source of truth)
    |
    +---> Verus verification (17 modules, SMT/Z3)
    |
    +---> verus-strip ---> plain/src/*.rs (auto-generated plain Rust)
    |       |                |
    |       |                +---> cargo test (unit + integration + proptest)
    |       |                +---> Kani BMC (root)
    |       |                +---> clippy ASIL-D lint profile
    |       |                +---> drivers/, os/gust/ ---> WebAssembly ---> native objects ---> gust
    |       |
    |       +--standalone--> plain/*.rs ---> Rocq proofs (4 primitive files)
    |
    +---> proofs/executor_proofs.v ---> Rocq model proof (gust executor, no-lost-wakeups)
    |
    +---> proofs/lean/*.lean ---> Lean 4 proofs (6 files)
```

## Verification

### Formal verification (via Bazel + Nix, CI-gated on source changes):

- **Verus (SMT/Z3):** `bazel test //:verus_test` checks the contracts on 17 modules; it does not restate the verified count its log prints (see ¹ above). That count includes 13 vacuous proof fns, and 6 functions are `external_body` (assumed): the hardware seams (gale#509).
- **Rocq:** 5 files under `proofs/`, each a `rocq_proof_test`; 5 of them with no `Admitted.`: 4 over Z-valued math for the primitives, plus `executor_proofs.v` — an N-bitmask model of the gust executor proving no-lost-wakeups (see below). NOT connected to the Rust code — proofs reason about hand-written mathematical models, not the rocq-of-rust translation.
- **Lean 4:** 6 files, each a `lean_proof_test`: mathematical proofs — RMA bound, priority ceiling protocol, priority queue ordering, partition supply — and abstract models of the MPU region and ring buffer. Theory and models, not implementation proofs.
- **Kani BMC:** bounded model checking: each harness is checked up to its bounds, not for all executions. The Formal Verification workflow runs `cargo kani` on up to 102 harnesses in the root package (job "Kani BMC"), and on the 124 harnesses in the 16 crates under `drivers/` plus `os/gust-verdict` (job "Kani BMC (driver crates)"). These are `#[kani::proof]` counts in each crate's compiled roots, an upper bound on what runs: `cargo xtask check kani-coverage` reads which crates a job runs, not whether each harness is reachable.

### Executor no-lost-wakeups: one property, checked in more than one way

The gust executor's load-bearing liveness-support property — **a wakeup delivered
to a Pending task is never lost**: its ready bit stays set across any interleaving
of `wake`/`consume`/`pick_next` until that task itself is consumed — is checked with
Verus on the Rust source and with Rocq on a model. Kani checks something related: the
scheduler loop leaves no task marked as ready and ends.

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
- **Renode emulation:** gust images on Cortex-M models, see the badge above
- **Coverage:** Rust line coverage → Codecov

> **Honesty note:** Formal verification requires Bazel + Nix and runs via the Formal Verification
> workflow (triggered on src/proofs changes + weekly cron). Functional tests run on every commit.
> See [verification honesty assessment](docs/safety/verification-honesty.md) for the full gap analysis.
- **Kani BMC:** bounded model checking harnesses (repo root, `drivers/` and `os/gust-verdict`, in the Formal Verification workflow)
- **Differential testing:** POSIX/FreeRTOS reference models validate spec independence
- **Property-based testing:** Proptest with random operation sequences
- **Fuzz testing:** Coverage-guided mutation via cargo-fuzz
- **Miri:** Undefined behavior detection

## CI

The main workflows:

| Workflow | Scope | Status |
|----------|-------|--------|
| Rust CI | cargo test, clippy, verus-strip gate | see Rust CI badge above |
| gust Renode | gust images on emulated Cortex-M boards | see gust on Renode badge above |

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

# verus-strip gate (plain/ sync check; its file list covers 18 of the 18 src/ files)
cargo test --manifest-path tools/verus-strip/Cargo.toml --test gate
```

## License

Apache-2.0
