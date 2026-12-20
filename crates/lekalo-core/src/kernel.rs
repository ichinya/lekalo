#![recursion_limit = "512"]

//! Shared semantics and host services. This package never depends on
//! lekalo-workflows or lekalo-core. Public consumers import stable paths
//! re-exported by lekalo-core.

pub mod adapter_package;
pub mod adoption;
pub mod artifacts;
pub mod change;
pub mod classification;
pub mod contracted;
pub mod diagnostics;
pub mod diff;
pub mod digest;
pub mod error_contract;
pub mod format;
pub mod graph;
pub mod http_routes;
pub mod init;
pub mod ir;
#[path = "ai_lint/wire.rs"]
pub mod lint_wire;
pub mod literal;
pub mod loader;
pub mod lockfile;
pub mod managed;
pub mod native_gate;
pub mod native_symbols;
pub mod observed;
pub mod ownership;
pub mod parallel;
pub mod privacy;
#[path = "diagnostics/producer.rs"]
pub mod producer;
pub mod project_fs;
pub mod project_schema;
pub mod project_writer;
pub mod result;
pub mod runtime;
pub mod scenario;
pub mod target_protocol;
pub mod timings;
pub mod trace;
pub mod unique_json;
pub mod validator;
pub mod versioning;

pub use diagnostics::DataObject;
pub use result::{Capability, DomainResult, ReasonCode, Status, CAPABILITY_UNAVAILABLE, CLI_USAGE};
