use crate::{capture_for, check_status, read_json_at, repository, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub fn live_union_base() -> Result<Option<String>> {
    let base = std::env::var("LEKALO_UNION_BASE").unwrap_or_default();
    if base.starts_with('-') {
        return Err(
            "registry union guard: invalid LEKALO_UNION_BASE: expected a non-option ref".into(),
        );
    }
    Ok((!base.is_empty()).then_some(base))
}

pub fn verify_live_union(root: &Path) -> Result<()> {
    match live_union_base()? {
        Some(base) => run_guard(root, &["--base", &base]),
        None => run_guard(root, &[]),
    }
}

pub fn verify_guard_selftest(root: &Path) -> Result<()> {
    run_guard(root, &["--selftest"])
}

fn run_guard(root: &Path, args: &[&str]) -> Result<()> {
    let mut command = if let Some(binary) =
        std::env::var_os("LEKALO_REGISTRY_UNION_BIN").filter(|path| !path.is_empty())
    {
        Command::new(std::path::absolute(PathBuf::from(binary))?)
    } else {
        let mut cargo = Command::new("cargo");
        cargo.args([
            "run",
            "--quiet",
            "--locked",
            "--manifest-path",
            "scripts/ci/Cargo.toml",
            "--bin",
            "ci-registry-union",
            "--",
        ]);
        cargo
    };
    command.args(args);
    let output = capture_for(
        command.current_dir(root),
        1024 * 1024,
        Duration::from_secs(180),
    )?;
    check_status(&output, &["ci-registry-union"], 0)
}

pub struct Registry {
    pub predecessor: Value,
    pub successor: Value,
}

impl Registry {
    pub fn load() -> Result<Self> {
        Self::load_at(repository())
    }

    pub fn load_at(root: &Path) -> Result<Self> {
        Ok(Self {
            predecessor: read_json_at(root, "contracts/diagnostic-registry.v0.6.5.json")?,
            successor: read_json_at(root, "contracts/diagnostic-registry.v0.8.0.json")?,
        })
    }

    pub fn family(&self, prefix: &str) -> Vec<&Value> {
        entries(&self.successor)
            .iter()
            .filter(|entry| id(entry).starts_with(prefix))
            .collect()
    }

    pub fn assert_admitted_family(&self, prefix: &str, count: usize) -> Result<()> {
        admit_family(&self.predecessor, &self.successor, prefix, count)
    }

    pub fn assert_replacement_refused(&self, replacement: &str) {
        let missing = id(&entries(&self.predecessor)[0]);
        let mut replaced = self.successor.clone();
        let rows = entries_mut(&mut replaced);
        let entry = rows.iter_mut().find(|entry| id(entry) == missing).unwrap();
        entry["id"] = Value::String(replacement.to_owned());
        rows.sort_by(|left, right| id(left).cmp(id(right)));
        let failure = union(&self.predecessor, &replaced).unwrap_err();
        assert_eq!(
            failure.to_string(),
            format!("registry-predecessor-missing: {missing}")
        );
    }

    pub fn assert_family_codes(&self, prefix: &str, expected: &[(&str, &str)]) {
        let entries = self.family(prefix);
        let actual: Vec<_> = entries
            .iter()
            .map(|entry| (id(entry), entry["code"].as_str().unwrap()))
            .collect();
        assert_eq!(actual, expected, "{prefix} diagnostic codes");
    }
}

pub fn admit_family(
    predecessor: &Value,
    successor: &Value,
    prefix: &str,
    count: usize,
) -> Result<()> {
    const FAMILIES: &[&str] = &[
        "format.",
        "adoption.",
        "portability.",
        "worklog-changelog.",
        "managed.",
        "module-api.",
        "tasklink.",
        "search.",
        "change.",
        "watch.",
        "fix.",
        "mcp.",
        "explain.",
        "ownership.",
        "runtime.",
    ];
    let additions = union(predecessor, successor)?;
    for entry in &additions {
        if !FAMILIES.iter().any(|prefix| id(entry).starts_with(prefix)) {
            return Err(format!("foreign-family addition: {}", id(entry)).into());
        }
    }
    if additions
        .iter()
        .filter(|entry| id(entry).starts_with(prefix))
        .count()
        != count
    {
        return Err(format!("own-family addition count: {prefix}").into());
    }
    Ok(())
}

pub fn entries(document: &Value) -> &[Value] {
    document["entries"].as_array().expect("diagnostic entries")
}

pub fn entries_mut(document: &mut Value) -> &mut Vec<Value> {
    document["entries"]
        .as_array_mut()
        .expect("diagnostic entries")
}

pub fn id(entry: &Value) -> &str {
    entry["id"].as_str().expect("diagnostic ID")
}

pub fn union<'a>(predecessor: &Value, successor: &'a Value) -> Result<Vec<&'a Value>> {
    let originals: BTreeMap<_, _> = entries(predecessor)
        .iter()
        .map(|entry| (id(entry), entry))
        .collect();
    let mut by_id = BTreeMap::new();
    let mut codes = BTreeSet::new();
    let mut previous = None;
    for entry in entries(successor) {
        let id = id(entry);
        if previous.is_some_and(|previous| id <= previous) {
            return Err(format!("registry-order: {id}").into());
        }
        let code = entry["code"].as_str().expect("diagnostic code");
        if !codes.insert(code) {
            return Err(format!("registry-code-collision: {code}").into());
        }
        by_id.insert(id, entry);
        previous = Some(id);
    }
    for (id, original) in &originals {
        let current = by_id
            .get(id)
            .ok_or_else(|| format!("registry-predecessor-missing: {id}"))?;
        if current.to_string() != original.to_string() {
            return Err(format!("registry-predecessor-entry-drift: {id}").into());
        }
    }
    let mut additions = Vec::new();
    for entry in entries(successor)
        .iter()
        .filter(|entry| !originals.contains_key(id(entry)))
    {
        if id(entry)
            .split_once('.')
            .is_none_or(|(family, _)| family.is_empty())
        {
            return Err(format!("registry-additive-family: {}", id(entry)).into());
        }
        additions.push(entry);
    }
    Ok(additions)
}
