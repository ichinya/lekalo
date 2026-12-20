#!/usr/bin/env node
// Issue #194: PR path-filter lane selection and final CI gate verification.
//
// Fail-closed design:
// - Push to main, release tags (refs/tags/v*), and workflow_dispatch disable
//   filtering and run every lane.
// - Pull requests diff HEAD^1..HEAD (the synthetic GitHub merge commit) with
//   --no-renames so renames emit both old and new paths. Any git error,
//   non-merge checkout, empty diff, unsafe path, or unclassified path falls
//   back to a full run.
// - The final CI gate job verifies that `changes` succeeded, every selected
//   lane ended in `success`, unselected lanes ended in `skipped` (or `success`),
//   and zero jobs failed or were cancelled.

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const LANE_KEYS = [
  'full',
  'rust_checks',
  'contracts_rust',
  'contracts',
  'runtime_packages',
  'platform',
  'run_cli_core',
  'run_docs',
  'run_mcp',
  'run_rust',
  'run_native_execution',
];

export const GATE_JOB_IDS = [
  'changes',
  'release-version',
  'contracts-rust',
  'contracts',
  'fmt',
  'clippy',
  'msrv',
  'platform',
  'runtime-packages',
];

const ALL_LANES_TRUE = Object.freeze(
  Object.fromEntries(LANE_KEYS.map((key) => [key, true])),
);

const ALL_LANES_FALSE = Object.freeze(
  Object.fromEntries(LANE_KEYS.map((key) => [key, false])),
);

const exact = (...paths) => {
  const set = new Set(paths);
  return (path) => set.has(path);
};

const prefix = (...prefixes) => (path) => prefixes.some((p) => path.startsWith(p));

const anyOf = (...matchers) => (path) => matchers.some((match) => match(path));

// Ordered rules: narrow areas are checked before broader directories (such as
// `scripts/README.md` before `scripts/` and `tests/fixtures/docs/` before
// `tests/`). Any path not matched here falls through to `unclassified` -> full.
export const AREA_RULES = Object.freeze([
  {
    id: 'docs',
    match: anyOf(
      exact(
        'README.md',
        'adapters/php-laravel/README.md',
        'adapters/php-laravel/THIRD_PARTY_NOTICES.md',
        'scripts/README.md',
        'examples/README.md',
        'examples/brownfield-hono-drizzle-mysql/README.md',
      ),
      prefix('docs/', 'tests/fixtures/docs/'),
    ),
    lanes: { platform: true, run_docs: true },
  },
  {
    id: 'examples-reference',
    match: anyOf(
      exact(
        'examples/compose.yaml',
        'examples/extraction.compose.yaml',
        'examples/reference-projects.lock.json',
      ),
      prefix('examples/planner-shared/'),
    ),
    lanes: { platform: true, run_docs: true },
  },
  {
    id: 'examples-mcp',
    match: prefix('examples/mcp/'),
    lanes: { contracts_rust: true, contracts: true, platform: true, run_mcp: true },
  },
  {
    id: 'self-runtime',
    match: anyOf(exact('lekalo.yaml'), prefix('lekalo/')),
    lanes: { contracts_rust: true, runtime_packages: true },
  },
  {
    id: 'npm-deps',
    match: exact('package.json', 'package-lock.json'),
    lanes: { contracts_rust: true, contracts: true },
  },
  {
    id: 'crates',
    match: anyOf(exact('Cargo.toml', 'Cargo.lock'), prefix('crates/')),
    lanes: ALL_LANES_TRUE,
  },
  {
    id: 'contracts',
    match: prefix('contracts/'),
    lanes: ALL_LANES_TRUE,
  },
  {
    id: 'external-tools',
    match: exact('external-tools.lock.json'),
    lanes: ALL_LANES_TRUE,
  },
  {
    id: 'scripts',
    match: prefix('scripts/'),
    lanes: ALL_LANES_TRUE,
  },
  {
    id: 'tests',
    match: prefix('tests/'),
    lanes: ALL_LANES_TRUE,
  },
  {
    id: 'ci',
    match: prefix('.github/'),
    lanes: ALL_LANES_TRUE,
  },
  {
    id: 'repo-config',
    match: exact('.gitattributes', '.gitignore', '.gitguardian.yaml'),
    lanes: ALL_LANES_TRUE,
  },
]);

export function classifyPath(rawPath) {
  if (typeof rawPath !== 'string' || rawPath.length === 0) return 'unclassified';
  if (rawPath.includes('\0') || rawPath.includes('\\') || rawPath.startsWith('/')) {
    return 'unclassified';
  }
  const path = rawPath.startsWith('./') ? rawPath.slice(2) : rawPath;
  const parts = path.split('/');
  if (parts.some((part) => part === '' || part === '.' || part === '..')) {
    return 'unclassified';
  }
  for (const rule of AREA_RULES) {
    if (rule.match(path)) return rule.id;
  }
  return 'unclassified';
}

export function selectLanes({ eventName, ref = '', files } = {}) {
  if (eventName !== 'pull_request') {
    return {
      mode: 'full',
      reason: `non-pull-request:${eventName || 'unknown'}`,
      ref,
      areas: ['full'],
      ...ALL_LANES_TRUE,
    };
  }
  if (!Array.isArray(files) || files.length === 0) {
    return {
      mode: 'full',
      reason: 'fail-closed-empty-or-unavailable-diff',
      ref,
      areas: ['unclassified'],
      ...ALL_LANES_TRUE,
    };
  }

  const matchedAreas = new Set();
  const combined = { ...ALL_LANES_FALSE };
  let triggerFull = false;
  let fullReason = '';

  for (const file of files) {
    const area = classifyPath(file);
    matchedAreas.add(area);
    if (area === 'unclassified') {
      triggerFull = true;
      fullReason = `unclassified-path:${file}`;
      continue;
    }
    const rule = AREA_RULES.find((entry) => entry.id === area);
    if (!rule || rule.lanes.full) {
      triggerFull = true;
      if (!fullReason) fullReason = `full-area:${area}`;
      continue;
    }
    for (const [key, enabled] of Object.entries(rule.lanes)) {
      if (enabled) combined[key] = true;
    }
  }

  const areas = [...matchedAreas].sort();
  if (triggerFull) {
    return {
      mode: 'full',
      reason: fullReason || 'full-area',
      ref,
      areas,
      ...ALL_LANES_TRUE,
    };
  }

  // Enforce producer-consumer invariants in the computed plan.
  combined.contracts_rust = combined.contracts || combined.runtime_packages;
  combined.platform =
    combined.run_cli_core ||
    combined.run_docs ||
    combined.run_mcp ||
    combined.run_rust ||
    combined.run_native_execution;

  // Fail closed if a filtered match somehow enabled zero lanes.
  if (
    !combined.rust_checks &&
    !combined.contracts_rust &&
    !combined.contracts &&
    !combined.runtime_packages &&
    !combined.platform
  ) {
    return {
      mode: 'full',
      reason: 'fail-closed-zero-lanes',
      ref,
      areas,
      ...ALL_LANES_TRUE,
    };
  }

  return {
    mode: 'filtered',
    reason: 'path-filter',
    ref,
    areas,
    ...combined,
  };
}

export function readPrChangedFiles(cwd = process.cwd()) {
  try {
    // GitHub Actions `pull_request` checks out a synthetic merge commit
    // (`refs/pull/<n>/merge`) whose first parent is the base branch and second
    // parent is the PR head. With `fetch-depth: 2`, both parents exist locally.
    execFileSync('git', ['rev-parse', '--verify', '--quiet', 'HEAD^2'], {
      cwd,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const raw = execFileSync(
      'git',
      ['diff', '--name-only', '-z', '--no-renames', 'HEAD^1', 'HEAD'],
      { cwd, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] },
    );
    return raw.split('\0').filter(Boolean);
  } catch {
    return null;
  }
}

export function formatGithubOutputs(plan) {
  const lines = [
    `mode=${plan.mode}`,
    `reason=${plan.reason}`,
    `areas=${plan.areas.join(',')}`,
  ];
  for (const key of LANE_KEYS) {
    lines.push(`${key}=${plan[key] ? 'true' : 'false'}`);
  }
  return `${lines.join('\n')}\n`;
}

export function evaluateGate(needs, { ref = '' } = {}) {
  assert.ok(needs && typeof needs === 'object' && !Array.isArray(needs), 'Missing needs context');
  const keys = Object.keys(needs).sort();
  assert.deepEqual(
    keys,
    [...GATE_JOB_IDS].sort(),
    `CI gate needs mismatch: expected ${GATE_JOB_IDS.join(', ')}`,
  );

  const changes = needs.changes;
  assert.equal(
    changes?.result,
    'success',
    `Lane selector job "changes" did not succeed: ${changes?.result ?? 'missing'}`,
  );

  const outputs = changes.outputs ?? {};
  for (const key of LANE_KEYS) {
    assert.ok(
      outputs[key] === 'true' || outputs[key] === 'false',
      `Invalid or missing changes output "${key}": ${String(outputs[key])}`,
    );
  }

  const isTag = typeof ref === 'string' && ref.startsWith('refs/tags/v');
  const required = {
    changes: true,
    'release-version': isTag,
    'contracts-rust': outputs.contracts_rust === 'true',
    contracts: outputs.contracts === 'true',
    fmt: outputs.rust_checks === 'true',
    clippy: outputs.rust_checks === 'true',
    msrv: outputs.rust_checks === 'true',
    platform: outputs.platform === 'true',
    'runtime-packages': outputs.runtime_packages === 'true',
  };

  const validResults = new Set(['success', 'skipped', 'failure', 'cancelled']);
  const succeeded = [];
  const skipped = [];
  const problems = [];

  for (const id of GATE_JOB_IDS) {
    const result = needs[id]?.result;
    if (!validResults.has(result)) {
      problems.push(`${id}: unknown result ${String(result)}`);
      continue;
    }
    if (result === 'failure' || result === 'cancelled') {
      problems.push(`${id}: ${result}`);
      continue;
    }
    if (required[id] && result !== 'success') {
      problems.push(`${id}: selected lane ended as ${result} instead of success`);
      continue;
    }
    if (result === 'success') succeeded.push(id);
    else skipped.push(id);
  }

  if (problems.length > 0) {
    throw new Error(`CI gate failed:\n- ${problems.join('\n- ')}`);
  }

  return {
    ok: true,
    mode: outputs.mode ?? 'unknown',
    areas: outputs.areas ?? '',
    succeeded,
    skipped,
  };
}

function main(argv) {
  if (argv.includes('--verify-gate')) {
    const raw = process.env.NEEDS_JSON;
    assert.ok(raw, 'NEEDS_JSON environment variable is required for --verify-gate');
    const summary = evaluateGate(JSON.parse(raw), { ref: process.env.GITHUB_REF ?? '' });
    process.stdout.write(`${JSON.stringify(summary)}\n`);
    return;
  }

  let outputFile = null;
  const filesArg = [];
  let explicitFiles = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--github-output') {
      outputFile = argv[++i];
      assert.ok(outputFile, '--github-output requires a file path');
    } else if (arg === '--files') {
      explicitFiles = true;
      while (i + 1 < argv.length && !argv[i + 1].startsWith('--')) {
        filesArg.push(argv[++i]);
      }
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  const eventName = process.env.GITHUB_EVENT_NAME ?? 'pull_request';
  const ref = process.env.GITHUB_REF ?? '';
  const files =
    eventName !== 'pull_request'
      ? null
      : explicitFiles
        ? filesArg
        : readPrChangedFiles();

  const plan = selectLanes({ eventName, ref, files });
  if (outputFile) {
    appendFileSync(outputFile, formatGithubOutputs(plan));
  }
  process.stdout.write(`${JSON.stringify(plan)}\n`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`${error?.message ?? error}\n`);
    process.exitCode = 1;
  }
}
