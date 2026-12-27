#!/usr/bin/env node
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, existsSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  computeGlobalTopPhases,
  generateSyntheticLargeProject,
  renderSingleOsMarkdown,
  stageProjectTemplate,
  summarizeNumbers,
} from './bench-cli-timings.mjs';

test('summarizeNumbers computes exact median, mean, min, p95, max', () => {
  const stats = summarizeNumbers([50, 10, 30, 20, 40]);
  assert.equal(stats.count, 5);
  assert.equal(stats.min, 10);
  assert.equal(stats.median, 30);
  assert.equal(stats.mean, 30);
  assert.equal(stats.p95, 50);
  assert.equal(stats.max, 50);

  const even = summarizeNumbers([10, 20, 30, 40]);
  assert.equal(even.median, 25);
});

test('generateSyntheticLargeProject builds 141 deterministic YAML files and 20 TS files', () => {
  const work = mkdtempSync(join(tmpdir(), 'lekalo-bench-test-'));
  try {
    const dir = join(work, 'large');
    generateSyntheticLargeProject(dir, 20);
    assert.equal(existsSync(join(dir, 'lekalo', 'project.yaml')), true);
    assert.equal(existsSync(join(dir, 'lekalo', 'modules', 'mod_00', 'module.yaml')), true);
    assert.equal(existsSync(join(dir, 'lekalo', 'modules', 'mod_19', 'scenarios.yaml')), true);
    assert.equal(existsSync(join(dir, 'src', 'mod_10.ts')), true);

    const mod10 = readFileSync(join(dir, 'lekalo', 'modules', 'mod_10', 'module.yaml'), 'utf8');
    assert.match(mod10, /- "mod_00"/);
    assert.match(mod10, /- "mod_09"/);

    const staged = stageProjectTemplate('large', work);
    assert.equal(staged.yamlFiles, 141);
    assert.equal(staged.symbol, 'mod_10.item');
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test('stageProjectTemplate stages small and medium fixtures cleanly without .lekalo', () => {
  const work = mkdtempSync(join(tmpdir(), 'lekalo-stage-test-'));
  try {
    const small = stageProjectTemplate('small', work);
    assert.equal(small.source, 'examples/planner-shared');
    assert.equal(small.yamlFiles, 6);
    assert.equal(existsSync(join(small.templateDir, '.lekalo')), false);
    assert.equal(existsSync(join(small.templateDir, 'adapters', 'ts-scanner.mjs')), true);
    assert.equal(
      existsSync(join(small.templateDir, 'adapters', 'node-typescript', 'node-adapter.json')),
      true,
    );

    const medium = stageProjectTemplate('medium', work);
    assert.equal(medium.source, 'tests/fixtures/inspect/planner');
    assert.equal(medium.yamlFiles, 14);
    assert.equal(medium.symbol, 'planner.task');
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test('renderSingleOsMarkdown displays the runner and ranked phases', () => {
  const results = [{
    project: 'large',
    command: 'validate',
    mode: 'cold',
    wall_ms: { median: 100 },
    cli_total_ms: { median: 90 },
    startup_overhead_ms: 10,
    phases: [{ phase: 'parse.yaml', self_ms: 50, pct_self: 55.56 }],
    top_phases: [{ phase: 'parse.yaml', self_ms: 50, pct_self: 55.56 }],
  }];
  const output = renderSingleOsMarkdown({
    schema: 'lekalo.perf-baseline/v1',
    git_sha: 'head111',
    environment: { os_label: 'ubuntu-26.04', platform: 'linux', arch: 'x64', cpu_count: 4 },
    invariance_verified: true,
    projects: [],
    results,
    global_top_phases: computeGlobalTopPhases(results, 5),
  });
  assert.match(output, /Lekalo CLI Performance Baseline \(ubuntu-26\.04\)/);
  assert.match(output, /`parse\.yaml`/);
});
