mod binding_assessment_fixture;
mod explain_catalog;
mod external_runtime_fixture;
mod foundation_adapter;
mod foundation_ai_workspace;
mod foundation_artifacts;
mod foundation_attachments;
mod foundation_authorization;
mod foundation_behavior_attachments;
mod foundation_binding_assessment;
mod foundation_cache;
mod foundation_ci_report;
mod foundation_ci_report_smoke;
mod foundation_classification;
mod foundation_classification_cli;
mod foundation_client_sdk;
mod foundation_context;
mod foundation_context_budget;
mod foundation_context_budget_cli;
mod foundation_contract_package;
mod foundation_contracted;
mod foundation_diagnostics;
mod foundation_discovery;
mod foundation_doctor;
mod foundation_domain;
mod foundation_effects;
mod foundation_errors;
mod foundation_explain;
mod foundation_expressions;
mod foundation_external_runtime;
mod foundation_format;
mod foundation_format_atomic;
mod foundation_format_cli;
mod foundation_graph;
mod foundation_impact;
mod foundation_inspect;
mod foundation_lock;
mod foundation_model;
mod foundation_native_gate;
mod foundation_nfr;
mod foundation_observed;
mod foundation_openapi;
mod foundation_orchestration;
mod foundation_pilot_neutrality;
mod foundation_privacy_checker;
mod foundation_privacy_documents;
mod foundation_privacy_runtime;
mod foundation_provider;
mod foundation_query_model;
mod foundation_reference_evaluation;
mod foundation_requirements;
mod foundation_run_history;
mod foundation_run_history_cli;
mod foundation_scenario;
mod foundation_search;
mod foundation_search_bench;
mod foundation_search_live;
mod foundation_search_scoring;
mod foundation_semantic_diff;
mod foundation_storage;
mod foundation_storage_binding;
mod foundation_task_links;
mod foundation_temporal;
mod foundation_transport;
mod foundation_worklog;

mod privacy_evaluator_corpus;

use lekalo_contract_gates::{repository, unique_json, Contracts, Result, SchemaResource};
use serde_json::Value;
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

fn schema_names(names: &[(&str, &str)]) -> Result<Contracts> {
    schema_names_at(repository(), names)
}

fn schema_names_at(root: &Path, names: &[(&str, &str)]) -> Result<Contracts> {
    let resources = names
        .iter()
        .map(|(name, file)| {
            SchemaResource::read(root, name, file, Some(format!("https://dev.lekalo/{file}")))
        })
        .collect::<Result<Vec<_>>>()?;
    Contracts::compile(resources)
}

fn fixtures(path: &str) -> Result<Vec<String>> {
    fixtures_at(repository(), path)
}

fn fixtures_at(root: &Path, path: &str) -> Result<Vec<String>> {
    let mut names = fs::read_dir(root.join(path))?
        .map(|entry| {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| "fixture file name is not UTF-8")?;
            Ok(name)
        })
        .collect::<Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}

fn assert_source_tokens(path: &str, required: &[&str]) -> Result<()> {
    let source = fs::read_to_string(repository().join(path))?;
    for token in required {
        assert!(source.contains(token), "{path}: missing {token:?}");
    }
    Ok(())
}

fn read_unique_fixture(path: &str) -> Result<Value> {
    let source = fs::read_to_string(repository().join(path))?;
    unique_json::parse(&source).map_err(|error| format!("{path}: {error}").into())
}

fn canonical(value: &Value) -> String {
    let mut document = value.clone();
    document.sort_all_objects();
    document.to_string()
}

fn run(args: &[String]) -> Result<Value> {
    match args {
        [gate] => match gate.as_str() {
            "ai-workspace-contracts" => foundation_ai_workspace::verify(&env::current_dir()?),
            "context" => foundation_context::verify(),
            "context-budget" => foundation_context_budget::verify(&env::current_dir()?),
            "graph" => foundation_graph::verify(false),
            "impact" => foundation_impact::verify(),
            "inspect" => foundation_inspect::verify(&env::current_dir()?),
            "diagnostics" => foundation_diagnostics::diagnostics(),
            "explain" => foundation_explain::verify(&env::current_dir()?, false),
            "external-runtime" => foundation_external_runtime::verify(&env::current_dir()?, false),
            "validation" => foundation_diagnostics::validation(),
            "cache" => foundation_cache::verify(),
            "adapter-manifest" => foundation_adapter::verify(),
            "artifact-manifest" => foundation_artifacts::verify(),
            "implementation" => foundation_attachments::implementation(),
            "target-profile" => foundation_attachments::target_profile(),
            "authorization" => foundation_authorization::verify(),
            "extended-effects" => foundation_behavior_attachments::effects(),
            "invariant-transition" => foundation_behavior_attachments::transition(),
            "transaction-concurrency" => foundation_behavior_attachments::concurrency(),
            "effect-graph" => foundation_effects::verify(),
            "expressions" => foundation_expressions::verify(),
            "error-contracts" => foundation_errors::verify(),
            "format-contracts" => foundation_format::contracts(repository()),
            "format-atomic" => foundation_format_atomic::verify(&env::current_dir()?),
            "format-cli" => foundation_format_cli::verify(),
            "format-portability" => foundation_format::portability(),
            "query-model" => foundation_query_model::verify(),
            "contracted" => foundation_contracted::verify(),
            "contract-package" => foundation_contract_package::verify(),
            "model" => foundation_model::verify(),
            "observed" => foundation_observed::observed(),
            "openapi" => foundation_openapi::verify(&env::current_dir()?),
            "orchestration" => foundation_orchestration::verify(&env::current_dir()?),
            "provider" => foundation_provider::verify(&env::current_dir()?, false),
            "planner-model-neutrality" => foundation_pilot_neutrality::planner(&env::current_dir()?, false),
            "worklog-changelog-contracts" | "worklog-changelog-admission" | "worklog-changelog-impact" => foundation_worklog::check(gate),
            "worklog-changelog-neutrality" => foundation_pilot_neutrality::worklog(&env::current_dir()?),
            "privacy-checker" => foundation_privacy_checker::verify(&env::current_dir()?),
            "privacy-documents" => foundation_privacy_documents::verify(&env::current_dir()?),
            "privacy-evidence" => foundation_privacy_checker::verify_evidence(&env::current_dir()?),
            "privacy-policy-matrices" => foundation_privacy_checker::verify_policy_matrices(&env::current_dir()?),
            "privacy-evaluator-parity" => privacy_evaluator_corpus::verify(&env::current_dir()?),
            "privacy-runtime" => foundation_privacy_runtime::runtime(&env::current_dir()?),
            "privacy-leak-corpus" => foundation_privacy_runtime::leaks(&env::current_dir()?),
            "bindings" => foundation_observed::bindings(),
            "binding-assessment" => foundation_binding_assessment::verify(&env::current_dir()?),
            "nfr" => foundation_nfr::verify(),
            "reference-evaluation" => foundation_reference_evaluation::verify(),
            "requirements" => foundation_requirements::verify(),
            "run-history-contracts" => foundation_run_history::verify(&env::current_dir()?),
            "run-history-cli" => foundation_run_history_cli::verify(),
            "native-gate-contracts" => foundation_native_gate::verify(&env::current_dir()?),
            "task-links-contracts" => foundation_task_links::verify(&env::current_dir()?, false),
            "temporal-decisions" => foundation_temporal::verify(&env::current_dir()?),
            "semantic-diff" => foundation_semantic_diff::verify(),
            "scenario" => foundation_scenario::verify(),
            "search-contracts" => foundation_search::verify(&env::current_dir()?),
            "search-benchmark" => foundation_search_bench::verify(&env::current_dir()?),
            "search-cli" => foundation_search_live::verify(&env::current_dir()?),
            "storage-mysql-binding" => foundation_storage_binding::verify(&env::current_dir()?),
            "storage-engine" => foundation_storage::engine(),
            "storage-projection" => foundation_storage::projection(),
            "storage-engine-profile" => foundation_storage::engine_profile(),
            "storage-introspection" => foundation_storage::introspection(),
            "discovery" => foundation_discovery::verify(),
            "classification" => foundation_classification::verify(),
            "classification-cli" => foundation_classification_cli::verify(&env::current_dir()?),
            "client-sdk" => foundation_client_sdk::verify(),
            "transport" => foundation_transport::verify(),
            "ci-report" => foundation_ci_report::verify(),
            "doctor" => foundation_doctor::verify(),
            "domain-workspace" => foundation_domain::verify(),
            "lock" => foundation_lock::verify(),
            "lock-schema" => foundation_lock::schema_vectors(),
            _ => Err(format!("Unknown foundation contract gate: {gate}").into()),
        },
        [gate, flag, root] if gate == "format-contracts" && flag == "--root" => {
            foundation_format::contracts(&std::path::absolute(root)?)
        }
        [gate, directory] if gate == "ci-report-smoke" => {
            foundation_ci_report_smoke::verify(&env::current_dir()?, &std::path::absolute(directory)?)
        }
        [gate, flag] if gate == "planner-model-neutrality" && flag == "--write" => {
            foundation_pilot_neutrality::planner(&env::current_dir()?, true)
        }
        [gate, flag] if gate == "task-links-contracts" && flag == "--with-engine" => {
            foundation_task_links::with_engine(&env::current_dir()?)
        }
        [gate, flag] if gate == "task-links-contracts" && flag == "--schema-only" => {
            foundation_task_links::verify(&env::current_dir()?, true)
        }
        [gate, flag] if gate == "explain" && flag == "--schema-only" => {
            foundation_explain::verify(&env::current_dir()?, true)
        }
        [gate, flag] if gate == "external-runtime" && flag == "--windows-launch" => {
            foundation_external_runtime::verify(&env::current_dir()?, true)
        }
        [gate, flag] if gate == "explain-catalog" && matches!(flag.as_str(), "--check" | "--write") => {
            explain_catalog::write_or_check(&env::current_dir()?, flag == "--write")
        }
        [gate, flag] if gate == "graph" && flag == "--require-binary" => foundation_graph::verify(true),
        [gate, flag] if gate == "provider" && flag == "--require-binary" => {
            foundation_provider::verify(&env::current_dir()?, true)
        }
        [gate, flag]
            if gate == "discovery-schema" && matches!(flag.as_str(), "--check" | "--write") =>
        {
            foundation_discovery::schema_files(flag == "--write")
        }
        _ => Err(concat!(
            "Usage: foundation-contract-gates diagnostics|explain [--schema-only]|explain-catalog [--check|--write]|external-runtime [--windows-launch]|validation|cache|adapter-manifest|",
            "artifact-manifest|ai-workspace-contracts|implementation|target-profile|authorization|effect-graph|extended-effects|invariant-transition|transaction-concurrency|expressions|error-contracts|",
            "format-contracts|format-atomic|format-cli|format-portability|model|query-model|contracted|semantic-diff|scenario|observed|openapi|orchestration|bindings|binding-assessment|nfr|reference-evaluation|requirements|context|impact|storage-engine-profile|",
            "storage-introspection|storage-mysql-binding|storage-engine|storage-projection|discovery|doctor|ci-report|ci-report-smoke REPORT_DIRECTORY|client-sdk|transport|classification|classification-cli|domain-workspace|",
            "search-contracts|search-benchmark|search-cli|context-budget|inspect|provider [--require-binary]|run-history-contracts|run-history-cli|native-gate-contracts|planner-model-neutrality [--write]|worklog-changelog-{neutrality,contracts,impact,admission}|worklog-changelog-pilot --target php|go --profile strict|permissive [--case ID] [--expect-denied]|task-links-contracts [--schema-only|--with-engine]|temporal-decisions|privacy-checker|privacy-documents|privacy-evidence|privacy-policy-matrices|privacy-evaluator-parity|privacy-runtime|privacy-leak-corpus|lock|lock-schema|graph [--require-binary]|discovery-schema [--check|--write]",
        )
        .into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|gate| gate == "worklog-changelog-pilot")
    {
        return foundation_worklog::run_pilot(&args[1..]);
    }
    if let [gate, mode] = args.as_slice() {
        let service = match gate.as_str() {
            "binding-assessment-fixture" => Some(binding_assessment_fixture::service(mode)),
            "external-runtime-fixture" => Some(external_runtime_fixture::service(mode)),
            _ => None,
        };
        if let Some(service) = service {
            return match service {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            };
        }
    }
    match run(&args) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
