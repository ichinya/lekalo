use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, Contracts, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const ROOT: &str = "tests/fixtures/doctor";
const RECIPES: &[&str] = &[
    "fix-structure",
    "create-lock",
    "preview-lock-update",
    "validate",
    "migrate-model",
    "resolve-adapters",
    "regenerate",
    "clear-cache",
    "recover-migration",
    "install-git",
    "init-git",
    "grant-write",
    "trace-validate",
];

fn verdict(report: &Value, checks: &[Value]) -> &'static str {
    let mut degraded = false;
    for check in checks {
        let state = check["state"].as_str().unwrap();
        let blocking = match report["report"].as_str().unwrap() {
            "status" => state == "blocked",
            "doctor" => matches!(state, "blocked" | "unknown"),
            _ => check["required"] == true && matches!(state, "blocked" | "unknown"),
        };
        if blocking {
            return "blocked";
        }
        degraded |= state != "ok";
    }
    if degraded {
        "degraded"
    } else {
        "ready"
    }
}

fn semantic_check(report: &Value, registry: &BTreeSet<&str>) -> Result<()> {
    let checks = report["checks"].as_array().unwrap();
    let mut previous = None;
    for check in checks {
        let id = check["id"].as_str().unwrap();
        if previous.is_some_and(|last| last >= id) {
            return Err(format!("checks are out of order or repeat at {id}").into());
        }
        previous = Some(id);
        match (check["state"].as_str(), check["nextAction"].as_str()) {
            (Some("ok"), None) => {}
            (Some("ok"), Some(_)) => return Err(format!("{id}: ok check has a next action").into()),
            (_, None) => return Err(format!("{id}: missing next action").into()),
            (_, Some(recipe)) if !RECIPES.contains(&recipe) => {
                return Err(format!("{id}: unknown recipe {recipe}").into());
            }
            _ => {}
        }
        if let Some(diagnostics) = check["diagnostics"].as_array() {
            for diagnostic in diagnostics {
                let rule = diagnostic.as_str().unwrap();
                if !registry.contains(rule) {
                    return Err(format!("{id}: unregistered diagnostic {rule}").into());
                }
            }
        }
    }
    if (report["report"] == "readiness") != report["phase"].as_str().is_some() {
        return Err("only a readiness report must specify a phase".into());
    }
    let expected = verdict(report, checks);
    if report["verdict"] != expected {
        return Err(format!("verdict {} disagrees with {expected}", report["verdict"]).into());
    }
    Ok(())
}

fn diagnostic_ids(document: &Value) -> BTreeSet<&str> {
    document["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect()
}

fn verify_pack_contracts(schemas: &Contracts, mut ready: Value) -> Result<()> {
    let digest = format!("sha256:{}", "a".repeat(64));
    let evidence = json!({
        "state": "valid",
        "scans": [{
            "target": "evidence-demo", "producer": "evidence-demo",
            "families": {"labels": {
                "id": "labels-provider", "packageDigest": digest, "schemaDigest": digest, "bindingRule": true,
            }},
        }],
    });
    ready["schemaVersion"] = json!("lekalo/doctor/v1.3.7");
    ready["identity"] = json!("dev.lekalo.doctor@1.3.7");
    ready["packs"] = json!({
        "runtime": {
            "state": "pinned", "configDigest": digest,
            "components": {"app": {
                "runtime": {
                    "id": "third-party-zen", "version": "1.0.0",
                    "executableDigest": digest, "packageDigest": null,
                },
                "rules": [{"id": "portable-http", "version": "1.0.0", "digest": digest}],
            }},
            "services": {},
        },
        "evidence": evidence,
        "projectSchemas": {"state": "pinned", "schemas": [{"id": "action@1.0.0", "digest": digest}]},
    });
    let checks = ready["checks"].as_array_mut().unwrap();
    checks
        .push(json!({"id":"packs.consistency","state":"ok","required":true,"reason":"consistent"}));
    checks.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    schemas.validate("packs", &ready)?;
    ready.as_object_mut().unwrap().remove("packs");
    schemas.rejects("packs", &ready);

    let registry = read_json("contracts/diagnostic-registry.v0.8.0.json")?;
    let ids = diagnostic_ids(&registry);
    for id in [
        "runtime.refused",
        "runtime.incompatible",
        "lock.missing",
        "lock.digest-mismatch",
    ] {
        assert!(ids.contains(id), "registry v0.8.0 missing {id}");
    }
    let mut workspace = json!({
        "status": "valid", "schemaVersion": "lekalo/workspace-doctor/v1.3.7",
        "identity": "dev.lekalo.workspace-doctor@1.3.7", "verdict": "ready",
        "children": {"api": {
            "path": "api", "model": {"state":"valid","diagnostics":[]},
            "runtime": {"state":"not-configured"}, "schemaPins": {"state":"valid"},
            "evidence": evidence,
        }},
        "contracts": [],
    });
    schemas.validate("workspace", &workspace)?;
    workspace["children"]["api"]
        .as_object_mut()
        .unwrap()
        .remove("evidence");
    schemas.rejects("workspace", &workspace);
    Ok(())
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[
        ("doctor", "doctor.schema.v0.3.2.json"),
        ("packs", "doctor.schema.v1.3.7.json"),
        ("workspace", "workspace-doctor.schema.v1.3.7.json"),
    ])?;
    let registry = read_json("contracts/diagnostic-registry.v0.2.16.json")?;
    let registry = diagnostic_ids(&registry);
    let goldens = fixtures(ROOT)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<Vec<_>>();
    for required in [
        "doctor.ready.golden.json",
        "doctor.degraded.golden.json",
        "readiness.blocked.golden.json",
        "status.golden.json",
        "status.stale.golden.json",
        "status.invalid.golden.json",
    ] {
        assert!(
            goldens.iter().any(|name| name == required),
            "missing {required}"
        );
    }
    for name in &goldens {
        let report = read_json(&format!("{ROOT}/{name}"))?;
        schemas.validate("doctor", &report)?;
        semantic_check(&report, &registry).map_err(|error| format!("{name}: {error}"))?;
    }
    let invalid = fixtures(&format!("{ROOT}/invalid"))?;
    assert!(!invalid.is_empty(), "missing doctor refusal fixtures");
    for name in &invalid {
        let report = read_json(&format!("{ROOT}/invalid/{name}"))?;
        let valid = schemas.validate("doctor", &report).is_ok()
            && semantic_check(&report, &registry).is_ok();
        assert!(!valid, "{name}: unexpectedly satisfies doctor contract");
    }

    verify_pack_contracts(
        &schemas,
        read_json(&format!("{ROOT}/doctor.ready.golden.json"))?,
    )?;
    Ok(
        json!({"ok":true,"checked":"doctor-contracts-v1","goldens":goldens.len(),"invalid":invalid.len()}),
    )
}
