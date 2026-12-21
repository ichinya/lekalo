# ADR-0050: External runtimes, portable framework rules, and evidence packs

Date: 2026-12-21
Status: accepted for issue #197

## Context

Supporting a new web framework, ORM, schema library, or language previously
required adding framework-specific code, closed protocol vocabularies, and
versioned schema copies inside `lekalo-core`. At the same time, [ADR-0029](0029-composable-target-profiles.md)
established composable target profiles (`dev.lekalo.target-components`) for the
built-in target protocol, where component ids remain a closed, reviewed core
registry.

Two needs diverged cleanly:

1. **Built-in target profiles (ADR-0029)** govern closed axis composition
   (`runtime`, `storage`, `transport`, `testing`, `analysis`, `deployment`) and
   resolved lock snapshots on the legacy target-protocol seam.
2. **External runtimes, portable rules packs, and pinned evidence packages**
   must let any repository add or compose framework checks and observed evidence
   families (including an unknown third-party runtime such as `lekalo-zen`)
   without editing `crates/lekalo-core` or rebuilding the Lekalo binary.

## Decision

1. **Versioned config homes outside the closed Model.**
   - Component runtimes, portable rules packs (`lekalo/contract-rules/v1`), and
     external services live in `lekalo.yaml` (`lekalo/runtime-config/v1`) and
     are pinned in `lekalo.runtime.lock` (`v2`/`v3`), never inside the closed
     `lekalo/project.yaml` Model schema.
   - Observed scan evidence families and declarative binding rules
     (`lekalo/evidence-binding-rules/v1.3.1`) live in `lekalo.evidence.json`
     (`lekalo/evidence-config/v1`), pinning each package's `payload.schema.json`
     and optional `bindings.json` by exact SHA-256 digests.
   - Project-owned JSON Schemas live under `lekalo/contracts/<name>/<version>.schema.json`
     and are pinned in `lekalo.lock`.
2. **Relationship to ADR-0029 composable target profiles.**
   - ADR-0029 remains authoritative for legacy target-protocol profile
     resolution and portability reports; its closed component vocabulary is not
     reopened for arbitrary third-party frameworks.
   - Framework/rules packs compose per component through explicit capabilities
     (`requires`) and optional `bindings` APIs negotiated against the selected
     external runtime (`describe`), rather than by hardcoded framework or
     language names in core.
3. **Strict evidence-only semantic boundary.**
   - A framework or rules pack describes structural evidence extraction, JSON
     Schema Draft 2020-12 fact validation, and declarative candidate binding
     projections (`kind`, `identity`, `match`, `source_roles`).
   - A pack never defines canonical business semantics and never auto-confirms
     or auto-promotes bindings into the canonical Model. Business rules remain
     owned by the application's Model (`lekalo/modules/**`), and user
     confirmation remains explicit.
4. **Explicit multi-pack composition and conflict refusal.**
   - Multiple rules packs on the same component compose when they bind
     disjoint capabilities (for example `http.routes/v1` alongside
     `mcp.tools/v1`, or `storage.tables/v1` alongside `validation.schemas/v1`),
     or when pure portable policy packs (declaring no `bindings`) share a
     capability.
   - Duplicate package ids refuse with `rules-duplicate`.
   - Two packs on the same component that both declare `bindings` claiming the
     same capability (or the same binding API when `requires` is empty) refuse
     at both `runtime lock` and lock verification time with
     `runtime.incompatible` (`detail: "rules-capability-conflict"`, exit 5),
     preserving any existing lock. First-by-name silent selection is forbidden.
5. **No implicit inheritance across workspace roots.**
   - In a parent workspace (`lekalo.workspace.yaml`), every child remains an
     independent root with its own `lekalo.yaml`, `lekalo.runtime.lock`,
     `lekalo.lock`, and observed index.
   - Rules configured at the parent root never apply implicitly to physically
     nested children; cross-project contracts flow only through explicit
     `exports`/`imports` with consumer-owned digest pins.

## Consequences

- Adding a new framework pack or unknown language runtime requires zero edits
  to `crates/lekalo-core` or `crates/lekalo-kernel` and never requires
  rebuilding the Lekalo binary.
- Conflicting capability providers on a single component fail closed before
  lock publication and before runtime execution.
- Legacy ADR-0029 target profiles and observed/contracted Model workflows keep
  their frozen wire contracts and unchanged output for projects without packs.

## References

- [External runtimes and portable rules](../external-runtimes.md)
- [Binding registry](../bindings.md)
- [Project JSON Schemas](../project-schemas.md)
- [ADR-0029](0029-composable-target-profiles.md)
