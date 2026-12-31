use super::*;

const CLASSIFICATION: &str =
    "cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates -- classification-cli";

fn inputs() -> Workflows {
    Workflows::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .expect("workflow inventory")
}

fn mutate(source: &str, from: &str, to: &str, all: bool) -> String {
    let changed = if all {
        source.replace(from, to)
    } else {
        source.replacen(from, to, 1)
    };
    assert_ne!(changed, source, "Mutation must change {from:?}");
    changed
}

#[test]
fn gates_keep_one_owner_and_their_arguments() {
    assert_eq!(
        inputs().verify().expect("platform guard"),
        json!({"ok":true,"gates":41,"externalGates":5,"platforms":3,"jobsPerPlatform":8}),
    );
}

macro_rules! rejects {
    ($($name:ident => ($from:expr,$to:expr $(,$all:expr)? $(,)?),)*) => {
        $(
            #[test]
            fn $name() {
                let mut data=inputs();
                data.callee=mutate(&data.callee,$from,$to,false $(|| $all)?);
                assert!(data.verify().is_err(), "{} must refuse", stringify!($name));
            }
        )*
    };
}

rejects! {
    conditional_core_adapters => (
        "      - name: Prebuild adapters for offline core tests\n",
        "      - name: Prebuild adapters for offline core tests\n        if: false\n",
    ),
    conditional_process_adapters => (
        "      - name: Prebuild adapters for offline process tests\n",
        "      - name: Prebuild adapters for offline process tests\n        if: false\n",
    ),
    wrong_sql_toolchain => ("go-version: '1.24.x'", "go-version: '1.23.x'"),
    conditional_sql_toolchain => (
        "      - uses: actions/setup-go@v6\n",
        "      - uses: actions/setup-go@v6\n        if: false\n",
    ),
    missing_external_service_build => (
        "      - name: Build pinned external services\n        run: cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --build-services\n",
        "",
    ),
    missing_qualification_prebuild => (
        "      - name: Build the core qualification test executable before its deadline\n        run: cargo test -p lekalo-kernel --lib --no-run --locked\n",
        "",
    ),
    conditional_qualification_prebuild => (
        "      - name: Build the core qualification test executable before its deadline\n",
        "      - name: Build the core qualification test executable before its deadline\n        if: false\n",
    ),
    conditional_external_service_build => (
        "      - name: Build pinned external services\n",
        "      - name: Build pinned external services\n        if: false\n",
    ),
    rust_barrier => ("  rust:\n","  rust:\n    needs: build-debug\n"),
    process_rust_barrier => ("  rust-process:\n","  rust-process:\n    needs: build-debug\n"),
    optional_process_rust => ("  rust-process:\n","  rust-process:\n    if: false\n"),
    core_rust_repeats_all_groups => ("--lane=core","--lane=all"),
    process_rust_repeats_core_groups => ("--lane=process","--lane=core"),
    conditional_process_group => (
        "      - name: Run CLI and Windows process fixtures independently",
        "      - name: Run CLI and Windows process fixtures independently\n        if: false",
    ),
    release_barrier => ("    needs: build-debug","    needs: [build-debug, build-release]"),
    cross_os_runner => ("runs-on: ${{ inputs.os }}","runs-on: ubuntu-24.04"),
    current_consumer_attempt => (
        "RUNTIME_PRODUCER_ATTEMPT: ${{ needs.build-debug.outputs.producer-attempt }}",
        "RUNTIME_PRODUCER_ATTEMPT: ${{ github.run_attempt }}",
    ),
    wrong_artifact_id => ("artifact-ids: ${{ needs.build-debug.outputs.artifact-id }}","artifact-ids: 123"),
    conditional_verification => (
        "      - name: \"Verify and install runtime before gates\"",
        "      - name: \"Verify and install runtime before gates\"\n        if: false",
    ),
    optional_consumer => ("  cli-core:\n","  cli-core:\n    continue-on-error: true\n"),
    optional_rust => (
        "  rust:\n    name: \"rust\"\n    if: inputs.run_rust",
        "  rust:\n    name: \"rust\"\n    if: false",
    ),
    fail_open_platform_input => (
        "      run_rust:\n        required: false\n        type: boolean\n        default: true",
        "      run_rust:\n        required: false\n        type: boolean\n        default: false",
    ),
    different_gate_arguments => ("golden-fixture-gates -- run --verify","golden-fixture-gates -- run --update"),
    missing_gate => (CLASSIFICATION,"echo skipped"),
    node_runtime_provision => (
        "      - uses: actions/checkout@v7\n",
        "      - uses: actions/checkout@v7\n      - uses: actions/setup-node@v7\n",
    ),
    node_runtime_invocation => (
        "      - uses: actions/checkout@v7\n",
        "      - uses: actions/checkout@v7\n      - run: node scripts/test-host.mjs\n",
    ),
    weaker_timeout => ("timeout-minutes: 3","timeout-minutes: 30"),
    disabled_assertions => ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS: \"true\"","CARGO_PROFILE_DEV_DEBUG_ASSERTIONS: \"false\""),
    missing_producer_binary => ("          cargo build -p lekalo-cli --bin lekalo --locked\n",""),
    rerun_name_collision => ("runtime-debug-${{ inputs.os }}-${{ github.run_attempt }}","runtime-debug-${{ inputs.os }}"),
    shortened_retention => ("retention-days: 7","retention-days: 1"),
    uncompressed_runtime_upload => ("compression-level: 6","compression-level: 0"),
    duplicate_gate_under_another_name => (
        "      - name: Run the classification CLI e2e gate (issue #87)",
        &format!("      - name: Unexpected duplicate\n        run: {CLASSIFICATION}\n      - name: Run the classification CLI e2e gate (issue #87)"),
    ),
}

#[test]
fn caller_keeps_event_policy_lane_routing_and_os_matrix() {
    for (from, to) in [
        (
            "os: [ubuntu-26.04, windows-latest, macos-latest]",
            "os: [ubuntu-26.04, windows-latest]",
        ),
        ("pull_request:", "pull_request_target:"),
        (
            "--bin ci-platform -- sources",
            "--bin ci-platform -- temp-env",
        ),
        ("fetch-depth: 2", "fetch-depth: 1"),
        ("if: always()", "if: success()"),
        (", runtime-packages]", "]"),
        ("if: needs.changes.outputs.contracts == 'true'", "if: false"),
    ] {
        let mut data = inputs();
        data.caller = mutate(&data.caller, from, to, false);
        assert!(data.verify().is_err(), "{from} mutation must refuse");
    }
}

#[test]
fn release_keeps_source_custody_and_grants_the_token_after_compilation() {
    let mut data = inputs();
    let original = data.release.clone();
    data.release = mutate(
        &original,
        "ref: ${{ needs.prepare.outputs.source-commit }}",
        "ref: ${{ github.sha }}",
        false,
    );
    assert!(data
        .verify()
        .expect_err("release source changed")
        .to_string()
        .contains("Release policy changed"));
    data.release = mutate(
        &original,
        "      - name: Build the release helper\n",
        "      - name: Build the release helper\n        env:\n          GH_TOKEN: fixture\n",
        false,
    );
    assert!(data
        .verify()
        .expect_err("release token moved earlier")
        .to_string()
        .contains("build the helper before passing the release token"));
}

#[test]
fn live_guards_resolve_local_workflows_and_the_artifact_handoff() -> Result<()> {
    let data = inputs();
    let caller = workflow::jobs(&data.caller)?;
    let mut graph = workflow::platform(&caller, &data.callee)?;
    for gate in [
        "privacy-evaluator-parity",
        "privacy-runtime",
        "privacy-leak-corpus",
    ] {
        workflow::runtime_gate(
            &graph,
            &format!("{CONTRACT} --bin foundation-contract-gates -- {gate}"),
            RuntimeGate::default(),
        )?;
    }
    for gate in ["mcp-gate", "mcp-boundaries"] {
        workflow::contracts_gate(
            &caller,
            &format!("{CONTRACT} --bin protocol-schema-tool -- {gate} --check"),
        )?;
    }
    workflow::runtime_gate(
        &graph,
        &format!("{CONTRACT} --bin protocol-schema-tool -- mcp-stdio --check"),
        RuntimeGate::default(),
    )?;
    graph
        .get_mut("cli-core")
        .unwrap()
        .steps
        .iter_mut()
        .find(|step| {
            step.run
                .as_deref()
                .is_some_and(|run| run.starts_with(&format!("{RUNTIME_ARTIFACTS} verify")))
        })
        .unwrap()
        .condition = Some("false".into());
    let coupling = format!("{CONTRACT} --bin protocol-schema-tool -- coupling-gate --check");
    let error = workflow::runtime_gate(&graph, &coupling, RuntimeGate::default())
        .expect_err("conditional handoff must refuse");
    assert_eq!(error.to_string(), "Conditional handoff");
    Ok(())
}

#[test]
fn setup_aliases_reject_unknown_names_duplicates_and_overrides() {
    for (source, message) in [
        ("      - *ci-unknown", "Unknown setup alias"),
        (
            "      - &ci-one\n        run: true\n      - &ci-one\n        run: true",
            "Duplicate setup anchor",
        ),
        (
            "      - &ci-one\n        run: true\n      - *ci-one\n        if: false",
            "Setup alias override",
        ),
    ] {
        assert_eq!(
            workflow::expand_setup_steps(source)
                .expect_err("invalid setup alias")
                .to_string(),
            message
        );
    }
}
