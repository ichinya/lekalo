// Checkout lookup for the remaining JavaScript contract probes.
import {execFileSync} from 'node:child_process';
import {dirname,join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
const root=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
export function externalRoot(name) {
  const manifest=join(root,'scripts/ci/Cargo.toml');
  return execFileSync('cargo',['run','--quiet','--manifest-path',manifest,'--locked','--bin','lekalo-external-tool','--',name],
    {cwd:root,encoding:'utf8'}).trim();
}
