//! Consolidated integration test binary for `lekalo-core` suites that
//! temporarily change the process working directory.
//!
//! Every module shares [`CWD_LOCK`] so `set_current_dir` calls never race
//! across tests, while CWD-reading suites without `set_current_dir` run in
//! their own isolated `core_suite` binary.

pub(crate) static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) struct CwdGuard {
    original: std::path::PathBuf,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.original);
    }
}

pub(crate) fn lock_cwd_restore() -> CwdGuard {
    let lock = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let original = std::env::current_dir().expect("current dir");
    CwdGuard {
        original,
        _lock: lock,
    }
}

#[path = "authorization.rs"]
mod authorization;
#[path = "bindings.rs"]
mod bindings;
#[path = "context.rs"]
mod context;
#[path = "dataflow.rs"]
mod dataflow;
#[path = "diff.rs"]
mod diff;
#[path = "effects.rs"]
mod effects;
#[path = "error_contract.rs"]
mod error_contract;
#[path = "extended_effects.rs"]
mod extended_effects;
#[path = "format.rs"]
mod format;
#[path = "graph.rs"]
mod graph;
#[path = "impact.rs"]
mod impact;
#[path = "implementation.rs"]
mod implementation;
#[path = "inspect.rs"]
mod inspect;
#[path = "ir.rs"]
mod ir;
#[path = "nfr.rs"]
mod nfr;
#[path = "nfr_report.rs"]
mod nfr_report;
#[path = "observed.rs"]
mod observed;
#[path = "openapi_render.rs"]
mod openapi_render;
#[path = "portability.rs"]
mod portability;
#[path = "query_transport.rs"]
mod query_transport;
#[path = "reference_evaluation.rs"]
mod reference_evaluation;
#[path = "search.rs"]
mod search;
#[path = "task_links.rs"]
mod task_links;
#[path = "task_links_execution.rs"]
mod task_links_execution;
#[path = "transaction_concurrency.rs"]
mod transaction_concurrency;
#[path = "transport_http.rs"]
mod transport_http;
#[path = "worklog_changelog.rs"]
mod worklog_changelog;
