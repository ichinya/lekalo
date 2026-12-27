//! Offline tools for explicitly pinned Framework Lift evidence.
#[path = "framework_lift_research/archive.rs"]
mod archive;
#[path = "framework_lift_research/public_result.rs"]
mod public_result;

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
        [command, root, pin] if command == "public-result" => public(Path::new(root), pin, None),
        [command, root, pin, output] if command == "public-result" => {
            public(Path::new(root), pin, Some(Path::new(output)))
        }
        _ => Err(
            "Usage: framework-lift-research public-result ROOT MANIFEST_SHA256 [NEW_OUTPUT_JSON]"
                .into(),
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
