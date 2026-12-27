import assert from 'node:assert/strict';
import test from 'node:test';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {root,jobs,assertRuntimeCommand,assertRuntimeGate,assertContractsCommand,platformGraph,expandSetupSteps} from './lib/ci-workflow.mjs';
import {checkPlatform} from './check-ci-platform.mjs';
const caller=readFileSync(join(root,'.github/workflows/ci.yml'),'utf8').replaceAll('\r\n','\n');
const callee=readFileSync(join(root,'.github/workflows/ci-platform.yml'),'utf8').replaceAll('\r\n','\n');
const release=readFileSync(join(root,'.github/workflows/release.yml'),'utf8').replaceAll('\r\n','\n');
const classificationCli='cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates -- classification-cli';
test('host gates have one owner and preserve their commands',()=>assert.deepEqual(checkPlatform(),{ok:true,gates:46,platforms:3,jobsPerPlatform:8}));
const mutations=[
 ['missing external service build',s=>s.replace('      - name: Build pinned external services\n        run: cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --build-services\n','')],
 ['missing qualification prebuild',s=>s.replace('      - name: Build the core qualification test executable before its deadline\n        run: cargo test -p lekalo-kernel --lib --no-run --locked\n','')],
 ['conditional qualification prebuild',s=>s.replace('      - name: Build the core qualification test executable before its deadline\n','      - name: Build the core qualification test executable before its deadline\n        if: false\n')],
 ['conditional external service build',s=>s.replace('      - name: Build pinned external services\n','      - name: Build pinned external services\n        if: false\n')],
 ['Rust barrier',s=>s.replace('  rust:\n','  rust:\n    needs: build-debug\n')],
 ['process Rust barrier',s=>s.replace('  rust-process:\n','  rust-process:\n    needs: build-debug\n')],
 ['optional process Rust',s=>s.replace('  rust-process:\n','  rust-process:\n    if: false\n')],
 ['core Rust repeats all groups',s=>s.replace('--lane=core','--lane=all')],
 ['process Rust repeats core groups',s=>s.replace('--lane=process','--lane=core')],
 ['conditional process group',s=>s.replace('      - name: Run CLI and Windows process fixtures independently','      - name: Run CLI and Windows process fixtures independently\n        if: false')],
 ['release barrier',s=>s.replace('    needs: build-debug','    needs: [build-debug, build-release]')],
 ['cross-OS runner',s=>s.replace('runs-on: ${{ inputs.os }}','runs-on: ubuntu-24.04')],
 ['current consumer attempt',s=>s.replace('RUNTIME_PRODUCER_ATTEMPT: ${{ needs.build-debug.outputs.producer-attempt }}','RUNTIME_PRODUCER_ATTEMPT: ${{ github.run_attempt }}')],
 ['wrong artifact ID',s=>s.replace('artifact-ids: ${{ needs.build-debug.outputs.artifact-id }}','artifact-ids: 123')],
 ['conditional verification',s=>s.replace('      - name: "Verify and install runtime before gates"','      - name: "Verify and install runtime before gates"\n        if: false')],
 ['optional consumer',s=>s.replace('  cli-core:\n','  cli-core:\n    continue-on-error: true\n')],
 ['optional Rust',s=>s.replace('  rust:\n    name: "rust"\n    if: inputs.run_rust','  rust:\n    name: "rust"\n    if: false')],
 ['fail-open platform input default',s=>s.replace('      run_rust:\n        required: false\n        type: boolean\n        default: true','      run_rust:\n        required: false\n        type: boolean\n        default: false')],
 ['different gate arguments',s=>s.replace('golden-fixture-gates -- run --verify','golden-fixture-gates -- run --update')],
 ['missing gate',s=>s.replace(classificationCli,'echo skipped')],
 ['missing runtime provision',s=>s.replaceAll('uses: actions/setup-node@v7','uses: actions/checkout@v7')],
 ['weaker timeout',s=>s.replace('timeout-minutes: 3','timeout-minutes: 30')],
 ['disabled assertions',s=>s.replace('CARGO_PROFILE_DEV_DEBUG_ASSERTIONS: "true"','CARGO_PROFILE_DEV_DEBUG_ASSERTIONS: "false"')],
 ['missing producer binary',s=>s.replace('          cargo build -p lekalo-cli --bin lekalo --locked\n','')],
 ['rerun name collision',s=>s.replace('runtime-debug-${{ inputs.os }}-${{ github.run_attempt }}','runtime-debug-${{ inputs.os }}')],
 ['shortened retention',s=>s.replace('retention-days: 7','retention-days: 1')],
 ['uncompressed runtime uploads',s=>s.replace('compression-level: 6','compression-level: 0')],
 ['duplicate under another name',s=>s.replace('      - name: Run the classification CLI e2e gate (issue #87)',`      - name: Unexpected duplicate\n        run: ${classificationCli}\n      - name: Run the classification CLI e2e gate (issue #87)`)],
];
for(const [name,change] of mutations)test(`graph guard rejects ${name}`,()=>{const changed=change(callee);assert.notEqual(changed,callee,'Negative test must mutate its input');assert.throws(()=>checkPlatform({callee:changed}));});
test('caller cannot change event/fork policy, weaken lane routing, omit a gate job or remove an OS',()=>{
 assert.throws(()=>checkPlatform({caller:caller.replace('os: [ubuntu-26.04, windows-latest, macos-latest]','os: [ubuntu-26.04, windows-latest]')}));
 assert.throws(()=>checkPlatform({caller:caller.replace('pull_request:', 'pull_request_target:')}));
 assert.throws(()=>checkPlatform({caller:caller.replace('fetch-depth: 2','fetch-depth: 1')}));
 assert.throws(()=>checkPlatform({caller:caller.replace('if: always()','if: success()')}));
 assert.throws(()=>checkPlatform({caller:caller.replace(', runtime-packages]',']')}));
 assert.throws(()=>checkPlatform({caller:caller.replace("if: needs.changes.outputs.contracts == 'true'",'if: false')}));
});

test('release policy keeps source custody and grants the token after compilation',()=>{
 const movedSource=release.replace('ref: ${{ needs.prepare.outputs.source-commit }}','ref: ${{ github.sha }}');
 assert.notEqual(movedSource,release);
 assert.throws(()=>checkPlatform({release:movedSource}),/Release policy changed/);
 const tokenAtBuild=release.replace('      - name: Build the release helper\n',
  '      - name: Build the release helper\n        env:\n          GH_TOKEN: fixture\n');
 assert.notEqual(tokenAtBuild,release);
 assert.throws(()=>checkPlatform({release:tokenAtBuild}),/build the helper before passing the release token/);
});

test('live structural guards resolve the called workflow and pinned handoff',()=>{
 for(const script of ['test-privacy-evaluator-parity.mjs','test-privacy-runtime-cli.mjs','test-privacy-leak-corpus.mjs'])assertRuntimeGate(script);
 assertContractsCommand('cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- mcp-gate --check');assertContractsCommand('cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- mcp-boundaries --check');
 assertRuntimeCommand('cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- mcp-stdio --check');
 const graph=platformGraph();graph['cli-core'].steps.find(s=>s.run?.includes('ci-runtime-artifacts -- verify')).condition='false';
 assert.throws(()=>assertRuntimeCommand('cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- coupling-gate --check',{graph}),/Conditional handoff/);
});
test('unsupported aliases, duplicate anchors and overrides fail closed',()=>{
 assert.throws(()=>expandSetupSteps('      - *ci-unknown'),/Unknown/);
 assert.throws(()=>expandSetupSteps('      - &ci-one\n        run: true\n      - &ci-one\n        run: true'),/Duplicate/);
 assert.throws(()=>expandSetupSteps('      - &ci-one\n        run: true\n      - *ci-one\n        if: false'),/override/);
});
