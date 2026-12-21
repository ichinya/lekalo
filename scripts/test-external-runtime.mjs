import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {spawnSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,cpSync,writeFileSync,readFileSync,realpathSync,rmSync,symlinkSync,existsSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import test from 'node:test';
import {pathToFileURL} from 'node:url';
import {createRequire} from 'node:module';
import {externalRoot} from './external-tool.mjs';

const cli = process.env.LEKALO_BIN ?? resolve('target/debug/lekalo');
const emit = (p,v) => writeFileSync(p,JSON.stringify(v,null,2));
const run = (dir,args,cache) => spawnSync(cli,['--json',...args],{
  cwd:dir,encoding:'utf8',env:{...process.env,LEKALO_PACKAGE_HOME:cache},timeout:120_000,
});
const ok = r => {assert.equal(r.status,0,r.stderr||r.stdout);return JSON.parse(r.stdout);};
const refused = (r,detail) => {assert.notEqual(r.status,0);assert.equal(JSON.parse(r.stderr).diagnostics[0].data.detail,detail);};

// Two independently implemented source readers, neither registered in core.
// Both implement the same portable evidence contract; no shared scanner is used.
function runtime(id,reader) {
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
  const routes=${reader};
  const facts={};
  for(const pack of request.input.rules){facts[pack.id]={};for(const check of pack.rules.checks)facts[pack.id][check.id]={routes};}
  result={state:'complete',facts};
}
const envelope={protocol:request.protocol,request_id:request.request_id,result};
if(request.operation==='check'){
  const text=request.input.files.map(file=>file.content).join(' ');
  if(text.includes('MODE_PARTIAL'))result.state='partial';
  if(text.includes('MODE_MISSING'))result.facts={};
  if(text.includes('MODE_WRONG_ID'))envelope.request_id='wrong';
  if(text.includes('MODE_WRONG_VERSION'))envelope.protocol='lekalo/runtime/v99';
  if(text.includes('MODE_EXTRA_ENVELOPE'))envelope.extra=true;
  if(text.includes('MODE_EXTRA_RESULT'))result.extra=true;
  if(text.includes('MODE_YAML')){process.stdout.write('protocol: invalid');process.exit(0);}
}
process.stdout.write(JSON.stringify(envelope));`;
}

test('unknown runtimes share portable rules, pins, confined inputs and offline Git packages',()=>{
  const scratch=mkdtempSync(join(process.env.BB_THREAD_STORAGE??tmpdir(),'lekalo-runtime-test-'));
  const project=join(scratch,'project'),cache=join(scratch,'cache'),rules=join(scratch,'rules'),zen=join(scratch,'zen');
  try{
    for(const p of [project,cache,rules,zen,join(project,'app'),join(project,'second')])mkdirSync(p,{recursive:true});
    const secret=join(project,'.private-input');
    writeFileSync(secret,'not granted to runtime');
    const probe=`import {readFileSync as readHost,writeFileSync as writeHost} from 'node:fs';
for(const attempt of [()=>readHost(${JSON.stringify(secret)}),()=>writeHost(${JSON.stringify(secret)},'changed')]){try{attempt();process.exit(99);}catch{}}\n`;
    const ruleDocument={schema:'lekalo/contract-rules/v1',requires:['http.routes/v1'],checks:[{
      id:'route-contract',schema:{type:'object',required:['routes'],additionalProperties:false,properties:{routes:{type:'array',minItems:1,contains:{type:'object',required:['method','path'],properties:{method:{const:'GET'},path:{const:'/health'}}}}}},
    }]};
    emit(join(rules,'lekalo.package.json'),{schema:'lekalo/package/v1',id:'portable-http-contract',version:'1.0.0',kind:'rules',files:['rules.json'],rules:'rules.json'});
    emit(join(rules,'rules.json'),ruleDocument);
    const zenEntry=runtime('third-party-zen',`request.input.files.flatMap(f=>f.content.split('\\n').filter(l=>l.startsWith('route ')).map(l=>{const [,method,path]=l.split(' ');return{method,path};}))`);
    mkdirSync(join(zen,'lib'));
    writeFileSync(join(zen,'lib','support.mjs'),"export const packageVersion='1.0.0';");
    writeFileSync(join(zen,'main.mjs'),probe+"import {packageVersion} from './lib/support.mjs';\n"+zenEntry.replace("version:'1.0.0'","version:packageVersion"));
    emit(join(zen,'lekalo.package.json'),{schema:'lekalo/package/v1',id:'third-party-zen',version:'1.0.0',kind:'runtime',command:[process.execPath,'main.mjs'],files:['main.mjs','lib/support.mjs']});
    const second=join(scratch,'second.mjs');
    writeFileSync(second,runtime('independent-data-runtime',`request.input.files.flatMap(f=>JSON.parse(f.content).endpoints.map(e=>({method:e.verb,path:e.url})))`));
    writeFileSync(join(project,'app','server.zen'),'route GET /health\n');
    emit(join(project,'second','server.json'),{endpoints:[{verb:'GET',url:'/health'}]});
    const config={schema:'lekalo/runtime-config/v1',components:{
      zen:{path:'app',runtime:`path:${zen}`,rules:[`path:${rules}`]},
      another:{path:'second',runtime:{command:[process.execPath,second]},rules:[`path:${rules}`]},
    }};
    emit(join(project,'lekalo.yaml'),config);
    const locked=ok(run(project,['runtime','lock'],cache)).lock;
    assert.equal(locked.components.zen.runtime.description.id,'third-party-zen');
    const report=ok(run(project,['validate','--strict'],cache));
    assert.equal(report.components.length,2);
    assert(report.components.every(c=>c.status==='valid'));
    if(process.platform!=='win32'){
      symlinkSync(project,join(scratch,'linked-project'),'dir');
      const validateLinked=()=>run(scratch,['validate','--strict','--project','linked-project'],cache);
      assert.deepEqual(ok(validateLinked()),report);
      const evidenceConfig=join(project,'lekalo.evidence.json');
      emit(evidenceConfig,{schema:'lekalo/evidence-config/unknown',scans:[]});
      refused(validateLinked(),'evidence-config-invalid');
      rmSync(evidenceConfig);
    }
    assert.equal(readFileSync(secret,'utf8'),'not granted to runtime');
    const cliDigest=()=>createHash('sha256').update(readFileSync(cli)).digest('hex');
    const initialCliDigest=cliDigest();
    ok(run(project,['runtime','lock','--offline'],cache));
    assert.equal(cliDigest(),initialCliDigest,'composition never rebuilds core');

    writeFileSync(join(project,'app','server.zen'),'route GET /broken\n');
    const mismatch=run(project,['runtime','check','--component','zen'],cache);
    assert.equal(mismatch.status,1,mismatch.stderr);
    assert.equal(JSON.parse(mismatch.stderr).diagnostics[0].data.rule,'route-contract');
    writeFileSync(join(project,'app','server.zen'),'route GET /health\n');

    for (const [mode, detail] of [
      ['PARTIAL', 'runtime-incomplete'],
      ['MISSING', 'rules-result-missing'],
      ['WRONG_ID', 'runtime-response-mismatch'],
      ['WRONG_VERSION', 'runtime-response-mismatch'],
      ['EXTRA_ENVELOPE', 'runtime-response-invalid'],
      ['EXTRA_RESULT', 'runtime-result-invalid'],
      ['YAML', 'runtime-response-invalid'],
    ]) {
      writeFileSync(join(project,'app','server.zen'),`route GET /health\nMODE_${mode}\n`);
      refused(run(project,['runtime','check','--component','zen'],cache),detail);
    }
    writeFileSync(join(project,'app','server.zen'),'route GET /health\n');
    mkdirSync(join(project,'lekalo'));
    writeFileSync(join(project,'lekalo','project.yaml'),'broken: [');
    const badModel=run(project,['validate','--strict'],cache);
    assert.notEqual(badModel.status,0,'runtime config cannot hide a broken existing Model');
    assert(badModel.stderr.includes('diagnostics'));
    rmSync(join(project,'lekalo'),{recursive:true});

    // Changing a directly installed entry invalidates its lock before execution.
    const secondBytes=readFileSync(second);
    writeFileSync(second,secondBytes+'\n// changed');
    refused(run(project,['runtime','check'],cache),'runtime-changed');
    writeFileSync(second,secondBytes);

    const cacheFile=join(cache,locked.components.zen.runtime.package.digest.slice(7),'main.mjs');
    const cached=readFileSync(cacheFile);
    writeFileSync(cacheFile,cached+'\n// changed');
    refused(run(project,['runtime','check'],cache),'package-changed');
    writeFileSync(cacheFile,cached);

    const badConfig=structuredClone(config);badConfig.components.zen.path='../outside';
    emit(join(project,'lekalo.yaml'),badConfig);
    refused(run(project,['runtime','lock'],cache),'component-invalid');
    badConfig.components.zen.path='.';
    emit(join(project,'lekalo.yaml'),badConfig);
    refused(run(project,['runtime','lock'],cache),'component-overlap');
    emit(join(project,'lekalo.yaml'),config);

    if(process.platform!=='win32'){
      symlinkSync(second,join(project,'app','escape'));
      refused(run(project,['runtime','check','--component','zen'],cache),'source-file-type');
      rmSync(join(project,'app','escape'));
    }

    const incompatible=structuredClone(ruleDocument);incompatible.requires=['not-supported/v1'];
    emit(join(rules,'rules.json'),incompatible);
    const before=readFileSync(join(project,'lekalo.runtime.lock'));
    refused(run(project,['runtime','lock'],cache),'rules-capability-missing');
    assert.deepEqual(readFileSync(join(project,'lekalo.runtime.lock')),before,'failed composition preserves prior lock');
    const remoteSchema=structuredClone(ruleDocument);remoteSchema.checks[0].schema={$ref:'https://invalid.example/schema'};
    emit(join(rules,'rules.json'),remoteSchema);
    refused(run(project,['runtime','lock'],cache),'rules-schema-reference');
    emit(join(rules,'rules.json'),ruleDocument);

    // Resolve actual committed Git blobs. Dirty worktree bytes must never enter the package.
    const git=(args)=>{const r=spawnSync('git',args,{cwd:zen,encoding:'utf8'});assert.equal(r.status,0,r.stderr);return r.stdout.trim();};
    git(['init','-q']);git(['add','.']);git(['-c','user.name=Runtime test','-c','user.email=runtime@example.invalid','-c','commit.gpgsign=false','commit','-qm','fixture']);
    const commit=git(['rev-parse','HEAD']);
    // A branch may move after review. Restore must fetch the recorded Git object.
    config.components.zen.runtime=`git+${pathToFileURL(zen).href}#HEAD`;
    emit(join(project,'lekalo.yaml'),config);
    const gitLock=ok(run(project,['runtime','lock'],cache)).lock;
    assert.equal(gitLock.schema,'lekalo/runtime-lock/v2');
    assert.equal(gitLock.components.zen.runtime.package.revision,commit);
    assert.deepEqual(Object.keys(gitLock.components.zen.runtime.files),['0','1']);
    assert(!JSON.stringify(gitLock).includes(cache));
    writeFileSync(join(zen,'main.mjs'),'throw new Error("upstream changed")');
    git(['add','main.mjs']);git(['-c','user.name=Runtime test','-c','user.email=runtime@example.invalid','-c','commit.gpgsign=false','commit','-qm','new upstream']);
    const moved=join(scratch,'relocated'), freshCache=join(scratch,'restored-cache');
    cpSync(project,moved,{recursive:true});
    const lockBefore=readFileSync(join(moved,'lekalo.runtime.lock'));
    ok(run(moved,['runtime','restore'],freshCache));
    assert.deepEqual(readFileSync(join(moved,'lekalo.runtime.lock')),lockBefore);
    ok(run(moved,['runtime','lock','--offline'],freshCache));
    ok(run(moved,['runtime','check'],freshCache));
    rmSync(zen,{recursive:true});
    rmSync(rules,{recursive:true});
    ok(run(project,['runtime','lock','--offline'],cache));
    ok(run(project,['runtime','check'],cache));
    assert.equal(cliDigest(),initialCliDigest,'composition never rebuilds core');

    // Configuration parsing is strict, not last-key-wins JSON admission.
    writeFileSync(join(project,'lekalo.yaml'),'{"schema":"lekalo/runtime-config/v1","components":{},"components":{}}');
    refused(run(project,['runtime','lock'],cache),'document-invalid');
  }finally{rmSync(scratch,{recursive:true,force:true});}
});

test('init creates a reviewable config and refuses to overwrite it',()=>{
  const root=mkdtempSync(join(process.env.BB_THREAD_STORAGE??tmpdir(),'lekalo-runtime-init-'));
  try{
    const cache=join(root,'unused');
    const legacy=run(root,['init','--dry-run','--project-id','legacy'],cache);
    assert.equal(legacy.status,0,legacy.stderr);
    assert(!existsSync(join(root,'lekalo.yaml')));
    ok(run(root,['init','--runtime','gh/example/unknown','--rules','gh/example/contracts','--component-path','src'],cache));
    const first=readFileSync(join(root,'lekalo.yaml'));
    assert.equal(JSON.parse(first).components.app.runtime,'gh/example/unknown');
    refused(run(root,['init','--runtime','gh/example/unknown'],cache),'config-exists');
    assert.deepEqual(readFileSync(join(root,'lekalo.yaml')),first);
  }finally{rmSync(root,{recursive:true,force:true});}
});

test('a shared lock pins each platform independently',()=>{
  const root=mkdtempSync(join(process.env.BB_THREAD_STORAGE??tmpdir(),'lekalo-platform-lock-'));
  try{
    const cache=join(root,'cache');
    mkdirSync(join(root,'src'));
    mkdirSync(join(root,'other'));
    writeFileSync(join(root,'runtime.mjs'),runtime('multi-platform-runtime','[]'));
    const config={schema:'lekalo/runtime-config/v1',components:{app:{path:'src',runtime:{command:['node','runtime.mjs']}}}};
    const configFile=join(root,'lekalo.yaml'), lockFile=join(root,'lekalo.runtime.lock');
    emit(configFile,config);
    const legacy=ok(run(root,['runtime','lock'],cache)).lock;
    const shared=ok(run(root,['runtime','lock','--platform'],cache)).lock;
    assert.equal(shared.schema,'lekalo/runtime-lock/v3');
    const [host]=Object.keys(shared.platforms);
    assert.match(host,/^[a-z0-9_]+-[a-z0-9_]+$/);
    assert.deepEqual(shared.platforms[host],legacy);
    const foreign=host.startsWith('linux-')?'windows-x86_64':'linux-x86_64';
    shared.platforms[foreign]=structuredClone(legacy);
    shared.platforms[foreign].components.app.runtime.files['0']=`sha256:${'a'.repeat(64)}`;
    emit(lockFile,shared);
    ok(run(root,['runtime','check'],cache));
    assert.deepEqual(ok(run(root,['runtime','lock','--offline'],cache)).lock,shared);
    assert.deepEqual(ok(run(root,['runtime','restore'],cache)).lock,shared);
    assert.deepEqual(ok(run(root,['runtime','lock'],cache)).lock,shared);

    const missing=structuredClone(shared);
    delete missing.platforms[host];
    emit(lockFile,missing);
    refused(run(root,['runtime','check'],cache),'lock-platform-unavailable');
    assert.deepEqual(ok(run(root,['runtime','lock','--platform'],cache)).lock,shared);

    const tampered=structuredClone(shared);
    tampered.platforms[host].components.app.runtime.files['0']=`sha256:${'b'.repeat(64)}`;
    emit(lockFile,tampered);
    refused(run(root,['runtime','check'],cache),'runtime-changed');
    emit(lockFile,shared);
    const entry=join(root,'runtime.mjs');
    const original=readFileSync(entry);
    writeFileSync(entry,original.toString().replace("version:'1.0.0'","version:'2.0.0'"));
    const priorComposition=readFileSync(lockFile);
    refused(run(root,['runtime','lock','--platform'],cache),'lock-platform-composition-changed');
    assert.deepEqual(readFileSync(lockFile),priorComposition);
    writeFileSync(entry,original);
    config.components.app.path='other';
    emit(configFile,config);
    const before=readFileSync(lockFile);
    refused(run(root,['runtime','lock','--platform'],cache),'lock-platform-config-changed');
    assert.deepEqual(readFileSync(lockFile),before);
  }finally{rmSync(root,{recursive:true,force:true});}
});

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
    writeFileSync(entry, runtime('startup-fixture', '[]'));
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
    writeFileSync(entry, runtime('startup-fixture', '[]'));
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

test('published schema owns the open configuration and wire shapes',async()=>{
  const require=createRequire(import.meta.url);
  const {default:Ajv2020}=require('ajv/dist/2020');
  assert.equal(require('ajv/package.json').version,'8.20.0');
  const schema=JSON.parse(readFileSync(new URL('../contracts/external-runtime.schema.v1.json',import.meta.url),'utf8'));
  const ajv=new Ajv2020({strict:false,allErrors:true});
  const platformSchema=JSON.parse(readFileSync(new URL('../contracts/runtime-platform-lock.schema.v1.3.1.json',import.meta.url),'utf8'));
  const validatePlatform=new Ajv2020({strict:true}).compile(platformSchema);
  assert(!validatePlatform({schema:'lekalo/runtime-lock/v3',config_digest:`sha256:${'a'.repeat(64)}`,platforms:{}}));
  ajv.addSchema(schema);
  const valid=(kind,value)=>ajv.validate(`${schema.$id}#/$defs/${kind}`,value);
  const config={schema:'lekalo/runtime-config/v1',components:{unknown:{path:'src',runtime:'gh/anybody/never-seen-language',rules:['gh/another/portable-rules']}}};
  assert(valid('config',config),JSON.stringify(ajv.errors));
  config.components.unknown.language='must-not-be-registered';
  assert(!valid('config',config));
  assert(valid('config',{schema:'lekalo/runtime-config/v1',services:{sql:'gh/ichinya/lekalo-sql'}}),JSON.stringify(ajv.errors));
  assert(!valid('config',{schema:'lekalo/runtime-config/v1'}));
  assert(!valid('manifest',{schema:'lekalo/package/v1',id:'runtime',version:'1.0.0',kind:'runtime',files:['main']}),'runtime needs an entry');
  assert(valid('manifest',{schema:'lekalo/package/v1',id:'rules',version:'1.0.0',kind:'rules',files:['rules.json'],rules:'rules.json'}));
  assert(valid('manifest',{schema:'lekalo/package/v1',id:'example-evidence',version:'0.2.0',kind:'evidence',files:['payload.schema.json']}),JSON.stringify(ajv.errors));
  assert(valid('manifest',{schema:'lekalo/package/v1',id:'example-evidence',version:'0.2.0',kind:'evidence',files:['payload.schema.json','bindings.json']}),JSON.stringify(ajv.errors));
  assert(!valid('manifest',{schema:'lekalo/package/v1',id:'example-evidence',version:'0.2.0',kind:'evidence',files:['bindings.json']}));
  assert(!valid('manifest',{schema:'lekalo/package/v1',id:'example-evidence',version:'0.2.0',kind:'evidence',files:['payload.schema.json'],command:['node']}));
  assert(valid('manifest',{schema:'lekalo/package/v1',id:'rules',version:'1.0.0',kind:'rules',files:['rules.json'],rules:'rules.json',compatibility:{runtimes:[{id:'lekalo-php',version:'>=0.3.0'}],bindings:['php.static-router/v1']}}),JSON.stringify(ajv.errors));
  assert(!valid('manifest',{schema:'lekalo/package/v1',id:'runtime',version:'1.0.0',kind:'runtime',files:['main'],command:['node','main'],compatibility:{bindings:['x']}}));
  assert(valid('description',{id:'example',version:'1.0.0',rules_api:['lekalo/contract-rules/v1'],capabilities:['http.routes/v1'],operations:['check'],binding_apis:['php.static-router/v1']}),JSON.stringify(ajv.errors));
  assert(valid('result',{state:'complete',facts:{}}));
  assert(!valid('result',{state:'partial',facts:{}}));
  assert(!valid('response',{protocol:'lekalo/runtime/v99',request_id:`sha256:${'a'.repeat(64)}`,result:{}}));
});

test('runtime add, status/doctor, binding_apis, compatibility ranges and contextual diagnostics work', (t) => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-wave2-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));
  const project = join(scratch, 'project');
  const cache = join(scratch, 'cache');
  const rtPhp = join(scratch, 'rt-php');
  const rtPy = join(scratch, 'rt-py');
  const rulesPkg = join(scratch, 'rules-php');
  for (const p of [join(project, 'api'), join(project, 'ml'), rtPhp, rtPy, rulesPkg]) mkdirSync(p, {recursive: true});

  const makeRt = (id, version, bindingApi) => `import {readFileSync} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8'));
const result = req.operation === 'describe'
  ? {id:${JSON.stringify(id)},version:${JSON.stringify(version)},rules_api:['lekalo/contract-rules/v1'],capabilities:['http.routes/v1'],operations:['check'],binding_apis:[${JSON.stringify(bindingApi)}]}
  : {state:'complete',facts:Object.fromEntries(req.input.rules.map(p=>[p.id,Object.fromEntries(p.rules.checks.map(c=>[c.id,{routes:[{method:'GET',path:'/health'}]}]))]))};
process.stdout.write(JSON.stringify({protocol:req.protocol,request_id:req.request_id,result}));`;

  writeFileSync(join(rtPhp, 'main.mjs'), makeRt('demo-php', '0.3.0', 'php.static-router/v1'));
  emit(join(rtPhp, 'lekalo.package.json'), {schema:'lekalo/package/v1',id:'demo-php',version:'0.3.0',kind:'runtime',command:[process.execPath,'main.mjs'],files:['main.mjs']});
  writeFileSync(join(rtPy, 'main.mjs'), makeRt('demo-py', '0.2.0', 'python.decorated-object/v1'));
  emit(join(rtPy, 'lekalo.package.json'), {schema:'lekalo/package/v1',id:'demo-py',version:'0.2.0',kind:'runtime',command:[process.execPath,'main.mjs'],files:['main.mjs']});
  emit(join(rulesPkg, 'rules.json'), {
    schema:'lekalo/contract-rules/v1',
    requires:['http.routes/v1'],
    bindings:{'php.static-router/v1':{files:['routes.php']}},
    checks:[{id:'health',schema:{type:'object',required:['routes']}}],
  });
  emit(join(rulesPkg, 'lekalo.package.json'), {
    schema:'lekalo/package/v1',id:'demo-php-rules',version:'1.0.0',kind:'rules',
    files:['rules.json'],rules:'rules.json',
    compatibility:{runtimes:[{id:'demo-php',version:'>=0.3.0, <1.0.0'}],bindings:['php.static-router/v1']},
  });

  // 1. init --component + runtime add multi-component flow + duplicate refusal
  ok(run(project, ['init', '--runtime', `path:${rtPhp}`, '--rules', `path:${rulesPkg}`, '--component', 'api', '--component-path', 'api'], cache));
  assert.equal(readFileSync(join(project, 'lekalo.yaml'), 'utf8').endsWith('\n'), true);
  ok(run(project, ['runtime', 'add', 'ml', '--path', 'ml', '--runtime', `path:${rtPy}`], cache));
  const dup = run(project, ['runtime', 'add', 'ml', '--path', 'ml', '--runtime', `path:${rtPy}`], cache);
  refused(dup, 'component-exists');
  assert.equal(JSON.parse(dup.stderr).diagnostics[0].data.component, 'ml');

  // 2. doctor / status / runtime status before lock report missing lock (not legacy Model blocked)
  const beforeStatus = ok(run(project, ['status'], cache));
  assert.equal(beforeStatus.schema, 'lekalo/runtime-status/v1');
  assert.equal(beforeStatus.verdict, 'blocked');
  assert.equal(beforeStatus.lockState, 'missing');

  // 3. lock succeeds, doctor/status/runtime status report ready + pinned
  ok(run(project, ['runtime', 'lock'], cache));
  for (const args of [['doctor'], ['status'], ['runtime', 'status']]) {
    const report = ok(run(project, args, cache));
    assert.equal(report.schema, 'lekalo/runtime-status/v1');
    assert.equal(report.verdict, 'ready');
    assert.equal(report.lockState, 'pinned');
    assert.equal(report.components.length, 2);
  }
  ok(run(project, ['runtime', 'check'], cache));

  // 4. Pairing PHP rules with Python runtime fails at lock time with contextual diagnostics
  const badPair = JSON.parse(readFileSync(join(project, 'lekalo.yaml'), 'utf8'));
  badPair.components.ml.rules = [`path:${rulesPkg}`];
  emit(join(project, 'lekalo.yaml'), badPair);
  const mismatchRuntime = run(project, ['runtime', 'lock'], cache);
  assert.equal(mismatchRuntime.status, 5);
  const d1 = JSON.parse(mismatchRuntime.stderr).diagnostics[0].data;
  assert.equal(d1.detail, 'rules-runtime-incompatible');
  assert.equal(d1.component, 'ml');
  assert.equal(d1.subject, 'demo-php-rules');

  // 5. Removing compatibility.runtimes still rejects mismatched binding_apis at lock time
  emit(join(rulesPkg, 'lekalo.package.json'), {
    schema:'lekalo/package/v1',id:'demo-php-rules',version:'1.0.0',kind:'rules',
    files:['rules.json'],rules:'rules.json',
  });
  const mismatchBinding = run(project, ['runtime', 'lock'], cache);
  assert.equal(mismatchBinding.status, 5);
  const d2 = JSON.parse(mismatchBinding.stderr).diagnostics[0].data;
  assert.equal(d2.detail, 'rules-binding-unsupported');
  assert.equal(d2.component, 'ml');
  assert.equal(d2.subject, 'php.static-router/v1');

  // 6. Strict YAML flow error surfaces reason: flow-style
  writeFileSync(join(project, 'lekalo.yaml'), 'schema: lekalo/runtime-config/v1\ncomponents: {}\n');
  const flowErr = run(project, ['runtime', 'lock'], cache);
  refused(flowErr, 'document-invalid');
  assert.equal(JSON.parse(flowErr.stderr).diagnostics[0].data.reason, 'flow-style');
});

test('documented YAML runtime-config blocks pass strict YAML parsing', (t) => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-docs-yaml-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));
  const project = join(scratch, 'project');
  const cache = join(scratch, 'cache');
  mkdirSync(project, {recursive: true});
  for (const docPath of ['docs/external-services.md', 'docs/external-runtimes.md']) {
    const markdown = readFileSync(new URL(`../${docPath}`, import.meta.url), 'utf8');
    const blocks = [...markdown.matchAll(/```yaml\r?\n([\s\S]*?)```/g)]
      .map((match) => match[1])
      .filter((block) => block.includes('schema: lekalo/runtime-config/v1'));
    assert(blocks.length > 0, `expected runtime-config YAML examples in ${docPath}`);
    for (const block of blocks) {
      writeFileSync(join(project, 'lekalo.yaml'), block);
      const result = run(project, ['runtime', 'lock', '--offline'], cache);
      const detail = result.status === 0 ? null : JSON.parse(result.stderr).diagnostics[0].data.detail;
      assert.notEqual(detail, 'document-invalid', `${docPath} YAML rejected:\n${block}`);
      assert.notEqual(detail, 'config-invalid', `${docPath} config rejected:\n${block}`);
    }
  }
});

test('one SQL package compares the same types under each component dialect', (t) => {
  const scratch = mkdtempSync(join(tmpdir(), 'lekalo-component-sql-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));
  const project = join(scratch, 'project');
  const app = join(project, 'app');
  const api = join(project, 'api');
  for (const dir of [app, api]) mkdirSync(dir, {recursive: true});
  const reader = join(scratch, 'reader.mjs');
  writeFileSync(reader, runtime('application-reader', '[]'));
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

test('neutral runtime, multi-pack disjoint composition, and overlapping capability-binding conflict (#197)', (t) => {
  const scratch = mkdtempSync(join(process.env.BB_THREAD_STORAGE ?? tmpdir(), 'lekalo-multipack-197-'));
  t.after(() => rmSync(scratch, {recursive: true, force: true}));
  const project = join(scratch, 'project');
  const cache = join(scratch, 'cache');
  const neutralDir = join(project, 'neutral');
  const serviceDir = join(project, 'service');
  for (const dir of [project, cache, neutralDir, serviceDir]) mkdirSync(dir, {recursive: true});

  const multiRuntimePath = join(scratch, 'multi-runtime.mjs');
  writeFileSync(multiRuntimePath, `import {readFileSync} from 'node:fs';
const request = JSON.parse(readFileSync(0, 'utf8'));
const description = {
  id: 'third-party-multi',
  version: '1.0.0',
  rules_api: ['lekalo/contract-rules/v1'],
  capabilities: ['http.routes/v1', 'mcp.tools/v1'],
  binding_apis: ['multi.extractor/v1', 'alt.http/v1'],
  operations: ['check'],
};
let result = description;
if (request.operation === 'check') {
  const facts = {};
  for (const pack of request.input.rules) {
    facts[pack.id] = {};
    for (const check of pack.rules.checks) {
      facts[pack.id][check.id] = pack.rules.requires.includes('mcp.tools/v1')
        ? {tools: [{name: 'ping'}]}
        : {routes: [{method: 'GET', path: '/health'}]};
    }
  }
  result = {state: 'complete', facts};
}
process.stdout.write(JSON.stringify({protocol: request.protocol, request_id: request.request_id, result}));
`);

  const writePack = (dirName, id, rulesDoc) => {
    const dir = join(scratch, dirName);
    mkdirSync(dir, {recursive: true});
    emit(join(dir, 'lekalo.package.json'), {
      schema: 'lekalo/package/v1',
      id,
      version: '1.0.0',
      kind: 'rules',
      files: ['rules.json'],
      rules: 'rules.json',
    });
    emit(join(dir, 'rules.json'), rulesDoc);
    return `path:${dir}`;
  };

  const httpPackA = writePack('http-a', 'http-provider-a', {
    schema: 'lekalo/contract-rules/v1',
    requires: ['http.routes/v1'],
    bindings: {'multi.extractor/v1': {capability: 'http.routes/v1', style: 'a'}},
    checks: [{id: 'health', schema: {type: 'object', required: ['routes']}}],
  });
  const httpPackB = writePack('http-b', 'http-provider-b', {
    schema: 'lekalo/contract-rules/v1',
    requires: ['http.routes/v1'],
    bindings: {'alt.http/v1': {style: 'b'}},
    checks: [{id: 'health', schema: {type: 'object', required: ['routes']}}],
  });
  const mcpPack = writePack('mcp-pack', 'mcp-provider', {
    schema: 'lekalo/contract-rules/v1',
    requires: ['mcp.tools/v1'],
    bindings: {'multi.extractor/v1': {capability: 'mcp.tools/v1', style: 'mcp'}},
    checks: [{id: 'tools', schema: {type: 'object', required: ['tools']}}],
  });
  const portableHttpPolicy = writePack('http-policy', 'portable-http-policy', {
    schema: 'lekalo/contract-rules/v1',
    requires: ['http.routes/v1'],
    checks: [{id: 'has-routes', schema: {type: 'object', required: ['routes']}}],
  });

  writeFileSync(join(neutralDir, 'index.zen'), 'neutral\n');
  writeFileSync(join(serviceDir, 'server.zen'), 'service\n');

  const rtCmd = {command: [process.execPath, multiRuntimePath]};
  // 1. Neutral component (no framework rules) + service component composing:
  //    http-provider-a (`http.routes/v1`), mcp-provider (`mcp.tools/v1`), and portable-http-policy (no bindings).
  const validConfig = {
    schema: 'lekalo/runtime-config/v1',
    components: {
      neutral: {path: 'neutral', runtime: rtCmd, rules: []},
      service: {path: 'service', runtime: rtCmd, rules: [httpPackA, mcpPack, portableHttpPolicy]},
    },
  };
  const configPath = join(project, 'lekalo.yaml');
  const lockPath = join(project, 'lekalo.runtime.lock');
  emit(configPath, validConfig);
  const locked = ok(run(project, ['runtime', 'lock'], cache)).lock;
  assert.equal(locked.components.neutral.rules.length, 0);
  assert.equal(locked.components.service.rules.length, 3);
  const checkReport = ok(run(project, ['runtime', 'check'], cache));
  assert.equal(checkReport.status, 'valid');
  assert.equal(checkReport.components.length, 2);
  ok(run(project, ['validate', '--strict'], cache));
  const priorLock = readFileSync(lockPath);

  // 2. Two conflicting framework binding packs claiming `http.routes/v1` on the same component refuse with exit 5.
  const conflictingConfig = structuredClone(validConfig);
  conflictingConfig.components.service.rules = [httpPackA, httpPackB];
  emit(configPath, conflictingConfig);
  const conflictRes = run(project, ['runtime', 'lock'], cache);
  assert.equal(conflictRes.status, 5, conflictRes.stderr);
  const diag = JSON.parse(conflictRes.stderr).diagnostics[0];
  assert.equal(diag.id, 'runtime.incompatible');
  assert.equal(diag.data.detail, 'rules-capability-conflict');
  assert.equal(diag.data.component, 'service');
  assert.equal(diag.data.subject, 'http.routes/v1');
  assert.equal(diag.data.reason, 'http-provider-a vs http-provider-b');
  assert.deepEqual(readFileSync(lockPath), priorLock, 'conflicting composition preserves prior lock');
});
