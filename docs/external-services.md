# External discovery, requirements and trace services

Status: **Implemented** process boundary for issue #241. Owner: runtime protocol maintainers.

Services use the same package resolver, process confinement, request correlation,
limits and lock verification as [external runtimes](external-runtimes.md). Core
has no list of permitted discovery languages or service package repositories.
Adding a Zen discovery executable requires only a configuration entry.

```yaml
schema: lekalo/runtime-config/v1
services:
  discovery/go:
    command:
      - lekalo-go-discovery
  discovery/rust:
    command:
      - lekalo-rust-discovery
  discovery/typescript:
    command:
      - node
      - tools/lekalo-typescript-discovery.mts
  discovery/python:
    command:
      - python3
      - tools/lekalo-python-discovery.py
  requirements:
    command:
      - lekalo-openspec
  trace:
    command:
      - lekalo-hlv
```

Run `lekalo runtime lock` after installing the selected executables, then use
`lekalo init --adopt --project . --dry-run`, `lekalo requirements report ...`,
or `lekalo trace assess ... --evidence ...`. Component declarations may coexist
with services. An otherwise empty config requires at least one service to lock.
`runtime check` verifies service integrity; each consuming command validates its
own service results. It does not run every service's domain check automatically.

Service sources accept installed commands, `path:...`, `gh/OWNER/REPO#REF` and the
other runtime coordinates. Repository sources must contain a valid runtime
`lekalo.package.json` and the runnable files it declares. Source-only Rust
repositories are not compiled by the product resolver. Install compiled commands on PATH before locking.
For Go, install `./cmd/lekalo-go-discovery` from the Go module. For the Rust
discovery service use `cargo install --locked --path crates/discovery` from
the Rust package. HLV and OpenSpec use `--path .`. Copy the standalone Python
and TypeScript scripts from each package's `services/` folder into `tools/`
as shown above. Use CPython 3.13 and Node.js 22.18+ or 24.
The default development map selects the standalone Python script on Linux,
where the sandbox can read the system standard library under `/usr`.
On Windows and macOS, build the [portable CPython directory](public-python-scan.md#build-and-provision).
For `discovery/python`, set the command to the absolute paths of
`lekalo-cpython` (`.exe` on Windows) and `discovery.py`, in that order.
Keep the interpreter and its companion files together when moving the directory.

Service keys `discovery` and `discovery/NAME` select discovery providers;
`requirements` and `trace` each select exactly one provider. There may be at most
32 selections. A service-only description can have `rules_api: []`; component
runtimes still have to implement the portable rules/check contract. Unknown
operations, missing services required by a consumer, invalid responses, stale
locks and altered executables fail closed. No package fallback is compiled in.

Locking checks the operations required by the selected role. A discovery provider
must implement both discovery operations. The requirements and trace roles must
implement their respective snapshot and mappings operations.

Requirements and `trace assess --project DIR` select services from that project.
Trace defaults to the invocation directory. Discovery with an explicit project uses
that root. Ancestor discovery reads the locked selection of the candidate root.
Each child project owns its service selection.

## Data contracts

The envelope is `lekalo/runtime/v1`. Operation names are negotiated in `describe`.
Data schemas are published in
[external-services.schema.v1.json](../contracts/external-services.schema.v1.json).
Responses must have the expected schema and no unknown fields.

* **Discovery** advertises filenames and the subset it needs to read through
  `discovery.describe`. `discovery.inspect` receives only admitted relative paths,
  optional UTF-8 content and generic decoded JSON/YAML values. It returns manifest,
  language/framework, workspace, module, name and proposed gate evidence. Paths
  must refer to disclosed files/directories; commands are proposals, never executed.
  Host scope exclusions and no-follow reads remain authoritative. Content is bounded
  to 4 MiB per provider; the combined response is limited to 10,000 rows.
* **Requirements** calls `requirements.snapshot` with the declared source/root and
  a map of supplied reads. A provider can return `read` requests for directory
  entries or files, followed by `complete`, `absent` or `invalid`. The host performs
  only reads inside that declared root, without following links. The replay loop
  permits 1,024 rounds, 4,096 reads and 4 MiB of supplied data; each file is at most
  1 MiB. Catalog identifiers, digests, sorted uniqueness and file provenance are
  checked before the existing report/trace pipeline consumes them. OpenSpec parsing,
  title-to-ID policy, changes, conflicts and rename candidates belong to its package.
* **Trace** calls `trace.mappings` with opaque mapping IDs, required systems,
  revisions and aliases. Every requested ID must receive exactly one accepted
  state. HLV owns its ambiguity/staleness rules. Core retains graph validation,
  evidence admission and diagnostics. Selecting `lekalo-hlv` as `services.trace`
  only enables mapping.

These are service extensions around existing adoption/requirements/trace formats.
The older requirement ID grammar and trace system vocabulary remain bounded host
contracts. This extraction does not make every legacy format extensible.

### Running HLV tests

To run tests and produce HLV execution evidence, install the separate
[`lekalo-hlv-run` command](https://github.com/ichinya/lekalo-hlv#исполнение-с-hlv-evidence-v1)
with `cargo install --locked --path runner` from the `lekalo-hlv` repository.
It requires the upstream `hlv` executable on PATH or supplied via `--hlv`.
Run it explicitly with a trusted plan. Each command runs with your permissions
in the project root.

## Development and CI

`external-tools.lock.json` pins the owner repositories and service build targets.
The native service build needs Rust and Go 1.24 with its local toolchain.
For a service with a `go.mod` manifest, the build selects `./cmd/<binary>`
when the module has a `cmd` directory. Single-command modules without that
directory build at the module root. Both use `CGO_ENABLED=0`.
CI uses the same SQL executable for the named catalog service and the legacy
storage provider.

For local integration tests, `--stage` exports the Git index to a new temporary
directory, provisions package inputs there and prints its path. Staged changes
are included. Unstaged edits, untracked files and Git history stay in the
original checkout. The directory is created under `BB_THREAD_STORAGE` when set
or the system temporary directory otherwise. Keep the directory for repeat
runs or remove it when finished. Pinned package checkouts stay in their cache.

```sh
settings=$(mktemp)
snapshot=$(GITHUB_ENV="$settings" cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --stage) || exit 1
cd "$snapshot" || exit 1
cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --build-services
while IFS= read -r setting; do export "$setting"; done < "$settings"
rm -f -- "$settings"
cargo test --locked -p lekalo-core --test requirements --test trace_assessment --test init_adopt_boundary
```

CI and checks that require Git history use `--provision` in a disposable
checkout. This writes the package files directly into that checkout.

For package integration jobs, the SDK's `stage-host-tests` action selects
`tests/host/<package-id>/crates/` from the pinned host revision. It copies
the tracked Rust tests and examples into the corresponding crates and registers
the test targets in that disposable checkout. Each job stages one candidate.
This keeps the different `package_adoption` suites separate and leaves the
default Cargo test suite independent of package toolchains.

The explicit `LEKALO_SERVICES` JSON Source map is for development/embedding and
bypasses project selection/lock. Production projects should use `lekalo.yaml` and
its lock. CI provisions exact commits, builds separate executables with debug
information and incremental compilation disabled, then includes them in the
existing digest-checked runtime artifact. Consumer jobs reuse that artifact.
The default `--service-environment` map matches the native services in CI.
On macOS, scripts with `macosCacheMajor` use the latest matching interpreter
in the runner tool cache for the current architecture. The TypeScript package
uses the relocatable Node.js 24 binary because the sandbox cannot load the
Homebrew installation's libraries. If the cache is absent, provide a
self-contained interpreter on PATH. This selection only affects CI tooling.
Use `--service-environment --with-packages` for the package commands,
including managed TypeScript rendering, Java discovery and Ruby discovery.
These require the dependencies of the selected packages. For a project
using just one of these services, select it directly in `lekalo.yaml`.
To exercise the core Rust lane after provisioning, run the following commands
from the repository root.

```sh
cargo build --locked --bins --manifest-path tests/fixtures/target-protocol/fake-adapter/Cargo.toml --target-dir target/debug/adapter-fixture
cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-rust-tests -- --lane=core
```

For the kernel and core integration suites, this runner supplies a temporary
Rust process that replays exact managed requests from the pinned TypeScript
package's `test/managed-host.json`. The package checks each response and
refusal against its renderer. The host checks the inspection bytes and rejects
unknown requests. An explicitly selected managed service takes precedence.
The fixture is scoped to these tests and is absent from runtime artifacts.
Use the runner for those suites in a checkout without Node.js.
Library tests run in the owner repositories. Host process and confinement
tests remain here.


## Expression generators

`lekalo expressions render FILE --target NAME --project DIR` selects the service
`expressions/NAME` from DIR. Set its `command` to an installed executable or
use a Git package implementing `expressions.render`. Run `lekalo runtime lock`
after selecting it. For TypeScript, copy `services/lekalo-expressions-node.mts`
from the TypeScript package to `tools/` and use `node` followed by
`tools/lekalo-expressions-node.mts` as separate command arguments.
In the Go package, run `go install ./cmd/lekalo-expressions-go`.
For PHP, use the script described below.

The host sends `schema: lekalo/expression-projection/v1`, the semantic identity
and the ordered records. Each record has an id, typed parameters, result type
and compiled expression body. The SDK's expression-provider crate defines the
wire types. The service replies with `schema: lekalo/expression-program/v1`
and the generated source in `program`. A new target uses the same operation.

## Pre-generation attachment checks

Projects using the legacy operations and route inputs select `attachments/operations`
and `attachments/routes` independently. Both roles use the same validator in
[lekalo-php](https://github.com/ichinya/lekalo-php/tree/main/services).

Before generation the host supplies the input text, validated canonical IR,
registry bindings, transport and evidence digests. The selected service returns
the semantic findings through `attachments.check`. The host refuses unavailable
validators, incomplete responses and findings before accepting generated writes.

## PHP service commands

Copy the selected standalone files from `lekalo-php/services/` into `tools/`
in your project. PHP CLI 8.0 or later must be on PATH. Use one argument per
line in `lekalo.yaml`. Keep only the roles your project uses.

```yaml
schema: lekalo/runtime-config/v1
services:
  discovery/php:
    command:
      - php
      - tools/lekalo-php-discovery.php
  expressions/php:
    command:
      - php
      - tools/lekalo-expressions-php.php
  attachments/routes:
    command:
      - php
      - tools/lekalo-laravel-attachments.php
  attachments/operations:
    command:
      - php
      - tools/lekalo-laravel-attachments.php
```

When replacing the former single-binary commands, run `lekalo runtime lock`
and `lekalo runtime check`. The lock covers both PHP and the script. Repeat
these steps after updating either file.

## Project discovery

Select `gh/ichinya/lekalo-ruby` for `discovery/ruby` with a system Ruby
installation and `json` available in the isolated process. Select
`gh/ichinya/lekalo-java` for `discovery/java` after installing
[the Java native image](https://github.com/ichinya/lekalo-java#сборка)
as `lekalo-java-discovery` on PATH. The JVM launcher needs a full JDK
directory and cannot run as a copied executable inside the sandbox.
Both services inspect manifest names only. Gradle settings files identify
a workspace root. Composer and Deno observations come from the PHP and
TypeScript discovery services.

## Native pilot profiles

The Laravel package publishes the reviewed Worklog and Task Links worker profiles
under `pilots/`. Development provisioning installs them in `adapters/pilots/`.
Use `LEKALO_PILOT_PROFILES` to select an installed profile directory from another
working directory. The CLI verifies each profile's SHA-256 before using its
interpreter, target, identity or artifact paths. An operator can pin an
alternative profile with `LEKALO_WORKLOG_PROFILE_SHA256` or
`LEKALO_TASK_LINKS_PROFILE_SHA256` (64 lowercase hex digits). The host still
stages the verified worker bytes and observes the execution itself.

## SQL providers and component selection

A project can install one SQL provider for several application components. The
service source may be a Git package, a local package directory or a command.
The example uses the standalone Go binary `lekalo-sql` on PATH. Build it
in the SQL package with `go build -trimpath -o lekalo-sql .` using Go 1.24
or later. The Git source `gh/ichinya/lekalo-sql` uses that same executable.

```yaml
schema: lekalo/runtime-config/v1
services:
  sql:
    command:
      - lekalo-sql
components:
  api:
    path: api
    runtime: gh/ichinya/lekalo-python
    sql:
      service: sql
      dialect: postgres
  app:
    path: app
    runtime:
      command:
        - lekalo-rust-check
    sql:
      service: sql
      dialect: sqlite
```

Run `lekalo runtime lock` from the configuration directory. The lock binds
both component selections to the provider description and the package or
executable. A component can point at a different provider by its exact
service ID, such as `sql/warehouse`. Catalog commands also support projects
with just a SQL service and an empty components mapping.

Selection uses the nearest `lekalo.yaml` and either the explicitly named
component or the component containing the invocation directory. A component's
declared dialect must match the request. With no component binding, the
service named `sql` is the default. A single named SQL service is also
unambiguous. Multiple named services require a binding or a default.

A provider advertises `sql.dispatch` in its `describe.operations`. For each
supported pair it publishes a capability of the form
`sql/v1/<dialect>/<operation>`, for example
`sql/v1/sqlite/storage.compare-types`. Each dialect is a lowercase ASCII
identifier of at most 63 characters. The first character is a letter and
subsequent characters may also be digits, dots, underscores or hyphens.
Providers own the dialect vocabulary and SQL interpretation.

The dispatch input contains `dialect`, `operation` and `input`. The result
contains a single `value` or an `error` object with token fields `kind` and
`detail`. The generic catalog comparison sends an ordered batch
`{"types":[{"declared":"VARCHAR(64)","observed":"VARCHAR(128)"}]}` and
expects `{"value":{"equal":[true]}}` for ordinary SQLite tables. Each
operation is checked against the selected dialect's capabilities before the
provider receives the request. See the [catalog contract](storage-introspection.md)
and [dispatch schemas](../contracts/external-services.schema.v1.json).
