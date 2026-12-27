# Architecture

Status: **Implemented** bounded services. Owner: core and adapter-host maintainers. [IR ADR](adr/0007-ir.md), [orchestration ADR](adr/0038-generate-verify-orchestration.md), [issue #105](https://github.com/ichinya/lekalo/issues/105). Feature availability and exact family pins are maintained in the [roadmap](roadmap.md) and owning reference pages.

Lekalo describes one application model for multiple targets. The semantic model records application meaning; a target decides how its supported slice maps into a language/framework. A configured target is not proof that every operation is supported.

```mermaid diagram
flowchart LR
  Model["lekalo/project.yaml + modules"] --> Loader["loader: bounded reads and normalization"]
  Loader --> IR["typed target-neutral IR"]
  Attachments["declared attachments"] --> Semantics["validation / graph / effects"]
  IR --> Semantics
  Evidence["observed / contracted evidence"] --> Views["inspect / impact / context"]
  Semantics --> Views
  IR --> Host["orchestration / target_protocol"]
  Profile["profile + lock + ownership plan"] --> Host
  Host --> Adapter["confined adapter process"]
  Adapter --> Native["scoped generated artifacts / native evidence"]
  Views --> Consumer["workflow-consumer / validation-consumer"]
```

The CLI in `crates/lekalo-cli` selects inputs, delegates decisions and renders `DomainResult`. It imports the public API from `lekalo-core`. Cargo builds three libraries in dependency order.

1. `lekalo-kernel` compiles the foundational model, loader, IR, validation, diagnostics, change/managed engines and adapter host (`project_fs`, `target_protocol`, `native_gate`, `runtime`, `adapter_package`). This package has no dependency on `lekalo-workflows` or `lekalo-core`.
2. `lekalo-workflows` builds on `lekalo-kernel` and compiles domain analysis, effect graphs, governance, orchestration, OpenAPI/HTTP transport, client SDK, watch, cache, run history and storage projection. This package has no dependency on `lekalo-core`.
3. `lekalo-core` re-exports those types and adds architecture profiles, CI reports, dataflow, framework lift, MCP, module API, portability, provider, search, storage engine, storage engine profiles, storage introspection and worklog changelog. These services use the kernel's internal diagnostic constructors. Clients continue to use `lekalo_core` paths.

All three library roots live in [the existing source directory](../crates/lekalo-core/src) so contract checks and external host tests keep their source paths. [kernel.rs](../crates/lekalo-core/src/kernel.rs), [workflows.rs](../crates/lekalo-core/src/workflows.rs) and [lib.rs](../crates/lekalo-core/src/lib.rs) assign each module to one compilation unit. See [local Rust builds](development-builds.md) for targeted commands.

The loader validates physical structure, parses YAML/JSON, resolves imports and produces normalized Model. IR compilation resolves typed semantics. Dependency/effect graphs and projections use accepted IR plus explicitly supplied attachments/evidence; they do not infer domain meaning from arbitrary source names. [Model and glossary](model.md#glossary), [loader](loader.md), [IR](ir.md), [graph](graph.md), [effects](effect-graph.md).

## Projection example

**Implemented.** From a disposable copy of `tests/fixtures/contracted/planner-slice`, with the built `lekalo` on PATH:

```sh docs-example=inspect-planner
lekalo --no-cache --json inspect planner.focus_task
lekalo --no-cache --json impact planner.focus_task
lekalo --no-cache --json context planner.focus_task --budget 5000
```

Each exits 0 on stdout with a valid typed projection; inspect resolves exactly `planner.focus_task`, impact identifies affected symbols, and context exposes its budget, estimator and excluded-fact manifest. Partial evidence and gaps remain explicit. A Model declaration span is not the source location of a maintained implementation. `fits` is a bounded structural result, not measured AI understanding.

This original projection corpus deliberately has an unimplemented count query, an absent declared support artifact and no maintained-code test entrypoint. It does not pass module conformance. The [contracted tutorial variant](../tests/fixtures/docs/contracted-module/README.md) owns the separate [adoption replay](adoption.md#contract-one-module); use separate disposable working roots when following C then D in the greenfield tutorial.

## Execution boundaries

Generation passes through explicit profile/capability/lock/ownership checks and a plan/apply protocol. An adapter operates in a confined staged view; core verifies declared outputs and rechecks real before-state before publishing admitted changes. [Target protocol](target-protocol.md), [orchestration](orchestration.md), [ownership manifest](artifact-manifest.md), [security](security.md).

Native gate planning and opt-in production execution are **Implemented** for the declared [Windows x64 / Node 24 profile](native-gates.md). Execution requires a source-bound plan, exact external approval and selected execution policy; unsupported hosts refuse. Historical raw plans remain plan-only. Readiness evaluates supplied evidence and does not automatically run a validation-consumer.

Workflow-provider discovery is a separate **Implemented** metadata contract, not an adapter execution transport. A workflow-consumer owns its QA envelope; a validation-consumer owns its results. [Authority](authority.md), [integrations](integrations.md).

## Documentation ownership

[documentation-owners.json](documentation-owners.json) has two separate lists: `p0Pages` assigns exactly one subsystem accuracy owner to each of the thirteen required entry pages, and `records` assigns one primary reference owner to each of the 318 CLI command/group/global, contract-file and exported-protocol surfaces, including the five published suite-maintenance schemas and both documentation-maintenance formats. Page ownership is documentation accountability, not artifact read/write authority. Each page's opening `Owner:` declaration must agree with its explicit machine record. The surface inventory includes older files with exact producer/manifest selection: existence is not current-version admission. [CLI command index](cli.md#command-index) contains the real help synopsis for every nested command. Suite descriptor/catalog/coverage/run/update formats remain repository-maintenance protocols; this page owns their documentation entry and links the exact [schemas](../tests/fixtures/suite/schema) and [catalog library](../scripts/lib/fixture-catalog.mjs).

The [documentation ownership tool](../scripts/contracts/docs_maintenance.rs) checks live recursive help, exact contract bytes, adapter wire identities, complete and unique P0 page owners, glossary and links. Its `--static` mode checks source and contract drift without a CLI binary. Missing, duplicate, unknown or non-scalar P0 owners fail, as does disagreement with prose. A new command/schema/protocol must add its owner and content in the same change. The tool's `--write` mode refreshes surfaces while preserving and validating the explicitly maintained page map. See [the contributor commands](contributing.md#documentation-changes).

## Documentation coverage

[The example registry](../tests/fixtures/docs/examples.json) binds displayed blocks to real argv and disposable fixture roots. The [example gate](../scripts/contracts/docs_replay.rs) executes the portable commands and checks their exit status, streams, schemas, semantic assertions and input preservation. The registry includes the synthetic planner corpus and separate [MySQL fixture](../tests/fixtures/pilot/brownfield-mysql/README.md). The suite catalog and descriptor protocol are maintained by [fixture-catalog.mjs](../scripts/lib/fixture-catalog.mjs), not Model authority.

**Experimental:** the brownfield contributor harness can use a direct-kernel fallback after a recorded scan-wire refusal. **Planned:** aggregate public metrics export (#102). See [roadmap](roadmap.md) for scope, external qualification limits and versioned documentation.
