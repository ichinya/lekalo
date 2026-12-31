use crate::schema_names;
use lekalo_contract_gates::{capture_for, check_status, checkout_binary, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

const VERSION: &str = "0.9.0";
const SCOPE: &str = "discovery-scope";
const RECEIPT: &str = "discovery-scope-receipt";

fn envelope(name: &str, body: Value) -> Value {
    let mut document = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": format!("https://lekalo.dev/schemas/{name}/v{VERSION}"),
        "title": format!("{name} v{VERSION}"),
    });
    document
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    document
}

fn definitions() -> [(String, Value); 2] {
    let identifier = json!({"type": "string", "minLength": 1, "maxLength": 4096});
    let segment = r"(?:[A-Za-z0-9]|[A-Za-z0-9.][A-Za-z0-9._-]{0,62}[A-Za-z0-9_-])";
    let path = json!({
        "type": "string", "minLength": 1, "maxLength": 1024,
        "pattern": format!(r"^(?:\.|{segment}(?:/{segment})*)$"),
        "description": "Literal repository-relative path, or dot; hidden names and actual source capitalization are admitted. Shared escape/device rules and case-accurate physical no-follow checks additionally apply.",
    });
    let digest = json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"});
    let pin = json!({
        "type": "object", "additionalProperties": false,
        "required": ["path", "sha256"], "properties": {"path": identifier, "sha256": digest},
    });
    let scope = json!({
        "type": "object", "additionalProperties": false,
        "required": ["schemaVersion", "identity", "includes", "excludes", "gitIgnore"],
        "properties": {
            "schemaVersion": {"const": format!("lekalo/{SCOPE}/v{VERSION}")},
            "identity": {"const": format!("dev.lekalo.{SCOPE}@{VERSION}")},
            "includes": {"type": "array", "minItems": 1, "maxItems": 32, "items": path},
            "excludes": {"type": "array", "maxItems": 64, "items": path},
            "gitIgnore": {"const": "respect"},
        },
    });
    let reasons = [
        "protected",
        "excluded",
        "outside-includes",
        "gitignored",
        "physical-entry-refused",
        "non-portable-directory",
        "depth-limit",
        "entry-limit",
        "directory-unreadable",
        "manifest-read-or-parse-refused",
    ];
    let limits = [
        "skip-receipt-limit",
        "physical-entry-refused",
        "non-portable-directory",
        "depth-limit",
        "entry-limit",
        "directory-unreadable",
        "manifest-read-or-parse-refused",
        "collection-limit",
    ];
    let receipt = json!({
        "type": "object", "additionalProperties": false,
        "required": ["schemaVersion", "identity", "digest", "source", "input", "includes",
            "excludes", "gitIgnore", "ignoreFiles", "complete", "limits", "skipped", "skippedTruncated"],
        "properties": {
            "schemaVersion": {"const": format!("lekalo/{RECEIPT}/v{VERSION}")},
            "identity": {"const": format!("dev.lekalo.{RECEIPT}@{VERSION}")},
            "digest": digest,
            "source": {"enum": ["builtin", "file"]},
            "input": {"anyOf": [{"type": "null"}, pin]},
            "includes": {"type": "array", "minItems": 1, "maxItems": 32, "uniqueItems": true, "items": path},
            "excludes": {"type": "array", "maxItems": 64, "uniqueItems": true, "items": path},
            "gitIgnore": {"const": "respect"},
            "ignoreFiles": {"type": "array", "maxItems": 128, "items": pin},
            "complete": {"type": "boolean"},
            "limits": {"type": "array", "uniqueItems": true, "items": {"enum": limits}},
            "skipped": {"type": "array", "maxItems": 128, "items": {
                "type": "object", "additionalProperties": false, "required": ["path", "reason"],
                "properties": {"path": identifier, "reason": {"enum": reasons}},
            }},
            "skippedTruncated": {"type": "boolean"},
        },
        "allOf": [{
            "if": {"properties": {"source": {"const": "builtin"}}, "required": ["source"]},
            "then": {"properties": {"input": {"type": "null"}}},
            "else": {"properties": {"input": pin}},
        }],
    });
    [
        (
            format!("{SCOPE}.schema.v{VERSION}.json"),
            envelope(SCOPE, scope),
        ),
        (
            format!("{RECEIPT}.schema.v{VERSION}.json"),
            envelope(RECEIPT, receipt),
        ),
    ]
}

pub fn schema_files(write: bool) -> Result<Value> {
    let directory = env::current_dir()?.join("contracts");
    for (name, document) in definitions() {
        let path = directory.join(&name);
        let bytes = serde_json::to_string_pretty(&document)? + "\n";
        if write {
            fs::write(path, bytes)?;
        } else {
            assert_eq!(fs::read(path)?, bytes.as_bytes(), "generated drift: {name}");
        }
    }
    Ok(json!({"ok": true, "version": VERSION, "mode": if write { "write" } else { "check" }}))
}

fn invoke(binary: &Path, work: &Path, options: &[&str]) -> Result<Value> {
    let args = [
        "--json",
        "init",
        "--adopt",
        "--project",
        ".",
        "--project-id",
        "scoped",
    ];
    let mut command = Command::new(binary);
    command
        .args(args)
        .args(options)
        .env_remove("LEKALO_PROJECT")
        .current_dir(work);
    let output = capture_for(&mut command, 8 * 1024 * 1024, Duration::from_secs(60))?;
    check_status(&output, &args, 0)?;
    let document: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(document["status"], "valid");
    Ok(document)
}

pub fn verify() -> Result<Value> {
    let contracts = schema_names(&[
        (SCOPE, "discovery-scope.schema.v0.9.0.json"),
        (RECEIPT, "discovery-scope-receipt.schema.v0.9.0.json"),
    ])?;
    let input = json!({
        "schemaVersion": "lekalo/discovery-scope/v0.9.0", "identity": "dev.lekalo.discovery-scope@0.9.0",
        "includes": ["app", "app"], "excludes": ["archives"], "gitIgnore": "respect",
    });
    contracts.validate(SCOPE, &input)?;
    let controls = [
        ("schemaVersion", json!("lekalo/discovery-scope/v1.0.0")),
        ("identity", json!("unknown")),
        ("includes", json!([])),
        ("excludes", json!([17])),
        ("gitIgnore", json!("off")),
        ("unknown", json!(true)),
        ("includes", json!(["../escape"])),
        ("includes", json!(["/absolute"])),
        ("includes", json!(["a\\b"])),
    ];
    let control_count = controls.len() + 1;
    for (field, value) in controls {
        let mut document = input.clone();
        document[field] = value;
        contracts.rejects(SCOPE, &document);
    }
    let binary = checkout_binary()?;
    let temp = tempfile::Builder::new()
        .prefix("lekalo-discovery-scope-")
        .tempdir()?;
    let work = temp.path();
    fs::create_dir(work.join("app"))?;
    fs::create_dir(work.join("archives"))?;
    let bytes = json!({
        "name": "synthetic-app", "devDependencies": {"typescript": "1"}, "scripts": {"test": "DO-NOT-EXECUTE"},
    }).to_string() + "\n";
    fs::write(work.join("app/package.json"), &bytes)?;
    fs::write(
        work.join("archives/package.json"),
        r#"{"name":"EXCLUDED-CONTENT-SENTINEL"}"#,
    )?;
    fs::write(work.join(".gitignore"), "archives/\n")?;
    fs::write(work.join("discovery.json"), serde_json::to_vec(&input)?)?;
    let command = |options| -> Result<Value> {
        let receipt = invoke(&binary, work, options)?;
        contracts.validate(RECEIPT, &receipt["detection"]["scope"])?;
        Ok(receipt)
    };
    let preview = command(&["--discovery-scope", "discovery.json", "--dry-run"][..])?;
    let scope = &preview["detection"]["scope"];
    assert_eq!(scope["source"], "file");
    assert_eq!(scope["includes"], json!(["app"]));
    assert_eq!(scope["complete"], true);
    let manifests: Vec<_> = preview["detection"]["manifests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["path"])
        .collect();
    assert_eq!(json!(manifests), json!(["app/package.json"]));
    assert!(!preview.to_string().contains("EXCLUDED-CONTENT-SENTINEL"));
    assert!(!work.join("lekalo").exists());
    let builtin = command(&["--dry-run"])?;
    assert_eq!(builtin["detection"]["scope"]["source"], "builtin");
    assert!(builtin["detection"]["scope"]
        .get("input")
        .is_some_and(Value::is_null));
    let applied = command(&["--discovery-scope", "discovery.json"])?;
    let replay = command(&["--discovery-scope", "discovery.json"])?;
    assert_eq!(applied["changed"], true);
    assert_eq!(replay["changed"], false);
    assert_eq!(scope["digest"], applied["detection"]["scope"]["digest"]);
    assert_eq!(
        applied["detection"]["scope"]["digest"],
        replay["detection"]["scope"]["digest"]
    );
    assert_eq!(fs::read_to_string(work.join("app/package.json"))?, bytes);
    assert_eq!(fs::read_to_string(work.join(".gitignore"))?, "archives/\n");
    let mut open = scope.clone();
    open["unknown"] = json!(true);
    contracts.rejects(RECEIPT, &open);
    Ok(
        json!({"ok": true, "schemas": 2, "negativeControls": control_count, "liveReceipts": 4, "sourcePreserved": true}),
    )
}
