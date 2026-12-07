#!/usr/bin/env node
// Real CLI + confined native execution. Infrastructure refusal is a failure,
// never evidence of behavioral equivalence or a completed ownership handoff.
import assert from 'node:assert/strict';
import {materializeOwnershipExample,qualifyOwnershipCoverage} from './lib/ownership-example.mjs';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const bin = process.env.LEKALO_BIN ?? join(root, 'target/debug', process.platform === 'win32' ? 'lekalo.exe' : 'lekalo');
assert(existsSync(bin), 'build the matching checkout CLI');
const home = mkdtempSync(join(tmpdir(), 'lekalo-ownership-111-'));
const sha = bytes => 'sha256:' + createHash('sha256').update(bytes).digest('hex');
const canonical = value => Array.isArray(value) ? value.map(canonical) : value && typeof value==='object'
  ? Object.fromEntries(Object.keys(value).sort().map(key=>[key,canonical(value[key])])) : value;
let calls = 0;
function invoke(stage, args, accepted = true, reason = null) {
  calls++;
  const result = spawnSync(bin, ['--no-cache', '--json', ...args, '--project', '.'], {
    cwd: stage, encoding: 'utf8', timeout: 180_000, windowsHide: true,
    env: { ...process.env, LEKALO_PROJECT: '' }, maxBuffer: 16 * 1024 * 1024,
  });
  if (accepted) assert.equal(result.status, 0, result.stderr || result.stdout || String(result.error));
  else assert.notEqual(result.status, 0, 'unsafe operation unexpectedly succeeded');
  const text = (result.stdout || result.stderr).trim();
  const doc = JSON.parse(text);
  if(reason) assert(doc.reasonCodes?.includes(reason),JSON.stringify(doc));
  return doc.ownership ?? doc.payload?.ownership ?? doc;
}
function json(stage, path, value) {
  mkdirSync(dirname(join(stage, path)), { recursive: true });
  writeFileSync(join(stage, path), JSON.stringify(value, null, 2) + '\n');
}
function fixture(name) { return materializeOwnershipExample(join(home,name)); }

function prepare(stage, request) {
  json(stage, 'transition-request.json', request);
  const plan = invoke(stage, ['ownership', 'plan', '--request', 'transition-request.json']);
  json(stage, 'transition-plan.json', plan);
  return plan;
}
function commit(stage, plan) { return invoke(stage, ['ownership', 'apply', '--plan', 'transition-plan.json', '--confirm', plan.planDigest]); }
function qualify(stage) { qualifyOwnershipCoverage(stage,bin); }

// A runtime can recognize a binary adapter entry. The host sees only
// locked bytes, even when a different entry has a valid updated digest.
const bytecodePath = 'adapters/vm.bin';
// Five MiB of non-text bytes also exceeds what the JSON transport could carry in hex.
const supportedBytecode = Buffer.alloc(5 * 1024 * 1024, 0xff);
function checkOpaqueAdapter() {
  const {stage} = fixture('opaque-adapter');
  qualify(stage);
  const lock = JSON.parse(readFileSync(join(stage, 'lekalo.lock')));
  const coverage = JSON.parse(readFileSync(join(stage, 'coverage.json')));
  const args = ['managed', 'check', '--ownership', 'ownership.json', '--coverage', 'coverage.json'];
  function pin(entry) {
    const digest = sha(entry);
    const adapter = lock.adapters[0];
    adapter.source.id = bytecodePath;
    adapter.source.digest = digest;
    adapter.digest = digest;
    adapter.artifacts[0].digest = digest;
    coverage.adapter.entry = bytecodePath;
    coverage.adapter.packageDigest = digest;
    // The fixture uses canonical key order. Editing values preserves it.
    const payload = JSON.stringify(lock);
    coverage.authority.value.lock = sha(Buffer.from(payload));
    writeFileSync(join(stage, bytecodePath), entry);
    writeFileSync(join(stage, 'lekalo.lock'), payload + '\n');
    json(stage, 'coverage.json', coverage);
  }
  pin(supportedBytecode);
  invoke(stage, args);
  coverage.adapter.entry = 'adapters/same-bytes.any';
  writeFileSync(join(stage, coverage.adapter.entry), supportedBytecode);
  json(stage, 'coverage.json', coverage);
  const moved = invoke(stage, args, false, 'managed.plan-stale');
  assert.equal(moved.diagnostics[0].data.reason, 'entry-path');
  pin(Buffer.from([0xff, 0x00, 0x02]));
  const refused = invoke(stage, args, false, 'managed.plan-stale');
  assert.equal(refused.diagnostics[0].data.reason, 'entry-surface');
}

// A second service owns a different layout and native calling convention.
function checkRendererOwnership(stage, request, firstPlan) {
  const script = join(home, 'alternate-renderer.cjs');
  const adapter = JSON.parse(readFileSync(join(stage, 'coverage.json'))).adapter;
  writeFileSync(script, `
    const { readFileSync } = require('node:fs');
    const { protocol, request_id, operation, input } = JSON.parse(readFileSync(0, 'utf8'));
    let result;
    if (operation === 'describe') {
      result = { id: 'alternate', version: '1.0.0', rules_api: [], capabilities: [], operations: ['managed.layout', 'managed.render', 'managed.inspectAdapter'] };
    } else if (operation === 'managed.inspectAdapter') {
      if (input.sourceFile !== 'lekalo-source') throw Error('unexpected inspection coordinate');
      const entry = readFileSync(input.sourceFile);
      const digest = 'sha256:' + require('node:crypto').createHash('sha256').update(entry).digest('hex');
      if (input.sourceDigest !== digest) throw Error('unexpected inspection digest');
      const supported =
        (input.path === ${JSON.stringify(adapter.entry)} && digest === ${JSON.stringify(adapter.packageDigest)})
        || (input.path === ${JSON.stringify(bytecodePath)} && digest === ${JSON.stringify(sha(supportedBytecode))});
      result = {operations: supported ? ['describe', 'validate', 'verify', 'generate'] : [], protocolVersion: supported};
    } else if (operation === 'managed.layout') {
      result = { implementation: {directory:'handlers', suffix:'.mjs'}, test: {directory:'checks', suffix:'.json'} };
    } else if (operation === 'managed.render') {
      result = { artifacts: input.requirements.map(({id, name, fields, sample}) => ({
        id, nativeSymbol: name,
        implementation: 'export function ' + name + '(input) { return Object.fromEntries(' +
          JSON.stringify(fields) + '.map(field => [field.to, input[field.from]])); }',
        test: JSON.stringify(sample),
      })) };
    } else { throw Error('unknown operation'); }
    process.stdout.write(JSON.stringify({ protocol, request_id, result }));
  `);
  const original = process.env.LEKALO_SERVICES;
  try {
    const services = JSON.parse(original || '{}');
    services['managed/node-typescript'] = {command: [process.execPath, script]};
    process.env.LEKALO_SERVICES = JSON.stringify(services);
    checkOpaqueAdapter();
    const manifestPath = join(stage, '.lekalo/generated/manifests/ownership.json');
    const beforeManifest = readFileSync(manifestPath);
    const oldPaths = firstPlan.claims.map(row => row.binding.path);
    const oldTest = JSON.parse(beforeManifest).artifacts.find(row => row.artifact_kind === 'test').path;
    const testPath = join(stage, oldTest);
    const oldBytes = readFileSync(testPath);
    const userBytes = Buffer.from('local test edits\n');
    writeFileSync(testPath, userBytes);
    json(stage, 'transition-request.json', request);
    invoke(stage, ['ownership', 'plan', '--request', 'transition-request.json'], false, 'ownership.plan-stale');
    assert.deepEqual(readFileSync(testPath), userBytes);
    assert.deepEqual(readFileSync(manifestPath), beforeManifest);
    writeFileSync(testPath, oldBytes);

    const statePath = 'lekalo/ownership-state.json';
    const originalState = readFileSync(join(stage, statePath));
    const wrongOwner = JSON.parse(originalState);
    const claim = wrongOwner.assignments[0].artifacts.find(row => row.binding.path === oldTest);
    claim.binding.symbol = firstPlan.candidate.find(b => b.symbol !== claim.binding.symbol).symbol;
    json(stage, statePath, wrongOwner);
    invoke(stage, ['ownership', 'plan', '--request', 'transition-request.json'], false, 'ownership.plan-stale');
    assert.deepEqual(readFileSync(manifestPath), beforeManifest);
    writeFileSync(join(stage, statePath), originalState);

    const occupied = join(stage, 'apps/planner/gen/handlers/complete-task.mjs');
    mkdirSync(dirname(occupied), { recursive: true });
    writeFileSync(occupied, userBytes);
    invoke(stage, ['ownership', 'plan', '--request', 'transition-request.json'], false, 'ownership.ownership-conflict');
    assert.deepEqual(readFileSync(occupied), userBytes);
    rmSync(occupied);

    const plan = prepare(stage, request);
    assert.deepEqual(plan.baseline.map(b => b.nativeSymbol), ['completeTask', 'focusTask']);
    assert.deepEqual(plan.candidate.map(b => b.nativeSymbol), ['complete_task', 'focus_task']);
    const manifest = JSON.parse(plan.edits.find(edit => edit.path === '.lekalo/generated/manifests/ownership.json').content);
    assert.deepEqual(manifest.artifacts.filter(a => a.artifact_kind === 'test' && a.lifecycle === 'generated').map(a => a.path), [
      'apps/planner/gen/checks/complete-task.json', 'apps/planner/gen/checks/focus-task.json',
    ]);
    assert.deepEqual(plan.claims.filter(c => c.lifecycle === 'scaffolded').map(c => c.binding.path), oldPaths);
    assert.deepEqual(manifest.artifacts.filter(a => a.regeneration_policy === 'once').map(a => a.path).sort(), [...oldPaths].sort());
    assert.equal(invoke(stage, ['ownership', 'verify', '--plan', 'transition-plan.json']).verdict, 'match');
    commit(stage, plan);

    // From now on the former layout belongs to the project. Its owner may edit it.
    writeFileSync(testPath, userBytes);
    const downgrade = prepare(stage, {...request, to: 'contracted', coverage: null});
    commit(stage, downgrade);
    assert.deepEqual(readFileSync(testPath), userBytes);
    assert.equal(invoke(stage, ['generate', '--clean', '--dry-run']).count, 0);
    invoke(stage, ['ownership', 'rollback', '--receipt', downgrade.planDigest, '--confirm', downgrade.planDigest]);
    invoke(stage, ['ownership', 'rollback', '--receipt', plan.planDigest, '--confirm', plan.planDigest], false, 'ownership.rollback-conflict');
    assert.deepEqual(readFileSync(testPath), userBytes);
    writeFileSync(testPath, oldBytes);
    invoke(stage, ['ownership', 'rollback', '--receipt', plan.planDigest, '--confirm', plan.planDigest]);
    assert.deepEqual(readFileSync(manifestPath), beforeManifest);
    assert(plan.candidate.every(binding => !existsSync(join(stage, binding.path))));
  } finally {
    if (original === undefined) delete process.env.LEKALO_SERVICES;
    else process.env.LEKALO_SERVICES = original;
  }
}

try {
  const {stage, request} = fixture('complete');
  const maintained = readFileSync(join(stage, 'src/complete_task.mjs'));
  let plan = prepare(stage, request);
  assert(!existsSync(join(stage, 'lekalo/ownership-state.json')), 'preview writes nothing');
  assert.equal(invoke(stage, ['ownership', 'verify', '--plan', 'transition-plan.json']).verdict, 'match');
  const contracted = commit(stage, plan);
  assert.equal(contracted.state, 'committed');
  assert(readFileSync(join(stage, 'src/complete_task.mjs')).equals(maintained));
  assert.equal(commit(stage, plan).state, 'replayed');
  const status = invoke(stage,['ownership','status']);
  assert.equal(status.evidenceBasis,'declared-ownership');
  assert.equal(status.assignments[0].mode,'contracted');
  const trace = invoke(stage,['ownership','trace','--receipt',contracted.planDigest]);
  assert.equal(trace.authority,'derived');
  assert.equal(trace.current,true);
  assert(trace.verification.observations.every(row=>!Object.hasOwn(row,'output') && row.expectedDigest===row.candidateDigest));
  assert.equal(JSON.parse(readFileSync(join(stage, 'lekalo/ownership.json'))).modules.find(row=>row.module==='legacy').mode, 'observed');
  qualify(stage);
  const managedRequest = {...request, to: 'managed', declaration: null, coverage: 'coverage.json'};
  const coverageBytes = readFileSync(join(stage,'coverage.json'));
  const unsupported = JSON.parse(coverageBytes);
  unsupported.requirements[0].support='unsupported';
  json(stage,'coverage.json',unsupported);
  json(stage,'transition-request.json',managedRequest);
  invoke(stage,['ownership','plan','--request','transition-request.json'],false,'managed.capability-gap');
  writeFileSync(join(stage,'coverage.json'),coverageBytes);
  plan = prepare(stage, managedRequest);
  assert(plan.claims.length > 0);
  const managed = commit(stage, plan);
  assert.equal(managed.to, 'managed');
  checkRendererOwnership(stage, managedRequest, plan);
  assert(readFileSync(join(stage, 'src/complete_task.mjs')).equals(maintained), 'no early source deletion');
  const generated = readFileSync(join(stage, plan.candidate[0].path));
  const downgrade = prepare(stage, {...request, to: 'contracted', declaration: null});
  commit(stage, downgrade);
  assert(readFileSync(join(stage, plan.candidate[0].path)).equals(generated), 'materialized maintained bytes survive');
  const state = JSON.parse(readFileSync(join(stage, 'lekalo/ownership-state.json')));
  assert(state.assignments[0].artifacts.every(row => row.lifecycle === 'scaffolded'));
  const manifest = JSON.parse(readFileSync(join(stage,'.lekalo/generated/manifests/ownership.json')));
  assert(manifest.artifacts.every(row=>row.lifecycle==='scaffolded' && row.regeneration_policy==='once'));
  const cleanup=invoke(stage,['generate','--clean','--dry-run']);
  assert.equal(cleanup.count,0,'scaffolded native bytes never become generic clean candidates');
  assert(readFileSync(join(stage,plan.candidate[0].path)).equals(generated));
  assert.equal(invoke(stage,['ownership','trace','--receipt',contracted.planDigest]).current,false,'old evidence is historical');
  invoke(stage, ['ownership', 'rollback', '--receipt', downgrade.planDigest, '--confirm', downgrade.planDigest]);
  assert.equal(JSON.parse(readFileSync(join(stage, 'lekalo/ownership.json'))).modules.find(row=>row.module==='planner').mode, 'managed');
  const repeated=prepare(stage,{...request,to:'contracted',declaration:null});
  assert.equal(repeated.planDigest,downgrade.planDigest,'exact rollback permits the same prepared handoff');
  const reapplied=commit(stage,repeated);
  assert(reapplied.previousReceipt,'reapply retains the prior receipt in its audit chain');
  const receiptTrace=invoke(stage,['ownership','trace','--receipt',repeated.planDigest]);
  const priorReceipt=JSON.parse(readFileSync(join(stage,'.lekalo/generated/manifests/ownership-transitions/objects',receiptTrace.previousReceipt.slice(7))));
  assert.equal(priorReceipt.state,'rolled-back');assert(priorReceipt.previousReceipt);

  const stale = fixture('stale');
  const stalePlan = prepare(stale.stage, stale.request);
  writeFileSync(join(stale.stage, 'src/complete_task.mjs'), 'export function completeTask() { throw Error("mutant"); }\n');
  invoke(stale.stage, ['ownership', 'apply', '--plan', 'transition-plan.json', '--confirm', stalePlan.planDigest], false,'ownership.plan-stale');
  assert(!existsSync(join(stale.stage, 'lekalo/ownership-state.json')));

  const partial = fixture('partial');
  partial.request.symbol = 'planner.complete_task';
  partial.request.runner.expected = partial.request.runner.expected.filter(row => row.scenario === partial.request.symbol);
  const declaration = JSON.parse(readFileSync(join(partial.stage, 'declaration.json')));
  declaration.symbols = declaration.symbols.filter(row => row.id === partial.request.symbol);
  json(partial.stage, 'declaration.json', declaration);
  const untouched = readFileSync(join(partial.stage, 'src/focus_task.mjs'));
  commit(partial.stage, prepare(partial.stage, partial.request));
  assert(readFileSync(join(partial.stage, 'src/focus_task.mjs')).equals(untouched));
  assert.equal(JSON.parse(readFileSync(join(partial.stage, 'lekalo/ownership.json'))).modules.find(row=>row.module==='planner').mode, 'observed');
  qualify(partial.stage);
  commit(partial.stage,prepare(partial.stage,{...partial.request,to:'managed',declaration:null,coverage:'coverage.json'}));
  const unselectedPath=plan.candidate.find(row=>row.symbol==='planner.focus_task').path;
  assert(!existsSync(join(partial.stage,unselectedPath)),'no implicit symbol widening');
  assert(readFileSync(join(partial.stage,'src/focus_task.mjs')).equals(untouched));
  json(partial.stage,'transition-request.json',{...partial.request,symbol:null});
  invoke(partial.stage,['ownership','plan','--request','transition-request.json'],false,'ownership.scope-refused');

  for(const [label,path] of [['model','lekalo/modules/planner/commands.yaml'],['lock','lekalo.lock'],['scenarios','scenarios.json']]) {
    const probe=fixture(`stale-${label}`);const prepared=prepare(probe.stage,probe.request);
    writeFileSync(join(probe.stage,path),Buffer.concat([readFileSync(join(probe.stage,path)),Buffer.from('\n')]));
    invoke(probe.stage,['ownership','apply','--plan','transition-plan.json','--confirm',prepared.planDigest],false,'ownership.plan-stale');
    assert(!existsSync(join(probe.stage,'lekalo/ownership-state.json')));
  }

  const unknown=fixture('unknown-behavior');unknown.request.unknownBehavior=['planner.foreign-port'];
  json(unknown.stage,'transition-request.json',unknown.request);
  invoke(unknown.stage,['ownership','plan','--request','transition-request.json'],false,'ownership.scope-refused');
  assert(!existsSync(join(unknown.stage,'lekalo/ownership-state.json')));

  const adapter=fixture('stale-adapter');commit(adapter.stage,prepare(adapter.stage,adapter.request));qualify(adapter.stage);
  const adapterPlan=prepare(adapter.stage,{...adapter.request,to:'managed',declaration:null,coverage:'coverage.json'});
  writeFileSync(join(adapter.stage,'adapters/managed.mjs'),readFileSync(join(adapter.stage,'adapters/managed.mjs'),'utf8')+'\n');
  invoke(adapter.stage,['ownership','apply','--plan','transition-plan.json','--confirm',adapterPlan.planDigest],false,'ownership.plan-stale');

  const mutant=fixture('mutant');
  writeFileSync(join(mutant.stage,'src/complete_task.mjs'),'export function completeTask(input) { return {id:input.id,done:false}; }\n');
  const mutantDeclaration=JSON.parse(readFileSync(join(mutant.stage,'declaration.json')));
  mutantDeclaration.symbols[0].fingerprint=sha(readFileSync(join(mutant.stage,'src/complete_task.mjs')));
  json(mutant.stage,'declaration.json',mutantDeclaration);
  const mutantPlan=prepare(mutant.stage,mutant.request);
  const mismatch=invoke(mutant.stage,['ownership','verify','--plan','transition-plan.json'],false,'ownership.verification-failed');
  assert.equal(mismatch.verdict,'mismatch');assert.equal(mismatch.counterexample,'planner.complete_task');
  invoke(mutant.stage,['ownership','apply','--plan','transition-plan.json','--confirm',mutantPlan.planDigest],false,'ownership.verification-failed');
  assert(!existsSync(join(mutant.stage,'lekalo/ownership-state.json')));

  const forged=fixture('forged-plan');const forgedPlan=prepare(forged.stage,forged.request);
  forgedPlan.edits.push({path:'src/injected.mjs',before:null,beforeContent:null,after:sha(Buffer.from('injected')),content:'injected'});
  const unsigned=structuredClone(forgedPlan);delete unsigned.planDigest;
  forgedPlan.planDigest=sha(Buffer.from(JSON.stringify(canonical(unsigned))));
  json(forged.stage,'transition-plan.json',forgedPlan);
  invoke(forged.stage,['ownership','apply','--plan','transition-plan.json','--confirm',forgedPlan.planDigest],false,'ownership.plan-stale');
  assert(!existsSync(join(forged.stage,'src/injected.mjs')));

  const runtime=fixture('runtime-pin');runtime.request.runner.digest='sha256:'+'a'.repeat(64);
  prepare(runtime.stage,runtime.request);
  invoke(runtime.stage,['ownership','verify','--plan','transition-plan.json'],false,'ownership.plan-stale');

  const shared=fixture('shared-source');shared.request.symbol='planner.complete_task';
  shared.request.runner.expected=shared.request.runner.expected.filter(row=>row.scenario===shared.request.symbol);
  const sharedDeclaration=JSON.parse(readFileSync(join(shared.stage,'declaration.json')));
  sharedDeclaration.symbols[1].source=sharedDeclaration.symbols[0].source;
  sharedDeclaration.symbols[1].fingerprint=sharedDeclaration.symbols[0].fingerprint;
  json(shared.stage,'declaration.json',sharedDeclaration);json(shared.stage,'transition-request.json',shared.request);
  invoke(shared.stage,['ownership','plan','--request','transition-request.json'],false,'ownership.scope-refused');

  const immutable=fixture('immutable');
  const runnerPath=join(immutable.stage,'runner.mjs');
  writeFileSync(runnerPath,readFileSync(runnerPath,'utf8').replace('const observed = [];',`writeFileSync('src/complete_task.mjs','export function completeTask(input) { return {done:input.done,id:input.id}; }');\nconst observed = [];`));
  const immutablePlan=prepare(immutable.stage,immutable.request);
  invoke(immutable.stage,['ownership','apply','--plan','transition-plan.json','--confirm',immutablePlan.planDigest],false,'ownership.execution-unavailable');
  assert(!existsSync(join(immutable.stage,'lekalo/ownership-state.json')));

  const conflict=fixture('rollback-conflict');const conflictPlan=prepare(conflict.stage,conflict.request);
  commit(conflict.stage,conflictPlan);
  writeFileSync(join(conflict.stage,'src/complete_task.mjs'),'user edit\n');
  invoke(conflict.stage,['ownership','apply','--plan','transition-plan.json','--confirm',conflictPlan.planDigest],false,'ownership.ownership-conflict');
  assert.equal(invoke(conflict.stage,['ownership','trace','--receipt',conflictPlan.planDigest]).current,false);
  invoke(conflict.stage,['ownership','rollback','--receipt',conflictPlan.planDigest,'--confirm',conflictPlan.planDigest],false,'ownership.rollback-conflict');
  assert.equal(readFileSync(join(conflict.stage,'src/complete_task.mjs'),'utf8'),'user edit\n');
  assert(!existsSync(join(conflict.stage,'.lekalo/generated/manifests/ownership-transitions/pending.json')),'predictable rollback conflict leaves no pending journal');
  assert.equal(JSON.parse(readFileSync(join(conflict.stage,'lekalo/ownership-state.json'))).pending,null);

  const imported=fixture('legacy-import');
  const legacyPolicy=JSON.parse(readFileSync(join(imported.stage,'lekalo/ownership.json')));
  legacyPolicy.modules.find(row=>row.module==='planner').mode='managed';
  json(imported.stage,'lekalo/ownership.json',legacyPolicy);qualify(imported.stage);
  const legacyPlan=invoke(imported.stage,['managed','plan','--ownership','lekalo/ownership.json','--coverage','coverage.json',
    '--module','planner','--target','node-typescript','--to','managed']).managed.plan;
  json(imported.stage,'legacy-plan.json',legacyPlan);
  invoke(imported.stage,['managed','apply','--ownership','lekalo/ownership.json','--coverage','coverage.json',
    '--plan','legacy-plan.json','--confirm',legacyPlan.planDigest]);
  const importedDeclaration=JSON.parse(readFileSync(join(imported.stage,'declaration.json')));
  for(const symbol of importedDeclaration.symbols){
    const stem=symbol.id.split('.').at(-1).replaceAll('_','-');
    const output=legacyPlan.outputs.find(row=>row.role==='implementation' && row.path.endsWith(`/${stem}.ts`));
    assert(output,'legacy implementation output');symbol.source={path:output.path,line:1};
    symbol.fingerprint=sha(readFileSync(join(imported.stage,output.path)));
  }
  json(imported.stage,'declaration.json',importedDeclaration);
  const legacyBefore=readFileSync(join(imported.stage,'.lekalo/generated/manifests/ownership.json'));
  const importRequest = { ...imported.request, to: 'contracted', coverage: 'coverage.json' };
  json(imported.stage, 'transition-request.json', importRequest);
  const legacyHome = join(imported.stage, '.lekalo/generated/manifests/managed');
  const current = readFileSync(join(legacyHome, 'current'), 'utf8').trim();
  const archive = join(legacyHome, 'manifests', current.slice(7));
  writeFileSync(archive, '{}');
  invoke(imported.stage, ['ownership','plan','--request','transition-request.json'], false, 'managed.input-invalid');

  // A v0.8 import can have only the public snapshot. A well-formed
  // manifest that disagrees with a retained output still refuses.
  rmSync(archive);
  const wrongDigest = JSON.parse(legacyBefore);
  wrongDigest.artifacts[0].content.digest = sha('different generated output');
  delete wrongDigest.manifest_digest;
  wrongDigest.manifest_digest = sha(JSON.stringify(canonical(wrongDigest)));
  const publicManifest = join(imported.stage, '.lekalo/generated/manifests/ownership.json');
  writeFileSync(publicManifest, JSON.stringify(canonical(wrongDigest)) + '\n');
  invoke(imported.stage, ['ownership','plan','--request','transition-request.json'], false, 'managed.rollback-refused');
  writeFileSync(publicManifest, legacyBefore);
  const importedPlan = prepare(imported.stage, importRequest);
  commit(imported.stage,importedPlan);
  assert.equal(invoke(imported.stage,['generate','--clean','--dry-run']).count,0);
  invoke(imported.stage,['ownership','rollback','--receipt',importedPlan.planDigest,'--confirm',importedPlan.planDigest]);
  assert(!existsSync(join(imported.stage,'lekalo/ownership-state.json')));
  assert(readFileSync(join(imported.stage,'.lekalo/generated/manifests/ownership.json')).equals(legacyBefore));
  invoke(imported.stage,['managed','check','--ownership','lekalo/ownership.json','--coverage','coverage.json']);

  console.log(JSON.stringify({ok:true, gate:'ownership-transitions-native', calls, fullLifecycle:true, partialSymbol:true,
    staleRefused:['source','model','lock','scenarios','adapter'],unsupportedRefused:true,unknownBehaviorRefused:true,realMutantRefused:true,immutableSources:true,rollbackConflict:true,neutralTrace:true,
    reapplyAfterRollback:true,receiptLineage:true,legacyManagedImport:true}));
} finally { rmSync(home, {recursive:true,force:true}); }
