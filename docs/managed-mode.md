# Managed ownership and deterministic generation

Status: **Implemented** managed lane core and CLI (issue #41). The lane covers
explicit ownership admission, capability-qualified coverage, deterministic
planning, confirmed staged applies with journal recovery, exact rollback and
resolve, the upgrade diff, and neutral equivalence adjudication. Adapter
protocol negotiation, lock-successor pinning, and the full promotion workflow
from observed sources remain the documented boundaries of related roadmap
items, not implemented behavior here.

Owner: managed-lane maintainers.

[Verified ownership transitions](ownership-transitions.md) connect reviewed
maintained contracts to admitted managed generation and materialize generated
implementations back into maintained scaffold. Scoped handoffs supersede legacy
module mutation and cleanup permission for their transferred artifacts.

## The three mode statements

The issue's mode statements are the semantic contract of this lane:

1. The Lekalo Model owns supported application semantics.
2. The adapter generates implementation and tests deterministically.
3. Manual logic lives only in declared custom/foreign extension points.

Managed permission is never inferred from the availability of a `generate`
operation. A module becomes managed only through an explicit, caller-owned
ownership configuration, and only after the pinned adapter evidence proves
qualified full support for every required semantic.

## Explicit ownership configuration

`config/lekalo-ownership.json` (any safe caller-owned coordinate outside the
reserved canonical trees) is the closed `lekalo/managed-ownership/v0.8.0`
document. It assigns each exact module one of the modes `observed`,
`contracted`, or `managed`, per target, with the generated root, the pinned
profile and implementation attachments, and the explicit extension
selections. Wildcards, prefix matches, overlapping generated roots, and
duplicate assignments are refused (`LEK-MGD-001`); roots may not nest, so one
file never has two owners. Its optional, sorted, unique `inputs` array selects
supplemental provenance coordinates; omission selects none. Planning pins
exactly these live files plus the ownership document itself. `--input FILE`
may assert a declared selection but cannot add an undeclared coordinate to
the closure. To add an input, review the ownership policy change first; no
caller-held plan or journal can silently enlarge the provenance set.

```text
lekalo --json managed check --ownership config/lekalo-ownership.json --project .
lekalo --json managed check --ownership config/lekalo-ownership.json --coverage config/coverage.json --project .
```

`managed check` is read-only: it validates the closed ownership document and,
with `--coverage`, admits the pinned adapter evidence. Omitting a module keeps
it in its recorded mode; a project without an ownership pin retains its
existing behavior.

## Capability admission

The coverage document (`lekalo/managed-coverage/v0.8.0`) is the adapter's
requirement ledger: per requirement id, kind, support level, witness pin, and,
for rendered kinds, the deterministic projection plus the scenario sample.
Admission refuses anything less than qualified full support
(`LEK-MGD-003`, exit 4), an unmet protocol successor
(`LEK-MGD-002`, exit 5), and any extension selection that is missing,
ambiguous, unvalidated, or stale (`LEK-MGD-001`). Unsupported or unknown
coverage never lowers the denominator; there is no handwritten fallback and
no scaffold-as-managed mode.

For adapter qualification the host checks the project entry path and the
locked artifact digest, then stages the verified bytes for the selected
runtime. The runtime reports the lifecycle operations and protocol negotiation
it recognizes in the entry. Native conformance tests exercise the adapter's actual behavior.

## Selecting a renderer

The project selects one `managed/<target>` service in `lekalo.yaml`, then pins it with `lekalo runtime lock --project .`. The target name must match the ownership assignment. For example, an installed renderer for a target named `zen` can be selected as follows.

```json
{
  "schema": "lekalo/runtime-config/v1",
  "components": {},
  "services": {"managed/zen": {"command": ["zen-managed-renderer"]}}
}
```

The service advertises its operations through the [runtime process protocol](external-services.md). Coverage admission needs `managed.inspectAdapter`. A validated extension also needs `managed.inspectBinding`. The host refuses missing operations before writing generated files. For either inspection, the host stages one read-only file of up to 64 MiB in the runtime’s disposable working directory.

- `managed.inspectAdapter` receives the logical project-relative `path`, the `sourceDigest` of the locked bytes, and `sourceFile` with the fixed name `lekalo-source`. The runtime reads this file in its isolated working directory. It returns `{"operations":["describe","validate","verify","generate"],"protocolVersion":true}` when the entry supplies those operations and supports protocol negotiation. The host requires all four operations, accepts up to 128 distinct operation names, and rejects incomplete or malformed evidence before admitting coverage.
- `managed.inspectBinding` receives the same `path`, `sourceFile` and `sourceDigest` fields, the extension's logical `symbol`, and an optional export spelling in `exportName`. With a v0.8.0 path-only binding the host sends `exportName: null` and the runtime resolves its native spelling. The runtime verifies the staged bytes and returns exactly `{"callable":true}` or `{"callable":false}`. A negative or malformed answer refuses the binding.
- `managed.nativeSymbol` receives `{"symbol":"planner.complete_task"}` when an ownership declaration lacks a recorded or confirmed export. The runtime returns the target's spelling in `nativeSymbol`.
- `managed.layout` returns the relative directory and filename suffix for each of the two roles, `implementation` and `test`. The host joins these to the reviewed generated root and the requirement's portable stem.
- `managed.render` receives the module, target, recipe, generated root, extensions and ordered requirements. For ownership transitions each returned artifact pair supplies a portable `nativeSymbol` naming its exported entry point. Each requirement carries its semantic id, local name, projected fields with Model types, and input/output samples as ordered field names and canonical JSON scalar spellings.
- The response contains an `artifacts` array with one row per requested id in order. Each row supplies the implementation and test as UTF-8 strings. The host checks the inventory and bounds, hashes the bytes, and owns writes and rollback.

The [TypeScript runtime package](https://github.com/ichinya/lekalo-typescript) ships the planner renderer. Projects with existing managed output must select its matching renderer before replanning or applying changes.

## Deterministic planning and the reviewed plan

`managed plan` previews the immutable
`lekalo/managed-generation-plan/v0.8.0` document and writes nothing. The plan
pins the complete input closure, the coverage digest, the selected module and
target, every output path with its action (`create`, `replace`, `delete`,
`unchanged`), before/after digests, and its own digest over the payload
without the self digest. The renderer is a pure function of the pinned
closure: fixed UTF-8 with LF endings, sorted fields, no wall clock, no host
paths, no ambient environment. Same inputs produce the same plan and the same
bytes in any fresh root; a clean rebuild reviews `create` actions where a
repeated no-op reviews `unchanged` actions, while the stable generation
identity over the closure and complete output inventory stays equal.

## Confirmed apply and recovery

`managed apply` consumes a caller-saved plan with the exact
`sha256:<plan-digest>` confirmation. Before any byte moves it rechecks the
plan digest, the coverage pin, the ownership roots, every input closure
digest, and the recorded generated before-state: moved inputs are
`LEK-MGD-006`, edited or missing generated bytes are `LEK-MGD-004`, and a
file that already occupies a create coordinate is `LEK-MGD-012` (exit 3).
A **bound** generation — a coverage with validated custom extensions —
renders handlers that invoke maintained hooks the offline lane cannot
execute, so its commit additionally requires `--execution <file>`: an
equivalence-shaped document pinning every rendered scenario's exact
generated-test digest with its observed outcome (the reviewed sample
expectation, which is what the generated test itself asserts). The
`implementationDigest` covers the ordered path and after-digest of every
staged implementation and test. Confirmed apply retains the attestation
alongside its originating plan for each module and target. Applying another
module carries these proofs forward with its unchanged outputs. Unbound projects may build and run their
tests first, then supply `--execution` on a confirmed no-op plan.
Publication is one recoverable transaction: the journal under
`.lekalo/generated/manifests/managed/transactions/` moves through
`prepared`, `publishing`, and `committed`; content-addressed snapshots under
`objects/` retain exact before/after bytes; the generation record under
`generations/` is the custody manifest; `current` names the committed
generation. Any unresolved journal — or a stale mutation lock — blocks every
further mutation with `LEK-MGD-011` until reconciliation. Only journal
shapes the machinery itself writes ever anchor (`prepared`/`publishing` on
apply with their exact pending sets, `restoring` on rollback, `prepared`/
`restoring` with exactly one restore on resolve); an apply journal's
retained plan must re-derive from the closure-pinned ownership document,
the exact policy-selected file-pin set, the live derived authority, and the
deterministic render from retained coverage. Its record closure must equal
the writer's exact assembly of preserved base pins, that derived plan set,
and the current reserved authority cohort — resolving an extra live file
never grants a new lineage identity; a resolve journal's confirmation digest
covers its prepared intent (generation, path, and exact drift), not its
attempt id or transient phase. Recovery rederives that intent from the
journal and converges behaviorally without a caller-saved preview or audit
object: it closes an already-landed restore as completed, or abandons an
unlanded restore preserving the reviewed drift (including absence) for a
fresh confirmed retry. Recovery never restores a byte on a resolve journal's
word, so a caller-planted "retained intent" object anchors nothing.

## Cleanup, upgrade diff, rollback, resolve

Cleanup deletes exactly recorded generated ownership inside the confirmed
scope, with matching before digests; unclaimed neighbors survive and unknown
files are never guessed disposable. `managed upgrade-plan` diffs the exact
recipe and adapter pins of a candidate coverage document without writing.
`managed rollback --to <generation>` restores a retained previous generation's
exact bytes and custody pointer through the same journal states
(`LEK-MGD-010` refuses missing or forged snapshots). `managed resolve --path
<file> --restore` is the only way past manual drift, and it restores the
exact recorded bytes — never a rebased baseline, never `--force`.

## Behavioral equivalence

`managed equivalence` adjudicates the closed
`lekalo/managed-equivalence/v0.8.0` evidence document. Any qualified mismatch
is `LEK-MGD-008` (invalid); unsupported or missing required coverage is
`LEK-MGD-009` (unsupported); only a fully supported matching corpus passes.
Timing metrics and raw sources are never part of the evidence.

### Native-run attestation boundary

`--execution` supplies a **caller-supplied native-run attestation**.
The host checks implementation bytes, each retained test's semantic owner and
digest, complete scenario coverage and observed outcomes against the reviewed
expectations. It does **not** launch the tests or authenticate their producer.
A successful receipt reports `evidenceBasis: "caller-attested"`. Missing
execution evidence yields `managed.equivalence-incomplete` for every renderer.
The generation's retained manifest supplies the original layout during
adjudication, including after a renderer is replaced or removed.

A fabricated but internally consistent document can claim `match` even for
a throwing hook. The operator must independently execute and review every
exact staged generated test with the pinned maintained bindings before
supplying this attestation; publishing it is an explicit trust decision, not
proof of machine-observed success. CI must still execute the native tests.
Missing evidence blocks a bound commit and cannot be bypassed by editing
`plan.extensions`: the plan selection must equal qualified admission.

## Contracts and diagnostics

The lane adds seven closed families at `0.8.0` — `managed-ownership`,
`managed-coverage`, `managed-generation-plan`, `managed-generation-record`,
`managed-transaction`, `managed-rollback-plan`, `managed-equivalence` — and
the `diagnostic-registry` union successor `0.8.0` with the
closed `managed.*` family `LEK-MGD-001..012`. Wire diagnostics remain
`lekalo/diagnostic/v0.2.16`; predecessor producer pins are unchanged.

Check schema authoring and replay the managed admission vectors with the built
CLI and a Rust inspection fixture.

```sh
cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --provision
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- managed --check
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- managed-gate --check
```

The [TypeScript package's managed gate](https://github.com/ichinya/lekalo-typescript/blob/59419022867ae39e498d7d59596886d51197028e/host-tests/scripts/test-managed-cli.mjs)
checks custody and clean rebuilds against the pinned target fixtures. It uses
the TypeScript renderer and executes the generated tests.
