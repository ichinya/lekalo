# ADR-0053: The portable contract package

Date: 2027-01-01
Status: accepted for issue #365

## Context

Issue #364 asks for a public registry of service contracts where a
consumer without the provider's source, Git access, or file system
finds a published API version, installs it, and verifies a client —
offline after installation. Issue #365 is its foundation: a portable
package built from the OpenAPI YAML or JSON a service already stores,
verifiable without the source project, a runtime, or the network.

The repository already had the pieces of a manifest with per-file
hashes (`adapter_package`), a canonical domain-separated digest
(`module_api::wire`), a confined filesystem (`project_fs`), and a
workspace export mechanism whose output is one JSON document on stdout.
It had no package with files, no way to follow an OpenAPI document's
local references, and its only YAML frontend is deliberately closed:
no flow style, no anchors, no merge keys — which refuses the ordinary
hand-written OpenAPI YAML the issue starts from.

## Decision

### 1. The package is a directory, not an archive

`manifest.json` plus the entry document and its dependencies at their
source-relative paths. No tar or zip exists in the workspace crates, the
tracked-file policy forbids committed archives, reading without
executing publisher code is trivial, and any OpenAPI tool opens the
entry document unchanged. Packing for transport belongs to the registry
(#366) and the install (#369), which can archive the same directory
later without redefining the format.

### 2. Files ride byte-for-byte; references are never rewritten

The package root is the entry document's directory, so relative
references stay valid as written. Converting YAML to canonical JSON was
rejected: the repository has no YAML emitter, and re-serializing a
foreign document changes what the author published. The only
transformation is line endings — CR and CRLF to LF — applied at build
and again at verify, so a digest survives a Windows checkout.

### 3. One digest over a canonical manifest, under a domain

`packageDigest` is the SHA-256 of `lekalo/contract-package/1` plus the
canonical (byte-sorted, compact) manifest with the digest member
emptied — the `module_api::wire` recipe. The manifest holds only
relative paths and digests, never a root or a timestamp, so the same
tree gives one digest in any root on any OS. Three versions stay
separate members: the format (`schemaVersion`), the publication
(`contract.version`), and the document's `info.version`.

### 4. Local references only; remote references are refused, never fetched

`$ref` members are followed lexically inside the root; anything with a
scheme, a URN, a network path, or a root-absolute spelling refuses as
`ref-not-local`, and climbing above the root refuses as
`ref-outside-root`. Cycles are legal — the walk keeps a visited set.
Build and verify read bytes only; installation grants no execution.

### 5. The package paths follow the portable project grammar

Lowercase, NFC, no traversal, 64-byte segments — the `project_fs`
grammar every confined read already enforces. Name conflicts between
files that differ only by case therefore cannot arise, and a tree with
`schemas/User.yaml` is renamed before it can be packaged. Reads go
through `project_fs::Fs`: regular files only, no links.

### 6. A permissive YAML frontend for foreign documents

The package parses YAML in full on the pinned `saphyr-parser`: block and
flow style, anchors, aliases, merge keys; duplicate keys, multiple
documents, tags, non-scalar keys, and non-finite numbers refuse. The
closed loader frontend stays closed for Lekalo's own inputs; a package
ingests documents Lekalo did not write, and `required: [id, name]` is
how their authors spell them. JSON is read natively with
duplicate-key rejection.

### 7. A closed structural set with pointers, not a meta-schema pass

The package does not re-declare the OpenAPI grammar (ADR-0043 keeps the
meta-schema in the contract gate). It refuses the closed set the issue
names — unsupported dialect, missing `info`, operation-only keys on a
path item such as a path-level `responses`, an operation without
`responses`, mistyped known members — each with the JSON Pointer of the
offending member.

### 8. Diagnostics reuse two registered rules

A document problem rides `openapi.input-invalid`; a package problem
rides `runtime.refused` through `runtime::outcome`, as every workspace
refusal already does. The detail token is `contract-package.<rule>`
with the file and pointer when a document names one. No diagnostic
registry entry was added.

## Consequences

- `lekalo workspace export <name> --out <dir>` is the first workspace
  export that writes files; `--out` is refused for the other kinds, which
  stay stdout-only.
- `lekalo workspace package build|verify` serves documents without a
  workspace; the registry client (#370) will call the same builder.
- Packages from an earlier generator version stay verifiable: the
  manifest pins the generator by identifier, and `generatorVersion` is
  informational.
- A full-YAML frontend is a larger parsing surface than the closed one;
  it is bounded (nodes, depth, bytes) and exercised by its own tests.
