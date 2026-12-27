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
import {
  buildCombinedReport,
  renderCombinedMarkdown,
} from './perf-baseline-report.mjs';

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

test('buildCombinedReport aggregates 3 OSes, computes main deltas, and ranks top phases', () => {
  const makeOsReport = (osLabel, scale, sha) => {
    const results = [
      {
        project: 'large',
        command: 'validate',
        mode: 'cold',
        iterations: 3,
        wall_ms: { median: 100 * scale },
        cli_total_ms: { median: 90 * scale },
        startup_overhead_ms: 10 * scale,
        unaccounted_ms: 2 * scale,
        phases: [
          { phase: 'parse.yaml', calls: 141, self_ms: 50 * scale, total_ms: 50 * scale, pct_self: 55.56, pct_total: 55.56 },
          { phase: 'ir.compile', calls: 1, self_ms: 25 * scale, total_ms: 25 * scale, pct_self: 27.78, pct_total: 27.78 },
          { phase: 'fs.read_files', calls: 1, self_ms: 13 * scale, total_ms: 13 * scale, pct_self: 14.44, pct_total: 14.44 },
        ],
        top_phases: [
          { phase: 'parse.yaml', calls: 141, self_ms: 50 * scale, total_ms: 50 * scale, pct_self: 55.56, pct_total: 55.56 },
        ],
      },
      {
        project: 'large',
        command: 'scan',
        mode: 'cold',
        iterations: 3,
        wall_ms: { median: 300 * scale },
        cli_total_ms: { median: 290 * scale },
        startup_overhead_ms: 10 * scale,
        unaccounted_ms: 5 * scale,
        phases: [
          { phase: 'scan.adapter_exchange', calls: 2, self_ms: 220 * scale, total_ms: 220 * scale, pct_self: 75.86, pct_total: 75.86 },
          { phase: 'parse.yaml', calls: 141, self_ms: 50 * scale, total_ms: 50 * scale, pct_self: 17.24, pct_total: 17.24 },
        ],
        top_phases: [
          { phase: 'scan.adapter_exchange', calls: 2, self_ms: 220 * scale, total_ms: 220 * scale, pct_self: 75.86, pct_total: 75.86 },
        ],
      },
    ];
    return {
      schema: 'lekalo.perf-baseline/v1',
      git_sha: sha,
      environment: { os_label: osLabel, platform: osLabel, arch: 'x64', cpu_count: 4 },
      invariance_verified: true,
      projects: [{ id: 'large', source: 'synthetic:20m-141f', yamlFiles: 141, yamlBytes: 180000, symbol: 'mod_10.item' }],
      results,
      global_top_phases: computeGlobalTopPhases(results, 5),
    };
  };

  const current = new Map([
    ['windows-latest', makeOsReport('windows-latest', 2.0, 'head111')],
    ['ubuntu-26.04', makeOsReport('ubuntu-26.04', 1.0, 'head111')],
    ['macos-latest', makeOsReport('macos-latest', 1.2, 'head111')],
  ]);
  const baseline = new Map([
    ['ubuntu-26.04', makeOsReport('ubuntu-26.04', 1.25, 'main000')],
    ['macos-latest', makeOsReport('macos-latest', 1.2, 'main000')],
    ['windows-latest', makeOsReport('windows-latest', 2.0, 'main000')],
  ]);

  const combined = buildCombinedReport(current, baseline);
  assert.deepEqual(combined.os_labels, ['ubuntu-26.04', 'macos-latest', 'windows-latest']);
  assert.equal(combined.baseline_git_sha, 'main000');

  const validateRow = combined.matrix.find((row) => row.command === 'validate');
  assert.equal(validateRow.cells['ubuntu-26.04'].wall_vs_main.delta_pct, -20);
  assert.equal(combined.top_phases_all_commands[0].phase, 'scan.adapter_exchange');
  assert.equal(combined.top_phases_core_commands[0].phase, 'parse.yaml');

  const singleMd = renderSingleOsMarkdown(current.get('ubuntu-26.04'));
  assert.match(singleMd, /Lekalo CLI Performance Baseline \(ubuntu-26\.04\)/);

  const md = renderCombinedMarkdown(combined);
  assert.match(md, /Command × Project × OS Matrix/);
  assert.match(md, /-20\.0%/);
  assert.match(md, /`scan\.adapter_exchange`/);
  assert.match(md, /`parse\.yaml`/);
});
