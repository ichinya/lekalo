#!/usr/bin/env node
// Issue #208: Synthetic 1,000- and 10,000-file parallel scaling benchmark
// across LEKALO_JOBS = 1, 2, 4, 8.
//
// Measures wall time, per-phase CLI timings (via LEKALO_TIMINGS_FILE),
// speedup vs 1 thread, peak RSS (when /usr/bin/time is available), and
// verifies byte-identical stdout, stderr, and exit codes across all thread
// counts.

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { arch, cpus, platform, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const HAS_GNU_TIME = platform() === 'linux' && existsSync('/usr/bin/time');

function round2(v) {
  return Math.round(v * 100) / 100;
}

function median(values) {
  const s = [...values].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 === 1 ? s[m] : (s[m - 1] + s[m]) / 2;
}

function aliasFree(dir) {
  return realpathSync.native ? realpathSync.native(dir) : realpathSync(dir);
}

function writeEnsure(path, content) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content, 'utf8');
}

function sha256(text) {
  return 'sha256:' + createHash('sha256').update(text).digest('hex');
}

function pad4(n) {
  return String(n).padStart(4, '0');
}

/**
 * Generate a valid Model 0.2.16 multi-module project with `moduleCount * 7 + 1`
 * real block-YAML files (respecting MAX_WALK_ENTRIES = 10_000).
 */
export function generateModelProject(destDir, moduleCount) {
  mkdirSync(join(destDir, 'lekalo', 'modules'), { recursive: true });
  writeEnsure(
    join(destDir, 'lekalo', 'project.yaml'),
    [
      'schema_version: "0.2.16"',
      'definitions:',
      '  - id: scale_par',
      '    kind: project',
      '    version: 1',
      `    description: "Synthetic ${moduleCount}-module benchmark project"`,
      '',
    ].join('\n'),
  );

  for (let i = 0; i < moduleCount; i += 1) {
    const mod = `m_${pad4(i)}`;
    const prev = i > 0 ? `m_${pad4(i - 1)}` : null;
    const modDir = join(destDir, 'lekalo', 'modules', mod);
    mkdirSync(modDir, { recursive: true });

    const imports = prev ? `    imports:\n      - "${prev}"\n` : '';
    writeEnsure(
      join(modDir, 'module.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}\n    kind: module\n    version: 1\n    description: "Module ${mod}"\n${imports}`,
    );

    const parentField = prev
      ? `      - name: prev_id\n        type: "${prev}.id?"\n`
      : '';
    writeEnsure(
      join(modDir, 'entities.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}.id\n    kind: scalar\n    version: 1\n    description: "ID"\n    base: uuid\n    visibility: project\n  - id: ${mod}.name\n    kind: scalar\n    version: 1\n    description: "Name"\n    base: string\n    visibility: project\n  - id: ${mod}.item\n    kind: entity\n    version: 1\n    description: "Item"\n    visibility: project\n    fields:\n      - name: id\n        type: "${mod}.id"\n        required: true\n      - name: name\n        type: "${mod}.name"\n        required: true\n${parentField}    identity:\n      - id\n`,
    );

    writeEnsure(
      join(modDir, 'commands.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}.eff\n    kind: effect\n    version: 1\n    description: "Eff"\n    operation: create\n    entity: "${mod}.item"\n    emits:\n      - "${mod}.evt"\n  - id: ${mod}.cmd\n    kind: command\n    version: 1\n    description: "Cmd"\n    input:\n      - name: id\n        type: "${mod}.id"\n        required: true\n    effects:\n      - "${mod}.eff"\n`,
    );

    writeEnsure(
      join(modDir, 'queries.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}.qry\n    kind: query\n    version: 1\n    description: "Qry"\n    reads:\n      - "${mod}.item"\n    returns:\n      ref: "${mod}.item"\n`,
    );

    writeEnsure(
      join(modDir, 'events.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}.evt\n    kind: event\n    version: 1\n    description: "Evt"\n    payload:\n      - name: id\n        type: "${mod}.id"\n        required: true\n`,
    );

    writeEnsure(
      join(modDir, 'policies.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}.pol\n    kind: policy\n    version: 1\n    description: "Pol"\n    applies_to:\n      - "${mod}.cmd"\n    decision: deny\n`,
    );

    writeEnsure(
      join(modDir, 'scenarios.yaml'),
      `schema_version: "0.2.16"\ndefinitions:\n  - id: ${mod}.scn\n    kind: scenario\n    version: 1\n    description: "Scn"\n    summary: "Covers cmd"\n    covers:\n      - "${mod}.cmd"\n      - "${mod}.evt"\n`,
    );
  }
  return moduleCount * 7 + 1;
}

/**
 * Generate a project with `fileCount` source files (~2 KiB each) and a compact
 * observed scan referencing every source file for `observe check` and
 * `bindings audit` freshness benchmarks (up to MAX_SYMBOLS = 10_000).
 */
export function generateObservedSourceProject(destDir, fileCount) {
  mkdirSync(join(destDir, 'lekalo', 'modules', 'core'), { recursive: true });
  writeEnsure(
    join(destDir, 'lekalo', 'project.yaml'),
    'schema_version: "0.2.16"\ndefinitions:\n  - id: obs_scale\n    kind: project\n    version: 1\n    description: "Observed source fingerprinting benchmark"\n',
  );
  writeEnsure(
    join(destDir, 'lekalo', 'modules', 'core', 'module.yaml'),
    'schema_version: "0.2.16"\ndefinitions:\n  - id: core\n    kind: module\n    version: 1\n    description: "Core module"\n',
  );
  writeEnsure(
    join(destDir, 'lekalo', 'modules', 'core', 'entities.yaml'),
    'schema_version: "0.2.16"\ndefinitions:\n  - id: core.id\n    kind: scalar\n    version: 1\n    description: "ID"\n    base: string\n',
  );

  const filler = '// ' + 'x'.repeat(72) + '\n';
  const paddingBlock = filler.repeat(24); // ~1.9 KiB per source file
  const symbols = [];
  for (let i = 0; i < fileCount; i += 1) {
    const bucket = String(Math.floor(i / 250)).padStart(2, '0');
    const rel = `src/b${bucket}/f${pad4(i)}.ts`;
    const body = `export const v_${i} = ${i};\n${paddingBlock}`;
    writeEnsure(join(destDir, rel), body);
    symbols.push({
      id: `core.s_${i}`,
      kind: 'scalar',
      stableKey: `k${i}`,
      location: { path: rel, line: 1 },
      fingerprint: sha256(body),
      mappingConfidence: 'high',
      evidence: {},
    });
  }

  const scan = {
    schemaVersion: 'lekalo/observed-scan/v0.2.16',
    adapter: { id: 'bench-scanner', version: '0.2.16', digest: null },
    project: 'obs_scale',
    revision: 'sha256:0e260666954d4e626a2971a25ace7d87782aa13ec167995a2b0ce450254c6e61',
    symbols,
    endpoints: [],
    schemas: [],
  };
  writeEnsure(join(destDir, 'scan.json'), JSON.stringify(scan));
  return fileCount;
}

function runOnce(binary, cwd, args, jobs, tracePath, rssPath) {
  const env = { ...process.env };
  delete env.LEKALO_PROJECT;
  delete env.LEKALO_TIMINGS;
  delete env.LEKALO_THREADS;
  env.LEKALO_JOBS = String(jobs);
  if (tracePath) env.LEKALO_TIMINGS_FILE = tracePath;
  else delete env.LEKALO_TIMINGS_FILE;

  const startNs = process.hrtime.bigint();
  let result;
  if (HAS_GNU_TIME && rssPath) {
    result = spawnSync('/usr/bin/time', ['-f', '%M', '-o', rssPath, binary, ...args], {
      cwd,
      env,
      encoding: 'utf8',
      maxBuffer: 128 * 1024 * 1024,
    });
  } else {
    result = spawnSync(binary, args, {
      cwd,
      env,
      encoding: 'utf8',
      maxBuffer: 128 * 1024 * 1024,
    });
  }
  const wallMs = Number(process.hrtime.bigint() - startNs) / 1e6;
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(
      `Command failed (jobs=${jobs}): lekalo ${args.join(' ')} exit=${result.status}\nstderr=${result.stderr.slice(0, 600)}`,
    );
  }
  const trace = tracePath ? JSON.parse(readFileSync(tracePath, 'utf8').trim()) : null;
  let rssKb = null;
  if (HAS_GNU_TIME && rssPath && existsSync(rssPath)) {
    const parsed = Number.parseInt(readFileSync(rssPath, 'utf8').trim(), 10);
    if (Number.isFinite(parsed)) rssKb = parsed;
  }
  return {
    status: result.status,
    stdoutHash: sha256(result.stdout),
    stderrHash: sha256(result.stderr),
    wallMs,
    trace,
    rssKb,
  };
}

function phaseMs(trace, name) {
  const found = (trace?.phases ?? []).find((p) => p.phase === name);
  return found ? found.self_ms : 0;
}

function benchmarkCase({
  binary,
  projectDir,
  label,
  args,
  threadsList,
  iterations,
  clearCacheBeforeRun,
  trackedPhases,
  workRoot,
}) {
  const rows = [];
  let baselineStdoutHash = null;
  let baselineStderrHash = null;
  let baseWall = null;
  let baseCli = null;

  for (const jobs of threadsList) {
    const walls = [];
    const clis = [];
    const rssList = [];
    const phaseBuckets = Object.fromEntries(trackedPhases.map((p) => [p, []]));

    for (let it = 0; it < iterations; it += 1) {
      if (clearCacheBeforeRun) {
        rmSync(join(projectDir, '.lekalo', 'cache'), { recursive: true, force: true });
      }
      const tracePath = join(workRoot, `trace-${label}-j${jobs}-${it}.json`);
      const rssPath = join(workRoot, `rss-${label}-j${jobs}-${it}.txt`);
      const out = runOnce(binary, projectDir, args, jobs, tracePath, rssPath);
      rmSync(tracePath, { force: true });
      rmSync(rssPath, { force: true });

      if (baselineStdoutHash === null) {
        baselineStdoutHash = out.stdoutHash;
        baselineStderrHash = out.stderrHash;
      } else if (out.stdoutHash !== baselineStdoutHash || out.stderrHash !== baselineStderrHash) {
        throw new Error(`Determinism violation on ${label} at LEKALO_JOBS=${jobs}`);
      }

      walls.push(out.wallMs);
      clis.push(out.trace.total_ms);
      if (out.rssKb !== null) rssList.push(out.rssKb);
      for (const p of trackedPhases) {
        phaseBuckets[p].push(phaseMs(out.trace, p));
      }
    }

    const wallMed = round2(median(walls));
    const cliMed = round2(median(clis));
    if (baseWall === null) {
      baseWall = wallMed;
      baseCli = cliMed;
    }
    const phases = Object.fromEntries(
      trackedPhases.map((p) => [p, round2(median(phaseBuckets[p]))]),
    );
    rows.push({
      jobs,
      wall_ms: wallMed,
      cli_ms: cliMed,
      speedup_wall: baseWall > 0 ? round2(baseWall / wallMed) : 1,
      speedup_cli: baseCli > 0 ? round2(baseCli / cliMed) : 1,
      peak_rss_mb: rssList.length ? round2(median(rssList) / 1024) : null,
      phases,
    });
  }

  return { label, deterministic: true, trackedPhases, rows };
}

function renderMarkdown(summary) {
  const lines = [
    '# Issue #208 Parallel Scaling Benchmark (1,000 & 10,000 files × 1/2/4/8 threads)',
    '',
    `- **Host**: \`${summary.host.platform}/${summary.host.arch}\`, ${summary.host.cpus} logical CPUs`,
    '- **Determinism (`stdout`/`stderr` byte-identical across 1/2/4/8 threads)**: PASS',
    '',
  ];

  for (const bench of summary.benchmarks) {
    lines.push(`## ${bench.label}`, '');
    const phaseCols = bench.trackedPhases.map((p) => `\`${p}\` (ms)`);
    lines.push(
      `| Threads | Wall ms | CLI ms | Speedup (CLI) | Peak RSS MiB | ${phaseCols.join(' | ')} |`,
    );
    lines.push(
      `|---:|---:|---:|---:|---:|${phaseCols.map(() => '---:').join('|')}|`,
    );
    for (const r of bench.rows) {
      const pVals = bench.trackedPhases.map((p) => r.phases[p].toFixed(2));
      const rss = r.peak_rss_mb !== null ? r.peak_rss_mb.toFixed(1) : 'n/a';
      lines.push(
        `| ${r.jobs} | ${r.wall_ms.toFixed(2)} | ${r.cli_ms.toFixed(2)} | **${r.speedup_cli.toFixed(2)}×** | ${rss} | ${pVals.join(' | ')} |`,
      );
    }
    lines.push('');
  }
  return lines.join('\n');
}

function main() {
  const argv = process.argv.slice(2);
  let bin = process.env.LEKALO_BIN ?? null;
  let outJson = null;
  let outMd = null;
  let iterations = 3;
  let threads = [1, 2, 4, 8];
  let sizes = ['1k', '10k'];

  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === '--bin') bin = resolve(argv[++i]);
    else if (a === '--out-json') outJson = resolve(argv[++i]);
    else if (a === '--out-md') outMd = resolve(argv[++i]);
    else if (a === '--iterations') iterations = Number.parseInt(argv[++i], 10);
    else if (a === '--threads') threads = argv[++i].split(',').map((v) => Number.parseInt(v, 10));
    else if (a === '--sizes') sizes = argv[++i].split(',').filter(Boolean);
    else throw new Error(`Unknown argument: ${a}`);
  }
  if (!bin) {
    const exe = platform() === 'win32' ? 'lekalo.exe' : 'lekalo';
    bin = join(REPO_ROOT, 'target', 'release', exe);
  }
  if (!existsSync(bin)) {
    throw new Error(`Binary not found: ${bin}`);
  }

  const workRoot = aliasFree(mkdtempSync(join(tmpdir(), 'lekalo-par-208-')));
  const benchmarks = [];
  try {
    if (sizes.includes('1k')) {
      const m1k = join(workRoot, 'model-1k');
      const m1kFiles = generateModelProject(m1k, 143); // 1,002 YAML files
      benchmarks.push(
        benchmarkCase({
          binary: bin,
          projectDir: aliasFree(m1k),
          label: `model-1k (${m1kFiles} YAML) — load --no-cache`,
          args: ['--json', '--no-cache', 'load'],
          threadsList: threads,
          iterations,
          clearCacheBeforeRun: false,
          trackedPhases: ['fs.structure_validate', 'fs.read_files', 'parse.yaml', 'loader.normalize'],
          workRoot,
        }),
      );
      benchmarks.push(
        benchmarkCase({
          binary: bin,
          projectDir: aliasFree(m1k),
          label: `model-1k (${m1kFiles} YAML) — load (cold cache)`,
          args: ['--json', 'load'],
          threadsList: threads,
          iterations,
          clearCacheBeforeRun: true,
          trackedPhases: ['fs.read_files', 'cache.hash', 'parse.yaml', 'cache.snapshot_encode', 'cache.sqlite_write'],
          workRoot,
        }),
      );
      // Populate warm cache once before warm measurement.
      runOnce(bin, aliasFree(m1k), ['--json', 'load'], 1, null, null);
      benchmarks.push(
        benchmarkCase({
          binary: bin,
          projectDir: aliasFree(m1k),
          label: `model-1k (${m1kFiles} YAML) — load (warm cache)`,
          args: ['--json', 'load'],
          threadsList: threads,
          iterations,
          clearCacheBeforeRun: false,
          trackedPhases: ['fs.read_files', 'cache.hash', 'cache.sqlite_read', 'cache.snapshot_decode', 'loader.normalize'],
          workRoot,
        }),
      );
      rmSync(m1k, { recursive: true, force: true });

      const s1k = join(workRoot, 'sources-1k');
      const s1kFiles = generateObservedSourceProject(s1k, 1000);
      runOnce(bin, aliasFree(s1k), ['--json', 'observe', 'update', '--scan', 'scan.json'], 4, null, null);
      benchmarks.push(
        benchmarkCase({
          binary: bin,
          projectDir: aliasFree(s1k),
          label: `sources-1k (${s1kFiles} TS files) — observe check`,
          args: ['--json', 'observe', 'check'],
          threadsList: threads,
          iterations,
          clearCacheBeforeRun: false,
          trackedPhases: ['observed.fingerprint'],
          workRoot,
        }),
      );
      rmSync(s1k, { recursive: true, force: true });
    }

    if (sizes.includes('10k')) {
      // 1,140 modules * 7 YAML + project.yaml = 7,981 YAML files (9,123 tree entries < MAX_WALK_ENTRIES=10,000)
      const m8k = join(workRoot, 'model-8k');
      const m8kFiles = generateModelProject(m8k, 1140);
      benchmarks.push(
        benchmarkCase({
          binary: bin,
          projectDir: aliasFree(m8k),
          label: `model-8k (${m8kFiles} YAML, max under 10k walk cap) — load --no-cache`,
          args: ['--json', '--no-cache', 'load'],
          threadsList: threads,
          iterations: Math.min(iterations, 3),
          clearCacheBeforeRun: false,
          trackedPhases: ['fs.structure_validate', 'fs.read_files', 'parse.yaml', 'loader.normalize'],
          workRoot,
        }),
      );
      rmSync(m8k, { recursive: true, force: true });

      const s10k = join(workRoot, 'sources-10k');
      const s10kFiles = generateObservedSourceProject(s10k, 10000);
      runOnce(bin, aliasFree(s10k), ['--json', 'observe', 'update', '--scan', 'scan.json'], 4, null, null);
      benchmarks.push(
        benchmarkCase({
          binary: bin,
          projectDir: aliasFree(s10k),
          label: `sources-10k (${s10kFiles} TS files) — observe check`,
          args: ['--json', 'observe', 'check'],
          threadsList: threads,
          iterations: Math.min(iterations, 3),
          clearCacheBeforeRun: false,
          trackedPhases: ['observed.fingerprint'],
          workRoot,
        }),
      );
      rmSync(s10k, { recursive: true, force: true });
    }

    const summary = {
      schema: 'lekalo.parallel-bench/v1',
      generated_at: new Date().toISOString(),
      host: { platform: platform(), arch: arch(), cpus: cpus().length },
      benchmarks,
    };
    const md = renderMarkdown(summary);
    if (outJson) writeEnsure(outJson, JSON.stringify(summary, null, 2) + '\n');
    if (outMd) writeEnsure(outMd, md);
    if (!outJson && !outMd) process.stdout.write(md);
  } finally {
    rmSync(workRoot, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
