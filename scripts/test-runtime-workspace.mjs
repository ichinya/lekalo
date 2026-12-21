// Exercise parent imports and module exports through a standalone protocol fixture.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import test from 'node:test';

const cli = process.env.LEKALO_BIN ?? resolve('target/debug/lekalo');
const write = (file, value) => writeFileSync(file, JSON.stringify(value, null, 2));
const workspace = (root, declarations) => write(join(root, 'lekalo.workspace.yaml'), {
  schema: 'lekalo/workspace/v1', ...declarations,
});

function fixture(t) {
  const tmp = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'portable-contract-'));
  t.after(() => rmSync(tmp, {recursive: true, force: true}));
  const env = {...process.env, LEKALO_PACKAGE_HOME: join(tmp, 'cache')};
  delete env.LEKALO_PROJECT;
  delete env.LEKALO_SERVICES;
  function run(cwd, args, expected = 0, overrides = {}) {
    const result = spawnSync(cli, ['--json', ...args], {cwd, env: {...env, ...overrides}, encoding: 'utf8', timeout: 120000});
    assert.equal(result.status, expected, String(result.error ?? '') + result.stderr + result.stdout);
    return JSON.parse(result.stdout || result.stderr);
  }
  return {tmp, run};
}

const independentRuntime = `import {readFileSync} from 'node:fs';
const q = JSON.parse(readFileSync(0, 'utf8'));
function check(input) {
  const routes = input.files.flatMap(file => file.content.trim().split('\\n').map(line => {
    const [method, path] = line.split(' ');
    return {method, path};
  }));
  routes.sort((left, right) => left.path.localeCompare(right.path));
  const facts = {};
  for (const pack of input.rules) {
    facts[pack.id] = Object.fromEntries(pack.rules.checks.map(check => [check.id, {routes}]));
  }
  return {state: 'complete', facts};
}
const description = {id: 'independent-zen', version: '1.0.0', capabilities: ['http.routes/v1'],
  operations: ['check'], rules_api: ['lekalo/contract-rules/v1']};
const result = q.operation === 'describe' ? description : check(q.input);
process.stdout.write(JSON.stringify({protocol: q.protocol, request_id: q.request_id, result}));`;

test('parent validation identifies the consumer of a changed runtime contract', t => {
  const {tmp, run} = fixture(t);
  const parent = join(tmp, 'pushhard');
  const api = join(parent, 'api');
  const web = join(parent, 'web');
  for (const child of [api, web]) mkdirSync(join(child, 'src'), {recursive: true});

  const zen = join(tmp, 'zen.mjs');
  writeFileSync(zen, independentRuntime);
  const policy = join(tmp, 'rules');
  mkdirSync(policy);
  write(join(policy, 'lekalo.package.json'), {schema:'lekalo/package/v1',id:'route-policy',version:'1.0.0',kind:'rules',rules:'routes.json',files:['routes.json']});
  write(join(policy, 'routes.json'), {schema:'lekalo/contract-rules/v1',requires:['http.routes/v1'],checks:[{id:'health-route',schema:{required:['routes'],properties:{routes:{type:'array',contains:{required:['method','path'],properties:{method:{const:'GET'},path:{const:'/health'}}}}}}}]});
  const rules = ['path:' + policy];
  for (const root of [api, web]) {
    write(join(root, 'lekalo.yaml'), {schema:'lekalo/runtime-config/v1', components:{app:{path:'src',runtime:{command:[process.execPath,zen]},rules}}});
  }
  const zenSource = join(web, 'src/http.zen');
  const apiRoutes = (...paths) => writeFileSync(join(api,'src/routes.zen'),paths.map(path => 'GET ' + path).join('\n'));
  apiRoutes('/health','/orders');
  writeFileSync(zenSource, 'GET /health\n');

  const pins = [api, web].map(root => run(root, ['runtime', 'lock']).lock.components.app.rules[0].digest);
  assert.equal(pins[0], pins[1]);
  const validate = ['validate', '--strict'];
  for (const root of [api, web]) run(root, validate);
  writeFileSync(zenSource, 'GET /v2/health\n');
  assert.equal(run(web, validate, 1).diagnostics[0].data.rule, 'health-route');
  writeFileSync(zenSource, 'GET /health\n');

  workspace(api, {exports: {routes: {kind: 'runtime-fact', component: 'app', package: 'route-policy', rule: 'health-route'}}});
  const bundle = run(api, ['workspace', 'export', 'routes']);
  write(join(web, 'routes.json'), bundle);
  workspace(web, {imports: {routes: {from: 'api', export: 'routes', bundle: 'routes.json', digest: bundle.digest}}});
  workspace(parent, {children: {api: 'api', web: 'web'}});
  assert.deepEqual(run(parent, validate).dependencies, [
    {consumer: 'web', import: 'routes', producer: 'api', export: 'routes', digest: bundle.digest},
  ]);

  const doctor = ['doctor', '--workspace'];
  const lockPath = join(api, 'lekalo.runtime.lock');
  const before = readFileSync(lockPath);
  const report = run(parent, doctor);
  assert.equal(report.identity, 'dev.lekalo.workspace-doctor@1.3.1');
  assert.equal(report.verdict, 'incomplete');
  assert.deepEqual(Object.keys(report.children), ['api', 'web']);
  assert.equal(report.children.api.path, 'api');
  const inventory = report.children.api.runtime;
  assert.equal(inventory.state, 'pinned');
  assert.equal(inventory.sourceCheck, 'not-run');
  assert.equal(inventory.components.app.runtime.id, 'independent-zen');
  assert.equal(inventory.components.app.rules[0].digest, pins[0]);
  assert.deepEqual(report.contracts, [
    {consumer: 'web', import: 'routes', producer: 'api', export: 'routes',
      digest: bundle.digest, state: 'not-checked', detail: 'runtime-export'},
  ]);
  assert.ok(!JSON.stringify(report).includes(tmp), 'report omits cache and executable paths');
  const missingCache = join(tmp, 'missing-cache');
  const missing = run(parent, doctor, 0, {LEKALO_PACKAGE_HOME: missingCache});
  assert.equal(missing.verdict, 'blocked');
  assert.deepEqual(missing.children.api.runtime, {state: 'blocked', reason: 'package-home-unavailable'});
  assert.ok(!existsSync(missingCache), 'doctor does not create a cache');
  assert.deepEqual(readFileSync(lockPath), before);

  apiRoutes('/orders', '/health');
  run(parent, validate);
  apiRoutes('/health', '/v2/orders');
  run(api, validate);
  renameSync(api, join(tmp, 'separate-api-checkout'));
  run(web, validate);
  renameSync(join(tmp, 'separate-api-checkout'), api);
  assert.match(JSON.stringify(run(parent, validate, 1)), /workspace-contract-changed\/web\/routes\/api\/unknown/);
  assert.deepEqual(JSON.parse(readFileSync(join(web, 'routes.json'))), bundle);

  apiRoutes('/orders');
  assert.equal(run(api, ['runtime', 'check'], 1).diagnostics[0].data.rule, 'health-route');
  const failure = JSON.stringify(run(parent, validate, 1));
  assert.match(failure, /workspace-child-invalid.api/);
  assert.match(failure, /workspace-export-unavailable.web.routes.api/);
  write(join(web, 'routes.json'), {...bundle, contract: {...bundle.contract, fact: {routes: []}}});
  assert.match(JSON.stringify(run(web, validate, 1)), /workspace-pin-mismatch/);
});

test('configured runtimes preserve module API validation, public digest and consumer lock checks', t => {
  const {tmp, run} = fixture(t);
  const root = join(tmp, 'project');
  cpSync(resolve('tests/fixtures/module-api/reference/tasks'), root, {recursive: true});
  const zen = join(tmp, 'runtime.mjs');
  writeFileSync(zen, independentRuntime);
  const args = ['validate', '--module-api', 'module-api.json'];
  const baseline = run(root, args);
  mkdirSync(join(root, 'src'));
  write(join(root, 'lekalo.yaml'), {schema: 'lekalo/runtime-config/v1',
    components: {app: {path: 'src', runtime: {command:[process.execPath,zen]}}}});
  run(root, ['runtime', 'lock']);
  assert.deepEqual(run(root, args), baseline);
  workspace(root, {exports: {tasks: {kind: 'module-api', api: 'module-api.json', module: 'tasks'}}});
  assert.deepEqual(run(root, args), baseline);

  const lock = run(root, ['module', 'api', 'lock', '--api', 'module-api.json', '--module', 'tasks', '--consumer', 'planner']).moduleApiLock;
  write(join(root, 'consumer.json'), lock);
  run(root, [...args, '--module-api-lock', 'consumer.json']);
  write(join(root, 'consumer.json'), {...lock, digest: 'sha256:' + 'a'.repeat(64)});
  run(root, [...args, '--module-api-lock', 'consumer.json'], 3);
  const published = run(root, ['workspace', 'export', 'tasks']);
  const standalone = run(root, ['module', 'api', 'export', 'tasks', '--api', 'module-api.json']);
  assert.equal(published.digest, standalone.modulePublicContract.digest);
});

test('a parent classifies module API changes against the web project’s accepted bundle', t => {
  const {tmp, run} = fixture(t);
  const parent = join(tmp, 'workspace');
  const api = join(parent, 'api');
  const web = join(parent, 'web');
  cpSync(resolve('tests/fixtures/module-api/reference/tasks'), api, {recursive:true});
  mkdirSync(join(web, 'src'), {recursive:true});
  const zen = join(tmp, 'zen.mjs');
  writeFileSync(zen, independentRuntime);
  write(join(web, 'lekalo.yaml'), {
    schema:'lekalo/runtime-config/v1', components:{app:{path:'src',runtime:{command:[process.execPath,zen]}}},
  });
  run(web, ['runtime', 'lock']);
  workspace(parent, {children:{api:'api', web:'web'}});
  workspace(api, {exports:{tasks:{kind:'module-api', api:'module-api.json', module:'tasks'}}});

  const bundlePath = join(web, 'tasks.json');
  function accept() {
    const bundle = run(api, ['workspace', 'export', 'tasks']);
    write(bundlePath, bundle);
    workspace(web, {imports:{tasks:{from:'api', export:'tasks', bundle:'tasks.json', digest:bundle.digest}}});
    return bundle;
  }
  accept();
  const check = ['workspace', 'check', '--project', 'workspace'];
  run(tmp, check);
  const doctor = ['doctor', '--workspace', '--project', 'workspace'];
  const initial = run(tmp, doctor);
  assert.equal(initial.children.api.model.state, 'valid');
  assert.equal(initial.contracts[0].state, 'current');

  const specPath = join(api, 'module-api.json');
  const spec = JSON.parse(readFileSync(specPath));
  const tasks = spec.modules[0];
  const declarations = join(api, 'lekalo/modules/tasks/entities.yaml');
  const previous = readFileSync(declarations, 'utf8');
  writeFileSync(declarations, previous.trimEnd() + `
  - id: tasks.reference
    kind: scalar
    version: 1
    description: "External task reference"
    base: uuid
    visibility: project
`);
  tasks.apiVersion = '1.3.0';
  tasks.exports.push({export:'tasks.reference',kind:'scalar',since:'1.3.0',aliasOf:null});
  write(specPath, spec);
  assert.match(JSON.stringify(run(tmp, check, 1)), /workspace-contract-changed\/web\/tasks\/api\/compatible/);
  const changed = run(tmp, doctor);
  assert.equal(changed.verdict, 'blocked');
  assert.equal(changed.contracts[0].state, 'changed');
  assert.equal(changed.contracts[0].detail, 'compatible');
  const additive = accept();
  run(tmp, check);

  tasks.apiVersion = '2.0.0';
  tasks.exports.pop();
  write(specPath, spec);
  renameSync(api, join(tmp, 'separate-api-checkout'));
  run(web, ['validate', '--strict']);
  renameSync(join(tmp, 'separate-api-checkout'), api);
  assert.match(JSON.stringify(run(tmp, check, 1)), /workspace-contract-changed\/web\/tasks\/api\/breaking/);
  assert.equal(run(tmp, doctor).contracts[0].detail, 'breaking');
  assert.deepEqual(JSON.parse(readFileSync(bundlePath)), additive);
});

test('strict parent validation reports a child schema lock mismatch', t => {
  const {tmp, run} = fixture(t);
  const parent = join(tmp, 'workspace');
  const api = join(parent, 'api');
  cpSync(resolve('tests/fixtures/validation/valid/base'), api, {recursive: true});
  workspace(parent, {children: {api: 'api'}});

  const schemas = join(api, 'lekalo/contracts/action');
  mkdirSync(schemas, {recursive: true});
  const schema = join(schemas, '1.0.0.schema.json');
  write(schema, true);
  run(api, ['lock', '--offline']);
  const lockPath = join(api, 'lekalo.lock');
  const acceptedLock = readFileSync(lockPath);
  run(parent, ['validate', '--strict']);

  write(schema, false);
  const failure = run(parent, ['validate', '--strict'], 1);
  assert.match(JSON.stringify(failure), /workspace-child-invalid\/api\/lock\.digest-mismatch/);
  const doctor = run(parent, ['doctor', '--workspace']);
  assert.equal(doctor.verdict, 'blocked');
  assert.deepEqual(doctor.children.api.schemaPins.diagnostics, ['lock.digest-mismatch']);
  assert.deepEqual(readFileSync(lockPath), acceptedLock);
});

test('parent workspace rules are never implicitly inherited by physically nested children (#197)', t => {
  const {tmp, run} = fixture(t);
  const parent = join(tmp, 'workspace');
  const parentSrc = join(parent, 'parent-src');
  const web = join(parent, 'web');
  const webSrc = join(web, 'src');
  for (const dir of [parentSrc, webSrc]) mkdirSync(dir, {recursive: true});

  const zen = join(tmp, 'zen.mjs');
  writeFileSync(zen, independentRuntime);
  const adminPolicy = join(tmp, 'admin-rules');
  mkdirSync(adminPolicy);
  write(join(adminPolicy, 'lekalo.package.json'), {
    schema: 'lekalo/package/v1',
    id: 'parent-admin-rules',
    version: '1.0.0',
    kind: 'rules',
    rules: 'rules.json',
    files: ['rules.json'],
  });
  write(join(adminPolicy, 'rules.json'), {
    schema: 'lekalo/contract-rules/v1',
    requires: ['http.routes/v1'],
    checks: [{
      id: 'admin-route',
      schema: {
        required: ['routes'],
        properties: {
          routes: {
            type: 'array',
            contains: {
              required: ['method', 'path'],
              properties: {method: {const: 'GET'}, path: {const: '/admin-only'}},
            },
          },
        },
      },
    }],
  });

  // Parent requires GET /admin-only on its own component (`parent-src`).
  writeFileSync(join(parentSrc, 'routes.zen'), 'GET /admin-only\n');
  write(join(parent, 'lekalo.yaml'), {
    schema: 'lekalo/runtime-config/v1',
    components: {
      admin: {path: 'parent-src', runtime: {command: [process.execPath, zen]}, rules: ['path:' + adminPolicy]},
    },
  });
  run(parent, ['runtime', 'lock']);

  // Nested child `web` has a neutral runtime with NO framework rules and no /admin-only route.
  writeFileSync(join(webSrc, 'routes.zen'), 'GET /public\n');
  write(join(web, 'lekalo.yaml'), {
    schema: 'lekalo/runtime-config/v1',
    components: {
      app: {path: 'src', runtime: {command: [process.execPath, zen]}, rules: []},
    },
  });
  run(web, ['runtime', 'lock']);
  workspace(parent, {children: {web: 'web'}});

  // Neither standalone web validation nor parent validation applies parent's admin-route rule to `web`.
  run(web, ['validate', '--strict']);
  const report = run(parent, ['validate', '--strict']);
  assert.equal(report.children.web, 'valid');

  // Breaking parent's own route fails parent validation while standalone nested `web` remains valid.
  writeFileSync(join(parentSrc, 'routes.zen'), 'GET /other\n');
  assert.equal(run(parent, ['validate', '--strict'], 1).diagnostics[0].data.rule, 'admin-route');
  run(web, ['validate', '--strict']);
});

test('workspace rejects cyclic child imports and surfaces child evidence packs under 1.3.7 (#201)', t => {
  const {tmp, run} = fixture(t);
  const parent = join(tmp, 'workspace');
  const api = join(parent, 'api');
  const web = join(parent, 'web');
  cpSync(resolve('tests/fixtures/validation/valid/base'), api, {recursive: true});
  cpSync(resolve('tests/fixtures/validation/valid/base'), web, {recursive: true});
  workspace(parent, {children: {api: 'api', web: 'web'}});

  // 1. Cyclic imports (`api` -> `web` -> `api`) refuse with `workspace-import-cycle` in validate and doctor.
  const dummyDigest = 'sha256:' + 'a'.repeat(64);
  workspace(api, {imports: {from_web: {from: 'web', export: 'ui', bundle: 'ui.json', digest: dummyDigest}}});
  workspace(web, {imports: {from_api: {from: 'api', export: 'routes', bundle: 'routes.json', digest: dummyDigest}}});
  assert.equal(run(parent, ['validate', '--strict'], 1).diagnostics[0].data.detail, 'workspace-import-cycle');
  assert.equal(run(parent, ['doctor', '--workspace'], 1).diagnostics[0].data.detail, 'workspace-import-cycle');

  // Self-import (`api` -> `api`) also refuses with `workspace-import-cycle`.
  rmSync(join(web, 'lekalo.workspace.yaml'));
  workspace(api, {imports: {self_ref: {from: 'api', export: 'routes', bundle: 'routes.json', digest: dummyDigest}}});
  assert.equal(run(parent, ['validate', '--strict'], 1).diagnostics[0].data.detail, 'workspace-import-cycle');
  rmSync(join(api, 'lekalo.workspace.yaml'));

  // 2. Child with `lekalo.evidence.json` upgrades `doctor --workspace` to `1.3.7` and reports digests/drift.
  const pkgDir = join(api, 'ev-pack');
  mkdirSync(pkgDir, {recursive: true});
  const manifest = JSON.stringify({
    schema: 'lekalo/package/v1', id: 'ev-pack', version: '1.0.0', kind: 'evidence',
    files: ['payload.schema.json'],
  });
  const payloadSchema = JSON.stringify({type: 'object'});
  writeFileSync(join(pkgDir, 'lekalo.package.json'), manifest);
  writeFileSync(join(pkgDir, 'payload.schema.json'), payloadSchema);
  const sha = bytes => 'sha256:' + createHash('sha256').update(bytes).digest('hex');
  const schemaDigest = sha(payloadSchema);
  const packageDigest = sha(JSON.stringify({
    'lekalo.package.json': sha(manifest),
    'payload.schema.json': schemaDigest,
  }));
  write(join(api, 'lekalo.evidence.json'), {
    schema: 'lekalo/evidence-config/v1',
    scans: [{
      target: 'demo',
      producer: {id: 'demo', version: '1.0.0', digest: dummyDigest},
      entry_digest: dummyDigest,
      program_digest: dummyDigest,
      families: {demo: {source: 'path:ev-pack', package_digest: packageDigest, schema_digest: schemaDigest}},
    }],
  });

  const clean = run(parent, ['doctor', '--workspace']);
  assert.equal(clean.schemaVersion, 'lekalo/workspace-doctor/v1.3.7');
  assert.equal(clean.identity, 'dev.lekalo.workspace-doctor@1.3.7');
  assert.equal(clean.verdict, 'ready');
  assert.equal(clean.children.api.evidence.state, 'valid');
  assert.equal(clean.children.api.evidence.scans[0].families.demo.packageDigest, packageDigest);
  assert.equal(clean.children.web.evidence.state, 'not-configured');

  // 3. Single-project `lekalo doctor` on a Model + `lekalo.yaml` project also emits 1.3.7 `packs.runtime`.
  const zen = join(tmp, 'zen.mjs');
  writeFileSync(zen, independentRuntime);
  mkdirSync(join(web, 'src'), {recursive: true});
  writeFileSync(join(web, 'src/routes.zen'), 'GET /health\n');
  write(join(web, 'lekalo.yaml'), {
    schema: 'lekalo/runtime-config/v1',
    components: {app: {path: 'src', runtime: {command: [process.execPath, zen]}, rules: []}},
  });
  run(web, ['runtime', 'lock']);
  const webDoctor = run(web, ['doctor']);
  assert.equal(webDoctor.schemaVersion, 'lekalo/doctor/v1.3.7');
  assert.equal(webDoctor.packs.runtime.state, 'pinned');
  assert.equal(webDoctor.packs.runtime.components.app.runtime.id, 'independent-zen');

  // Tampering `ev-pack/payload.schema.json` blocks `doctor --workspace`.
  writeFileSync(join(pkgDir, 'payload.schema.json'), '{"type":"string"}');
  const blocked = run(parent, ['doctor', '--workspace']);
  assert.equal(blocked.verdict, 'blocked');
  assert.equal(blocked.children.api.evidence.state, 'blocked');
  assert.equal(blocked.children.api.evidence.reason, 'evidence-package-invalid');
});
