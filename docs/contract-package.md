# Contract packages (issue #365)

A contract package is a **portable, verifiable directory** holding one
service interface — today an OpenAPI document and every local `$ref`
dependency it reaches — that a consumer verifies without the source
project, a runtime, or the network. It is the publication unit of the
service contract registry (#364): the registry (#366) and the local
install (#369) move it, and the comparison modes (#371) read it.

The package never rewrites the document. Files ride byte-for-byte at
their source-relative paths, so any OpenAPI tool opens the entry
document inside the package exactly as it did in the source tree. The
package digest depends on neither the build root, the build time, nor
the host OS.

Decision record: [ADR-0053](adr/0053-portable-contract-package.md).

## Where it lives

- **`lekalo_core::contract_package`** (`crates/lekalo-core/src/contract_package/`)
  owns the format: document parsing, reference walking, the structural
  checks, the manifest and its digest, `build` and `verify`.
- **`contracts/contract-package.schema.v1.3.9.json`** is the published
  manifest shape; the `contract-package` gate validates the wire vectors
  under `tests/fixtures/contract-package/wire/`.
- **The workspace export mechanism** delivers it — see
  [external runtimes](external-runtimes.md) for the declared form.

## Layout

```
<package>/
  manifest.json        the manifest; never listed among the files
  openapi.yaml         the entry document, exactly as the author wrote it
  schemas/order.yaml   every local $ref dependency, at its source-relative path
  license.txt          the declared license text, when one is packaged
```

The package root is the entry document's directory. A build copies the
entry document, every document a chain of local `$ref` members reaches,
and the declared license text — nothing else from the tree.

## The manifest

| Member | Meaning |
| --- | --- |
| `schemaVersion`, `identity` | The package format: `lekalo/contract-package/v1.3.9`, `dev.lekalo.contract-package@1.3.9`. |
| `format` | `name` is `openapi`; `dialect` is the entry document's declared version, `3.1.0` or `3.0.0`. |
| `publisher.id` | The publisher's identifier. |
| `contract.id`, `contract.version` | The contract and its **publication version** (SemVer). |
| `document.infoVersion` | The entry document's own `info.version`, copied verbatim. Information only. |
| `entry` | The entry document's path. |
| `license` | Optional: `spdx`, and when a text is packaged `file` with its `fileDigest`. |
| `provenance` | `generator`, `generatorVersion`, and `projection` when the entry is a rendered document: the `x-lekalo-provenance` digest references (`modelRef`, `irRef`, `transportRef`, `generator`). How a package was built is not part of its identity. |
| `files[]` | Every packaged file: `path`, `digest`, `bytes`. Sorted by path. |
| `packageDigest` | The package digest (below). |

Three versions live side by side and never substitute for one another:
the **format** (`schemaVersion`, the product version of the implementing
commit — [versioning](versioning.md)), the **publication**
(`contract.version`), and the document's `info.version`. The manifest
carries no absolute path and no timestamp: `provenance` is the only
place origin is described, and it admits digest references only.

Identifiers (`publisher.id`, `contract.id`) are 1–48 bytes of
`[A-Za-z0-9._-]`. Package paths are portable project paths: `/`-separated,
NFC, lowercase, segments of at most 64 portable bytes, no `.` or `..` —
the grammar of [`structure.path-*`](diagnostics.md). A tree holding
`schemas/User.yaml` must be renamed before it can be packaged. `verify`
admits exactly the published shape above, and the builder checks every
manifest it emits against it, so a built package is always one `verify`
admits.

## Rules

### References

Only string-valued `$ref` members are followed. A member literally named
`$ref` with an object value is a property called `$ref`.

- `#fragment` stays in the referencing document.
- `path#fragment` is resolved lexically against the referencing
  document's directory. Normalization may not climb above the package
  root (`ref-outside-root`).
- A URI scheme, a URN, a network-path (`//host/…`) or a root-absolute
  reference is refused as `ref-not-local`. **The build never fetches
  anything** and follows no remote reference.
- A fragment is a JSON Pointer, a `$anchor` name, or (OpenAPI 3.0
  style) a top-level `definitions` key; the target must exist
  (`ref-unresolved`). The refusal names the file and the JSON Pointer
  of the `$ref` that failed.
- **Cycles are legal.** The walk keeps a visited set, so two documents
  that reference each other terminate instead of looping.

### Line endings, file order, and SHA-256

Every file is UTF-8 text without a BOM or NUL, with CR and CRLF
normalized to LF. The build stores the normalized bytes; the build
**and** the verify hash the normalized bytes, so a CRLF re-encoding in
transit (a Windows checkout, a copy through a text-mode tool) never
changes a digest.

- `files[].digest` is `sha256:<hex>` over the file's normalized bytes.
- `files[]` is sorted by path; `manifest.json` is never listed.
- `packageDigest` is `sha256:<hex>` over
  `"lekalo/contract-package/1\n"` followed by the canonical manifest —
  compact JSON with byte-sorted keys — with `packageDigest` emptied.
  Changing any file, the publication version, or any other member
  changes it; moving the package does not.

### Limits

One file is at most 4 MiB (the OpenAPI document bound), a license text
at most 64 KiB, a package at most 256 files and 32 MiB. A build enforces
the package bounds while it walks: a reference graph wider than the bound
stops at the bound instead of being read whole. YAML documents
are bounded to 100 000 nodes and 64 nesting levels.

### Documents

YAML is parsed in full — block and flow style, anchors, aliases, and
merge keys — on the pinned `saphyr-parser`; JSON is read natively.
Refused: duplicate mapping keys, multiple documents, tags,
non-scalar mapping keys, and non-finite numbers. The YAML core schema
applies, so an unquoted `openapi: 3.1.0` is the string `"3.1.0"`, and
`'200':` status codes may be written unquoted.

### Structure

The package does not re-declare the OpenAPI grammar: the meta-schema
pass belongs to the contract gate ([OpenAPI](openapi.md)). Before a
document becomes a published contract the builder refuses this closed
set, each with the JSON Pointer of the offending member:

| Rule | Refuses |
| --- | --- |
| `format-unsupported` | An `openapi` member other than `"3.1.0"` or `"3.0.0"`. |
| `structure-root`, `structure-info` | A non-object root; `info` without string `title` and `version`. |
| `structure-root-member` | `servers`, `security`, `tags` not arrays; `externalDocs`, `webhooks` not objects. |
| `structure-components`, `structure-paths`, `structure-path-item` | A non-object `components` member, `paths`, or path item. |
| `structure-path-item-key` | Operation-only keys on a path item: `responses`, `requestBody`, `operationId`, `callbacks`, `tags`, `deprecated`. |
| `structure-path-item-member` | A non-string `summary`/`description` or non-array `servers`/`parameters` on a path item. |
| `structure-operation`, `structure-operation-responses` | A non-object operation; an operation without an object `responses`. |
| `structure-operation-member` | A mistyped `operationId`, `parameters`, `requestBody`, `callbacks`, `security`, `servers`, `tags`, or `deprecated`. |

Unknown members and `x-*` extensions pass through untouched: the
package is a delivery vehicle, not a linter.

### Trust boundary

Build and verify read bytes only. Nothing in a package is executed, no
publisher code runs, no network is touched. Installation of a contract
grants no permission to execute code (#364). Files are reached through
the confined project filesystem: regular files only — symlinks,
junctions, hard links, and special files are refused — and only through
the portable path grammar.

## Commands

| Command | Effect |
| --- | --- |
| `lekalo workspace export <name> --out <dir>` | Build a declared `contract` export and write the package; prints the public-contract bundle whose `digest` is the package digest. Other export kinds refuse `--out`. |
| `lekalo workspace package build <document> --id <id> --version <semver> --publisher <id> --out <dir>` | Build from a standalone document without a workspace; the document's directory becomes the package root. Optional `--license-spdx <expr>` and `--license-file <path>`. |
| `lekalo workspace package verify <dir> [--digest sha256:<hex>]` | Verify offline: the manifest's closed shape and digest, every listed file's bytes, and that the entry document still opens with every reference resolving inside the package. `--digest` pins the expected package digest. |

`--out` must name a directory that does not exist or is empty; the
build writes exactly `manifest.json` plus the listed files.

## Diagnostics

Every refusal is one `contract-package.<rule>` token. A **document**
problem rides the registered `openapi.input-invalid` rule and carries
the file and JSON Pointer:
`contract-package.<rule>:file:<path>:pointer:<json-pointer>`. A
**package** problem rides `runtime.refused`:
`contract-package.<rule>[:<subject>]`.

| Rule | Channel | Meaning |
| --- | --- | --- |
| `format-unsupported`, `structure-*` | document | The closed structural set above. |
| `ref-unresolved`, `ref-not-local`, `ref-outside-root` | document | A reference that does not resolve, is not local, or climbs out of the root. |
| `document-empty`, `document-syntax`, `document-duplicate-key`, `document-unsupported`, `document-limit`, `document-encoding` | document | The document could not be read as YAML or JSON. |
| `identifier`, `version`, `license-spdx`, `license-file` | package | A malformed publisher, contract, version, or license declaration. |
| `root-unreadable`, `file-missing`, `file-unreadable`, `file-bytes`, `file-type`, `path-denied` | package | The root or a file could not be read through the confined filesystem. |
| `package-limit` | package | More than 256 files or 32 MiB. |
| `manifest-closed-shape`, `manifest-identity`, `manifest-dialect`, `manifest-provenance`, `manifest-identifier`, `manifest-version`, `manifest-digest`, `manifest-files`, `manifest-entry`, `manifest-license` | package | The manifest violates the published shape or its invariants. |
| `package-digest-mismatch`, `file-digest-mismatch` | package | The manifest or a listed file was changed after the build. |
| `output-not-empty`, `output-unwritable` | package | `--out` names a non-empty or unwritable directory. |

All refusals exit `1`.

## Example

`tests/fixtures/contract-package/weather-api/` is a synthetic service
tree (`example/weather-api@1.2.0`, OpenAPI 3.1 with flow-style YAML and
`$anchor` references across three documents); its manifest is
`tests/fixtures/contract-package/wire/valid/minimal.json`. The package
digest of that build is `sha256:db00f6c66989b289611572953b77d440dda1ba1b5d78b8e0a45fdca36f742651`
on every supported platform.

## Non-goals

No archive format: the directory is the package, packing is a
transport concern of the registry (#366) and the install (#369). No
`lekalo.lock` pin (#369). No comparison of two packages (#371). No
message contracts (#374). Only `$ref` is followed — `$dynamicRef` and
`discriminator.mapping` are not. No structural rule beyond the closed
set above: the package is not an OpenAPI linter.
