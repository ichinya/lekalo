#!/usr/bin/env node
// Issue #33 r7: black-box proof that every MCP and landed sibling gate
// refuses a registry missing any landed M8 family. All mutations live in a disposable Git
// repository; the checkout's registry/index never changes.
import { registryUnionBinary } from "./registry-union.mjs";
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const registryPath = "contracts/diagnostic-registry.v0.8.0.json";
const registry = JSON.parse(readFileSync(join(root, registryPath), "utf8"));
const scripts = ["test-mcp-boundaries.mjs", "test-mcp-host.mjs",
  "test-adoption-contracts.mjs",
  "test-portability-contracts.mjs", "test-module-api-contracts.mjs"];
const families = ["format.", "adoption.", "managed.", "portability.", "tasklink.", "worklog-changelog.", "module-api.", "mcp."];
const stage = mkdtempSync(join(tmpdir(), "lekalo-mcp-union-r7-"));
let checks = 0;
try {
  mkdirSync(join(stage, "scripts"));
  mkdirSync(join(stage, "scripts", "lib"), { recursive: true });
  mkdirSync(join(stage, "contracts"));
  for (const script of [...scripts, "test-mcp-union.mjs", "registry-union.mjs"]) {
    copyFileSync(join(root, "scripts", script), join(stage, "scripts", script));
  }
  copyFileSync(join(root, "scripts", "lib", "registry-union.mjs"), join(stage, "scripts", "lib", "registry-union.mjs"));
  // The boundary gate imports the workflow guard before it can run admission.
  // Stage that dependency too, so negatives exercise the registry refusal.
  copyFileSync(join(root, "scripts", "lib", "ci-workflow.mjs"), join(stage, "scripts", "lib", "ci-workflow.mjs"));
  // The gates read their sibling contract pins (predecessor registries,
  // the mcp family artifacts, schemas) from contracts/: stage the whole
  // family the same way the checkout lays it out, then mutate ONLY the
  // registry document per the negative matrix below.
  const { readdirSync } = await import("node:fs");
  for (const name of readdirSync(join(root, "contracts"))) {
    if (name.startsWith("mcp") || name.includes("diagnostic-registry")) {
      copyFileSync(join(root, "contracts", name), join(stage, "contracts", name));
    }
  }
  const writeRegistry = (document) => writeFileSync(join(stage, registryPath), `${JSON.stringify(document, null, 2)}\n`);
  writeRegistry(registry);
  const git = (...args) => execFileSync("git", args, { cwd: stage, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  git("init", "--quiet");
  const stageAndCommit = (message) => {
    git("-c", "core.autocrlf=false", "add", "--", registryPath);
    git("-c", "user.name=MCP union regression", "-c", "user.email=mcp-union@example.invalid", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", message);
  };
  stageAndCommit("synthetic landed union");
  git("branch", "ichinya/M8");
  // Positive control: this exact synthetic baseline is a complete union.
  execFileSync(registryUnionBinary, [], { cwd: stage });
  const target = resolve(root, process.env.CARGO_TARGET_DIR || "scripts/contracts/target");
  execFileSync("cargo", [
    "build", "--quiet", "--locked", "--manifest-path", "scripts/contracts/Cargo.toml",
    "--bin", "foundation-contract-gates", "--bin", "protocol-schema-tool", "--target-dir", target,
  ], { cwd: root });
  const suffix = process.platform === "win32" ? ".exe" : "";
  const scriptGate = name => ({ name, command: process.execPath, args: [join(stage, "scripts", name)] });
  const gates = [...scripts.map(scriptGate), {
    name: "mcp-stdio",
    command: join(target, "debug", `protocol-schema-tool${suffix}`),
    args: ["mcp-stdio", "--check"],
  }, {
    name: "mcp-contracts",
    command: join(target, "debug", `protocol-schema-tool${suffix}`),
    args: ["mcp-gate", "--check"],
  }, {
    name: "task-links-contracts",
    command: join(target, "debug", `foundation-contract-gates${suffix}`),
    args: ["task-links-contracts", "--schema-only"],
  }, {
    name: "format-contracts",
    command: join(target, "debug", `foundation-contract-gates${suffix}`),
    args: ["format-contracts", "--root", stage],
  }, {
    name: "managed-contracts",
    command: join(target, "debug", `protocol-schema-tool${suffix}`),
    args: ["managed-gate", "--check"],
  }];
  const gateEnvironment = { ...process.env, LEKALO_REGISTRY_UNION_BIN: registryUnionBinary };
  checks += 1;
  // Option-shaped pins must fail at admission, even with a complete
  // registry and no dependencies/binary available. In particular an
  // operand spelled --selftest must never select the guard's test mode.
  const pinGates = [...gates, ...["test-mcp-union.mjs", "registry-union.mjs"].map(scriptGate)];
  for (const pin of ["--selftest", "-bad-ref"]) {
    for (const { name: gate, command, args } of pinGates) {
      const run = spawnSync(command, args, {
        cwd: stage, encoding: "utf8", timeout: 30000,
        env: { ...gateEnvironment, LEKALO_UNION_BASE: pin },
      });
      assert.equal(run.error, undefined, `${gate} must reject ${pin} without timing out`);
      assert.notEqual(run.status, 0, `${gate} accepted option-shaped LEKALO_UNION_BASE=${pin}`);
      assert.match(run.stderr, /registry union guard: invalid LEKALO_UNION_BASE/, `${gate} must reject the malformed pin before qualification`);
      assert.ok(!run.stdout.includes('"mode":"selftest"'), `${gate} ran selftest instead of admission`);
      checks += 1;
    }
  }
  for (const args of [["--base", "--selftest"], ["--base", "-bad-ref"], ["--base"], ["--ref", "--selftest"]]) {
    const run = spawnSync(registryUnionBinary, args, {
      cwd: stage, encoding: "utf8", timeout: 30000,
    });
    assert.equal(run.error, undefined, "the guard must reject malformed argv without timing out");
    assert.notEqual(run.status, 0, `the guard accepted ${args.join(" ")}`);
    assert.match(run.stderr, /registry union guard:/, "the guard must report invalid argv");
    assert.ok(!run.stdout.includes('"mode":"selftest"'), "a ref operand selected selftest mode");
    checks += 1;
  }
  for (const family of families) {
    assert.ok(registry.entries.some((entry) => entry.id.startsWith(family)), `landed family ${family} absent from control`);
    writeRegistry({ ...registry, entries: registry.entries.filter((entry) => !entry.id.startsWith(family)) });
    // A dropping commit also fixes the parent-monotonicity arm of the
    // guard: the parent keeps the family, so the refusal must come from
    // the live-line base comparison, which the synthetic ichinya/M8 pin
    // (staged before the drop) owns exactly like the real integration
    // branch does.
    stageAndCommit(`drop ${family}`);
    for (const { name: gate, command, args } of gates) {
      const run = spawnSync(command, args, {
        cwd: stage, encoding: "utf8", timeout: 120000, maxBuffer: 8 * 1024 * 1024,
        env: { ...gateEnvironment, LEKALO_AJV_NODE_PATH: process.env.LEKALO_AJV_NODE_PATH ?? "", NODE_PATH: process.env.NODE_PATH ?? "" },
      });
      assert.equal(run.error, undefined, `${gate} must run rather than time out`);
      assert.notEqual(run.status, 0, `${gate} accepted missing ${family}`);
      assert.match(run.stderr, /registry union guard:/, `${gate} must refuse through the shared union guard, not a missing dependency/schema`);
      assert.ok(run.stderr.includes(`dropped landed families (${family})`), `${gate} did not identify missing ${family}`);
      checks += 1;
    }
  }
  console.log(JSON.stringify({ ok: true, gate: "mcp-union", gates: gates.length, landedFamilies: families.length, checks }));
} finally {
  rmSync(stage, { recursive: true, force: true });
}
