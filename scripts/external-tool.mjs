#!/usr/bin/env node
// Development/test tools live in their own repositories. No source snapshots
// are written into the host repository or compiled into its production binary.
import {execFile, execFileSync, spawnSync} from 'node:child_process';
import {appendFileSync, constants, copyFileSync, chmodSync, existsSync, mkdirSync, lstatSync, readFileSync, realpathSync, rmSync, symlinkSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {homedir} from 'node:os';
import {dirname, join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {promisify} from 'node:util';
import {serviceSpecs, serviceEnvironment} from './lib/external-services.mjs';
const execFileAsync = promisify(execFile);
export const hostRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export function externalRoot(name) {
  const lock = JSON.parse(readFileSync(join(hostRoot, 'external-tools.lock.json'), 'utf8'));
  const pin = lock.packages[name];
  if (!pin || !/^[a-f0-9]{40}$/.test(pin.commit)) throw new Error(`No immutable tool pin for ${name}`);
  const overrides = JSON.parse(process.env.LEKALO_EXTERNAL_TOOLS ?? '{}');
  if (overrides[name]) return realpathSync(overrides[name]); // explicit development checkout
  const cache = process.env.LEKALO_EXTERNAL_TOOL_CACHE ?? join(homedir(), '.cache/lekalo/development');
  const root = join(cache, name, pin.commit);
  const git = args => execFileSync('git', ['-c', `core.hooksPath=${join(cache,'.disabled-hooks')}`, ...args], {encoding:'utf8', stdio:['ignore','pipe','pipe']}).trim();
  const sleepMs = ms => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
  if (!existsSync(join(root, '.git'))) {
    mkdirSync(dirname(root), {recursive:true});
    const remote = /^https?:\/\//.test(pin.repository);
    const maxAttempts = remote ? 3 : 1;
    // Artifact and source locks hash repository bytes on every host. Persist
    // this on the clone so Windows user settings cannot rewrite LF as CRLF.
    for (let attempt = 1; ; attempt++) {
      try {
        rmSync(root, {recursive:true, force:true});
        const cloneArgs = ['clone','--no-checkout','--config','core.autocrlf=false','--config','core.eol=lf'];
        if (remote) cloneArgs.push('--filter=blob:none');
        cloneArgs.push('--', pin.repository, root);
        git(cloneArgs);
        // A cross-repository PR pin can outlive its branch after a squash merge.
        try {
          git(['-C', root, 'cat-file', '-e', pin.commit + '^{commit}']);
        } catch {
          git(['-C', root, 'fetch', '--no-tags', 'origin', pin.commit]);
        }
        git(['-C', root, 'checkout', '--detach', pin.commit]);
        break;
      } catch (err) {
        rmSync(root, {recursive:true, force:true});
        if (attempt >= maxAttempts) throw err;
        sleepMs(attempt * 2000);
      }
    }
  }
  if (git(['-C',root,'rev-parse','HEAD']) !== pin.commit || git(['-C',root,'status','--porcelain','--untracked-files=no'])) throw new Error(`Tool cache is not the pinned clean checkout: ${name}`);
  return root;
}
export function runExternal(name, script, args = process.argv.slice(2)) {
  const root = externalRoot(name);
  if (!script.startsWith('scripts/') || script.includes('..')) throw new Error('Invalid tool entry');
  const profile = process.env.RUNTIME_PROFILE ?? (script === 'scripts/test-node-native-tools.mjs' ? 'release' : 'debug');
  if (!['debug','release'].includes(profile)) throw new Error('Invalid host build profile');
  const target = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(hostRoot,'target');
  const binDir = join(target,profile);
  const suffix = process.platform === 'win32' ? '.exe' : '';
  const env = {...process.env, LEKALO_TYPESCRIPT_ROOT:externalRoot('lekalo-typescript'), LEKALO_BIN:process.env.LEKALO_BIN ?? join(binDir,'lekalo'+suffix), LEKALO_SDK_ORACLE:process.env.LEKALO_SDK_ORACLE ?? join(target,'debug','adapter-sdk-oracle'+suffix)};
  if (script === 'scripts/test-adapter-sdk-vectors.mjs' && !process.env.LEKALO_SDK_ORACLE) {
    const build = spawnSync('cargo',['build','--locked','-p','lekalo-cli','--bin','adapter-sdk-oracle'],{cwd:hostRoot,stdio:'inherit'});
    if (build.status !== 0) process.exit(build.status ?? 1);
  }
  const result = spawnSync(process.execPath,[join(root,script),...args],{cwd:root,env,stdio:'inherit'});
  if (result.error) throw result.error;
  process.exit(result.status ?? 1);
}
function linkCheckout(name) {
  const target = externalRoot(name);
  const link = join(hostRoot, 'tests', 'external', name);
  if (existsSync(link)) {
    if (realpathSync(link) !== target) throw new Error(`Refusing to replace existing ${link}`);
  } else {
    mkdirSync(dirname(link), {recursive: true});
    symlinkSync(target, link, process.platform === 'win32' ? 'junction' : 'dir');
  }
  return target;
}

// Install the regular file required by the legacy target's confinement.
export function provisionPhp() {
  const runtime = linkCheckout('lekalo-php');
  const rules = linkCheckout('lekalo-php-laravel');
  const directory = join(hostRoot, 'adapters', 'php-laravel');
  const manifestSource = join(rules, 'host-tests', 'adapters', 'php-laravel', 'adapter.manifest.json');
  const manifest = JSON.parse(readFileSync(manifestSource, 'utf8'));
  const entry = manifest.integrity.files.find(file => file.path === 'adapter.php');
  const source = join(rules, 'compat', 'adapter.php');
  const destination = join(directory, entry.path);
  function verify(path) {
    if (!lstatSync(path).isFile()) throw new Error(`Expected a regular PHP artifact: ${path}`);
    const bytes = readFileSync(path);
    if (bytes.length !== entry.bytes || 'sha256:' + createHash('sha256').update(bytes).digest('hex') !== entry.digest) {
      throw new Error(`PHP compatibility artifact differs from the pinned manifest: ${path}`);
    }
  }
  verify(source);
  mkdirSync(dirname(destination), {recursive: true});
  if (!existsSync(destination)) copyFileSync(source, destination, constants.COPYFILE_EXCL);
  verify(destination);
  const fixtures = {
    "host-tests/adapters/php-laravel/adapter.manifest.json": "adapters/php-laravel/adapter.manifest.json",
    "compat/build.php": "adapters/php-laravel/build.php",
    "compat/main.php": "adapters/php-laravel/main.php",
    "compat/packages.php": "adapters/php-laravel/packages.php",
    "compat/tests/process.php": "adapters/php-laravel/tests/process.php",
    "pilots/worklog-changelog/backends.json": "adapters/pilots/worklog.json",
    "pilots/task-links/profile.json": "adapters/pilots/task-links.json",
    "pilots/worklog-changelog/run.php": "tests/fixtures/pilot/worklog-changelog/php/run.php",
    "pilots/task-links/TaskLinksStore.php": "tests/fixtures/php-laravel/planner/app/Lekalo/TaskLinksStore.php",
    "pilots/task-links/task-links-worker.php": "tests/fixtures/php-laravel/planner/src/task-links-worker.php",
  };
  for (const [sourcePath, fixturePath] of Object.entries(fixtures)) {
    const published = join(rules, sourcePath);
    const installed = join(hostRoot, fixturePath);
    mkdirSync(dirname(installed), {recursive: true});
    if (!existsSync(installed)) copyFileSync(published, installed, constants.COPYFILE_EXCL);
    if (!lstatSync(installed).isFile() || !readFileSync(installed).equals(readFileSync(published))) {
      throw new Error(`Installed compatibility file differs from pinned package: ${installed}`);
    }
  }
  if (process.env.GITHUB_ENV) appendFileSync(process.env.GITHUB_ENV, `LEKALO_PHP_SRC=${join(runtime,'src')}\n`);
}

// Some host regressions consume example inputs maintained alongside the adapter.
function provisionTestFixtures(name, paths, prefix = 'host-tests/') {
  if (!paths?.length) return;
  const owner = externalRoot(name);
  for (const path of paths) {
    if (!/^(?:tests\/fixtures|examples)\/[\w/-]+$/.test(path) || path.includes('..')) throw Error('Invalid fixture directory: ' + path);
    const entries = execFileSync('git', ['-C', owner, 'ls-files', '-z', '--', prefix + path + '/'], {encoding:'utf8'}).split('\0').filter(Boolean);
    if (!entries.length) throw Error('Missing package fixtures: ' + path);
    for (const entry of entries) {
      const destination = join(hostRoot, entry.slice(prefix.length));
      const source = join(owner, entry);
      mkdirSync(dirname(destination), {recursive:true});
      if (!existsSync(destination)) copyFileSync(source, destination, constants.COPYFILE_EXCL);
      else if (!lstatSync(destination).isFile() || !readFileSync(source).equals(readFileSync(destination))) throw Error('Host fixture differs from its pinned package: ' + destination);
    }
  }
}
async function cloneMissingPackage(name, pin, cache) {
  const root = join(cache, name, pin.commit);
  if (existsSync(join(root, '.git'))) return;
  const gitAsync = args => execFileAsync('git', ['-c', `core.hooksPath=${join(cache, '.disabled-hooks')}`, ...args], {encoding: 'utf8', windowsHide: true}).then(r => r.stdout.trim());
  const remote = /^https?:\/\//.test(pin.repository);
  const maxAttempts = remote ? 3 : 1;
  mkdirSync(dirname(root), {recursive: true});
  for (let attempt = 1; ; attempt++) {
    try {
      rmSync(root, {recursive: true, force: true});
      const cloneArgs = ['clone', '--no-checkout', '--config', 'core.autocrlf=false', '--config', 'core.eol=lf'];
      if (remote) cloneArgs.push('--filter=blob:none');
      cloneArgs.push('--', pin.repository, root);
      await gitAsync(cloneArgs);
      try {
        await gitAsync(['-C', root, 'cat-file', '-e', pin.commit + '^{commit}']);
      } catch {
        await gitAsync(['-C', root, 'fetch', '--no-tags', 'origin', pin.commit]);
      }
      await gitAsync(['-C', root, 'checkout', '--detach', pin.commit]);
      return;
    } catch (err) {
      rmSync(root, {recursive: true, force: true});
      if (attempt >= maxAttempts) throw err;
      await new Promise(r => setTimeout(r, attempt * 2000));
    }
  }
}
async function prefetchPackages(packages, concurrency = 6) {
  const overrides = JSON.parse(process.env.LEKALO_EXTERNAL_TOOLS ?? '{}');
  const cache = process.env.LEKALO_EXTERNAL_TOOL_CACHE ?? join(homedir(), '.cache/lekalo/development');
  const queue = Object.entries(packages).filter(([name, pin]) => !overrides[name] && pin && /^[a-f0-9]{40}$/.test(pin.commit) && !existsSync(join(cache, name, pin.commit, '.git')));
  if (!queue.length) return;
  let index = 0;
  const worker = async () => {
    while (index < queue.length) {
      const [name, pin] = queue[index++];
      await cloneMissingPackage(name, pin, cache);
    }
  };
  await Promise.all(Array.from({length: Math.min(concurrency, queue.length)}, worker));
}
export async function provision() {
  const lock = JSON.parse(readFileSync(join(hostRoot,'external-tools.lock.json')));
  await prefetchPackages(lock.packages);
  provisionPhp();
  for (const [name, pin] of Object.entries(lock.packages)) {
    provisionTestFixtures(name, pin.testFixtures);
    provisionTestFixtures(name, pin.packageFixtures, '');
    if (name !== 'lekalo-php' && name !== 'lekalo-php-laravel') linkCheckout(name);
  }
  if (process.env.GITHUB_ENV) {
    appendFileSync(process.env.GITHUB_ENV,`LEKALO_SERVICES=${serviceEnvironment(join(hostRoot,'target'))}\n`);
    const provider=JSON.stringify('path:'+externalRoot('lekalo-sql'));
    appendFileSync(process.env.GITHUB_ENV,`LEKALO_STORAGE_PROVIDER=${provider}\nLEKALO_TYPESCRIPT_ROOT=${externalRoot('lekalo-typescript')}\n`);
  }

}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv[2] === '--provision') await provision();
  else if (process.argv[2] === '--provision-php') provisionPhp();
  else if (process.argv[2] === '--build-services') buildServices();
  else if (process.argv.length === 3) console.log(externalRoot(process.argv[2]));
  else runExternal(process.argv[2],process.argv[3],process.argv.slice(4));
}

export function buildServices() {
  const built = new Set();
  for (const spec of Object.values(serviceSpecs)) {
    // Script packages run directly from their pinned checkout.
    if (spec.script || built.has(spec.binary)) continue;
    built.add(spec.binary);
    if (!/^[a-z][a-z0-9-]*$/.test(spec.binary) || spec.manifest.split('/').some(p=>!p||p==='..'||p.includes('\\'))) throw new Error('Invalid service build specification');
    const root=externalRoot(spec.package);
    const result=spawnSync('cargo',['build','--locked','--manifest-path',join(root,spec.manifest),'--bin',spec.binary],{cwd:root,env:{...process.env,CARGO_TARGET_DIR:join(hostRoot,'target/external-service-build'),CARGO_PROFILE_DEV_DEBUG:'0',CARGO_INCREMENTAL:'0'},stdio:'inherit'});
    if (result.status!==0) throw new Error(`Service build failed: ${spec.package}`);
    // Cargo hardlinks its build artifacts; install a separate regular file for
    // the host's no-hardlink executable admission before pinning it.
    const suffix=process.platform==='win32'?'.exe':'';
    const destination=join(hostRoot,'target/external-services/debug',spec.binary+suffix);
    mkdirSync(dirname(destination),{recursive:true});
    copyFileSync(join(hostRoot,'target/external-service-build/debug',spec.binary+suffix),destination);
    chmodSync(destination,0o755);
  }
}
