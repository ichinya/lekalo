import { createHash } from 'node:crypto';
const sort=value=>Array.isArray(value)?value.map(sort):value&&typeof value==='object'?Object.fromEntries(Object.keys(value).sort().map(k=>[k,sort(value[k])])):value;
export const canonical=value=>JSON.stringify(sort(value))+'\n';
export const digest=value=>'sha256:'+createHash('sha256').update(canonical(value)).digest('hex');
