use crate::canonical;
use lekalo_contract_gates::{
    read_json_at, separate_pattern_assertions, sha256, Contracts, Result, SchemaResource,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

const FIXTURES: &str = "tests/fixtures/node-native-gates/protocol";
const CONTRACTS: &[(&str, &str, &str)] = &[
    (
        "policy",
        "native-gate-policy.schema.v0.4.0.json",
        "policy.golden.json",
    ),
    (
        "plan",
        "native-gate-plan.schema.v0.4.0.json",
        "plan.golden.json",
    ),
    (
        "run",
        "native-gate-run.schema.v0.4.0.json",
        "run-result.golden.json",
    ),
    (
        "view",
        "native-gate-view.schema.v0.4.0.json",
        "view.golden.json",
    ),
];

const PLAN_DIGEST_DOMAIN: &str = "lekalo.native-plan.v0.4.0";

// The positive pattern limits the alphabet and lengths. Within that alphabet,
// the exclusions cover DOS device names and every segment ending in a dot.
const PATH_RULE: (&str, &str, &str) = (
    r"^(?!(?:.*[/])?(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
    r"^[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
    r"(?:^|/)(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$)|\.(?:/|$)",
);

#[derive(Deserialize)]
struct NegativeVector {
    kind: String,
    name: String,
    document: Value,
}

fn verify_digest(root: &Path) -> Result<String> {
    let vector = read_json_at(root, &format!("{FIXTURES}/digest-vector.json"))?;
    let mut plan = vector["plan"].clone();
    let fields = plan
        .as_object_mut()
        .ok_or("digest vector needs a plan object")?;
    fields.shift_remove("plan_digest");
    let reversed = Value::Object(
        fields
            .iter()
            .rev()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    );
    let canonical_bytes = canonical(&plan);
    if canonical(&reversed) != canonical_bytes {
        return Err("key order changed the canonical plan bytes".into());
    }
    let digest = sha256([PLAN_DIGEST_DOMAIN.as_bytes(), canonical_bytes.as_bytes()].concat());
    if vector["digest"] != digest {
        return Err(format!(
            "native plan digest: expected {}, got {digest}",
            vector["digest"]
        )
        .into());
    }
    Ok(digest)
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let mut resources = Vec::new();
    for (kind, schema, _) in CONTRACTS {
        let mut resource = SchemaResource::read(
            root,
            kind,
            schema,
            Some(format!("https://dev.lekalo/{schema}")),
        )?;
        separate_pattern_assertions(&mut resource.document, &[PATH_RULE]);
        resources.push(resource);
    }
    let contracts = Contracts::compile(resources)?;
    for (kind, _, fixture) in CONTRACTS {
        let path = format!("{FIXTURES}/{fixture}");
        contracts
            .validate(kind, &read_json_at(root, &path)?)
            .map_err(|error| format!("{path}: {error}"))?;
    }

    let negative: Vec<NegativeVector> = serde_json::from_value(read_json_at(
        root,
        &format!("{FIXTURES}/negative-vectors.json"),
    )?)?;
    for vector in &negative {
        if !CONTRACTS.iter().any(|(kind, _, _)| *kind == vector.kind) {
            return Err(format!("{}: unknown contract {}", vector.name, vector.kind).into());
        }
        if contracts.validate(&vector.kind, &vector.document).is_ok() {
            return Err(format!("{}: schema accepted a negative vector", vector.name).into());
        }
    }
    Ok(json!({
        "ok": true, "gate": "native-gate-contracts", "validator": "boon",
        "schemas": CONTRACTS.iter().map(|(kind, _, _)| *kind).collect::<Vec<_>>(),
        "positive": CONTRACTS.len(), "negative": negative.len(), "digest": verify_digest(root)?,
        "runtimeGate": "cargo test -p lekalo-kernel --lib native_gate --locked",
    }))
}
