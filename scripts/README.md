# Maintenance scripts

Platform CI uses [the Rust runtime handoff](ci/runtime_artifacts.rs) to package
and verify the debug/release CLI files, the watch test adapters and driver,
and the orchestration and TypeScript scan adapters on Linux, Windows and macOS. Its manifest binds source/run/producer attempt,
OS/architecture/runner label/hosted `ImageOS` family/profile and every file's
size and SHA-256. Verification
rejects unknown files, unsafe paths, symlinks and missing or mismatched data
before installing anything. Executable permissions are restored afterwards.
The debug handoff includes the watch test adapters and driver.

To run the watch CLI probes locally, build the test adapters alongside a
debug CLI and run the checks from the repository root.

```sh
cargo build -p lekalo-cli --bin lekalo --locked
cargo build --manifest-path tests/fixtures/target-protocol/fake-adapter/Cargo.toml --bin watch-adapter --bin watch-selective-adapter --bin orchestration-adapter --bin typescript-scan-adapter --target-dir target/test-fixtures --locked
cargo build --manifest-path tests/fixtures/target-protocol/fake-adapter/Cargo.toml --bin watch-cli-probe --features watch-contract-probes --target-dir target/test-fixtures --locked
./target/test-fixtures/debug/watch-cli-probe platform
./target/test-fixtures/debug/watch-cli-probe boundaries
./target/test-fixtures/debug/watch-cli-probe faults
./target/test-fixtures/debug/watch-cli-probe successor
./target/test-fixtures/debug/watch-cli-probe equivalence
./target/test-fixtures/debug/watch-cli-probe consumers
```

[ci-platform](ci/platform_ci.rs) checks the reusable job graph,
runtime handoff, path-filter lane routing, `ci-gate` aggregator, original gate
inventory and unchanged event/release policies.
[The Rust lane selector](ci/select_lanes.rs) computes affected areas on pull
requests (fail-closed to a full run for unclassified paths or non-PR events)
and verifies every selected lane in `ci-gate`.
[workflow.rs](ci/workflow.rs) reads the repository's strict block
layout and complete setup-step aliases; actionlint validates the YAML itself.
Run `cargo test --manifest-path scripts/ci/Cargo.toml --locked` for the lane policy and runtime handoff.
Run `cargo test --manifest-path scripts/ci/Cargo.toml --locked --bin ci-platform`
for the handoff, lane-selection and negative graph controls. The reviewed
transitions in [platform-transitions.json](../.github/ci/platform-transitions.json)
map current workflows to the frozen inventory. See the [contributor guide](../docs/contributing.md#platform-ci-lanes)
for owners, prerequisites, cache separation and rerun procedure. The Linux/x64
Contracts producer also packages the privacy checker for its contract gates.

[The Rust test runner](ci/rust_tests.rs) partitions tests into independent
`--lane=core` and `--lane=process` jobs. The latter owns CLI tests and the bounded
Windows watch/boundary fixtures; qualifications stay in the former. Use
`--check-coverage` across all lanes to detect omitted or repeated cases.
The Rust privacy runtime gates reuse the verified debug handoff in CI.
Run `cargo test --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates foundation_privacy_runtime::tests`
to check debug-only selection in CI and the standalone release fallback.

The [Rust Change contract gates](contracts/change.rs) drive the provisioned CLI
through planning, application, replay and refusal cases. Boon validates checked-in
schemas independently of the CLI. Run a gate against the debug artifact or set
`LEKALO_BIN` to an absolute executable path. The `bindings` gate uses the
pinned TypeScript sources installed by the external fixture provisioner.
The `ownership` gate uses the pinned TypeScript renderer from `LEKALO_SERVICES`.
The `query-transport-bindings` gate uses the CI-built `orchestration-adapter`
fixture. Set `LEKALO_ORCHESTRATION_FIXTURE` to use an alternate build.

```sh
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin change-contract-gates -- defaults
```

Verify the versioned ownership schemas with `ownership-contracts`. Append
`--write` to regenerate the published schema files.

Regenerate Module API goldens with the built CLI and
`cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- module-api-fixtures --write`.
Run the boundary suite with
`cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- module-api-gate --check`.
Seal the two independently authored mapping examples with
`cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- module-mapping-fixtures --write`.
Verify the ten Adoption schemas with
`cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- adoption --check`.
The same command with `--write` publishes the reviewed shapes in [the Adoption schema declarations](contracts/adoption_schema_shapes.json).
Run `cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- adoption-gate --check`
to check the registry and exercise Adoption against the built CLI and scanner.

Scripts here are maintained repository tools. Use [contributing](../docs/contributing.md) for setup and check selection. This page inventories script roles. A fixture writer may be required even when CI invokes only its verifier.

| Family | Purpose and entry points |
| --- | --- |
| Verifiers | `test-*.mjs`, `check-*.mjs` and [golden-fixture-gates](contracts/golden_fixture_gates.rs); required invocations and prerequisites are in [CI](../.github/workflows/ci.yml) and their owning reference pages. |
| Documentation | [docs-maintenance](contracts/docs_maintenance.rs) verifies ownership and replays examples. Both modes accept `--static` for prose maintenance. Runtime replay needs the matching built CLI and lane dependencies. |
| Documentation writer | [docs-maintenance](contracts/docs_maintenance.rs) with `--write` refreshes the ownership inventory and CLI index from the matching built CLI. See [the contributor commands](../docs/contributing.md#documentation-changes). |
| Fixture and contract writers | `gen-*.mjs`, `regen-*.mjs`, and [golden-fixture-gates](contracts/golden_fixture_gates.rs). Check each tool's arguments, versions, output paths and provenance before writing. |
| Shared helpers | `lib/`, [registry-union.mjs](registry-union.mjs) and [model fixture manifest](model-fixture-manifest.json). |
| Benchmarks and integrations | [Search benchmark](contracts/foundation_search_bench.rs), [ci-perf-benchmark](ci/perf_benchmark.rs), [ci-parallel-benchmark](ci/parallel_benchmark.rs), [ci-perf-report](ci/perf_report.rs), [benchmark-ai-workspace-context.mjs](benchmark-ai-workspace-context.mjs), [lekalo-ai-workspace-hook](contracts/ai_workspace_hook.rs) and [pilot-brownfield-ts.mjs](pilot-brownfield-ts.mjs); use the owning reference's declared scope. |
| Release tooling | [Rust release helper](ci/release.rs), [release tests](ci/release_test.rs) and [release maintainer guide](../docs/releasing.md). |
| CI artifact handoff | [ci-contracts-cli](ci/contracts_cli.rs) packages and verifies the Contracts Linux CLI, privacy checker and services against the checkout SHA and content digests. `prepare <directory> --strip` strips the staged copies before hashing. The [handoff tests](ci/contracts_cli_test.rs) exercise matching and invalid artifacts, including real Linux executables. |

Do not use fixture generators as a way to make failing gates pass. Keep committed schemas, goldens and manifests as reviewed inputs. Runtime output, logs, per-run reviews and temporary helper scripts belong under ignored `target/`, outside public fixture trees.

Run the parallel scaling benchmark against a built checkout binary:

```sh
cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-parallel-benchmark -- --bin target/release/lekalo --sizes 1k --iterations 1
```

The default run covers both size profiles and 1, 2, 4 and 8 threads.
Use `--out-json` and `--out-md` to write the reports to files.

The [reference-project quickstart](../examples/README.md) owns `test-reference-projects.mjs` (static pins or real HTTP/PostgreSQL), `test-reference-model.mjs` (production CLI and standalone exports), `test-reference-contract.mjs` (actual maintained reference bindings and drift refusals), `materialize-reference-project.mjs` (explicit new-directory export) and `update-reference-projects.mjs` (explicit reviewed source/adapter lock writer). Provision application dependencies and the isolated database before verification; verifiers never run the updater or installers.

The four `reserve-030/031/032/040-regen.mjs` recipes were one-time migrations pinned to obsolete product binaries; they were removed from the current checkout. Their historical implementations remain in [Git history](https://github.com/ichinya/lekalo/tree/f1876ebca20a260b8a300d6bcde7bc8561977567/scripts). They are not a current release or suite-wide regeneration path.
