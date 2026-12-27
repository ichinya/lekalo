mod golden_adapter_shared;
mod golden_hygiene;

use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

const SUITE: &str = "tests/fixtures/suite";

struct Gate {
    name: &'static str,
    errors: Vec<String>,
}

impl Gate {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            errors: Vec::new(),
        }
    }

    fn report(self, detail: Value) -> (bool, Value) {
        if self.errors.is_empty() {
            let mut report = json!({"ok": true, "gate": self.name});
            report
                .as_object_mut()
                .unwrap()
                .extend(detail.as_object().unwrap().clone());
            (true, report)
        } else {
            (
                false,
                json!({"ok": false, "gate": self.name, "errors": self.errors}),
            )
        }
    }
}

fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    fn collect(directory: &Path, paths: &mut Vec<PathBuf>) -> Result<()> {
        let mut children = fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
        children.sort_by_key(fs::DirEntry::file_name);
        for child in children {
            let path = child.path();
            let kind = child.file_type()?;
            if kind.is_dir() {
                collect(&path, paths)?;
            } else if kind.is_file() {
                paths.push(path);
            } else {
                return Err(format!(
                    "fixture path must be a regular file or directory: {}",
                    path.display()
                )
                .into());
            }
        }
        Ok(())
    }
    let mut paths = Vec::new();
    collect(directory, &mut paths)?;
    Ok(paths)
}

fn logical(root: &Path, file: &Path) -> Result<String> {
    let relative = file.strip_prefix(root)?;
    let path = relative.to_str().ok_or("fixture path is not UTF-8")?;
    Ok(path.replace('\\', "/"))
}

fn run() -> Result<(bool, Value)> {
    let root = env::current_dir()?;
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [gate] if gate == "adapter-shared" => golden_adapter_shared::verify(&root),
        [gate] if gate == "hygiene" => golden_hygiene::verify(&root),
        _ => Err("Usage: golden-fixture-gates adapter-shared|hygiene".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok((true, report)) => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::SUCCESS
        }
        Ok((false, report)) => {
            eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
