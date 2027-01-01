//! Consolidated integration test binary for `lekalo-cli` subprocess suites.
//!
//! Grouping these suites into one binary avoids linking dozens of duplicate
//! test executables while preserving every test module and file path.

#[path = "../../../tests/fixtures/target-protocol/fake-adapter/fixture.rs"]
mod fake_adapter;

#[path = "adapter_test.rs"]
mod adapter_test;
#[path = "authorization.rs"]
mod authorization;
#[path = "bindings.rs"]
mod bindings;
#[path = "bootstrap.rs"]
mod bootstrap;
#[path = "cache.rs"]
mod cache;
#[path = "change.rs"]
mod change;
#[path = "ci_report.rs"]
mod ci_report;
#[path = "compatibility.rs"]
mod compatibility;
#[path = "context.rs"]
mod context;
#[path = "context_budget.rs"]
mod context_budget;
#[path = "contract_package.rs"]
mod contract_package;
#[path = "contracted.rs"]
mod contracted;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "diff.rs"]
mod diff;
#[path = "doctor.rs"]
mod doctor;
#[path = "effects.rs"]
mod effects;
#[path = "explain.rs"]
mod explain;
#[path = "expressions.rs"]
mod expressions;
#[path = "format.rs"]
mod format;
#[path = "generate.rs"]
mod generate;
#[path = "generate_orchestrate.rs"]
mod generate_orchestrate;
#[path = "graph.rs"]
mod graph;
#[path = "impact.rs"]
mod impact;
#[path = "init.rs"]
mod init;
#[path = "init_scope.rs"]
mod init_scope;
#[path = "inspect.rs"]
mod inspect;
#[path = "ir.rs"]
mod ir;
#[path = "load.rs"]
mod load;
#[path = "lock.rs"]
mod lock;
#[path = "mcp_r9.rs"]
mod mcp_r9;
#[path = "migrate.rs"]
mod migrate;
#[path = "module_api.rs"]
mod module_api;
#[path = "nfr.rs"]
mod nfr;
#[path = "observed.rs"]
mod observed;
#[path = "openapi.rs"]
mod openapi;
#[path = "parallel_determinism.rs"]
mod parallel_determinism;
#[path = "pilot.rs"]
mod pilot;
#[path = "portability.rs"]
mod portability;
#[path = "provider.rs"]
mod provider;
#[path = "query_model.rs"]
mod query_model;
#[path = "requirements.rs"]
mod requirements;
#[path = "runtime_platforms.rs"]
mod runtime_platforms;
#[path = "search.rs"]
mod search;
#[path = "storage.rs"]
mod storage;
#[path = "task_links.rs"]
mod task_links;
#[path = "timings.rs"]
mod timings;
#[path = "trace.rs"]
mod trace;
#[path = "trace_assessment.rs"]
mod trace_assessment;
#[path = "transport.rs"]
mod transport;
#[path = "update.rs"]
mod update;
#[path = "validate_semantic.rs"]
mod validate_semantic;

#[test]
fn all_cli_integration_test_files_are_registered() {
    let expected: std::collections::BTreeSet<&str> = [
        "adapter_test.rs",
        "authorization.rs",
        "bindings.rs",
        "bootstrap.rs",
        "cache.rs",
        "change.rs",
        "ci_report.rs",
        "cli.rs",
        "cli_suite.rs",
        "client_sdk.rs",
        "compatibility.rs",
        "contract_package.rs",
        "context.rs",
        "context_budget.rs",
        "contracted.rs",
        "diagnostics.rs",
        "diff.rs",
        "doctor.rs",
        "effects.rs",
        "explain.rs",
        "expressions.rs",
        "format.rs",
        "generate.rs",
        "generate_orchestrate.rs",
        "graph.rs",
        "history.rs",
        "impact.rs",
        "init.rs",
        "init_scope.rs",
        "inspect.rs",
        "ir.rs",
        "load.rs",
        "lock.rs",
        "mcp.rs",
        "mcp_harness.rs",
        "mcp_r5.rs",
        "mcp_r7.rs",
        "mcp_r8.rs",
        "mcp_r9.rs",
        "mcp_review.rs",
        "migrate.rs",
        "module_api.rs",
        "nfr.rs",
        "observed.rs",
        "openapi.rs",
        "parallel_determinism.rs",
        "pilot.rs",
        "portability.rs",
        "provider.rs",
        "query_model.rs",
        "requirements.rs",
        "runtime_platforms.rs",
        "search.rs",
        "storage.rs",
        "task_links.rs",
        "timings.rs",
        "trace.rs",
        "trace_assessment.rs",
        "transport.rs",
        "update.rs",
        "validate_semantic.rs",
    ]
    .into_iter()
    .collect();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let actual: std::collections::BTreeSet<String> = std::fs::read_dir(&dir)
        .expect("read crates/lekalo-cli/tests")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            (entry.file_type().ok()?.is_file() && name.ends_with(".rs")).then_some(name)
        })
        .collect();
    let missing: Vec<_> = actual
        .iter()
        .filter(|name| !expected.contains(name.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "unregistered lekalo-cli integration test file(s): {missing:?}; add to cli_suite.rs or crates/lekalo-cli/Cargo.toml"
    );
}
