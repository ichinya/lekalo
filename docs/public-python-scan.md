# Public Python observed scan

Status: **Implemented** for the bounded, read-only Python source profile below.
Owner: Python adapter and observed-host maintainers. [#146](https://github.com/ichinya/lekalo/issues/146).
The executable acceptance recipe is
[`tests/python_host.py`](https://github.com/ichinya/lekalo-python/blob/0e50354a87b8bf582b7a0324f7dfda9493c44d1a/host-tests/tests/python_host.py).
It uses the actual checkout CLI and packaged Python adapter in a disposable
copy, including explicit binding confirmation and stale-approval refusal.

## Build and provision

Start in the repository root. Building the CLI requires a native linker.
The standalone Python adapter requires **CPython 3.13**.
Python 3 runs the acceptance recipe. On Linux, confined adapter execution also
requires `bubblewrap` at `/usr/bin/bwrap` (`prlimit` from `util-linux` applies
optional resource bounds inside the namespace — see
[adapter confinement](adapter-confinement.md)). The adapter uses the standard `ast` parser and never
imports or executes the scanned application. Syntax errors produce
file-level uncertainty. The acceptance tests use the Python standard library.

Provision locked dependencies in a disposable snapshot while network access is available.

```sh
snapshot=$(cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --stage) || exit 1
cd "$snapshot" || exit 1
cp tests/external/lekalo-python/host-tests/tests/python_host.py tests/
cargo fetch --locked
```

For automatic language discovery in adoption, also build/select the pinned
[external services](external-services.md#development-and-ci). The standalone
scanner lives in [lekalo-python](https://github.com/ichinya/lekalo-python); the
`tests/external` location is an ignored integration link.

On Linux, run the builds and example offline in the
[Python package's staged host checkout](https://github.com/ichinya/lekalo-python/blob/0e50354a87b8bf582b7a0324f7dfda9493c44d1a/.github/workflows/host.yml).

```sh
cargo build -p lekalo-cli --locked --offline
python3 -I tests/external/lekalo-python/scripts/build.py
python3 -B tests/python_host.py
```

Use absolute paths to the new CLI and adapter. The test gate accepts
`LEKALO_BIN` and `LEKALO_PYTHON_ADAPTER_BIN` overrides.

For Windows and macOS, build the CLI as above. With a native CPython 3.13
installation (the framework distribution on macOS), run the following in
the snapshot. Choose a new output directory outside the scanned project.

```sh
python3 -I tests/external/lekalo-python/scripts/portable.py --out /absolute/path/to/portable
```

Set `LEKALO_PYTHON_INTERPRETER` to the resulting `lekalo-cpython`
(`lekalo-cpython.exe` on Windows) and `LEKALO_PYTHON_ADAPTER_BIN` to
`scanner.pyz` in the same directory. Select the corresponding
[discovery command](external-services.md) before running `tests/python_host.py`.
The host stages the library files listed in the entry header after checking
each SHA-256 digest. For evidence pins use the interpreter as the program and
the archive as the entry. Rebuild the directory when upgrading CPython.

## Run the same workflow manually

Copy only `pyproject.toml`, `profile.json` and `src/` from
[`tests/fixtures/python-scan/standalone`](https://github.com/ichinya/lekalo-python/tree/0e50354a87b8bf582b7a0324f7dfda9493c44d1a/host-tests/tests/fixtures/python-scan/standalone)
into a new disposable project directory. Run subsequent commands there.
Add the built CLI directory to PATH or replace `lekalo` with its absolute path.

```text
lekalo init --adopt --target python --project-id python_shop --project .
lekalo module new shop --project .
```

Create `shop` only if adoption did not already create it. Copy the authored
[`model/entities.yaml`](https://github.com/ichinya/lekalo-python/blob/0e50354a87b8bf582b7a0324f7dfda9493c44d1a/host-tests/tests/fixtures/python-scan/model/entities.yaml) to
`lekalo/modules/shop/entities.yaml`. This small semantic model is an explicit
example-author decision. Scan does not infer or write canonical business
semantics, and the binding exercise does not prove runtime equivalence.

Pass the profile as one adapter argument. In PowerShell, substituting
the absolute adapter path:

```powershell
$pythonScanProfile = Get-Content -LiteralPath profile.json -Raw | ConvertFrom-Json | ConvertTo-Json -Depth 20 -Compress
lekalo scan --target python --profile standalone --project . -- C:/path/to/portable/lekalo-cpython.exe C:/path/to/portable/scanner.pyz --lekalo-project-profile-json $pythonScanProfile
```

On Linux, run the following. On macOS, replace the adapter path with the
absolute paths of `lekalo-cpython` and `scanner.pyz` as separate arguments.

```sh
python_scan_profile=$(cat profile.json)
lekalo scan --target python --profile standalone --project . -- /path/to/lekalo/tests/external/lekalo-python/target/debug/lekalo-target-python --lekalo-project-profile-json "$python_scan_profile"
```

The profile grants only `pyproject.toml` and `src/**`. It is a trusted launch
input; the adapter cannot expand its own read roots. The scanner indexes
`.py`/`.pyi` modules, functions, async functions, classes, methods and argument/
return annotations. Stable native IDs, source digests and signatures are
evidence, with explicit partial/unknown states for unresolved or dynamic code.
Framework routes, application execution and source generation are outside this
generic Python profile. Protocol `1.1.0` preserves bounded native declaration
forests and type uncertainty; a successful scan does not make unknowns complete.

Review proposals, then confirm the actual proposal ID for `shop.orders.total`:

```text
lekalo bindings propose --project .
lekalo bindings confirm prop-<actual-id> --project .
lekalo bindings audit --project .
lekalo validate --strict --project .
lekalo observe inspect shop.orders.total --project .
lekalo inspect shop.orders.total --project .
lekalo impact shop.orders.total --project .
lekalo context shop.orders.total --budget 4000 --project .
```

All commands exit 0 in the unchanged example. `--json` emits machine-readable
receipts. Confirmation changes observed binding evidence, not source ownership
or the authored Model. Repeated unchanged scans preserve revision and index
bytes; source/config bytes remain unchanged throughout this positive workflow.

Change `tax: bool = True` to `tax: bool = True, precision: int = 2` in
the `total` parameter list in `src/shop/orders.py`.
`bindings audit` now exits 1. Rescan and review the fresh proposal; scan never
silently reconfirms the old fact. Editing source again after that review makes
confirmation refuse with `bindings.plan-mismatch` and preserves the accepted
index. Rescan, review and explicitly confirm again. These refusal and recovery
steps are exercised by the acceptance recipe.

A body-only edit also fails audit before rescan, but unchanged signature
evidence can become current again after rescan. A rename produces a new native
identity and proposal; it never silently redirects the old confirmed binding.

## Conformance and evidence limits

For explicitly enabled HTTP registration evidence, see the separate
[FastAPI provider guide](public-fastapi-scan.md). Generic scanning keeps its
existing protocol and declaration-only behavior.

From the disposable project, using the same adapter/profile arguments as above:

```text
lekalo adapter test --report json --repeats 2 -- /absolute/path/to/lekalo-target-python --lekalo-project-profile-json <compact-profile-json>
```

Use the same interpreter and archive on Windows and macOS. The JSON report must have `verdict: pass`
and zero failed checks. Generation, storage and other undeclared capabilities
remain explicit skips; a default-profile pass is not an all-capabilities badge.
The acceptance gate separately proves scan determinism, real host admission,
source preservation, explicit binding and stale-approval handling on each OS.

CI runs the same gate after the adapter unit/protocol tests on Linux, Windows
and macOS. A missing or failing platform lane does not qualify that platform.
See [bindings](bindings.md), [observed mode](observed-mode.md) and
[confinement](adapter-confinement.md) for the canonical workflow and boundaries.
