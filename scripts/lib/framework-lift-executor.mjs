import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
const sort=value=>Array.isArray(value)?value.map(sort):value&&typeof value==='object'?Object.fromEntries(Object.keys(value).sort().map(k=>[k,sort(value[k])])):value;
export const canonical=value=>JSON.stringify(sort(value))+'\n';
export const digest=value=>'sha256:'+createHash('sha256').update(canonical(value)).digest('hex');

export function publicResult(archive, pin) {
  const root = fileURLToPath(new URL('../..', import.meta.url));
  const manifest = join(root, 'scripts/contracts/Cargo.toml');
  const output = execFileSync('cargo', [
    'run', '--quiet', '--manifest-path', manifest, '--locked',
    '--bin', 'framework-lift-research', '--', 'public-result', archive, pin,
  ], { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
  return JSON.parse(output);
}
