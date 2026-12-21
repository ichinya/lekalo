#![recursion_limit = "512"]

//! Domain analysis, effects, history, and evaluation engines built on lekalo-kernel.
//! This package never depends on lekalo-workflows or lekalo-core; public consumers
//! import stable paths re-exported by lekalo-core.

#[allow(unused_imports)]
pub(crate) use lekalo_kernel::{
    adapter_package, adoption, artifacts, change, classification, diagnostics, diff, digest,
    error_contract, format, graph, ir, literal, loader, lockfile, observed, parallel, privacy,
    project_fs, project_schema, project_writer, result, runtime, scenario, target_protocol,
    timings, trace, validator, versioning, DomainResult,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use lekalo_kernel::{
    contracted, http_routes, init, lint_wire, managed, native_gate, native_symbols, ownership,
    producer, unique_json, Capability, DataObject, ReasonCode, Status, CAPABILITY_UNAVAILABLE,
    CLI_USAGE,
};

pub mod cache;
pub mod context;
pub mod context_budget;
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
pub mod reference_evaluation;
pub mod run_history;
pub mod task_links;
pub mod transaction_concurrency;

pub use explain::refusal as explain_refusal;
