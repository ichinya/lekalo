import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { dirname, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  GATE_JOB_IDS,
  LANE_KEYS,
  classifyPath,
  evaluateGate,
  formatGithubOutputs,
  selectLanes,
} from './ci-select-lanes.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

function makeNeeds(plan, overrides = {}) {
  const outputs = {
    mode: plan.mode,
    reason: plan.reason,
    areas: plan.areas.join(','),
    ...Object.fromEntries(LANE_KEYS.map((key) => [key, plan[key] ? 'true' : 'false'])),
  };
  const needs = {
    changes: { result: 'success', outputs },
    'release-version': { result: 'skipped' },
    'contracts-rust': { result: plan.contracts_rust ? 'success' : 'skipped' },
    contracts: { result: plan.contracts ? 'success' : 'skipped' },
    fmt: { result: plan.rust_checks ? 'success' : 'skipped' },
    clippy: { result: plan.rust_checks ? 'success' : 'skipped' },
    msrv: { result: plan.rust_checks ? 'success' : 'skipped' },
    platform: { result: plan.platform ? 'success' : 'skipped' },
    'runtime-packages': { result: plan.runtime_packages ? 'success' : 'skipped' },
  };
  for (const [id, patch] of Object.entries(overrides)) {
    needs[id] = { ...needs[id], ...patch };
  }
  return needs;
}

test('every currently tracked file belongs to a documented CI area', () => {
  const tracked = execFileSync('git', ['ls-files', '-z'], {
    cwd: ROOT,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  })
    .split('\0')
    .filter(Boolean);
  assert.ok(tracked.length > 0);
  const unclassified = tracked.filter((file) => classifyPath(file) === 'unclassified');
  assert.deepEqual(unclassified, [], `Unclassified tracked files: ${unclassified.slice(0, 10).join(', ')}`);
});

test('non-PR events disable path filtering and run every lane', () => {
  for (const eventName of ['push', 'workflow_dispatch', 'schedule']) {
    const plan = selectLanes({ eventName, ref: 'refs/heads/main', files: ['docs/model.md'] });
    assert.equal(plan.mode, 'full', eventName);
    for (const key of LANE_KEYS) {
      assert.equal(plan[key], true, `${eventName} must enable ${key}`);
    }
  }
  const tagPlan = selectLanes({ eventName: 'push', ref: 'refs/tags/v1.3.6', files: ['docs/model.md'] });
  assert.equal(tagPlan.mode, 'full');
  assert.equal(tagPlan.full, true);
});

test('docs-only PR runs only platform docs lane and skips Rust/contracts/MCP/native-execution', () => {
  const plan = selectLanes({
    eventName: 'pull_request',
    files: [
      'docs/contributing.md',
      'README.md',
      'adapters/php-laravel/README.md',
      'scripts/README.md',
      'tests/fixtures/docs/examples.json',
    ],
  });
  assert.equal(plan.mode, 'filtered');
  assert.deepEqual(plan.areas, ['docs']);
  assert.equal(plan.full, false);
  assert.equal(plan.rust_checks, false);
  assert.equal(plan.contracts_rust, false);
  assert.equal(plan.contracts, false);
  assert.equal(plan.runtime_packages, false);
  assert.equal(plan.platform, true);
  assert.equal(plan.run_docs, true);
  assert.equal(plan.run_cli_core, false);
  assert.equal(plan.run_mcp, false);
  assert.equal(plan.run_rust, false);
  assert.equal(plan.run_native_execution, false);
});

test('examples-reference PR runs only platform docs lane', () => {
  const plan = selectLanes({
    eventName: 'pull_request',
    files: ['examples/planner-shared/workflow.md', 'examples/reference-projects.lock.json'],
  });
  assert.equal(plan.mode, 'filtered');
  assert.deepEqual(plan.areas, ['examples-reference']);
  assert.equal(plan.platform, true);
  assert.equal(plan.run_docs, true);
  assert.equal(plan.rust_checks, false);
  assert.equal(plan.contracts, false);
});

test('examples-mcp PR runs contracts and platform MCP lane only', () => {
  const plan = selectLanes({
    eventName: 'pull_request',
    files: ['examples/mcp/ai-factory-extension.json'],
  });
  assert.equal(plan.mode, 'filtered');
  assert.deepEqual(plan.areas, ['examples-mcp']);
  assert.equal(plan.contracts_rust, true);
  assert.equal(plan.contracts, true);
  assert.equal(plan.platform, true);
  assert.equal(plan.run_mcp, true);
  assert.equal(plan.rust_checks, false);
  assert.equal(plan.run_docs, false);
  assert.equal(plan.run_cli_core, false);
  assert.equal(plan.run_rust, false);
  assert.equal(plan.run_native_execution, false);
  assert.equal(plan.runtime_packages, false);
});

test('self-runtime PR runs only contracts-rust producer and runtime-packages lane', () => {
  const plan = selectLanes({
    eventName: 'pull_request',
    files: ['lekalo.yaml', 'lekalo/rules/runtime-protocol/rules.json'],
  });
  assert.equal(plan.mode, 'filtered');
  assert.deepEqual(plan.areas, ['self-runtime']);
  assert.equal(plan.contracts_rust, true);
  assert.equal(plan.runtime_packages, true);
  assert.equal(plan.contracts, false);
  assert.equal(plan.rust_checks, false);
  assert.equal(plan.platform, false);
});

test('Dependabot npm PR (root package.json / package-lock.json) runs contracts only, skipping Rust and 3-OS platform', () => {
  const plan = selectLanes({
    eventName: 'pull_request',
    files: ['package.json', 'package-lock.json'],
  });
  assert.equal(plan.mode, 'filtered');
  assert.deepEqual(plan.areas, ['npm-deps']);
  assert.equal(plan.contracts_rust, true);
  assert.equal(plan.contracts, true);
  assert.equal(plan.rust_checks, false);
  assert.equal(plan.runtime_packages, false);
  assert.equal(plan.platform, false);
});

test('multi-area narrow PR takes the union of required lanes', () => {
  const plan = selectLanes({
    eventName: 'pull_request',
    files: ['docs/mcp.md', 'examples/mcp/ai-factory-extension.json', 'lekalo.yaml'],
  });
  assert.equal(plan.mode, 'filtered');
  assert.deepEqual(plan.areas, ['docs', 'examples-mcp', 'self-runtime']);
  assert.equal(plan.contracts_rust, true);
  assert.equal(plan.contracts, true);
  assert.equal(plan.runtime_packages, true);
  assert.equal(plan.platform, true);
  assert.equal(plan.run_docs, true);
  assert.equal(plan.run_mcp, true);
  assert.equal(plan.rust_checks, false);
  assert.equal(plan.run_cli_core, false);
  assert.equal(plan.run_rust, false);
  assert.equal(plan.run_native_execution, false);
});

test('core, contracts, scripts, external-tools, tests, and CI paths trigger full run', () => {
  for (const path of [
    'crates/lekalo-core/src/lib.rs',
    'Cargo.toml',
    'Cargo.lock',
    'contracts/model.schema.v1.3.6.json',
    'external-tools.lock.json',
    'scripts/check-ci-platform.mjs',
    'tests/fixtures/model/minimal/project.yaml',
    '.github/workflows/ci.yml',
    '.github/dependabot.yml',
    '.gitattributes',
  ]) {
    const plan = selectLanes({ eventName: 'pull_request', files: ['docs/model.md', path] });
    assert.equal(plan.mode, 'full', `${path} must trigger full run`);
    for (const key of LANE_KEYS) {
      assert.equal(plan[key], true, `${path} must enable ${key}`);
    }
  }
});

test('unclassified, unsafe, empty, or missing diff fails closed to a full run', () => {
  for (const files of [
    null,
    undefined,
    [],
    ['unknown-top-level/file.txt'],
    ['docs/model.md', 'new-root-file.toml'],
    ['adapters/node-typescript/adapter.mjs'],
    ['../outside.txt'],
    ['/etc/passwd'],
    ['docs\\model.md'],
    [''],
  ]) {
    const plan = selectLanes({ eventName: 'pull_request', files });
    assert.equal(plan.mode, 'full', `expected fail-closed full for ${JSON.stringify(files)}`);
    for (const key of LANE_KEYS) {
      assert.equal(plan[key], true, `fail-closed must enable ${key}`);
    }
  }
});

test('formatGithubOutputs emits every lane key as strict true/false strings', () => {
  const plan = selectLanes({ eventName: 'pull_request', files: ['docs/cli.md'] });
  const text = formatGithubOutputs(plan);
  assert.match(text, /^mode=filtered$/m);
  assert.match(text, /^areas=docs$/m);
  assert.match(text, /^run_docs=true$/m);
  assert.match(text, /^rust_checks=false$/m);
});

test('CI gate passes when selected lanes succeed and unselected lanes are skipped', () => {
  const docsPlan = selectLanes({ eventName: 'pull_request', files: ['docs/cli.md'] });
  const summary = evaluateGate(makeNeeds(docsPlan));
  assert.equal(summary.ok, true);
  assert.deepEqual(summary.succeeded.sort(), ['changes', 'platform']);
  assert.ok(summary.skipped.includes('fmt'));
  assert.ok(summary.skipped.includes('contracts'));

  const fullPlan = selectLanes({ eventName: 'push', ref: 'refs/heads/main' });
  const mainSummary = evaluateGate(makeNeeds(fullPlan), { ref: 'refs/heads/main' });
  assert.equal(mainSummary.ok, true);
  assert.deepEqual(mainSummary.skipped, ['release-version']);

  const tagSummary = evaluateGate(
    makeNeeds(fullPlan, { 'release-version': { result: 'success' } }),
    { ref: 'refs/tags/v1.3.6' },
  );
  assert.equal(tagSummary.ok, true);
  assert.deepEqual(tagSummary.skipped, []);
});

test('CI gate rejects failed, cancelled, or unexpectedly skipped selected lanes', () => {
  const docsPlan = selectLanes({ eventName: 'pull_request', files: ['docs/cli.md'] });
  // Failed selected lane blocks merge.
  assert.throws(
    () => evaluateGate(makeNeeds(docsPlan, { platform: { result: 'failure' } })),
    /platform: failure/,
  );
  // Cancelled lane blocks merge.
  assert.throws(
    () => evaluateGate(makeNeeds(docsPlan, { platform: { result: 'cancelled' } })),
    /platform: cancelled/,
  );
  // Selected lane silently skipped blocks merge (anti-bypass).
  assert.throws(
    () => evaluateGate(makeNeeds(docsPlan, { platform: { result: 'skipped' } })),
    /selected lane ended as skipped/,
  );
  // Failed `changes` job blocks merge.
  assert.throws(
    () => evaluateGate(makeNeeds(docsPlan, { changes: { result: 'failure' } })),
    /changes/,
  );
  // Skipped tag parity on a release tag blocks release.
  const fullPlan = selectLanes({ eventName: 'push', ref: 'refs/tags/v1.3.6' });
  assert.throws(
    () => evaluateGate(makeNeeds(fullPlan), { ref: 'refs/tags/v1.3.6' }),
    /release-version: selected lane ended as skipped/,
  );
  // Missing job in `needs` fails closed.
  const incomplete = makeNeeds(docsPlan);
  delete incomplete.clippy;
  assert.throws(() => evaluateGate(incomplete), /CI gate needs mismatch/);
  assert.equal(GATE_JOB_IDS.length, 9);
});
