# ADR-0051: The MCP Tool Transport Attachment

Date: 2026-12-21
Status: accepted for issue #187

## Context

In Model 0.8.0 and 1.3.6, `endpoint` represents an HTTP route and requires
`method` and `path`. In Model Context Protocol (MCP) applications, multiple
tools share one transport endpoint while exposing distinct tool identities
(`server` + `name`), distinct JSON input schemas, and distinct result shapes
(structured content, text/image content, and `isError` tool errors). Modeling
every MCP tool as a synthetic `POST /mcp` HTTP `endpoint` erases tool identity
and conflates HTTP wire semantics with MCP tool semantics.

Separately, Lekalo's own MCP server (issue #33, `lekalo mcp`) exposes Lekalo's
analysis surfaces to agents; it does not model a consumer application's MCP
API. Issue #187 defines the consumer-facing MCP tool transport contract.

## Decision

### 1. Independent typed attachment family, not a new Model kind

MCP tool declarations live in one closed, versioned attachment family —
[`contracts/transport-mcp.schema.v1.3.7.json`](../../contracts/transport-mcp.schema.v1.3.7.json)
(`lekalo/transport-mcp/v1.3.7`, identity `dev.lekalo.transport-mcp@1.3.7`) —
following the `transport-http` (ADR-0042) and `authorization` (issue #25)
attachment architecture:

- Canonical per-project home: `lekalo/transport-mcp.yaml` (optional;
  HTTP-only and attachment-free projects remain byte-identical).
- Binds one `projectId`, one exact `modelRef` (`0.2.16`, `0.8.0`, or `1.3.6`
  plus source digest), and one exact `irRef` (identity plus canonical IR
  digest).
- Pure declaration and validation data: never executes tools, never scans
  FastMCP source code, and never carries runtime principals, secrets, or URLs.

### 2. Shared semantic operations across HTTP and MCP

Each tool binds `(server, name)` on a declared MCP server/surface to one
semantic Model `command` or `query` (`invokes`). The exact same semantic
operation can simultaneously be exposed by a Model HTTP `endpoint` +
`lekalo/transport.yaml` (`transport-http`) and by one or more MCP tools in
`lekalo/transport-mcp.yaml` (`transport-mcp`) with independent wire schemas and
transport identities. Duplicate `(server, name)` pairs within a server refuse;
missing or non-command/query `invokes` targets refuse.

### 3. Provable bounded JSON Schema subset with explicit unsupported refusal

`inputSchema` and `result.structured.schema` admit only a closed, bounded JSON
Schema subset:

- Root schemas must be `type: "object"` with explicit `properties` and
  `additionalProperties: false`.
- Allowed types: `object`, `array`, `string`, `integer`, `number`, `boolean`,
  `null` (no unconstrained `{}` or union type arrays).
- Allowed keywords: `type`, `properties`, `required`, `additionalProperties`
  (must be `false`), `items`, `enum`, `const`, `minLength`, `maxLength`,
  `minimum`, `maximum`, `minItems`, `maxItems`, `format` (`date-time`, `date`,
  `uuid`, `email`, `uri`), `description`, `default`.
- Bounded recursion depth (`8`), properties per object (`64`), total nodes
  (`256`), and enum cardinality (`64`).
- Unknown or unsupported JSON Schema constructs (`$ref`, `$defs`, `allOf`,
  `anyOf`, `oneOf`, `not`, `if`/`then`/`else`, `patternProperties`, `pattern`,
  `unevaluatedProperties`, `prefixItems`, etc.) explicitly refuse as
  unsupported (`transport.capability-unsatisfied` /
  `schema-construct-unsupported`) and never degrade to unconstrained success.

### 4. Explicit input, result, and authorization bindings

- **`inputBindings`** explicitly connect wire properties in `inputSchema` to
  declared command inputs (`input.<name>`) or query inputs/parameters with
  type and requiredness compatibility checks. Every required operation input
  and every declared top-level wire property must be bound.
- **`result`** distinguishes:
  - `structured`: bounded JSON Schema + field bindings to `output` /
    `output.<name>` of the invoked operation's `returns` contract;
  - `content`: typed `text` or `image` content blocks with validated MIME types
    and optional `output` / `output.<name>` bindings;
  - `errors`: explicit `#62` error identity mappings with `isError: true` plus
    optional category `errorDefaults`, checked against the bound `#62` error
    union (complete union mapping enforced under `--strict`).
- **`auth`** references the closed `#25` actor vocabulary, optional `roles`,
  and optional `policyRef` resolved against Model `policy` symbols and
  `lekalo/authorization.yaml` when present.

### 5. Diff, impact, context, and native-binding freshness

- `transport_mcp::compare` classifies every tool rename, schema narrowing,
  binding change, result change, and auth change into `breaking`,
  `non-breaking`, or `policy-change`.
- `lekalo transport mcp validate|inspect|diff|impact` exposes the full family
  CLI without colliding with `lekalo mcp` (#33).
- When `lekalo/transport-mcp.yaml` is present in a project, `lekalo validate`,
  `lekalo diff`, `lekalo impact`, and `lekalo context` incorporate MCP tool
  validation, diff, affected-tool impact, and operation context projections
  additively while preserving the frozen HTTP-only envelopes verbatim when the
  file is absent.
- Each tool links its freshness (`current`, `stale`, `unknown`, `unbound`) to
  its selected native binding (`nativeBinding`, defaulting to `invokes`) in
  `.lekalo/observed/`.

## Consequences

- `lekalo/transport-mcp.yaml` is admitted in `CANONICAL_ROOT_ENTRIES` in both
  `project_fs.rs` and `scripts/check-structure.mjs`, and documented in
  `docs/canonical-structure.md`.
- Diagnostics reuse the existing registered `transport.*` (`LEK-TRN-001..009`)
  family with deterministic `detail` tokens so frozen
  `diagnostic-registry.v0.8.0.json` and `explain` remain consistent without
  registry churn.
- Preceding HTTP-only Model (`0.2.16`, `0.8.0`, `1.3.6`), IR, `transport-http`,
  `context-capsule`, `impact`, and `semantic-diff` contracts remain unchanged.
