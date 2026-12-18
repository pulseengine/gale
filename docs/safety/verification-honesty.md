# Verification Honesty Assessment

**Date:** 2026-03-22

## What Runs on Every Commit (CI-Enforced)

| Check | Tool | What It Proves |
|-------|------|---------------|
| Runtime tests | `cargo test` | Functions produce expected outputs, no panics (~995 tests) |
| Lint | `cargo clippy` | No common Rust pitfalls (pedantic + safety-critical lints) |
| Strip gate | `verus-strip gate` | plain/src/ is in sync with src/ for the 51 of 57 src files on its list (plain/BUILD.bazel `strip_gate`); 6 (cbprintf, ipc, mmu, net_buf, pm, usage) are not on it (gale#509) |
| Zephyr integration | west + QEMU | 36 upstream test suites pass with Gale replacing C code |
| Multi-arch | Renode | Semaphore tests pass on M4F, M33, R5 hardware emulation |
| Coverage | cargo-llvm-cov + gcov | Line coverage metrics uploaded to Codecov |

**These are functional tests, not formal proofs.**

## Formal Verification in CI (updated 2026-12-17)

These run on every pull request as required checks in
`.github/workflows/formal-verification.yml`, and they never skip
(`sieve.toml` `never_skip_jobs`). The tables above and below this section are
from the 2026-03-22 assessment; this section replaces its "does not run in CI"
rows for Verus, Rocq, Lean and Kani.

| Tool | CI job | What It Proves |
|------|--------|---------------|
| Verus (Z3) | `Verus SMT` | SMT verification of requires/ensures contracts |
| Rocq | `Rocq Proofs` | Theorem proofs about abstract invariants; 3 files still contain `Admitted` (trust-ledger counts them) |
| Lean 4 | `Lean Proofs` | Mathematical scheduling theory proofs |
| Kani BMC | `Kani BMC (root + ffi)`, `Kani BMC (driver crates)` | Bounded model checking of the harnesses `cargo xtask check kani-coverage` requires CI to run |
| Axiom audit | `axiom audit reads the compiled objects (Rocq + Lean)` | No new axiom or admitted proof in the compiled Rocq/Lean objects beyond its ledger |

Two of these jobs were named with a figure before gale#586 item 11:
`Verus SMT (39 modules)` and `Kani BMC (185 harnesses)`. The figures were stale.

## What Exists But Does NOT Run in CI

| Tool | What It Proves | How to Run | Last Verified |
|------|---------------|------------|---------------|
| Miri | Undefined behavior detection | `bazel test //:miri_test` | Local only, no CI record |

## The Gap

A commit could break any formal proof and CI would not catch it. The README claims "39/39 Verus verified" but this is based on local runs, not CI-enforced regression testing.

## What "Formally Verified" Actually Means for Gale Today

1. The Verus annotations EXIST in every src/*.rs file
2. They WERE verified to pass at some point (locally)
3. They are NOT regression-tested on every commit
4. The Verus-stripped code (plain/src/) IS tested functionally on every commit
5. The Zephyr integration IS tested on every commit

This is closer to "well-specified and comprehensively tested with local formal verification" than "continuously formally verified."

## Path to Real Formal Verification CI

Option A: Add Bazel CI workflow with Nix (complex setup, but runs everything)
Option B: Add a nightly/weekly cron job for formal verification (less frequent but catches drift)
Option C: Add individual verification tools to GitHub Actions without Bazel (simpler but more workflows)

The seL4 team spent a decade on their proofs. This is honest about where we are.

## Trusted Code: `external_body`, `assume_specification`, and `--no-cheating`

Verus is a partial-correctness checker: it proves what you ask it to prove, given the *trusted base* you declare. Two annotations widen that trusted base, and an honest claim of "verified" must enumerate them:

- **`#[verifier::external_body]`** — Verus does not look inside the function body; it trusts the declared `requires`/`ensures` contract verbatim. Used for FFI shims, raw-pointer arithmetic, and a handful of intrinsics where we model the Zephyr C contract instead of re-proving it.
- **`assume_specification`** — Verus assumes a specification holds for an *external* function (typically from `core` or `vstd`) without verifying it against the function's body. Used very sparingly.

Running `bazel test //:verus_test` succeeds when the bodies Verus *did* check pass; it does **not** report whether `external_body` and `assume_specification` annotations are sound. The `verus --no-cheating` flag refuses to verify any module that contains either annotation, which is the correct setting for a maximalist soundness claim. Today's gale CI does not pass `--no-cheating` because we accept these trust units; a `--no-cheating` run would correctly fail.

### Trusted-base inventory

The figures below are generated from the source and checked in CI (gale#467). An
earlier hand-written version of this table said 133 `external_body` and put the two
`assume_specification` items in `src/poll.rs`. #388 measured 142 with `grep -c`, which
also counts the 7 mentions in comments and doc comments; neither figure was the
source's. Both `assume_specification` items are in `src/sched.rs`.
Do not edit the block by hand: run `cargo xtask trusted-base --write-doc`.

<!-- trusted-base:begin -- generated by `cargo xtask trusted-base --write-doc`; `cargo xtask check trusted-base` fails if this block differs from the source -->
**135** `#[verifier::external_body]` functions and **2** `assume_specification` items across `src/`; **64** `Admitted.` Rocq theorems across `proofs/*.v`; **0** `sorry` in `proofs/lean`. Machine-readable, with the commit and time it was measured: <https://pulseengine.github.io/gale/trusted-base.json>.

| File | `external_body` | `assume_specification` |
|---|---:|---:|
| `src/net_buf.rs` | 36 | 0 |
| `src/ipc.rs` | 22 | 0 |
| `src/pm.rs` | 22 | 0 |
| `src/mmu.rs` | 20 | 0 |
| `src/usage.rs` | 18 | 0 |
| `src/sched.rs` | 4 | 2 |
| `src/thread_lifecycle.rs` | 5 | 0 |
| `src/partition_switch.rs` | 3 | 0 |
| `src/poll.rs` | 2 | 0 |
| `src/executor.rs` | 1 | 0 |
| `src/mpu.rs` | 1 | 0 |
| `src/mpu_switch.rs` | 1 | 0 |
| **total** | **135** | **2** |

| Rocq file | `Admitted.` |
|---|---:|
| `proofs/thread_lifecycle_proofs.v` | 29 |
| `proofs/poll_proofs.v` | 22 |
| `proofs/sched_proofs.v` | 13 |
| **total** | **64** |

| `unsafe` spellings in | files | `unsafe {}` | `unsafe fn` | `unsafe impl` | `unsafe trait` | `extern {}` | `#[unsafe(..)]` | `allow(unsafe_code)` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `plain/src` | 57 | 5 | 0 | 0 | 0 | 3 | 0 | 8 |
| `ffi` | 2 | 79 | 0 | 0 | 0 | 0 | 223 | 0 |
| `drivers` | 36 | 25 | 71 | 32 | 0 | 1 | 0 | 3 |
| `os` | 14 | 6 | 8 | 4 | 0 | 1 | 0 | 0 |
| `ports` | 12 | 41 | 0 | 0 | 0 | 0 | 1 | 0 |
| `crates` | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `targets` | 6 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| **library subtotal** | **129** | **156** | **79** | **36** | **0** | **5** | **224** | **11** |
| `os/gust/src/bin` (probe and bench images) | 53 | 480 | 18 | 1 | 0 | 45 | 6 | 0 |
| **total** | **182** | **636** | **97** | **37** | **0** | **50** | **230** | **11** |
<!-- trusted-base:end -->

The `unsafe` table counts spellings in tracked Rust of the shipped areas
(REQ-HONESTY-UNSAFE-CENSUS-001); `tools/xtask/trust-ledger.ledger` has the same
figures per file, and a pull request that grows one needs an `admit` row. `src/`
is left out: it is the Verus twin of `plain/src`, which is what cargo compiles.
"Library" means every area except the probe and bench images, so it still holds
build scripts, the ports' host tests, test and Kani code inside shipped files, and
two boot images (`os/gust/src/main.rs`, `os/gust/esp32c3`). The count cannot see
`unsafe` that a macro expands to (`wit_bindgen::generate!`, `#[entry]`),
`global_asm!`, dependencies or C files, and it says nothing about whether a block
is sound.

Where the trust concentrates: 118 of the 135 are the whole of five modules --
`net_buf` (36), `ipc` (22), `pm` (22), `mmu` (20) and `usage` (18). These are pure
decision logic, not hardware shims: they contain no `unsafe`, raw pointers or externs,
so nothing about them needs to be trusted; they are simply unproven (gale#509). The
remainder are the thin wrappers around context-switch and MPU primitives in
`partition_switch`, `mpu_switch` and `executor` (the genuine hardware seams), and
array helpers in `sched`, `poll` and `mpu`. The two `assume_specification` items are `PartialEq::eq` for
`ThreadId` and `ThreadState` in `src/sched.rs`. The Rocq admits are the three
stub files the proof-completeness gate already ledgers.

### What this means for the headline claim

The "39/39 modules, 805 verified, 0 errors" claim refers to what Verus *checked*. It does NOT mean every line in every module was checked. The `external_body` annotations counted above are the unchecked surface; their correctness is justified by the matching Zephyr C source they shim, not by SMT.

A reader citing the bench numbers should know:
- The verified bodies are SMT-checked.
- The `external_body` functions are not checked. For the five wholly-trusted modules their contracts are not even reviewed against the bodies: a review found `mmu::region_align_decide` returns `aligned_size == 0` for size 0 although its `ensures` requires `> 0` (gale#509).
- `verus --no-cheating` would intentionally reject these and is not the gate we run.

---

## Update 2026-07-08 — claims ledger (prompted by external formal-methods review)

A formal-verification researcher raised critical views of our "formal proof" claims.
That is the external check we otherwise lack, and it is correct on the substance. This
section states, per claim, exactly what is established, at what level, and under what
trusted base — so every claim we make is defensible, and the headline framing is
reconciled with the honest internal picture above.

### The overarching distinction we must always make: SOURCE vs SHIPPED

Every proof/check below establishes a property of a **source** artifact — the
Verus-annotated Rust, or the wasm compiled from it. The **shipped** artifact for the
gust/dissolve line is *native code produced by `meld → loom → synth`*, a young,
fast-moving toolchain (the "vibe-coded interpreter/compiler" an external reviewer
correctly flagged). There is **no translation-validation and no equivalence proof**
that the dissolve preserves the proven semantics. The shipped binary's correctness
therefore rests on three things, only the first of which is a proof:

1. source-level proofs/checks (Verus/Rocq/Kani — on the Rust/wasm, see below);
2. **differential testing** — `wasmtime` (reference semantics) vs the dissolved native,
   over sampled or finite input ranges (a *test*, not a proof);
3. **trust in the dissolve toolchain** (synth/loom/meld), which is not itself verified.

Honest one-liner: **"source-level formally checked; the shipped dissolved artifact is
differentially tested against a reference semantics, not proven equivalent."** Any
claim of an "end-to-end formally verified pipeline" or "one formally-verified artifact"
across the wasm→native boundary is **not currently supported** and must not be made.

### Rocq: real proofs vs shipped stubs

`proofs/*.v` is **not uniformly proven**. Ground truth (counts of `Qed.` vs `Admitted.`):

- **10 files fully proven (0 `Admitted`):** sem (82 `Qed`), executor (15 — added
  2026-07-16: gust executor no-lost-wakeups over an N-bitmask model, its in-file `Print Assumptions`
  printed "Closed" when read by hand; no gate reads it yet, so "axiom-free" is
  not gated until the axiom audit lands), pipe (10), stack (10), mutex (9), msgq (9),
  condvar (8), event (7), mem_slab (7), timer (7). These are the
  "10 abstract invariant proofs" the README counts, and the count is accurate.
- **1 file partially proven:** `sched_proofs.v` proves SC1–SC3 on the abstract
  ready queue. It has 10 proofs and 13 admits.
- **2 files contain only admitted statements:** `poll_proofs.v` (22) and
  `thread_lifecycle_proofs.v` (29). Together with the scheduler, these account
  for 64 admitted statements.
  (`heap_proofs.v` was an empty file — 0 `Qed`, 0 `Admitted` — that still ran as the CI target `//proofs:heap_proofs_test`; the file and the target are deleted.)
- **All Rocq is over hand-written Z-valued models, NOT connected to the Rust** (README
  line 124 already says this). Rocq here is *design-level* invariant checking, not an
  implementation proof. Correct framing: "abstract-model theorem proving for design
  validation," never "the implementation is Rocq-proven."

### Kani: which harnesses are exhaustive vs bounded

Kani is bounded model checking. A harness over `kani::any::<uN>()` with **no loop** is
*exhaustive over the full type domain* (a genuine proof of the property for all inputs).
A harness that **`kani::assume`s a bound** (`assume(cap <= 16)`) or contains a loop with an
unwind bound proves the property **only within that bound** — and the bound's sufficiency
is not itself argued.

- The kernel harnesses in `tests/kani_harnesses.rs` / `kani_equivalence.rs` are largely
  the **bounded** kind (`assume(count<=20)`, `assume(capacity<=100)`, `assume(msg_size<=256)`).
  Defensible statement: "bounded-checked up to N," **not** "proven for all inputs."
- The gust **driver** decision cores are the **exhaustive** kind and are the stronger
  claim: `usart_rx_decide` over all 2³² SR (uart-thin), and gpio-thin's 4 harnesses are
  straight-line over `kani::any()` (pin-config total/injective/mode-consistent, slot
  in-range over all `u32`, unknown-mode-safe) — genuinely complete **for the source
  decision function**. dma-own's 6 harnesses cover a small-bounded ring (RING=4); state
  "proven for the modelled ring size," not unbounded. In all cases the proof is of the
  **source** logic; the dissolved object is differentially checked, not proven (see above).

### gust / dissolve perf-and-fact claims — precise status

- **"0.45× proof-carrying floor" (`gust_floor_bench`)** — is an **exhaustive differential
  test over the finite range [524,1524]** (1001 inputs): `mix_proven ≡ mix_native ≡ gust_mix`,
  bit-for-bit. That is a *proof of equivalence for those 1001 inputs only* — sound for the
  range, silent outside it. It does **not** verify the dissolve toolchain and does not
  prove the specialization sound in general. Correct wording: "exhaustive differential
  check over the proven range," not "soundness gate." The *0.45×* is a measured
  qemu-`-icount` ratio, real; the "proof-carrying" adjective describes synth's design
  intent (synth#494 ordeal/LRAT), which is **synth's** claim to substantiate, not ours.
- **"wsc.facts phase-1 verified" (`wsc-facts-phase1.sh`)** — is a **byte-identity
  regression test** (facts-carrying vs stripped compile) plus a fail-safe-warning check.
  It establishes that phase-1 ingestion changes no bytes; it proves nothing about phase-2
  consumption or about correctness. The script's own header says "regression test /
  tripwire" — keep that framing; do not upgrade it to "verified."
- **"the same SQ/CQ model, proof-carrying" (RTIO note, `FIND-DRV-RTIO-001`)** — the
  `own<buffer>` ownership property is Kani-proven **at the source FSM level** (dma-own) and
  is a Component-Model *type* property of the WIT; it is a defensible *source/design* claim.
  It is **not** a claim that the shipped native enforces ownership at runtime (there is no
  runtime; the guarantee is compile-time/type-level and inherits the source-vs-shipped gap).

### Reconciling the headline

`README.md:15` ("Formally verified Rust replacement … triple-track verification") and the
architecture doc's "one formally-verified artifact" read as stronger than the honest
internal picture in this file. They should be brought into line (a positioning decision):
lead with what is *actually strong* — comprehensive functional + differential testing,
real Verus SMT on the source (with the `external_body` trust units named -- 133 at the time; the current figure is the generated inventory above), 10 real Rocq
model proofs — and state the limits up front: **(a)** the shipped dissolved artifact is
tested against a reference semantics, not proven equivalent to the verified source
(source-vs-shipped); and **(b)** a *green formal-verification CI badge is not "all
proven"* — see the CI-cadence correction below. Nothing here weakens the engineering; it
makes each claim one a skeptic cannot dismantle.

### CORRECTION to the 2026-03-22 "does NOT run in CI" text above

The **"The Gap" / "does NOT run in CI (local only)"** statements earlier in this file
(dated 2026-03-22) are **superseded**: `.github/workflows/formal-verification.yml` now
runs all three tracks on **push + pull_request + weekly cron** — Verus (`bazel test
//:verus_test`), Kani (185 harnesses: `cargo kani --tests` + `--all-features`), and Rocq
(13 files via `coq-of-rust` + Bazel). So formal verification **is** CI-enforced today.
Two honest caveats remain, and they are sharper than "not in CI":

- **A green Rocq job does not mean the theorems are proven.** Coq *accepts* `Admitted.`
  (it is an axiom-like escape hatch that type-checks), so the Rocq CI job passes green
  even with admits in the poll, scheduler, and thread lifecycle models. "Rocq CI green" ⇒
  "the files elaborate," NOT "the properties hold." (The 10 real modules are genuinely
  `Qed`.)
- **The Verus job is not `--no-cheating`.** It passes with the `external_body` trust (133 when written; see the generated inventory above)
  units accepted; a maximalist `--no-cheating` run would (correctly) fail. So "Verus CI
  green" ⇒ "the checked bodies verify," NOT "every line is SMT-proven."

Net: formal tools run in CI (good — better than the old doc said), but a green badge
certifies *elaboration + the checked subset*, not total proof. That distinction is the
honest one to make.
