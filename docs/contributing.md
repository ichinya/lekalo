# Contributor guide

Run commands on this page from the repository root. Use the source revision and lockfiles you intend to verify. Install release binaries through the separate [installation guide](releases.md).

## Build from source

Install Git, Rust/Cargo and the platform's native C/C++ linker toolchain. The workspace minimum Rust version is `1.91.0`; CI checks it separately from stable Rust. On Windows, use the MSVC Rust target, Visual Studio C++ Build Tools and the Windows SDK. Contributor JavaScript gates use Node **24**.

```sh
cargo build -p lekalo-cli --locked
```

The binary is `target/debug/lekalo` on Linux/macOS or `target/debug/lekalo.exe` on Windows. Add the **absolute** `target/debug` directory to your current process's PATH before entering a fixture. Otherwise use the absolute executable path; a relative build path stops working when you change directories.

`--locked` preserves `Cargo.lock`; it may still download dependencies. Provision the cache before an offline run:

```sh
cargo fetch --locked
cargo build -p lekalo-cli --locked --offline
```

Cargo's [manifest options](https://doc.rust-lang.org/cargo/commands/cargo-build.html#manifest-options) distinguish locking from network isolation. Do not update lockfiles to make a verification command pass.

## Choose checks for the change

| Change | Starting checks | Prerequisites |
| --- | --- | --- |
| Prose or links | Documentation static checks below | Node 24 |
| Commands, schemas or protocols | Matching CLI, live ownership check and affected contract/runtime gates | Exact gate dependencies |
| Rust behavior | Targeted test, then required workspace checks | Rust and native linker |
| Adapter behavior | Adapter build, contract and host-conformance gates | Adapter locks and declared language toolchains |
| Native tutorial or database behavior | Its planner/MySQL/native lane | Fixture locks, PHP/Composer, database or pinned tools for that lane |

[CI](../.github/workflows/ci.yml) owns the executable matrix and toolchain pins. A portable documentation run does not qualify native planner execution, MySQL persistence, macOS behavior or another adapter.

Automatic branch checks run on pull requests and pushes to `main`. A push to a
feature branch does not start a second copy of its PR checks. To check a branch
before opening a PR, select the workflow and branch under **Actions → Run workflow**.
The workflow must already be available on the default branch for manual dispatch.

| Event | Workflows |
| --- | --- |
| Pull request opened, reopened or updated | CI, Audit, MCP Unit and Reference projects; Linux confinement when its path filters match |
| Push to `main` | The same workflows, retaining Linux confinement's path filters |
| Push of a `v*` tag | CI, Audit, MCP Unit and Linux confinement, including the CI release-version guard |
| Manual dispatch | The selected workflow on the selected branch or tag |
| Weekly schedule | Audit |

Tag pushes do not use path filters. Reference projects has no automatic tag
trigger; release asset builds use the separate Release binaries workflow.
Fork PRs retain their GitHub-hosted runner routing and existing approval rules.

### Check Lekalo's own runtime contracts

The root `lekalo.yaml` selects the installed `lekalo-rust-check` executable and
the repository's [runtime protocol rules](../lekalo/rules/runtime-protocol/rules.json)
for `crates/lekalo-core/src/runtime`. Install the native checker from
[lekalo-rust](https://github.com/ichinya/lekalo-rust), put it on PATH, and run
from the repository root:

```sh
lekalo runtime lock
lekalo validate --strict
```

The lock pins the native checker executable and the local rules. Regenerate it
after replacing either input. Validation runs offline with the normal confined
process protocol. The checker uses native Tree-sitter and needs no Node
interpreter.

The Rust rule checks that the typed response envelope and check result both
reject unknown fields. The external runtime CI lane builds the pinned checker
and verifies the real source with a PATH containing only that checker. The same
gate verifies that removing either constraint makes validation fail. The
external runtime process tests also exercise source digests, wrong request
identities, unknown response fields and incomplete facts.

### Platform CI lanes

The local [platform workflow](../.github/workflows/ci-platform.yml) is called
once per Ubuntu 26.04, Windows and macOS image. Each call starts `build-debug`,
`build-release`, `rust` and `rust-process` independently. Debug consumers need only their own
OS's `build-debug`; `native-execution` needs only `build-release`.

| Owner | Gates and prerequisites |
| --- | --- |
| `cli-core` | Domain/governance, watch/search, privacy, goldens and CI reports; Node, PHP/Composer, planner vendor, compiler bundle and confinement |
| `node-typescript` | Adapters, scanner, framework bindings, generation, TypeScript native example and brownfield pilot; Node, PHP, compiler bundle and confinement |
| `php-laravel` | PHP, Laravel, task-links, planner and Node/PHP scenario parity; Node, PHP/Composer, planner vendor, compiler bundle and confinement |
| `python` | Standalone Rust adapter build/test, protocol, observed/public scan and FastAPI; Rust, Node, Python, compiler bundle and confinement |
| `sdk` | Client/adapter SDK, vectors, Go smoke, conformance and extracted packages; Rust, Go, Node, PHP, compiler bundle and confinement |
| `docs` | Portable and Laravel/Vue replay; Node, PHP/Composer, Go/gofmt, planner vendor, pinned Vue/TypeScript, compiler bundle and confinement |
| `mcp` | Stdio, real host SDK and installed extension; Node and pinned host/extension packages |
| `rust` | Core Rust groups and existing qualifications; Rust, Node, PHP, Go, planner vendor, compiler bundle and confinement |
| `rust-process` | CLI tests and Windows watch/boundary process fixtures, run sequentially by group; same test prerequisites as `rust`, on an independent runner |
| `native-execution` | Native plans, Node workspace tools and MVP workflow; release CLI, Node, compiler bundle and confinement |

The frozen [gate inventory](../.github/ci/platform-gates.json) retains the exact
baseline arguments, env, conditions, budgets and artifact settings.
`cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-platform` checks that each gate has one owner and
that event/fork, lane routing, `ci-gate`, unrelated jobs and release policies
remain intact. Common setup steps use YAML anchors; each job still provisions
its own directories.

### Pull request path filters and CI gate

On pull requests, the `changes` job runs the [Rust lane selector](../scripts/ci/select_lanes.rs)
over `git diff --name-only -z --no-renames HEAD^1 HEAD` (against the synthetic
merge commit fetched with `fetch-depth: 2`) and enables only the affected lanes.
Filtering is disabled on pushes to `main`, release tags (`refs/tags/v*`), and
`workflow_dispatch`: those events always run every lane. Any unavailable diff,
empty diff, unsafe path, or unclassified path fails closed to a full run.

| Area | Matched paths | Selected lanes on PR |
| --- | --- | --- |
| `docs` | `docs/**`, `README.md`, `adapters/php-laravel/README.md`, `adapters/php-laravel/THIRD_PARTY_NOTICES.md`, `scripts/README.md`, `examples/README.md`, `examples/brownfield-hono-drizzle-mysql/README.md`, `tests/fixtures/docs/**` | `platform` (`build-debug` + `docs` on Linux, macOS, Windows) |
| `examples-reference` | `examples/compose.yaml`, `examples/extraction.compose.yaml`, `examples/planner-shared/**`, `examples/reference-projects.lock.json` | `platform` (`build-debug` + `docs`) |
| `examples-mcp` | `examples/mcp/**` | `contracts-rust`, `contracts`, `platform` (`build-debug` + `mcp`) |
| `self-runtime` | `lekalo.yaml`, `lekalo/**` | `contracts-rust`, `runtime-packages` |
| `npm-deps` | `package.json`, `package-lock.json` | `contracts-rust`, `contracts` |
| `crates`, `contracts`, `external-tools`, `scripts`, `tests`, `ci`, `repo-config` | `crates/**`, `Cargo.toml`, `Cargo.lock`, `contracts/**`, `external-tools.lock.json`, `scripts/**`, `tests/**`, `.github/**`, `.gitattributes`, `.gitignore`, `.gitguardian.yaml` | Full matrix (all lanes) |
| `unclassified` (default) | Any other or unknown path | Full matrix (fail-closed) |

Multiple touched areas take the union of their selected lanes. Extracted
language adapters (`lekalo-typescript`, `lekalo-php-laravel`, `lekalo-python`,
`lekalo-adapter-sdk`) maintain their own Dependabot and adapter CI workflows in
their satellite repositories; root npm Dependabot PRs (`package.json`,
`package-lock.json`) run only `contracts-rust` and `contracts`.

The final `CI gate` (`ci-gate`) job depends on every other job in
[ci.yml](../.github/workflows/ci.yml) with `if: always()` and invokes
`cargo run --manifest-path scripts/ci/Cargo.toml --locked -- --verify-gate`. It serves as the single
required status check for branch protection: unselected lanes ending as
`skipped` pass, while any `failure`, `cancelled` job, failed `changes` step,
or selected lane ending as `skipped` fails the gate. Verify the matrix and
guard tests locally with:

```sh
cargo test --manifest-path scripts/ci/Cargo.toml --locked
cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-platform
```

Runtime artifacts contain the CLI and the pinned external service executables.
Debug artifacts also include the native watch and orchestration fixtures.
Consumer jobs build the verifier from the checkout with Cargo before installing
the executables. The manifest binds the checkout SHA, workflow run, producer
attempt, OS, architecture, runner label, hosted `ImageOS` family, profile,
byte sizes and SHA-256 digests. A rolling label moving to another image family
requires a new producer; patch updates within that family remain compatible.
Runtime uploads use compression level 6 to reduce storage and repeated download
traffic while preserving the executable bytes. GitHub retains the build
handoff artifacts for three days.
Consumers download by producer output artifact ID and validate every file
before installing executables. A missing or unsuitable artifact fails the job;
privacy, brownfield and SDK gates cannot hide it with a Cargo fallback in CI.
Standalone local invocations retain their build fallback.
Both privacy runtime gates reuse that debug CLI without invoking Cargo; a
missing debug executable fails even if a release binary is present.

Rust builds its own test targets independently. Python retains its standalone
adapter builds; SDK retains production-oracle, fresh-template and extracted
package builds. These test builds are intentionally separate from the shared
runtime producers. Cargo caches have separate lane keys; SDK/Python cache only
outside the target directory. Restore those caches before installing the verified
host CLI: a partial cache match can still prune `target` even with target caching
disabled. The workflow guard rejects cache restoration after runtime installation.
No full Cargo target or Rust test executable is transferred.
The two Rust lanes compile their own workspace/test prerequisites and use
separate Cargo cache keys. This is test compilation, not an additional runtime
publisher. Neither Rust lane waits for producers or for the other Rust lane.

For a consumer-only rerun within three days, rerun the individual job and retain
the successful producer's artifact ID, manifest digest and producer attempt.
Do not derive an artifact name from the consumer's current `run_attempt`.
Rerunning a producer creates a new attempt-qualified artifact; dependent jobs
use its new outputs. Expired artifacts require rerunning the producer. Check
the actual CI result after either operation: local handoff tests do not attest
GitHub's rerun scheduling. Compatible `lekalo-ci-reports-*` and
`native-acceptance-*` report prefixes and failure cleanup are retained.

Measure Windows CI from workflow creation through the last mandatory Windows
job, including queue, setup, transfer and post steps. Record full workflow
wall-clock and other OS results separately; execution times of parallel jobs
must not be added together or substituted for that measurement. See
[ADR-0049](adr/0049-ci-pr-os-matrix.md) for the 60-day OS-specific failure audit,
mandatory platform-specific PR gates, and the decision to preserve the three-OS
matrix on code PRs, `main`, and releases alongside `#194` path filtering.

For the Rust workspace:

```sh
cargo test --workspace --locked
```

Add `--offline` only after required dependencies are available. Record the source revision, failures, ignored tests and unavailable prerequisites. A process exiting successfully does not prove its skipped paths ran.

CI runs the root Rust workspace as non-overlapping groups. The dedicated Unix
confinement, Unix transport and adapter containment steps retain their existing
platform conditions, serial execution and time limits. The remaining groups are
selected by the [Rust test runner](../scripts/ci/rust_tests.rs) from Cargo metadata. The historical
`core-lib` group runs kernel unit tests, `workflows-lib` runs workflow and
analysis unit tests, and `services-lib` runs the public API and service unit
tests. Each library has its own doctest group.
The plan also covers CLI defaults, integration targets and examples. New integration
targets are included automatically; unclassified workspace members, target kinds
or conditional targets fail instead of silently losing coverage.

On Windows, `rust-process` runs the CLI suite followed by three groups that
start child processes. The watch and boundary groups use two test threads.
The native verifier runs by its exact test name in a separate invocation, so
the parallel kernel library suite cannot delay the verifier and its child on
the same runner. All three groups keep their existing deadlines and assertions.
The coverage check requires the verifier to select exactly one case and
compares the combined groups with the complete workspace test listing.

Run `cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-rust-tests -- --plan` to inspect group ownership.
Use `--check-coverage` in place of `--plan` to compare the complete
workspace test listing with the combined groups, including qualification.
The latter compiles test targets but only lists their cases. Running the script
without an option executes only the remaining groups; it does not replace the
three dedicated qualification steps. Local `cargo test --workspace --locked`
still runs the complete default suite directly.
CI uses `--lane=core` in `rust` and `--lane=process` in `rust-process`.
`--plan` may be combined with a lane to inspect its ownership. Coverage checks
must include all lanes: `--check-coverage` refuses a partial lane. Unit controls
check that the two lanes cover each group exactly once and propagate failures.

Only failure diagnostics may repeat a root test group. The Unix transport
test's child watchdog processes and tests of SDK packages extracted into fresh
projects are intentional scenarios, not duplicate CI groups. Release-native
gates continue to use the release CLI; direct debug-CLI conformance calls do not
set a global `LEKALO_BIN`. Run the local Unix/WSL compile gate with
`cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-unix-compile`.
CI compiles the Unix code paths natively on Linux and macOS.

CI disables dev/test debug symbols to avoid producing large PDBs for every
Windows test executable. Debug assertions and integer overflow checks remain
enabled explicitly; release settings are unaffected. Local builds keep their
normal debugging information unless the same `CARGO_PROFILE_DEV_DEBUG=0` and
`CARGO_PROFILE_TEST_DEBUG=0` environment settings are selected. The SDK vector
gate logs its existing phase trace in CI so a long build or lifecycle probe is
visible without changing its fresh-target builds, corpus or time limits.

The release CLI and production native gates run in the independent
`native-execution` job on the same three OS images. That lane provisions its
own Node compiler, Ajv and Linux confinement prerequisites; it retains the
same `native-acceptance-*` artifacts and cleanup. Ordinary debug-CLI gates no
longer wait for the release build. All gate commands and budgets are retained;
this split does not claim that the complete CI now meets a time target.

Contracts builds the workspace CLI once in `contracts-rust`. The four
`target_protocol_conformance` unit tests run in the ordinary `core-lib` group
on Linux, Windows and macOS; the producer does not compile that unit-test
executable a second time. Both Node 18 and Node 24 consumers receive that run's
Linux/x64 CLI artifact. Preparation uses `--strip` to remove unneeded symbols
from the artifact copy only; Cargo's original executable is unchanged. The
manifest records the copied executable after stripping. Before executing
probes, [ci-contracts-cli](../scripts/ci/contracts_cli.rs) checks the checkout
SHA, Linux/x64 runtime, executable sizes and SHA-256 digests, then restores
execute permissions. Consumers build this verifier from the checkout with
Cargo. SDK oracle builds and release-native gates use their own executables.

The producer writes the handoff under `RUNNER_TEMP` so restored Cargo entries
cannot replay an artifact from a different checkout.

Linux jobs that can use the private `videos5-lekalo` pool use GitHub-hosted
Ubuntu by default. Set the repository Actions variable `LEKALO_USE_SELF_HOSTED`
to `true` only while the private pool is online. Fork pull requests always use
GitHub-hosted runners. The Contracts producer and its consumers use the same
runner pool. A workflow already queued for an unavailable runner needs a new run.

On trusted self-hosted workers, the producer uses the stable toolchain already
installed in the runner image, logs its Rust/Cargo versions and fails if it is
missing. It does not update or auto-install a compiler during artifact creation.
The ordinary three-OS build/test and Clippy jobs still select current stable;
MSRV stays separate. Hosted producers, including fork PRs, retain their stable
installer. Updating the trusted image remains the runner maintenance operation.

On trusted self-hosted workers only, the producer keeps its Cargo target under
the worker's persistent `_work/.lekalo-contracts-target` directory, outside
the checkout cleaned by Actions. Cargo still checks freshness on every run;
no source timestamps or compiler fingerprints are bypassed. Hosted fork jobs
use their normal Rust cache and the same producer/consumer checks. See the
[runner maintenance notes](../.github/runners/videos5/README.md) for resource
limits and the distinction between dependency and build caches.

## Documentation changes

For prose and metadata validation without executing examples:

```sh
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin docs-maintenance -- --static
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin docs-maintenance -- examples --static
```

Ownership checks validate reference owners, source digests and required page links. Example checks compare displayed commands, fixtures and outcomes with [the replay registry](../tests/fixtures/docs/examples.json). Static mode does not run those commands.

After building the matching CLI, verify live help and run the affected replay lane:

```sh
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin docs-maintenance
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin docs-maintenance -- examples --lane portable
```

The portable replay requires the dependencies listed in its CI job. The planner and MySQL tutorial sections list their setup commands. The registry's `sourceProduct` records the original example corpus, not the current product or a new execution result.

When commands, schemas or protocols change, explicitly refresh from the newly built CLI, review the diff and rerun verification:

```sh
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin docs-maintenance -- --write
```

Do not run the writer with an old binary. Prose-only edits need no regeneration. [Documentation maintenance](README.md#documentation-maintenance) defines page responsibilities; [script maintenance](../scripts/README.md) distinguishes writers from verifiers.

## Dependencies and generated files

Runtime and integration source ownership and snapshot updates are documented in
[External implementation ownership](external-packages.md). Edit the owning
package repository, then update the pinned dependency; do not edit snapshot files.

Provision dependencies before gates. The root `package-lock.json` pins Ajv for checks needing only that package:

```sh
npm ci --ignore-scripts --no-audit --no-fund
```

[`npm ci`](https://docs.npmjs.com/cli/commands/npm-ci) requires a matching
lockfile, recreates `node_modules` and does not update package manifests or
the lock. This setup suppresses install scripts; later explicit test/build
commands are separate operations.

Adapter and native fixture locks have separate dependency sets; follow their owner and CI setup. Before scanner/lint or workspace integration tests, provision the [TypeScript 7 runtime bundle](https://github.com/ichinya/lekalo-typescript/blob/main/docs/typescript-native-runtime.md#provisioning-and-distribution). Root dependencies do not satisfy every fixture. If dependencies are provisioned externally, set `NODE_PATH` to the absolute installed `node_modules` directory: `export NODE_PATH=/absolute/path/node_modules` in Bash, or `$env:NODE_PATH = 'C:\absolute\path\node_modules'` in PowerShell. Do not copy Bash assignment syntax into PowerShell.

Keep build output, installed dependencies and temporary execution material under ignored homes such as `target/` and `node_modules/`. Published contracts, reviewed goldens and provenance manifests remain tracked inputs. Run generators as explicit authoring operations and review their bytes, hashes and controls.

## External integration services

Before running adoption, requirements or trace integration tests, provision and build the pinned standalone services and set `LEKALO_SERVICES` as shown in [external services](external-services.md#development-and-ci). Their implementation is not compiled into the host.

## Performance timing traces

Set `LEKALO_TIMINGS=1` to emit a single `lekalo.timings/v1` JSON phase-breakdown record to `stderr`, or set `LEKALO_TIMINGS_FILE=<path>` to write that record to a file without mixing it with stderr diagnostics. Tracing is disabled by default and never modifies `stdout`, exit codes, or SQLite cache contents.

The [Perf Baseline](../.github/workflows/perf-baseline.yml) workflow measures
`load`, `validate`, `inspect`, `impact`, `context`, `scan`, and `verify`
on the shared planner example, the inspect fixture, and a synthetic
project with 20 modules and 141 YAML files. Run it locally with the
release CLI and native benchmark adapters:

```sh
cargo build --release -p lekalo-cli --bin lekalo --locked
cargo build --manifest-path tests/fixtures/target-protocol/fake-adapter/Cargo.toml --bin orchestration-adapter --bin typescript-scan-adapter --target-dir target/test-fixtures --locked
cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-perf-benchmark
```

The workflow compares per-OS reports with the previous `main` run.
Reports record the native scan fixture in `environment.scan_adapter`.
Scan latency comparisons across the migration include the change of
adapter runtime from Node.js to Rust.

Build the adapter fixture used by `verify` before running the baseline locally.

```sh
cargo build --manifest-path tests/fixtures/target-protocol/fake-adapter/Cargo.toml --bin orchestration-adapter --target-dir target/test-fixtures --locked
```

### Bounded parallelism (`LEKALO_JOBS`)

File-independent stages (wave-bounded model reads, YAML parsing/decoding, Phase 8 symbol normalization, cache hashing/snapshot codec, and observed source fingerprinting) scale automatically up to `min(available_parallelism, 8)` worker threads when a project crosses per-stage size thresholds, while preserving byte-identical output and diagnostic ordering. Set `LEKALO_JOBS=<N>` (or alias `LEKALO_THREADS=<N>`, clamped to `1..=16`, e.g. `LEKALO_JOBS=1` for strictly single-threaded execution) to bound worker count explicitly. Under tight `RLIMIT_NPROC` / confined environments, failed thread spawns degrade cleanly to the calling thread.
