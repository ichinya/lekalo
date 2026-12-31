mod change_bindings;
mod change_cli;
mod change_command_results;
mod change_contracts;
mod change_defaults;
mod change_emissions;
mod change_enum_wire;
mod change_errors;
mod change_extended;
mod change_ownership;
mod change_query_inputs;
mod change_symbols;
mod change_transactions;
mod fix_cli;
mod fix_contracts;
mod harness;
mod ownership_contracts;
mod query_input_bindings;
mod query_transport_bindings;

use harness::Result;
use lekalo_contract_gates::diagnostic_registry;
use serde_json::Value;
use std::process::ExitCode;

const MODEL_WIRE: &[&str] = &[
    "model",
    "ir",
    "change-request",
    "change-plan",
    "change-receipt",
];
const DECLARATIONS: &[&str] = &[
    "lekalo/project.yaml",
    "lekalo/modules/tasks/module.yaml",
    "lekalo/modules/tasks/entities.yaml",
];
const ENTITIES: &str = "lekalo/modules/tasks/entities.yaml";
const CHANGE_WIRE: &[&str] = &["change-request", "change-plan", "change-receipt"];
const CHANGE_HISTORY_WIRE: &[&str] = &[
    "change-request",
    "change-plan",
    "change-receipt",
    "change-history",
];
const HISTORY: &str = "lekalo/change-history.json";

fn run() -> Result<Value> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [gate] => match gate.as_str() {
            lekalo_contract_gates::managed_fixture::ARG => lekalo_contract_gates::managed_fixture::inspect(),
            "extended" => change_extended::run(),
            "defaults" => change_defaults::run(),
            "enum-wire" => change_enum_wire::run(),
            "command-results" => change_command_results::run(),
            "bindings" => change_bindings::run(),
            "errors" => change_errors::run(),
            "symbols" => change_symbols::run(),
            "query-inputs" => change_query_inputs::run(),
            "emissions" => change_emissions::run(),
            "query-input-bindings" => query_input_bindings::run(),
            "query-transport-bindings" => query_transport_bindings::run(),
            "ownership" => change_ownership::run(),
            "ownership-contracts" => ownership_contracts::verify(),
            "contracts" => change_contracts::run(),
            "cli" => change_cli::verify(),
            "transactions" => change_transactions::verify(),
            "fix-contracts" => fix_contracts::run(),
            "fix-cli" => fix_cli::verify(),
            _ => Err(format!("Unknown Change contract gate: {gate}").into()),
        },
        [gate, flag] if gate == "ownership-contracts" && flag == "--write" => {
            ownership_contracts::write()?;
            Ok(Value::Null)
        }
        _ => Err("Usage: change-contract-gates <gate>\nGates: contracts, cli, transactions, extended, defaults, enum-wire, command-results, bindings, errors, symbols, query-inputs, emissions, query-input-bindings, query-transport-bindings, ownership, ownership-contracts [--write], fix-contracts, fix-cli".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            if !report.is_null() {
                println!("{report}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
