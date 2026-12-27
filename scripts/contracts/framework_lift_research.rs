//! Offline tools for explicitly pinned Framework Lift evidence.
#[path = "framework_lift_research/admission_probe.rs"]
mod admission_probe;
#[path = "framework_lift_research/archive.rs"]
mod archive;
#[path = "framework_lift_research/canonical.rs"]
mod canonical;
#[path = "framework_lift_research/history.rs"]
mod history;
#[path = "framework_lift_research/import.rs"]
mod import;
#[path = "framework_lift_research/public_result.rs"]
mod public_result;
#[path = "framework_lift_research/report.rs"]
mod report;

use archive::{fresh_output, raw_sha, write_new, Archive};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::env;
use std::path::Path;
use std::process::ExitCode;

fn public(root: &Path, pin: &str, output: Option<&Path>) -> Result<Value> {
    let archive = Archive::open(root, pin)?;
    let result = public_result::build(&archive)?;
    let Some(output) = output else {
        return Ok(result);
    };
    let path = fresh_output(output, &[root])?;
    let bytes = serde_json::to_string_pretty(&result)? + "\n";
    write_new(&path, bytes.as_bytes())?;
    Ok(
        json!({"ok":true,"verifiedFiles":archive.len(),"totals":result["totals"],"sha256":raw_sha(bytes)}),
    )
}

fn run(args: &[String]) -> Result<Value> {
    match args {
        [command, root, pin, original, output] if command == "history-preview" => {
            history::run(Path::new(root), pin, Path::new(original), Path::new(output))
        }
        [command, root, pin, output] if command == "import" => {
            import::run(Path::new(root), pin, Path::new(output))
        }
        [command, output @ ..] if command == "admission-probe" && output.len() <= 1 => {
            admission_probe::run(output.first().map(Path::new))
        }
        [command, root, pin] if command == "public-result" => public(Path::new(root), pin, None),
        [command, root, pin, output] if command == "public-result" => {
            public(Path::new(root), pin, Some(Path::new(output)))
        }
        [command, original, original_pin, admission, admission_pin, output, version @ ..]
            if command == "research-report" && version.len() <= 1 =>
        {
            report::publish(
                Path::new(original),
                original_pin,
                Path::new(admission),
                admission_pin,
                Path::new(output),
                version.first().map_or("1", String::as_str),
            )
        }
        _ => Err(
            "Usage: framework-lift-research public-result ROOT MANIFEST_SHA256 [NEW_OUTPUT_JSON]\n       framework-lift-research research-report ORIGINAL ORIGINAL_SHA256 ADMISSION ADMISSION_SHA256 NEW_OUTPUT_JSON [RECIPE_VERSION]\n       framework-lift-research admission-probe [NEW_OUTPUT_JSON]\n       framework-lift-research import ROOT MANIFEST_SHA256 NEW_OUTPUT_DIRECTORY\n       framework-lift-research history-preview ADMISSION ADMISSION_SHA256 ORIGINAL NEW_PROJECT".into(),
        ),
    }
}

fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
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
