mod golden_adapter_shared;
mod golden_apply;
mod golden_catalog;
mod golden_catalog_gate;
mod golden_checksums;
mod golden_coverage_author;
mod golden_determinism;
mod golden_diagnostic_coverage;
mod golden_hygiene;
mod golden_normalization;
mod golden_pair_author;
mod golden_planner;
mod golden_publication;
mod golden_run;
mod golden_task_links;
mod golden_update;
mod golden_update_policy;
mod golden_watch_author;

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
    relative
        .iter()
        .map(|part| {
            part.to_str()
                .ok_or_else(|| "fixture path is not UTF-8".into())
        })
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

fn write_json(file: &Path, document: &Value) -> Result<()> {
    write_bytes(
        file,
        (serde_json::to_string_pretty(document)? + "\n").as_bytes(),
    )
}

fn write_bytes(file: &Path, contents: &[u8]) -> Result<()> {
    let dir = file.parent().ok_or("missing output parent")?;
    let staging = if let Ok(metadata) = fs::metadata(file) {
        let staging = tempfile::NamedTempFile::new_in(dir)?;
        fs::set_permissions(staging.path(), metadata.permissions())?;
        staging
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(dir)?
        }
        #[cfg(not(unix))]
        tempfile::NamedTempFile::new_in(dir)?
    };
    fs::write(staging.path(), contents)?;
    staging.persist(file)?;
    Ok(())
}

fn run(args: &[String]) -> Result<(bool, Value)> {
    let root = env::current_dir()?;
    match args {
        [gate] if gate == "catalog" => golden_catalog_gate::verify(&root),
        [gate] if gate == "normalization" => golden_normalization::verify(&root),
        [gate] if gate == "adapter-shared" => golden_adapter_shared::verify(&root),
        [gate] if gate == "hygiene" => golden_hygiene::verify(&root),
        [gate] if gate == "diagnostic-coverage" => golden_diagnostic_coverage::verify(&root),
        [gate] if gate == "determinism" => golden_determinism::verify(&root, false),
        [gate] if gate == "planner-e2e" => golden_planner::verify(&root),
        [gate] if gate == "update-policy" => golden_update_policy::verify(&root),
        [gate, mode] if gate == "diagnostic-pairs" && matches!(mode.as_str(), "--check" | "--write") => {
            golden_pair_author::generate(&root, mode == "--check", false).map(|report| (true, report))
        }
        [gate, mode, force] if gate == "diagnostic-pairs" && mode == "--write" && force == "--force" => {
            golden_pair_author::generate(&root, false, true).map(|report| (true, report))
        }
        [gate, mode] if gate == "coverage-index" && matches!(mode.as_str(), "--check" | "--write") => {
            golden_coverage_author::generate(&root, mode == "--check").map(|report| (true, report))
        }
        [gate, mode] if gate == "task-links" && mode == "--write" => {
            golden_task_links::generate(&root).map(|report| (true, report))
        }
        [gate, mode] if gate == "watch-dependents" && mode == "--write" => {
            golden_watch_author::generate(&root).map(|report| (true, report))
        }
        [gate, mode] if gate == "checksums" && mode == "--write" => golden_checksums::write(&root),
        [gate, mode] if gate == "run-manifest" && mode == "--write" => golden_determinism::verify(&root, true),
        [gate, args @ ..] if gate == "run" => {
            golden_run::run(&root, golden_run::Options::parse(args)?)
        }
        _ => {
            Err("Usage: golden-fixture-gates catalog|normalization|adapter-shared|hygiene|run|diagnostic-coverage|determinism|planner-e2e|update-policy|diagnostic-pairs --check|--write [--force]|coverage-index --check|--write|watch-dependents --write|task-links --write|run-manifest --write|checksums --write|update <plan|apply>".into())
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [command, rest @ ..] = args.as_slice() {
        if command == "update" {
            return golden_update::main(rest);
        }
        if command == "run"
            && rest
                .iter()
                .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
        {
            println!("{}", golden_run::USAGE);
            return ExitCode::SUCCESS;
        }
    }
    match run(&args) {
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
