#![recursion_limit = "512"]

//! Shared semantics and host services. This package never depends on lekalo-core.
//! Public consumers import the stable paths re-exported by lekalo-core.

pub mod adapter_conformance;
pub mod adapter_package;
pub mod adoption;
pub mod ai_lint;
pub mod artifacts;
pub mod authorization;
pub mod cache;
pub mod change;
pub mod classification;
pub mod client_sdk;
pub mod context;
pub mod context_budget;
pub mod contracted;
pub mod coupling;
pub mod diagnostics;
pub mod diff;
pub mod digest;
pub mod doctor;
pub mod effects;
pub mod error_contract;
pub mod explain;
pub mod expressions;
pub mod extended_effects;
pub mod fix;
pub mod format;
pub mod graph;
pub mod http_routes;
pub mod impact;
pub mod implementation;
pub mod init;
pub mod inspect;
pub mod invariant_transition;
pub mod ir;
#[path = "ai_lint/wire.rs"]
pub mod lint_wire;
mod literal;
pub mod loader;
pub mod lockfile;
pub mod managed;
pub mod metrics_export;
pub mod native_gate;
pub mod native_symbols;
pub mod nfr;
pub mod observed;
pub mod openapi;
pub mod orchestration;
pub mod ownership;
pub mod privacy;
#[path = "diagnostics/producer.rs"]
pub mod producer;
pub mod project_fs;
pub mod project_schema;
mod project_writer;
pub mod query_model;
pub mod reference_evaluation;
pub mod requirements;
pub mod result;
pub mod run_history;
pub mod runtime;
pub mod scenario;
pub mod scenario_evidence;
pub mod storage_projection;
pub mod target_profile;
pub mod target_protocol;
pub mod task_links;
pub mod trace;
pub mod transaction_concurrency;
pub mod transport_http;
mod unique_json;
pub mod validator;
pub mod versioning;
pub mod waivers;
pub mod watch;

pub use diagnostics::DataObject;
pub use explain::refusal as explain_refusal;
pub use result::{Capability, DomainResult, ReasonCode, Status, CAPABILITY_UNAVAILABLE, CLI_USAGE};
