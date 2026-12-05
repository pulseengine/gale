# gust-posix: the POSIX host port (library-OS mode)

The hosted port of gust, step 4 of `docs/architecture/three-modes-two-axes.md`.
Runs on Linux (x86-64, aarch64) and macOS (arm64). The Linux legs of CI workflow
gust-hosted are green on main (ecbb9df8, 2026-12-04) and on PRs. The macOS leg
runs too, though GitHub's hosted macOS arm64 pool has cancelled it before start for
capacity. One process, one thread, `mprotect`.

| Module | What it does |
|---|---|
| `arena` | one `mmap` reservation of `2^32 + 64 KiB`; the first `window` bytes are tenant memory, the rest is `PROT_NONE` for the arena's life, so every `base + u32` access is governed |
| `protect` | `grant` / `revoke` with `mprotect`, and `mpu_write(rnr, rbar, rasr)`: the seam `gale::mpu_switch` calls, so `RegionTable::switch_to_partition` runs unchanged; bases are arena offsets; a region write while enabled applies at once, as on ARMv7-M |
| `fault` | one SIGSEGV + SIGBUS handler on an alternate stack; writes the verdict word, signal number, `si_code` and `si_addr` to REPORT, then `_exit`; a SIGSEGV/SIGBUS that was sent rather than raised by a fault is recorded as such, with no verdict word; async-signal-safe code only |
| `report` | the shared REPORT page an observer reads after the process exits |
| `time` | `CLOCK_MONOTONIC` now and resolution, nothing else |

## Declared limits

These limits are declared, machine-readably, in `platform.toml` (level
`fault-containment`, `timing_is_device_evidence = false`). `cargo xtask check
platform-decl` checks the declaration, and with `--result FILE` holds it to the
result of a `cargo xtask hosted two-tenant --result FILE` run.

- **Fault containment only.** Tenant code runs in the port's address space with the
  port's system-call authority; it could call `mprotect` itself. Containment rests on
  tenant code addressing memory only as `base + u32`. That holds for dissolved wasm
  (by its code generator, which is trusted) and for a hand-written stand-in only by
  inspection. Authority containment needs one process per tenant and is not here.
- **Page granularity.** 4 KiB or 16 KiB (read at run time), not bytes. A region whose
  base or size is not a page multiple is refused and the process aborts; it is never
  rounded.
- **No privilege separation.** There is no privileged level on the host. The tenant's
  (unprivileged) half of a region's access permissions is applied, and the port itself
  is held to the same pages. Nothing here is evidence about MPU, PMSAv7 or
  `CONTROL.nPRIV` behaviour.
- **No timing claims.** A hosted run is not evidence of device timing: no WCET,
  deadline, jitter, cycle-count or switch-cost figure may be taken from it.
- **Only the arena is governed.** The port's own state, its stack and REPORT are
  outside it.
- **The region decode is new trusted code with no proof** (`protect::decode`). It is
  table-free so that it can be model-checked.

- **Sent versus raised signals on macOS rests on `si_addr`.** macOS reports a
  `kill`-sent SIGSEGV/SIGBUS with a fault-range `si_code` and `si_pid` 0 (measured), so
  the handler treats a signal with no fault address as sent. A real fault at
  address 0 is then counted as not-a-fault, which can only make a run red. Linux uses
  `si_code > 0`, not yet measured here.

## Tests

`cargo test --locked` from this directory. Each case forks a child; the parent reads
both the exit status and REPORT. Cases: a write to a granted page lands; a write or
read to a revoked page faults with the expected verdict word and arena offset;
revoke-then-grant lands; a fault before the marked step gets the other word; the top
of the `u32` range is governed; with no handler the child dies of the raw signal (a
distinct outcome); the verified switch contains a stray write, moves the grant on a
partition change, and without the switch the stray write lands (the off-arm); a
sub-page region through the seam aborts with the seam's region-size refusal on
stderr; every AP value the switch emits (1, 5, 2, 6, 3) is decoded and enforced
through `mpu_write`, read and write probed separately; the switch's own UNPRIV_RO and
UNPRIV_NONE regions are enforced; a region written or cleared while enabled takes
effect at once; a SIGSEGV or SIGBUS sent with `kill` is recorded as sent, not as a
fault, and a real fault carries a kernel-raised `si_code`. A child that runs past 30 s
is killed and the test fails; a child that panics exits 91 at once through a hook,
without unwinding into the harness.

Planted bad input: `planted_write_to_prot_none_returns_normally` asserts that a write
to a `PROT_NONE` page returns normally. It is `#[ignore]`d and must fail;
`planted_control_is_red` runs it in a fresh process and requires it to fail on its own
assertion, with the handler's exit status. `rerun_mechanism_passes_a_passing_test` is
the positive control for that re-run.

The host's choice of SIGSEGV or SIGBUS is printed by the faulting cases
(`--nocapture`), not assumed.
