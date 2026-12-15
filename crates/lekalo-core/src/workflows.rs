#![recursion_limit = "512"]

//! Domain analysis, governance, and workflow engines built on lekalo-kernel.
//! This package never depends on lekalo-core; public consumers import stable
//! paths re-exported by lekalo-core.

pub(crate) use lekalo_kernel::{
    adapter_package, adoption, artifacts, change, classification, diagnostics, diff, digest,
    error_contract, format, graph, ir, literal, loader, lockfile, observed, privacy, project_fs,
    project_writer, result, runtime, scenario, target_protocol, trace, validator, versioning,
    DomainResult,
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
pub mod cache;
pub mod client_sdk;
pub mod context;
pub mod context_budget;
pub mod coupling;
pub mod doctor;
pub mod effects;
pub mod explain;
pub mod expressions;
pub mod extended_effects;
pub mod fix;
pub mod impact;
pub mod implementation;
pub mod inspect;
pub mod invariant_transition;
pub mod metrics_export;
pub mod nfr;
pub mod openapi;
pub mod orchestration;
pub mod query_model;
pub mod reference_evaluation;
pub mod requirements;
pub mod run_history;
pub mod scenario_evidence;
pub mod storage_projection;
pub mod target_profile;
pub mod task_links;
pub mod transaction_concurrency;
pub mod transport_http;
pub mod waivers;
pub mod watch;

pub use explain::refusal as explain_refusal;
