use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, Contracts, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

const REGISTRY: &str = "contracts/error-registry.v0.2.16.json";
const ROOT: &str = "tests/fixtures/error-contract";
const CATEGORIES: [&str; 6] = [
    "validation",
    "auth",
    "conflict",
    "not-found",
    "domain",
    "infrastructure",
];
const IDEMPOTENCY: [&str; 4] = [
    "guaranteed",
    "key-required",
    "not-guaranteed",
    "not-applicable",
];
const EFFECTS: [&str; 5] = ["none", "read", "write", "destructive", "external"];
const OBSERVABILITY: [&str; 4] = ["info", "warning", "error", "critical"];

fn ensure(condition: bool, rule: &str, subject: &str) -> Result<()> {
    if !condition {
        return Err(format!("{rule}: {subject}").into());
    }
    Ok(())
}

fn ordered<'a>(items: &'a Value, key: impl Fn(&'a Value) -> &'a str) -> bool {
    items
        .as_array()
        .unwrap()
        .windows(2)
        .all(|pair| key(&pair[0]) < key(&pair[1]))
}

struct Rules {
    id: Regex,
    code: Regex,
}

impl Rules {
    fn new() -> Result<Self> {
        Ok(Self {
            id: Regex::new(r"^[a-z][a-z0-9_]{0,62}(\.[a-z][a-z0-9_]{0,62}){1,2}$")?,
            code: Regex::new(r"^LEK-ERR-[0-9]{3}$")?,
        })
    }

    fn invariants(&self, document: &Value, schema: &str, path: &str) -> Result<()> {
        if schema == "binding" {
            ensure(
                document["schema_version"] == "lekalo/error-contract/v0.2.16",
                "binding-schema-version",
                path,
            )?;
            return union(&document["errors"], path);
        }
        ensure(
            document["schema_version"] == "lekalo/error-registry/v0.2.16",
            "registry-schema-version",
            path,
        )?;
        ensure(
            document["identity"] == "dev.lekalo.error-registry@0.2.16",
            "registry-identity",
            path,
        )?;
        ensure(document["closed"] == true, "registry-closed", path)?;
        ensure(
            ordered(&document["errors"], |value| value["id"].as_str().unwrap()),
            "errors-unsorted",
            path,
        )?;
        ensure(
            ordered(&document["bindings"], |value| {
                value["operation"].as_str().unwrap()
            }),
            "bindings-unsorted",
            path,
        )?;
        ensure(
            ordered(&document["tombstones"], |value| {
                value["code"].as_str().unwrap()
            }),
            "tombstones-unsorted",
            path,
        )?;

        let mut ids = BTreeSet::new();
        let mut codes = BTreeSet::new();
        for entry in document["errors"].as_array().unwrap() {
            let id = entry["id"].as_str().unwrap();
            let code = entry["code"].as_str().unwrap();
            ensure(self.id.is_match(id), "error-id", id)?;
            ensure(self.code.is_match(code), "error-code", code)?;
            ensure(ids.insert(id), "duplicate-id", id)?;
            ensure(codes.insert(code), "duplicate-code", code)?;
            for (field, vocabulary) in [
                ("category", CATEGORIES.as_slice()),
                ("idempotency", IDEMPOTENCY.as_slice()),
                ("effect", EFFECTS.as_slice()),
                ("observability", OBSERVABILITY.as_slice()),
            ] {
                ensure(
                    vocabulary.contains(&entry[field].as_str().unwrap()),
                    &format!("unknown-{field}"),
                    id,
                )?;
            }
            templates(entry, id)?;
            retry(entry, id)?;
        }
        for item in document["tombstones"].as_array().unwrap() {
            let code = item["code"].as_str().unwrap();
            ensure(!codes.contains(code), "tombstone-collision", code)?;
        }
        for binding in document["bindings"].as_array().unwrap() {
            let operation = binding["operation"].as_str().unwrap();
            union(&binding["errors"], operation)?;
            for member in binding["errors"].as_array().unwrap() {
                let member = member.as_str().unwrap();
                ensure(ids.contains(member), "unresolved-union-member", member)?;
            }
        }
        Ok(())
    }
}

fn union(members: &Value, subject: &str) -> Result<()> {
    ensure(
        !members.as_array().unwrap().is_empty(),
        "empty-union",
        subject,
    )?;
    ensure(
        ordered(members, |member| member.as_str().unwrap()),
        "union-unsorted",
        subject,
    )
}

fn templates(error: &Value, id: &str) -> Result<()> {
    let fields = &error["payload"]["fields"];
    ensure(
        ordered(fields, |field| field["name"].as_str().unwrap()),
        "fields-unsorted",
        id,
    )?;
    for form in ["public", "private"] {
        let Some(template) = error["messages"].get(form).filter(|value| !value.is_null()) else {
            continue;
        };
        ensure(
            ordered(&template["fields"], |field| field.as_str().unwrap()),
            "template-fields-unsorted",
            id,
        )?;
        for name in template["fields"].as_array().unwrap() {
            let field = fields
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == *name)
                .ok_or_else(|| format!("template-unknown-field: {id}.{name}"))?;
            ensure(
                form != "public" || field["exposure"] == "public",
                "template-private-field",
                id,
            )?;
        }
    }
    Ok(())
}

fn retry(error: &Value, id: &str) -> Result<()> {
    let effect = error["effect"].as_str().unwrap();
    let mode = error["idempotency"].as_str().unwrap();
    let policy = error["retry"]["policy"].as_str().unwrap();
    let condition = error["retry"].get("condition");
    let failure = match (effect, policy, mode) {
        ("none" | "read", _, mode) if mode != "not-applicable" => "effect-idempotency-conflict",
        ("none" | "read", "conditional", _) => "read-conditional-conflict",
        ("write", "safe", mode) if mode != "guaranteed" => "safe-write-conflict",
        ("write", "conditional", mode) if !matches!(mode, "key-required" | "guaranteed") => {
            "conditional-write-conflict"
        }
        ("destructive", "safe", _) => "destructive-safe-conflict",
        ("destructive", _, "guaranteed") => "destructive-guaranteed-conflict",
        ("external", "safe", mode) if mode != "guaranteed" => "safe-external-conflict",
        ("destructive" | "external", "conditional", mode)
            if condition.and_then(Value::as_str) == Some("idempotency-key")
                && mode != "key-required" =>
        {
            "key-retry-requires-key-mode"
        }
        (_, "conditional", _) if condition.is_none() => "conditional-requires-condition",
        (_, policy, _) if policy != "conditional" && condition.is_some() => {
            "unconditional-has-condition"
        }
        _ => return Ok(()),
    };
    Err(format!("{failure}: {id}").into())
}

fn schema_for(document: &Value) -> &str {
    if document.get("errors").is_some() && document.get("bindings").is_some() {
        "registry"
    } else {
        "binding"
    }
}

fn valid(schemas: &Contracts, rules: &Rules, document: &Value, path: &str) -> Result<()> {
    let schema = schema_for(document);
    schemas.validate(schema, document)?;
    rules.invariants(document, schema, path)
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[
        ("registry", "error-registry.schema.v0.2.16.json"),
        ("binding", "error-contract.schema.v0.2.16.json"),
    ])?;
    let rules = Rules::new()?;
    let raw = fs::read_to_string(repository().join(REGISTRY))?;
    let mut registry: Value = serde_json::from_str(&raw)?;
    assert!(
        !raw.ends_with('\n'),
        "canonical registry hash has no final LF"
    );
    registry.sort_all_objects();
    assert_eq!(
        registry.to_string(),
        raw,
        "registry must be sorted compact JSON"
    );
    valid(&schemas, &rules, &registry, REGISTRY)?;

    let valid_root = format!("{ROOT}/valid");
    let invalid_root = format!("{ROOT}/invalid");
    let goldens = fixtures(&valid_root)?;
    let refusals = fixtures(&invalid_root)?;
    assert!(
        !goldens.is_empty() && !refusals.is_empty(),
        "error contract fixtures must cover both decisions"
    );
    for name in &goldens {
        let path = format!("{valid_root}/{name}");
        valid(&schemas, &rules, &read_json(&path)?, &path)?;
    }
    for name in &refusals {
        let path = format!("{invalid_root}/{name}");
        let document = read_json(&path)?;
        let schema = schema_for(&document);
        assert!(
            schemas.validate(schema, &document).is_err()
                || rules.invariants(&document, schema, &path).is_err(),
            "invalid fixture accepted: {path}"
        );
    }
    Ok(
        json!({"ok": true, "gate": "error-contracts", "validator": "boon",
        "documents": goldens.len() + refusals.len() + 1, "valid": goldens.len() + 1, "invalid": refusals.len()}),
    )
}
