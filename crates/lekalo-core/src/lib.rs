#![recursion_limit = "512"]

//! Public API for Lekalo. The kernel owns the shared model and host.
//! The services below depend on it without introducing a reverse dependency.

// Keep internal workspace-only helpers out of the public facade.
pub use lekalo_analysis::{
    cache, context, context_budget, doctor, effects, explain, explain_refusal, expressions,
    extended_effects, fix, impact, implementation, inspect, invariant_transition, metrics_export,
    reference_evaluation, run_history, task_links, transaction_concurrency,
};
pub use lekalo_kernel::{
    adapter_package, adoption, artifacts, change, classification, contracted, diagnostics, diff,
    digest, error_contract, format, graph, http_routes, init, ir, loader, lockfile, managed,
    native_gate, native_symbols, observed, ownership, parallel, privacy, project_fs,
    project_schema, result, runtime, scenario, target_protocol, timings, trace, validator,
    versioning, Capability, DataObject, DomainResult, ReasonCode, Status, CAPABILITY_UNAVAILABLE,
    CLI_USAGE,
};
pub use lekalo_workflows::{
    adapter_conformance, ai_lint, authorization, client_sdk, coupling, nfr, openapi, orchestration,
    query_model, requirements, scenario_evidence, storage_projection, target_profile,
    transport_http, transport_mcp, waivers, watch,
};

pub mod architecture_profile;
pub mod binding_assessment;
pub mod ci_report;
pub mod contract_package;
pub mod dataflow;
pub mod framework_lift;
pub mod mcp;
pub mod module_api;
pub mod portability;
pub mod provider;
pub mod search;
pub mod storage_engine;
pub mod storage_engine_profile;
pub mod storage_introspection;
pub mod temporal_decisions;
pub mod worklog_changelog;

/// A syntactically valid request accepted by the foundation CLI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    Validate,
    Inspect { symbol: String },
    Impact { symbol: String },
    Context { symbol: String, budget: u64 },
}

impl Request {
    /// Return the capability this request will eventually invoke.
    pub const fn capability(&self) -> Capability {
        match self {
            Self::Validate => Capability::Validate,
            Self::Inspect { .. } => Capability::Inspect,
            Self::Impact { .. } => Capability::Impact,
            Self::Context { .. } => Capability::Context,
        }
    }

    /// Dispatch a request through the current foundation implementation.
    ///
    /// Issue #3 intentionally recognizes each command without implementing
    /// filesystem, model, graph, target, or provider behavior.
    pub fn dispatch(&self) -> DomainResult {
        DomainResult::unsupported(self.capability())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_request_dispatches_to_its_named_unavailable_capability() {
        let cases = [
            (Request::Validate, Capability::Validate),
            (
                Request::Inspect {
                    symbol: "planner.task".to_owned(),
                },
                Capability::Inspect,
            ),
            (
                Request::Impact {
                    symbol: "planner.task".to_owned(),
                },
                Capability::Impact,
            ),
            (
                Request::Context {
                    symbol: "planner.task".to_owned(),
                    budget: 512,
                },
                Capability::Context,
            ),
        ];

        for (request, capability) in cases {
            let result = request.dispatch();
            assert_eq!(request.capability(), capability);
            assert_eq!(result.status(), Status::Unsupported);
            assert_eq!(result.exit_code(), 4);
            assert_eq!(result.capability(), Some(capability));
            let reasons = result.reason_codes();
            assert_eq!(reasons.len(), 1);
            assert_eq!(reasons[0].as_str(), CAPABILITY_UNAVAILABLE);
        }
    }
}
