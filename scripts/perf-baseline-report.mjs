#!/usr/bin/env node
// Issue #203: Cross-OS CLI performance report & previous-main comparison.
//
// Combines per-OS JSON reports emitted by `scripts/bench-cli-timings.mjs`
// into a single `command x project x OS` matrix, optionally comparing each
// cell against a prior `main` baseline report, and ranks the top expensive
// execution phases globally and per command.

import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

function round3(value) {
  return Math.round(value * 1000) / 1000;
}

function round2(value) {
  return Math.round(value * 100) / 100;
}

function collectJsonFiles(dir) {
  const found = [];
  if (!existsSync(dir)) return found;
  const walk = (current) => {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith('.json')) found.push(full);
    }
  };
  walk(dir);
  found.sort();
  return found;
}

function loadPerOsReports(paths) {
  const byOs = new Map();
  for (const filePath of paths) {
    const parsed = JSON.parse(readFileSync(filePath, 'utf8'));
    if (parsed.schema === 'lekalo.perf-baseline/v1') {
      const label = parsed.environment?.os_label || parsed.environment?.platform || 'unknown';
      byOs.set(label, parsed);
    } else if (parsed.schema === 'lekalo.perf-report/v1' && parsed.os_reports) {
      for (const [label, report] of Object.entries(parsed.os_reports)) {
        byOs.set(label, report);
      }
    }
  }
  return byOs;
}

function indexResults(report) {
  const map = new Map();
  for (const row of report.results ?? []) {
    map.set(`${row.project}|${row.command}|${row.mode}`, row);
  }
  return map;
}

function formatDelta(currentMs, baselineMs) {
  if (typeof baselineMs !== 'number' || baselineMs <= 0) {
    return { delta_ms: null, delta_pct: null, display: 'n/a' };
  }
  const deltaMs = round3(currentMs - baselineMs);
  const deltaPct = round2(((currentMs - baselineMs) / baselineMs) * 100);
  const sign = deltaMs > 0 ? '+' : '';
  return {
    delta_ms: deltaMs,
    delta_pct: deltaPct,
    display: `${sign}${deltaPct.toFixed(1)}% (${sign}${deltaMs.toFixed(1)} ms)`,
  };
}

function rankPhases(osReports, filterFn) {
  const totals = new Map();
  let grandCliMs = 0;
  for (const report of osReports.values()) {
    for (const row of report.results ?? []) {
      if (!filterFn(row)) continue;
      grandCliMs += row.cli_total_ms.median;
      for (const phase of row.phases ?? []) {
        totals.set(phase.phase, (totals.get(phase.phase) ?? 0) + phase.self_ms);
      }
    }
  }
  return [...totals.entries()]
    .map(([phase, selfMs]) => ({
      phase,
      sum_self_ms: round3(selfMs),
      share_pct: grandCliMs > 0 ? round2((selfMs / grandCliMs) * 100) : 0,
    }))
    .sort((a, b) => b.sum_self_ms - a.sum_self_ms || a.phase.localeCompare(b.phase));
}

export function buildCombinedReport(currentByOs, baselineByOs = new Map()) {
  const osOrder = [...currentByOs.keys()].sort((a, b) => {
    const rank = (name) => {
      const lower = name.toLowerCase();
      if (lower.includes('ubuntu') || lower.includes('linux')) return 0;
      if (lower.includes('macos') || lower.includes('darwin')) return 1;
      if (lower.includes('windows') || lower.includes('win')) return 2;
      return 3;
    };
    return rank(a) - rank(b) || a.localeCompare(b);
  });

  const indexedCurrent = new Map();
  const indexedBaseline = new Map();
  for (const os of osOrder) {
    indexedCurrent.set(os, indexResults(currentByOs.get(os)));
    if (baselineByOs.has(os)) {
      indexedBaseline.set(os, indexResults(baselineByOs.get(os)));
    }
  }

  const keyOrder = [];
  const seenKeys = new Set();
  for (const os of osOrder) {
    for (const row of currentByOs.get(os).results ?? []) {
      const key = `${row.project}|${row.command}|${row.mode}`;
      if (!seenKeys.has(key)) {
        seenKeys.add(key);
        keyOrder.push({ key, project: row.project, command: row.command, mode: row.mode });
      }
    }
  }

  const matrix = keyOrder.map(({ key, project, command, mode }) => {
    const cells = {};
    for (const os of osOrder) {
      const row = indexedCurrent.get(os)?.get(key);
      if (!row) continue;
      const baseRow = indexedBaseline.get(os)?.get(key);
      cells[os] = {
        wall_ms: row.wall_ms.median,
        cli_total_ms: row.cli_total_ms.median,
        startup_overhead_ms: row.startup_overhead_ms,
        wall_vs_main: formatDelta(row.wall_ms.median, baseRow?.wall_ms?.median),
        cli_vs_main: formatDelta(row.cli_total_ms.median, baseRow?.cli_total_ms?.median),
        top_phases: row.top_phases,
      };
    }
    return { project, command, mode, cells };
  });

  const commands = [...new Set(keyOrder.map((k) => k.command))];
  const perCommandTopPhases = {};
  for (const cmd of commands) {
    perCommandTopPhases[cmd] = rankPhases(
      currentByOs,
      (row) => row.command === cmd,
    ).slice(0, 3);
  }

  const coreSet = new Set(['load', 'validate', 'inspect', 'impact', 'context']);
  const firstReport = osOrder.length ? currentByOs.get(osOrder[0]) : null;
  const baselineSha =
    baselineByOs.size > 0
      ? [...baselineByOs.values()][0].git_sha ?? 'unknown'
      : null;

  return {
    schema: 'lekalo.perf-report/v1',
    generated_at: new Date().toISOString(),
    git_sha: firstReport?.git_sha ?? 'unknown',
    baseline_git_sha: baselineSha,
    os_labels: osOrder,
    projects: firstReport?.projects ?? [],
    matrix,
    top_phases_all_commands: rankPhases(currentByOs, () => true).slice(0, 10),
    top_phases_core_commands: rankPhases(currentByOs, (row) => coreSet.has(row.command)).slice(
      0,
      10,
    ),
    per_command_top_phases: perCommandTopPhases,
    os_reports: Object.fromEntries(osOrder.map((os) => [os, currentByOs.get(os)])),
  };
}

export function renderCombinedMarkdown(report) {
  const hasBaseline = Boolean(report.baseline_git_sha);
  const lines = [
    '# Lekalo CLI Performance Report (Issue #203)',
    '',
    `- **Commit**: \`${report.git_sha}\``,
    `- **Baseline (\`main\`)**: ${hasBaseline ? `\`${report.baseline_git_sha}\`` : '_none yet (first baseline run)_'}`,
    `- **OS runners**: ${report.os_labels.map((os) => `\`${os}\``).join(', ')}`,
    '',
    '## Command × Project × OS Matrix (median wall / CLI ms)',
    '',
  ];

  const osHeaders = report.os_labels.flatMap((os) =>
    hasBaseline ? [`${os} wall / cli (ms)`, `${os} vs main`] : [`${os} wall / cli (ms)`],
  );
  lines.push(`| Project | Command | Mode | ${osHeaders.join(' | ')} |`);
  lines.push(
    `|---|---|---|${osHeaders.map(() => '---:').join('|')}|`,
  );

  for (const row of report.matrix) {
    const cols = report.os_labels.flatMap((os) => {
      const cell = row.cells[os];
      if (!cell) return hasBaseline ? ['-', '-'] : ['-'];
      const val = `${cell.wall_ms.toFixed(1)} / ${cell.cli_total_ms.toFixed(1)}`;
      return hasBaseline ? [val, cell.wall_vs_main.display] : [val];
    });
    lines.push(`| \`${row.project}\` | \`${row.command}\` | \`${row.mode}\` | ${cols.join(' | ')} |`);
  }

  lines.push(
    '',
    '## Top-3 Most Expensive Phases — All Commands (exclusive self time)',
    '',
    '| Rank | Phase | Sum median self ms (all OS) | Share of CLI total |',
    '|---:|---|---:|---:|',
    ...report.top_phases_all_commands.slice(0, 5).map(
      (p, idx) =>
        `| ${idx + 1} | \`${p.phase}\` | ${p.sum_self_ms.toFixed(2)} | ${p.share_pct.toFixed(2)}% |`,
    ),
    '',
    '## Top-3 Most Expensive Phases — Core Commands (`load`, `validate`, `inspect`, `impact`, `context`)',
    '',
    '| Rank | Phase | Sum median self ms (all OS) | Share of core CLI total |',
    '|---:|---|---:|---:|',
    ...report.top_phases_core_commands.slice(0, 5).map(
      (p, idx) =>
        `| ${idx + 1} | \`${p.phase}\` | ${p.sum_self_ms.toFixed(2)} | ${p.share_pct.toFixed(2)}% |`,
    ),
    '',
    '## Per-Command Top-3 Phases',
    '',
    '| Command | #1 phase | #2 phase | #3 phase |',
    '|---|---|---|---|',
    ...Object.entries(report.per_command_top_phases).map(([cmd, phases]) => {
      const fmt = (p) => (p ? `\`${p.phase}\` (${p.share_pct.toFixed(1)}%)` : '-');
      return `| \`${cmd}\` | ${fmt(phases[0])} | ${fmt(phases[1])} | ${fmt(phases[2])} |`;
    }),
    '',
  );

  return lines.join('\n');
}

function parseArgs(argv) {
  const opts = {
    inputs: [],
    inputDir: null,
    baselines: [],
    baselineDir: null,
    outJson: null,
    outMd: null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${arg}`);
      i += 1;
      return argv[i];
    };
    if (arg === '--input') opts.inputs.push(resolve(next()));
    else if (arg === '--input-dir') opts.inputDir = resolve(next());
    else if (arg === '--baseline') opts.baselines.push(resolve(next()));
    else if (arg === '--baseline-dir') opts.baselineDir = resolve(next());
    else if (arg === '--out-json') opts.outJson = resolve(next());
    else if (arg === '--out-md') opts.outMd = resolve(next());
    else throw new Error(`Unknown argument: ${arg}`);
  }
  return opts;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const inputPaths = [
    ...opts.inputs,
    ...(opts.inputDir ? collectJsonFiles(opts.inputDir) : []),
  ];
  const currentByOs = loadPerOsReports(inputPaths);
  if (currentByOs.size === 0) {
    throw new Error('No lekalo.perf-baseline/v1 input reports found');
  }

  const baselinePaths = [
    ...opts.baselines,
    ...(opts.baselineDir ? collectJsonFiles(opts.baselineDir) : []),
  ];
  const baselineByOs = loadPerOsReports(baselinePaths);

  const combined = buildCombinedReport(currentByOs, baselineByOs);
  const markdown = renderCombinedMarkdown(combined);

  if (opts.outJson) {
    mkdirSync(dirname(opts.outJson), { recursive: true });
    writeFileSync(opts.outJson, JSON.stringify(combined, null, 2) + '\n', 'utf8');
  }
  if (opts.outMd) {
    mkdirSync(dirname(opts.outMd), { recursive: true });
    writeFileSync(opts.outMd, markdown, 'utf8');
  }
  if (!opts.outJson && !opts.outMd) {
    process.stdout.write(markdown);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
