# Greenfield planner: Laravel backend and Vue frontend

Status: **Implemented** synthetic contracted planner slice; browser execution and automatic screen generation are **Planned**, not demonstrated. Owner: planner fixture maintainers. [#114](https://github.com/ichinya/lekalo/issues/114), [Laravel/Vue ADR](adr/0047-laravel-vue-pilot-path.md), [no screen/view IR ADR](adr/0046-no-screen-view-ir-kind.md).

The `greenfield-consumer` is fictional. Reuse the committed target-neutral planner Model and contracts, a generated/checked API client and a maintained Vue screen. No real application clone or private data is needed. Start with [minimal bootstrap](project-layout.md#minimal-project), then use the documented synthetic corpus for the complete planner slice; the empty initial Model is not silently presented as that larger fixture.

## Contract the planner (C)

From the repository root, run `cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --provision` to install the pinned TypeScript project manifest and test inputs before copying the tutorial project.

Working root: [tests/fixtures/docs/contracted-module](../tests/fixtures/docs/contracted-module). Copy this synthetic tutorial variant into a disposable directory named `contract-planner` and enter that copy's root, which contains `lekalo/project.yaml`, `declarations/initial.json` and `test/native.test.mjs`. With the built `lekalo` on PATH and Node 24, execute every command in [contract one module](adoption.md#contract-one-module) from that root: update the declaration, run the two maintained-code tests, check the missing coverage, attach their IDs, then check clean conformance. The first check deliberately exits **1/stderr** with two `contracted.coverage-missing` findings; running tests alone does not attach evidence. The final check exits **0/stdout**.

The variant omits the original corpus's deliberately unimplemented count query and absent generated support artifact. Its conformance example proves declared shape/effects, exact fingerprints and attached coverage presence; it does not establish Laravel production behavior. Laravel/Eloquent/Vue concepts stay in target configuration/native artifacts.

## Inspect the planner (D)

Working root: [tests/fixtures/contracted/planner-slice](../tests/fixtures/contracted/planner-slice). Switch to a **second fresh disposable copy**, named `inspect-planner`, of this original projection corpus and enter its root containing `lekalo/project.yaml`. Execute the three commands in [projection example](architecture.md#projection-example) there. Keep the step C copy separate; do not overlay fixtures or transfer its contracted registry.

The original contains the unimplemented `planner.count_focused` query, an absent declared support artifact and no `test/native.test.mjs`. Its projections deliberately expose partial evidence; it is not a clean conformance fixture. All three displayed projections exit **0/stdout**. The documentation gate checks these two linked working-root selections against the replay registry and executes C before D in their separate copies.

## Generate, check and verify (E)

**Implemented** bounded CLI check path. In a disposable copy of `tests/fixtures/orchestration/project`, before adding a target or generated artifact:

```sh docs-example=generate-check
lekalo --json lock
lekalo --no-cache --json generate --check
lekalo --no-cache --json verify
```

Expected: exit 0/stdout. Lock records zero adapters; check returns `verdict: clean` with zero artifacts. Verify emits `lekalo/orchestration/v0.2.16`, model validation pass and explicit unsupported native/scenario execution components. This checks an empty artifact inventory and portable contracts; it does not generate files or execute a target. The next command exercises actual supported adapter generation and verification.

**Implemented** contributor reproduction. From the repository root after building the CLI, this orchestrator uses disposable fixture copies and the shared trace fixture:

```sh docs-example=planner-chain
cargo run --quiet --manifest-path scripts/contracts/Cargo.toml --locked --bin golden-fixture-gates -- planner-e2e
```

The host checks loading, validation, projections, semantic changes and canonical trace export. The six adapter scenarios run in the [TypeScript package suite](https://github.com/ichinya/lekalo-typescript).

## Laravel and Vue target evidence

Prerequisites: PHP >=8.3 with the CI-listed extensions, Composer, the committed `tests/fixtures/php-laravel/planner/composer.lock`, Node 24, externally provisioned Ajv `8.20.0`, TypeScript `5.9.3`, `@vue/compiler-sfc@3.4.38`, `vue@3.4.38` and `vue-tsc@3.1.8` via `NODE_PATH`. The lock pins Laravel `13.33.0`, Testo `0.10.53` and Laratesto `v0.7.3`. Follow the setup in the [Laravel package's host workflow](https://github.com/ichinya/lekalo-php-laravel/blob/6ee5ad064c1b5878fa6e64f629021a4c0c6c05d3/.github/workflows/host.yml).

From the staged host checkout, run the PHP pilot after provisioning. The TypeScript package runs the Node baseline, Vue checks and generated Node scenarios. PHP runs Laratesto and compares the two sets of results.

```sh docs-example=laravel-vue-native
php scripts/test-pilot-laravel-vue.php
```

Expected: exit 0 and all nine baseline legs pass: Model neutrality, observed baseline, operations, routes, checked client/UI, fake Mago, native-gate planning, actual scenario execution and Node/Laravel parity. A provisioned real Mago adds its real leg; CI's real-Mago job owns that proof. Missing vendor/toolchain is failure, never a skipped successful tutorial.

The TypeScript package supplies the Vue screen and TypeScript client.
The Go package supplies the Go client. Provisioning assembles both in
`tests/fixtures/php-laravel/routes/ui/`, with the screen at `src/PlannerBoard.vue`.
UI evidence checks client/OpenAPI agreement, Vue script and template types and scenario/E2E-binding schemas. It does **not** execute a browser or generate the screen from Model. [Client SDK](client-sdk.md), [PHP operations](php-laravel-operations.md), [target protocol](target-protocol.md), [security](security.md).

The Laravel package owns the tutorial replay and native results. See [roadmap](roadmap.md) for release and version pins.

## Backend comparison and removal boundary

The digest-pinned Node implementation under `tests/fixtures/pilot/observed-baseline/` remains the observed baseline. The PHP parity gate checks the complete step list against each scenario before comparing canonical `(step_id, observes, kind, outcome)` rows for the shared corpus, including declared unsupported outcomes. Equality over an unsupported row does not prove either backend implements that behavior. Laravel HTTP enforcement and the maintained Vue screen have separate target evidence.

Removing an old backend surface requires fresh corpus equality, the shared lying-port negative control, current baseline pins, a reviewed inventory naming the exact removed surfaces, and no consumer coupling. Scanner, kernel, transport, SDK, Zod, scenario and native-gate fixtures retain their own roles. The comparison must not silently turn a narrow shared corpus into a claim of complete backend or UI equivalence. [The pilot architecture decision](adr/0047-laravel-vue-pilot-path.md) preserves this boundary.
