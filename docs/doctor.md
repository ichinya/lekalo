# Doctor, status, and the readiness report (issue #92)

One command diagnoses the readiness of a Lekalo project — project
root and layout, Model/schema/IR version compatibility, imports and
references, lockfile freshness, installed adapter versions and
digests, capability and profile resolution, cache health, binding and
index freshness, generated artifact drift, native tool and gate
availability, optional OpenSpec/HLV/AI Factory integration evidence,
filesystem permissions and path confinement, and platform limitations
— before planning, implementation, generation, verification, or done.
The contract is
[`contracts/doctor.schema.v0.3.2.json`](../contracts/doctor.schema.v0.3.2.json)
(discriminator `lekalo/doctor/v0.3.2`, identity
`dev.lekalo.doctor@0.3.2`). Projects without external packs stay on `0.3.2`.
When a project configures external runtime packs (`lekalo.yaml`), pinned
evidence packages (`lekalo.evidence.json`), or project JSON schemas
(`lekalo/contracts/`), `lekalo doctor` emits the additive successor
[`contracts/doctor.schema.v1.3.7.json`](../contracts/doctor.schema.v1.3.7.json)
(`lekalo/doctor/v1.3.7`, identity `dev.lekalo.doctor@1.3.7`) with a `packs`
inventory section and a `packs.consistency` check. The recorded owner decisions
live in [ADR-0032](adr/0032-doctor-readiness.md).

## Commands

```sh
lekalo doctor [--project DIR] [--trace PATH]... [--fix]
lekalo status [--project DIR]
lekalo readiness --phase model|implement|generate|verify|release [--project DIR] [--trace PATH]...
```

`--json` is global and renders the document; the human projection is
one stable summary line. `readiness` also accepts the `done` alias of
`release`. All three commands are read-only: internal loads bypass the
cache, the lock check verifies without updating, the artifact check is
the accepted read-only `generate --check`, and a missing cache home is
reported without being created. Nothing spawns an adapter, repairs,
installs, or updates.

Issue #103: `readiness --check` is the CI gate. The informational
default keeps the contract above — a produced report is `valid` (exit 0)
whatever verdict it records — while `--check` maps a blocked required
panel onto the classified unavailable envelope (exit 4,
`ci.required-check-missing`, `lekalo readiness` only). The closed CI
report projection of the panel is documented in
[ci-reports.md](ci-reports.md).

## Workspace diagnostics

```sh
lekalo --json doctor --workspace --project pushhard
```

This read-only report inspects the declared child projects in
`lekalo.workspace.yaml`. It includes each child ID and relative path, the
Model validation result, schema pins, and the locked component, rules and service versions
and digests. It verifies the pins against files already on disk. It does not
fetch packages, create a cache, run adapters or mutate either project's lock.

The report verifies the consumer's accepted bundle for each import. It also
compares the current producer export for module API contracts and reports
`current`, `changed`, or `blocked`, including compatibility when a digest
changes. Exports that require runtime execution are `not-checked`. A verified
runtime lock is reported as `pinned` with `sourceCheck: not-run`. Run
`lekalo workspace check --strict` for the execution-backed result.

A produced report exits 0 even when its verdict is `blocked` or `incomplete`.
Missing or malformed manifests, invalid workspace membership, and cyclic child
imports (`workspace-import-cycle`) fail the invocation. The
[workspace doctor schema](../contracts/workspace-doctor.schema.v1.3.1.json) is
separate from the ordinary doctor report; when any child configures
`lekalo.evidence.json`, `doctor --workspace` emits the additive successor
[`contracts/workspace-doctor.schema.v1.3.7.json`](../contracts/workspace-doctor.schema.v1.3.7.json)
including per-child `evidence` package status and digests.

## Checks

Thirteen closed check ids form the full `doctor` panel; `status`
reports the freshness quartet only; `readiness` marks the
phase-required checks.

| Check | Answers | Required for |
| --- | --- | --- |
| `project.root` | The selection resolves; the layout validates | every phase |
| `model.version` | The exact Model version is in the accepted registry | `model` |
| `model.references` | Imports, references, and semantic rules are clean | `model` |
| `fs.confinement` | No path-confinement violation; root not read-only | `model` |
| `lock.freshness` | The committed lock is fresh (`fresh`/`stale`/`absent`/`invalid`) | `implement` |
| `adapters.inventory` | Locked adapter/generator versions and digests resolve | `generate` |
| `capabilities.profiles` | Locked capability/profile resolution is satisfied | `generate` |
| `bindings.freshness` | Bindings validate; declared generators have derived bindings | `generate` |
| `artifacts.drift` | The ownership manifest matches the exact bytes | `generate` |
| `tools.gates` | Git (the one native tool) is available | `verify` |
| `cache.health` | The cache is `ok`/`missing`/`corrupt`/`quarantined`/`locked` | optional |
| `integrations.hlv` | Supplied trace evidence is current (`openspec`/`hlv`/`aifhub`) | optional |
| `packs.consistency` | Configured runtime packs, evidence packages, and project schemas match their pins (emitted under `lekalo/doctor/v1.3.7` when packs are present) | `doctor` (when packs configured) |
| `platform.limits` | Closed platform facts (case sensitivity, path grammar) | optional |

Every check carries one state (`ok`, `degraded`, `blocked`, or
`unknown` — the check could not run because an upstream input was
unavailable), a closed reason token that distinguishes the recorded
states, one closed next-action recipe id when the state is not `ok`,
the bounded preserved registry rule ids of any underlying refusal, and
closed informational notes where applicable. Adding to any of these
vocabularies is a doctor contract version change.

### `adapters.trust` (issue #32)

The optional trust check reads the local revocation store
(`.lekalo/adapters/evidence/revocations.json`) and the store inventory
(`.lekalo/adapters/inventory.json`). It reports `clean`;
`revocations-recorded` (degraded — recorded revocations exist without an
affected pin); or `quarantined-package` / `revoked-pin` (blocked,
carrying `adapter.revoked`). No lock leaves it `unknown`. A manifest
whose own status is revoked is publisher evidence; the enforcing signal
is the local store.

## Verdict and exit policy

The verdict is derived: `blocked` when a required check is blocked or
unknown (for `doctor`, any blocked or unknown check; for `status`, any
blocked check), `degraded` when any check is not `ok`, `ready`
otherwise. Missing optional evidence — HLV above all — degrades and is
never a core failure. A produced report is `valid` (exit 0, stdout)
whatever verdict it records: the versioned JSON is the product an
agent consumes, and per-concern CI gating stays with `validate`,
`lock --check`, and `generate --check`. Only a malformed invocation is
the usage failure (exit 1, stderr).

## Revisions and evidence

The revisions block carries the exact Git facts (state, grammar-
validated commit identity, dirty flag), the exact Model contract
version, and the exact lock state and payload digest. Git runs only in
the read-only CLI-edge adapter under a bounded five-second wait; its
stderr is discarded and a timeout maps to `unavailable`. No absolute
paths, environment values, host identity, or secret material appear in
any report.

Optional OpenSpec/HLV/AI Factory status enters as `--trace PATH`
evidence: each named manifest is parsed by the core's own trace
validator, and the check reports `evidence-current`, degraded gaps, or
blocked wire refusals with the preserved rule ids. Unsupplied evidence
degrades — it is never a core failure.

For a practical comparison of development with and without HLV, the role
of trace evidence, and when a project workflow can require HLV gates, see
[Working with and without HLV](hlv.md).

## Safe-fix recipes

`--fix` renders the closed recipe preview (advice only, with a
`mutating` flag and bounded steps):

```json
{
  "id": "create-lock",
  "mutating": true,
  "steps": [
    "Move the unusable `lekalo.lock` aside (invalid state only).",
    "Run `lekalo lock` to create the committed lock.",
    "Commit `lekalo.lock` with the project."
  ]
}
```

`id`: `fix-structure`, `create-lock`, `preview-lock-update`,
`validate`, `migrate-model`, `resolve-adapters`, `regenerate`,
`clear-cache`, `recover-migration`, `install-git`, `init-git`,
`grant-write`, `trace-validate`, `verify-packs`. Doctor executes nothing; the mutating
recipes name the exact explicit CLI confirmations a human must run.

## Example

```sh
lekalo doctor
# doctor degraded : 13 checks (12 ok, 1 degraded, 0 blocked)

lekalo status --json
# {
#   "status": "valid",
#   "schemaVersion": "lekalo/doctor/v0.2.16",
#   "identity": "dev.lekalo.doctor@0.2.16",
#   "report": "status",
#   "productVersion": "0.2.7",
#   "verdict": "ready",
#   "revisions": { "git": {...}, "model": {...}, "lock": {...} },
#   "checks": [ ...freshness quartet... ]
# }

lekalo readiness --phase generate
# readiness generate blocked : 13 checks (10 ok, 2 degraded, 1 blocked)
```

The golden fixtures under `tests/fixtures/doctor/` pin the wire contract.
The independent CI gate checks schemas with Boon, verifies semantic
invariants, and checks preserved diagnostic IDs against their registry.
Run it with
`cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates -- doctor`.
