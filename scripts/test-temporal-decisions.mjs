// Issues #212-#216 end-to-end acceptance and strict Ajv Draft 2020-12 contract
// tests for Temporal Business Decisions.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import test from 'node:test';

const cli = process.env.LEKALO_BIN ?? resolve('target/debug/lekalo');
const require = createRequire(import.meta.url);
const {default: Ajv2020} = require('ajv/dist/2020');

function makeAjv() {
  return new Ajv2020({strict: true, allErrors: true});
}

function loadSchema(name) {
  return JSON.parse(readFileSync(new URL(`../contracts/${name}`, import.meta.url), 'utf8'));
}

function runCli(args, expectedCode = 0) {
  const res = spawnSync(cli, ['--json', ...args], {
    encoding: 'utf8',
    timeout: 15000,
    maxBuffer: 2 * 1024 * 1024,
  });
  assert.equal(
    res.status,
    expectedCode,
    `lekalo ${args.join(' ')} exited ${res.status} (expected ${expectedCode})\nstdout: ${res.stdout}\nstderr: ${res.stderr}`,
  );
  return JSON.parse(res.stdout);
}

test('all four Temporal Decisions v1.3.8 schemas compile strictly under Ajv 2020-12 and validate fixtures', () => {
  const ajv = makeAjv();
  const setSchema = loadSchema('temporal-decision-set.schema.v1.3.8.json');
  const evalSchema = loadSchema('temporal-decision-evaluation.schema.v1.3.8.json');
  const snapSchema = loadSchema('temporal-decision-snapshot.schema.v1.3.8.json');
  const diffSchema = loadSchema('temporal-decision-diff.schema.v1.3.8.json');

  const validateSet = ajv.compile(setSchema);
  ajv.compile(evalSchema);
  ajv.compile(snapSchema);
  ajv.compile(diffSchema);

  const v1 = JSON.parse(readFileSync(resolve('tests/fixtures/temporal-decisions/vehicle-pricing-v2026-1.json'), 'utf8'));
  const v2 = JSON.parse(readFileSync(resolve('tests/fixtures/temporal-decisions/vehicle-pricing-v2026-2.json'), 'utf8'));
  assert.equal(validateSet(v1), true, JSON.stringify(validateSet.errors));
  assert.equal(validateSet(v2), true, JSON.stringify(validateSet.errors));

  // Closed schema rejects undeclared top-level properties
  assert.equal(validateSet({...v1, unreviewedExtra: true}), false);
});

test('E2E #213-#216: validate, evaluate boundaries/offsets/permutations/faults, snapshot/verify/replay, and behavioral diff', (t) => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-temporal-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));

  const ajv = makeAjv();
  const evalSchema = loadSchema('temporal-decision-evaluation.schema.v1.3.8.json');
  const snapSchema = loadSchema('temporal-decision-snapshot.schema.v1.3.8.json');
  const diffSchema = loadSchema('temporal-decision-diff.schema.v1.3.8.json');
  ajv.addSchema(evalSchema);
  ajv.addSchema(snapSchema);
  ajv.addSchema(diffSchema);
  const check = (ref, value) => {
    const ok = ajv.validate(ref, value);
    assert.equal(ok, true, `${ref}: ${JSON.stringify(ajv.errors)}`);
  };
  const validateEvalReport = (v) => { check(evalSchema.$id, v); return true; };
  const validateValReport = (v) => { check(`${evalSchema.$id}#/$defs/validationReport`, v); return true; };
  const validateSnapshot = (v) => { check(snapSchema.$id, v); return true; };
  const validateVerify = (v) => { check(`${snapSchema.$id}#/$defs/verifyReport`, v); return true; };
  const validateReplay = (v) => { check(`${snapSchema.$id}#/$defs/replayReport`, v); return true; };
  const validateDiff = (v) => { check(diffSchema.$id, v); return true; };

  const setV1 = resolve('tests/fixtures/temporal-decisions/vehicle-pricing-v2026-1.json');
  const setV2 = resolve('tests/fixtures/temporal-decisions/vehicle-pricing-v2026-2.json');
  const setInvalid = resolve('tests/fixtures/temporal-decisions/vehicle-pricing-invalid.json');
  const corpusPath = resolve('tests/fixtures/temporal-decisions/vehicle-pricing-corpus.json');

  // 1. Validate valid & invalid sets (#213, #214)
  const valOk = runCli(['temporal', 'validate', setV1], 0);
  assert.equal(validateValReport(valOk), true, JSON.stringify(validateValReport.errors));
  assert.equal(valOk.status, 'valid');
  assert.equal(valOk.coverageAnalysis.completeCoverageProven, true);

  const valBad = runCli(['temporal', 'validate', setInvalid], 1);
  assert.equal(validateValReport(valBad), true, JSON.stringify(validateValReport.errors));
  assert.equal(valBad.status, 'invalid');
  const badCodes = new Set(valBad.diagnostics.map((d) => d.code));
  assert.ok(badCodes.has('temporal.invalid-validity-interval'));
  assert.ok(badCodes.has('temporal.duplicate-rule-id'));
  assert.ok(badCodes.has('temporal.outcome-type-mismatch'));
  assert.ok(badCodes.has('temporal.default-coverage-missing'));

  // 2. Evaluate boundary instants + equivalent UTC offsets + shadowed fallback + outside-validity skip (#214)
  const inputPath = join(scratch, 'input-2026-ev.json');
  writeFileSync(
    inputPath,
    JSON.stringify({
      effectiveAt: '2026-01-01T02:00:00+02:00',
      executedAt: '2026-06-15T12:00:00Z',
      subject: {
        country: {kind: 'string', value: 'DE'},
        powertrain: {kind: 'string', value: 'ev'},
        customer_email: {kind: 'string', value: 'buyer@example.org'},
      },
      context: {
        channel: {kind: 'string', value: 'web'},
      },
    }),
  );

  const evalOffset = runCli(['temporal', 'evaluate', setV1, '--input', inputPath], 0);
  assert.equal(validateEvalReport(evalOffset), true, JSON.stringify(validateEvalReport.errors));
  assert.equal(evalOffset.timing.effectiveAt, '2026-01-01T00:00:00Z');
  assert.equal(evalOffset.timing.executedAt, '2026-06-15T12:00:00Z');
  assert.equal(evalOffset.resolution.status, 'winner');
  assert.equal(evalOffset.resolution.winnerRuleId, 'pricing.ev_2026');
  assert.deepEqual(evalOffset.resolution.outcome, {kind: 'money', value: {amount: '360.00', currency: 'EUR'}});

  const ev2025 = evalOffset.candidates.find((c) => c.ruleId === 'pricing.ev_2025');
  assert.equal(ev2025.evaluated, false);
  assert.equal(ev2025.applicability, 'outside-validity');
  assert.equal(ev2025.role, 'outside-validity');

  const deStd = evalOffset.candidates.find((c) => c.ruleId === 'pricing.de_standard');
  assert.equal(deStd.evaluated, true);
  assert.equal(deStd.applicability, 'applicable');
  assert.equal(deStd.role, 'shadowed');

  // Equivalent instant with -05:00 offset produces identical resolution & candidates
  const evalMinus5 = runCli(
    ['temporal', 'evaluate', setV1, '--input', inputPath, '--effective-at', '2025-12-31T19:00:00-05:00'],
    0,
  );
  assert.deepEqual(evalMinus5.resolution, evalOffset.resolution);
  assert.deepEqual(evalMinus5.candidates, evalOffset.candidates);

  // Operational fault never degrades to does-not-apply or silently activates fallback
  const faultInput = join(scratch, 'input-fault.json');
  writeFileSync(
    faultInput,
    JSON.stringify({
      effectiveAt: '2026-06-01T00:00:00Z',
      executedAt: '2026-06-15T12:00:00Z',
      subject: {
        country: {kind: 'string', value: 'DE'},
        powertrain: {kind: 'string', value: 'ev'},
      },
      context: {},
      operationalFaults: {
        'pricing.ev_2026': 'simulated pricing service timeout',
      },
    }),
  );
  const evalFault = runCli(['temporal', 'evaluate', setV1, '--input', faultInput], 1);
  assert.equal(validateEvalReport(evalFault), true, JSON.stringify(validateEvalReport.errors));
  assert.equal(evalFault.resolution.status, 'operational-error');
  assert.equal(evalFault.resolution.winnerRuleId, null);
  assert.equal(evalFault.resolution.outcomePresent, false);

  // 3. Snapshots, privacy projection, verify, tampered verify, replay-material-missing & reproduced/diverged (#215)
  const snapEvidencePath = join(scratch, 'snap-evidence.json');
  const snapEvidence = runCli(
    [
      'temporal',
      'snapshot',
      setV1,
      '--input',
      inputPath,
      '--record-kind',
      'invoice',
      '--record-id',
      'INV-2026-001',
      '--association',
      'issued-price',
      '--output',
      snapEvidencePath,
    ],
    0,
  );
  assert.equal(validateSnapshot(snapEvidence), true, JSON.stringify(validateSnapshot.errors));
  assert.equal(snapEvidence.replayMaterial, null);
  assert.equal(snapEvidence.persistenceBoundary.atomicityRequired, true);
  assert.equal(snapEvidence.persistenceBoundary.canonicalModelUnmodified, true);
  assert.equal('customer_email' in snapEvidence.inputFactProjection.projectedFacts.subject, false);
  assert.ok(snapEvidence.inputFactProjection.omittedFields.includes('subject.customer_email'));

  const verOk = runCli(['temporal', 'snapshot-verify', snapEvidencePath], 0);
  assert.equal(validateVerify(verOk), true, JSON.stringify(validateVerify.errors));
  assert.equal(verOk.valid, true);
  assert.equal(verOk.hasCompleteReplayMaterial, false);

  // Replay without replayMaterial fails closed (exit 1, status replay-material-missing)
  const repMissing = runCli(['temporal', 'replay', setV1, '--snapshot', snapEvidencePath], 1);
  assert.equal(validateReplay(repMissing), true, JSON.stringify(validateReplay.errors));
  assert.equal(repMissing.status, 'replay-material-missing');

  // Normal replay material follows the projection, so excluded facts cannot
  // leak into frozenInputs or be misrepresented as a complete replay.
  const partialPath = join(scratch, 'snap-partial.json');
  const snapshotArgs = ['temporal', 'snapshot', setV1, '--input', inputPath,
    '--record-kind', 'invoice', '--record-id', 'INV-2026-001', '--include-replay-material'];
  const partial = runCli([...snapshotArgs, '--output', partialPath], 0);
  assert.equal(validateSnapshot(partial), true);
  assert.equal(partial.replayMaterial.completeness, 'partial');
  assert.equal('customer_email' in partial.replayMaterial.frozenInputs.subject, false);
  assert.equal(JSON.stringify(partial).includes('buyer@example.org'), false);
  assert.equal(runCli(['temporal', 'replay', setV1, '--snapshot', partialPath], 1).status,
    'replay-material-missing');
  assert.equal(runCli(['temporal', 'snapshot-verify', partialPath], 0).hasCompleteReplayMaterial, false);

  // The explicitly private option requires a private retention policy and a
  // new file; it cannot spill raw replay facts onto JSON stdout.
  const privatePath = join(scratch, 'snap-private.json');
  const privateArgs = [...snapshotArgs, '--include-private-replay-material', '--output', privatePath];
  const noPolicy = spawnSync(cli, privateArgs, {encoding: 'utf8'});
  assert.equal(noPolicy.status, 1);
  const privatePolicyArgs = [...privateArgs, '--retention-policy', 'private-invoice-fixture'];
  const noJson = spawnSync(cli, ['--json', ...privatePolicyArgs], {encoding: 'utf8'});
  assert.equal(noJson.status, 1);
  assert.equal(noJson.stdout.includes('buyer@example.org'), false);
  const privateResult = spawnSync(cli, privatePolicyArgs, {encoding: 'utf8'});
  assert.equal(privateResult.status, 0, privateResult.stderr);
  assert.equal(privateResult.stdout.includes('buyer@example.org'), false);
  const privateSnapshot = JSON.parse(readFileSync(privatePath, 'utf8'));
  assert.equal(validateSnapshot(privateSnapshot), true);
  assert.equal(privateSnapshot.replayMaterial.completeness, 'complete');
  assert.equal(privateSnapshot.replayMaterial.frozenInputs.subject.customer_email.value, 'buyer@example.org');
  assert.equal('customer_email' in privateSnapshot.inputFactProjection.projectedFacts.subject, false);
  assert.equal(runCli(['temporal', 'replay', setV1, '--snapshot', privatePath], 0).status, 'reproduced');
  const overwrite = spawnSync(cli, privatePolicyArgs, {encoding: 'utf8'});
  assert.equal(overwrite.status, 1);
  assert.deepEqual(JSON.parse(readFileSync(privatePath, 'utf8')), privateSnapshot);

  // Complete replay with only allowlisted non-private data needs no private flag.
  const cleanInputPath = join(scratch, 'input-clean.json');
  const cleanInput = JSON.parse(readFileSync(inputPath, 'utf8'));
  delete cleanInput.subject.customer_email;
  writeFileSync(cleanInputPath, JSON.stringify(cleanInput));

  // Snapshot WITH replayMaterial reproduces against v1 and diverges cleanly against v2
  const snapReplayPath = join(scratch, 'snap-replay.json');
  const snapReplay = runCli(
    [
      'temporal',
      'snapshot',
      setV1,
      '--input',
      cleanInputPath,
      '--record-kind',
      'invoice',
      '--record-id',
      'INV-2026-001',
      '--include-replay-material',
      '--output',
      snapReplayPath,
    ],
    0,
  );
  assert.equal(validateSnapshot(snapReplay), true, JSON.stringify(validateSnapshot.errors));
  const repReproduced = runCli(['temporal', 'replay', setV1, '--snapshot', snapReplayPath], 0);
  assert.equal(validateReplay(repReproduced), true, JSON.stringify(validateReplay.errors));
  assert.equal(repReproduced.status, 'reproduced');
  assert.equal(repReproduced.decisionSetDigestMatch, true);

  const revisedPath = join(scratch, 'same-decision-new-revision.json');
  const revised = JSON.parse(readFileSync(setV1, 'utf8'));
  revised.implementationRevision += '-revised';
  writeFileSync(revisedPath, JSON.stringify(revised));
  const recalc = runCli(['temporal', 'replay', revisedPath, '--snapshot', snapReplayPath], 1);
  assert.equal(validateReplay(recalc), true);
  assert.equal(recalc.status, 'diverged');
  assert.equal(recalc.decisionSetDigestMatch, false);
  assert.equal(recalc.outcomeMatched, true);
  assert.equal(recalc.explanationMatched, true);

  const repDiverged = runCli(['temporal', 'replay', setV2, '--snapshot', snapReplayPath], 1);
  assert.equal(validateReplay(repDiverged), true, JSON.stringify(validateReplay.errors));
  assert.equal(repDiverged.status, 'diverged');
  assert.equal(repDiverged.decisionSetDigestMatch, false);
  assert.equal(repDiverged.outcomeMatched, false);

  // Tampered snapshot fails verification
  const tamperedPath = join(scratch, 'snap-tampered.json');
  const tampered = structuredClone(snapReplay);
  tampered.decisionEvidence.resolution.reason = 'Tampered invoice price explanation';
  writeFileSync(tamperedPath, JSON.stringify(tampered, null, 2));
  const verTampered = runCli(['temporal', 'snapshot-verify', tamperedPath], 1);
  assert.equal(validateVerify(verTampered), true, JSON.stringify(validateVerify.errors));
  assert.equal(verTampered.valid, false);

  // 4. Structural & behavioral diff over frozen scenario corpus (#216)
  const diff = runCli(['temporal', 'diff', setV1, setV2, '--corpus', corpusPath], 0);
  assert.equal(validateDiff(diff), true, JSON.stringify(validateDiff.errors));
  assert.equal(diff.structuralDiff.changed, true);
  assert.deepEqual(diff.structuralDiff.rulesAdded, ['pricing.fr_parity']);
  assert.equal(diff.behavioralDiff.verdict, 'behavior-changed');
  assert.equal(diff.scopeAndLimits.testedCorpusOnly, true);
  assert.equal(diff.scopeAndLimits.universalEquivalenceClaimed, false);

  const byCase = Object.fromEntries(diff.behavioralDiff.cases.map((c) => [c.caseId, c]));
  assert.equal(byCase['de-ev-2025-historical'].classification, 'unchanged');
  assert.equal(byCase['es-ice-2024-unaffected-fallback'].classification, 'unchanged');
  assert.equal(byCase['de-ev-2026-boundary-offset'].classification, 'outcome-changed');
  assert.equal(byCase['de-ice-2026-reason-only'].classification, 'reason-changed-same-winner');
  assert.equal(byCase['fr-ice-2026-winner-same-outcome'].classification, 'winner-changed-same-outcome');
  // Counterexample must remain privacy-safe (no customer_email!)
  assert.equal(byCase['de-ev-2026-boundary-offset'].counterexample.privacySafe, true);
  assert.equal(
    'customer_email' in byCase['de-ev-2026-boundary-offset'].counterexample.projectedFacts.subject,
    false,
  );
  assert.ok(
    byCase['de-ev-2026-boundary-offset'].counterexample.omittedFields.includes('subject.customer_email'),
  );
});
