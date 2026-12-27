mod git_worktree;

use git_worktree::{git, git_success, root};
use lekalo_ci::{require, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

const REGISTRY: &str = "contracts/diagnostic-registry.v0.8.0.json";
const DEFAULT_BASE: &str = "ichinya/M8";

#[derive(Default)]
struct Options {
    base: Option<String>,
    reference: Option<String>,
    selftest: bool,
}

impl Options {
    fn parse(args: Vec<String>) -> Result<Self> {
        if args == ["--selftest"] {
            return Ok(Self {
                selftest: true,
                ..Self::default()
            });
        }
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let option = match arg.as_str() {
                "--base" => &mut options.base,
                "--ref" => &mut options.reference,
                _ => return Err(format!("unexpected argument {arg}").into()),
            };
            let value = args
                .next()
                .filter(|value| !value.is_empty() && !value.starts_with('-'))
                .ok_or_else(|| format!("{arg} requires a non-option ref"))?;
            require(option.is_none(), format!("duplicate {arg}"))?;
            *option = Some(value);
        }
        Ok(options)
    }
}

struct Registry {
    entries: Vec<Value>,
}

fn id(entry: &Value) -> &str {
    entry["id"].as_str().expect("checked diagnostic ID")
}

fn family(id: &str) -> &str {
    // All families are the first namespace component before a period.
    id.split('.').next().expect("split has at least one entry")
}

impl Registry {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let doc = serde_json::from_slice::<Value>(bytes)?;
        let entries = doc["entries"]
            .as_array()
            .ok_or("registry entries must be an array")?;
        require(
            entries.iter().all(|entry| entry["id"].is_string()),
            "each registry entry needs a string ID",
        )?;
        Ok(Self {
            entries: entries.clone(),
        })
    }

    fn from_ref(root: &Path, reference: &str) -> Option<Self> {
        let path = format!("{reference}:{REGISTRY}");
        let bytes = git_success(root, &["show", &path]).ok()?;
        Self::parse(&bytes).ok()
    }

    fn worktree(root: &Path) -> Result<Self> {
        Self::parse(&fs::read(root.join(REGISTRY))?)
    }

    fn families(&self) -> impl Iterator<Item = &str> {
        let mut seen = BTreeSet::new();
        self.entries
            .iter()
            .map(|entry| family(id(entry)))
            .filter(move |name| seen.insert(*name))
    }

    fn invariants(&self) -> Vec<&'static str> {
        let mut issues = Vec::new();
        if self
            .entries
            .windows(2)
            .any(|pair| id(&pair[0]) > id(&pair[1]))
        {
            issues.push("registry-not-id-sorted");
        }
        let ids: BTreeSet<_> = self.entries.iter().map(id).collect();
        if ids.len() != self.entries.len() {
            issues.push("registry-ids-not-unique");
        }
        let codes: BTreeSet<_> = self
            .entries
            .iter()
            .map(|entry| entry.get("code").map(Value::to_string))
            .collect();
        if codes.len() != self.entries.len() {
            issues.push("registry-codes-not-unique");
        }
        if self
            .entries
            .iter()
            .any(|entry| entry["message_id"] != entry["id"])
        {
            issues.push("registry-message-id-drift");
        }
        issues
    }

    fn omissions(&self, parent: &Self, label: &str) -> Vec<String> {
        let mut issues = Vec::new();
        let by_id: BTreeMap<_, _> = self
            .entries
            .iter()
            .map(|entry| (id(entry), entry))
            .collect();
        let changed: Vec<_> = parent
            .entries
            .iter()
            .filter(|entry| {
                by_id
                    .get(id(entry))
                    .is_some_and(|child| child.to_string() != entry.to_string())
            })
            .collect();
        if let Some(first) = changed.first() {
            issues.push(format!(
                "{label}: registry mutated {} preserved entries ({})",
                changed.len(),
                id(first)
            ));
        }
        let missing: Vec<_> = parent
            .entries
            .iter()
            .map(id)
            .filter(|id| !by_id.contains_key(id))
            .collect();
        if !missing.is_empty() {
            let sample = missing[..missing.len().min(5)].join(", ");
            let suffix = if missing.len() > 5 { ", …" } else { "" };
            issues.push(format!(
                "{label}: registry dropped {} entries ({sample}{suffix})",
                missing.len()
            ));
        }
        let available: BTreeSet<_> = self.families().collect();
        let missing_families: Vec<_> = parent
            .families()
            .filter(|name| !available.contains(name))
            .map(|name| format!("{name}."))
            .collect();
        if !missing_families.is_empty() {
            issues.push(format!(
                "{label}: registry dropped landed families ({})",
                missing_families.join(", ")
            ));
        }
        issues
    }
}

fn diagnostic(id: &str, code: &str) -> Value {
    json!({"id": id, "code": code, "message_id": id})
}

fn selftest(root: &Path) -> Result<Value> {
    let base = Registry {
        entries: vec![
            diagnostic("format.a", "LEK-FORMAT-001"),
            diagnostic("module-api.b", "LEK-MODULE-001"),
        ],
    };
    let mut grown = Registry {
        entries: base.entries.clone(),
    };
    grown
        .entries
        .push(diagnostic("tasklink.c", "LEK-TASKLINK-001"));
    require(
        grown.omissions(&base, "t1").is_empty(),
        "selftest 1: superset rejected",
    )?;
    require(
        grown.invariants().is_empty(),
        "selftest 1: invariants rejected a clean registry",
    )?;

    let mut live = Registry {
        entries: base.entries.clone(),
    };
    for index in 1..=8 {
        live.entries.push(diagnostic(
            &format!("tasklink.rule-{index}"),
            &format!("LEK-TASKLINK-00{index}"),
        ));
    }
    let gaps = base.omissions(&live, "t2");
    require(
        gaps.iter().any(|gap| gap.contains("dropped 8 entries"))
            && gaps
                .iter()
                .any(|gap| gap.contains("dropped landed families (tasklink.)")),
        format!("selftest 2: stale union not caught: {}", gaps.join(" | ")),
    )?;

    let broken = Registry {
        entries: vec![
            diagnostic("z.last", "LEK-A-001"),
            json!({"id": "a.first", "code": "LEK-A-001", "message_id": "other"}),
            diagnostic("a.first", "LEK-A-002"),
        ],
    };
    let problems = broken.invariants();
    for issue in [
        "registry-not-id-sorted",
        "registry-ids-not-unique",
        "registry-codes-not-unique",
        "registry-message-id-drift",
    ] {
        require(
            problems.contains(&issue),
            format!("selftest 3: {issue} not caught"),
        )?;
    }
    let mut mutated = Registry {
        entries: base.entries.clone(),
    };
    mutated.entries[0]["code"] = json!("LEK-FORMAT-999");
    require(
        mutated
            .omissions(&base, "t4")
            .iter()
            .any(|gap| gap.contains("mutated")),
        "selftest 4: preserved entry mutation not caught",
    )?;

    let actual = Registry::worktree(root)?;
    for prefix in actual.families() {
        let stale = Registry {
            entries: actual
                .entries
                .iter()
                .filter(|entry| family(id(entry)) != prefix)
                .cloned()
                .collect(),
        };
        require(
            stale
                .omissions(&actual, "t5")
                .iter()
                .any(|gap| gap.contains(&format!("dropped landed families ({prefix}.)"))),
            format!("selftest 5: missing {prefix} not caught"),
        )?;
    }
    Ok(json!({"ok": true, "gate": "registry-union", "mode": "selftest"}))
}

fn check(root: &Path, options: Options) -> Result<Value> {
    let child = match options.reference.as_deref() {
        Some(reference) => Registry::from_ref(root, reference)
            .ok_or_else(|| format!("registry not readable at {reference}"))?,
        None => Registry::worktree(root)?,
    };
    let source = options.reference.as_deref().unwrap_or("worktree");
    let mut problems: Vec<_> = child
        .invariants()
        .into_iter()
        .map(|issue| format!("{source}: {issue}"))
        .collect();

    let reference = options.reference.as_deref().unwrap_or("HEAD");
    let parent_line =
        git_success(root, &["rev-list", "--parents", "-n", "1", reference]).unwrap_or_default();
    let mut parent_edges = 0;
    for parent in std::str::from_utf8(&parent_line)?
        .split_ascii_whitespace()
        .skip(1)
    {
        if let Some(registry) = Registry::from_ref(root, parent) {
            parent_edges += 1;
            problems.extend(child.omissions(&registry, &format!("parent {}", &parent[..9])));
        }
    }

    let base = options.base.as_deref().unwrap_or(DEFAULT_BASE);
    let exists = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ],
    )?
    .status
    .success();
    let base_registry = if exists || options.base.is_some() {
        Registry::from_ref(root, base)
    } else {
        None
    };
    let mut checked = "skipped";
    if let Some(registry) = base_registry {
        checked = base;
        problems.extend(child.omissions(&registry, &format!("base {base}")));
    } else if options.base.is_some() {
        problems.push(format!("base {base}: registry not readable"));
    }
    if !problems.is_empty() {
        return Err(format!("\n{}", problems.join("\n")).into());
    }
    Ok(json!({
        "ok": true, "gate": "registry-union", "ref": source, "entries": child.entries.len(),
        "families": child.families().count(), "parentEdges": parent_edges, "base": checked,
    }))
}

fn run() -> Result<Value> {
    let options = Options::parse(env::args().skip(1).collect())?;
    let root = root()?;
    if options.selftest {
        selftest(&root)
    } else {
        check(&root, options)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            let message = error.to_string();
            if message.starts_with('\n') {
                eprintln!("registry union guard:{message}");
            } else {
                eprintln!("registry union guard: {message}");
            }
            ExitCode::FAILURE
        }
    }
}
