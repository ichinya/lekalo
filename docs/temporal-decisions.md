# Temporal Business Decisions (issues #212–#216)

Status: **Implemented** (ADR-0052)

Temporal business decisions provide a bounded, language-neutral contract for
dated business policies (pricing, billing, commissions, eligibility,
subscription limits) with typed outcomes, complete candidate explanations,
portable immutable decision snapshots, and differential comparison of two
pinned revisions over a frozen scenario corpus.

> **Important boundary:** Declaring a temporal decision set and running Lekalo's
> deterministic reference profile do **not** claim automatic production runtime
> support or native framework (such as Laravel Rulebook) equivalence. Production
> persistence, foreign code purity, and production execution remain owned by the
> application.

## Contracts and ADR

- Architecture decision: [ADR-0052](adr/0052-temporal-business-decisions.md)
- Decision set attachment:
  [`contracts/temporal-decision-set.schema.v1.3.8.json`](../contracts/temporal-decision-set.schema.v1.3.8.json)
  (`lekalo/temporal-decision-set/v1.3.8`)
- Validation & deterministic reference evaluation:
  [`contracts/temporal-decision-evaluation.schema.v1.3.8.json`](../contracts/temporal-decision-evaluation.schema.v1.3.8.json)
  (`lekalo/temporal-decision-evaluation/v1.3.8`)
- Portable decision snapshot, verification & replay:
  [`contracts/temporal-decision-snapshot.schema.v1.3.8.json`](../contracts/temporal-decision-snapshot.schema.v1.3.8.json)
  (`lekalo/temporal-decision-snapshot/v1.3.8`)
- Structural & behavioral diff:
  [`contracts/temporal-decision-diff.schema.v1.3.8.json`](../contracts/temporal-decision-diff.schema.v1.3.8.json)
  (`lekalo/temporal-decision-diff/v1.3.8`)
- Dated pricing fixtures: [`tests/fixtures/temporal-decisions/`](../tests/fixtures/temporal-decisions/)

## Declared Semantics vs Reference Profile vs Production Evidence

| Layer | Responsibility | Guarantees & Limits |
|---|---|---|
| **Declared contract** (`temporal-decision-set`) | Semantic IDs, `policyVersion`, `[from, until)` intervals, explicit priority, typed `outcomeType` (with `nullable`), bounded conditions/outcomes, `modelRef`/`irRef` pins | Closed schema; does not mutate frozen Model `policy` (`allow`/`deny`). Does not prove foreign code purity or runtime equivalence. |
| **Deterministic reference profile** (`lekalo temporal validate`, `evaluate`, `diff`) | Bounded in-memory conformance oracle using explicit `effectiveAt`, `executedAt`, and explicit inputs (no wall clock, no I/O, no side effects) | Evaluates every in-window candidate, skips outside-validity candidates without evaluating them, preserves full candidate breakdown on `no-match`/`conflict`, isolates `operational-error` from fallbacks, and marks opaque/unknown ops `unsupported`. |
| **Production runtime evidence** (`temporal-decision-snapshot`) | Immutable portable record of what was decided for a business record (e.g., an invoice) | Owned and persisted by the application (atomically with the business record when required). Never mutates canonical Model, requirements, or workflow state. |

## Core Semantics

- **Half-open validity intervals `[from, until)`:** `from` is inclusive, `until`
  is exclusive, open bounds are `null`, and empty (`from == until`) or inverted
  (`from > until`) intervals are statically rejected. All RFC 3339 timestamps
  are normalized to exact UTC instants so equivalent instants with different
  offsets (`2026-01-01T00:00:00Z`, `2026-01-01T02:00:00+02:00`,
  `2025-12-31T19:00:00-05:00`) evaluate identically.
- **Separate evaluation and resolution:** Selection metadata is captured before
  condition evaluation. Every in-window rule (including lower-priority
  fallbacks) is evaluated; outside-validity rules are recorded with
  `evaluated: false`, `applicability: "outside-validity"`,
  `role: "outside-validity"`.
- **Single initial resolution strategy (`highest-priority-single-winner`):**
  - Exactly one highest-priority applicable rule produces `status: "winner"`,
    marking lower-priority applicable rules `role: "shadowed"`.
  - Zero applicable rules produce `status: "no-match"`.
  - Multiple applicable rules tied for top priority produce `status: "conflict"`
    with canonically sorted `conflictingRuleIds`. Rule declaration/registration
    order never breaks ties or changes canonical output order
    (`priority-desc-rule-id-asc`).
  - Applicable rules with `outcomeType.nullable: true` may return a legitimate
    `{"kind": "null"}` value (`outcomePresent: true`), distinct from
    non-applicability (`outcomePresent: false, outcome: null`).
- **Operational failure isolation:** Dependency or operational failures
  propagate as `status: "operational-error"` and never degrade into
  `does-not-apply` or silently activate a lower-priority fallback.
- **Static overlap & coverage honesty:** Equal-priority overlapping windows are
  classified as `definite-conflict` only when both rules are unconditional or
  share structurally identical portable conditions; overlapping rules with
  distinct or `opaque` conditions are reported as `potential-conflict`. Opaque
  foreign predicates cannot establish complete coverage from metadata alone.

## Reading a Snapshot vs Recalculating vs Replaying

1. **Reading a saved snapshot (`decisionEvidence`):** Explains *what was
   originally decided and why* for a business record (e.g., `invoice:INV-2026-001`),
   verified via `integrityDigest` (`lekalo temporal snapshot-verify`). Remains
   immutable even after rules or live objects change.
2. **Recalculating on an old `effectiveAt`:** Running `evaluate` with an old
   business date against *currently deployed* rules/code. Useful for what-if
   analysis, **not** guaranteed to reproduce historical decisions when rules or
   dependencies changed.
3. **Deterministic replay (`lekalo temporal replay`):** Re-executes the decision
   using explicit frozen `replayMaterial` (`frozenInputs`, `dependencyVersions`,
   `executableSemanticsVersion`). If `replayMaterial` is absent or marked
   `partial`, replay fails closed (`replay-material-missing`) and never claims
   success. Even if all comparison fields match, a different decision-set
   digest is a recalculation, not historical replay: status `diverged`, exit
   code 1, and `decisionSetDigestMatch: false`. Historical reproduction
   requires the exact pinned digest.

### Privacy and Persistence Boundary (Invoice Example)

- Live subject/context/rule objects are never implicitly serialized.
- `inputFactProjection` applies an explicit allowlist
  (`includeInReplayProjection: true` and not `pii`/`restricted`) and lists every
  omitted field in `omittedFields`. An integrity digest never authorizes
  retaining or exporting private data.
- `--include-replay-material` freezes only the same allowlisted input facts.
  Any supplied value omitted by the privacy/allowlist policy, or operational
  fault input not representable by the replay contract, forces
  `replayMaterial.completeness: "partial"`. Missing material is never
  reconstructed from live state or silently treated as complete.
- To explicitly retain PII/restricted replay-allowlisted facts, an authorized
  caller may additionally pass `--include-private-replay-material` with
  `--retention-policy <PRIVATE_POLICY>` and a new `--output <FILE>`. The
  ordinary projection remains unchanged; undeclared or non-allowlisted facts
  are still not frozen. The private snapshot must not be shared as diagnostic
  output. The CLI disallows `--json` for this option and creates a new file
  (owner-only permissions on Unix); the caller must select a private directory,
  enforce access/retention policy and protect the artifact on every platform.
  Application callers use `SnapshotOptions::include_private_replay_material`
  with explicit `retention_policy`; the boolean and label do not confer actual
  authority. Existing snapshots are not automatically sanitized. Decision
  evidence itself (including outcome, diagnostics and record references) may
  carry sensitive data and must be reviewed separately.
- For an invoice, the application owns storing the invoice record and its
  decision snapshot together in one atomic transaction (`atomicityRequired: true`).
  Lekalo requires no storage backend and never mutates canonical Model,
  requirements, or workflow state from runtime snapshots.

## Behavioral Diff and Alignment with Issue #99

`lekalo temporal diff` compares two pinned revisions (`base` and `candidate`) on
one frozen scenario corpus:

- Separates **structural semantic diff** (added/removed/modified rules) from
  **observed behavioral diff** across corpus scenarios.
- Distinguishes `unchanged`, `outcome-changed`, `winner-changed-same-outcome`,
  `reason-changed-same-winner`, `resolution-transition` (`winner` ↔
  `no-match`/`conflict`), `applicability-changed`, and `error-or-unsupported`.
- Never interprets operational failures or `unsupported` cases as proven
  equivalence or proven behavioral difference (`verdict: "inconclusive"`).
- Emits privacy-safe counterexamples reusing snapshot evidence digests without
  requiring any persistence backend.
- Explicitly bounds conclusions to the tested corpus (`testedCorpusOnly: true`,
  `universalEquivalenceClaimed: false`).
- **Issue #99 boundary:** Reuses issue #99 verification discipline (exact pins,
  error-is-not-diff, privacy-safe counterexamples, tested-domain limits) as a
  bounded temporal-rule differential profile without duplicating the general
  cross-target equivalence engine.

## CLI Reference

- `lekalo temporal validate <SET>` — statically validate a temporal decision set
  (IDs, half-open intervals, outcome types, bounds, equal-priority overlaps,
  coverage policy).
- `lekalo temporal evaluate <SET> --input <FILE>` — evaluate a temporal decision
  set under explicit `effectiveAt`, `executedAt`, and inputs in the
  deterministic reference profile.
- `lekalo temporal snapshot <SET> --input <FILE> --record-kind <KIND> --record-id <ID> [--association <LABEL>] [--include-replay-material] [--include-private-replay-material --retention-policy <PRIVATE_POLICY> --output <NEW_FILE>] [--output <FILE>]` — create a portable immutable snapshot separated from pure evaluation.
- `lekalo temporal snapshot-verify <SNAPSHOT>` — verify snapshot canonical
  `integrityDigest`, `snapshotId`, and portability limits.
- `lekalo temporal replay <SET> --snapshot <SNAPSHOT>` — replay a snapshot using
  its frozen `replayMaterial`, failing closed when replay material is missing or
  incompatible.
- `lekalo temporal diff <BASE> <CANDIDATE> --corpus <FILE>` — compare structural
  and behavioral differences of two pinned revisions over a frozen scenario
  corpus.
