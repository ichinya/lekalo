# ADR-0049: Pull-request OS matrix strategy and platform-specific gates

Date: 2026-12-20
Status: accepted for issue #195

## Context

Issue #195 asks whether the pull-request CI workflow (`.github/workflows/ci.yml`)
should reduce its three-OS matrix (`ubuntu-26.04`, `macos-latest`, `windows-latest`)
to lower PR turnaround time while preserving full three-OS verification on `main`
and release tags (`v*`).

When #195 was filed, the monolithic `build-test (windows-latest)` job took
56–67 minutes against 28–38 minutes on Ubuntu, dominating every PR. Since then,
two structural changes and four performance improvements have landed:

- `#233` split the monolithic platform job into eight independent lanes per OS
  (`build-debug`, `build-release`, `rust`, `rust-process`, `cli-core`, `docs`,
  `mcp`, `native-execution`) backed by verified runtime artifacts.
- `#194` added fail-closed PR path filtering (`scripts/ci-select-lanes.mjs`)
  and the single required `CI gate` aggregator, so narrow PRs (docs, examples,
  self-runtime, root npm deps) skip unrelated lanes completely.
- `#204`–`#208` reduced CLI execution time (including `-22%` to `-31%` on
  Windows `large` core commands via bounded parallelism and single-`canonicalize`
  alias checks).

To decide objectively among the three candidate options in #195, we audited the
live GitHub Actions history of `ci.yml` over the last 60 days
(`2026-10-22` to `2026-12-20`, 535 workflow runs: 293 `pull_request`, 204 `push`,
3 `workflow_dispatch`; 205 succeeded, 133 failed, 170 cancelled).

## Empirical 60-day CI audit

### 1. OS-specific failures (`2026-10-22` – `2026-12-20`)

Excluding the `CI gate` aggregator, the 133 failed runs break down as follows:

| Failure scope | Failed runs | Share of failed | PR | Push / dispatch | Ubuntu passed? |
| --- | ---: | ---: | ---: | ---: | --- |
| **Windows-only** | **16** | **12.0%** | 6 | 10 | Yes (16 / 16) |
| **macOS-only** | **8** | **6.0%** | 1 | 7 | Yes (8 / 8) |
| Ubuntu-only | 4 | 3.0% | — | — | No |
| Multi-OS (caught on Ubuntu too) | 69 | 51.9% | — | — | No |
| Non-OS (Rustfmt / Contracts / other) | 1 | 0.8% | — | — | N/A |
| Cancelled / failed before platform jobs | 35 | 26.3% | — | — | N/A |

Breakdown of the **16 Windows-only** and **8 macOS-only** failed runs by lane
(a run can fail in more than one lane):

| Lane | Windows-only runs | macOS-only runs | Typical defect / failure class |
| --- | ---: | ---: | --- |
| `platform/rust-process` | **9** | 1 | Windows CLI/process fixtures, 8.3 short paths, file-handle rename locks, watch/boundary deadlines, Job Objects |
| `platform/rust` | **4** | 1 | Platform-specific Rust unit tests (`project_fs`, SQLite quarantine/rename, confinement, runtime discovery) |
| `platform/cli-core` | **4** | 1 | Read-only watch native & poll probes (3 Windows runs), managed ownership/custody, public metrics CLI, AI lint |
| Pre-#233 monolithic `Build and test` | 1 | 5 | Watch probes (Win); docs replay (2), Rust tests, adapter-SDK vector parity, compiler custody (macOS) |
| `clippy`, `msrv`, `docs` (post-split), `mcp`, `native-execution` | **0** | **0** | Zero OS-only failures in 60 days |

### 2. Current per-lane and end-to-end durations (recent 25 full 3-OS PR runs)

| Metric / lane | `ubuntu-26.04` | `macos-latest` | `windows-latest` |
| --- | ---: | ---: | ---: |
| **End-to-end wall from run creation (median)** | **11.5 min** | **29.5 min** | **24.4 min** |
| `clippy` | 68 s | 122 s | 132 s |
| `msrv` (Rust 1.91.0) | 129 s | 217 s | 207 s |
| `platform/build-debug` | 95 s | 151 s | 183 s |
| `platform/build-release` | 300 s | 504 s | 577 s |
| `platform/rust` | 436 s (7.3 m) | 712 s (11.9 m) | **1 011 s (16.9 m)** |
| `platform/rust-process` | 230 s (3.8 m) | 442 s (7.4 m) | **1 267 s (21.1 m)** |
| `platform/cli-core` | 292 s (4.9 m) | 473 s (7.9 m) | **901 s (15.0 m)** |
| `platform/docs` | 37 s | 47 s | 91 s |
| `platform/mcp` | 30 s | 45 s | 66 s |
| `platform/native-execution` | 34 s | 36 s | 357 s (6.0 m) |

Key observations:

1. **Windows critical path is `rust-process` (21.1 min) + `rust` (16.9 min)** — the
   exact two lanes that caught **13 of 16** Windows-only failures.
2. **macOS end-to-end wall (29.5 min median) is driven by GitHub-hosted runner
   queueing**, not job runtime (its longest job is `rust` at 11.9 min, while 10
   concurrent macOS jobs per PR contend for hosted macOS capacity).
3. **Narrow PRs already bypass the 3-OS Rust/CLI build completely** via `#194`
   (e.g. docs-only PRs run only `platform/docs` + `CI gate` in ~2–4 min).

## Options evaluated

| Option | PR OS matrix | Est. full-PR wall | Est. narrow-PR wall | Windows/macOS defects missed pre-merge | Time to detect missed defects |
| --- | --- | ---: | ---: | --- | --- |
| **1. Reduced PR matrix (Linux full + Win/macOS Rust & platform-specific gates)** | Linux: all 8 lanes + Clippy/MSRV. Win/macOS: `rust`, `rust-process`, watch/path/confinement probes. `main` & tags: full 3-OS. | ~21–23 min (bounded by `windows/rust-process` = 21.1 min!) | 2–5 min (`#194`) | Moderate: drops pre-merge Windows `cli-core` (managed ownership, metrics, non-Rust CLI gates — 2 of 16 Win-only runs) and macOS `cli-core` (1 run), plus `native-execution` / `msrv` / `clippy` OS drift | Next `main` push (~25–30 min after merge — leaves `main` red) |
| **2. Linux-only PRs + label / Merge Queue for 3-OS** | PR: Linux only by default; full 3-OS on explicit label or Merge Queue, plus `main` & tags. | **~11.5 min** (unlabelled PR); ~34 min (labelled / queue) | 2–5 min (`#194`) | **High without Merge Queue** (all 6 PR-caught Win-only & 1 macOS-only failures slip to `main`); **Zero with Merge Queue** | Post-merge (~25–30 min, red `main`) without queue; pre-merge with queue |
| **3. Keep 3-OS on full PRs, optimize critical-path lanes & keep `#194` path filters (Chosen)** | PR: path-filtered via `#194`, 3-OS for code/contract/CI PRs. `main` & tags: full 3-OS. | 24–34 min today; **~15–18 min** after sharding `windows/rust-process` & trimming macOS job fan-out | 2–5 min (`#194`) | **Zero** — every OS defect class caught before merge | Caught pre-merge |

### Defect-class risk matrix by option

| Defect class | Option 1 | Option 2 (label-only) | Option 2 (Merge Queue) | Option 3 (Chosen) |
| --- | --- | --- | --- | --- |
| Path separators, drive prefixes, 8.3 short aliases, case folding | Caught pre-merge (`rust`/`rust-process`) | **Missed until `main`** | Caught in queue | Caught pre-merge |
| CRLF / line-ending drift in Node/CLI contract & doc gates | **Partially missed** (Node CLI gates move to `main`) | **Missed until `main`** | Caught in queue | Caught pre-merge |
| Windows open-handle / SQLite rename & quarantine locks | Caught pre-merge (`rust`/`rust-process`) | **Missed until `main`** | Caught in queue | Caught pre-merge |
| Windows Job Objects / AppContainer & Linux AppArmor/bwrap confinement | Caught pre-merge | **Missed until `main`** (Win) | Caught in queue | Caught pre-merge |
| Native file-watcher probes (`watch` native & poll on NTFS/FSEvents) | Caught only if kept in `cli-core` or duplicated | **Missed until `main`** | Caught in queue | Caught pre-merge |
| Windows/macOS release binary packaging & native execution | **Missed until `main`** | **Missed until `main`** | Caught in queue | Caught pre-merge |

### Mandatory platform-specific gates on PRs

Regardless of future CI tuning, the following gates exercise OS-specific kernel
and filesystem semantics and **must remain mandatory before merge on all three
target operating systems** whenever Rust code, contracts, or CI scripts change:

1. **Filesystem & path-safety semantics** (`lekalo-kernel` `project_fs` tests,
   `cli_suite` path/alias/CRLF tests): 8.3 short-name alias rejection,
   reparse-point refusal, case-sensitivity enforcement, symlink confinement.
2. **Process confinement & sandbox qualification**:
   - Linux: `unix_confined_*` (bubblewrap / AppArmor), `linux-confinement.yml`.
   - Windows: Job Object / AppContainer containment, handle inheritance,
     `rust-process` boundary fixtures.
   - macOS: POSIX `openat(O_NOFOLLOW)` / `rust-process` confinement fixtures.
3. **File locking, atomic rename, and cache quarantine** (`cache::tests`,
   `cli_suite::cache`, `cli_suite::timings`): Windows refuses renaming open
   SQLite handles; Unix permits unlinking open files.
4. **Watch native & poll probes** (`test-watch-cli.mjs` and `rust-process`
   watch fixtures): NTFS `ReadDirectoryChangesW` vs macOS FSEvents vs Linux
   `inotify` coalescing and latency budgets.
5. **Deterministic multi-thread execution** (`cli_suite::parallel_determinism`):
   Windows 1 MiB default thread stack vs explicit bounded worker stack.

## Decision

Adopt **Option 3 (keep the three-OS PR matrix for code/contract/CI PRs, paired
with `#194` PR path filtering and targeted lane optimization)**, while keeping
full three-OS verification mandatory on `main` and all release (`v*`) tags:

1. **Why Option 1 is rejected**: `windows-latest / rust-process` (21.1 min) and
   `windows-latest / rust` (16.9 min) are mandatory in Option 1 because they
   caught 13 of 16 Windows-only failures, yet they already constitute 86% of
   Windows PR wall time (21.1 / 24.4 min). Dropping the remaining Windows/macOS
   lanes saves only ~3 minutes of Windows wall clock while introducing a
   post-merge red-`main` gap for `cli-core` (4 Windows-only + 1 macOS-only
   failures in 60 days) and breaking the verified 3-OS `platform-gates.json`
   contract.
2. **Why Option 2 (label-only) is rejected today**: Without a GitHub Merge Queue
   enforcing 3-OS verification prior to landing, 16 Windows-only and 8 macOS-only
   failures over 60 days show unacceptable red-`main` risk. If the repository
   later enables GitHub Merge Queue on `main`, Option 2 **with Merge Queue** is
   the pre-approved evolution path (giving ~11.5 min PR feedback with zero
   red-`main` regressions).
3. **Concrete speed roadmap under Option 3** (preserving 100% pre-merge OS
   coverage):
   - Narrow PRs already complete in 2–5 minutes via `#194` path filters.
   - Shard `windows-latest / rust-process` (currently 21.1 min median) into two
     balanced process lanes to drop Windows wall time from ~24 min to ~14–16 min.
   - Reduce hosted macOS runner queue pressure by avoiding unnecessary job
     fan-out on macOS (e.g., consolidating lightweight `docs` + `mcp` jobs once
     `platform-gates.json` is next revised) and continuing CLI/adapter startup
     optimizations identified by `#203` (`verify.adapter` / `scan.adapter_exchange`).
4. **Non-negotiable invariant**: `push` to `main`, `workflow_dispatch`, and
   `release.yml` (`refs/tags/v*`) always execute the full three-OS matrix.

## Consequences

- No weakening of pre-merge platform safety: `.github/workflows/ci.yml`,
  `.github/workflows/ci-platform.yml`, `.github/workflows/release.yml`, and
  `.github/ci/platform-gates.json` retain full three-OS verification for all
  code/contract/CI PRs, `main`, and releases.
- Future CI speedups target the real measured bottlenecks (`windows/rust-process`
  sharding, macOS runner fan-out, and Windows child-process/adapter overhead
  surfaced by `#203`) instead of trading away pre-merge Windows/macOS coverage.
- Re-evaluating Option 2 requires GitHub Merge Queue to be active on `main` so
  untested OS legs can never land on `main`.
