# Storage introspection

- Contract: `contracts/storage-introspection.schema.v0.4.0.json`
- Wire discriminator: `lekalo/storage-introspection/v0.4.0`
- Contract identity: `dev.lekalo.storage-introspection@0.4.0`
- Status: implemented (issue #117)

One adapter-produced, read-only schema introspection of one explicitly
configured test schema in explicit checked mode. The runtime adapter —
never the core — runs the read-only information-schema queries against
the named test schema and emits this document; the core validates it
and compares it against a declared projection. The core never speaks to
a database.

## The checked-mode flow

1. The runtime adapter runs read-only queries over
   `information_schema.{TABLES,COLUMNS,STATISTICS,KEY_COLUMN_USAGE,...}`
   plus the exact server variables (`@@version`, `@@sql_mode`,
   `@@character_set_server`, `@@collation_server`, `@@time_zone`,
   `@@default_storage_engine`) against one explicitly named **test
   schema** — the `scan.schema` capability operation.
2. The adapter emits one `lekalo/storage-introspection/v0.4.0`
   document: `mode: "checked"`, `readOnly: true`, the exact engine
   identity echo, the one bound `testSchema`, the observed tables with
   columns/indexes/foreign keys, and the `observedDigest` over the
   canonical observed payload.
3. `lekalo storage introspect-check --projection P --evidence E --namespace mysql` runs
   the pure drift comparison: declared-vs-observed per
   table/column/index/collation with the closed drift kinds
   (`missing-table`, `type-mismatch`, `collation-mismatch`,
   `missing-index`, `engine-mismatch`, `sql-mode-mismatch`,
   `version-mismatch`). Drift is data, never a guessed repair.
   All eight kinds fire: the engine echo is compared against the
   projected namespace (token, sql-mode baseline, declared release
   line), column types compare base family and numeric parameters
   (`varchar(200)` vs `varchar(64)` drifts; a `unsigned` presentation
   suffix does not), and observed column collations are answered
   against the declared table collation or projection text default.
   Server variables must be normalized before emission: `@@version`
   reduces to the leading `major.minor.patch` triple.

## Catalog type comparison for v0.4.0

A project with a locked SQL service uses that service to compare column types
in `storage introspect-check`. This includes the SQL binding of the component
that contains the invocation directory. The operation name is
`storage.compare-types`. A project with only the legacy catalog service
continues to use its original protocol. For example, an existing services
mapping may select `sql: "gh/ichinya/lekalo-sql"` (or legacy
`storage-catalog/mysql: "gh/ichinya/lekalo-sql"`).
A selected SQL service that refuses the request or lacks the capability
returns a comparison diagnostic. The v0.4.0 evidence format, projection and
drift kinds remain the same.

## Compare normalized SQL snapshots

`lekalo storage catalog-check` compares a declared snapshot and an observed
snapshot of the same dialect. Both documents follow the
[storage catalog v1.0.0 schema](../contracts/storage-catalog.schema.v1.0.0.json).
The producer supplies the table namespace and name, column names, type
spellings and nullability. The CLI works offline with these saved documents.
Live capture, indexes, keys, constraints and migration planning are outside
the scope of this format.

A minimal project can select the SQL service in `lekalo.yaml`:

```json
{
  "schema": "lekalo/runtime-config/v1",
  "components": {},
  "services": {"sql": "gh/ichinya/lekalo-sql"}
}
```

From the project directory, lock the package and compare the example
[declared](../tests/fixtures/storage-introspection/catalog/sqlite-declared.json)
and [observed](../tests/fixtures/storage-introspection/catalog/sqlite-observed.json)
documents:

```sh
lekalo runtime lock
lekalo --json storage catalog-check --declared sqlite-declared.json --observed sqlite-observed.json
```

The example reports a type mismatch and a nullability mismatch for
`score` on table `Task.Items` in namespace `main`. The SQLite service
also sees the empty declared spelling for `body/raw` and compares its
affinity to the observed `BLOB`. The host preserves both original strings.

Use `--project DIR` to select the project from another directory or
`--component ID` to select a configured component explicitly. Input file
paths are relative to the invocation directory. By default, the nearest
ancestor `lekalo.yaml` supplies the services and the component containing the
invocation directory supplies its SQL binding. A third-party runtime can use
any valid dialect identifier and advertise
`sql/v1/<dialect>/storage.compare-types`; the project selects its package,
path or executable in the [external services configuration](external-services.md).

The host compares opaque names exactly as supplied. A table coordinate has
a `name` and an optional `namespace`; a column coordinate adds a separate
`column` field. A literal dot or slash stays part of its identifier.
Within a snapshot the table coordinates must be unique, as must column names
within each table. Names contain 1–256 Unicode scalar values. Type spellings
contain 0–256 Unicode scalar values. A snapshot holds at most 512 tables,
256 columns per table and 1 MiB of UTF-8 JSON. Both snapshots must identify
the same dialect.

The external runtime receives one ordered batch of matched type pairs in
`sql.dispatch` and returns one boolean per pair. Drift is reported as data
in `catalogCheck.drifts`, in table and column order. Missing and extra tables
produce one finding per table. Matched tables also report missing or extra
columns, type mismatches and nullability mismatches. Refused inputs, missing
capabilities or malformed provider replies produce diagnostics and a failing
exit status, including when there are zero matching columns.

## Denials

- Credentials, hosts, URLs, ports, users, passwords, and data source
  names are inexpressible: the closed member sets refuse them before
  they can serialize.
- The grammar carries no unchecked form: `mode` is the constant
  `checked`, `readOnly` the constant `true`.
- The evidence binds exactly one test schema name; there is no
  connection string anywhere in the family.
- Evidence absent means `unknown` in any consumer, never clean.

## Diagnostics

Wire and bound refusals use `storage.introspection-invalid`
(LEK-SEP-004); a malformed comparison input uses
`storage.introspection-diff-invalid` (LEK-SEP-005).
