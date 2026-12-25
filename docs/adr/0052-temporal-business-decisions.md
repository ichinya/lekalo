# ADR-0052: Temporal Business Decisions Attachment, Reference Evaluation, Snapshots, and Behavioral Diff

Date: 2026-12-22
Status: accepted for issues #212, #213, #214, #215, #216

## Context

Business policies such as vehicle pricing, billing tiers, commission schedules,
subscription limits, and eligibility change over calendar time while previously
issued business records (invoices, quotes, eligibility grants) must remain
explainable after newer policies take effect.

In Lekalo's closed Model contracts (`0.2.16`, `0.8.0`, `1.3.6`):

- `policy` currently represents authorization/gating rules with binary
  `allow`/`deny` decisions and does not carry validity intervals `[from, until)`
  or typed calculation outcomes such as `Money`.
- A definition version alone does not determine which policy applies on a given
  effective business date, and re-evaluating an old date against currently
  deployed code and data does not necessarily reproduce the original decision.
- `lekalo explain` explains Lekalo tool diagnostics rather than individual
  application business decisions.

Issues #212–#216 require a bounded, language-neutral contract for temporal
business decisions covering declarative rule sets (#213), validation and
deterministic reference evaluation with complete explanations (#214), portable
immutable snapshots with explicit replay boundaries (#215), and differential
behavioral comparison of two pinned rule revisions over a frozen scenario
corpus (#216).

## Decision

### 1. Separately versioned attachment linked to Model, not a Model mutation

Temporal business decisions are modeled as a separately versioned attachment
family rather than mutating the frozen Model `policy` schema:

- **Decision set attachment:**
  [`contracts/temporal-decision-set.schema.v1.3.8.json`](../../contracts/temporal-decision-set.schema.v1.3.8.json)
  (`lekalo/temporal-decision-set/v1.3.8`, identity
  `dev.lekalo.temporal-decision-set@1.3.8`).
- **Validation and reference evaluation:**
  [`contracts/temporal-decision-evaluation.schema.v1.3.8.json`](../../contracts/temporal-decision-evaluation.schema.v1.3.8.json)
  (`lekalo/temporal-decision-evaluation/v1.3.8`, identity
  `dev.lekalo.temporal-decision-evaluation@1.3.8`).
- **Portable decision snapshot and replay/verify reports:**
  [`contracts/temporal-decision-snapshot.schema.v1.3.8.json`](../../contracts/temporal-decision-snapshot.schema.v1.3.8.json)
  (`lekalo/temporal-decision-snapshot/v1.3.8`, identity
  `dev.lekalo.temporal-decision-snapshot@1.3.8`).
- **Structural and behavioral diff:**
  [`contracts/temporal-decision-diff.schema.v1.3.8.json`](../../contracts/temporal-decision-diff.schema.v1.3.8.json)
  (`lekalo/temporal-decision-diff/v1.3.8`, identity
  `dev.lekalo.temporal-decision-diff@1.3.8`).

Existing Model `policy` (`allow`/`deny`) semantics remain closed and unchanged.
Each temporal decision set links to a project through explicit optional
`modelRef` and `irRef` provenance pins (`schemaVersion`, `digest`, optional
`operationId`). If future cross-entity Model features require first-class
inline temporal decisions, that will be proposed as an explicit versioned Model
successor rather than widening closed schemas implicitly.

### 2. Separate identity, policy version, validity interval, business time, execution time, and implementation revision

The contract keeps six orthogonal concepts distinct:

1. **Stable semantic IDs** (`decisionSet.id`, `rule.id`): language- and
   class-name-independent identifiers (`^[a-z][a-z0-9._-]{1,127}$`). Renaming a
   PHP/TypeScript/Rust class never changes rule identity.
2. **Policy version** (`policyVersion`): semantic revision of the business rule
   or rule set definition.
3. **Validity interval** (`validity: { from, until }`): half-open interval
   `[from, until)` where `from` is inclusive, `until` is exclusive, and either
   bound may be `null` (open-ended). Empty (`from == until`) and inverted
   (`from > until`) intervals are rejected statically.
4. **Effective business time** (`effectiveAt`): explicit RFC 3339 timestamp
   (e.g., invoice issue timestamp) normalized to an exact UTC instant (epoch
   nanoseconds) so equivalent instants with different UTC offsets evaluate
   identically.
5. **Actual execution time** (`executedAt`): explicit RFC 3339 timestamp of when
   evaluation occurred, distinct from `effectiveAt` and never read from an
   implicit wall clock during reference evaluation.
6. **Implementation revision and executable semantics version**
   (`implementationRevision`, `semanticsVersion`): exact provenance of the code
   and evaluator semantics that produced an evaluation or snapshot.

### 3. Typed outcomes with explicit nullability

Every decision set declares one `outcomeType`:

- `kind`: `"money"` | `"decimal"` | `"integer"` | `"string"` | `"boolean"` |
  `"object"`
- `nullable`: boolean (default `false`)
- Optional `currency` constraint for `money` (ISO-4217 uppercase 3-letter code)
  and optional declared `fields` for `object`.

Applicability is strictly separated from outcome value: when `nullable: true`,
an applicable winning rule may legitimately return `null`
(`outcomePresent: true, outcome: null`), which is structurally distinct from
`no-match` or `conflict` (`outcomePresent: false, outcome: null`).

### 4. Bounded deterministic expressions, separate evaluation and resolution, single initial strategy

- **Bounded expression subset:** Conditions and outcome expressions support a
  closed, pure, bounded AST (field references into `subject.*` / `context.*`,
  typed literals, equality/ordering/membership comparisons, boolean combinators
  `and`/`or`/`not`, `exists`, and bounded decimal/integer/money arithmetic),
  bounded by recursion depth (`16`) and node count (`256`). Foreign or
  framework-native predicates that cannot be represented portably are declared
  explicitly with `{ "op": "opaque", "ref": "..." }` and produce explicit
  `unsupported` outcomes in the reference evaluator rather than guessing.
- **One initial resolution strategy:** `"highest-priority-single-winner"`.
  - Rule selection metadata (`ruleId`, `policyVersion`, `priority`, `validity`)
    is captured before condition evaluation.
  - Outside-validity rules are **not evaluated** (`evaluated: false`,
    `applicability: "outside-validity"`, `role: "outside-validity"`).
  - Every in-window candidate is evaluated, including lower-priority fallbacks,
    so applicable fallbacks are recorded as `role: "shadowed"`.
  - Exactly one highest-priority applicable rule produces `status: "winner"`.
  - Zero applicable rules produce `status: "no-match"`.
  - Multiple applicable rules tied for the highest priority produce
    `status: "conflict"`. Declaration/registration order never breaks ties, and
    diagnostic candidate output is canonically sorted by `(-priority, ruleId)`.
  - Complete structured candidate explanations (`reason`, optional
    `reasonCode`, `applicability`, `role`, safe `diagnosticData`) survive
    `no-match` and `conflict`.
- **Operational failure isolation:** Dependency or operational failures (such as
  missing required runtime facts or declared fault injection) propagate as
  `status: "operational-error"` and are never downgraded to `does-not-apply` or
  allowed to silently activate a lower-priority fallback.
- **Static overlap and coverage honesty:** Equal-priority overlapping intervals
  are classified as `definite-conflict` only when both rules are unconditionally
  applicable (or have structurally identical portable conditions); when
  conditions differ or include `opaque` predicates, validation reports
  `potential-conflict` and explicitly notes that opaque/foreign predicates
  cannot prove complete coverage from metadata alone.

### 5. Decision evidence vs replay material and persistence boundary

Snapshots (`lekalo/temporal-decision-snapshot/v1.3.8`) separate:

1. **Decision evidence** (`decisionEvidence`): immutable canonical record of
   what was decided and why (`resolution`, `candidates`, `timing`, `provenance`,
   `businessRecordRef`), guarded by a deterministic `integrityDigest`.
2. **Input fact projection** (`inputFactProjection`): explicit minimal allowlist
   projection (`replayProjection`) with privacy/retention notice; live
   subject/context objects are never implicitly serialized, and a digest never
   authorizes retention or export.
3. **Optional replay material** (`replayMaterial`): frozen input facts,
   dependency versions, and executable semantics version required to re-execute
   the decision. Replaying a snapshot without complete replay material returns
   explicit `replay-material-missing` (or `unsupported` on semantics mismatch)
   and never claims replay succeeded.

**Post-decision compatibility clarification (1.3.10 stabilization):** explicit
replay material defaults to the same allowlisted, non-PII/non-restricted
projection as the ordinary snapshot. Actual omitted input facts and
unrepresentable operational fault inputs make material partial. An additional
explicit private-retention opt-in may freeze only replay-allowlisted sensitive
facts; this must remain a private artifact under the caller's retention controls.
A recalculation on a different decision-set digest is never a successful
historical replay, even when output and explanations match. These behavioral
guards do not change the frozen v1.3.8 schema.

Persisting a business record (such as an invoice) alongside its decision
snapshot is owned by the application and declares its own effects (atomic write
when required by the invoice workflow). Snapshots are runtime evidence and never
modify canonical Model definitions, requirements, or workflow state.

### 6. Bounded differential comparison and alignment with issue #99

Behavioral diff (`lekalo/temporal-decision-diff/v1.3.8`) compares two pinned
decision set revisions (`base` and `candidate`) on one frozen scenario corpus:

- Separates **structural semantic diff** (added/removed/modified rules) from
  **observed behavioral diff** across corpus scenarios.
- Classifies per-case deltas into `unchanged`, `outcome-changed`,
  `winner-changed-same-outcome`, `reason-changed-same-winner`,
  `resolution-transition`, `applicability-changed`, and `error-or-unsupported`.
- Never classifies operational failures or `unsupported` cases as proven
  equivalence or proven behavioral difference (`verdict: "inconclusive"`).
- Emits privacy-safe counterexamples reusing the snapshot evidence shape without
  requiring any persistence backend.
- Explicitly bounds conclusions to the tested corpus (`testedCorpusOnly: true`,
  `universalEquivalenceClaimed: false`).

**Relationship to issue #99:** Issue #99 defines cross-target behavioral
equivalence checks across generated implementations (events, entity state,
transactions, authorization, dual-run/shadow adapters). Temporal decision diff
reuses #99's core discipline (exact provenance pins, error-is-not-diff,
privacy-safe counterexamples, no claim beyond tested domain) as a bounded
temporal-rule differential profile rather than duplicating a general
cross-target equivalence engine.

## Consequences

- Existing Model schemas, IR digests, and `policy` semantics stay completely
  unchanged and backward-compatible.
- The core reference evaluator, validator, snapshot verifier, replay checker,
  and behavioral diff live in `lekalo-core::temporal_decisions` outside
  `lekalo-kernel`, keeping kernel boundaries clean and builds fast.
- Declarations and reference execution are explicitly documented as a bounded
  conformance profile and never claim automatic production runtime or native
  framework (e.g., Laravel Rulebook) equivalence.
- Combining multiple winning outcomes (e.g., stacking discounts/taxes), admin
  UI editing, workflow orchestration, and production shadow-mode execution
  remain explicitly out of scope for this increment.
