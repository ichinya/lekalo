# taskhub-scans (issue #49 pilot)

`public-fixture`. The pinned observed-scan document for the TaskHub pilot.
The [TypeScript package's replay instructions](https://github.com/ichinya/lekalo-typescript/blob/8f0dddd551a80695e75c599bf6025a5af74d19eb/README.md#инструменты-node-и-архивный-скан-taskhub)
reproduce the committed bytes with the historical scanner bundle at
`96abbf9d11fb6807b61a50cc389dc07e2e2f4634`.

Provenance boundary: `stableKey`, `location`, `fingerprint`,
`candidates`, `mappingConfidence`, the adapter identity, and the
`revision` are kernel-derived; the closed `kind`, the structural
`evidence`, the snake_cased semantic `id`s, and the endpoint rows are
authored to the observed-scan grammar from the fixture sources (the
wire transport cannot carry this document — 128-byte detail tokens,
module-granular kernel edges). The committed fixture `.env` is outside
every scan read root and is never read.
