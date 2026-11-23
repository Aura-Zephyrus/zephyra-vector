# Mutation testing status: DEFERRED (not completed)

**Full mutation coverage was NOT achieved. No full mutation score is claimed.**
The full suite of **7166 mutants** is deferred on hard physical-feasibility grounds.
Only the small executed subset documented below was actually run.

## 1. Scope and the hard constraint

- `cargo mutants --no-config --list` and `cargo mutants --list` both enumerate
  **7166 mutants** (identical lists).
- The repository's `.cargo/mutants.toml` mandates `--in-place`.
- `cargo-mutants 27.1.0` **forbids combining `--in-place` with `-j`**:

  ```
  $ cargo mutants --in-place -j 2 --list
  error: the argument '--in-place' cannot be used with '--jobs <JOBS>'
  Usage: cargo mutants --in-place --list [-- <CARGO_TEST_ARGS>...]
  ```

  Therefore the repo-mandated mode is strictly serial.

## 2. Exact serial timing evidence (`mutants-out-shard1/mutants.out/debug.log`)

Baseline (unmutated tree):

```
737.629793000s  DEBUG ... run{phase=Build}: process_status=Success elapsed=719.8224368s
884.173003300s  DEBUG ... run{phase=Test}:  process_status=Success elapsed=146.412696s
884.345272400s  INFO  ... Auto-set build timeout to 2879s
884.345503700s  INFO  ... Auto-set test timeout to 587s
```

First real mutant (`src/paint.rs:788:21: replace + with * in union_of_quads`):

```
1956.264066900s DEBUG ... run{phase=Build}: process_status=Success elapsed=1071.7664566s
2176.937202300s DEBUG ... run{phase=Test}:  process_status=Success elapsed=220.3561974s
2179.096234400s DEBUG ... outcome=MissedMutant
```

That is **1071.77 s build + 220.36 s test = 1292.12 s ≈ 21.5 minutes per mutant**.
Serial extrapolation: 7166 × 1292.12 s ≈ 9.26 × 10^6 s ≈ **107 days** (≈105 days
using the rounded 21 min/mutant figure). This matches the earlier finding of
~21 min/mutant and ~105 days for unattended serial execution.

## 3. Executed evidence actually obtained (4 mutants, 3 caught)

**`mutants-out-shard1`** (1 mutant executed, 1 survivor found):

```
src/paint.rs:788:21: replace + with * in union_of_quads   -> MissedMutant
```
Debug log: build 1071.7664566 s, test 220.3561974 s (quoted above).

**`mutants-round2`** (3 mutants executed, 3 caught) — exact timings from
`mutants-round2/mutants.out/debug.log`:

| Mutant | Build | Test | Outcome |
|---|---|---|---|
| `src/core.rs:223:13: delete field a from struct Color expression in Color::with_alpha` | 95.170424 s | 43.6323706 s | CaughtMutant |
| `src/paint.rs:788:21: replace + with - in union_of_quads` | 66.3724385 s | 45.5214557 s | CaughtMutant |
| `src/paint.rs:788:21: replace + with * in union_of_quads` | 57.8892146 s | 37.289712 s | **CaughtMutant** |

The last row is the survivor from the earlier run: the added tests
(`tests/pure_logic_gates.rs`, `union_of_quads_single_glyph_probe_all_four_offset_additions`
and `union_of_quads_exact_offset_and_empty`) now kill it.

Additional partial scratch/parallel attempts (see §4) produced further
outcomes, but they are **not** a full score and are not claimed as coverage:
interrupted run `mutants-full/shard-01-interrupted-114` recorded 87 caught,
4 missed, 12 timeout, 11 unviable (114 mutants) before its `outcomes.json` was
corrupted by a forced kill; the detached restart recorded only a handful more
before being stopped under the resource throttle.

## 4. Tried-and-failed parallel / scratch approaches

1. **Scratch-copy listing works in principle.** `Cargo.toml` has no path
   dependencies (only `ab_glyph`, `rustybuzz`, `unicode-*`, `bytemuck`), so
   scratch copies are viable: `cargo mutants --no-config --list` → 7166.
2. **Scratch + `-j 4` smoke test.** First attempt failed immediately:
   `Failed to copy ... dep-graph.bin ... 磁盘空间不足 (os error 112)` —
   the scratch temp dir defaults to `C:\Users\GBZ\AppData\Local\Temp`, and C:
   had only 0.73 GB free. Redirecting `TMP/TEMP/TMPDIR` to E: made it run, but
   per-mutant builds were 68–242 s and results were still only ~27 mutants in
   44 minutes.
3. **Target-size optimisation.** `CARGO_PROFILE_TEST_DEBUG=0` shrank the seed
   target from 1225 MB / 4584 files to 203 MB / 906 files, but a plain robocopy
   of the old target took 629.2 s, showing the disk-I/O cost of per-copy target
   cloning on this machine.
4. **Full scratch run, `-j 8`, `CARGO_BUILD_JOBS=1`, `copy-target`, `copy-vcs`,
   `-t 900`.** It discovered all 7166 mutants, but builds routinely hit the
   600 s build timeout (`TIMEOUT ... in 600s build` / `601s` / `607s`), the
   machine sat at 100 % CPU with ~0.6–1.3 GB free RAM and ~46 concurrent cargo
   processes from sibling jobs, and throughput was ~1 mutant/minute
   (extrapolation ≈ 5 days). It was killed by a harness server restart
   (corrupting `outcomes.json`), relaunched as a detached process, and then
   **stopped under the resource-emergency throttle** with zero of this task's
   mutation processes left running (other repositories' mutation jobs, which
   are outside this task's ownership, were left untouched).
5. **Alternative rejected:** sharding `--in-place` across `N` copies of the
   repo is possible in principle, but with 7.65 GB RAM shared between many
   sibling agents it does not remove the per-mutant 21-minute build+test cost;
   it only trades it for more contention.

**Bottom line:** scratch mode is technically functional, but on this host it
does not deliver parallel completion within a feasible window, and the
repo-mandated `--in-place` mode is provably serial at ~21.5 min/mutant ≈ 107 days.
Full mutation testing is therefore **DEFERRED**, not passed.

## 5. Preserved work and final verification

- New test files kept: `tests/pure_geometry_filter_tests.rs` (20 tests),
  `tests/pure_logic_gates.rs` (35 tests), `tests/pure_pixels_nv12_tests.rs`
  (6 tests) — 61 new tests, 459 passing total (398 lib + 1 ignored, 20 + 35 + 6).
- Final verification command (isolated target, low debug info, single build job):

  ```
  CARGO_TARGET_DIR=E:\zephyra-workspace\tmp\verify-target \
  RUSTFLAGS='-C debuginfo=0' CARGO_BUILD_JOBS=1 \
  cargo test --all-features
  ```

  Result: **all test binaries ok, exit code 0**.
- `git status --short` shows no tracked source file modified; `git diff --stat`
  is empty. The only untracked source files are the three new test files
  (plus untracked mutation output directories/logs).
