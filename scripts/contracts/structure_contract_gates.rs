mod foundation_model;
mod model_contract_test;
mod model_reference;
mod model_shape;
mod structure_contract_test;
mod structure_paths;
mod structure_prompt;
mod structure_reference;

use lekalo_contract_gates::{repository, Result};
use std::process::ExitCode;

fn run() -> Result<u8> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir()?;
    match args.as_slice() {
        [gate, options @ ..] if gate == "model" => {
            let (code, document) = model_reference::run(options, &cwd, repository())?;
            structure_reference::emit(code, document)
        }
        [gate] if gate == "model-contracts" => {
            structure_reference::emit(0, model_contract_test::verify(repository())?)
        }
        [gate, options @ ..] if gate == "check" => {
            let project = std::env::var("LEKALO_PROJECT").ok();
            let (code, document) = structure_reference::run(options, &cwd, repository(), project.as_deref());
            structure_reference::emit(code, document)
        }
        [gate] if gate == "contracts" => {
            structure_reference::emit(0, structure_contract_test::verify(repository())?)
        }
        [gate] if gate == "install-prompt" => {
            structure_reference::emit(0, structure_prompt::verify(repository())?)
        }
        _ => Err("Usage: structure-contract-gates contracts|install-prompt|check [--project DIR|--find-root [--from DIR]|--validate-path PATH]|model [--project DIR|--check-id ID]|model-contracts".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
