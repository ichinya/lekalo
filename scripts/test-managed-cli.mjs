// Issue #41 managed CLI gate: the real binary against a real filesystem.
//
// Proves, on disposable sandbox copies of the synthetic planner fixture:
// zero-write check/plan previews, the confirmed apply transaction, the
// complete output oracle, staleness and drift refusals, exact restoration,
// scoped cleanup, mixed-mode isolation, recovery blocking, determinism
// across fresh roots, the upgrade diff, and the equivalence verdicts.
// Missing binary or fixture fails the lane; nothing regenerates committed
// fixtures in acceptance mode.
import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { createHash } from 'node:crypto';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const version = '0.8.0';
const execFileAsync = promisify(execFile);
const read = (path) => readFileSync(join(root, path), 'utf8');
const wire = 'tests/fixtures/managed';
const bin = join(root, 'target/debug', process.platform === 'win32' ? 'lekalo.exe' : 'lekalo');
assert.ok(existsSync(bin), 'binary-missing: cargo build --workspace --locked must precede gate');
const CONCURRENCY = process.platform === 'win32' ? 3 : 4;

function spawnAsync(command, args, options = {}) {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn(command, args, { ...options, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
    let stdout = '', stderr = '';
    const timer = options.timeout
      ? setTimeout(() => { child.kill(); rejectPromise(new Error(`timeout executing ${command} ${args.join(' ')}`)); }, options.timeout)
      : null;
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('error', (err) => { if (timer) clearTimeout(timer); rejectPromise(err); });
    child.on('close', (code) => { if (timer) clearTimeout(timer); resolvePromise({ status: code, stdout, stderr }); });
  });
}

async function runPool(tasks, concurrency) {
  let index = 0;
  const worker = async () => {
    while (index < tasks.length) {
      const current = tasks[index++];
      await current();
    }
  };
  await Promise.all(Array.from({ length: Math.min(concurrency, tasks.length) }, worker));
}

function snapshot(directory) {
  // Files by exact bytes PLUS the directory inventory: a gate must not
  // miss empty-directory writes (finding 12).
  const files = new Map();
  const walk = (current, logical) => {
    for (const name of readdirSync(current).sort()) {
      const full = join(current, name);
      const child = logical ? `${logical}/${name}` : name;
      if (statSync(full).isDirectory()) {
        files.set(`${child}/`, 'directory');
        walk(full, child);
      } else {
        files.set(child, readFileSync(full).toString('base64'));
      }
    }
  };
  walk(directory, '');
  return files;
}
function assertSameTree(before, after, label) {
  assert.deepEqual([...after.keys()].sort(), [...before.keys()].sort(), `${label}: inventory changed`);
  for (const [name, bytes] of before) {
    assert.equal(after.get(name), bytes, `${label}: ${name} changed`);
  }
}

function sandbox(name) {
  const directory = mkdtempSync(join(tmpdir(), `lekalo-managed-cli-${name}-`));
  const project = join(directory, 'proj');
  // A fresh acceptance root contains fixture inputs, not ignored runtime
  // locks/custody left by another local gate in the checkout fixture.
  cpSync(join(root, wire, 'planner'), project, { recursive: true, filter: path => !['.lekalo', 'apps'].includes(basename(path)) });
  rmSync(join(project, 'expected'), { recursive: true, force: true });
  return { directory, project, json: (relative) => JSON.parse(readFileSync(join(project, relative), 'utf8')) };
}

let exits = 0;
async function invoke(project, args, status, env = process.env) {
  exits += 1;
  const argv = ['--json', 'managed', ...args];
  if (args[0] !== 'equivalence') argv.push('--project', project);
  const child = await spawnAsync(bin, argv, {
    cwd: project,
    env,
    timeout: 120000,
  });
  const text = child.stdout.trim() || child.stderr.trim();
  let envelope;
  try {
    envelope = JSON.parse(text);
  } catch {
    throw new Error(`invalid output exit ${child.status}: ${text.slice(0, 1500)}`);
  }
  assert.equal(envelope.status, status, text.slice(0, 1500) + ' ARGS=' + JSON.stringify(args));
  const expectedExit = { valid: 0, invalid: 1, denied: 3, unsupported: 4, 'unsupported-version': 5 }[status];
  assert.equal(child.status, expectedExit, `exit for ${status}`);
  if (status === 'invalid' || status === 'unsupported-version') assert.equal(child.stdout, '', 'failures stream on stderr');
  else assert.equal(child.stderr, '');
  for (const diagnostic of envelope.diagnostics ?? []) {
    if (diagnostic.id.startsWith('managed.')) {
      assert.equal(diagnostic.registry_version, version);
    }
  }
  return envelope;
}

const ORACLE = {
  'apps/planner/gen/src/complete-task.ts': read(`${wire}/planner/expected/complete-task.ts`),
  'apps/planner/gen/src/focus-task.ts': read(`${wire}/planner/expected/focus-task.ts`),
  'apps/planner/gen/test/complete-task.test.ts': read(`${wire}/planner/expected/complete-task.test.ts`),
  'apps/planner/gen/test/focus-task.test.ts': read(`${wire}/planner/expected/focus-task.test.ts`),
};

async function planReceipt(project, coverage = 'coverage.json', input = 'model/planner.model.json') {
  const receipt = await invoke(project, [
    'plan', '--to', 'managed',
    '--ownership', 'ownership.json',
    '--coverage', coverage,
    '--module', 'planner', '--target', 'node-typescript',
    '--input', input,
  ], 'valid');
  return receipt.managed.plan;
}

async function plan(project, coverage, input, name = 'plan.json') {
  const built = await planReceipt(project, coverage, input);
  writeFileSync(join(project, name), JSON.stringify(built, null, 2) + '\n');
  return built;
}

function plannedImplementationDigest(builtPlan) {
  return `sha256:${createHash('sha256').update(builtPlan.outputs.filter(row =>
    ['test', 'implementation'].includes(row.role) && row.afterDigest.state === 'known'
  ).flatMap(row => [row.path, row.afterDigest.value]).join('\n')).digest('hex')}`;
}

async function apply(project, status, planFile = 'plan.json', coverage = 'coverage.json', execution) {
  const builtPlan = JSON.parse(readFileSync(join(project, planFile), 'utf8'));
  const args = [
    'apply', '--plan', planFile, '--coverage', coverage,
    '--ownership', 'ownership.json',
    '--confirm', builtPlan.planDigest,
  ];
  if (execution) args.push('--execution', execution);
  return invoke(project, args, status);
}

async function authorityPins(project, module) {
  const receipt = await invoke(project, ['authority', '--module', module], 'valid');
  return receipt.managed;
}
function rewriteModelCommands(project, keepIds) {
  const commands = join(project, 'lekalo/modules/planner/commands.yaml');
  if (keepIds.length === 0) {
    rmSync(commands);
    return;
  }
  const source = readFileSync(commands, 'utf8');
  const blocks = source.split(/(?=- id: )/);
  const kept = blocks.filter((block) => {
    const match = block.match(/- id: ([a-z0-9_.]+)/);
    return !match || keepIds.includes(match[1]);
  });
  writeFileSync(commands, kept.join(''));
}

async function generateCheck(project, status, label) {
  const before = snapshot(project);
  const child = await spawnAsync(bin, ['--json', 'generate', '--check', '--project', '.'], { cwd: project, timeout: 120000 });
  const envelope = JSON.parse((child.stdout.trim() || child.stderr.trim()));
  assert.equal(envelope.status, status, `${label}: ${JSON.stringify(envelope).slice(0, 400)}`);
  assert.equal(child.status, { valid: 0, invalid: 1 }[status], `${label}: exit`);
  assertSameTree(before, snapshot(project), `${label}: read-only`);
  return envelope;
}
function assertFullManifest(project, label) {
  const manifest = JSON.parse(readFileSync(join(project, '.lekalo/generated/manifests/ownership.json'), 'utf8'));
  const custody = readFileSync(join(project, '.lekalo/generated/manifests/managed/current'), 'utf8').trim();
  const record = JSON.parse(readFileSync(join(project, '.lekalo/generated/manifests/managed/objects', custody.slice('sha256:'.length)), 'utf8'));
  const recorded = new Set(record.outputs.map((output) => output.path));
  const published = new Set(manifest.artifacts.map((artifact) => artifact.path));
  assert.deepEqual([...published].sort(), [...recorded].sort(), `${label}: manifest bijects with the committed record`);
  for (const artifact of manifest.artifacts) {
    const live = sha256(readFileSync(join(project, artifact.path)));
    assert.equal(live, artifact.content.digest, `${label}: ${artifact.path} bytes`);
  }
  for (const map of manifest.source_maps) {
    assert.ok(recorded.has(map.artifact.path), `${label}: map artifact ${map.artifact.path}`);
  }
}
function sha256(bytes) {
  return 'sha256:' + createHash('sha256').update(bytes).digest('hex');
}

// ---- 2. The confirmed apply publishes the exact oracle bytes. -------------
const primary = sandbox('primary');
let primaryGeneration;
{
  const before = snapshot(primary.project);
  const built = await planReceipt(primary.project);
  assertSameTree(before, snapshot(primary.project), 'plan preview (primary)');
  assert.equal(built.action, 'promotion');
  writeFileSync(join(primary.project, 'plan.json'), JSON.stringify(built, null, 2) + '\n');
  assert.deepEqual(built.outputs.map((output) => `${output.path}:${output.action}`), [
    'apps/planner/gen/src/complete-task.ts:create',
    'apps/planner/gen/src/focus-task.ts:create',
    'apps/planner/gen/test/complete-task.test.ts:create',
    'apps/planner/gen/test/focus-task.test.ts:create',
  ]);
  const preview = await apply(primary.project, 'valid', 'plan.json');
  assert.equal(preview.managed.dryRun, false);
  // Missing confirmation never mutates.
  const beforeApply = snapshot(primary.project);
  const unconfirmed = await spawnAsync(bin, ['--json', 'managed', 'apply', '--plan', 'plan.json', '--coverage', 'coverage.json', '--ownership', 'ownership.json', '--project', primary.project], { cwd: primary.project, timeout: 120000 });
  assert.equal(JSON.parse(unconfirmed.stderr.trim()).reasonCodes[0], 'managed.input-invalid');
  assertSameTree(beforeApply, snapshot(primary.project), 'apply-preflight-must-not-write-until-confirmed');
  for (const [path, bytes] of Object.entries(ORACLE)) {
    assert.equal(readFileSync(join(primary.project, path), 'utf8'), bytes, `oracle drift ${path}`);
  }
  assert.ok(existsSync(join(primary.project, '.lekalo/generated/manifests/managed/current')));
  const generation = readFileSync(join(primary.project, '.lekalo/generated/manifests/managed/current'), 'utf8').trim();
  assert.equal(preview.managed.generationDigest, generation);
  primaryGeneration = generation;
}

const tasks = [
  // Primary sandbox lifecycle chain (3, 4, 5, 7, 10, 11, 15, 16, 18, 19).
  async () => {
    try {
      // ---- 3. Re-applying the identical plan is refused, never a silent rewrite.
      {
        const before = snapshot(primary.project);
        const stale = await apply(primary.project, 'denied');
        assert.deepEqual(stale.diagnostics[0].data, { path: ORACLE ? 'apps/planner/gen/src/complete-task.ts' : '', reason: 'create-conflict' });
        assertSameTree(before, snapshot(primary.project), 'stale re-apply');
      }

      // ---- 4. Manual drift blocks regeneration until an exact resolve. ----------
      {
        const handler = join(primary.project, 'apps/planner/gen/src/focus-task.ts');
        writeFileSync(handler, '// manually edited\n');
        const drifted = await invoke(primary.project, [
          'plan', '--to', 'managed',
          '--ownership', 'ownership.json',
          '--coverage', 'coverage.json',
          '--module', 'planner', '--target', 'node-typescript',
          '--input', 'model/planner.model.json',
        ], 'invalid');
        assert.equal(drifted.diagnostics[0].data.reason, 'before-state');
        assert.equal(drifted.diagnostics[0].id, 'managed.generated-drift');
        const preview = await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--dry-run'], 'valid');
        const resolveDigest = preview.managed.planDigest;
        await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--confirm', resolveDigest], 'valid');
        assert.equal(readFileSync(handler, 'utf8'), ORACLE['apps/planner/gen/src/focus-task.ts'], 'restore must be exact recorded bytes, never the edited baseline');
        rmSync(join(primary.project, 'apps/planner/gen/src/complete-task.ts'));
        const missing = await invoke(primary.project, [
          'plan', '--to', 'managed',
          '--ownership', 'ownership.json',
          '--coverage', 'coverage.json',
          '--module', 'planner', '--target', 'node-typescript',
          '--input', 'model/planner.model.json',
        ], 'invalid');
        assert.equal(missing.diagnostics[0].id, 'managed.generated-drift');
        await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/complete-task.ts', '--restore', '--dry-run'], 'valid');
        const restoreDigest = JSON.parse(
          (await spawnAsync(bin, ['--json', 'managed', 'resolve', '--path', 'apps/planner/gen/src/complete-task.ts', '--restore', '--dry-run', '--project', primary.project], { cwd: primary.project, timeout: 120000 })).stdout.trim(),
        ).managed.planDigest;
        await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/complete-task.ts', '--restore', '--confirm', restoreDigest], 'valid');
        assert.equal(readFileSync(join(primary.project, 'apps/planner/gen/src/complete-task.ts'), 'utf8'), ORACLE['apps/planner/gen/src/complete-task.ts']);
      }

      // ---- 5. Scoped cleanup deletes exactly the orphaned generated output. ------
      {
        const coverage = JSON.parse(read(`${wire}/planner/coverage.json`));
        coverage.requirements = coverage.requirements.filter((requirement) => requirement.id !== 'planner.complete_task');
        rewriteModelCommands(primary.project, []);
        await invoke(primary.project, ['authority', '--module', 'planner'], 'valid');
        await spawnAsync(bin, ['lock'], { cwd: primary.project, timeout: 120000 });
        const moved = await authorityPins(primary.project, 'planner');
        coverage.authority = { state: 'known', value: { model: moved.model, ir: moved.ir, lock: moved.lock } };
        writeFileSync(join(primary.project, 'coverage-cleanup.json'), JSON.stringify(coverage, null, 2) + '\n');
        const staleCoverage = JSON.parse(read(`${wire}/planner/coverage.json`));
        staleCoverage.requirements = staleCoverage.requirements.filter((requirement) => requirement.id !== 'planner.complete_task');
        writeFileSync(join(primary.project, 'coverage-stale.json'), JSON.stringify(staleCoverage, null, 2) + '\n');
        const refused = await invoke(primary.project, [
          'plan', '--to', 'managed',
          '--ownership', 'ownership.json',
          '--coverage', 'coverage-stale.json',
          '--module', 'planner', '--target', 'node-typescript',
          '--input', 'model/planner.model.json',
        ], 'invalid');
        assert.equal(refused.diagnostics[0].id, 'managed.plan-stale');
        writeFileSync(join(primary.project, 'apps/planner/gen/src/unclaimed.ts'), '// not ours\n');
        const built = await plan(primary.project, 'coverage-cleanup.json');
        const deletions = built.outputs.filter((output) => output.action === 'delete');
        assert.deepEqual(deletions.map((output) => output.path), [
          'apps/planner/gen/src/complete-task.ts',
          'apps/planner/gen/test/complete-task.test.ts',
        ]);
        writeFileSync(join(primary.project, 'plan-cleanup.json'), JSON.stringify(built, null, 2) + '\n');
        const applied = await apply(primary.project, 'valid', 'plan-cleanup.json', 'coverage-cleanup.json');
        assert.equal(applied.managed.deleted.length, 2);
        assert.ok(!existsSync(join(primary.project, 'apps/planner/gen/src/complete-task.ts')));
        assert.ok(existsSync(join(primary.project, 'apps/planner/gen/src/unclaimed.ts')), 'unclaimed files are never guessed disposable');
        rmSync(join(primary.project, 'apps/planner/gen/src/unclaimed.ts'));
        writeFileSync(join(primary.project, 'lekalo/modules/planner/commands.yaml'), read(`${wire}/planner/lekalo/modules/planner/commands.yaml`));
        await spawnAsync(bin, ['lock'], { cwd: primary.project, timeout: 120000 });
        const restored = await authorityPins(primary.project, 'planner');
        const fullCoverage = JSON.parse(read(`${wire}/planner/coverage.json`));
        fullCoverage.authority = { state: 'known', value: { model: restored.model, ir: restored.ir, lock: restored.lock } };
        writeFileSync(join(primary.project, 'coverage.json'), JSON.stringify(fullCoverage, null, 2) + '\n');
        const rebuilt = await plan(primary.project);
        writeFileSync(join(primary.project, 'plan-restore.json'), JSON.stringify(rebuilt, null, 2) + '\n');
        await apply(primary.project, 'valid', 'plan-restore.json');
        for (const [path, bytes] of Object.entries(ORACLE)) {
          assert.equal(readFileSync(join(primary.project, path), 'utf8'), bytes, `restore-after-cleanup ${path}`);
        }
      }

      // ---- 7. Recovery: an unresolved journal blocks every further mutation. ----
      {
        const custody = join(primary.project, '.lekalo/generated/manifests/managed/transactions');
        writeFileSync(join(custody, 'blocked-9999.json'), JSON.stringify({
          schemaVersion: `lekalo/managed-transaction/v${version}`,
          identity: `dev.lekalo.managed-transaction@${version}`,
          transactionId: 'blocked-9999',
          state: 'prepared',
          action: 'apply',
          planDigest: { state: 'absent' },
          generationDigest: { state: 'absent' },
          beforeManifestDigest: { state: 'absent' },
          afterManifestDigest: { state: 'absent' },
          pending: [],
          affectedFiles: [],
          conflict: { state: 'absent' },
        }, null, 2) + '\n');
        await planReceipt(primary.project);
        writeFileSync(join(primary.project, 'plan-blocked.json'), JSON.stringify(await planReceipt(primary.project), null, 2) + '\n');
        const before = snapshot(primary.project);
        const blocked = await apply(primary.project, 'invalid', 'plan-blocked.json');
        assert.equal(blocked.reasonCodes[0], 'managed.recovery-required');
        assertSameTree(before, snapshot(primary.project), 'blocked mutation');
        rmSync(join(custody, 'blocked-9999.json'));
        await plan(primary.project);
        writeFileSync(join(primary.project, 'plan-unblocked.json'), JSON.stringify(await plan(primary.project), null, 2) + '\n');
      }

      // ---- 10. Upgrade diff: exact pin changes, zero writes. --------------------
      {
        const candidate = JSON.parse(read(`${wire}/planner/coverage.json`));
        candidate.recipe.digest = 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
        candidate.adapter.packageDigest = 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
        writeFileSync(join(primary.project, 'coverage-candidate.json'), JSON.stringify(candidate, null, 2) + '\n');
        const before = snapshot(primary.project);
        const diff = await invoke(primary.project, ['upgrade-plan', '--module', 'planner', '--target', 'node-typescript', '--ownership', 'ownership.json', '--base', 'coverage.json', '--candidate', 'coverage-candidate.json'], 'valid');
        assert.deepEqual(diff.managed.changes.map((change) => change.field), ['recipe.digest', 'adapter.packageDigest']);
        assertSameTree(before, snapshot(primary.project), 'upgrade-plan writes nothing');
      }

      // ---- 11. Equivalence verdicts never lower the denominator. ----------------
      {
        const noRun = await invoke(primary.project, ['equivalence', '--evidence', 'equivalence.json'], 'unsupported');
        assert.equal(noRun.reasonCodes[0], 'managed.equivalence-incomplete');
        for (const test of ['complete-task', 'focus-task']) {
          await execFileAsync(process.execPath, [join(primary.project, `apps/planner/gen/test/${test}.test.ts`)], { cwd: primary.project, windowsHide: true });
        }
        await plan(primary.project, undefined, undefined, 'attest-plan.json');
        await apply(primary.project, 'valid', 'attest-plan.json', 'coverage.json', 'equivalence.json');
        const pass = await invoke(primary.project, ['equivalence', '--evidence', 'equivalence.json'], 'valid',
          { ...process.env, LEKALO_SERVICES: '{}' });
        assert.equal(pass.managed.verdict, 'match');
        assert.equal(pass.managed.evidenceBasis, 'caller-attested');
        const evidence = JSON.parse(read(`${wire}/planner/equivalence.json`));
        const mismatch = { ...evidence, scenarios: [{ ...evidence.scenarios[0], verdict: 'mismatch' }, ...evidence.scenarios.slice(1)] };
        writeFileSync(join(primary.project, 'equivalence-mismatch.json'), JSON.stringify(mismatch, null, 2) + '\n');
        const failed = await invoke(primary.project, ['equivalence', '--evidence', 'equivalence-mismatch.json'], 'invalid');
        assert.equal(failed.reasonCodes[0], 'managed.equivalence-failed');
        const gap = { ...evidence, gaps: ['expression.regex'] };
        writeFileSync(join(primary.project, 'equivalence-gap.json'), JSON.stringify(gap, null, 2) + '\n');
        const incomplete = await invoke(primary.project, ['equivalence', '--evidence', 'equivalence-gap.json'], 'unsupported');
        assert.equal(incomplete.reasonCodes[0], 'managed.equivalence-incomplete');
        const staleEvidence = { ...evidence, implementationDigest: 'sha256:cccc333333333333333333333333333333333333333333333333333333333333' };
        writeFileSync(join(primary.project, 'equivalence-stale.json'), JSON.stringify(staleEvidence, null, 2) + '\n');
        const stale = await invoke(primary.project, ['equivalence', '--evidence', 'equivalence-stale.json'], 'invalid');
        assert.equal(stale.reasonCodes[0], 'managed.equivalence-failed');
      }

      // ---- 15. Custody publication is verified by generate --check (E, finding 14).
      {
        const clean = await generateCheck(primary.project, 'valid', 'generate-check clean');
        assert.ok(clean.manifestDigest, 'clean check names the manifest digest');
        assertFullManifest(primary.project, 'clean');
        const handler = join(primary.project, 'apps/planner/gen/src/focus-task.ts');
        writeFileSync(handler, '// drifted for generate check\n');
        const drifted = await generateCheck(primary.project, 'invalid', 'generate-check drift');
        assert.ok(
          (drifted.findings ?? []).some((finding) => finding.path?.includes('focus-task.ts'))
            || (drifted.diagnostics ?? []).some(
              (diagnostic) => diagnostic.id.startsWith('lock.') || diagnostic.id.startsWith('managed.'),
            ),
          'drift verdict carries a concrete blocking diagnostic',
        );
        const preview = await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--dry-run'], 'valid');
        await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--confirm', preview.managed.planDigest], 'valid');
        await generateCheck(primary.project, 'valid', 'generate-check restored');
        assertFullManifest(primary.project, 'restored');
        rmSync(join(primary.project, 'apps/planner/gen/src/complete-task.ts'));
        await generateCheck(primary.project, 'invalid', 'generate-check missing');
        const missingPreview = await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/complete-task.ts', '--restore', '--dry-run'], 'valid');
        await invoke(primary.project, ['resolve', '--path', 'apps/planner/gen/src/complete-task.ts', '--restore', '--confirm', missingPreview.managed.planDigest], 'valid');
        const absolute = await spawnAsync(bin, ['--json', 'generate', '--check', '--project', primary.project], { cwd: primary.project, timeout: 120000 });
        assert.equal(JSON.parse(absolute.stderr.trim()).diagnostics[0].id, 'structure.selection-absolute');
      }

      // ---- 16. Interrupted publication recovers through the defined path (J). --
      {
        const custody = join(primary.project, '.lekalo/generated/manifests/managed/transactions');
        writeFileSync(join(custody, 'blocked-7777.json'), JSON.stringify({
          schemaVersion: `lekalo/managed-transaction/v${version}`,
          identity: `dev.lekalo.managed-transaction@${version}`,
          transactionId: 'blocked-7777',
          state: 'prepared',
          action: 'apply',
          planDigest: { state: 'absent' },
          generationDigest: { state: 'absent' },
          beforeManifestDigest: { state: 'absent' },
          afterManifestDigest: { state: 'absent' },
          pending: [],
          affectedFiles: [],
          conflict: { state: 'absent' },
          beforeDigest: { state: 'absent' },
        }, null, 2) + '\n');
        const blockedRollback = await invoke(primary.project, ['rollback', '--to', 'deadbeef'], 'invalid');
        assert.equal(blockedRollback.reasonCodes[0], 'managed.recovery-required');
        const recovered = await invoke(primary.project, ['recover'], 'valid');
        assert.equal(recovered.managed.reconciled[0].transactionId, 'blocked-7777');
        await invoke(primary.project, ['recover'], 'invalid'); // nothing left to recover
        rmSync(join(custody, 'blocked-7777.json'), { force: true });
      }

      // ---- 18. In-place requirement diffs are named by upgrade-plan (N). -------
      {
        const candidate = JSON.parse(read(`${wire}/planner/coverage.json`));
        candidate.requirements[1].detail = 'in-place witness tightening';
        writeFileSync(join(primary.project, 'coverage-inplace.json'), JSON.stringify(candidate, null, 2) + '\n');
        const diff = await invoke(primary.project, ['upgrade-plan', '--module', 'planner', '--target', 'node-typescript', '--ownership', 'ownership.json', '--base', 'coverage.json', '--candidate', 'coverage-inplace.json'], 'valid');
        const fields = diff.managed.changes.map((change) => change.field);
        assert.ok(fields.includes('requirement.planner.focus_task'), `in-place diff present: ${fields}`);
        const retired = JSON.parse(read(`${wire}/planner/coverage.json`));
        retired.recipe.digest = 'sha256:' + 'd'.repeat(64);
        retired.adapter.protocol = '0.6.4';
        writeFileSync(join(primary.project, 'coverage-incomparable.json'), JSON.stringify(retired, null, 2) + '\n');
        const incomparable = await invoke(primary.project, ['upgrade-plan', '--module', 'planner', '--target', 'node-typescript', '--ownership', 'ownership.json', '--base', 'coverage.json', '--candidate', 'coverage-incomparable.json'], 'valid');
        assert.equal(incomparable.managed.comparable, false);
        const omitted = JSON.parse(read(`${wire}/planner/coverage.json`));
        omitted.requirements = omitted.requirements.filter((requirement) => requirement.id !== 'planner.focus_task');
        writeFileSync(join(primary.project, 'coverage-omitted.json'), JSON.stringify(omitted, null, 2) + '\n');
        const omission = await invoke(primary.project, ['upgrade-plan', '--module', 'planner', '--target', 'node-typescript', '--ownership', 'ownership.json', '--base', 'coverage.json', '--candidate', 'coverage-omitted.json'], 'valid');
        assert.equal(omission.managed.comparable, false, 'omitted obligation is incomparable');
        assert.deepEqual(omission.managed.requirementsRemoved, ['planner.focus_task']);
        const bound = JSON.parse(read(`${wire}/planner/coverage.json`));
        const emptyBinding = 'export {};\n';
        mkdirSync(join(primary.project, 'custom'), { recursive: true });
        writeFileSync(join(primary.project, 'custom/empty.ts'), emptyBinding);
        bound.extensions = [{
          symbol: 'missing_hook',
          binding: 'custom/empty.ts',
          contractDigest: `sha256:${createHash('sha256').update(emptyBinding).digest('hex')}`,
          validated: true,
        }];
        bound.extensions.sort((a, b) => (a.symbol < b.symbol ? -1 : 1));
        writeFileSync(join(primary.project, 'coverage-unbound.json'), JSON.stringify(bound, null, 2) + '\n');
        const unbound = await invoke(primary.project, ['upgrade-plan', '--module', 'planner', '--target', 'node-typescript', '--ownership', 'ownership.json', '--base', 'coverage.json', '--candidate', 'coverage-unbound.json'], 'valid');
        assert.equal(unbound.managed.comparable, false, 'unresolved binding is incomparable');
      }

      // ---- 19. A tampered generation record is refused without touching files (I).
      {
        const current = readFileSync(join(primary.project, '.lekalo/generated/manifests/managed/current'), 'utf8').trim();
        const hex = current.slice('sha256:'.length);
        const recordPath = join(primary.project, '.lekalo/generated/manifests/managed/objects', hex);
        const original = readFileSync(recordPath, 'utf8');
        const record = JSON.parse(original);
        const victim = record.outputs[0];
        victim.path = 'maintained/handler.ts';
        record.outputs.sort((left, right) => (left.path < right.path ? -1 : 1));
        writeFileSync(recordPath, JSON.stringify(record, null, 2) + '\n');
        const before = snapshot(primary.project);
        const forgedResolve = await invoke(primary.project, ['resolve', '--path', 'maintained/handler.ts', '--restore', '--dry-run'], 'invalid');
        assert.ok(
          forgedResolve.reasonCodes.includes('managed.rollback-refused') || forgedResolve.reasonCodes.includes('managed.input-invalid'),
          `forged resolve refused: ${forgedResolve.reasonCodes}`,
        );
        assertSameTree(before, snapshot(primary.project), 'forged custody never moves a byte');
        assert.ok(!existsSync(join(primary.project, 'maintained/handler.ts')), 'the forged target was never created');
        writeFileSync(recordPath, original);
      }
    } finally {
      rmSync(primary.directory, { recursive: true, force: true });
    }
  },

  // ---- 1. Read-only surfaces never write: check, plan, and dry-run apply.
  async () => {
    const { directory, project } = sandbox('zero');
    try {
      const before = snapshot(project);
      await invoke(project, ['check', '--ownership', 'ownership.json', '--coverage', 'coverage.json'], 'valid');
      assertSameTree(before, snapshot(project), 'check');
      await planReceipt(project);
      assertSameTree(before, snapshot(project), 'plan preview');
      const previewPlan = await planReceipt(project);
      writeFileSync(join(project, 'plan-dry.json'), JSON.stringify(previewPlan, null, 2) + '\n');
      const beforeDry = snapshot(project);
      await invoke(project, [
        'apply', '--plan', 'plan-dry.json', '--coverage', 'coverage.json',
        '--ownership', 'ownership.json', '--dry-run', '--confirm', previewPlan.planDigest,
      ], 'valid');
      assertSameTree(beforeDry, snapshot(project), 'dry-run apply');
      assert.ok(!existsSync(join(project, '.lekalo')), 'dry run creates no custody tree');
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  },

  // ---- 4b. Real resolve-writer interruptions recover without caller artifacts.
  ...[false, true].map((missing) => async () => {
    const { directory, project } = sandbox(`resolve-interrupt-${missing}`);
    try {
      await plan(project);
      await apply(project, 'valid');
      const path = 'apps/planner/gen/src/focus-task.ts';
      const handler = join(project, path);
      if (missing) rmSync(handler);
      else writeFileSync(handler, '// reviewed interrupted drift\n');
      const preview = await invoke(project, ['resolve', '--path', path, '--restore', '--dry-run'], 'valid');
      mkdirSync(`${handler}.stage`);
      const failed = await invoke(project, ['resolve', '--path', path, '--restore', '--confirm', preview.managed.planDigest], 'invalid');
      assert.equal(failed.diagnostics[0].data.reason, 'restore-write');
      const home = join(project, '.lekalo/generated/manifests/managed');
      const unresolved = readdirSync(join(home, 'transactions')).map((name) => ({
        name, journal: JSON.parse(readFileSync(join(home, 'transactions', name), 'utf8')),
      })).filter(({ journal }) => journal.action === 'resolve' && journal.state === 'restoring');
      assert.equal(unresolved.length, 1, 'the real writer leaves one unresolved journal');
      assert.equal(unresolved[0].journal.planDigest.value, preview.managed.planDigest);
      for (const name of readdirSync(join(home, 'objects'))) {
        let object;
        try { object = JSON.parse(readFileSync(join(home, 'objects', name), 'utf8')); } catch { continue; }
        if (object.action === 'resolve' && object.transactionId === unresolved[0].journal.transactionId) {
          rmSync(join(home, 'objects', name));
        }
      }
      rmSync(`${handler}.stage`, { recursive: true });
      const recovered = await invoke(project, ['recover'], 'valid');
      assert.equal(recovered.managed.reconciled[0].outcome, 'abandoned');
      if (missing) assert.ok(!existsSync(handler), 'recovery preserves reviewed absence');
      else assert.equal(readFileSync(handler, 'utf8'), '// reviewed interrupted drift\n');
      const fresh = await invoke(project, ['resolve', '--path', path, '--restore', '--dry-run'], 'valid');
      await invoke(project, ['resolve', '--path', path, '--restore', '--confirm', fresh.managed.planDigest], 'valid');
      assert.equal(readFileSync(handler, 'utf8'), ORACLE[path]);
      const journal = JSON.parse(readFileSync(join(home, 'transactions', unresolved[0].name), 'utf8'));
      journal.state = 'restoring';
      writeFileSync(join(home, 'transactions', unresolved[0].name), JSON.stringify(journal));
      assert.equal((await invoke(project, ['recover'], 'valid')).managed.reconciled[0].outcome, 'completed');
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  }),

  // ---- 6. Mixed modes: an observed sibling keeps every byte. -----------------
  async () => {
    const directory = mkdtempSync(join(tmpdir(), 'lekalo-managed-cli-mixed-'));
    try {
      const project = join(directory, 'proj');
      cpSync(join(root, wire, 'planner'), project, { recursive: true });
      rmSync(join(project, 'expected'), { recursive: true, force: true });
      cpSync(join(root, wire, 'mixed', 'ownership.json'), join(project, 'ownership.json'));
      const billing = join(project, 'apps/billing/handwritten/billing.ts');
      mkdirSync(join(project, 'apps/billing/handwritten'), { recursive: true });
      writeFileSync(billing, '// maintained billing handler; owned by the observed module\n');
      const before = snapshot(project);
      const built = await plan(project);
      writeFileSync(join(project, 'plan.json'), JSON.stringify(built, null, 2) + '\n');
      await apply(project, 'valid');
      assert.equal(readFileSync(billing, 'utf8'), '// maintained billing handler; owned by the observed module\n', 'observed module bytes are never touched');
      const afterTree = snapshot(project);
      for (const [name, bytes] of before) {
        if (!name.startsWith('apps/planner/gen') && !name.startsWith('.lekalo') && name !== 'plan.json') {
          assert.equal(afterTree.get(name), bytes, `mixed: ${name} changed`);
        }
      }
      const view = await invoke(project, ['check', '--ownership', 'ownership.json'], 'valid');
      assert.deepEqual(view.managed.assignments.map((row) => `${row.module}:${row.mode}`), ['billing:observed', 'planner:managed']);
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  },

  // ---- 8. Hostile ownership: unclaimed creates are denied, traversal never
  //         admits, capability gaps and unvalidated extensions block. --------
  async () => {
    const hostile = sandbox('hostile');
    try {
      mkdirSync(join(hostile.project, 'apps/planner/gen/src'), { recursive: true });
      writeFileSync(join(hostile.project, 'apps/planner/gen/src/focus-task.ts'), '// squatter\n');
      const before = snapshot(hostile.project);
      const denied = await invoke(hostile.project, [
        'plan', '--to', 'managed',
        '--ownership', 'ownership.json',
        '--coverage', 'coverage.json',
        '--module', 'planner', '--target', 'node-typescript',
        '--input', 'model/planner.model.json',
      ], 'denied');
      assert.equal(denied.reasonCodes[0], 'managed.ownership-denied');
      assert.equal(denied.diagnostics[0].data.reason, 'create-conflict');
      assertSameTree(before, snapshot(hostile.project), 'denied plan');
    } finally {
      rmSync(hostile.directory, { recursive: true, force: true });
    }
  },

  async () => {
    const traversal = sandbox('traversal');
    try {
      const ownership = JSON.parse(read(`${wire}/planner/ownership.json`));
      ownership.modules[0].targets[0].generatedRoot = 'apps/../secrets';
      writeFileSync(join(traversal.project, 'ownership.json'), JSON.stringify(ownership, null, 2) + '\n');
      const refused = await invoke(traversal.project, ['check', '--ownership', 'ownership.json'], 'invalid');
      assert.equal(refused.reasonCodes[0], 'managed.input-invalid');
    } finally {
      rmSync(traversal.directory, { recursive: true, force: true });
    }
  },

  async () => {
    const gap = sandbox('gap');
    try {
      const partial = JSON.parse(read(`${wire}/planner/coverage.json`));
      partial.requirements[1].support = 'unknown';
      writeFileSync(join(gap.project, 'coverage-gap.json'), JSON.stringify(partial, null, 2) + '\n');
      const gapBefore = snapshot(gap.project);
      const blocked = await invoke(gap.project, ['plan', '--to', 'managed', '--ownership', 'ownership.json', '--coverage', 'coverage-gap.json', '--module', 'planner', '--target', 'node-typescript', '--input', 'model/planner.model.json'], 'unsupported');
      assert.equal(blocked.reasonCodes[0], 'managed.capability-gap');
      assert.ok(blocked.diagnostics[0].data.requirement === 'planner.focus_task', 'the gap names the semantic witness');
      assertSameTree(gapBefore, snapshot(gap.project), 'capability gap writes nothing');
    } finally {
      rmSync(gap.directory, { recursive: true, force: true });
    }
  },

  async () => {
    const extension = sandbox('extension');
    try {
      const unvalidated = JSON.parse(read(`${wire}/planner/coverage.json`));
      unvalidated.extensions.push({
        symbol: 'legacy_hook',
        binding: 'custom',
        contractDigest: 'sha256:9999999999999999999999999999999999999999999999999999999999999999',
        validated: false,
      });
      unvalidated.extensions.sort((a, b) => (a.symbol < b.symbol ? -1 : 1));
      writeFileSync(join(extension.project, 'coverage-ext.json'), JSON.stringify(unvalidated, null, 2) + '\n');
      const unresolved = await invoke(extension.project, ['plan', '--to', 'managed', '--ownership', 'ownership.json', '--coverage', 'coverage-ext.json', '--module', 'planner', '--target', 'node-typescript', '--input', 'model/planner.model.json'], 'invalid');
      assert.equal(unresolved.reasonCodes[0], 'managed.extension-unresolved');
    } finally {
      rmSync(extension.directory, { recursive: true, force: true });
    }
  },

  // ---- 9. Determinism: a fresh root produces identical bytes and identity. --
  async () => {
    const twin = sandbox('twin');
    try {
      const built = await plan(twin.project);
      writeFileSync(join(twin.project, 'plan.json'), JSON.stringify(built, null, 2) + '\n');
      const applied = await apply(twin.project, 'valid');
      assert.equal(applied.managed.generationDigest, primaryGeneration, 'the stable generation digest matches across roots');
      for (const [path, bytes] of Object.entries(ORACLE)) {
        assert.equal(readFileSync(join(twin.project, path), 'utf8'), bytes, `cross-root byte equality ${path}`);
      }
    } finally {
      rmSync(twin.directory, { recursive: true, force: true });
    }
  },

  // A later scoped apply retains each module's own plan, coverage and execution.
  async () => {
    const { directory, project } = sandbox('multi-module-equivalence');
    try {
      const json = (file, value) => writeFileSync(join(project, file), JSON.stringify(value));
      const modules = join(project, 'lekalo/modules');
      cpSync(join(modules, 'planner'), join(modules, 'neighbor'), { recursive: true });
      for (const name of readdirSync(join(modules, 'neighbor'))) {
        const file = join(modules, 'neighbor', name);
        writeFileSync(file, readFileSync(file, 'utf8').replaceAll('planner', 'neighbor'));
      }
      const ownership = JSON.parse(read(`${wire}/planner/ownership.json`));
      const neighbor = structuredClone(ownership.modules[0]);
      neighbor.module = 'neighbor';
      neighbor.targets[0].generatedRoot = 'apps/neighbor/gen';
      ownership.modules.unshift(neighbor);
      json('ownership.json', ownership);
      async function commitScope(module, attest) {
        const coverage = JSON.parse(read(`${wire}/planner/coverage.json`));
        const { model, ir, lock } = await authorityPins(project, module);
        coverage.module = module;
        coverage.requirements.forEach(row => { row.id = row.id.replace('planner.', module + '.'); });
        coverage.authority.value = { model, ir, lock };
        json(module + '-coverage.json', coverage);
        const built = (await invoke(project, ['plan', '--to','managed', '--ownership','ownership.json',
          '--coverage',module + '-coverage.json','--target','node-typescript','--module',module], 'valid')).managed.plan;
        json(module + '-plan.json', built);
        const evidence = JSON.parse(read(`${wire}/planner/equivalence.json`));
        evidence.module = module;
        evidence.implementationDigest = plannedImplementationDigest(built);
        evidence.referenceDigest = built.outputs[0].afterDigest;
        for (const row of evidence.scenarios) {
          const stem = row.scenario.split('.')[1].replaceAll('_', '-');
          row.digest = built.outputs.find(output => output.role === 'test' && output.path.endsWith('/' + stem + '.test.ts')).afterDigest.value;
          row.scenario = row.scenario.replace('planner.', module + '.');
        }
        evidence.execution.forEach(row => { row.scenario = row.scenario.replace('planner.', module + '.'); });
        json(module + '-execution.json', evidence);
        return apply(project, 'valid', module + '-plan.json', module + '-coverage.json', attest ? module + '-execution.json' : undefined);
      }
      const check = (module, status) => invoke(project, ['equivalence', '--evidence', module + '-execution.json'], status, { ...process.env, LEKALO_SERVICES: '{}' });
      async function recoverBeforeClose(receipt, previous) {
        const home = join(project, '.lekalo/generated/manifests/managed');
        const journals = join(home, 'transactions');
        const file = readdirSync(journals).find(name => JSON.parse(readFileSync(join(journals,name))).planDigest.value === receipt.managed.planDigest);
        const journal = JSON.parse(readFileSync(join(journals,file)));
        journal.state = 'publishing';
        writeFileSync(join(journals,file),JSON.stringify(journal));
        writeFileSync(join(home,'current'),previous + '\n');
        assert.equal((await invoke(project, ['recover'], 'valid')).managed.reconciled[0].outcome, 'completed');
      }
      const first = await commitScope('planner', true);
      const second = await commitScope('neighbor', true);
      await recoverBeforeClose(second, first.managed.generationDigest);
      await check('planner', 'valid');
      await check('neighbor', 'valid');
      const noop = await commitScope('planner', false);
      assert.equal(noop.managed.generationDigest, second.managed.generationDigest);
      await recoverBeforeClose(noop, second.managed.generationDigest);
      await check('planner', 'valid');
      await check('neighbor', 'valid');
      writeFileSync(join(project, 'apps/planner/gen/src/complete-task.ts'), '// drift\n');
      assert.equal((await check('planner', 'invalid')).reasonCodes[0], 'managed.equivalence-failed');
      await check('neighbor', 'valid');
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  },

  // ---- 12. The resolve confirmation cannot be bypassed (finding A). --------
  async () => {
    const sandbox0 = sandbox('confirm');
    try {
      const project = sandbox0.project;
      const built = await plan(project);
      writeFileSync(join(project, 'plan.json'), JSON.stringify(built, null, 2) + '\n');
      await apply(project, 'valid');
      const handler = join(project, 'apps/planner/gen/src/focus-task.ts');
      writeFileSync(handler, '// drift for confirm probe\n');
      const preview = await invoke(project, ['resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--dry-run'], 'valid');
      const digest = preview.managed.planDigest;
      const before = snapshot(project);
      const none = await spawnAsync(bin, ['--json', 'managed', 'resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--project', project], { cwd: project, timeout: 120000 });
      assert.equal(JSON.parse(none.stderr.trim()).reasonCodes[0], 'managed.input-invalid');
      const zero = await spawnAsync(bin, ['--json', 'managed', 'resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--confirm', 'sha256:' + '0'.repeat(64), '--project', project], { cwd: project, timeout: 120000 });
      assert.equal(JSON.parse(zero.stderr.trim()).reasonCodes[0], 'managed.input-invalid');
      assertSameTree(before, snapshot(project), 'resolve confirmations refuse without moving bytes');
      await invoke(project, ['resolve', '--path', 'apps/planner/gen/src/focus-task.ts', '--restore', '--confirm', digest], 'valid');
      assert.equal(readFileSync(handler, 'utf8'), ORACLE['apps/planner/gen/src/focus-task.ts']);
    } finally {
      rmSync(sandbox0.directory, { recursive: true, force: true });
    }
  },

  // ---- 13. Scoped applies preserve every unaffected managed module (F). -----
  async () => {
    const directory = mkdtempSync(join(tmpdir(), 'lekalo-managed-cli-two-'));
    try {
      const project = join(directory, 'proj');
      cpSync(join(root, wire, 'planner'), project, { recursive: true });
      rmSync(join(project, 'expected'), { recursive: true, force: true });
      const ownership = JSON.parse(read(`${wire}/planner/ownership.json`));
      ownership.modules.push({
        module: 'zoo',
        mode: 'managed',
        targets: [{
          target: 'node-typescript',
          profileRef: ownership.modules[0].targets[0].profileRef,
          implementationRef: ownership.modules[0].targets[0].implementationRef,
          generatedRoot: 'apps/zoo/gen',
          extensions: [],
        }],
      });
      writeFileSync(join(project, 'ownership.json'), JSON.stringify(ownership, null, 2) + '\n');
      const zooCoverage = JSON.parse(read(`${wire}/planner/coverage.json`));
      zooCoverage.module = 'zoo';
      zooCoverage.requirements = [{
        ...zooCoverage.requirements[0],
        id: 'zoo.feed_animal',
        projection: [{ from: 'id', to: 'id' }],
        sample: {
          state: 'known',
          value: { input: { id: 't-1' }, output: { id: 't-1' } },
        },
      }];
      const moduleDir = join(project, 'lekalo/modules/zoo');
      mkdirSync(moduleDir, { recursive: true });
      writeFileSync(join(moduleDir, 'module.yaml'), 'schema_version: "0.2.16"\ndefinitions:\n  - id: zoo\n    kind: module\n    version: 1\n');
      writeFileSync(join(moduleDir, 'entities.yaml'), 'schema_version: "0.2.16"\ndefinitions:\n  - id: zoo.animal_id\n    kind: scalar\n    version: 1\n    base: uuid\n');
      writeFileSync(join(moduleDir, 'commands.yaml'), 'schema_version: "0.2.16"\ndefinitions:\n  - id: zoo.feed_animal\n    kind: command\n    version: 1\n    input:\n      - name: id\n        type:\n          ref: animal_id\n        required: true\n');
      await spawnAsync(bin, ['lock'], { cwd: project, timeout: 120000 });
      const plannerPins = (await invoke(project, ['authority', '--module', 'planner'], 'valid')).managed;
      const plannerCoverage = JSON.parse(read(`${wire}/planner/coverage.json`));
      plannerCoverage.authority = { state: 'known', value: { model: plannerPins.model, ir: plannerPins.ir, lock: plannerPins.lock } };
      writeFileSync(join(project, 'coverage.json'), JSON.stringify(plannerCoverage, null, 2) + '\n');
      const pins = (await invoke(project, ['authority', '--module', 'zoo'], 'valid')).managed;
      zooCoverage.authority = { state: 'known', value: { model: pins.model, ir: pins.ir, lock: pins.lock } };
      writeFileSync(join(project, 'coverage-zoo.json'), JSON.stringify(zooCoverage, null, 2) + '\n');
      const plannerPlan = await plan(project);
      writeFileSync(join(project, 'plan.json'), JSON.stringify(plannerPlan, null, 2) + '\n');
      await apply(project, 'valid');
      const zooPlanReceipt = await invoke(project, [
        'plan', '--to', 'managed', '--ownership', 'ownership.json', '--coverage', 'coverage-zoo.json',
        '--module', 'zoo', '--target', 'node-typescript', '--input', 'model/planner.model.json',
      ], 'valid');
      const zooPlan = zooPlanReceipt.managed.plan;
      writeFileSync(join(project, 'plan-zoo.json'), JSON.stringify(zooPlan, null, 2) + '\n');
      await invoke(project, ['apply', '--plan', 'plan-zoo.json', '--coverage', 'coverage-zoo.json', '--ownership', 'ownership.json', '--confirm', zooPlan.planDigest], 'valid');
      assert.ok(existsSync(join(project, 'apps/zoo/gen/src/feed-animal.ts')));
      const replan = await invoke(project, [
        'plan', '--to', 'managed', '--ownership', 'ownership.json', '--coverage', 'coverage.json',
        '--module', 'planner', '--target', 'node-typescript', '--input', 'model/planner.model.json',
      ], 'valid');
      assert.ok(replan.managed.plan.outputs.every((output) => output.action === 'unchanged'), 'planner replan is a clean no-op');
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  },

  // ---- 14. Ancestor reparse aliases never escape the project (H). ----------
  ...(process.platform === 'win32' ? [async () => {
    const directory = mkdtempSync(join(tmpdir(), 'lekalo-managed-cli-junction-'));
    try {
      const project = join(directory, 'proj');
      cpSync(join(root, wire, 'planner'), project, { recursive: true });
      rmSync(join(project, 'expected'), { recursive: true, force: true });
      const outside = join(directory, 'outside');
      mkdirSync(outside, { recursive: true });
      writeFileSync(join(outside, 'escaped.ts'), '// must never be written\n');
      rmSync(join(project, 'apps'), { recursive: true, force: true });
      mkdirSync(join(project, 'apps/planner'), { recursive: true });
      symlinkSync(join(directory, 'outside'), join(project, 'apps/planner/gen'), 'junction');
      const before = snapshot(project);
      const denied = await invoke(project, [
        'plan', '--to', 'managed', '--ownership', 'ownership.json', '--coverage', 'coverage.json',
        '--module', 'planner', '--target', 'node-typescript', '--input', 'model/planner.model.json',
      ], 'denied');
      assert.equal(denied.diagnostics[0].id, 'managed.ownership-denied');
      assertSameTree(before, snapshot(project), 'junction plan writes nothing outside');
      rmSync(join(project, 'apps/planner/gen'), { recursive: true, force: true });
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  }] : []),

  // ---- 16b. Resolving a live extra pin never mints recovery lineage.
  ...[false, true].map((editPlan) => async () => {
    const { directory, project } = sandbox(`materialized-closure-${editPlan}`);
    try {
      await plan(project);
      await apply(project, 'valid');
      const home = join(project, '.lekalo/generated/manifests/managed');
      const committed = readFileSync(join(home, 'current'), 'utf8').trim();
      const record = JSON.parse(readFileSync(join(home, 'objects', committed.slice(7)), 'utf8'));
      const liveManifest = readFileSync(join(project, '.lekalo/generated/manifests/ownership.json'));
      const minted = await planReceipt(project);
      const ordered = (v) => Array.isArray(v) ? v.map(ordered) : v && typeof v === 'object'
        ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, ordered(v[key])])) : v;
      const hash = (v) => sha256(JSON.stringify(ordered(v)));
      const extra = { path: 'zz-extra.yaml', digest: sha256('materialized attacker pin\n') };
      writeFileSync(join(project, extra.path), 'materialized attacker pin\n');
      if (editPlan) minted.inputClosure.push(extra);
      delete minted.planDigest;
      minted.planDigest = hash(minted);
      const store = (value) => {
        const bytes = JSON.stringify(ordered(value));
        writeFileSync(join(home, 'objects', sha256(bytes).slice(7)), bytes);
      };
      store(minted);
      const forged = structuredClone(record);
      forged.previousGeneration = { state: 'known', value: { generationDigest: committed } };
      forged.planDigest = minted.planDigest;
      forged.inputClosure.push(extra);
      forged.generationDigest = hash({ inputClosure: forged.inputClosure, outputs: forged.outputs.map(({ path, role, ownerModule, ownerTarget, digest }) => ({ path, role, ownerModule, ownerTarget, digest })) });
      delete forged.recordDigest;
      forged.recordDigest = hash(forged);
      writeFileSync(join(home, 'objects', forged.generationDigest.slice(7)), JSON.stringify(ordered(forged)));
      writeFileSync(join(home, 'manifests', forged.generationDigest.slice(7)), liveManifest);
      const journal = {
        schemaVersion: `lekalo/managed-transaction/v${version}`, identity: `dev.lekalo.managed-transaction@${version}`,
        transactionId: 'materialized-forge-0001', state: 'publishing', action: 'apply',
        planDigest: { state: 'known', value: minted.planDigest },
        generationDigest: { state: 'known', value: { generationDigest: forged.generationDigest } },
        beforeManifestDigest: { state: 'known', value: sha256(liveManifest) },
        afterManifestDigest: { state: 'known', value: sha256(liveManifest) },
        pending: [...minted.outputs.map((output) => ({ path: output.path, op: 'publish' })), { path: '.lekalo/generated/manifests/ownership.json', op: 'publish' }].sort((a, b) => a.path < b.path ? -1 : 1),
        affectedFiles: minted.outputs.map((output) => output.path), conflict: { state: 'absent' }, beforeDigest: { state: 'absent' },
      };
      writeFileSync(join(home, 'transactions', `${journal.transactionId}.json`), JSON.stringify(journal));
      const before = snapshot(project);
      const refused = await invoke(project, ['recover'], 'invalid');
      assert.equal(refused.diagnostics[0].data.reason, 'recovery-unanchored');
      assertSameTree(before, snapshot(project), 'materialized closure forgery has zero writes');
      assert.equal(readFileSync(join(home, 'current'), 'utf8').trim(), committed);
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  }),

  // Positive control: a deliberate live policy change can select a new input,
  // and a real interrupted writer remains recoverable with that expanded set.
  async () => {
    const { directory, project } = sandbox('declared-input-recovery');
    try {
      await plan(project);
      await apply(project, 'valid');
      const ownership = JSON.parse(readFileSync(join(project, 'ownership.json'), 'utf8'));
      writeFileSync(join(project, 'zz-extra.yaml'), 'reviewed supplemental input\n');
      const undeclared = await invoke(project, ['plan', '--to', 'managed', '--ownership', 'ownership.json', '--coverage', 'coverage.json', '--module', 'planner', '--target', 'node-typescript', '--input', 'zz-extra.yaml'], 'invalid');
      assert.equal(undeclared.diagnostics[0].data.reason, 'input-selection');
      ownership.inputs.push('zz-extra.yaml');
      writeFileSync(join(project, 'ownership.json'), JSON.stringify(ownership));
      const built = await plan(project);
      assert.ok(built.inputClosure.some((pin) => pin.path === 'zz-extra.yaml'));
      const stage = join(project, 'apps/planner/gen/src/complete-task.ts.stage');
      mkdirSync(stage);
      await apply(project, 'invalid');
      const recovered = await invoke(project, ['recover'], 'valid');
      assert.equal(recovered.managed.reconciled[0].outcome, 'abandoned');
      rmSync(stage, { recursive: true });
      await plan(project);
      await apply(project, 'valid');
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  },

  // ---- 17. A resolved custom binding renders its invocation and stays owned
  //          by its maintainer across regeneration (K). ----------------------
  async () => {
    const extension = sandbox('custom-binding');
    try {
      const project = extension.project;
      mkdirSync(join(project, 'src/extensions'), { recursive: true });
      const bindingBytes = 'export function legacyHook(input) { return input ?? null; }\n';
      writeFileSync(join(project, 'src/extensions/legacy_hook.ts'), bindingBytes);
      const bindingDigest = createHash('sha256').update(bindingBytes).digest('hex');
      const ownership = JSON.parse(read(`${wire}/planner/ownership.json`));
      ownership.modules[0].targets[0].extensions.push({
        symbol: 'legacy_hook',
        binding: 'src/extensions/legacy_hook.ts',
        contractDigest: `sha256:${bindingDigest}`,
      });
      writeFileSync(join(project, 'ownership.json'), JSON.stringify(ownership, null, 2) + '\n');
      const coverage = JSON.parse(read(`${wire}/planner/coverage.json`));
      coverage.extensions.push({
        symbol: 'legacy_hook',
        binding: 'src/extensions/legacy_hook.ts',
        contractDigest: `sha256:${bindingDigest}`,
        validated: true,
      });
      writeFileSync(join(project, 'coverage-bound.json'), JSON.stringify(coverage, null, 2) + '\n');
      const missingCoverage = JSON.parse(JSON.stringify(coverage));
      missingCoverage.extensions[0].binding = 'src/extensions/missing.ts';
      const missingOwnership = JSON.parse(JSON.stringify(ownership));
      missingOwnership.modules[0].targets[0].extensions[0].binding = 'src/extensions/missing.ts';
      writeFileSync(join(project, 'ownership-missing.json'), JSON.stringify(missingOwnership, null, 2) + '\n');
      writeFileSync(join(project, 'coverage-missing-binding.json'), JSON.stringify(missingCoverage, null, 2) + '\n');
      const unresolved = await invoke(project, [
        'plan', '--to', 'managed', '--ownership', 'ownership-missing.json', '--coverage', 'coverage-missing-binding.json',
        '--module', 'planner', '--target', 'node-typescript', '--input', 'model/planner.model.json',
      ], 'invalid');
      assert.equal(unresolved.reasonCodes[0], 'managed.extension-unresolved');
      assert.equal(unresolved.diagnostics[0].data.reason, 'missing');
      const built = await plan(project, 'coverage-bound.json');
      writeFileSync(join(project, 'plan-bound.json'), JSON.stringify(built, null, 2) + '\n');
      const coverageBound = JSON.parse(read(`${wire}/planner/coverage.json`));
      coverageBound.extensions.push({
        symbol: 'legacy_hook',
        binding: 'src/extensions/legacy_hook.ts',
        contractDigest: `sha256:${bindingDigest}`,
        validated: true,
      });
      const canonical = (value) => JSON.stringify(Object.fromEntries(Object.entries(value).sort()));
      const testDigestOf = (scenario, ofPlan = built) => {
        const stem = scenario.replace('planner.', '').replaceAll('_', '-');
        const output = ofPlan.outputs.find((row) => row.path === `apps/planner/gen/test/${stem}.test.ts`);
        assert.ok(output, `planned test for ${scenario}`);
        return output.afterDigest.state === 'known' ? output.afterDigest.value : output.afterDigest;
      };
      const executionEvidence = {
        schemaVersion: 'lekalo/managed-equivalence/v0.8.0',
        identity: 'dev.lekalo.managed-equivalence@0.8.0',
        module: 'planner',
        target: 'node-typescript',
        implementationDigest: plannedImplementationDigest(built),
        referenceDigest: { state: 'absent' },
        scenarios: coverageBound.requirements.map((requirement) => ({
          scenario: requirement.id,
          digest: testDigestOf(requirement.id),
          verdict: 'match',
        })),
        execution: coverageBound.requirements.map((requirement) => ({
          scenario: requirement.id,
          observed: sha256(canonical(requirement.sample.value.output)),
        })),
        gaps: [],
        verdict: 'match',
      };
      writeFileSync(join(project, 'execution-wrong-inventory.json'), JSON.stringify({
        ...executionEvidence, implementationDigest: sha256('earlier implementation'),
      }));
      const wrongRun = await invoke(project, ['apply', '--plan', 'plan-bound.json', '--coverage', 'coverage-bound.json', '--ownership', 'ownership.json',
        '--confirm', built.planDigest, '--execution', 'execution-wrong-inventory.json'], 'invalid');
      assert.equal(wrongRun.diagnostics[0].data.reason, 'execution-implementation');
      assert(!existsSync(join(project, '.lekalo/generated/manifests/managed/current')));
      writeFileSync(join(project, 'execution-bound.json'), JSON.stringify(executionEvidence, null, 2) + '\n');
      await invoke(project, ['apply', '--plan', 'plan-bound.json', '--coverage', 'coverage-bound.json', '--ownership', 'ownership.json', '--confirm', built.planDigest, '--dry-run'], 'valid');
      const ungated = await invoke(project, ['apply', '--plan', 'plan-bound.json', '--coverage', 'coverage-bound.json', '--ownership', 'ownership.json', '--confirm', built.planDigest], 'invalid');
      assert.equal(ungated.diagnostics[0].data.reason, 'execution-evidence-missing', 'the bound generation never commits without execution evidence');
      const stripped = structuredClone(built);
      stripped.extensions = [];
      delete stripped.planDigest;
      const ordered = (v) => Array.isArray(v) ? v.map(ordered) : v && typeof v === 'object'
        ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, ordered(v[key])])) : v;
      stripped.planDigest = sha256(JSON.stringify(ordered(stripped)));
      writeFileSync(join(project, 'plan-stripped.json'), JSON.stringify(stripped));
      for (const extra of [[], ['--execution', 'execution-bound.json'], ['--dry-run']]) {
        const before = snapshot(project);
        const refused = await invoke(project, ['apply', '--plan', 'plan-stripped.json', '--coverage', 'coverage-bound.json', '--ownership', 'ownership.json', '--confirm', stripped.planDigest, ...extra], 'invalid');
        assert.equal(refused.diagnostics[0].id, 'managed.plan-stale');
        assert.equal(refused.diagnostics[0].data.path, 'extensions');
        assertSameTree(before, snapshot(project), 'stripped bound plan has zero writes');
      }
      const lying = JSON.parse(JSON.stringify(executionEvidence));
      lying.execution[0].observed = sha256('never observed');
      writeFileSync(join(project, 'execution-lying.json'), JSON.stringify(lying, null, 2) + '\n');
      await invoke(project, ['apply', '--plan', 'plan-bound.json', '--coverage', 'coverage-bound.json', '--ownership', 'ownership.json', '--confirm', built.planDigest, '--execution', 'execution-lying.json'], 'invalid');
      await invoke(project, ['apply', '--plan', 'plan-bound.json', '--coverage', 'coverage-bound.json', '--ownership', 'ownership.json', '--confirm', built.planDigest, '--execution', 'execution-bound.json'], 'valid');
      const test = readFileSync(join(project, 'apps/planner/gen/test/focus-task.test.ts'), 'utf8');
      assert.ok(test.includes('src/extensions/legacy_hook.ts'), 'the generated test imports the bound implementation');
      assert.ok(test.includes('legacyHook({})'), 'the generated test invokes the binding');
      await execFileAsync(process.execPath, [join(project, 'apps/planner/gen/test/focus-task.test.ts')], { timeout: 60000, windowsHide: true });
      const rebuilt = await plan(project, 'coverage-bound.json');
      writeFileSync(join(project, 'plan-rebound.json'), JSON.stringify(rebuilt, null, 2) + '\n');
      const reboundEvidence = JSON.parse(JSON.stringify(executionEvidence));
      for (const row of reboundEvidence.scenarios) {
        row.digest = testDigestOf(row.scenario, rebuilt);
      }
      writeFileSync(join(project, 'execution-rebound.json'), JSON.stringify(reboundEvidence, null, 2) + '\n');
      await apply(project, 'valid', 'plan-rebound.json', 'coverage-bound.json', 'execution-rebound.json');
      assert.equal(readFileSync(join(project, 'src/extensions/legacy_hook.ts'), 'utf8'), bindingBytes, 'custom source is preserved');
    } finally {
      rmSync(extension.directory, { recursive: true, force: true });
    }
  },

  // ---- 17b. Bound match is explicitly caller-attested, not machine-observed.
  async () => {
    const { directory, project } = sandbox('attestation-boundary');
    try {
      const binding = 'export function legacyHook(input) { throw new Error("attestation-canary"); }\n';
      mkdirSync(join(project, 'src/extensions'), { recursive: true });
      writeFileSync(join(project, 'src/extensions/legacy_hook.ts'), binding);
      const extension = { symbol: 'legacy_hook', binding: 'src/extensions/legacy_hook.ts', contractDigest: sha256(binding) };
      const ownership = JSON.parse(read(`${wire}/planner/ownership.json`));
      ownership.modules[0].targets[0].extensions = [extension];
      const coverage = JSON.parse(read(`${wire}/planner/coverage.json`));
      coverage.extensions = [{ ...extension, validated: true }];
      writeFileSync(join(project, 'ownership.json'), JSON.stringify(ownership));
      writeFileSync(join(project, 'coverage.json'), JSON.stringify(coverage));
      const built = await plan(project);
      const ordered = (v) => Array.isArray(v) ? v.map(ordered) : v && typeof v === 'object'
        ? Object.fromEntries(Object.keys(v).sort().map((key) => [key, ordered(v[key])])) : v;
      const evidence = {
        schemaVersion: `lekalo/managed-equivalence/v${version}`,
        identity: `dev.lekalo.managed-equivalence@${version}`,
        module: 'planner', target: 'node-typescript', implementationDigest: plannedImplementationDigest(built),
        referenceDigest: { state: 'absent' }, verdict: 'match', gaps: [],
        scenarios: coverage.requirements.map((requirement) => ({
          scenario: requirement.id, verdict: 'match',
          digest: built.outputs.find((output) => output.path.endsWith(`/${requirement.id.replace('planner.', '').replaceAll('_', '-')}.test.ts`)).afterDigest.value,
        })),
        execution: coverage.requirements.map((requirement) => ({ scenario: requirement.id, observed: sha256(JSON.stringify(ordered(requirement.sample.value.output))) })),
      };
      writeFileSync(join(project, 'execution.json'), JSON.stringify(evidence));
      await apply(project, 'valid', 'plan.json', 'coverage.json', 'execution.json');
      const native = await spawnAsync(process.execPath, [join(project, 'apps/planner/gen/test/focus-task.test.ts')], { cwd: project, timeout: 60000 });
      assert.equal(native.status, 1, 'independent native run exposes the false attestation');
      assert.match(native.stderr, /attestation-canary/);
      const home = join(project, '.lekalo/generated/manifests/managed');
      const generation = readFileSync(join(home, 'current'), 'utf8').trim();
      const record = JSON.parse(readFileSync(join(home, 'objects', generation.slice(7)), 'utf8'));
      evidence.implementationDigest = sha256(record.outputs.filter((o) => ['implementation', 'test'].includes(o.role)).flatMap((o) => [o.path, sha256(readFileSync(join(project, o.path)))]).join('\n'));
      evidence.referenceDigest = record.outputs[0].afterRef;
      writeFileSync(join(project, 'equivalence-attested.json'), JSON.stringify(evidence));
      const receipt = await invoke(project, ['equivalence', '--evidence', 'equivalence-attested.json'], 'valid');
      assert.equal(receipt.managed.verdict, 'match');
      assert.equal(receipt.managed.evidenceBasis, 'caller-attested', 'never certify this as machine-observed');
      const doc = read('docs/managed-mode.md');
      assert.match(doc, /caller-supplied native-run/);
      assert.match(doc, /does\s+\*\*not\*\* launch the tests/);
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  },
];

await runPool(tasks, CONCURRENCY);
console.log(JSON.stringify({ ok: true, gate: 'test-managed-cli', invocations: exits }));
