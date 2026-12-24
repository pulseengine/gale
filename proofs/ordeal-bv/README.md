# ordeal-bv — certificate-checked discharge of `by(bit_vector)` ASIL-D obligations (gale#173)

gale's Verus modules discharge **54 `by(bit_vector)` leaf obligations** (pure QF_BV) via
**unchecked Z3**, and `artifacts/safety_case.yaml` cites "Verus SMT/Z3" as ASIL-D evidence.
This directory re-discharges those obligations through **ordeal** — a certificate-checked
QF_BV solver whose LRAT checker is **machine-proven sound in Lean 4** — so the evidence
becomes an independently re-checkable certificate ("the solver is untrusted; only the
proven checker is trusted", CompCert-style).

Pilots 1 (`cpu_mask.rs`) and 3 (`spinlock_validate.rs`) were removed on 2026-12-24 together
with their modules. The counts of 54 obligations below are from before that and were not
taken again.

## Pilot 2 — `mpu.rs` power-of-two obligation (this commit)

`src/mpu.rs:98`, `is_power_of_two`, `by(bit_vector)`. This obligation is a **biconditional** — so it splits into
**two** directional QF_BV obligations, both re-discharged:

> for all `n: u32`:  `(n > 0 ∧ n & (n-1) == 0)  ⟺  n ∈ {1, 2, …, 2^31}`

- `mpu_pow2_fwd.smt2` — **forward** `idiom ⇒ enumeration`: refute `idiom ∧ ¬enumeration`.
- `mpu_pow2_bwd.smt2` — **backward** `enumeration ⇒ idiom`: refute `enumeration ∧ ¬idiom`.

Each side is expressed as implicitly-conjoined top-level `assert`s (ordeal 0.9.1's parser
takes no boolean `and`/`define-fun`; multiple asserts are the conjunction, and each
direction of the `⟺` is one refutation).

**Result (ordeal 0.9.1, `ordeal check`):**
- `mpu_pow2_fwd.smt2` → **`unsat`**, **15,193-byte checker-validated LRAT certificate**.
- `mpu_pow2_bwd.smt2` → **`unsat`**, **45,156-byte checker-validated LRAT certificate**.
- Discrimination sanity (`mpu_pow2_fwd_mutant.smt2`, the encoding is not vacuously unsat):
  the forward obligation with the `bv2` enumeration term **removed** returns **`sat`** with
  model **`n = 0x00000002`** — `2` satisfies the idiom yet is absent from the reduced
  enumeration, so ordeal correctly exhibits the counterexample. A vacuous/broken checker
  returning `unsat` here would be caught.

Both directions of the `⟺` hold over the full `u32` domain, independently re-checkable.

## Pilot 4 — `fault_decode.rs` CFSR sub-register partition (this commit)

`src/fault_decode.rs:663-666`, `lemma_cfsr_masks_partition`: the three Cortex-M
fault-status sub-register masks — `MMFSR_MASK = 0x000000FF` (MemManage, bits 0-7),
`BFSR_MASK = 0x0000FF00` (BusFault, bits 8-15), `UFSR_MASK = 0xFFFF0000` (UsageFault,
bits 16-31) — are **pairwise non-overlapping** and together **cover all 32 bits**. This is
the well-formedness backbone of the fault decode: it guarantees a `CFSR` word is split into
the three fault classes with no bit lost and no bit double-counted (the same decode that
attributes the `CFSR=0x00000082` MemManage evidence in the v0.5.0 I-ISO oracle).

- `cfsr_masks_partition.smt2` — the lemma verbatim: masks pinned to their source constants,
  refute the 4-conjunct conclusion (3× disjoint + cover `0xFFFFFFFF`). → **`unsat`**,
  **1,832-byte LRAT**.
- `cfsr_partition_lossless.smt2` — the operational **strengthening** over a free `cfsr`:
  for ANY fault word the three masked slices are pairwise disjoint AND reassemble to `cfsr`
  (`(cfsr&MMFSR) | (cfsr&BFSR) | (cfsr&UFSR) == cfsr`). Implies the four constant conjuncts
  (take `cfsr = 0xFFFFFFFF`). → **`unsat`** + LRAT.
- Discrimination sanity (`cfsr_partition_mutant.smt2`, non-vacuous): drop bit 31 from UFSR
  (`0xFFFF0000 → 0x7FFF0000`) so coverage fails — ordeal returns **`sat`** with model
  `cfsr = 0x80000000` (bit 31 set but covered by no slice), the exact counterexample a
  vacuous checker would miss.

Two obligation-sites are piloted (mpu, fault_decode).

## Transcription-proof vs obligation-proof

There are **two** grades of evidence here, and the distinction is the whole point:

- **Transcription-proof** (Section A of `run.sh`, `ordeal check`): the `.smt2` is a
  *hand-transcription* of the leaf into SMT-LIB2. The LRAT cert proves *that transcription*
  is unsat — it does **not** prove it is the exact VC Verus checked. The mpu and
  fault_decode pilots are here.
- **Obligation-proof** (Section B of `run.sh`, `ordeal verus`): the input is the **exact
  by(bit_vector) VC Verus/AIR streams to Z3** — Verus's own naming,
  `zero_extend` idioms, and `%%location_label%%` goal. ordeal's **Verus-VC bridge**
  (FEAT-009 / #65, shipped in ordeal **0.12.0**, verified here on **0.14.0** from crates.io)
  slices the QF_BV obligation Verus marked for bitvector reasoning, solves it, and
  **re-checks** the LRAT cert. This closes the transcription gap: the cert now proves the
  obligation Verus actually emitted.

### Upgraded to obligation-proof (real VC)

ordeal 0.14.0 ships gale's real Verus VC for `mpu` as a test fixture
(`tests/fixtures/verus_gale_mpu_pow2_raw.smt2`); it is carried here verbatim
(with a provenance header) as `verus_mpu_pow2_realvc.smt2`:

| leaf | gale source | `ordeal verus` verdict | checked LRAT |
|------|-------------|------------------------|--------------|
| `mpu` `is_power_of_two` biconditional | `src/mpu.rs:98` | `unsat  src/mpu.rs:98:9: 98:15 (#0)` | **63 664 bytes** |

It is `1 discharged, 0 failed, 0 skipped`, and the cert re-checks before `unsat` is
returned (`cert.recheck()` in the bridge).

### Still transcription-only (await the slicer / a Verus run)

`fault_decode` (CFSR partition) remains **transcription-proof**: its real Verus log is
not shipped as an ordeal fixture, and a local Verus is not on PATH in this environment to
regenerate it. Upgrading it needs
either that log published as a fixture or `verus --log-all` run on gale's tree and fed to
`ordeal verus`. Until then its `safety_case.yaml` evidence is **not** flipped (below).

## Reproduce

    cargo install ordeal        # 0.14.0 from crates.io (the published binary crate)
    ./run.sh                    # or: ORDEAL=/path/to/ordeal ./run.sh
    # Section A = transcription-proof (ordeal check); Section B = obligation-proof (ordeal verus)

## Scope / next

- Boundary: only the **leaf** `by(bit_vector)` lemmas are QF_BV. The 805 top-level
  `forall/exists` properties need quantifiers and stay on Verus/Rocq/Lean.
- Full automated sweep of the 54 obligations is gated on the remaining upstream piece: an
  automatic slicer that lifts each BV sub-query out of a `verus --log-all` dump (the bridge
  itself now ships in ordeal 0.12.0+/verified on 0.14.0), plus gale publishing / running the
  Verus logs for the remaining leaves.
- Evidence binding (done this commit): rivet `VER-BV-ORDEAL-001`; and in
  `artifacts/safety_case.yaml` the **mpu** BV leaf is flipped from
  "unchecked Z3" to "ordeal LRAT cert (re-checkable, obligation-proof)". fault_decode
  stays on its prior evidence until its real VC is available.
