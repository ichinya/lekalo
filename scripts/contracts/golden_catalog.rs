use crate::SUITE;
use lekalo_contract_gates::{read_json_at, Result};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

pub(super) const VERSION: &str = "1.0.0";
pub(super) const SCHEMA: &str = "dev.lekalo.fixture@1.0.0";
pub(super) const REGISTRY: &str = "contracts/diagnostic-registry.v0.6.4.json";
pub(super) const REGISTRY_ID: &str = "dev.lekalo.diagnostic-registry@0.6.4";
pub(super) const RUNNERS: &[&str] = &[
    "cli-validate",
    "cli-load",
    "cli-load-ir",
    "cli-graph-export",
    "cli-effects",
    "cli-inspect",
    "cli-impact",
    "cli-context",
    "cli-diff",
    "cli-trace-export",
    "cli-query-model-validate",
    "node-scenario-runner",
    "protocol-echo",
    "static-recipe",
];
pub(super) const RECIPES: &[&str] = &[
    "update-golden-case",
    "update-golden-run-manifest",
    "update-golden-checksums",
    "gen-suite-coverage",
    "gen-suite-diagnostic-pairs",
];

pub(super) struct Suite {
    pub timeout_ms: u64,
    pub cases: Vec<Case>,
    pub errors: Vec<String>,
}

pub(super) struct Case {
    pub id: String,
    pub revision: Value,
    pub path: String,
    pub descriptor: Value,
}

pub(super) fn path(value: &Value, label: &str) -> Result<String> {
    let relative = value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{label}: empty path"))?;
    let bytes = relative.as_bytes();
    let drive = bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if relative.contains('\\') || drive || relative.starts_with("//") {
        return Err(format!("{label}: host path spelling is forbidden: {relative}").into());
    }
    if relative.starts_with('/') {
        return Err(format!("{label}: absolute path is forbidden: {relative}").into());
    }
    if relative
        .split('/')
        .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(format!("{label}: path escapes the repository root: {relative}").into());
    }
    Ok(relative.to_owned())
}

pub(super) fn rows<'a>(document: &'a Value, key: &str) -> &'a [Value] {
    document[key]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub(super) fn word(value: &Value) -> &str {
    value.as_str().unwrap_or("undefined")
}

impl Suite {
    pub(super) fn load(root: &Path) -> Result<Self> {
        let catalog = read_json_at(root, &format!("{SUITE}/v1/catalog.json"))?;
        let mut errors = Vec::new();
        for (field, expected, message) in [
            (
                "catalogId",
                "dev.lekalo.fixture-catalog",
                "catalog identity",
            ),
            ("fixtureSchema", SCHEMA, "catalog fixtureSchema"),
            ("version", VERSION, "catalog version"),
        ] {
            if catalog[field] != expected {
                errors.push(message.to_owned());
            }
        }
        let mut cases = Vec::new();
        if errors.is_empty() {
            let entries = catalog["cases"]
                .as_array()
                .ok_or("catalog cases must be an array")?;
            let mut seen = BTreeSet::new();
            for entry in entries {
                let id = word(&entry["caseId"]);
                if !seen.insert(id) {
                    errors.push(format!("duplicate case id {id}"));
                    continue;
                }
                if id.is_empty()
                    || id.starts_with('.')
                    || !id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
                {
                    errors.push(format!("case {id}: unsafe case id"));
                    continue;
                }
                let loaded =
                    path(&entry["descriptor"], &format!("case {id} descriptor")).and_then(|path| {
                        let descriptor = read_json_at(root, &path)?;
                        Ok((path, descriptor))
                    });
                match loaded {
                    Ok((path, descriptor)) => {
                        validate(root, id, entry, &descriptor, &mut errors);
                        cases.push(Case {
                            id: id.into(),
                            revision: entry["revision"].clone(),
                            path,
                            descriptor,
                        });
                    }
                    Err(error) => errors.push(format!("case {id}: descriptor unreadable: {error}")),
                }
            }
        }
        Ok(Self {
            timeout_ms: catalog["defaultTimeoutMs"].as_u64().unwrap_or(60_000),
            cases,
            errors,
        })
    }
}

fn validate(root: &Path, id: &str, entry: &Value, descriptor: &Value, errors: &mut Vec<String>) {
    let rules = [
        (descriptor["fixtureSchema"] == SCHEMA, "fixtureSchema"),
        (descriptor["caseId"] == id, "caseId mismatch"),
        (
            descriptor["revision"]
                .as_u64()
                .is_some_and(|revision| revision >= 1),
            "revision",
        ),
        (
            descriptor["revision"] == entry["revision"],
            "catalog/descriptor revision drift",
        ),
        (
            descriptor["origin"] == "synthetic",
            "origin must be synthetic",
        ),
    ];
    for (valid, error) in rules {
        if !valid {
            errors.push(format!("case {id}: {error}"));
        }
    }
    let runner = word(&descriptor["runner"]);
    if !RUNNERS.contains(&runner) {
        errors.push(format!("case {id}: unknown runner {runner}"));
    }
    if rows(descriptor, "contractPins").is_empty() {
        errors.push(format!("case {id}: contractPins required"));
    }
    if descriptor["expectation"]["witnessRule"]
        .as_str()
        .is_some_and(|rule| !rule.is_empty() && !rule.contains('.'))
    {
        errors.push(format!("case {id}: witnessRule must be a dotted rule id"));
    }
    for (field, label, missing) in [
        ("inputs", "input", "input missing on disk"),
        ("expected", "expected", "expected output missing on disk"),
    ] {
        for item in rows(descriptor, field) {
            match path(&item["path"], &format!("case {id} {label}")) {
                Ok(path) => {
                    if !root.join(&path).exists() {
                        errors.push(format!("case {id}: {missing}: {path}"));
                    }
                }
                Err(error) => errors.push(format!("case {id}: {error}")),
            }
        }
    }
    if let Some(recipe) = descriptor.get("updateRecipe") {
        let recipe = word(recipe);
        if !RECIPES.contains(&recipe) {
            errors.push(format!("case {id}: unknown updateRecipe {recipe}"));
        }
    }
}
