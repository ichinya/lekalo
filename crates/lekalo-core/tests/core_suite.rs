//! Consolidated integration test binary for CWD-independent `lekalo-core` suites.
//!
//! Grouping these suites into one binary avoids linking dozens of duplicate
//! test executables while preserving every test module and file path.

#[path = "../../../tests/fixtures/target-protocol/fake-adapter/fixture.rs"]
mod fake_adapter;

#[path = "adapter_conformance.rs"]
mod adapter_conformance;
#[path = "artifact_manifest.rs"]
mod artifact_manifest;
#[path = "change.rs"]
mod change;
#[path = "contracted.rs"]
mod contracted;
#[path = "coupling.rs"]
mod coupling;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "explain.rs"]
mod explain;
#[path = "expressions.rs"]
mod expressions;
#[path = "invariant_transition.rs"]
mod invariant_transition;
#[path = "lockfile.rs"]
mod lockfile;
#[path = "module_api.rs"]
mod module_api;
#[path = "native_scan.rs"]
mod native_scan;
#[cfg(any(unix, windows))]
#[path = "project_fs_directory.rs"]
mod project_fs_directory;
#[path = "project_schema.rs"]
mod project_schema;
#[path = "scenario.rs"]
mod scenario;
#[path = "storage_engine.rs"]
mod storage_engine;
#[path = "storage_engine_profile.rs"]
mod storage_engine_profile;
#[path = "storage_introspection.rs"]
mod storage_introspection;
#[path = "storage_projection.rs"]
mod storage_projection;
#[path = "target_discovery.rs"]
mod target_discovery;
#[path = "target_profiles.rs"]
mod target_profiles;
#[path = "target_protocol.rs"]
mod target_protocol;
#[path = "trace.rs"]
mod trace;
#[path = "versioning.rs"]
mod versioning;

#[test]
fn all_core_integration_test_files_are_registered() {
    let expected: std::collections::BTreeSet<&str> = [
        "adapter_conformance.rs",
        "artifact_manifest.rs",
        "authorization.rs",
        "bindings.rs",
        "change.rs",
        "client_sdk.rs",
        "context.rs",
        "contracted.rs",
        "core_cwd_suite.rs",
        "core_suite.rs",
        "coupling.rs",
        "dataflow.rs",
        "diagnostics.rs",
        "diff.rs",
        "effects.rs",
        "error_contract.rs",
        "explain.rs",
        "expressions.rs",
        "extended_effects.rs",
        "format.rs",
        "graph.rs",
        "impact.rs",
        "implementation.rs",
        "init_adopt_boundary.rs",
        "inspect.rs",
        "invariant_transition.rs",
        "ir.rs",
        "kernel_boundary.rs",
        "lockfile.rs",
        "mcp.rs",
        "module_api.rs",
        "native_scan.rs",
        "nfr.rs",
        "nfr_report.rs",
        "observed.rs",
        "openapi_render.rs",
        "portability.rs",
        "project_fs_directory.rs",
        "project_schema.rs",
        "query_transport.rs",
        "reference_evaluation.rs",
        "requirements.rs",
        "scenario.rs",
        "search.rs",
        "storage_engine.rs",
        "storage_engine_profile.rs",
        "storage_introspection.rs",
        "storage_projection.rs",
        "target_discovery.rs",
        "target_profiles.rs",
        "target_protocol.rs",
        "target_protocol_boundaries.rs",
        "target_protocol_security.rs",
        "target_transport_unix.rs",
        "task_links.rs",
        "task_links_execution.rs",
        "trace.rs",
        "trace_assessment.rs",
        "transaction_concurrency.rs",
        "transport_http.rs",
        "versioning.rs",
        "worklog_changelog.rs",
    ]
    .into_iter()
    .collect();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let actual: std::collections::BTreeSet<String> = std::fs::read_dir(&dir)
        .expect("read crates/lekalo-core/tests")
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
        "unregistered lekalo-core integration test file(s): {missing:?}; add to core_suite.rs, core_cwd_suite.rs, or crates/lekalo-core/Cargo.toml"
    );
}
