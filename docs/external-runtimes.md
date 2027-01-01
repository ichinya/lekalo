# External runtimes and portable rules

Status: **Implemented** opt-in component contract checks for issue #241 (see [ADR-0050](adr/0050-external-runtimes-and-framework-packs.md)).
Owner: runtime protocol maintainers.

A runtime is an external process. A rules package is an independent contract
artifact. The component configuration selects both; core does not resolve a
language name, framework name or built-in target profile on this path. Adding
an unknown runtime does not require rebuilding Lekalo.

## Configure and run

```sh
lekalo init --runtime gh/example/lekalo-zen --rules gh/example/service-contracts --component api --component-path api/src
lekalo runtime add web --path web/src --runtime gh/example/lekalo-web --rules gh/example/web-contracts
lekalo runtime lock
lekalo runtime status
lekalo runtime check
```

The coordinates above are placeholders for repositories you control, not
published example packages. Plain `init` creates the starter Model and editable
`lekalo.yaml`. With `--runtime` it creates just the component configuration (named
`app` by default, or `--component NAME`). `lekalo runtime add` appends another
component to `lekalo.yaml` without overwriting existing entries. `runtime lock`
fetches declared packages and executes their confined `describe` operation.
An existing config is never overwritten by `init`. `lekalo runtime init` creates
an empty configuration to edit; lock/check refuse it until a component or service
is declared. `lekalo runtime status` (and `lekalo doctor` / `lekalo status` on
runtime-only projects without `lekalo/project.yaml`) inspects `lekalo.yaml` and
`lekalo.runtime.lock` read-only without launching any runtime process.

```yaml
schema: lekalo/runtime-config/v1
components:
  api:
    path: api/src
    runtime: gh/example/lekalo-zen#v1.0.0
    rules:
      - gh/example/http-contracts#v1.0.0
  web:
    path: web/src
    runtime:
      command:
        - lekalo-custom-runtime
    rules:
      - "path:../http-contracts"
```

Coordinates are strings: `gh/OWNER/REPO[#REF]`, `git+https://HOST/REPO.git[#REF]`,
`git+file:///ABSOLUTE/REPO[#REF]`, or `path:DIRECTORY`. A command is an argv array,
never shell text. `--runtime exec:PROGRAM` is the one-program shorthand.
Git references are pinned to a commit; uncommitted worktree files are ignored.
Set `target_version: "8.0"` on a component (or pass `init --target-version 8.0`)
to request the target language version. The selected runtime must advertise
`target.version` and answer with the requested version and `supported: true`.
The PHP and Python readers compare the request with their interpreter version.

Component paths are project-relative and must not overlap or escape the root.
The current scanner sends bounded UTF-8 files below each component, with
relative paths and SHA-256 digests. Use source directories rather than dependency
or build directories. Dot entries are excluded. Symbolic links, binary files,
excess depth, entry count, file size or total size cause refusal.

`lekalo.runtime.lock` pins the configuration, package contents, runtime executable,
entry script, description and selected rules. Packages live outside the project,
under `LEKALO_PACKAGE_HOME` or the user's cache. `runtime check`, `validate`, and
`runtime lock --offline` never fetch or update packages. Edited executable/package
bytes or a changed configuration refuse validation. Copy the config and v2 lock
to a new checkout and run `lekalo runtime restore` to populate its cache from
the locked Git commits. The executable and script digests must still match.
Absolute paths explicitly declared by the project retain their meaning. Older
v1 locks can still be checked on their original machine. An explicit online
`runtime lock` writes the new format.

### Share a lock across operating systems

Run `lekalo runtime lock --platform` on each supported OS and architecture,
using the same `lekalo.yaml` and the same package revisions. It pins this host's
executable and entry bytes and adds a row to `lekalo.runtime.lock`. Use one
command name available on each host, for example a block sequence `command:` with
`- node` and `- main.mjs` (or JSON `{"command": ["node", "main.mjs"]}`).
Windows resolves the executable suffix through the existing command lookup.

```sh
lekalo runtime lock --platform
lekalo runtime restore
lekalo runtime check
```

The [v3 table](../contracts/runtime-platform-lock.schema.v1.3.8.json) (successor
to [v1.3.1](../contracts/runtime-platform-lock.schema.v1.3.1.json)) keys rows
by OS and architecture, for example `linux-x86_64`, `windows-x86_64` and
`macos-aarch64`. `check`, `restore`, `validate` and `lock --offline` verify the
current host's row. A missing row returns `lock-platform-unavailable`. An
ordinary online `runtime lock` also preserves existing platform rows.

### Lock update diff and escalation gate

When `lekalo.runtime.lock` already exists, `lekalo runtime lock` computes a
canonical graph diff across components, services, transitive rules packs,
mounted libraries, platform release assets, advertised runtime operations,
capabilities, and binding APIs.

- Run `lekalo --json runtime lock --dry-run` to preview the resolved lock and
  its `diff` (including `escalated` and `escalations`) without modifying
  `lekalo.runtime.lock`.
- For components and services, `files_changed` reports the old and new
  digests by file position (`0` for the executable and `1` for its optional
  entry script). A missing side is `null`. The diff sets `command_changed`
  when the argument list changes and omits the arguments themselves.
- If an update widens any existing component or service's trust surface —
  adding runtime `operations`, `capabilities`, `binding_apis`, mounted
  `libraries`, a new platform `asset` or changed asset host origin, or adding
  new transitive rules `dependencies`, `requires` capabilities, or `bindings` —
  `lekalo runtime lock` refuses with `runtime.refused`
  (`detail: "permission-escalated"`) and preserves the prior lock intact.
- Confirm a reviewed widening explicitly with
  `lekalo runtime lock --allow-escalation`. Non-widening updates (such as patch
  revisions with unchanged capabilities and dependencies) succeed without
  `--allow-escalation`.

A platform lock describes one configuration and package composition. If either
changes, regenerate the table from the new composition on each supported
platform. Adding a row checks the pinned runtime IDs and versions and the
package revisions and digests shared by the other rows. Commands rebuild an
unlabelled v1/v2 lock on the current host when migrating to a platform table.

`lekalo validate --strict` runs component checks when the selected root has
`lekalo.yaml`. If `lekalo/project.yaml` also exists, its existing Model validation
runs first; failure cannot be masked by runtime results. Model-specific module,
module-API and CI-report flags currently refuse this combined mode. Other legacy
commands retain their existing target protocol. `runtime check --component ID`
selects one component, after checking integrity of the whole composition.

Named [external services](external-services.md) use the same resolver and lock for discovery, requirements, trace mapping and SQL operations. Each component may bind its own SQL dialect and provider alongside its application runtime and rules. See [SQL configuration](external-services.md#sql-providers-and-component-selection).

## Diagnose runtime startup

Read `diagnostics[].data.detail` from `lekalo --json runtime lock` to identify
which prerequisite the launch reached:

| Detail | What to check |
| --- | --- |
| `executable-missing` | Resolve the configured command in the current environment. On Windows, verify that the resolved command launches the intended interpreter. |
| `runtime-bubblewrap-missing` | Install the distribution's bubblewrap package so the Linux host can launch `/usr/bin/bwrap`. A present binary can still fail namespace setup under the kernel or container policy. |
| `runtime-dll-not-found` | Windows returned `0xC0000135` (`STATUS_DLL_NOT_FOUND`). Capture the failing process in its AppContainer with [Process Monitor](https://learn.microsoft.com/en-us/troubleshoot/windows-client/shell-experience/troubleshoot-apps-start-failure-use-process-monitor) and compare it with a working launch to identify the missing load dependency. |
| `runtime-exit-failed` | The runtime returned another nonzero exit status. Check the provider's startup prerequisites and supported inputs. |

A launch refusal leaves the previous lock intact. For a complete walkthrough,
see the [first runtime check](https://github.com/ichinya/lekalo-python-fastapi/tree/main/examples/runtime-first-check).
The [order shipment example](https://github.com/ichinya/lekalo-python/tree/main/examples/order-shipment) shows a
separate test of an observable effect across a component boundary.

## Package contract

Each Git/local package root contains `lekalo.package.json`:

```json
{
  "schema": "lekalo/package/v1",
  "id": "example-runtime",
  "version": "1.0.0",
  "kind": "runtime",
  "files": ["main.mjs", "lib/parser.mjs"],
  "command": ["node", "main.mjs"]
}
```

For a rules package use `kind: "rules"`, omit `command`, set `rules: "rules.json"`,
and list `rules.json` in `files`. Package versions are semver. Runtime identity
and version in its handshake must match the manifest. Declared files are read
without following links, hashed and copied into the external cache. Git admission
reads committed blobs and does not check out or execute package build hooks.

Runtime package files are staged together in a private, read-only runtime tree,
so relative imports and data files work without granting access to the original
repository. A native executable can itself be a declared file. An interpreter
must be installed locally; its first argument can be the declared script entry.
A directly configured command supports an installed executable and an optional
first-argument entry script; use a package for additional code/data resources.
There is no automatic package-manager install, compilation or interpreter install.

## Process protocol

The schema is [external-runtime.schema.v1.json](../contracts/external-runtime.schema.v1.json).
Each process receives one JSON object on stdin and must write exactly one JSON
object on stdout before exiting zero. Stderr is not evidence. The host owns
bounded input/output, deadlines, an empty project view and OS confinement; there
is no fallback to an unconfined launch. Rules and source content arrive as data.

```json
{
  "protocol": "lekalo/runtime/v1",
  "request_id": "sha256:<host-generated-digest>",
  "operation": "describe",
  "input": {}
}
```

The response echoes `protocol` and `request_id` exactly and sets `result`:

```json
{
  "id": "example-runtime",
  "version": "1.0.0",
  "rules_api": ["lekalo/contract-rules/v1"],
  "capabilities": ["http.routes/v1"],
  "operations": ["check"]
}
```

For `operation: "check"`, `input` contains `component`, `files` and `rules`.
Each file has `path`, `digest`, `content`; each rules entry has `id`, `version`,
`digest` and the decoded `rules` document. A successful result has
`state: "complete"` and `facts: {"package-id": {"check-id": <JSON value>}}`.
Every selected package/check must be present exactly once. Missing, extra,
partial or malformed output fails; it is never interpreted as a pass. The
runtime description and source snapshot are checked for changes during a run.

## Portable contract rules

```json
{
  "schema": "lekalo/contract-rules/v1",
  "requires": ["http.routes/v1"],
  "checks": [{
    "id": "health-route",
    "schema": {
      "type": "object",
      "required": ["routes"],
      "properties": {
        "routes": {
          "type": "array",
          "contains": {
            "type": "object",
            "required": ["method", "path"],
            "properties": {
              "method": {"const": "GET"},
              "path": {"const": "/health"}
            }
          }
        }
      }
    }
  }]
}
```

Core compares `requires` with advertised runtime capabilities and validates each
returned fact against its check's JSON Schema Draft 2020-12. A runtime may also
advertise optional `binding_apis` in `describe`; when present, every key in a
rules document's `bindings` must be supported by the selected runtime or lock
refuses with `rules-binding-unsupported`. A rules package manifest (`kind: "rules"`)
may declare optional `compatibility` (`runtimes`: list of `{id, version?}` semver
constraints, and/or required `bindings`) verified at lock and check time
(`rules-runtime-incompatible`, `rules-binding-unsupported`). When a component
selects multiple rules packs, packs binding disjoint capabilities (for example
`http.routes/v1` and `mcp.tools/v1`) and pure portable policy packs (with no
`bindings`) compose freely; two packs that both declare `bindings` for the same
capability refuse at lock and verification time with `runtime.incompatible`
(`rules-capability-conflict`, exit 5) rather than silently picking the first
provider by name. References must be
local (`#` or `#/...`); external references and `$id` are rejected. Unknown APIs,
missing capabilities, incompatible runtime/binding declarations and invalid
schemas fail at lock time. Invalid facts fail at check time with registered
`runtime.rule-failed` diagnostics. Process/config failures use `runtime.refused`;
incompatible APIs/capabilities use `runtime.incompatible` (exit 5), attaching
structured context (`component`, `service`, `subject`, `reason`) alongside
`detail` when available. Other failures exit 1; success exits 0. Standard
Lekalo diagnostic normalization and stdout/stderr selection apply.

Capability names define shared semantics between package authors. A PHP runtime
and a Zen runtime can produce the same neutral HTTP facts and consume identical
rule bytes. Core does not branch on their identities. The host validates the
reported evidence; the runtime remains responsible for deriving honest, complete
facts from its source language. This is not a proof of application behavior.
PHP callbacks or framework syntax alone are not portable contract rules.

## Public HTTP rules

`gh/ichinya/lekalo-php` and `gh/ichinya/lekalo-php-laravel` publish v1 package
manifests. The Laravel package requires `http.routes/v1`. Its `health-route` rule
requires a `GET /health` entry in the returned `routes` array. The optional
`bindings` object supplies reader-specific data. PHP uses its static router
binding to read direct, literal routes in `web.php` or `routes/web.php` relative
to the component. An independent runtime can derive the same facts from its own
language. Changing the selected contract package changes its digest.

The [Phalcon 6 rules](https://github.com/ichinya/lekalo-php-phalcon) check
the route format, uniqueness of method and path pairs, and an explicit
`GET /health`. Select `gh/ichinya/lekalo-php-phalcon` with `lekalo-php`
version `>=0.4.0, <1.0.0`. The `php.instance-router/v1` binding reads direct
registrations on a Router or Micro instance created in the same file.
The check runs on source code without loading the Phalcon extension.

### Framework packages and legacy adapters

The Hono, Zod, Drizzle and FastAPI packages publish `kind: rules` manifests
and compatible reader bindings for `lekalo runtime check`. Select framework
packages per component in `lekalo.yaml`; the host pins their rule documents
and the selected runtime, checks advertised capability/binding compatibility
and validates reported facts against their schemas. A component with
`rules: []` does not select or run any of the framework checks. These bounded
source-reader contracts cover only their documented static subset, not
execution of application or framework code.

The legacy `lekalo scan`, `generate` and target-protocol framework implementations
are separate. Success of portable checks or independent package ownership
does not imply these legacy adapters no longer have build-time dependencies.
A rules manifest cannot supply executable commands or choose a service.
Any future executable framework extractor needs an explicitly selected and
independently locked component service, a narrow versioned evidence operation
with digest-verified source input, and fail-closed compatibility, conflict and
output validation. The rule package itself must not select or execute
arbitrary project plug-ins.

Remaining legacy-provider migration (not a current config format):

- Bind a capability and binding API to a separately selected runtime service
  at component scope. Pin the service manifest, executable, protocol and
  compatibility in the lock, and require explicit permission escalation when
  adding executable authority. A rules package can declare required facts but
  cannot install or choose the service.
- Define a narrow evidence extraction operation carrying bounded, digest-verified
  source snapshots and selected data-only rule descriptors. The host checks
  request correlation, package identity, output schemas, coverage/completeness
  and provenance. Missing, stale, incompatible or ambiguous providers must
  refuse; partial facts must not be interpreted as a complete scan.
- Keep existing legacy generation and observed-validation paths until exact
  output and negative-control parity are demonstrated. Qualify an unmodified
  host with an independently installed provider, an absent-provider neutral
  runtime, invalid and conflicting providers, multiple languages and components,
  lock/restore offline, and confinement on supported platforms.

## Independent projects in a workspace

Use [`doctor --workspace`](doctor.md#workspace-diagnostics) to inspect the child
locks and contract links before running workspace checks.

Keep each child's `lekalo.yaml` and `lekalo.runtime.lock` with the child.
At the common parent, create `lekalo.workspace.yaml`:

```yaml
schema: lekalo/workspace/v1
children:
  api: pushhard-api
  web: pushhard-web
```

In `pushhard-api/lekalo.workspace.yaml`, select the checked fact to publish:

```yaml
schema: lekalo/workspace/v1
exports:
  routes:
    kind: runtime-fact
    component: app
    package: lekalo-php-laravel
    rule: health-route
```

From the parent, print the candidate contract and review it before accepting it
in the web repository. This example uses an existing `pushhard-web/contracts` directory:

```sh
lekalo --json workspace export routes --project pushhard-api > candidate.json &&
  cp candidate.json pushhard-web/contracts/routes.json
jq -r .digest pushhard-web/contracts/routes.json
```

In `pushhard-web/lekalo.workspace.yaml`, replace the placeholder with that digest:

```yaml
schema: lekalo/workspace/v1
imports:
  routes:
    from: api
    export: routes
    bundle: contracts/routes.json
    digest: "sha256:<64 hex digits from the reviewed bundle>"
```

`lekalo validate --strict --project pushhard-web` verifies the accepted bundle
without a producer checkout. From the parent, `lekalo validate --strict` also
checks each declared child against its own lock and compares consumed exports.
A public route change reports the consumer, import and producer. A private edit
that leaves the canonical route list intact keeps the pin valid. A broken
producer reports an unavailable export. Updating a pin is an explicit consumer
change. This version supports one parent level and up to 32 children.

For a Model module, declare an export with `kind: module-api`, `api:
module-api.json` and `module: tasks`. It uses the same certified public bundle
and digest as `lekalo module api export`. Model validation with
`--module-api` and `--module-api-lock` also checks configured runtimes.
When a pinned export changes, the parent appends the public API comparator's
`compatible`, `breaking` or `policy-denied` verdict to the drift diagnostic.
Runtime fact changes have compatibility `unknown`. Even a compatible change
requires the consumer to review and accept the candidate digest.

For a service interface, declare an export with `kind: contract`: `document`
names the OpenAPI YAML or JSON (project-relative), `version` is the
publication version (SemVer), `publisher` the publisher identifier, and
`license` optionally its `spdx` identifier plus a packaged `file` relative to
the document's directory. The export name is the contract identifier. The
document's directory becomes the root of a portable
[contract package](contract-package.md): the entry document, every local
`$ref` dependency, and the license text. `lekalo workspace export <name>
--out <dir>` writes the package and prints the bundle whose `digest` is the
package digest — the same digest from any checkout on any platform, so the
pin procedure above applies unchanged. The other kinds stay stdout-only and
refuse `--out`. Without a workspace, `lekalo workspace package build
<document> --id <id> --version <semver> --publisher <id> [--out <dir>]`
builds the same package from one document, and `lekalo workspace package
verify <dir> [--digest sha256:<hex>]` verifies one offline: the manifest,
every listed file, and that the entry document still opens. A pinned
contract that changed has compatibility `unknown` until the comparison
modes of #371 land.

The PHP target-protocol adapter retains its scan/generate/verify interface in
the external packages. Other language providers are at different stages of
migration. Discovery, requirements and external trace mappings use selected
process services. See [external services](external-services.md).

Run the native protocol tests with Cargo and Git. They exercise service
selection, confinement, published schemas, configuration examples, package
dependencies, offline restore, platform locks and process startup failures. On
Linux they hide bubblewrap in a private mount namespace to check diagnostics
from `runtime lock`, `doctor` and `scan`. The workspace tests cover
imports, module API changes, child rules and evidence packages. The suite
uses a local Rust provider and temporary Git repositories. No Node.js
installation or external package setup is required. Linux requires working
bubblewrap confinement.

```sh
cargo test --locked -p lekalo-cli --test external_protocol
```

Run the external package integrations against a built CLI. Follow the
[native service build](external-services.md#development-and-ci) to select the
pinned Go SQL provider or install `lekalo-sql` on PATH. The gate checks four
dialects, composes three policies with a Rust fixture and exercises FastAPI
and FastMCP with Python 3 on Linux. CI runs these checks with only Git and
Python on PATH. The TypeScript package tests its
[Hono, Zod and Drizzle bindings](https://github.com/ichinya/lekalo-typescript/blob/9844ec181567e121c2ee55afbfc35083a8fac4c9/test/portable-framework-packs.mjs)
against the public CLI.

```sh
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates -- external-runtime
```

On Windows, run just the packaged CLI launch diagnostics with the same gate.

```sh
cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates -- external-runtime --windows-launch
```

The Laravel package runs its portable-rule integration tests against the CLI in
its [host CI workflow](https://github.com/ichinya/lekalo-php-laravel/blob/main/.github/workflows/host.yml).

## Official packages

| Runtime | Evidence and independent rules |
| --- | --- |
| `gh/ichinya/lekalo-go`, `gh/ichinya/lekalo-rust` | Tree-sitter source declarations and rule-supplied syntax queries |
| `gh/ichinya/lekalo-typescript` | TypeScript and TSX declarations and queries, Hono routes, exported Drizzle tables and Zod schemas |
| `gh/ichinya/lekalo-python` | Python AST declarations, direct FastAPI routes and FastMCP tools |
| `gh/ichinya/lekalo-php` | Laravel static calls, Symfony controller attributes and Phalcon 6 MVC Router and Micro registrations |

Select framework rules by their repository coordinate, e.g. `gh/ichinya/lekalo-python-fastapi`,
`gh/ichinya/lekalo-php-symfony` or `gh/ichinya/lekalo-typescript-drizzle`.
Symfony 0.1.1 requires `lekalo-php` >=0.3.1 and <1.0.0. FastAPI 0.3.1 and
FastMCP 0.3.1 require `lekalo-python` >=0.3.3 and <1.0.0. The Laravel
rules also work with independent providers of `php.static-router/v1`.

The PHP and Python runtimes use an installed interpreter. In the Go checkout,
run `go install ./cmd/lekalo-go-check` with cgo enabled and a C compiler
available for Tree-sitter. In the Rust checkout, run
`cargo install --locked --path crates/runtime`. Use `runtime.command` with a single entry,
`lekalo-go-check` or `lekalo-rust-check`, then run `lekalo runtime lock`.
The Go and Rust Git packages select the same executables on PATH. The
TypeScript package uses Node and packaged WebAssembly grammars. Existing
locks retain the selected revisions until updated.

A package may mount pure data or code libraries using
`"libraries": {"parser": "gh/owner/library#<40-hex-commit>"}`.
The library declares `"kind": "library"` with its files at its root. The host
pins and verifies the whole graph and mounts the reviewed files under the named
directory in the sandbox. Remote packages can only reference remote libraries.

### Package-to-package rules dependencies

A `kind: "rules"` package may declare transitive dependencies on other
`kind: "rules"` packages via `"dependencies"`:

```json
{
  "schema": "lekalo/package/v1",
  "id": "service-rules",
  "version": "1.0.0",
  "kind": "rules",
  "files": ["rules.json"],
  "rules": "rules.json",
  "dependencies": [
    {
      "id": "http-base-rules",
      "source": "gh/example/http-base-rules#<40-hex-commit>",
      "version": ">=1.0.0, <2.0.0"
    }
  ]
}
```

- Git dependency coordinates must pin an exact 40-hex commit SHA; remote
  packages cannot reference local `path:` or `git+file://` dependencies
  (`package-dependency-source`).
- Resolver verifies expected `id` (`package-dependency-identity`), optional
  semver `version` range (`package-dependency-version`, exit 5), acyclic graph
  closure (`package-dependency-cycle`), diamond digest agreement
  (`rules-dependency-conflict`, exit 5), runtime compatibility, and
  non-overlapping capability bindings across the full resolved graph.
- Transitive rules packages are pinned in `ComponentPin.rule_dependencies` in
  `lekalo.runtime.lock`, restored by `lekalo runtime restore`, verified offline
  before execution (tampering any transitive dependency fails with
  `package-changed`), and evaluated alongside direct rules during
  `lekalo runtime check`.

### Platform release assets

A `kind: "runtime"` package may declare per-platform prebuilt release artifacts
in `"assets"`, keyed by `{os}-{arch}` (for example `linux-x86_64`,
`windows-x86_64`, `macos-aarch64`), each pinning an exact `sha256` digest and
target relative `path`:

```json
{
  "schema": "lekalo/package/v1",
  "id": "example-zen",
  "version": "1.0.0",
  "kind": "runtime",
  "files": ["README.md"],
  "assets": {
    "linux-x86_64": {
      "url": "https://github.com/example/lekalo-zen/releases/download/v1.0.0/lekalo-zen-linux-x86_64",
      "sha256": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
      "path": "bin/lekalo-zen"
    }
  },
  "command": ["$asset"]
}
```

- The resolver selects the current host's platform entry (refusing with
  `asset-platform-unavailable`, exit 5, if absent), fetches bounded bytes
  (up to 32 MiB over `https://`, or `file://` for local packages only), and
  verifies exact `sha256` equality (`asset-digest-mismatch`) before staging the
  artifact into the immutable package cache.
- `"$asset"` in `command` resolves to the selected platform asset's staged
  `path` so one manifest works cleanly across Unix and Windows (`.exe`)
  executables and across `lekalo runtime lock --platform` rows.
