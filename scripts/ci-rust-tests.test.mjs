import assert from 'node:assert/strict';
import test from 'node:test';
import { buildGroups, checkCoverage, listedCases, parseOptions, runGroups, selectGroups } from './ci-rust-tests.mjs';

const target = (name, kind, options = {}) => ({ name, kind: [kind], test: kind !== 'example', doctest: kind === 'lib', ...options });
const metadata = () => ({
  workspace_members: ['core', 'cli', 'kernel', 'analysis', 'workflows'],
  packages: [
    { id: 'core', name: 'lekalo-core', targets: [target('lekalo_core', 'lib'), target('format', 'test'), target('target_protocol_security', 'test'), target('target_transport_unix', 'test'), target('target_protocol_boundaries', 'test'), target('generate', 'example')] },
    { id: 'kernel', name: 'lekalo-kernel', targets: [target('lekalo_kernel', 'lib')] },
    { id: 'analysis', name: 'lekalo-analysis', targets: [target('lekalo_analysis', 'lib')] },
    { id: 'workflows', name: 'lekalo-workflows', targets: [target('lekalo_workflows', 'lib')] },
    { id: 'cli', name: 'lekalo-cli', targets: [target('lekalo', 'bin'), target('adapter-sdk-oracle', 'bin'), target('format', 'test')] },
  ],
});

test('new integration targets are included once, without a maintained list', () => {
  const input = metadata();
  input.packages[0].targets.push(target('new_regression', 'test'));
  const groups = buildGroups(input, 'linux');
  const integration = groups.find(g => g.id === 'core-integration');
  assert(integration.args.includes('new_regression'));
  const keys = groups.flatMap(g => g.targets);
  assert.equal(keys.filter(k => k === 'core/test/new_regression').length, 1);
  assert.equal(new Set(keys).size, keys.length);
});

test('Unix qualifications retain serial invocations; Windows owns its empty Unix target', () => {
  for (const platform of ['linux', 'darwin']) {
    const groups = buildGroups(metadata(), platform);
    assert.deepEqual(groups.filter(g => g.delegated).map(g => g.id), ['unix-confinement', 'containment', 'unix-transport']);
    assert(groups.find(g => g.id === 'core-lib').args.includes('--skip'));
    for (const id of ['containment', 'unix-transport']) assert(groups.find(g => g.id === id).args.includes('--test-threads=1'));
  }
  const groups = buildGroups(metadata(), 'win32');
  assert.deepEqual(groups.filter(g => g.delegated).map(g => g.id), ['containment']);
  assert(groups.find(g => g.id === 'core-lib').args.includes('--skip'));
  assert(groups.find(g => g.id === 'core-integration').args.includes('target_transport_unix'));
});

test('doctests and compile-only examples stay distinct from executable example tests', () => {
  const input = metadata();
  input.packages[0].targets.push(target('tested_example', 'example', { test: true }));
  const groups = buildGroups(input, 'linux');
  assert(groups.find(g => g.id === 'core-doc').args.includes('--doc'));
  assert.equal(groups.find(g => g.id === 'core-examples').args[0], 'build');
  assert(!groups.find(g => g.id === 'core-examples').args.includes('tested_example'));
  assert(groups.find(g => g.id === 'core-example-tests').args.includes('tested_example'));
});

test('the kernel, analysis, workflows and facade crates each own their own unit and doc suites', () => {
  for (const platform of ['linux', 'darwin', 'win32']) {
    const groups = buildGroups(metadata(), platform);
    for (const group of groups.filter(g => g.args.includes('--lib') || g.args.includes('--doc'))) {
      const expected = ['services-lib', 'core-doc'].includes(group.id)
        ? 'lekalo-core'
        : ['analysis-lib', 'analysis-doc'].includes(group.id)
          ? 'lekalo-analysis'
          : ['workflows-lib', 'workflows-doc', 'windows-watch'].includes(group.id)
            ? 'lekalo-workflows'
            : 'lekalo-kernel';
      assert.equal(group.args[group.args.indexOf('-p') + 1], expected, group.id);
    }
  }
  const input = metadata();
  const kernel = input.packages.find(p => p.name === 'lekalo-kernel');
  kernel.targets[0].test = false;
  assert.throws(() => buildGroups(input), /kernel unit/);
  kernel.targets[0].test = true;
  kernel.targets.push(target('unassigned', 'test'));
  assert.throws(() => buildGroups(input), /unclassified kernel targets/);
  const anInput = metadata();
  const analysis = anInput.packages.find(p => p.name === 'lekalo-analysis');
  analysis.targets[0].test = false;
  assert.throws(() => buildGroups(anInput), /analysis unit/);
  analysis.targets[0].test = true;
  analysis.targets.push(target('unassigned', 'test'));
  assert.throws(() => buildGroups(anInput), /unclassified analysis targets/);
  const wfInput = metadata();
  const workflows = wfInput.packages.find(p => p.name === 'lekalo-workflows');
  workflows.targets[0].test = false;
  assert.throws(() => buildGroups(wfInput), /workflows unit/);
  workflows.targets[0].test = true;
  workflows.targets.push(target('unassigned', 'test'));
  assert.throws(() => buildGroups(wfInput), /unclassified workflows targets/);
});

test('unknown members, unsupported kinds, duplicates and conditional targets fail closed', () => {
  const member = metadata();
  member.workspace_members.push('extra');
  member.packages.push({ id: 'extra', name: 'extra', targets: [] });
  assert.throws(() => buildGroups(member), /unclassified workspace members/);
  for (const extra of [target('bench', 'bench'), target('format', 'test'), target('feature_only', 'test', { 'required-features': ['extra'] })]) {
    const input = metadata();
    input.packages[0].targets.push(extra);
    assert.throws(() => buildGroups(input), /unclassified|duplicate|conditional/);
  }
  assert.throws(() => buildGroups(metadata(), 'freebsd'), /unsupported CI platform/);
});

test('missing qualification targets and disabled core tests do not silently drop coverage', () => {
  const missing = metadata();
  missing.packages[0].targets = missing.packages[0].targets.filter(t => t.name !== 'target_protocol_security');
  assert.throws(() => buildGroups(missing), /missing qualification target/);
  const disabled = metadata();
  disabled.packages[0].targets[0].doctest = false;
  assert.throws(() => buildGroups(disabled), /documentation tests must remain enabled/);
});

test('a failed group does not suppress later groups or become success', () => {
  const groups = buildGroups(metadata(), 'linux');
  const called = [];
  const result = runGroups(groups, { run(args) { called.push(args); return { status: called.length === 1 ? 17 : 0 }; }, report() {} });
  assert.equal(result, 17);
  assert.equal(called.length, groups.filter(g => !g.delegated).length);
});

test('spawn errors and signals produce a failure while later groups still execute', () => {
  for (const failure of [{ status: null, error: Error('cargo missing') }, { status: null, signal: 'SIGTERM' }]) {
    let called = 0;
    const result = runGroups(buildGroups(metadata(), 'win32'), { run() { return ++called === 1 ? failure : { status: 0 }; }, report() {} });
    assert.equal(result, 1);
    assert(called > 1);
  }
  let called = 0;
  assert.equal(runGroups(buildGroups(metadata(), 'win32'), {
    run() { if (++called === 1) throw Error('spawn threw'); return { status: 0 }; }, report() {},
  }), 1);
  assert(called > 1);
});

const verifierName = 'target_protocol::verification_host::tests::native_verifier_children_execute_inside_the_private_stage';
const casesFor = args => {
  const kernel = ['kernel_case', 'unix_confined_case', verifierName];
  const analysis = ['analysis_case'];
  const workflows = ['workflow_case', 'watch::targets::tests::startup_case'];
  if (args.includes('--workspace')) return ['cli_case', 'core_case', 'kernel_doc', 'analysis_doc', 'workflows_doc', ...kernel, ...analysis, ...workflows, 'format_case', 'security_case', 'transport_case', 'boundary_case', 'doc_case'];
  if (args.includes('lekalo-cli')) return ['cli_case'];
  if (args.includes('--doc')) {
    if (args.includes('lekalo-kernel')) return ['kernel_doc'];
    if (args.includes('lekalo-analysis')) return ['analysis_doc'];
    if (args.includes('lekalo-workflows')) return ['workflows_doc'];
    return ['doc_case'];
  }
  if (args.includes('--lib') && args.includes('lekalo-core')) return ['core_case'];
  if (args.includes('--lib') && args.includes('lekalo-analysis')) return analysis;
  if (args.includes('--lib')) {
    const pool = args.includes('lekalo-workflows') ? workflows : kernel;
    const separator = args.indexOf('--');
    const filter = args.slice(0, separator < 0 ? args.length : separator).find(a => ['unix_confined_', 'watch::targets::tests::', verifierName].includes(a));
    const skipped = args.flatMap((a, i) => a === '--skip' ? [args[i + 1]] : []);
    return pool.filter(name => (!filter || name.includes(filter)) && !skipped.some(s => name.includes(s)));
  }
  return [['format', 'format_case'], ['target_protocol_security', 'security_case'], ['target_transport_unix', 'transport_case'], ['target_protocol_boundaries','boundary_case']].filter(([target]) => args.includes(target)).map(([, name]) => name);
};
const listing = transform => args => ({ status: 0, stdout: transform(casesFor(args), args).map(name => `${name}: test`).join('\n'), stderr: '' });

test('coverage listing compares the complete multiset including delegated suites', () => {
  const result = checkCoverage(buildGroups(metadata(), 'linux'), listing(names => names));
  assert.equal(result.cases, 16);
  assert.equal(result.groups.length, 13);
  assert.deepEqual(listedCases('Running tests\r\nfixture: test\r\n0 tests, 0 benchmarks\r\n'), ['fixture: test']);
});

test('coverage listing detects omissions, duplicate executions and empty qualification', () => {
  for (const transform of [
    (names, args) => args.includes('--skip') ? [] : names,
    (names, args) => args.includes('--skip') ? [...names, ...names] : names,
    (names, args) => args.includes('--lib') && !args.includes('--skip') ? [] : names,
  ]) assert.throws(() => checkCoverage(buildGroups(metadata(), 'linux'), listing(transform)), /inventory differs|selects no tests/);
});

test('a failed listing is not accepted as an empty successful suite', () => {
  assert.throws(() => checkCoverage(buildGroups(metadata(), 'linux'), () => ({ status: 101, stderr: 'compile failed' })), /test listing failed/);
});

test('Windows watch fixtures have bounded concurrency and complete nonoverlapping library coverage', () => {
  const groups = buildGroups(metadata(), 'win32');
  const watch = groups.find(g => g.id === 'windows-watch');
  assert(watch.args.includes('--test-threads=2'));
  assert(!watch.delegated);
  const verifier = groups.find(g => g.id === 'windows-verifier');
  assert(verifier.args.includes('--exact'));
  assert(selectGroups(groups, 'process').includes(verifier));
  assert.deepEqual(groups.find(g => g.id === 'core-lib').args.slice(-2), ['--skip', verifierName]);
  assert.deepEqual(groups.find(g => g.id === 'workflows-lib').args.slice(-2), ['--skip', 'watch::targets::tests::']);
  assert.equal(checkCoverage(groups, listing(names => names)).cases, 16);
  for (const transform of [
    (names, args) => args.includes('watch::targets::tests::') && !args.includes('--skip') ? [] : names,
    (names, args) => args.includes('--exact') ? [] : names,
    (names, args) => args.includes('--skip') && args.includes('lekalo-workflows') ? [...names, 'watch::targets::tests::startup_case'] : names,
  ]) assert.throws(() => checkCoverage(groups, listing(transform)), /inventory differs|Windows watch filter selects no tests|Windows native verifier must select its single case/);
});

test('independent Rust lanes cover each group once and keep qualification in core',()=>{
  for(const platform of ['linux','darwin','win32']) {
    const groups=buildGroups(metadata(),platform),core=selectGroups(groups,'core'),process=selectGroups(groups,'process');
    assert.deepEqual([...core,...process].map(g=>g.id).sort(),groups.map(g=>g.id).sort());
    assert.deepEqual(core.filter(g=>g.delegated),groups.filter(g=>g.delegated));
    assert(process.some(g=>g.id==='cli'));assert(!core.some(g=>g.id==='cli'));
    assert.equal(process.length,platform==='win32'?4:1);
    assert.equal(checkCoverage([...core,...process],listing(names=>names)).cases,16);
    for(const transform of [gs=>gs.filter(g=>g.id!=='cli'),gs=>[...gs,...process]]) {
      assert.throws(()=>checkCoverage(transform([...core,...process]),listing(names=>names)),/inventory differs/);
    }
  }
  assert.throws(()=>selectGroups(buildGroups(metadata()),'typo'),/unknown Rust lane/);
  assert.throws(()=>selectGroups([],'process'),/empty Rust lane/);
});

test('Windows boundary fixtures have bounded concurrency and one integration owner',()=>{
  const groups=buildGroups(metadata(),'win32'),boundary=groups.find(g=>g.id==='windows-boundaries');
  assert(boundary.args.includes('--test-threads=2'));
  assert(!groups.find(g=>g.id==='core-integration').args.includes('target_protocol_boundaries'));
  assert.equal(selectGroups(groups,'process').filter(g=>g.id==='windows-boundaries').length,1);
  assert.throws(()=>checkCoverage(groups,listing((names,args)=>args.includes('target_protocol_boundaries')?[]:names)),/Windows boundary filter selects no tests/);
  const missing=metadata();missing.packages[0].targets=missing.packages[0].targets.filter(t=>t.name!=='target_protocol_boundaries');
  assert.throws(()=>buildGroups(missing,'win32'),/missing Windows boundary target/);
});

test('each independent Rust lane returns failure and still executes its later groups',()=>{
  for(const lane of ['core','process']) {
    const groups=selectGroups(buildGroups(metadata(),'win32'),lane),called=[];
    const code=runGroups(groups,{run(args){called.push(args);return {status:called.length===1?101:0};},report(){}});
    assert.equal(code,101);
    assert.deepEqual(called,groups.filter(g=>!g.delegated).map(g=>g.args));
  }
});

test('Rust CLI options reject unknown lanes, duplicate modes and partial coverage',()=>{
  assert.deepEqual(parseOptions([]),{mode:undefined,lane:'all'});
  assert.deepEqual(parseOptions(['--lane=process','--plan']),{mode:'--plan',lane:'process'});
  assert.deepEqual(parseOptions(['--lane=core']),{mode:undefined,lane:'core'});
  for(const args of [['--lane=typo'],['--lane=core','--lane=process'],['--plan','--plan'],['--plan','--check-coverage'],['--check-coverage','--lane=core'],['--check-coverage','--lane=process'],['--unknown']])assert.throws(()=>parseOptions(args));
});
