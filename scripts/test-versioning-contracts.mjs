#!/usr/bin/env node
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const read = p => JSON.parse(readFileSync(new URL('../'+p, import.meta.url), 'utf8'));
for (const version of ['1.1.0', '1.3.0', '1.3.1', '1.3.6']) {
const registry = read(`crates/lekalo-core/src/versioning/contracts/version-registry.v${version}.json`);
assert.equal(registry.registry,'dev.lekalo.version-registry');
assert.equal(registry.registryVersion,version);
assert.deepEqual(Object.keys(registry.families), ['model','ir','protocol']);
const expectedModelCurrent = version === '1.3.6' ? '1.3.6' : '0.8.0';
const expectedModelVersions = version === '1.3.6' ? ['0.2.16','0.8.0','1.3.6'] : ['0.2.16','0.8.0'];
for(const family of Object.values(registry.families)) {
 assert.deepEqual(Object.keys(family).sort(), ['aliases','current','migrations','versions']);
 assert.equal(family.current, family === registry.families.protocol ? '0.3.2' : expectedModelCurrent);
 assert.deepEqual(family.aliases,[]);
 assert.deepEqual(family.migrations,[]);
 const protocolVersions = ['0.3.2','0.6.4','0.8.0','0.9.0','0.9.1','1.1.0'];
 if (version !== '1.1.0') protocolVersions.push('1.2.0','1.3.0',...(version === '1.3.1' || version === '1.3.6' ? ['1.3.1'] : []),'1.4.0');
 assert.deepEqual(family.versions.map(v=>v.version), family === registry.families.protocol ? protocolVersions : expectedModelVersions);
 assert.equal(family.current, family === registry.families.protocol ? family.versions[0].version : family.versions.at(-1).version);
 assert.equal(family.versions[0].state,'supported');
 assert.ok(family.versions[0].reason.length>0);
}
const projected = {status:'valid',registryVersion:registry.registryVersion,families:Object.entries(registry.families).map(([family,f])=>({family,current:f.current,min:f.versions[0].version,max:f.versions.at(-1).version,aliases:[],versions:f.versions.map(({version,state,classification})=>({version,state,classification}))}))};
assert.deepEqual(read(`tests/fixtures/versioning/compatibility${version === '1.1.0' ? '' : '.product-'+version}.golden.json`),projected);
console.log(JSON.stringify({ok:true,version:registry.registryVersion,families:Object.keys(registry.families)}));
}
