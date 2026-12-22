# Binding registry (`lekalo scan`, `lekalo bindings`)

Issue #42 collects target evidence about existing code and relates native
symbols, files, endpoints, and tests to Lekalo semantic ids without
turning a heuristic into a fact. The observed index (issue #39) is the
binding registry: `lekalo scan` fills it through a target adapter, and
`lekalo bindings` proposes, confirms, lists, and audits its rows. The
design decision is [ADR-0035](adr/0035-bindings-registry.md).

The shipped Node adapter's supported end-user path is
[Public TypeScript observed scan](public-typescript-scan.md): explicit
standalone/workspace profiles, the committed manifest, and negotiated
protocol `1.1.0` native inventory and custody evidence. It is checked through the actual CLI on
each supported host; contributor kernel-only results have a separate scope.

The compiled [Python observed adapter](public-python-scan.md) uses the same
public scan/propose/confirm path, with explicit source roots and no application
execution. Its guide includes locked offline builds and a disposable recipe.

The wire extensions are additive successors of the frozen issue #39
contracts: [`contracts/observed-scan.schema.v0.2.16.json`](../contracts/observed-scan.schema.v0.2.16.json)
and [`contracts/observed-index.schema.v0.2.16.json`](../contracts/observed-index.schema.v0.2.16.json).
The 0.2.16 documents stay published and their fixture-era documents still
decode. Both versions remain independent of the product release, of the
Model/IR/protocol contract versions, of each other, and of the diagnostic
registry version.

## Native inventory and reconfirmation (1.1.0)

The exact observed scan/index `1.1.0` contracts preserve complete bounded
native declaration trees separately from semantic binding proposals.
`observe inspect` shows the selected native subtree and explicit type
uncertainty. An unknown type surface makes that evidence incomplete even
when the binding is current.

When a confirmed binding's signature changes, scan preserves its old
confirmed evidence and records the fresh candidate evidence separately.
The binding remains stale; `bindings propose` offers the fresh candidate
for explicit reconfirmation. Confirmation replaces only the reviewed
candidate's evidence. Explicit and promoted user-owned bindings are not
automatically proposed or rewritten. Deleted declarations have no fresh
candidate to confirm.

Proposal and batch plan identities bind the fresh evidence. Confirmation
checks its source fingerprint against current file bytes; edits since scan
refuse with `bindings.plan-mismatch` before writing the index. Rescan and
review a new proposal after a source edit. Repeated unchanged scans after
confirmation preserve canonical index bytes. A native index refuses
downgrade through an older scan contract; predecessor indices remain
readable and can upgrade through an explicitly negotiated native scan.

## The binding data

Every registry row carries the closed issue vocabulary:

- the semantic id and the definition kind;
- the target and adapter profile of the producing scan (set once: a later
  scan naming a different target refuses);
- the native symbol identity (the adapter's stable key, e.g.
  `src/tasks.ts#createTask`);
- the relative path and declaration line;
- signature evidence and the source fingerprint;
- the relation: symbol bindings `implements`, endpoint bindings `exposes`,
  native test bindings `verifies`;
- the source: `explicit` (user-declared), `user-confirmed` (a confirmed
  adapter mapping), `detected` (an adapter mapping at a recorded
  location), or `inferred` (an adapter mapping without one);
- the confidence word, the adapter id, and the exact scan revision;
- the freshness state (`current`/`stale`/`unknown`).

## Binding rule declarations in evidence packages

An evidence package can include a `bindings.json` alongside
`payload.schema.json`. List both files in `lekalo.package.json`. The exact
rule bytes participate in the package digest selected by `lekalo.evidence.json`.

A [binding rule](../contracts/evidence-binding-rules.schema.v1.3.1.json) declares
a Model kind, an ordered list of payload fields for identity, a mapping from
symbol attributes to payload fields, and the native roles whose files supply
binding evidence. The available symbol attributes are `id`, plus `method`
and `path` for endpoints. Selectors name required top-level scalar properties
in the package's payload schema. The source roles include `subject` and can
also name references carried by the fact.

`lekalo validate` checks the declarations and package pins. A scan checks that
each admitted fact supplies the selected fields and source roles. A matching
fact contributes its native declaration as a candidate for the existing Model
symbol. When several native declarations match the same symbol, confirmation
requires choosing a candidate explicitly. The index derives the rule-backed
fact key from the selected identity fields and scopes it by project, target,
profile, family, provider and native subject. A change to the provider's opaque
key alone preserves the fact and proposal identities.

On rescan, changed rule-backed evidence keeps the previous confirmation stale
until the user reviews and confirms a current candidate.
Confirmation, `bindings audit`, `bindings list`, `verify`, and rescan
confirmation retention project rule-backed fact freshness strictly through the
rule's declared `source_roles` whenever the project's pinned package digest
matches the recorded fact provenance (failing closed to all fact sources if the
package configuration is absent or changed). An edit to a source owned by a
declared role invalidates confirmation and reports `fingerprint-mismatch` /
`stale` even when the native declaration's own file is unchanged, whereas an
edit to a file outside the declared `source_roles` leaves the binding current.

## Commands

```text
lekalo scan --target node-typescript [--profile PROFILE] [--timeout-ms MS] [--project DIR] PROGRAM [ARGS]...
lekalo bindings list [--project DIR]
lekalo bindings propose [--project DIR]
lekalo bindings assess [--proposal PROP] [--evaluator rules|service] [--rubric FILE] [--include-snippets] [--egress local-only|explicit-provider] [--output FILE] [--project DIR]
lekalo bindings confirm PROPOSAL [--candidate NATIVE] [--assessment FILE] [--rubric FILE] [--project DIR]
lekalo bindings confirm --batch --preview [--project DIR]
lekalo bindings confirm --batch --confirm sha256:PLAN_ID [--project DIR]
lekalo bindings audit [--project DIR]
```

`lekalo scan` discovers and selects the adapter through the accepted
#27/#28 protocol (safe describe handshake, strict capability policy — the
scanner must declare `scan.symbols: full` and the requested target), runs
the read-only `scan` exchange inside the confined sandbox, and merges the
inventory through the accepted #39 merge rules. The reference
node-typescript scanner (`tests/fixtures/bindings/ts-scanner.mjs`) is a
real native adapter: it extracts exported classes, functions, interfaces,
types, enums, and constants with stable keys and proposed semantic ids.
Any future PHP/Go adapter speaks the same protocol and gets the same
pipeline.

`bindings list` projects the whole registry with the data above.
`bindings propose` derives one deterministic proposal (`prop-<64 hex>`)
per inferred binding. `bindings confirm` turns inferred bindings into
user-confirmed facts; `bindings audit` is the staleness gate.

## Ambiguity, confirmation, and freshness

- **Several candidates are never resolved by first match.** When an
  adapter (or the core's grouping of duplicate proposals) finds two or
  more plausible native identities for one semantic id, the binding
  records the whole candidate set and no location. The proposal is
  flagged `ambiguous`; confirming it without `--candidate` refuses with
  the registered `bindings.ambiguous` rule, and the named candidate must
  be a member of the set. The choice is always the user's.
- **An inferred binding never becomes confirmed automatically.** Only
  `bindings confirm` changes the status, and provenance survives it:
  origin, adapter, and the exact scan revision stay on the record.
  Explicit bindings have priority — a scan never downgrades a user-owned
  fact, never erases its recorded location, and never lets it gather
  proposals or candidates.
- **Batch confirmation is planned and confirmed.** `--batch --preview`
  plans every unambiguous proposal and prints the plan identity
  (`sha256:<64 lowercase hex>`); `--batch --confirm` recomputes the plan
  and refuses on any drift (`bindings.plan-mismatch`), so a batch can
  never confirm anything its preview did not name. Ambiguous proposals
  are excluded from every batch.
- **Freshness is byte truth.** Fingerprints — including on native test
  bindings — are computed by the core from the real tree. `bindings
  audit` re-fingerprints everything after source changes: a changed
  signature or path is stale (exit 1 with the registered
  `observed.stale-binding` diagnostics) or correctly re-resolved through
  stable keys, and evidence-free bindings are `unknown`, never stale.
- **No writes, no leaks.** The scan never writes a source file (the
  operation declares no writes and the sandbox grants none), sensitive
  paths are excluded by the adapter's minimal read scopes and closed skip
  list, and the registry can only reference paths the confined view
  actually contained.

Adapter evidence lives in the registry under the accepted
`lekalo.observed-model-draft` authority home (`.lekalo/import/**`),
outside the canonical Model; only the #39 promotion workflow moves
confirmed facts into the canonical model.

## Optional candidate assessment (`BindingCandidateAssessment`, issue #126)

`lekalo bindings assess` runs an opt-in, read-only assessment over already-scanned
unconfirmed proposals (`bindings propose`) outside the deterministic kernel. It
never modifies `lekalo/`, source code, or `.lekalo/import/observed/index.json`,
never overwrites explicit or confirmed bindings, and never creates a confirmed
binding automatically (`confirmed: false`, `requiresExplicitConfirmation: true`).

The versioned contract is
[`contracts/binding-candidate-assessment.schema.v1.3.8.json`](../contracts/binding-candidate-assessment.schema.v1.3.8.json)
(`lekalo/binding-candidate-assessment/v1.3.8`). Every observation pins the
`proposalId`, `symbol`, `modelDigest`, `target`, `profile`, `adapter`,
`scanRevision`, `candidateSetDigest`, `truncated` flag, `rubric` digest, and
provider provenance.

- **Semantic vs execution outcomes:** semantic verdicts distinguish `candidate`,
  `ambiguous`, `related-only`, `none` (with `scope: "evaluated-candidates-only"`
  whenever the candidate set is truncated), and `abstain`; execution failures
  are reported separately as `error`, `unsupported-contract`, `malformed-output`,
  `timeout`, `cancelled`, `privacy-refused`, or `disabled`.
- **Evaluator backends:** `--evaluator rules` runs a local deterministic offline
  baseline (no network, no LLM); `--evaluator service` invokes an explicitly
  locked `binding-assessment` external service (`bindings.assess`) via the
  confined `lekalo/runtime/v1` boundary.
- **Privacy, egress, and hallucination checks:** excluded/sensitive paths
  (`.env`, `*.key`, `*.pem`, `secrets/`, `.git/`, symlinks) and secret literals
  are blocked before snippet attachment; `--egress local-only` refuses services
  advertising remote/cloud egress; code rejects invented candidate IDs, invented
  file paths, hidden reasoning fields, and forced single-candidate verdicts when
  multiple candidates have `relation: "implements"`.
- **Re-verified confirmation:** `lekalo bindings confirm PROPOSAL --assessment FILE`
  re-verifies `assessmentId`, `proposalId`, `modelDigest`, `candidateSetDigest`,
  `target`/`profile`/`adapter`/`scanRevision`, optional `--rubric` digest, and
  live source fingerprints before delegating to the existing binding owner.
  Ambiguous proposals still require an explicit `--candidate NATIVE`. Any model,
  scan, source, or rubric change rejects the stale observation with
  `bindings.plan-mismatch`.

## Diagnostics

The bindings family is three additive rules of the reserved registry
1.20.0, over the frozen 1.16.0 predecessor: `bindings.proposal-unknown`
(`LEK-BND-001`), `bindings.ambiguous` (`LEK-BND-002`), and
`bindings.plan-mismatch` (`LEK-BND-003`). Every other refusal keeps its
accepted family: protocol and selection failures project their registered
`target.*` rules, and merge or wire violations project the `observed.*`
family.
