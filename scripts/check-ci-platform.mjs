import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {root,jobs,field,environment,assertRuntimeCommand,assertRuntimeGate,PLATFORM_JOB_CONDITIONS,runtimeArtifacts,contractsCli} from './lib/ci-workflow.mjs';
const read=p=>readFileSync(join(root,p),'utf8').replaceAll('\r\n','\n');
const {jobs:GATE_JOB_IDS,lanes:LANE_KEYS}=JSON.parse(read('.github/ci/lane-contract.json'));
const laneManifest='--manifest-path scripts/ci/Cargo.toml --locked';
const ciTests=`cargo test ${laneManifest}`;
const laneTest=`${ciTests} --bin ci-select-lanes`;
const laneRun=`cargo run ${laneManifest} --`;
const rustTests=`cargo run ${laneManifest} --bin ci-rust-tests --`;
const releaseTest=`${ciTests} --bin lekalo-release --test release_version`;
const releaseVersion=`cargo run ${laneManifest} --bin lekalo-release -- check-version`;
const contractVersions=`cargo run ${laneManifest} --bin ci-contract-versions --`;
const contractVersionsTest=`${ciTests} --bin ci-contract-versions --test contract_versions`;
const registryUnion=`cargo run ${laneManifest} --bin ci-registry-union`;
const fixtureProvenance=`cargo run ${laneManifest} --bin ci-fixture-provenance`;
const fixtureGitTest=`${ciTests} --bin ci-fixture-provenance --test fixture_git`;
const externalTool=`cargo run ${laneManifest} --bin lekalo-external-tool --`;
const provisionCommand=`${externalTool} --provision`;
const serviceBuild=`${externalTool} --build-services`;
const externalTest=`${ciTests} --test external_tool`;
const materialize=`cargo run ${laneManifest} --bin materialize-reference-project --`;
const changeContracts='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin change-contract-gates --';
const traceContracts='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin trace-contract-gates --';
const foundationContracts='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates --';
const structureContracts='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin structure-contract-gates --';
const protocolSchemas='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool --';
const goldenFixtures='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin golden-fixture-gates --';
const docsMaintenance='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin docs-maintenance';
const docsReplay=`${docsMaintenance} -- examples`;
const digest=s=>createHash('sha256').update(s).digest('hex');
const legacyReleaseNode='      - uses: actions/setup-node@v7\n        with:\n          node-version: 24.x\n          package-manager-cache: false\n';
const expr=s=>'${{ '+s+' }}';
const consumers=['cli-core','docs','mcp','native-execution'];
// Preserve the historical gate inventory while changing only package locations.
const externalize = text => text.replaceAll('adapters/python/','tests/external/lekalo-python/').replaceAll('tests/external/lekalo-python/tests/observed-host.test.mjs','tests/python-observed-host.test.mjs').replaceAll('adapters/node-typescript','tests/external/lekalo-typescript/adapters/node-typescript').replaceAll('tests/fixtures/node-typescript-scanner/','tests/external/lekalo-typescript/tests/fixtures/node-typescript-scanner/').replaceAll('tests/fixtures/node-typescript-transport/','tests/external/lekalo-typescript/tests/fixtures/node-typescript-transport/').replaceAll('npm ci --prefix tests/external/lekalo-typescript/adapters/node-typescript', 'npm ci --prefix "$LEKALO_TYPESCRIPT_ROOT/adapters/node-typescript"').replaceAll('working-directory: sdk/','working-directory: tests/external/lekalo-adapter-sdk/sdk/');
const originalLocations = text => text.replaceAll('tests/external/lekalo-python/', 'adapters/python/').replaceAll('tests/python-observed-host.test.mjs','adapters/python/tests/observed-host.test.mjs').replaceAll('tests/external/lekalo-typescript/','').replaceAll('tests/external/lekalo-adapter-sdk/','').replaceAll(`      - name: Provision pinned external integration packages\n        run: ${provisionCommand}\n`,'').replaceAll(serviceBuild,'node scripts/external-tool.mjs --build-services');
function checkReleasePolicy(workflow,expected){
 const graph=jobs(workflow);
 const binary='./automation/scripts/ci/target/debug/lekalo-release';
 const pack='cargo run --manifest-path automation/scripts/ci/Cargo.toml --locked --bin lekalo-release -- package';
 const build='cargo build --manifest-path automation/scripts/ci/Cargo.toml --locked --bin lekalo-release --target-dir automation/scripts/ci/target';
 const steps={prepare:[[`${binary} prepare`,'prepare']],build:[[pack,'package']],publish:[[`${binary} collect`,'collect'],[`${binary} publish`,'publish']]};
 let original=workflow;
 for(const [id,commands] of Object.entries(steps)) {
  const job=graph[id];assert.ok(job,`Missing release job ${id}`);
  const toolchain=job.steps.findIndex(step=>step.uses==='dtolnay/rust-toolchain@stable'&&!step.condition);
  const compiler=job.steps.findIndex(step=>step.run===build);
  assert(toolchain>=0,`${id}: missing release toolchain`);
  if(id!=='build'){
   assert(compiler>toolchain&&!job.steps[compiler].condition&&!job.steps[compiler].env.GH_TOKEN,`${id}: build the helper before passing the release token`);
   assert.equal(job.steps[compiler].raw,`      - name: Build the release helper\n        run: ${build}`);
   original=original.replace(job.steps[compiler].raw+'\n','');
  }
  for(const [command,mode] of commands){
   const operation=job.steps.findIndex(step=>step.run===command);
   assert(operation>toolchain&&operation>compiler,`${id}: missing native release command ${mode}`);
   original=original.replace(command,`node automation/scripts/release.mjs ${mode}`);
  }
 }
 const toolchain='      - uses: dtolnay/rust-toolchain@stable\n';
 original=original.replace(toolchain+'      - name: Verify tag',legacyReleaseNode+toolchain+'      - name: Verify tag')
   .replace(toolchain+'        with:',legacyReleaseNode+toolchain+'        with:')
   .replace(toolchain+'      - uses: actions/download-artifact@v8',legacyReleaseNode+'      - uses: actions/download-artifact@v8');
 assert.equal(digest(original),expected,'Release policy changed');
}
export function checkPlatform({caller=read('.github/workflows/ci.yml'),callee=read('.github/workflows/ci-platform.yml'),release=read('.github/workflows/release.yml'),inventory=JSON.parse(read('.github/ci/platform-gates.json'))}={}){
 const parent=jobs(caller),graph=jobs(callee),call=parent.platform;
 const platformInputs=['run_cli_core','run_docs','run_mcp','run_rust','run_native_execution'];
 assert.equal(call?.uses,'./.github/workflows/ci-platform.yml');
 assert.deepEqual(call.needs,['changes']);assert.equal(field(call.raw,'if'),"needs.changes.outputs.platform == 'true'");assert(!field(call.raw,'secrets'));
 assert.match(call.raw,/fail-fast: false\n/);
 assert.match(call.raw,/os: \[ubuntu-26\.04, windows-latest, macos-latest\]/);
 assert.equal(field(call.raw,'os',6),expr('matrix.os'));
 for(const input of platformInputs)assert.equal(field(call.raw,input,6),expr(`needs.changes.outputs.${input} == 'true'`),`platform must forward ${input}`);
 assert(!callee.includes('\nconcurrency:'),'Callee must not cancel caller');
 assert.match(callee,/permissions:\n  contents: read\n/);
 const calleeHeader=callee.slice(0,callee.indexOf('\njobs:'));
 for(const input of platformInputs){
  assert.match(calleeHeader,new RegExp(`      ${input}:\\n        required: false\\n        type: boolean\\n        default: true\\n`),`ci-platform input ${input} must default true (fail-closed)`);
 }
 const cargo=environment(calleeHeader,0);
 assert.deepEqual(cargo,{CARGO_PROFILE_DEV_DEBUG:'0',CARGO_PROFILE_TEST_DEBUG:'0',CARGO_PROFILE_DEV_DEBUG_ASSERTIONS:'true',CARGO_PROFILE_TEST_DEBUG_ASSERTIONS:'true',CARGO_PROFILE_DEV_OVERFLOW_CHECKS:'true',CARGO_PROFILE_TEST_OVERFLOW_CHECKS:'true'});
 assert.deepEqual(Object.keys(graph).sort(),['build-debug','build-release','rust','rust-process',...consumers].sort());
 for(const job of Object.values(graph)){
  assert.equal(job.runner,expr('inputs.os'),`${job.id}: OS isolation`);
  assert.equal(field(job.raw,'if'),PLATFORM_JOB_CONDITIONS[job.id],`${job.id}: exact lane condition`);
  assert(!field(job.raw,'continue-on-error'),`${job.id}: mandatory job`);
  assert.match(job.raw,/defaults:\n      run:\n        shell: bash/);
  assert.equal(job.steps[0].uses,'actions/checkout@v7');
  assert(job.steps.some(s=>s.uses==='actions/setup-node@v7'));
  assert(!job.steps.some(s=>s.raw.includes('continue-on-error')),`${job.id}: optional step`);
 }
 for(const owner of ['build-debug','build-release','rust','rust-process']) {
  const steps=graph[owner].steps;
  const provision=steps.findIndex(s=>s.run===provisionCommand);
  const builds=steps.filter(s=>s.run===serviceBuild);
  assert.equal(builds.length,1,`${owner}: exactly one pinned service build`);
  const build=steps.indexOf(builds[0]),consume=steps.findIndex(s=>s.run?.includes('cargo build'));
  assert(provision<build&&build<consume&&!builds[0].condition,`${owner}: services before host consumers`);
 }
 for(const owner of consumers) assert(!graph[owner].steps.some(s=>s.run?.includes('--build-services')),`${owner}: services must use the verified artifact`);
 for(const profile of ['debug','release']){
  const p=graph['build-'+profile];assert.deepEqual(p.needs,[]);
  assert.equal(p.env.RUNTIME_PROFILE,profile);assert.equal(p.env.RUNTIME_IMAGE,expr('inputs.os'));
  for(const [key,value] of Object.entries({'artifact-id':expr('steps.upload.outputs.artifact-id'),'manifest-sha256':expr('steps.package.outputs.manifest-sha256'),'producer-attempt':expr('steps.package.outputs.producer-attempt')}))assert.equal(field(p.raw,key,6),value);
  const build=p.steps.findIndex(s=>s.run?.includes('cargo build'));
  assert.equal(p.steps[build].run,profile==='debug'?'cargo build -p lekalo-cli --bin lekalo --locked':'cargo build --release -p lekalo-cli --bin lekalo --locked');
  const pack=p.steps.findIndex(s=>s.run===`${runtimeArtifacts} prepare "$RUNNER_TEMP/runtime-${profile}"`);
  const fixtureManifest='tests/fixtures/target-protocol/fake-adapter/Cargo.toml';
  const fixtureTarget='--target-dir target/test-fixtures --locked';
  const fixtureBuild=p.steps.findIndex(s=>s.run===[
   `cargo test --manifest-path ${fixtureManifest} --bin watch-cli-probe ${fixtureTarget}`,
   `cargo build --manifest-path ${fixtureManifest} --bin watch-adapter --bin watch-selective-adapter --bin orchestration-adapter ${fixtureTarget}`,
   `cargo build --manifest-path ${fixtureManifest} --bin watch-cli-probe --features watch-contract-probes ${fixtureTarget}`,
  ].join('\n'));
  if(profile==='debug')assert(build<fixtureBuild&&fixtureBuild<pack,'Native test fixtures must be built and packaged with the debug CLI');
  else assert.equal(fixtureBuild,-1,'Release artifact must exclude native test fixtures');
  const ciChecks=p.steps.filter(s=>s.run===ciTests);
  assert.equal(ciChecks.length,profile==='debug'?1:0,'Debug builds must test the native helpers on each platform');
  if(profile==='debug')assert(!ciChecks[0].condition&&p.steps.indexOf(ciChecks[0])<pack);
  const upload=p.steps.findIndex(s=>s.uses==='actions/upload-artifact@v7');
  assert(build<pack&&pack<upload);assert.equal(field(p.steps[pack].raw,'id',8),'package');assert.equal(field(p.steps[upload].raw,'id',8),'upload');
  assert.equal(field(p.steps[upload].raw,'name',10),`runtime-${profile}-${expr('inputs.os')}-${expr('github.run_attempt')}`);
  assert.equal(field(p.steps[upload].raw,'retention-days',10),'3');
  assert.equal(field(p.steps[upload].raw,'compression-level',10),'6','Runtime binaries must be compressed');
  assert.equal(field(p.steps[upload].raw,'if-no-files-found',10),'error');
  assert(p.steps.every(s=>!s.condition));
 }
 for(const owner of ['rust','rust-process']){
  const job=graph[owner];
  assert.deepEqual(job.needs,[]);assert(!job.steps.some(s=>s.uses?.startsWith('actions/download-artifact')));
  assert(job.steps.some(s=>s.run==='cargo build --workspace --locked'));
  const lane=owner==='rust'?'core':'process';
  const runs=job.steps.filter(s=>s.run?.startsWith(rustTests));
  assert.equal(runs.length,1,`${owner}: one Rust lane invocation`);
  assert.equal(runs[0].run,`${rustTests} --lane=${lane}`);
  assert(!runs[0].condition,`${owner}: conditional Rust lane`);
 }
 assert(!graph['rust-process'].steps.some(s=>s.run?.includes('cargo test')), 'Qualification must stay in core Rust lane');
 const coreSteps=graph.rust.steps;
 const prebuild=coreSteps.findIndex(s=>s.run==='cargo test -p lekalo-kernel --lib --no-run --locked');
 const qualification=coreSteps.findIndex(s=>s.run?.includes('--lib unix_confined_'));
 assert(prebuild>=0&&prebuild<qualification&&!coreSteps[prebuild].condition,'Compile core tests before the bounded execution gate');
 for(const owner of consumers){
  const j=graph[owner],profile=owner==='native-execution'?'release':'debug';
  // Apply the same handoff guard as live contract gates, using a unique marker.
  const marker='ci-owner-probe.mjs';const probe={...j,steps:[...j.steps,{run:`node scripts/${marker}`,env:{}}]};
  assertRuntimeGate(marker,{profile,graph:{[owner]:probe}});
  const verify=j.steps.findIndex(s=>s.run===`${runtimeArtifacts} verify "$RUNNER_TEMP/runtime-${profile}"`);
  for(const [index,step] of j.steps.entries())if(step.uses==='Swatinem/rust-cache@v2')assert(index<verify,`${owner}: Rust cache must run before verified runtime installation`);
  assert.equal(field(j.steps.find(s=>s.uses==='actions/download-artifact@v8').raw,'path',10),`${expr('runner.temp')}/runtime-${profile}`);
  const cliCoreHelpers=[releaseTest,`${fixtureGitTest}\n${fixtureProvenance}`];
  const docsReplayStep=`set -euo pipefail\n${docsMaintenance}\n${fixtureGitTest}\n${docsReplay}`;
  for(const s of j.steps)if(s.run?.includes('cargo build')||s.run?.includes('cargo test'))assert(['sdk','python'].includes(owner)||(owner==='cli-core'&&cliCoreHelpers.includes(s.run))||(owner==='docs'&&s.run===docsReplayStep)||s.condition?.includes('failure()'),`Hidden Cargo in ${owner}`);
 }
 for(const [name,job] of Object.entries(graph)) {
  const provision=job.steps.findIndex(s=>s.run===provisionCommand&&!s.condition);
  assert(provision>0&&job.steps.slice(0,provision).some(s=>s.uses==='dtolnay/rust-toolchain@stable'&&!s.condition),`${name}: Rust must provision external integrations`);
 }
 const seen=new Set();assert.equal(inventory.gates.length,46);
 const commands=new Map();
 for(const [owner,indices] of Object.entries(inventory.prerequisites))for(const index of indices){
  const s=inventory.setup.find(s=>s.index===index);assert(s,`Unknown setup ${index}`);
  const expected=externalize(s.raw.replaceAll(expr('matrix.os'),expr('inputs.os')));
  const position=graph[owner].steps.findIndex(s=>s.raw===expected);
  assert(position>=0,`${owner}: missing or altered prerequisite ${s.name??s.uses}`);
  const gates=inventory.gates.filter(g=>g.owner===owner).map(g=>graph[owner].steps.findIndex(s=>s.name===g.name));
  if(owner==='rust-process')gates.push(graph[owner].steps.findIndex(s=>s.run===`${rustTests} --lane=process`));
  assert(gates.length>0&&gates.every(p=>p>=0),`${owner}: missing execution step`);
  if(index===104)assert(position>Math.max(...gates),`${owner}: premature cleanup`);
  else assert(position<Math.min(...gates),`${owner}: prerequisite runs after a gate`);
 }
 const caches=Object.values(graph).flatMap(j=>j.steps.filter(s=>s.uses==='Swatinem/rust-cache@v2').map(s=>field(s.raw,'shared-key',10)));
 assert.equal(new Set(caches).size,caches.length,'Cargo cache keys overlap between lanes');
 for(const gate of inventory.gates){
  assert(!seen.has(gate.id),'Duplicate inventory entry');seen.add(gate.id);
  let expected=externalize(gate.raw.replaceAll(expr('matrix.os'),expr('inputs.os')))
    .replace('node scripts/materialize-reference-project.mjs',materialize);
  // Keep the historical gate inventory intact. The confinement unit tests
  // now compile in the kernel, while integration tests still use the facade.
  expected=expected.replace('cargo test -p lekalo-core --lib unix_confined_', 'cargo test -p lekalo-kernel --lib unix_confined_');
  if(gate.id==='native-execution-10')expected=expected
   .replace('          cargo build --release -p lekalo-cli --locked\n','')
   .replace('node scripts/gen-native-execution-protocol.mjs --check',`${protocolSchemas} native-protocol --check`)
   .replace('node scripts/gen-native-execution-contracts.mjs --check',`${protocolSchemas} native-contracts --check`);
  if(gate.id==='build-test-005')expected=expected.replace('run: node --test scripts/release.test.mjs',`run: ${releaseTest}`);
  if(gate.id==='build-test-014')expected=expected
   .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-watch-contracts.mjs',`${protocolSchemas} watch-gate --check`)
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-watch-platform.mjs','./target/test-fixtures/debug/watch-cli-probe platform')
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-watch-boundaries.mjs','./target/test-fixtures/debug/watch-cli-probe boundaries')
   .replace('node scripts/test-watch-equivalence.mjs','./target/test-fixtures/debug/watch-cli-probe equivalence')
   .replace('node scripts/test-watch-consumers.mjs','./target/test-fixtures/debug/watch-cli-probe consumers');
  if(gate.id==='build-test-004')expected=expected
   .replace('node scripts/test-fixture-git.mjs',fixtureGitTest)
   .replace('node scripts/test-fixture-provenance.mjs',fixtureProvenance);
  if(gate.id==='build-test-022')expected=expected
   .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-trace-evidence-contracts.mjs',`${traceContracts} evidence`)
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-trace-assessment-contracts.mjs',`${traceContracts} assessment`);
  if(gate.id==='build-test-023')expected=expected
   .replace(/        # The Ajv job[\s\S]*?        run:/,
    '        # Re-export the owning fixtures twice and compare canonical bytes\n        # with their checked-in goldens.\n        run:')
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-graph-contracts.mjs --require-binary',`${foundationContracts} graph --require-binary`);
  if(gate.id==='build-test-024'){
   const command=`${foundationContracts} ci-report-smoke "$REPORTS"`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(/        # Dogfood the closed report surface[\s\S]*?        timeout-minutes:/,'        timeout-minutes:')
    .replace(/          mkdir -p "\$REPORTS"[\s\S]*?          cd \.\.\/\.\.\n/,`          ${command}\n`);
  }
  if(gate.id==='build-test-041')expected=expected
   .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
   .replace('run: |\n          set -euo pipefail\n          NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-architecture-profile-contracts.mjs',
    `run: ${protocolSchemas} architecture-profile-gate --check`);
  if(gate.id==='build-test-027'){
   expected=expected.replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'');
   for(const family of ['report','evidence','config','waivers','comparison']){
    const command=`${protocolSchemas} ai-lint-gate ${family} --check`;
    assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
    expected=expected.replace(`NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-ai-lint-${family}-contracts.mjs`,command);
   }
  }
  if(gate.id==='build-test-029'){
   expected=expected.replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'');
   for(const [script,family] of [['waivers','ai-lint-waivers'],['waiver-input','waiver-input'],['waiver-audit','waiver-audit']]){
    const command=`${protocolSchemas} waiver-gate ${family} --check`;
    assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
    expected=expected.replace(`NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-${script}-contracts.mjs`,command);
   }
  }
  if(gate.id==='build-test-030'){
   const command=`${foundationContracts} context-budget`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace('        # Needs the binary built above; the schema-only Ajv list in the\n        # contracts job never builds one (R2-B1).\n','')
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('run: |\n          set -euo pipefail\n          NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-context-budget-contracts.mjs',`run: ${command}`);
  }
  if(gate.id==='build-test-031'){
   const command=`${protocolSchemas} coupling-gate --check`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('run: |\n          set -euo pipefail\n          NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-coupling-contracts.mjs',`run: ${command}`);
  }
  if(gate.id==='build-test-033')expected=expected
   .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-framework-lift-contracts.mjs --family "$family"',`${protocolSchemas} framework-lift-gate "$family" --check`)
   .replace('node scripts/gen-framework-lift-v11.mjs --check',`${protocolSchemas} framework-lift-v11 --check`)
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-framework-lift-v11.mjs',`${protocolSchemas} framework-lift-v11-gate --check`);
  if(gate.id==='build-test-034'){
   const command=`${foundationContracts} run-history-cli`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('run: |\n          set -euo pipefail\n          NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-run-history-cli.mjs',`run: ${command}`);
  }
  if(gate.id==='build-test-037'){
   const live=`${foundationContracts} search-cli`;
   const benchmark=`${foundationContracts} search-benchmark`;
   for(const command of [live,benchmark])assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-search-cli.mjs',live)
    .replace('node scripts/bench-search.mjs',benchmark);
  }
  if(gate.id==='build-test-016'){
   const stdio=`${protocolSchemas} mcp-stdio --check`;
   const notifications=`${protocolSchemas} mcp-notifications --check`;
   for(const command of [stdio,notifications])assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-mcp-stdio.mjs',stdio)
    .replace('node scripts/test-mcp-notifications.mjs',notifications);
  }
  if(gate.id==='build-test-045'){
   const command=`${foundationContracts} provider --require-binary`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('run: |\n          set -euo pipefail\n          NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-provider-contracts.mjs',`run: ${command}`);
  }
  if(gate.id==='build-test-043'){
   const command=`${protocolSchemas} managed-gate --check`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/gen-managed-contracts.mjs --check',`${protocolSchemas} managed --check`)
    .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-managed-contracts.mjs',command);
  }
  if(gate.id==='build-test-052'){
   const command=`${foundationContracts} classification-cli`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected.replace('node scripts/test-classification-cli.mjs',command);
  }
  if(gate.id==='build-test-038'){
   for(const scenario of ['contracts','cli','transactions','extended','defaults','enum-wire','command-results','bindings','errors','symbols','query-inputs','emissions','ownership']){
    expected=expected.replace(`NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-change-${scenario}.mjs`,`${changeContracts} ${scenario}`);
   }
   for(const gate of ['query-input-bindings','query-transport-bindings','ownership-contracts']){
    expected=expected.replace(`NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-${gate}.mjs`,`${changeContracts} ${gate}`);
   }
  }
  if(gate.id==='build-test-039'){
   expected=expected.replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'');
   for(const gate of ['fix-contracts','fix-cli']){
    expected=expected.replace(`NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-${gate}.mjs`,`${changeContracts} ${gate}`);
   }
  }
  if(gate.id==='build-test-040'){
   const command=`${foundationContracts} explain`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected
    .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
    .replace('run: |\n          set -euo pipefail\n          NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-explain-contracts.mjs',`run: ${command}`);
  }
  if(gate.id==='build-test-042')expected=expected
   .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-format-contracts.mjs',`${foundationContracts} format-contracts`)
   .replace('node scripts/test-format-cli.mjs',`${foundationContracts} format-cli`)
   .replace('node scripts/test-format-atomic.mjs',`${foundationContracts} format-atomic`)
   .replace('node scripts/test-format-portability.mjs',`${foundationContracts} format-portability`);
  // The original test set is now partitioned between two mandatory jobs;
  // selectGroups/checkCoverage prove the union, and both commands are pinned above.
  if(gate.id==='build-test-056')expected=expected.replace('run: node scripts/ci-rust-tests.mjs',`run: ${rustTests} --lane=core`);
  if(gate.id==='build-test-057')expected=expected
   .replace(`        env:\n          LEKALO_AJV_NODE_PATH: ${expr('runner.temp')}/lekalo-ajv-8.20.0/node_modules\n`,'')
   .replace('node scripts/run-golden.mjs --verify',`${goldenFixtures} run --verify`)
   .replace('node scripts/test-golden-diagnostic-coverage.mjs',`${goldenFixtures} diagnostic-coverage`)
   .replace('node scripts/test-golden-determinism.mjs',`${goldenFixtures} determinism`)
   .replace('node scripts/test-golden-planner-e2e.mjs',`${goldenFixtures} planner-e2e`)
   .replace('node scripts/test-golden-normalization.mjs',`${goldenFixtures} normalization`)
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-golden-update-policy.mjs',`${goldenFixtures} update-policy`);
  if(gate.id==='build-test-058')expected=expected
   .replace('node scripts/gen-discovery-scope-contracts.mjs --check',`${foundationContracts} discovery-schema --check`)
   .replace('NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-discovery-scope-contracts.mjs',`${foundationContracts} discovery`);
  if(gate.id==='build-test-059')expected=expected
   .replace('node scripts/test-docs-ownership.mjs',docsMaintenance)
   .replace('node scripts/test-fixture-git.mjs',fixtureGitTest)
   .replace('node scripts/test-docs-examples.mjs',docsReplay);
  if(gate.id==='build-test-078')expected=expected
   .replace('node scripts/test-domain-workspace.mjs',`${foundationContracts} domain-workspace`);
  if(gate.id==='build-test-079'){
   const command=`${structureContracts} install-prompt`;
   assert.equal(assertRuntimeCommand(command,{graph}).job,gate.owner);
   expected=expected.replace('node scripts/test-install-prompt.mjs',command);
  }
  if(gate.id==='build-test-014')expected=expected
    .replace('node scripts/test-watch-faults.mjs','./target/test-fixtures/debug/watch-cli-probe faults')
    .replace('node scripts/test-watch-successor.mjs','./target/test-fixtures/debug/watch-cli-probe successor');
  const matches=Object.values(graph).flatMap(job=>job.steps.filter(s=>s.name===gate.name).map(s=>({job,s})));
  assert.equal(matches.length,1,`${gate.id}: one owner`);assert.equal(matches[0].job.id,gate.owner,`${gate.id}: wrong owner`);
  assert.equal(matches[0].s.raw,expected,`${gate.id}: gate arguments/env/conditions/timeout changed`);
  if(matches[0].s.run){const command=matches[0].s.run;commands.set(command,(commands.get(command)??0)+1);}
  if(['build-test-015','build-test-028'].includes(gate.id)){
   const owner=matches[0].job,position=owner.steps.indexOf(matches[0].s),setup=owner.steps[position-1];
   assert.equal(setup.uses,'dtolnay/rust-toolchain@stable');assert.equal(setup.condition,gate.condition,'Diagnostic toolchain must be failure-only');
  }
 }
 for(const [command,count] of commands)assert.equal(Object.values(graph).flatMap(j=>j.steps).filter(s=>s.run===command).length,count,'Unexpected repeated gate command');
 const windowsLaunch=`${foundationContracts} external-runtime --windows-launch`;
 assert.equal(assertRuntimeCommand(windowsLaunch,{graph,condition:"runner.os == 'Windows'"}).job,'cli-core');
 // Normalize only the reviewed opt-in and issue #194 lane routing; retain the frozen jobs and fork policy.
 const selfHostedOptIn="vars.LEKALO_USE_SELF_HOSTED == 'true' && ";
 const selectableLinuxJobs=new Set(['changes','ci-gate','clippy','contracts','contracts-rust','fmt','msrv','runtime-packages']);
 const changesJob=parent.changes;
 assert.ok(changesJob,'Missing changes lane-selector job');
 assert.deepEqual(changesJob.needs,[]);
 assert(!field(changesJob.raw,'if')&&!field(changesJob.raw,'continue-on-error'),'changes must run unconditionally');
 assert(changesJob.runner.includes(selfHostedOptIn),'changes: private runners must be opt-in');
 for(const key of ['mode','reason','areas',...LANE_KEYS])assert.equal(field(changesJob.raw,key,6),expr(`steps.select.outputs.${key}`),`changes output ${key}`);
 assert.equal(field(changesJob.steps[0].raw,'fetch-depth',10),'2','changes checkout must fetch merge parents (fetch-depth: 2)');
 const selectorToolchain=changesJob.steps.findIndex(s=>s.uses==='dtolnay/rust-toolchain@stable'&&!s.condition);
 const selectorTest=changesJob.steps.findIndex(s=>s.run===laneTest&&!s.condition);
 const selector=changesJob.steps.findIndex(s=>s.run===`${laneRun} --github-output "$GITHUB_OUTPUT"`&&!s.condition);
 assert(selectorToolchain>0&&selectorTest>selectorToolchain&&selector>selectorTest,'changes must set up Rust, test the policy and run the selector');
 assert.equal(field(changesJob.steps[selector].raw,'id',8),'select');
 const gateJob=parent['ci-gate'];
 assert.ok(gateJob,'Missing ci-gate required aggregator job');
 assert.equal(field(gateJob.raw,'if'),'always()','ci-gate must run with if: always()');
 assert(!field(gateJob.raw,'continue-on-error'),'ci-gate must not allow continue-on-error');
 assert(gateJob.runner.includes(selfHostedOptIn),'ci-gate: private runners must be opt-in');
 assert.deepEqual([...gateJob.needs].sort(),[...GATE_JOB_IDS].sort(),'ci-gate needs must match GATE_JOB_IDS');
 assert.deepEqual([...gateJob.needs].sort(),Object.keys(parent).filter(id=>id!=='ci-gate').sort(),'ci-gate must depend on every other job in ci.yml');
 const gateStep=gateJob.steps.find(s=>s.run===`${laneRun} --verify-gate`&&!s.condition);
 assert.ok(gateStep,'ci-gate must run the native verifier');
 const gateToolchain=gateJob.steps.findIndex(s=>s.uses==='dtolnay/rust-toolchain@stable'&&!s.condition);
 assert(gateToolchain>0&&gateToolchain<gateJob.steps.indexOf(gateStep),'ci-gate must set up Rust before verification');
 assert.equal(gateStep.env.NEEDS_JSON,expr('toJSON(needs)'),'ci-gate must pass toJSON(needs)');
 assert.equal(gateStep.env.GITHUB_REF,expr('github.ref'),'ci-gate must pass github.ref');
 const callerRouting={
  'contracts-rust':{needs:['changes'],ifExpr:"needs.changes.outputs.contracts_rust == 'true'",from:"    needs: changes\n    if: needs.changes.outputs.contracts_rust == 'true'\n",to:''},
  contracts:{needs:['changes','contracts-rust'],ifExpr:"needs.changes.outputs.contracts == 'true'",from:"    needs: [changes, contracts-rust]\n    if: needs.changes.outputs.contracts == 'true'\n",to:'    needs: contracts-rust\n'},
  fmt:{needs:['changes'],ifExpr:"needs.changes.outputs.rust_checks == 'true'",from:"    needs: changes\n    if: needs.changes.outputs.rust_checks == 'true'\n",to:''},
  clippy:{needs:['changes'],ifExpr:"needs.changes.outputs.rust_checks == 'true'",from:"    needs: changes\n    if: needs.changes.outputs.rust_checks == 'true'\n",to:''},
  msrv:{needs:['changes'],ifExpr:"needs.changes.outputs.rust_checks == 'true'",from:"    needs: changes\n    if: needs.changes.outputs.rust_checks == 'true'\n",to:''},
  'runtime-packages':{needs:['changes','contracts-rust'],ifExpr:"needs.changes.outputs.runtime_packages == 'true'",from:"    needs: [changes, contracts-rust]\n    if: needs.changes.outputs.runtime_packages == 'true'\n",to:'    needs: contracts-rust\n'},
 };
 for(const [id,hash] of Object.entries(inventory.unchangedJobs)) {
  const job=parent[id];
  let raw=job?.raw??'';
  if(id in callerRouting) {
   const route=callerRouting[id];
   assert.deepEqual(job.needs,route.needs,`${id}: unexpected needs routing`);
   assert.equal(field(job.raw,'if'),route.ifExpr,`${id}: unexpected lane condition`);
   assert(!field(job.raw,'continue-on-error'),`${id}: mandatory lane`);
   assert(raw.includes(route.from),`${id}: expected reviewed routing lines`);
   raw=raw.replace(route.from,route.to);
  }
  if(selectableLinuxJobs.has(id)) {
   assert(job?.runner.includes(selfHostedOptIn),`${id}: private runners must be opt-in`);
   raw=raw.replace(`runs-on: ${job.runner}`,`runs-on: ${job.runner.replace(selfHostedOptIn,'')}`);
  }
  if(id==='contracts-rust') {
   const prepare=`${contractsCli} prepare "$RUNNER_TEMP/contracts-cli" --strip`;
   const upload=job.steps.find(step=>step.uses==='actions/upload-artifact@v7');
   const targetStep=job.steps.find(step=>step.name==="Keep the trusted worker's Cargo target outside checkout cleanup");
   const targetCommand=[
    'set -euo pipefail',
    'target=$(realpath -ms -- "$RUNNER_TEMP/../.lekalo-contracts-target")',
    'mkdir -p -- "$target"',
    'printf \'CARGO_TARGET_DIR=%s\\n\' "$target" >> "$GITHUB_ENV"',
   ].join('\n');
   const legacyTargetCommand=[
    "node --input-type=module <<'NODE'",
    "import { appendFileSync, mkdirSync } from 'node:fs';",
    "import { resolve } from 'node:path';",
    "const target = resolve(process.env.RUNNER_TEMP, '..', '.lekalo-contracts-target');",
    'mkdirSync(target, { recursive: true });',
    'appendFileSync(process.env.GITHUB_ENV, `CARGO_TARGET_DIR=${target}\\n`);',
    'NODE',
   ].join('\n');
   assert.equal(targetStep?.condition,"runner.environment == 'self-hosted'",'Only the trusted worker selects a persistent target');
   assert.equal(targetStep?.run,targetCommand,'Contracts Rust must select the existing Cargo target');
   const indented=run=>run.split('\n').map(line=>`          ${line}`).join('\n');
   raw=raw.replace(targetStep.raw,legacyReleaseNode+targetStep.raw.replace(indented(targetCommand),indented(legacyTargetCommand)));
   assert(job.steps.some(step=>step.run===prepare),'Contracts CLI handoff must be outside Cargo cache');
   assert.equal(field(upload.raw,'path',10),`${expr('runner.temp')}/contracts-cli/`);
   raw=raw.replace(prepare,'node scripts/ci-contracts-cli.mjs prepare target/contracts-cli --strip')
    .replace(`path: ${expr('runner.temp')}/contracts-cli/`,'path: target/contracts-cli/');
  }
  if(id==='release-version') {
   const verifier=job.steps.findIndex(step=>step.run===releaseVersion&&!step.condition);
   assert(verifier>0&&job.steps.slice(0,verifier).some(step=>step.uses==='dtolnay/rust-toolchain@stable'&&!step.condition),'Tag gate must run the native version check');
   raw=raw.replace('      - uses: dtolnay/rust-toolchain@stable\n',legacyReleaseNode+'      - uses: dtolnay/rust-toolchain@stable\n')
     .replace(releaseVersion,'node scripts/release.mjs check-version');
  }
  if(['contracts','runtime-packages'].includes(id)) {
   const command=`${contractsCli} verify target/debug`;
   const receive=job.steps.findIndex(step=>step.uses==='actions/download-artifact@v8');
   const verify=job.steps.findIndex(step=>step.run===command&&!step.condition);
   assert(receive>0&&verify>receive,`${id}: Rust verification must follow the download`);
   const bootstrap=id==='contracts'?job.steps.find(step=>step.uses==='dtolnay/rust-toolchain@stable'):job.steps[receive-1];
   if(id==='contracts')assert(job.steps.indexOf(bootstrap)<job.steps.findIndex(step=>step.run===provisionCommand),'Contracts must set up Rust before provisioning');
   assert.equal(bootstrap.raw,'      - uses: dtolnay/rust-toolchain@stable',`${id}: prepare Rust before the handoff`);
   raw=raw.replace(bootstrap.raw+'\n','').replace(command,'node scripts/ci-contracts-cli.mjs verify target/debug');
   if(id==='contracts') {
    const tests=`${ciTests} --bin ci-contracts-cli --test contracts_handoff`;
    assert(job.steps.some(step=>step.run?.split('\n').includes(tests)&&!step.condition),'Contracts must test its handoff');
    raw=raw.replace(tests,'node --test scripts/ci-contracts-cli.test.mjs');
    const rustPolicy=`${ciTests} --bin ci-rust-tests`;
    assert(job.steps.some(step=>step.run?.split('\n').includes(rustPolicy)&&!step.condition),'Contracts must test Rust suite ownership');
    raw=raw.replace(rustPolicy,'node --test scripts/ci-rust-tests.test.mjs');
    const mcpContracts=`${protocolSchemas} mcp-gate --check`;
    const mcpSchemas=`${protocolSchemas} mcp --check`;
    const mcpBoundaries=`${protocolSchemas} mcp-boundaries --check`;
    for(const command of [mcpContracts,mcpSchemas,mcpBoundaries])assert.equal(job.steps.filter(step=>step.run?.split('\n').includes(command)&&!step.condition).length,1,`Contracts must run ${command}`);
    const taskLinks=`${foundationContracts} task-links-contracts --schema-only`;
    assert.equal(job.steps.filter(step=>step.run?.split('\n').includes(taskLinks)&&!step.condition).length,1,'Contracts must run the Task Links schema checks');
    const nativeContracts=`${foundationContracts} native-gate-contracts`;
    const nativeOwners=job.steps.filter(step=>step.run?.split('\n').includes(nativeContracts)&&!step.condition);
    assert.equal(nativeOwners.length,1,'Contracts must run the native gate wire checks');
    raw=raw.replace(`          ${nativeContracts}\n`,'');
    raw=raw.replace('Provision exact Ajv 8.20.0 outside the checkout','Provision exact Ajv 8.20.0 and the OpenAPI validator outside the checkout')
     .replace('--no-save ajv@8.20.0\n',
     '--no-save ajv@8.20.0 @seriousme/openapi-schema-validator@2.8.0 ajv-draft-04@1.0.0 ajv-formats@3.0.1\n')
     .replace(`${contractVersions} --base HEAD^`,'node scripts/check-contract-versions.mjs --base HEAD^')
     .replace(contractVersionsTest,'node scripts/test-contract-versions.mjs')
     .replace(`${contractVersions} --registry`,'node scripts/test-versioning-contracts.mjs')
     .replace(registryUnion,'node scripts/check-registry-union.mjs')
     .replace(fixtureProvenance,'node scripts/test-fixture-provenance.mjs')
     .replace(fixtureGitTest,'node scripts/test-fixture-git.mjs')
     .replace(`${traceContracts} manifest`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-trace-contracts.mjs')
     .replace(`${traceContracts} evidence`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-trace-evidence-contracts.mjs')
     .replace(`${traceContracts} assessment`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-trace-assessment-contracts.mjs')
     .replace(`${protocolSchemas} watch-gate --check`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-watch-contracts.mjs')
     .replace(`${protocolSchemas} target-protocol-gate --check`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-target-protocol-contracts.mjs')
     .replace(`${docsMaintenance} -- --static`,'node scripts/test-docs-ownership.mjs --static')
     .replace(`${docsMaintenance} -- examples --static`,'node scripts/test-docs-examples.mjs --static')
     .replace(`${foundationContracts} model`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-model-ajv.mjs')
     .replace(`${foundationContracts} format-contracts`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-format-contracts.mjs')
     .replace(taskLinks,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-task-links-contracts.mjs --schema-only')
     .replace(mcpContracts,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-mcp-contracts.mjs')
     .replace(mcpSchemas,'node scripts/test-schema-json.mjs')
     .replace(mcpBoundaries,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-mcp-boundaries.mjs')
     .replace(`${foundationContracts} error-contracts`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-error-contracts.mjs')
     .replace(`${foundationContracts} lock-schema`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-lockfile-ajv.mjs')
     .replace(`${foundationContracts} lock\n`,'node scripts/test-lockfile-contracts.mjs\n')
     .replace(`${foundationContracts} storage-mysql-binding`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-storage-mysql-binding.mjs')
     .replace(`${foundationContracts} run-history-contracts`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-run-history-contracts.mjs')
     .replace(`${foundationContracts} inspect`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-inspect-contracts.mjs')
     .replace(`${foundationContracts} provider --require-binary`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-provider-contracts.mjs')
     .replace(`${foundationContracts} search-contracts`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-search-contracts.mjs')
     .replace(`${foundationContracts} explain --schema-only`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-explain-contracts.mjs --schema-only')
     .replace(`${foundationContracts} openapi`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-openapi-contracts.mjs')
     .replace(`${structureContracts} check`,'node scripts/check-structure.mjs')
     .replace(`${structureContracts} contracts`,'node scripts/test-structure-contracts.mjs')
     .replace(`${structureContracts} model`,'node scripts/check-model.mjs')
     .replace(`${structureContracts} model-contracts`,'node scripts/test-model-contracts.mjs')
     .replace('        # The catalog and custody checks run without the product binary. The','        # Catalog/hygiene/adapter-shared are Node-only. The')
     .replace(`${goldenFixtures} hygiene`,'node scripts/test-golden-hygiene.mjs')
     .replace(`${goldenFixtures} adapter-shared`,'node scripts/test-golden-adapter-shared.mjs')
     .replace(`${goldenFixtures} catalog`,'NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-golden-catalog.mjs');
    for(const gate of ['adapter-manifest','diagnostics','validation','effect-graph','artifact-manifest','cache','authorization','target-profile','implementation','scenario','storage-engine-profile','storage-introspection','storage-engine','storage-projection','context','impact','requirements','doctor','ci-report','nfr','observed','bindings','classification','graph','query-model','contracted','expressions','extended-effects','invariant-transition','transaction-concurrency','semantic-diff','reference-evaluation','transport','client-sdk','orchestration']){
     const script=gate==='diagnostics'?'diagnostic':gate;
     raw=raw.replace(`${foundationContracts} ${gate}`,`NODE_PATH="$LEKALO_AJV_NODE_PATH" node scripts/test-${script}-contracts.mjs`);
    }
   }
  }
  if(id==='runtime-packages'){
   assert(job.steps.some(step=>step.run?.split('\n').includes(externalTest)&&!step.condition),'Runtime packages must test native provisioning');
   const nativeChecks=['external-runtime','binding-assessment','temporal-decisions'].map(gate=>`${foundationContracts} ${gate}`);
   for(const command of nativeChecks)assert(job.steps.some(step=>step.run?.split('\n').includes(command)&&!step.condition),`Missing runtime package gate ${command}`);
   const previousChecks=[
    'npm install --prefix "$RUNNER_TEMP/lekalo-ajv-8.20.0" --ignore-scripts --no-audit --no-fund --no-save ajv@8.20.0',
    'unset LEKALO_SERVICES LEKALO_PROJECT',
    'NODE_PATH="$RUNNER_TEMP/lekalo-ajv-8.20.0/node_modules" node --test --test-concurrency=1 scripts/test-external-tool.mjs scripts/test-external-runtime.mjs scripts/test-binding-assessment.mjs scripts/test-temporal-decisions.mjs',
   ];
   const commands=steps=>steps.map(line=>`          ${line}`).join('\n');
   raw=raw.replace(`          ${externalTest}\n`,'')
    .replace(commands(['unset LEKALO_SERVICES LEKALO_PROJECT',...nativeChecks]),commands(previousChecks))
    .replace(/\n\n$/,'\n');
  }
  assert.equal(digest(originalLocations(raw)),hash,`Unrelated job ${id} changed`);
 }
 assert.deepEqual(Object.keys(parent).sort(),['changes','ci-gate','platform',...Object.keys(inventory.unchangedJobs)].sort());
 assert.equal(digest(caller.slice(0,caller.indexOf('\njobs:'))),inventory.callerPreambleSha256,'Event/env/permission policy changed');
 checkReleasePolicy(release,inventory.releaseSha256);
 return {ok:true,gates:seen.size,platforms:3,jobsPerPlatform:Object.keys(graph).length};
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){try{console.log(JSON.stringify(checkPlatform()));}catch(e){console.error(e.message);process.exitCode=1;}}
