use crate::structure_paths::{path_violation, selection_violation};
use lekalo_contract_gates::{physical_project_path, Result};
use serde_json::{json, Value};
use std::fs::{self, DirEntry, Metadata};
use std::path::{Path, PathBuf};

pub(super) const FIXTURES: &str = "tests/fixtures/structure";
const CANONICAL_ENTRIES: &[&str] = &[
    "project.yaml",
    "modules",
    "targets",
    "contracts",
    "authorization.yaml",
    "transport.yaml",
    "transport-mcp.yaml",
    "scenarios",
    "test-port.json",
    "classification.json",
    "classification-policy.json",
    "query-model.yaml",
    "types",
    "operations",
    "routes",
    "change-history.json",
    "error-registry.json",
    "ownership.json",
    "ownership-state.json",
];
const MODULE_FILES: &[&str] = &[
    "module",
    "entities",
    "commands",
    "queries",
    "policies",
    "events",
    "scenarios",
    "bindings",
];
const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 10_000;

pub(super) const RUNTIME_AUTHORITY_HOMES: &[(&str, &str)] = &[
    ("lekalo.observed-model-draft", ".lekalo/import/**"),
    ("lekalo.cache", ".lekalo/cache/**"),
    ("lekalo.generated-intermediate", ".lekalo/generated/**"),
    ("consumer.model", ".lekalo/consumer/model/**"),
    ("consumer.target-bindings", ".lekalo/consumer/bindings/**"),
    ("export.artifact", ".lekalo/privacy/exports/**"),
    ("export.decision", ".lekalo/privacy/decisions/export/**"),
    ("redaction.artifact", ".lekalo/privacy/redacted/**"),
    (
        "redaction.decision",
        ".lekalo/privacy/decisions/redaction/**",
    ),
    ("aggregate.artifact", ".lekalo/privacy/aggregates/**"),
    (
        "aggregate.decision",
        ".lekalo/privacy/decisions/aggregate/**",
    ),
];

#[derive(Debug)]
pub(super) struct Refusal {
    pub status: &'static str,
    pub reasons: Vec<String>,
}

type Checked<T> = std::result::Result<T, Refusal>;

impl Refusal {
    fn invalid<const N: usize>(reasons: [&str; N]) -> Self {
        Self {
            status: "invalid",
            reasons: reasons.map(str::to_owned).into(),
        }
    }

    fn denied<const N: usize>(reasons: [&str; N]) -> Self {
        Self {
            status: "denied",
            reasons: reasons.map(str::to_owned).into(),
        }
    }

    fn document(&self) -> Value {
        json!({"status":self.status,"reasonCodes":self.reasons})
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Missing,
    Link,
    Directory,
    File,
    Special,
    Unreadable,
}

fn metadata_kind(metadata: &Metadata) -> Kind {
    let linked = metadata.file_type().is_symlink();
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        linked || metadata.file_attributes() & REPARSE_POINT != 0
    };
    if linked {
        Kind::Link
    } else if metadata.is_dir() {
        Kind::Directory
    } else if metadata.is_file() {
        Kind::File
    } else {
        Kind::Special
    }
}

pub(super) fn linked(metadata: &Metadata) -> bool {
    metadata_kind(metadata) == Kind::Link
}

fn kind(path: &Path) -> Kind {
    match fs::symlink_metadata(path) {
        Ok(metadata) => metadata_kind(&metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Kind::Missing,
        Err(_) => Kind::Unreadable,
    }
}

#[cfg(unix)]
fn unshared(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.nlink() == 1)
}

#[cfg(windows)]
fn unshared(path: &Path) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // The OS writes the whole structure on success. The live File owns
    // the borrowed handle through the call.
    unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) != 0
            && information.assume_init().nNumberOfLinks == 1
    }
}

fn agent_instructions(root: &Path) -> Checked<()> {
    let home = kind(&root.join(".agents"));
    match home {
        Kind::Link => return Err(Refusal::denied(["structure.path-link", ".agents"])),
        Kind::Missing | Kind::Directory => {}
        _ => return Err(Refusal::denied(["structure.directory-required", ".agents"])),
    }
    let paths = if home == Kind::Directory {
        &["AGENTS.md", ".agents/lekalo.md"][..]
    } else {
        &["AGENTS.md"]
    };
    for path in paths {
        let file = root.join(path);
        match kind(&file) {
            Kind::Missing => {}
            Kind::File if unshared(&file) => {}
            Kind::Link | Kind::File => return Err(Refusal::denied(["structure.path-link", path])),
            _ => return Err(Refusal::denied(["structure.directory-required", path])),
        }
    }
    Ok(())
}

fn select(path: &Path, missing: &str) -> Checked<()> {
    match kind(path) {
        Kind::Link => return Err(Refusal::denied(["structure.selection-alias"])),
        Kind::Directory => {}
        _ => return Err(Refusal::invalid([missing])),
    }
    let physical = physical_project_path(path)
        .map_err(|_| Refusal::invalid(["structure.selection-unreadable"]))?;
    #[cfg(not(windows))]
    let same = physical == path;
    #[cfg(windows)]
    let same = physical.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
    if !same {
        return Err(Refusal::denied(["structure.selection-alias"]));
    }
    Ok(())
}

fn listing(dir: &Path, logical: &str) -> Checked<Vec<DirEntry>> {
    let mut rows = fs::read_dir(dir)
        .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
        .map_err(|_| Refusal::invalid(["structure.directory-unreadable", logical]))?;
    rows.sort_by(|left, right| {
        left.file_name()
            .to_string_lossy()
            .encode_utf16()
            .cmp(right.file_name().to_string_lossy().encode_utf16())
    });
    Ok(rows)
}

fn scan(
    dir: &Path,
    logical: &str,
    runtime: bool,
    depth: usize,
    visited: &mut usize,
) -> Checked<()> {
    if depth > MAX_DEPTH || *visited > MAX_ENTRIES {
        return Err(Refusal::invalid(["structure.scan-limit", logical]));
    }
    for entry in listing(dir, logical)? {
        *visited += 1;
        if *visited > MAX_ENTRIES {
            return Err(Refusal::invalid(["structure.scan-limit", logical]));
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = format!("{logical}/{name}");
        let node = kind(&entry.path());
        match node {
            Kind::Directory | Kind::File => {}
            Kind::Link => return Err(Refusal::denied(["structure.path-link", &path])),
            _ => return Err(Refusal::denied(["structure.path-special", &path])),
        }
        if let Some(reason) = path_violation(&name) {
            return Err(Refusal::invalid([reason, &path]));
        }
        if node == Kind::Directory && name == "lekalo" {
            return Err(Refusal::denied(["structure.nested-root", &path]));
        }
        if runtime && !runtime_placement(&path, node) {
            return Err(Refusal::denied([
                "structure.runtime-unexpected-entry",
                &path,
            ]));
        }
        if node == Kind::Directory {
            scan(&entry.path(), &path, runtime, depth + 1, visited)?;
        }
    }
    Ok(())
}

fn runtime_placement(path: &str, node: Kind) -> bool {
    let segments: Vec<_> = path.split('/').skip(1).collect();
    match segments.as_slice() {
        ["pending-transactions.json" | "change-history-pin.json"] => node == Kind::File,
        ["import" | "cache" | "generated" | "consumer" | "privacy" | "adapters"] => {
            node == Kind::Directory
        }
        ["import" | "cache" | "generated", ..] => true,
        ["consumer", "model" | "bindings"] => node == Kind::Directory,
        ["consumer", "model" | "bindings", _, ..] => true,
        ["adapters", "inventory.json"] => node == Kind::File,
        ["adapters", "packages" | "quarantine" | "staging" | "evidence"] => node == Kind::Directory,
        ["adapters", "packages" | "quarantine" | "staging", _, ..] => true,
        ["adapters", "evidence", _] | ["adapters", "evidence", "installs", _, ..] => true,
        ["privacy", "exports" | "redacted" | "aggregates" | "decisions"] => node == Kind::Directory,
        ["privacy", "exports" | "redacted" | "aggregates", _, ..] => true,
        ["privacy", "decisions", "export" | "redaction" | "aggregate"] => node == Kind::Directory,
        ["privacy", "decisions", "export" | "redaction" | "aggregate", _, ..] => true,
        _ => false,
    }
}

fn require_file(root: &Path, logical: &str, reason: &str) -> Checked<()> {
    if kind(&root.join(logical)) != Kind::File {
        return Err(Refusal::invalid([reason, logical]));
    }
    Ok(())
}

fn canonical_entries(root: &Path) -> Checked<()> {
    scan(&root.join("lekalo"), "lekalo", false, 0, &mut 0)?;
    require_file(root, "lekalo/project.yaml", "structure.document-missing")?;
    for entry in listing(&root.join("lekalo"), "lekalo")? {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let logical = format!("lekalo/{name}");
        if !CANONICAL_ENTRIES.contains(&name.as_ref()) {
            return Err(Refusal::denied([
                "structure.canonical-unexpected-entry",
                &logical,
            ]));
        }
        match name.as_ref() {
            "authorization.yaml" | "transport.yaml" | "transport-mcp.yaml" => {
                require_file(root, &logical, "structure.directory-required")?
            }
            "error-registry.json" | "ownership.json" | "ownership-state.json" => {
                require_file(root, &logical, "structure.document-missing")?
            }
            "modules" | "targets" | "contracts" if kind(&entry.path()) != Kind::Directory => {
                return Err(Refusal::invalid(["structure.directory-required", &logical]))
            }
            _ => {}
        }
    }
    Ok(())
}

fn modules(root: &Path) -> Checked<Vec<String>> {
    let logical = "lekalo/modules";
    let folder = root.join(logical);
    if kind(&folder) == Kind::Missing {
        return Ok(Vec::new());
    }
    let mut modules = Vec::new();
    for entry in listing(&folder, logical)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{logical}/{name}");
        if kind(&entry.path()) != Kind::Directory {
            return Err(Refusal::denied([
                "structure.canonical-unexpected-entry",
                &path,
            ]));
        }
        require_file(
            root,
            &format!("{path}/module.yaml"),
            "structure.document-missing",
        )?;
        for file in listing(&entry.path(), &path)? {
            let filename = file.file_name();
            let filename = filename.to_string_lossy();
            let file_path = format!("{path}/{filename}");
            if kind(&file.path()) == Kind::Directory {
                return Err(Refusal::denied([
                    "structure.module-subdirectory",
                    &file_path,
                ]));
            }
            if !filename
                .strip_suffix(".yaml")
                .is_some_and(|stem| MODULE_FILES.contains(&stem))
            {
                return Err(Refusal::denied([
                    "structure.canonical-unexpected-entry",
                    &file_path,
                ]));
            }
        }
        modules.push(name);
    }
    Ok(modules)
}

fn targets(root: &Path) -> Checked<Vec<String>> {
    let folder = root.join("lekalo/targets");
    if kind(&folder) != Kind::Directory {
        return Ok(Vec::new());
    }
    let mut targets = Vec::new();
    for entry in listing(&folder, "lekalo/targets")? {
        let filename = entry.file_name();
        let filename = filename.to_string_lossy();
        if let Some(stem) = filename
            .strip_suffix(".yaml")
            .filter(|stem| !stem.is_empty())
        {
            if kind(&entry.path()) == Kind::File {
                targets.push(stem.to_owned());
                continue;
            }
        }
        return Err(Refusal::denied([
            "structure.canonical-unexpected-entry",
            &format!("lekalo/targets/{filename}"),
        ]));
    }
    Ok(targets)
}

fn optional_file(root: &Path, name: &str, missing_code: &str) -> Checked<bool> {
    match kind(&root.join(name)) {
        Kind::File => Ok(true),
        Kind::Missing => Ok(false),
        Kind::Link => Err(Refusal::denied(["structure.path-link", name])),
        _ => Err(Refusal::invalid([missing_code, name])),
    }
}

pub(super) fn project(root: &Path) -> Checked<Value> {
    select(root, "structure.project-not-directory")?;
    agent_instructions(root)?;
    match kind(&root.join("lekalo")) {
        Kind::Link => return Err(Refusal::denied(["structure.path-link", "lekalo"])),
        Kind::Directory => {}
        _ => {
            return Err(Refusal::invalid([
                "structure.document-missing",
                "lekalo/project.yaml",
            ]))
        }
    }
    canonical_entries(root)?;
    let modules = modules(root)?;
    let targets = targets(root)?;
    let lock = optional_file(root, "lekalo.lock", "structure.lock-not-file")?;
    optional_file(root, "lekalo.runtime.lock", "structure.lock-not-file")?;
    for name in [
        "lekalo.yaml",
        "lekalo.evidence.json",
        "lekalo.workspace.yaml",
    ] {
        optional_file(root, name, "structure.document-missing")?;
    }
    let runtime = root.join(".lekalo");
    let present = match kind(&runtime) {
        Kind::Missing => false,
        Kind::Directory => {
            scan(&runtime, ".lekalo", true, 0, &mut 0)?;
            true
        }
        Kind::Link => return Err(Refusal::denied(["structure.path-link", ".lekalo"])),
        _ => {
            return Err(Refusal::denied([
                "structure.runtime-unexpected-entry",
                ".lekalo",
            ]))
        }
    };
    Ok(json!({"status":"valid","modules":modules,"targets":targets,"lock":lock,"runtime":present}))
}

fn find_root(from: &Path) -> Checked<Value> {
    select(from, "structure.from-not-directory")?;
    for current in from.ancestors() {
        let home = kind(&current.join("lekalo"));
        let marker = kind(&current.join("lekalo/project.yaml"));
        if home == Kind::Link || marker == Kind::Link {
            return Err(Refusal::denied(["structure.path-link"]));
        }
        if home == Kind::Directory && marker == Kind::File {
            return Ok(json!({"status":"valid","root":current}));
        }
    }
    Err(Refusal::invalid(["structure.root-not-found"]))
}

fn conformance(repository: &Path) -> Checked<Value> {
    let root = repository.join(FIXTURES);
    let (mut valid, mut malformed, mut denied) = (0, 0, 0);
    let mut mismatches = Vec::new();
    for row in listing(&root, FIXTURES)? {
        let name = row.file_name().to_string_lossy().into_owned();
        if kind(&row.path()) != Kind::Directory {
            continue;
        }
        let expected = if name.starts_with("valid-") {
            json!({"outcome":"valid"})
        } else if name.starts_with("invalid-") {
            lekalo_contract_gates::read_json_at(&row.path(), "expect.json").unwrap_or(Value::Null)
        } else {
            continue;
        };
        let status = expected["outcome"].as_str().unwrap_or_default();
        let reason = expected["reasonCodes"][0].as_str();
        if !(status == "valid" || matches!(status, "invalid" | "denied") && reason.is_some()) {
            mismatches.push(json!({"fixture":name,"expectedReason":"structure.expect-missing","actualReason":null}));
            continue;
        }
        let result = project(&row.path());
        let (actual, actual_reason) = match &result {
            Ok(_) => ("valid", None),
            Err(error) => (error.status, error.reasons.first().map(String::as_str)),
        };
        if status != actual || (status != "valid" && reason != actual_reason) {
            mismatches.push(json!({
                "fixture":name,"expected":status,"actual":actual,
                "expectedReason":reason,"actualReason":actual_reason
            }));
        } else {
            match actual {
                "valid" => valid += 1,
                "invalid" => malformed += 1,
                _ => denied += 1,
            }
        }
    }
    if mismatches.is_empty() {
        Ok(
            json!({"status":"valid","fixtures":{"valid":valid,"malformed":malformed,"denied":denied}}),
        )
    } else {
        Ok(
            json!({"status":"invalid","reasonCodes":["structure.fixture-mismatch"],"mismatches":mismatches}),
        )
    }
}

fn select_path(cwd: &Path, value: &str) -> Checked<PathBuf> {
    if let Some(reason) = selection_violation(value) {
        return Err(Refusal::invalid([reason]));
    }
    Ok(value
        .split('/')
        .filter(|part| *part != ".")
        .fold(cwd.to_owned(), |path, part| path.join(part)))
}

enum Action<'a> {
    Project(&'a str),
    FindRoot,
    ValidatePath(&'a str),
}

fn action(args: &[String]) -> Option<(Option<Action<'_>>, Option<&str>)> {
    let (mut action, mut from) = (None, None);
    let mut args = args.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        if flag == "--find-root" {
            if action.replace(Action::FindRoot).is_some() {
                return None;
            }
            continue;
        }
        let value = args.next().filter(|value| !value.starts_with("--"))?;
        match flag {
            "--from" if from.is_none() => from = Some(value),
            "--project" if action.is_none() => action = Some(Action::Project(value)),
            "--validate-path" if action.is_none() => action = Some(Action::ValidatePath(value)),
            _ => return None,
        }
    }
    if from.is_some() && !matches!(action, Some(Action::FindRoot)) {
        return None;
    }
    Some((action, from))
}

pub(super) fn run(
    args: &[String],
    cwd: &Path,
    repository: &Path,
    env_project: Option<&str>,
) -> (u8, Value) {
    let Some((action, from)) = action(args) else {
        return (
            1,
            json!({"status":"invalid","reasonCodes":["structure.usage"],
            "usage":concat!(
                "usage: structure-contract-gates check\n",
                "       structure-contract-gates check --project <relative-dir>\n",
                "       structure-contract-gates check --find-root [--from <relative-dir>]\n",
                "       structure-contract-gates check --validate-path <project-relative-path>",
            )}),
        );
    };
    let result = match action.or(env_project.map(Action::Project)) {
        Some(Action::Project(value)) => select_path(cwd, value).and_then(|root| project(&root)),
        Some(Action::FindRoot) => {
            select_path(cwd, from.unwrap_or(".")).and_then(|root| find_root(&root))
        }
        Some(Action::ValidatePath(value)) => match path_violation(value) {
            Some(reason) => Err(Refusal::invalid([reason, "structure.validate-path"])),
            None => Ok(json!({"status":"valid","path":value})),
        },
        None => conformance(repository),
    };
    match result {
        Ok(doc) if doc["status"] == "invalid" => (1, doc),
        Ok(doc) => (0, doc),
        Err(error) => (
            if error.status == "denied" { 3 } else { 1 },
            error.document(),
        ),
    }
}

pub(super) fn emit(code: u8, value: Value) -> Result<u8> {
    let text = serde_json::to_string_pretty(&value)?;
    if code == 1 {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
    Ok(code)
}
