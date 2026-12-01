# gust-posix: the POSIX host port (library-OS mode)

The hosted port of gust on Linux (x86-64, aarch64) and macOS (arm64), step 4 of
`docs/architecture/three-modes-two-axes.md`. One process, one thread, `mprotect`.

| Module | What it does |
|---|---|
| `arena` | one `mmap` reservation of `2^32 + 64 KiB`; the first `window` bytes are tenant memory, the rest is `PROT_NONE` for the arena's life, so every `base + u32` access is governed |
| `protect` | `grant` / `revoke` with `mprotect`, and `mpu_write(rnr, rbar, rasr)`: the seam `gale::mpu_switch` calls, so `RegionTable::switch_to_partition` runs unchanged; bases are arena offsets |
| `fault` | one SIGSEGV + SIGBUS handler on an alternate stack; writes the verdict word, signal number and `si_addr` to REPORT, then `_exit`; async-signal-safe code only |
| `report` | the shared REPORT page an observer reads after the process exits |
| `time` | `CLOCK_MONOTONIC` now and resolution, nothing else |

## Declared limits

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

## Tests

`cargo test --locked` from this directory. Each case forks a child; the parent reads
both the exit status and REPORT. Cases: a write to a granted page lands; a write or
read to a revoked page faults with the expected verdict word and arena offset;
revoke-then-grant lands; a fault before the marked step gets the other word; the top
of the `u32` range is governed; with no handler the child dies of the raw signal (a
distinct outcome); the verified switch contains a stray write, moves the grant on a
partition change, and without the switch the stray write lands (the off-arm); a
sub-page region through the seam aborts.

Planted bad input: `planted_write_to_prot_none_returns_normally` asserts that a write
to a `PROT_NONE` page returns normally. It is `#[ignore]`d and must fail;
`planted_control_is_red` runs it in a fresh process and requires it to fail on its own
assertion, with the handler's exit status. `rerun_mechanism_passes_a_passing_test` is
the positive control for that re-run.

The host's choice of SIGSEGV or SIGBUS is printed by the faulting cases
(`--nocapture`), not assumed.
