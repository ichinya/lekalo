import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,cpSync,writeFileSync,readFileSync,realpathSync,rmSync,existsSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import test from 'node:test';
import {externalRoot} from './external-tool.mjs';

const cli = process.env.LEKALO_BIN ?? resolve('target/debug/lekalo');
const emit = (p,v) => writeFileSync(p,JSON.stringify(v,null,2));
const run = (dir,args,cache) => spawnSync(cli,['--json',...args],{
  cwd:dir,encoding:'utf8',env:{...process.env,LEKALO_PACKAGE_HOME:cache},timeout:120_000,
});
const ok = r => {assert.equal(r.status,0,r.stderr||r.stdout);return JSON.parse(r.stdout);};
const refused = (r,detail) => {assert.notEqual(r.status,0);assert.equal(JSON.parse(r.stderr).diagnostics[0].data.detail,detail);};

function runtime(id) {
  return `import{readFileSync}from'node:fs';
import{createHash}from'node:crypto';
const request=JSON.parse(readFileSync(0,'utf8'));
const description={id:${JSON.stringify(id)},version:'1.0.0',rules_api:['lekalo/contract-rules/v1'],capabilities:['http.routes/v1'],operations:['check']};
let result=description;
if(request.operation==='check'){
  for (const file of request.input.files) {
    const hash = createHash('sha256').update(file.content).digest('hex');
    if (file.digest !== 'sha256:' + hash) throw Error('source digest');
  }
  const routes=[];
  const facts={};
  for(const pack of request.input.rules){facts[pack.id]={};for(const check of pack.rules.checks)facts[pack.id][check.id]={routes};}
  result={state:'complete',facts};
}
const envelope={protocol:request.protocol,request_id:request.request_id,result};
process.stdout.write(JSON.stringify(envelope));`;
}

test('runtime lock distinguishes executable and provider exit failures', () => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-runtime-start-'));
  const project = join(scratch, 'project');
  const cache = join(scratch, 'cache');
  try {
    mkdirSync(join(project, 'app'), {recursive: true});
    const configFile = join(project, 'lekalo.yaml');
    const lockFile = join(project, 'lekalo.runtime.lock');
    const entry = join(scratch, 'provider.mjs');
    const config = {schema: 'lekalo/runtime-config/v1', components: {
      app: {path: 'app', runtime: {command: [process.execPath, entry]}},
    }};
    const cases = [
      ['executable-missing', [join(scratch, 'missing-executable')], null],
      ['runtime-exit-failed', [process.execPath, entry], 'process.exit(7);'],
    ];
    if (process.platform === 'win32') {
      // Synthesize the exact signed NTSTATUS for a loader failure on Windows.
      cases.push(['runtime-dll-not-found', [process.execPath, entry], 'process.exit(-1073741515);']);
    }
    const lock = () => run(project, ['runtime', 'lock'], cache);
    for (const [detail, command, source] of cases) {
      config.components.app.runtime.command = command;
      if (source !== null) writeFileSync(entry, source);
      emit(configFile, config);
      const result = lock();
      assert.equal(result.status, 1, result.stderr || result.stdout);
      refused(result, detail);
      assert(!existsSync(lockFile), detail);
    }
    writeFileSync(entry, runtime('startup-fixture'));
    config.components.app.runtime.command = [process.execPath, entry];
    emit(configFile, config);
    ok(lock());
    const before = readFileSync(lockFile);
    for (const [detail, command, source] of cases) {
      config.components.app.runtime.command = command;
      if (source !== null) writeFileSync(entry, source);
      emit(configFile, config);
      const result = lock();
      assert.equal(result.status, 1, result.stderr || result.stdout);
      refused(result, detail);
      assert.deepEqual(readFileSync(lockFile), before, detail);
    }
  } finally {
    rmSync(scratch, {recursive: true, force: true});
  }
});

test('runtime lock names missing bubblewrap', {
  skip: process.platform !== 'linux' || existsSync('/usr/bin/bwrap'),
}, async (t) => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-missing-bwrap-'));
  const project = join(scratch, 'project');
  const cache = join(scratch, 'cache');
  try {
    mkdirSync(join(project, 'app'), {recursive: true});
    const entry = join(scratch, 'provider.mjs');
    writeFileSync(entry, runtime('startup-fixture'));
    emit(join(project, 'lekalo.yaml'), {schema: 'lekalo/runtime-config/v1', components: {
      app: {path: 'app', runtime: {command: [process.execPath, entry]}},
    }});
    const lock = () => run(project, ['runtime', 'lock'], cache);
    const lockFile = join(project, 'lekalo.runtime.lock');
    const assertMissingBubblewrap = () => {
      const result = lock();
      assert.equal(result.status, 1, result.stderr || result.stdout);
      refused(result, 'runtime-bubblewrap-missing');
    };
    assertMissingBubblewrap();
    assert(!existsSync(lockFile));
    writeFileSync(lockFile, 'existing lock bytes');
    assertMissingBubblewrap();
    assert.equal(readFileSync(lockFile, 'utf8'), 'existing lock bytes');
  } finally {
    rmSync(scratch, {recursive: true, force: true});
  }

  await t.test('scan and doctor name missing bubblewrap (issue #226)', () => {
    const scanScratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-missing-bwrap-scan-'));
    const scanProject = join(scanScratch, 'project');
    const scanCache = join(scanScratch, 'cache');
    try {
      cpSync(resolve('tests/fixtures/loader/valid-direct-visibility'), scanProject, {recursive: true});
      const realProject = realpathSync(scanProject);
      const adapter = join(realProject, 'dummy-adapter.mjs');
      writeFileSync(adapter, 'process.exit(0);\n');

      const doctorJson = run(realProject, ['doctor', '--project', '.'], scanCache);
      assert.equal(doctorJson.status, 0, doctorJson.stderr || doctorJson.stdout);
      const doctorDoc = JSON.parse(doctorJson.stdout);
      const platform = doctorDoc.checks.find(check => check.id === 'platform.limits');
      assert.ok(platform, 'platform.limits check present');
      assert.equal(platform.state, 'degraded');
      assert.equal(platform.reason, 'bubblewrap-missing');
      assert.equal(platform.nextAction, 'resolve-adapters');

      const doctorHuman = spawnSync(cli, ['doctor', '--project', '.'], {
        cwd: realProject, encoding: 'utf8', env: {...process.env, LEKALO_PACKAGE_HOME: scanCache}, timeout: 120_000,
      });
      assert.equal(doctorHuman.status, 0, doctorHuman.stderr || doctorHuman.stdout);
      assert.match(doctorHuman.stdout, /\/usr\/bin\/bwrap/);
      assert.match(doctorHuman.stdout, /bubblewrap/);

      const scanJson = run(realProject, ['scan', '--target', 'typescript', '--project', '.', '--', process.execPath, adapter], scanCache);
      assert.equal(scanJson.status, 4, scanJson.stderr || scanJson.stdout);
      const scanDoc = JSON.parse(scanJson.stdout);
      assert.equal(scanDoc.diagnostics[0].code, 'LEK-TGT-011');
      assert.equal(scanDoc.diagnostics[0].id, 'target.transport-failed');
      assert.equal(scanDoc.diagnostics[0].data.detail, 'bubblewrap-missing');

      const scanHuman = spawnSync(cli, ['scan', '--target', 'typescript', '--project', '.', '--', process.execPath, adapter], {
        cwd: realProject, encoding: 'utf8', env: {...process.env, LEKALO_PACKAGE_HOME: scanCache}, timeout: 120_000,
      });
      assert.equal(scanHuman.status, 4, scanHuman.stderr || scanHuman.stdout);
      assert.match(scanHuman.stdout, /LEK-TGT-011/);
      assert.match(scanHuman.stdout, /\/usr\/bin\/bwrap/);
      assert.match(scanHuman.stdout, /bubblewrap/);
      assert.match(scanHuman.stdout, /prlimit/);
    } finally {
      rmSync(scanScratch, {recursive: true, force: true});
    }
  });
});

test('one SQL package compares the same types under each component dialect', (t) => {
  const scratch = mkdtempSync(join(tmpdir(), 'lekalo-component-sql-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));
  const project = join(scratch, 'project');
  const app = join(project, 'app');
  const api = join(project, 'api');
  for (const dir of [app, api]) mkdirSync(dir, {recursive: true});
  const reader = join(scratch, 'reader.mjs');
  writeFileSync(reader, runtime('application-reader'));
  const application = {command: [process.execPath, reader]};
  const config = {
    schema: 'lekalo/runtime-config/v1',
    services: {sql: 'path:' + externalRoot('lekalo-sql')},
    components: {
      api: {path: 'api', runtime: application, sql: {service: 'sql', dialect: 'postgres'}},
      app: {path: 'app', runtime: application, sql: {service: 'sql', dialect: 'sqlite'}},
    },
  };
  const manifest = join(project, 'lekalo.yaml');
  emit(manifest, config);
  const env = {...process.env, LEKALO_PACKAGE_HOME: join(scratch, 'cache')};
  delete env.LEKALO_SERVICES;
  delete env.LEKALO_STORAGE_PROVIDER;
  const command = (cwd, args, extraEnv = {}) => spawnSync(cli, ['--json', ...args], {
    cwd, encoding: 'utf8', env: {...env, ...extraEnv}, timeout: 120_000,
  });
  const lock = ok(command(project, ['runtime', 'lock'])).lock;
  assert.equal(lock.services.sql.description.id, 'lekalo-sql');
  assert.equal(lock.components.app.runtime.description.id, 'application-reader');
  const lockPath = join(project, 'lekalo.runtime.lock');
  const before = readFileSync(lockPath);
  const snapshot = (dialect, type) => ({
    schemaVersion: 'lekalo/storage-catalog/v1.0.0', dialect,
    tables: [{name: 'notes', columns: [{name: 'body', type, nullable: true}]}],
  });
  const declared = join(scratch, 'declared.json');
  const observed = join(scratch, 'observed.json');
  const compare = (dir, dialect, args = [], overrides) => {
    emit(declared, snapshot(dialect, 'varchar(64)'));
    emit(observed, snapshot(dialect, 'varchar(128)'));
    return command(dir, ['storage', 'catalog-check', '--declared', declared, '--observed', observed, ...args], overrides);
  };
  assert.deepEqual(ok(compare(app, 'sqlite')).catalogCheck, {equal: true, drifts: []});
  const pg = ok(compare(api, 'postgres')).catalogCheck;
  assert.equal(pg.equal, false);
  assert.deepEqual(pg.drifts.map(drift => [drift.table.name, drift.column, drift.kind]),
    [['notes', 'body', 'type-mismatch']]);
  assert.deepEqual(ok(compare(project, 'postgres', ['--component', 'api'])).catalogCheck, pg);
  refused(compare(app, 'postgres'), 'sql-dialect-mismatch');
  refused(compare(project, 'sqlite', ['--component', 'unknown']), 'sql-component-unknown');
  assert.equal(ok(compare(project, 'mariadb')).catalogCheck.equal, false);
  assert.equal(ok(compare(project, 'mysql')).catalogCheck.equal, false);
  refused(compare(project, 'mysql', [], {LEKALO_SERVICES: JSON.stringify({'sql/a/b': application})}), 'services-invalid');
  config.components.app.sql.dialect = 'future-db';
  emit(manifest, config);
  refused(command(project, ['runtime', 'lock']), 'sql-dialect-unsupported');
  config.components.app.sql = null;
  emit(manifest, config);
  refused(command(project, ['runtime', 'lock']), 'config-invalid');
  assert.deepEqual(readFileSync(lockPath), before);
});

test('real portable framework packs select independently without legacy target bundle (#197)', (t) => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-real-packs-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));
  // The pinned Python portable runtime uses the host's installed python3 and
  // is qualified on Linux only; Windows x64 requires a separately built
  // embedded interpreter package and macOS has no supported interpreter lane.
  const linux = process.platform === 'linux';
  const project = join(scratch, 'project'), cache = join(scratch, 'cache');
  const componentNames = linux ? ['ts', 'py', 'mcp', 'neutral'] : ['ts', 'neutral'];
  for (const name of componentNames) mkdirSync(join(project, name), {recursive: true});
  const ts = 'path:' + externalRoot('lekalo-typescript'), py = 'path:' + externalRoot('lekalo-python');
  const pack = name => 'path:' + externalRoot(name);
  const names = ['lekalo-typescript-hono', 'lekalo-typescript-zod', 'lekalo-typescript-drizzle'];
  const files = {
    'ts/index.ts': "import {Hono} from 'hono';\nconst app = new Hono();\napp.get('/health', c => c.text('ok'));\n",
    'ts/schema.ts': "import {z} from 'zod';\nexport const MySchema = z.object({name:z.string()});\n",
    'ts/table.ts': "import {pgTable} from 'drizzle-orm/pg-core';\nexport const items = pgTable('items',{});\n",
    'neutral/index.ts': 'export const x = 1;\n',
  };
  if (linux) {
    files['py/main.py'] = "from fastapi import FastAPI\napp=FastAPI()\n@app.get('/health')\ndef health(): return {}\n";
    files['mcp/server.py'] = "from fastmcp import FastMCP\nserver = FastMCP('demo')\n@server.tool()\ndef health():\n    return 'ok'\n";
  }
  for (const [path,source] of Object.entries(files)) writeFileSync(join(project,path),source);
  const config = {
    schema: 'lekalo/runtime-config/v1',
    components: {
      ts: {path:'ts',runtime:ts,rules:names.map(pack)},
      neutral: {path:'neutral',runtime:ts,rules:[]},
      ...(linux ? {
        py: {path:'py',runtime:py,rules:[pack('lekalo-python-fastapi')]},
        mcp: {path:'mcp',runtime:py,rules:[pack('lekalo-python-fastmcp')]},
      } : {}),
    },
  };
  const configPath = join(project, 'lekalo.yaml');
  const lockPath = join(project, 'lekalo.runtime.lock');
  emit(configPath, config);
  const locked = ok(run(project, ['runtime','lock'], cache)).lock;
  assert.equal(locked.components.ts.rules.length, 3);
  assert.equal(locked.components.neutral.rules.length, 0);
  if (linux) {
    assert.equal(locked.components.py.rules.length, 1);
    assert.equal(locked.components.py.runtime.description.version, '0.3.2');
    assert(locked.components.py.runtime.description.binding_apis.includes('python.decorated-routes/v2'));
    assert.equal(locked.components.py.rules[0].manifest.version, '0.3.0');
    assert.equal(locked.components.mcp.rules.length, 1);
    assert.equal(locked.components.mcp.rules[0].manifest.version, '0.3.0');
    assert(locked.components.mcp.rules[0].manifest.compatibility.bindings.includes('python.tool-registration/v1'));
  }
  const report = ok(run(project, ['runtime','check'], cache));
  assert.equal(report.status, 'valid');
  assert.equal(report.components.length, componentNames.length);
  assert(report.components.every(x => x.status === 'valid'));

  const cases = [
    ['ts/index.ts', files['ts/index.ts'].replace('/health','/wrong'), 'health-route', 'ts'],
    ['ts/schema.ts', 'export const other = 1;\n', 'exported-schema', 'ts'],
    ['ts/table.ts', 'export const other = 1;\n', 'exported-table', 'ts'],
    ...(linux ? [
      ['py/main.py', files['py/main.py'].replace('/health','/wrong'), 'health-route', 'py'],
      ['mcp/server.py', "from fastmcp import FastMCP\nserver = FastMCP('empty')\n", 'registered-tools', 'mcp'],
    ] : []),
  ];
  for (const [path,broken,id,component] of cases) {
    const file = join(project,path);
    writeFileSync(file,broken);
    const r = run(project, ['runtime','check','--component',component], cache);
    assert.equal(r.status, 1, r.stderr);
    assert(JSON.parse(r.stderr).diagnostics.some(d => d.data.rule === id), r.stderr);
    assert.equal(readFileSync(file,'utf8'),broken);
    writeFileSync(file, files[path]);
  }

  const previousLock = readFileSync(lockPath);
  const wrong = structuredClone(config);
  wrong.components.ts.rules = [pack('lekalo-python-fastapi')];
  emit(configPath, wrong);
  const denied = run(project, ['runtime','lock'], cache);
  assert.equal(denied.status, 5, denied.stderr);
  refused(denied, 'rules-runtime-incompatible');
  assert.deepEqual(readFileSync(lockPath), previousLock);
  emit(configPath, config);
  ok(run(project, ['runtime','check'], cache));
  for (const [path,source] of Object.entries(files)) assert.equal(readFileSync(join(project,path),'utf8'),source);
});
