// Legacy synthetic project and evidence helpers for the governance waiver gate.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync, mkdtempSync, cpSync, rmSync, existsSync } from 'node:fs';
import { resolve, join, dirname } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
export const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const fixture = join(root, 'tests/fixtures/ai-lint');
const binary = join(root, 'target/debug', process.platform === 'win32' ? 'lekalo.exe' : 'lekalo');
export const unknown = () => ({state:'unknown'});
export const known = value => ({state:'known',value});
export const ordered = v => Array.isArray(v) ? v.map(ordered) : v && typeof v==='object' ? Object.fromEntries(Object.keys(v).sort().map(k=>[k,ordered(v[k])])) : v;
export const canonical = v => JSON.stringify(ordered(v));
export const digest = bytes => 'sha256:'+createHash('sha256').update(bytes).digest('hex');
export const hash = v => digest(canonical(v));
const header = family => ({schemaVersion:`lekalo/ai-lint-${family}/v0.6.4`,identity:`dev.lekalo.ai-lint-${family}@0.6.4`});
export const rules = ['ambiguity.implicit-target-defaults','ambiguity.multiple-resolutions','ambiguity.scattered-state-writes','hidden.convention-only-path','hidden.dispatch-without-binding','hidden.observer-write','hidden.path-without-trace-owner','hidden.reflective-call','hidden.string-reference','hidden.undeclared-effect','indirection.depth-exceeded'];
export function config() {
  return {...header('config'),registryRef:{version:'0.6.4',digest:digest(readFileSync(join(root,'contracts/diagnostic-registry.v0.6.4.json')))},relatedWriterGroups:[],permittedDefaults:[],profiles:['advisory','ci','off'].map(id=>({id,recipe:'ai-readability/1',rules:rules.map(idRule=>({id:idRule,enabled:id!=='off',severity:unknown()})),thresholds:{semanticDependencyDepth:known(0),nativeCallDepth:known(1),uncoveredWriterGroups:known(1)},gate:{minimumConfidence:'high',failOnActiveWarnings:id==='ci',requiredCoverage:[],requireComparableBaseline:false,failOnRegression:false}}))};
}
export function run(project,args,expected='valid') {
  const child=spawnSync(binary,['--json','--no-cache','ai-lint','--module','planner',...args],{cwd:project,encoding:'utf8',maxBuffer:16*1024*1024,timeout:60000});
  assert.ifError(child.error);
  const text=child.stdout.trim()||child.stderr.trim();
  let envelope;try { envelope=JSON.parse(text); } catch { throw new Error(`CLI output (${child.status}): ${text.slice(0,1000)}`); }
  if(expected) assert.equal(envelope.status,expected,`scanTarget=${args.includes('--scan-target')?args[args.indexOf('--scan-target')+1]:'none'} ${text.slice(0,1000)}`);
  assert.equal(child.status,({valid:0,invalid:1,'unsupported-version':5,denied:3})[expected??envelope.status],`exit: ${text.slice(0,500)}`);
  return {envelope,report:envelope.report??envelope.payload?.report,code:child.status};
}
export function environment() {
  assert.ok(existsSync(binary),'cargo build must precede this gate');
  const project=mkdtempSync(join(tmpdir(),'lekalo-issue-76-'));
  cpSync(join(fixture,'model'),project,{recursive:true});
  const policy=config();const file=(name,value)=>{const path=join(project,name);writeFileSync(path,typeof value==='string'?value:canonical(value)+'\n');return path;};
  const policyPath=file('lint-config.json',policy),base=run(project,[]).report;
  const pins={model:known(base.modelRef),ir:known(base.irRef),observed:unknown(),revision:known('a'.repeat(40)),profile:unknown(),capabilities:unknown()};
  return {project,policy,policyPath,pins,file,args:['--config',policyPath],close:()=>rmSync(project,{recursive:true,force:true})};
}
export function evidence(env,target='node-typescript') {
  const bytes=readFileSync(join(env.project,'src/events.ts')),text=bytes.toString('utf8'),fingerprint=digest(bytes);
  const source={id:hash(['src/events.ts',fingerprint]),path:'src/events.ts',fingerprint,bytes:bytes.length};
  const start=Buffer.byteLength(text.slice(0,text.indexOf('task.state'))),end=start+Buffer.byteLength('task.state');
  const position=offset=>{const lines=bytes.subarray(0,offset).toString('utf8').split('\n');return [lines.length,[...lines.at(-1)].length+1];};
  const [line,column]=position(start),[endLine,endColumn]=position(end);
  const location={id:hash([source.id,start,end]),source:source.id,start,end,line,column,endLine,endColumn};
  return {...header('evidence'),target,scope:['planner'],producer:{id:'synthetic.ai-lint',version:'0.6.4',artifactDigest:digest('synthetic-source-collector/1'),tool:'synthetic-static',compiler:known('fixture/1'),framework:known('fixture-events/1'),recipe:'ai-readability/1'},pins:structuredClone(env.pins),inputManifestDigest:hash([source]),sources:[source],locations:[location],records:[],coverage:rules.map(rule=>({rule,target,scope:'planner',state:'complete',eligible:known(1),examined:known(1),limitations:[]})),limitations:[]};
}
export function record(e,kind,subject=kind) {
  const r={id:'',kind,mechanism:'direct',subject,semanticSymbol:known('planner.focus_task'),operation:known('planner.focus_task'),resource:unknown(),field:unknown(),nativeId:`fixture/${subject}`,confidence:'high',currency:'current',origin:'extracted',claim:'possible-behavior',binding:unknown(),configuration:unknown(),ownership:unknown(),trace:unknown(),value:unknown(),key:unknown(),candidates:[],activation:[],locations:[e.locations[0].id],guards:[]};
  return r;
}
export function add(e,r) {r.id=hash([r.kind,r.subject,r.nativeId,r.locations]);e.records.push(r);e.records.sort((a,b)=>a.id.localeCompare(b.id));return r;}
export function allEvidence(env,target='node-typescript') {
  const e=evidence(env,target);
  add(e,{...record(e,'binding-candidates'),confidence:'exact',claim:'structural',candidates:['one','two'].map(identity=>({identity,confidence:'exact',currency:'current',origin:'explicit'}))});
  for(const kind of ['dispatch','reflection','string-reference'])add(e,{...record(e,kind),binding:known(false)});
  add(e,{...record(e,'convention'),configuration:known(false)});
  add(e,record(e,'path'));
  for(const mechanism of ['direct','observer'])add(e,{...record(e,'effect',mechanism),mechanism,resource:known('planner.task'),field:known('state'),key:known('update'),activation:['binding','trigger','registration','callback','effect'].map(role=>({role,identity:`fixture/${role}`,locations:[e.locations[0].id],guards:['listener-still-registered'],confidence:'high'}))});
  for(const operation of ['planner.focus_task','planner.edit_task_cmd']) add(e,{...record(e,'field-write',operation),operation:known(operation),semanticSymbol:known(operation),resource:known('planner.task'),field:known('state'),claim:'structural'});
  add(e,{...record(e,'default','planner.focus_task'),key:known('batch-size'),value:known(target==='node-typescript'?'1':'20'),configuration:known(false),claim:'structural'});
  for(let i=0;i<3;i++)add(e,{...record(e,'native-edge',`call${i}`),nativeId:`call${i}`,value:known(`call${i+1}`),claim:'structural'});
  return e;
}
