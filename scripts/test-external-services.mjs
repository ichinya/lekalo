import assert from 'node:assert/strict';
import test from 'node:test';
import {createRequire} from 'node:module';
import {createHash} from 'node:crypto';
import {spawnSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,readFileSync,cpSync,rmSync,existsSync} from 'node:fs';
import {join,resolve} from 'node:path';
import {tmpdir} from 'node:os';
const cli=process.env.LEKALO_BIN??resolve('target/debug/lekalo');
const emit=(p,v)=>writeFileSync(p,JSON.stringify(v));
function fixture(t) {
 const dir=mkdtempSync(join(process.env.BB_THREAD_STORAGE??tmpdir(),'lekalo-services-'));
 t.after(()=>rmSync(dir,{recursive:true,force:true}));
 const project=join(dir,'project');mkdirSync(project);const entry=join(dir,'service.mjs');
 const code=`import {readFileSync,writeFileSync} from 'node:fs';
const req=JSON.parse(readFileSync(0,'utf8')),input=req.input,api='lekalo/discovery/v1';
let result;
if(req.operation==='describe')result={id:'independent-zen-services',version:'1.0.0',rules_api:[],capabilities:['discovery/v1','requirements.snapshot/v1','trace.mappings/v1'],operations:['discovery.describe','discovery.inspect','requirements.snapshot','trace.mappings']};
else if(req.operation==='discovery.describe')result={schema:api,files:['zen.project'],reads:['zen.project']};
else if(req.operation==='discovery.inspect'){
 const mode=input.files[0].value?.mode;
 const path=mode==='forge'?'../outside':input.files[0].path;
 result={schema:api,manifests:[{path,detail:'zen'}],managers:[],hints:[{path,label:'zen',kind:'language',field:null,confidence:'high'}],workspaces:[],tools:[],gates:[],modules:[],names:[{path,name:'zen-example',source:'zen.project#name',priority:0}],refused:[]};
 if(mode==='version')result.schema='lekalo/discovery/v99';
 if(mode==='workspace')result.workspaces=[{path:'.',ecosystem:'zen',members:['src/*'],confidence:'high'}];
 // No application filesystem view is granted to the provider process.
 try{readFileSync(${JSON.stringify(join(project,'.private'))});process.exit(99);}catch{}
 try{writeFileSync(${JSON.stringify(join(project,'.private'))},'changed');process.exit(99);}catch{}
}
else if(req.operation==='requirements.snapshot')result={schema:'lekalo/requirements-provider/v1',state:'read',requests:[{kind:'file',path:'../outside'}]};
else if(req.operation==='trace.mappings')result={schema:'lekalo/trace-mappings/v1',results:[]};
else process.exit(2);
process.stdout.write(JSON.stringify({protocol:req.protocol,request_id:req.request_id,result}));`;
 writeFileSync(entry,code);writeFileSync(join(project,'.private'),'unchanged');emit(join(project,'zen.project'),{name:'zen-example'});
 const config={schema:'lekalo/runtime-config/v1',components:{},services:{'discovery/unknown':{command:[process.execPath,entry]}}};
 emit(join(project,'lekalo.yaml'),config);
 const run=(args,cwd=project,overrides={})=>{const env={...process.env,LEKALO_PACKAGE_HOME:join(dir,'cache'),...overrides};delete env.LEKALO_SERVICES;delete env.LEKALO_PROJECT;return spawnSync(cli,['--json',...args],{cwd,env,encoding:'utf8',timeout:120000});};
 const ok=(args,cwd,overrides)=>{const r=run(args,cwd,overrides);assert.equal(r.status,0,r.stderr||r.stdout);return JSON.parse(r.stdout);};
 return {dir,project,entry,code,config,run,ok,save:()=>emit(join(project,'lekalo.yaml'),config)};
}
test('unknown discovery service is selected and locked without registering its language',t=>{
 const f=fixture(t);const locked=f.ok(['runtime','lock']).lock;
 assert.equal(locked.services['discovery/unknown'].description.id,'independent-zen-services');
 f.ok(['runtime','lock','--offline']);
 const r=f.ok(['init','--adopt','--project','.','--dry-run']);
 assert.match(JSON.stringify(r),/zen-example/);assert.match(JSON.stringify(r),/"label":"zen"/);
 assert.equal(readFileSync(join(f.project,'.private'),'utf8'),'unchanged');
 for(const mode of ['forge','version']) {emit(join(f.project,'zen.project'),{mode});const r=f.run(['init','--adopt','--project','.','--dry-run']);assert.notEqual(r.status,0);assert.match(r.stderr,/discovery-response/);}
 writeFileSync(f.entry,f.code+'\n// tampered');const stale=f.run(['init','--adopt','--project','.','--dry-run']);assert.notEqual(stale.status,0);assert.match(stale.stderr,/runtime-changed/);
});
test('missing or stale service locks never silently disable configured discovery',t=>{
 const f=fixture(t);let r=f.run(['init','--adopt','--project','.','--dry-run']);assert.notEqual(r.status,0);
 f.ok(['runtime','lock']);f.config.services['discovery/unknown'].command.push('changed');f.save();
 r=f.run(['init','--adopt','--project','.','--dry-run']);assert.notEqual(r.status,0);assert.match(r.stderr,/lock-stale/);
});
test('nested adoption resolves the locked ancestor discovery selection',t=>{
 const f=fixture(t),nested=join(f.project,'src','nested');mkdirSync(nested,{recursive:true});
 f.ok(['runtime','lock']);
 const args=['init','--adopt','--dry-run'];
 const r=f.ok(args,nested);
 assert.equal(r.detection.basis,'manifest');assert.deepEqual(r.detection.candidates,['../..']);assert.equal(r.projectId,'zen_example');
 assert(!existsSync(join(f.project,'lekalo')));assert(!existsSync(join(nested,'lekalo')));
 emit(join(f.project,'zen.project'),{mode:'workspace'});
 const workspace=f.ok(args,nested);assert.equal(workspace.detection.basis,'workspace-root');assert.deepEqual(workspace.detection.candidates,['../..']);
 // Explicit root selection still wins over ancestor inference.
 const explicit=f.ok([...args,'--project','.'],nested);assert.equal(explicit.detection.basis,'explicit');assert.equal(explicit.projectId,'nested');
 // A stale ancestor selection must refuse rather than fall back to this cwd.
 f.config.services['discovery/unknown'].command.push('changed');f.save();
 const stale=f.run(args,nested);assert.notEqual(stale.status,0);assert.match(stale.stderr,/lock-stale/);
 assert(!existsSync(join(nested,'lekalo')));
});
test('requirements providers cannot ask the host to read outside their declared root',t=>{
 const f=fixture(t);cpSync(resolve('tests/fixtures/requirements/planner'),f.project,{recursive:true});
 f.config.services={requirements:{command:[process.execPath,f.entry]}};f.save();f.ok(['runtime','lock']);
 const r=f.run(['requirements','validate','requirements.attachment.json','--project','.']);assert.notEqual(r.status,0);assert.match(r.stderr,/provider-read-scope/);
});
test('trace service results must cover every requested mapping',t=>{
 const f=fixture(t);f.config.services={trace:{command:[process.execPath,f.entry]}};f.save();f.ok(['runtime','lock']);
 const r=f.run(['trace','assess',resolve('tests/fixtures/trace-assessment/trace.json'),'--evidence',resolve('tests/fixtures/trace-assessment/input/ready.json'),'--project',f.project],f.dir);
 assert.notEqual(r.status,0);assert.match(r.stderr,/provider-response/);
});

test('locking a named service checks the operations required by its role',t=>{
 const f=fixture(t);
 for(const [role,op] of [['discovery/zen','discovery.inspect'],['trace','trace.mappings'],['requirements','requirements.snapshot']]){
   f.config.services={[role]:{command:[process.execPath,f.entry]}};f.save();
   writeFileSync(f.entry,f.code.replace("operations:['discovery.describe','discovery.inspect','requirements.snapshot','trace.mappings']",
     'operations:'+JSON.stringify(['discovery.describe','discovery.inspect','requirements.snapshot','trace.mappings'].filter(x=>x!==op))));
   const r=f.run(['runtime','lock']);assert.equal(r.status,5,r.stderr);assert.match(r.stderr,/service-operation-unsupported/);
 }
});

test('service DTO schemas reject unknown fields and incompatible versions',()=>{
 const require=createRequire(import.meta.url);const Ajv=require('ajv/dist/2020').default;
 const schema=JSON.parse(readFileSync(resolve('contracts/external-services.schema.v1.json')));
 const ajv=new Ajv({strict:false});ajv.addSchema(schema);
 for(const [kind,value] of [
  ['discoveryDescriptor',{schema:'lekalo/discovery/v1',files:['zen.project'],reads:['zen.project']}],
  ['requirementsResponse',{schema:'lekalo/requirements-provider/v1',state:'read',requests:[{kind:'file',path:'specs/one.md'}]}],
  ['RawTraceResult',{schema:'lekalo/trace-mappings/v1',results:[{id:'opaque',state:'valid'}]}],
 ]) {
  const valid=ajv.getSchema(`${schema.$id}#/$defs/${kind}`);assert(valid,kind);
  assert(valid(value),JSON.stringify(valid.errors));assert(!valid({...value,extra:true}));assert(!valid({...value,schema:'unknown'}));
 }
});

test('an unregistered expression target renders through its project lock', t => {
  const f = fixture(t);
  writeFileSync(f.entry,`import {readFileSync} from 'node:fs';
const q=JSON.parse(readFileSync(0,'utf8'));
let result;
if(q.operation==='describe'){
  result={id:'community-writer',version:'1.0.0',operations:['expressions.render'],capabilities:[],rules_api:[]};
}else if(q.operation==='expressions.render' && q.input.schema==='lekalo/expression-projection/v1'){
  result={schema:'lekalo/expression-program/v1',program:q.input.records.map(r=>r.id).join('\\n')};
}else process.exit(2);
process.stdout.write(JSON.stringify({protocol:q.protocol,request_id:q.request_id,result}));`);
  f.config.services={'expressions/zen':{command:[process.execPath,f.entry]}};f.save();
  f.ok(['runtime','lock']);
  const attachment=resolve('tests/fixtures/expressions/valid/planner.json');
  const rendered=f.ok(['expressions','render',attachment,'--target','zen','--project',f.project]);
  assert.equal(rendered.expressionRender.target,'zen');
  assert.match(rendered.expressionRender.program,/expr.planner\/overdue-check/);
  const absent=f.run(['expressions','render',attachment,'--target','unconfigured']);
  assert.notEqual(absent.status,0);
  assert.match(absent.stderr,/service-selection-required/);
});

test('a project-selected managed runtime qualifies opaque extension bytes', t => {
  const dir = mkdtempSync(join(tmpdir(), 'lekalo-opaque-binding-'));
  t.after(() => rmSync(dir, {recursive: true, force: true}));
  const project = join(dir, 'project');
  cpSync(resolve('tests/fixtures/managed/planner'), project, {recursive: true});
  const script = join(dir, 'inspect.cjs');
  writeFileSync(script, `
    const {readFileSync, existsSync} = require('node:fs');
    const {createHash} = require('node:crypto');
    const {protocol, request_id, operation, input} = JSON.parse(readFileSync(0, 'utf8'));
    let result;
    if (operation === 'describe') {
      result = {id: 'opaque', version: '1.0.0', rules_api: [], capabilities: [],
        operations: ['managed.layout', 'managed.render', 'managed.inspectAdapter', 'managed.inspectBinding']};
    } else if (operation === 'managed.inspectAdapter') {
      result = {operations: ['describe', 'validate', 'verify', 'generate'], protocolVersion: true};
    } else if (operation === 'managed.inspectBinding') {
      if (input.sourceFile !== 'lekalo-source' || input.path !== 'hooks.bin' ||
          input.symbol !== 'legacy_hook' || input.exportName !== null || existsSync(input.path)) throw Error('scope');
      const bytes = readFileSync(input.sourceFile);
      if (input.sourceDigest !== 'sha256:' + createHash('sha256').update(bytes).digest('hex')) throw Error('digest');
      if (bytes[0] !== 255) throw Error('encoding');
      result = [{callable: true}, {callable: false}, {}, {callable: true, extra: true}][bytes[1]];
    } else { throw Error('unexpected operation'); }
    process.stdout.write(JSON.stringify({protocol, request_id, result}));
  `);
  const runtime = {command: [process.execPath, script]};
  emit(join(project, 'lekalo.yaml'), {schema: 'lekalo/runtime-config/v1', components: {}, services: {'managed/opaque': runtime}});
  const env = {...process.env, LEKALO_PACKAGE_HOME: join(dir, 'store')};
  delete env.LEKALO_SERVICES;
  delete env.LEKALO_PROJECT;
  const run = args => spawnSync(cli, ['--json', ...args], {cwd: project, env, encoding: 'utf8', timeout: 120000});
  const locked = run(['runtime', 'lock']);
  assert.equal(locked.status, 0, locked.stderr);
  const ownership = JSON.parse(readFileSync(join(project, 'ownership.json')));
  const coverage = JSON.parse(readFileSync(join(project, 'coverage.json')));
  const target = ownership.modules[0].targets[0];
  target.target = coverage.target = 'opaque';
  const check = () => run(['managed', 'check', '--ownership', 'ownership.json', '--coverage', 'coverage.json']);
  for (const [mode, reason] of [[0, null], [1, 'export'], [2, 'binding-inspection'], [3, 'binding-inspection']]) {
    const bytes = Buffer.from([255, mode]);
    const selection = {symbol: 'legacy_hook', binding: 'hooks.bin',
      contractDigest: 'sha256:' + createHash('sha256').update(bytes).digest('hex')};
    target.extensions = [selection];
    coverage.extensions = [{...selection, validated: true}];
    writeFileSync(join(project, selection.binding), bytes);
    emit(join(project, 'ownership.json'), ownership);
    emit(join(project, 'coverage.json'), coverage);
    const result = check();
    assert.equal(result.status, reason ? 1 : 0, result.stderr || result.stdout);
    if (reason) assert.equal(JSON.parse(result.stderr).diagnostics[0].data.reason, reason);
  }
  writeFileSync(join(project, 'hooks.bin'), Buffer.from([255, 0]));
  const stale = check();
  assert.equal(stale.status, 1, stale.stdout);
  assert.equal(JSON.parse(stale.stderr).diagnostics[0].data.reason, 'stale');
});

test('legacy storage commands use the SQL runtime of the current component', t => {
  const f = fixture(t);
  const api = join(f.project, 'apps', 'api');
  const reports = join(f.project, 'apps', 'reports');
  const subdir = join(api, 'src');
  mkdirSync(subdir, {recursive: true});
  mkdirSync(reports);
  const entry = join(f.dir, 'portable-sql.cjs');
  writeFileSync(entry, `
    const {readFileSync} = require('node:fs');
    const req = JSON.parse(readFileSync(0, 'utf8'));
    const major = Number(process.argv[2]);
    let result;
    if (req.operation === 'describe') {
      result = {id: 'portable-sql', version: '1.0.0', rules_api: ['lekalo/contract-rules/v1'],
        operations: ['check', 'sql.dispatch'],
        capabilities: ['sql/v1/postgres/storage.matrix', 'sql/v1/other-db/storage.matrix']};
    } else if (req.operation === 'sql.dispatch' && req.input.dialect === 'postgres' &&
               req.input.operation === 'storage.matrix' && Object.keys(req.input.input).length === 0) {
      result = {value: {rows: [{major, answers: []}]}};
    } else if (req.operation === 'storage.matrix') {
      result = {value: {rows: [{major: 99, answers: []}]}};
    } else process.exit(3);
    process.stdout.write(JSON.stringify({protocol: req.protocol, request_id: req.request_id, result}));
  `);
  const runtime = major => ({command: [process.execPath, entry, String(major)]});
  f.config.services = {'sql/api': runtime(17), 'sql/reports': runtime(18)};
  f.config.components = {
    api: {path: 'apps/api', runtime: runtime(17), sql: {service: 'sql/api', dialect: 'postgres'}},
    reports: {path: 'apps/reports', runtime: runtime(18), sql: {service: 'sql/reports', dialect: 'postgres'}},
  };
  f.save();
  f.ok(['runtime', 'lock']);

  const args = ['storage', 'profile', '--engine', 'postgres'];
  const legacy = {LEKALO_STORAGE_PROVIDER: JSON.stringify(runtime(99))};
  assert.deepEqual(f.ok(args, subdir, {LEKALO_STORAGE_PROVIDER: 'invalid'}).rows, [{major: 17, capabilities: []}]);
  assert.deepEqual(f.ok(args, reports, legacy).rows, [{major: 18, capabilities: []}]);
  assert.deepEqual(f.ok(args, f.dir, legacy).rows, [{major: 99, capabilities: []}]);
  const nested = join(subdir, 'legacy-project');
  mkdirSync(nested);
  emit(join(nested, 'lekalo.yaml'), {schema: 'lekalo/runtime-config/v1', components: {}, services: {}});
  assert.deepEqual(f.ok(args, nested, legacy).rows, [{major: 99, capabilities: []}]);

  const refused = (cwd, reason) => {
    const result = f.run(args, cwd, legacy);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr + result.stdout, reason);
  };
  refused(f.project, /sql-service-ambiguous/);
  f.config.components.reports.sql.dialect = 'other-db';
  f.save();
  f.ok(['runtime', 'lock']);
  refused(reports, /sql-dialect-mismatch/);
  writeFileSync(entry, '// changed executable\n', {flag: 'a'});
  refused(subdir, /runtime-changed/);
});
