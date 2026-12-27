mod change_command_results;
mod change_defaults;
mod change_enum_wire;
mod change_extended;
mod harness;

use harness::Result;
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

fn run() -> Result<Value> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [gate] => match gate.as_str() {
            "extended" => change_extended::run(),
            "defaults" => change_defaults::run(),
            "enum-wire" => change_enum_wire::run(),
            "command-results" => change_command_results::run(),
            _ => Err(format!("Unknown Change contract gate: {gate}").into()),
        },
        _ => Err("Usage: change-contract-gates extended|defaults|enum-wire|command-results".into()),
    }
}

fn main() -> ExitCode {
    match run() {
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
