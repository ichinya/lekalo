#![recursion_limit = "512"]

//! Governance and workflow engines built on lekalo-kernel and lekalo-analysis.
//! This package never depends on lekalo-core; public consumers import stable
//! paths re-exported by lekalo-core.

#[allow(unused_imports)]
pub(crate) use lekalo_analysis::{
    cache, context, context_budget, doctor, effects, explain, expressions, extended_effects, fix,
    impact, implementation, inspect, invariant_transition, metrics_export, reference_evaluation,
    run_history, task_links, transaction_concurrency,
};
#[allow(unused_imports)]
pub(crate) use lekalo_kernel::{
    adapter_package, adoption, artifacts, change, classification, diagnostics, diff, digest,
    error_contract, format, graph, ir, literal, loader, lockfile, observed, parallel, privacy,
    project_fs, project_writer, result, runtime, scenario, target_protocol, timings, trace,
    validator, versioning, DomainResult,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use lekalo_kernel::{
    contracted, http_routes, init, lint_wire, managed, native_gate, native_symbols, ownership,
    producer, project_schema, unique_json, Capability, DataObject, ReasonCode, Status,
    CAPABILITY_UNAVAILABLE, CLI_USAGE,
};

pub mod adapter_conformance;
pub mod ai_lint;
pub mod authorization;
pub mod client_sdk;
pub mod coupling;
pub mod nfr;
pub mod openapi;
pub mod orchestration;
pub mod query_model;
pub mod requirements;
pub mod scenario_evidence;
pub mod storage_projection;
pub mod target_profile;
pub mod transport_http;
pub mod transport_mcp;
pub mod waivers;
pub mod watch;
