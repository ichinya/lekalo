#!/usr/bin/env node
// Issue #203: Reproducible CLI latency and phase-timing baseline harness.
//
// Measures `load`, `validate`, `inspect`, `impact`, `context`, `scan`, and
// `verify` across three reference projects:
//   - small:  examples/planner-shared (6 YAML files, 1 module)
//   - medium: tests/fixtures/inspect/planner (14 block-YAML files, 3 modules)
//   - large:  deterministic synthetic project (141 block-YAML files, 20 modules)
//
// Captures both wall-clock time (including OS process spawn overhead) and
// internal per-phase timings via LEKALO_TIMINGS_FILE without altering stdout,
// exit code, or SQLite cache contents.

import { spawnSync } from 'node:child_process';
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { arch, cpus, platform, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const TS_SCANNER = join(REPO_ROOT, 'tests', 'fixtures', 'bindings', 'ts-scanner.mjs');
const ORCHESTRATION_ENTRY = 'adapters/node-typescript/node-adapter.json';
const ORCHESTRATION_BINARY = resolve(
  process.env.LEKALO_ORCHESTRATION_FIXTURE ??
    join(REPO_ROOT, 'target/test-fixtures/debug', process.platform === 'win32' ? 'orchestration-adapter.exe' : 'orchestration-adapter'),
);
const ORCHESTRATION_ARGS = ['--', ORCHESTRATION_BINARY, ORCHESTRATION_ENTRY];

export const ALL_PROJECTS = ['small', 'medium', 'large'];
export const ALL_COMMANDS = ['load', 'validate', 'inspect', 'impact', 'context', 'scan', 'verify'];
export const CACHED_COMMANDS = new Set(['load', 'validate']);

function round3(value) {
  return Math.round(value * 1000) / 1000;
}

function round2(value) {
  return Math.round(value * 100) / 100;
}

export function summarizeNumbers(samples) {
  if (!samples.length) {
    return { count: 0, min: 0, median: 0, mean: 0, p95: 0, max: 0 };
  }
  const sorted = [...samples].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  const median =
    sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
  const mean = sorted.reduce((acc, value) => acc + value, 0) / sorted.length;
  const p95Index = Math.min(sorted.length - 1, Math.ceil(sorted.length * 0.95) - 1);
  return {
    count: sorted.length,
    min: round3(sorted[0]),
    median: round3(median),
    mean: round3(mean),
    p95: round3(sorted[p95Index]),
    max: round3(sorted[sorted.length - 1]),
  };
}

function aliasFreeDir(dir) {
  return realpathSync.native ? realpathSync.native(dir) : realpathSync(dir);
}

function countYamlTree(projectDir) {
  const lekaloDir = join(projectDir, 'lekalo');
  let files = 0;
  let bytes = 0;
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.name.endsWith('.yaml') || entry.name.endsWith('.yml')) {
        files += 1;
        bytes += statSync(full).size;
      }
    }
  };
  if (existsSync(lekaloDir)) {
    walk(lekaloDir);
  }
  return { yamlFiles: files, yamlBytes: bytes };
}

function writeFileEnsure(path, content) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content, 'utf8');
}

function pad2(index) {
  return String(index).padStart(2, '0');
}

export function generateSyntheticLargeProject(destDir, moduleCount = 20) {
  mkdirSync(join(destDir, 'lekalo', 'modules'), { recursive: true });
  writeFileEnsure(
    join(destDir, 'lekalo', 'project.yaml'),
    [
      'schema_version: "0.2.16"',
      'definitions:',
      '  - id: synth_large',
      '    kind: project',
      '    version: 1',
      `    description: "Deterministic synthetic benchmark project (${moduleCount} modules)"`,
      '    derived_from:',
      '      - "BENCH-REQ-001"',
      '      - "BENCH-REQ-002"',
      '',
    ].join('\n'),
  );

  writeFileEnsure(
    join(destDir, 'package.json'),
    JSON.stringify({ name: 'mod_00', version: '1.0.0', private: true }, null, 2) + '\n',
  );

  for (let i = 0; i < moduleCount; i += 1) {
    const mod = `mod_${pad2(i)}`;
    const prev = i > 0 ? `mod_${pad2(i - 1)}` : null;
    const modDir = join(destDir, 'lekalo', 'modules', mod);
    mkdirSync(modDir, { recursive: true });

    const imports = [];
    if (i > 0) imports.push('mod_00');
    if (prev && prev !== 'mod_00') imports.push(prev);
    const importsBlock =
      imports.length > 0
        ? ['    imports:', ...imports.map((dep) => `      - "${dep}"`)]
        : [];

    writeFileEnsure(
      join(modDir, 'module.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}`,
        '    kind: module',
        '    version: 1',
        `    description: "Synthetic module ${mod}"`,
        ...importsBlock,
        '',
      ].join('\n'),
    );

    const extraParentField = prev
      ? [
          '      - name: parent_ref',
          `        type: "${prev}.item_id?"`,
        ]
      : [];
    const extraRootField =
      i > 0
        ? [
            '      - name: tenant_id',
            '        type: "mod_00.item_id"',
            '        required: true',
          ]
        : [];

    writeFileEnsure(
      join(modDir, 'entities.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}.item_id`,
        '    kind: scalar',
        '    version: 1',
        `    description: "Identifier for ${mod} items"`,
        '    base: uuid',
        '    visibility: project',
        `  - id: ${mod}.label`,
        '    kind: scalar',
        '    version: 1',
        `    description: "Short display label in ${mod}"`,
        '    base: string',
        '    visibility: project',
        `  - id: ${mod}.state`,
        '    kind: enum',
        '    version: 1',
        `    description: "Lifecycle state in ${mod}"`,
        '    visibility: project',
        '    values:',
        '      - value: draft',
        '        description: "Initial state"',
        '      - value: active',
        '        description: "Active state"',
        '      - value: archived',
        '        description: "Archived state"',
        `  - id: ${mod}.metadata`,
        '    kind: value-object',
        '    version: 1',
        `    description: "Structured metadata in ${mod}"`,
        '    fields:',
        '      - name: label',
        `        type: "${mod}.label"`,
        '        required: true',
        '      - name: tag',
        `        type: "${mod}.label?"`,
        `  - id: ${mod}.item`,
        '    kind: entity',
        '    version: 1',
        `    description: "Primary domain entity of ${mod}"`,
        '    visibility: project',
        '    fields:',
        '      - name: item_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '      - name: label',
        `        type: "${mod}.label"`,
        '        required: true',
        '      - name: state',
        `        type: "${mod}.state"`,
        '        required: true',
        '      - name: meta',
        `        type: "${mod}.metadata?"`,
        ...extraRootField,
        ...extraParentField,
        '    identity:',
        '      - item_id',
        `  - id: ${mod}.record`,
        '    kind: entity',
        '    version: 1',
        `    description: "Audit record entity of ${mod}"`,
        '    fields:',
        '      - name: record_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '      - name: subject_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '      - name: summary',
        `        type: "${mod}.label"`,
        '        required: true',
        '    identity:',
        '      - record_id',
        '',
      ].join('\n'),
    );

    writeFileEnsure(
      join(modDir, 'commands.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}.create_item_effect`,
        '    kind: effect',
        '    version: 1',
        `    description: "Create item in ${mod}"`,
        '    operation: create',
        `    entity: "${mod}.item"`,
        '    emits:',
        `      - "${mod}.item_created"`,
        `  - id: ${mod}.update_item_effect`,
        '    kind: effect',
        '    version: 1',
        `    description: "Update item in ${mod}"`,
        '    operation: update',
        `    entity: "${mod}.item"`,
        `  - id: ${mod}.archive_item_effect`,
        '    kind: effect',
        '    version: 1',
        `    description: "Archive item in ${mod}"`,
        '    operation: delete',
        `    entity: "${mod}.item"`,
        '    emits:',
        `      - "${mod}.item_archived"`,
        `  - id: ${mod}.create_item`,
        '    kind: command',
        '    version: 1',
        `    description: "Create one item in ${mod}"`,
        '    derived_from:',
        '      - "BENCH-REQ-001"',
        '    input:',
        '      - name: item_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '      - name: label',
        `        type: "${mod}.label"`,
        '        required: true',
        '    effects:',
        `      - "${mod}.create_item_effect"`,
        `  - id: ${mod}.update_item`,
        '    kind: command',
        '    version: 1',
        `    description: "Update item label in ${mod}"`,
        '    input:',
        '      - name: item_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '      - name: label',
        `        type: "${mod}.label"`,
        '        required: true',
        '    effects:',
        `      - "${mod}.update_item_effect"`,
        `  - id: ${mod}.archive_item`,
        '    kind: command',
        '    version: 1',
        `    description: "Archive item in ${mod}"`,
        '    input:',
        '      - name: item_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '    effects:',
        `      - "${mod}.archive_item_effect"`,
        '',
      ].join('\n'),
    );

    const extraReads = prev ? [`      - "${prev}.item"`] : [];
    writeFileEnsure(
      join(modDir, 'queries.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}.get_state`,
        '    kind: query',
        '    version: 1',
        `    description: "Read current state in ${mod}"`,
        '    reads:',
        `      - "${mod}.item"`,
        '    returns:',
        `      ref: "${mod}.state"`,
        `  - id: ${mod}.list_items`,
        '    kind: query',
        '    version: 1',
        `    description: "List items in ${mod}"`,
        '    reads:',
        `      - "${mod}.item"`,
        ...extraReads,
        '    returns:',
        '      list:',
        `        ref: "${mod}.item"`,
        '',
      ].join('\n'),
    );

    writeFileEnsure(
      join(modDir, 'events.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}.item_created`,
        '    kind: event',
        '    version: 1',
        `    description: "Emitted when ${mod}.item is created"`,
        '    payload:',
        '      - name: item_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '      - name: label',
        `        type: "${mod}.label"`,
        `  - id: ${mod}.item_archived`,
        '    kind: event',
        '    version: 1',
        `    description: "Emitted when ${mod}.item is archived"`,
        '    payload:',
        '      - name: item_id',
        `        type: "${mod}.item_id"`,
        '        required: true',
        '',
      ].join('\n'),
    );

    writeFileEnsure(
      join(modDir, 'policies.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}.deny_bulk_archive`,
        '    kind: policy',
        '    version: 1',
        `    description: "Prevent unapproved archive in ${mod}"`,
        '    applies_to:',
        `      - "${mod}.archive_item"`,
        '    decision: deny',
        '',
      ].join('\n'),
    );

    writeFileEnsure(
      join(modDir, 'scenarios.yaml'),
      [
        'schema_version: "0.2.16"',
        'definitions:',
        `  - id: ${mod}.create_flow`,
        '    kind: scenario',
        '    version: 1',
        `    description: "Creation scenario for ${mod}"`,
        `    summary: "Creating a ${mod} item emits item_created."`,
        '    covers:',
        `      - "${mod}.create_item"`,
        `      - "${mod}.item_created"`,
        '',
      ].join('\n'),
    );

    writeFileEnsure(
      join(destDir, 'src', `${mod}.ts`),
      [
        `export type ItemId${pad2(i)} = string;`,
        `export interface Metadata${pad2(i)} { label: string; tag?: string; }`,
        `export enum State${pad2(i)} { Draft = "draft", Active = "active", Archived = "archived" }`,
        `export class Item${pad2(i)} { constructor(public itemId: string, public label: string) {} }`,
        `export function createItem${pad2(i)}(id: string, label: string) { return new Item${pad2(i)}(id, label); }`,
        `export function archiveItem${pad2(i)}(id: string) { return id; }`,
        '',
      ].join('\n'),
    );
  }
}

function attachBenchmarkSupportFiles(projectDir, packageName, tsFiles) {
  if (!existsSync(join(projectDir, 'package.json'))) {
    writeFileEnsure(
      join(projectDir, 'package.json'),
      JSON.stringify({ name: packageName, version: '1.0.0', private: true }, null, 2) + '\n',
    );
  }
  for (const [relPath, content] of Object.entries(tsFiles)) {
    writeFileEnsure(join(projectDir, relPath), content);
  }
  mkdirSync(join(projectDir, 'adapters', 'node-typescript'), { recursive: true });
  cpSync(TS_SCANNER, join(projectDir, 'adapters', 'ts-scanner.mjs'));
  cpSync(join(REPO_ROOT, 'tests/fixtures/orchestration/project', ORCHESTRATION_ENTRY), join(projectDir, ORCHESTRATION_ENTRY));
}

export function stageProjectTemplate(projectId, rootTempDir) {
  const dest = join(rootTempDir, `template-${projectId}`);
  rmSync(dest, { recursive: true, force: true });
  mkdirSync(dest, { recursive: true });

  let sourceLabel;
  let symbol;

  if (projectId === 'small') {
    sourceLabel = 'examples/planner-shared';
    symbol = 'planner.task';
    cpSync(join(REPO_ROOT, 'examples', 'planner-shared'), dest, { recursive: true });
    attachBenchmarkSupportFiles(dest, 'planner', {
      'src/planner.ts': [
        'export type TaskId = string;',
        'export class Task { constructor(public id: string, public title: string) {} }',
        'export function createTask(id: string, title: string) { return new Task(id, title); }',
        '',
      ].join('\n'),
    });
  } else if (projectId === 'medium') {
    sourceLabel = 'tests/fixtures/inspect/planner';
    symbol = 'planner.task';
    cpSync(join(REPO_ROOT, 'tests', 'fixtures', 'inspect', 'planner'), dest, { recursive: true });
    attachBenchmarkSupportFiles(dest, 'planner', {
      'src/planner.ts': [
        'export type TaskId = string;',
        'export enum TaskState { Backlog = "backlog", Focused = "focused", Done = "done" }',
        'export interface DueWindow { from: string; to: string; }',
        'export class Task { constructor(public id: string, public title: string) {} }',
        'export function focusTask(id: string) { return id; }',
        'export function archiveTask(id: string) { return id; }',
        '',
      ].join('\n'),
      'src/notify.ts': [
        'export class User { constructor(public id: string) {} }',
        '',
      ].join('\n'),
    });
  } else if (projectId === 'large') {
    sourceLabel = 'synthetic:20m-141f';
    symbol = 'mod_10.item';
    generateSyntheticLargeProject(dest, 20);
    attachBenchmarkSupportFiles(dest, 'mod_00', {});
  } else {
    throw new Error(`Unknown project id: ${projectId}`);
  }

  // Ensure no leftover runtime artifacts in template.
  rmSync(join(dest, '.lekalo'), { recursive: true, force: true });
  rmSync(join(dest, 'lekalo.lock.json'), { force: true });

  const resolved = aliasFreeDir(dest);
  const stats = countYamlTree(resolved);
  return {
    id: projectId,
    source: sourceLabel,
    symbol,
    templateDir: resolved,
    ...stats,
  };
}

function runLekalo(binary, cwd, args, timingFile = null) {
  const env = { ...process.env };
  delete env.LEKALO_PROJECT;
  delete env.LEKALO_TIMINGS;
  delete env.LEKALO_TIMINGS_FILE;
  if (timingFile) {
    env.LEKALO_TIMINGS_FILE = timingFile;
  }

  const startNs = process.hrtime.bigint();
  const result = spawnSync(binary, args, {
    cwd,
    env,
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  const wallMs = Number(process.hrtime.bigint() - startNs) / 1e6;

  if (result.error) {
    throw new Error(`Failed to spawn ${binary}: ${result.error.message}`);
  }
  let trace = null;
  if (timingFile) {
    if (!existsSync(timingFile)) {
      throw new Error(
        `Expected timing file ${timingFile} for \`lekalo ${args.join(' ')}\` (exit=${result.status}, stderr=${result.stderr})`,
      );
    }
    trace = JSON.parse(readFileSync(timingFile, 'utf8').trim());
  }
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    wallMs,
    trace,
  };
}

function commandArgs(command, symbol, mode) {
  const prefix = mode === 'no_cache' ? ['--json', '--no-cache'] : ['--json'];
  switch (command) {
    case 'load':
      return [...prefix, 'load'];
    case 'validate':
      return [...prefix, 'validate'];
    case 'inspect':
      return [...prefix, 'inspect', symbol];
    case 'impact':
      return [...prefix, 'impact', symbol];
    case 'context':
      return [...prefix, 'context', symbol, '--budget', '2000'];
    case 'scan':
      return [
        ...prefix,
        'scan',
        '--target',
        'node-typescript',
        '--profile',
        'default',
        'node',
        'adapters/ts-scanner.mjs',
      ];
    case 'verify':
      return [
        ...prefix,
        'verify',
        '--target',
        'node-typescript',
        ...ORCHESTRATION_ARGS,
      ];
    default:
      throw new Error(`Unsupported command: ${command}`);
  }
}

function prepareVerifyWorkspace(binary, dir) {
  if (!existsSync(ORCHESTRATION_BINARY)) {
    throw new Error(`Build the orchestration-adapter fixture first: ${ORCHESTRATION_BINARY}`);
  }
  const lockRes = runLekalo(binary, dir, ['lock', ...ORCHESTRATION_ARGS]);
  if (lockRes.status !== 0) {
    throw new Error(
      `verify staging lock failed (exit=${lockRes.status}): ${lockRes.stderr || lockRes.stdout}`,
    );
  }
  const genRes = runLekalo(binary, dir, [
    '--json',
    'generate',
    '--target',
    'node-typescript',
    ...ORCHESTRATION_ARGS,
  ]);
  if (genRes.status !== 0) {
    throw new Error(
      `verify staging generate failed (exit=${genRes.status}): ${genRes.stderr || genRes.stdout}`,
    );
  }
}

function aggregatePhases(traces) {
  const buckets = new Map();
  for (const trace of traces) {
    for (const phase of trace.phases ?? []) {
      let bucket = buckets.get(phase.phase);
      if (!bucket) {
        bucket = { selfMs: [], totalMs: [], pctSelf: [], pctTotal: [], calls: [] };
        buckets.set(phase.phase, bucket);
      }
      bucket.selfMs.push(phase.self_ms);
      bucket.totalMs.push(phase.total_ms);
      bucket.pctSelf.push(phase.pct_self);
      bucket.pctTotal.push(phase.pct_total);
      bucket.calls.push(phase.calls);
    }
  }
  const rows = [];
  for (const [phase, bucket] of buckets.entries()) {
    rows.push({
      phase,
      calls: Math.round(summarizeNumbers(bucket.calls).median),
      self_ms: summarizeNumbers(bucket.selfMs).median,
      total_ms: summarizeNumbers(bucket.totalMs).median,
      pct_self: round2(summarizeNumbers(bucket.pctSelf).median),
      pct_total: round2(summarizeNumbers(bucket.pctTotal).median),
    });
  }
  rows.sort((a, b) => b.self_ms - a.self_ms || a.phase.localeCompare(b.phase));
  return rows;
}

function measureCase({ binary, project, command, mode, iterations, workRoot }) {
  const args = commandArgs(command, project.symbol, mode);
  const wallSamples = [];
  const cliTotalSamples = [];
  const unaccountedSamples = [];
  const traces = [];

  if (mode === 'cold') {
    for (let i = 0; i < iterations; i += 1) {
      const runDir = join(workRoot, `cold-${project.id}-${command}-${i}`);
      rmSync(runDir, { recursive: true, force: true });
      cpSync(project.templateDir, runDir, { recursive: true });
      const resolvedRun = aliasFreeDir(runDir);
      if (command === 'verify') {
        prepareVerifyWorkspace(binary, resolvedRun);
      }
      const tracePath = join(workRoot, `trace-cold-${project.id}-${command}-${i}.json`);
      const outcome = runLekalo(binary, resolvedRun, args, tracePath);
      if (outcome.status !== 0) {
        throw new Error(
          `Command failed: [${project.id} ${command} ${mode}] exit=${outcome.status}\nstdout=${outcome.stdout}\nstderr=${outcome.stderr}`,
        );
      }
      wallSamples.push(outcome.wallMs);
      cliTotalSamples.push(outcome.trace.total_ms);
      unaccountedSamples.push(outcome.trace.unaccounted_ms);
      traces.push(outcome.trace);
      rmSync(runDir, { recursive: true, force: true });
      rmSync(tracePath, { force: true });
    }
  } else {
    const runDir = join(workRoot, `${mode}-${project.id}-${command}`);
    rmSync(runDir, { recursive: true, force: true });
    cpSync(project.templateDir, runDir, { recursive: true });
    const resolvedRun = aliasFreeDir(runDir);
    if (command === 'verify') {
      prepareVerifyWorkspace(binary, resolvedRun);
    }
    // Single warmup run to populate cache/OS page cache before steady-state loop.
    const warmup = runLekalo(binary, resolvedRun, args);
    if (warmup.status !== 0) {
      throw new Error(
        `Warmup failed: [${project.id} ${command} ${mode}] exit=${warmup.status}\nstdout=${warmup.stdout}\nstderr=${warmup.stderr}`,
      );
    }
    for (let i = 0; i < iterations; i += 1) {
      const tracePath = join(workRoot, `trace-${mode}-${project.id}-${command}-${i}.json`);
      const outcome = runLekalo(binary, resolvedRun, args, tracePath);
      if (outcome.status !== 0) {
        throw new Error(
          `Command failed: [${project.id} ${command} ${mode}] exit=${outcome.status}\nstdout=${outcome.stdout}\nstderr=${outcome.stderr}`,
        );
      }
      wallSamples.push(outcome.wallMs);
      cliTotalSamples.push(outcome.trace.total_ms);
      unaccountedSamples.push(outcome.trace.unaccounted_ms);
      traces.push(outcome.trace);
      rmSync(tracePath, { force: true });
    }
    rmSync(runDir, { recursive: true, force: true });
  }

  const wall = summarizeNumbers(wallSamples);
  const cliTotal = summarizeNumbers(cliTotalSamples);
  const unaccounted = summarizeNumbers(unaccountedSamples);
  const phases = aggregatePhases(traces);

  return {
    project: project.id,
    command,
    mode,
    iterations,
    wall_ms: wall,
    cli_total_ms: cliTotal,
    startup_overhead_ms: round3(Math.max(0, wall.median - cliTotal.median)),
    unaccounted_ms: unaccounted.median,
    phases,
    top_phases: phases.slice(0, 3),
  };
}

function verifyStdoutInvariance(binary, project, workRoot) {
  const dirA = join(workRoot, `inv-a-${project.id}`);
  const dirB = join(workRoot, `inv-b-${project.id}`);
  rmSync(dirA, { recursive: true, force: true });
  rmSync(dirB, { recursive: true, force: true });
  cpSync(project.templateDir, dirA, { recursive: true });
  cpSync(project.templateDir, dirB, { recursive: true });
  const tracePath = join(workRoot, `inv-trace-${project.id}.json`);

  const plain = runLekalo(binary, aliasFreeDir(dirA), ['--json', 'load']);
  const traced = runLekalo(binary, aliasFreeDir(dirB), ['--json', 'load'], tracePath);

  const ok =
    plain.status === 0 &&
    traced.status === plain.status &&
    traced.stdout === plain.stdout &&
    traced.stderr === plain.stderr &&
    traced.trace?.schema === 'lekalo.timings/v1';

  rmSync(dirA, { recursive: true, force: true });
  rmSync(dirB, { recursive: true, force: true });
  rmSync(tracePath, { force: true });

  if (!ok) {
    throw new Error(
      `Timing invariance check failed on ${project.id}: plainStatus=${plain.status}, tracedStatus=${traced.status}, stdoutEqual=${traced.stdout === plain.stdout}`,
    );
  }
  return true;
}

export function computeGlobalTopPhases(results, topN = 5) {
  const phaseSelfTotals = new Map();
  let grandTotalMs = 0;
  for (const row of results) {
    grandTotalMs += row.cli_total_ms.median;
    for (const phase of row.phases) {
      phaseSelfTotals.set(
        phase.phase,
        (phaseSelfTotals.get(phase.phase) ?? 0) + phase.self_ms,
      );
    }
  }
  const ranked = [...phaseSelfTotals.entries()]
    .map(([phase, selfMs]) => ({
      phase,
      sum_self_ms: round3(selfMs),
      share_pct: grandTotalMs > 0 ? round2((selfMs / grandTotalMs) * 100) : 0,
    }))
    .sort((a, b) => b.sum_self_ms - a.sum_self_ms || a.phase.localeCompare(b.phase));
  return {
    grand_cli_total_ms: round3(grandTotalMs),
    phases: ranked.slice(0, topN),
  };
}

export function renderSingleOsMarkdown(report) {
  const lines = [
    `# Lekalo CLI Performance Baseline (${report.environment.os_label})`,
    '',
    `- **Schema**: \`${report.schema}\``,
    `- **Commit**: \`${report.git_sha}\``,
    `- **Platform**: \`${report.environment.platform}/${report.environment.arch}\` (${report.environment.cpu_count} CPUs)`,
    `- **Invariance check (stdout/exit)**: ${report.invariance_verified ? 'PASS' : 'FAIL'}`,
    '',
    '## Projects',
    '',
    '| Project | Source | YAML files | YAML KiB | Target symbol |',
    '|---|---|---:|---:|---|',
    ...report.projects.map(
      (p) =>
        `| \`${p.id}\` | \`${p.source}\` | ${p.yamlFiles} | ${round2(p.yamlBytes / 1024)} | \`${p.symbol}\` |`,
    ),
    '',
    '## Command Latency (median ms)',
    '',
    '| Project | Command | Mode | Wall ms | CLI ms | Spawn overhead ms | Top phase (% self) |',
    '|---|---|---|---:|---:|---:|---|',
    ...report.results.map((row) => {
      const top = row.top_phases[0]
        ? `\`${row.top_phases[0].phase}\` (${row.top_phases[0].pct_self}%)`
        : '-';
      return `| \`${row.project}\` | \`${row.command}\` | \`${row.mode}\` | ${row.wall_ms.median.toFixed(2)} | ${row.cli_total_ms.median.toFixed(2)} | ${row.startup_overhead_ms.toFixed(2)} | ${top} |`;
    }),
    '',
    '## Top Phases Across All Measured Runs (exclusive self time)',
    '',
    '| Rank | Phase | Sum median self ms | Share of CLI total |',
    '|---:|---|---:|---:|',
    ...report.global_top_phases.phases.map(
      (item, idx) =>
        `| ${idx + 1} | \`${item.phase}\` | ${item.sum_self_ms.toFixed(2)} | ${item.share_pct.toFixed(2)}% |`,
    ),
    '',
  ];
  return lines.join('\n');
}

function parseCliArgs(argv) {
  const opts = {
    bin: process.env.LEKALO_BIN ?? null,
    outJson: null,
    outMd: null,
    coldIterations: 3,
    warmIterations: 5,
    projects: ALL_PROJECTS,
    commands: ALL_COMMANDS,
    label: process.env.PERF_OS_LABEL ?? process.env.RUNNER_OS ?? platform(),
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${arg}`);
      i += 1;
      return argv[i];
    };
    if (arg === '--bin') opts.bin = resolve(next());
    else if (arg === '--out-json') opts.outJson = resolve(next());
    else if (arg === '--out-md') opts.outMd = resolve(next());
    else if (arg === '--cold-iterations') opts.coldIterations = Number.parseInt(next(), 10);
    else if (arg === '--warm-iterations') opts.warmIterations = Number.parseInt(next(), 10);
    else if (arg === '--projects') opts.projects = next().split(',').filter(Boolean);
    else if (arg === '--commands') opts.commands = next().split(',').filter(Boolean);
    else if (arg === '--label') opts.label = next();
    else throw new Error(`Unknown argument: ${arg}`);
  }

  if (!opts.bin) {
    const exe = platform() === 'win32' ? 'lekalo.exe' : 'lekalo';
    const releasePath = join(REPO_ROOT, 'target', 'release', exe);
    const debugPath = join(REPO_ROOT, 'target', 'debug', exe);
    opts.bin = existsSync(releasePath) ? releasePath : debugPath;
  }
  return opts;
}

function resolveGitSha() {
  if (process.env.GITHUB_SHA) return process.env.GITHUB_SHA;
  const res = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: REPO_ROOT, encoding: 'utf8' });
  return res.status === 0 ? res.stdout.trim() : 'unknown';
}

function main() {
  const opts = parseCliArgs(process.argv.slice(2));
  if (!existsSync(opts.bin)) {
    throw new Error(`lekalo binary not found at ${opts.bin} (set --bin or LEKALO_BIN)`);
  }

  const workRoot = aliasFreeDir(mkdtempSync(join(tmpdir(), 'lekalo-bench-203-')));
  try {
    const projects = opts.projects.map((id) => stageProjectTemplate(id, workRoot));
    for (const project of projects) {
      verifyStdoutInvariance(opts.bin, project, workRoot);
    }

    const results = [];
    for (const project of projects) {
      for (const command of opts.commands) {
        const modes = CACHED_COMMANDS.has(command)
          ? ['cold', 'warm', 'no_cache']
          : ['cold', 'warm'];
        for (const mode of modes) {
          const iterations = mode === 'cold' ? opts.coldIterations : opts.warmIterations;
          const row = measureCase({
            binary: opts.bin,
            project,
            command,
            mode,
            iterations,
            workRoot,
          });
          results.push(row);
        }
      }
    }

    const report = {
      schema: 'lekalo.perf-baseline/v1',
      generated_at: new Date().toISOString(),
      git_sha: resolveGitSha(),
      environment: {
        os_label: opts.label,
        platform: platform(),
        arch: arch(),
        cpu_count: cpus().length,
        node_version: process.version,
      },
      invariance_verified: true,
      projects: projects.map(({ templateDir: _ignored, ...meta }) => meta),
      results,
      global_top_phases: computeGlobalTopPhases(results, 10),
    };

    const markdown = renderSingleOsMarkdown(report);
    if (opts.outJson) {
      writeFileEnsure(opts.outJson, JSON.stringify(report, null, 2) + '\n');
    }
    if (opts.outMd) {
      writeFileEnsure(opts.outMd, markdown);
    }
    if (!opts.outJson && !opts.outMd) {
      process.stdout.write(markdown);
    }
  } finally {
    rmSync(workRoot, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
