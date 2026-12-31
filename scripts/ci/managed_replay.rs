//! Replay the TypeScript owner's checked request/response pairs in host tests.
//! No default service is added to the CLI, runtime artifacts or user projects.
use lekalo_ci::{external_cache::physical, require, sha256, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::{env, fs, io};

pub const ARG: &str = "--replay-managed";
const ROLE: &str = "managed/node-typescript";

pub struct Fixture {
    _home: tempfile::TempDir,
    pub services: String,
}

impl Fixture {
    pub fn install(root: &Path) -> Result<Option<Self>> {
        let mut services: BTreeMap<String, Value> =
            serde_json::from_str(&env::var("LEKALO_SERVICES").unwrap_or_else(|_| "{}".into()))?;
        if services.contains_key(ROLE) {
            return Ok(None);
        }
        let cases =
            physical(&root.join("tests/external/lekalo-typescript/test/managed-host.json"))?;
        let home = tempfile::tempdir()?;
        let binary = physical(home.path())?.join(format!("replay{}", env::consts::EXE_SUFFIX));
        // A Cargo output can be hard-linked and cannot be pinned directly.
        fs::copy(env::current_exe()?, &binary)?;
        services.insert(ROLE.into(), json!({"command": [binary, cases, ARG]}));
        Ok(Some(Self {
            _home: home,
            services: serde_json::to_string(&services)?,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    operation: String,
    input: Value,
    result: Value,
}

fn response(request: Value, cases: &[Case], directory: &Path) -> Result<Value> {
    require(
        request["protocol"] == "lekalo/runtime/v1"
            && request["request_id"].is_string()
            && request.get("input").is_some(),
        "Invalid runtime request",
    )?;
    let input = &request["input"];
    let mut matched = cases
        .iter()
        .filter(|case| request["operation"] == case.operation && input == &case.input);
    let case = matched.next().ok_or("Unknown managed request")?;
    require(matched.next().is_none(), "Ambiguous managed request")?;
    if input.get("sourceFile").is_some() || input.get("sourceDigest").is_some() {
        require(
            input["sourceFile"] == "lekalo-source",
            "Unexpected inspection file",
        )?;
        let bytes = fs::read(directory.join("lekalo-source"))?;
        require(
            input["sourceDigest"] == format!("sha256:{}", sha256(&bytes)),
            "Inspection bytes differ from the recorded request",
        )?;
    }
    require(!case.result.is_null(), "Recorded refusal")?;
    Ok(json!({
        "protocol": request["protocol"],
        "request_id": request["request_id"],
        "result": case.result,
    }))
}

pub fn replay(path: &Path) -> Result<i32> {
    let cases: Vec<Case> = serde_json::from_slice(&fs::read(path)?)?;
    let request = serde_json::from_reader(io::stdin().lock())?;
    println!("{}", response(request, &cases, Path::new("."))?);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_responses_and_recorded_refusals_do_not_yield_success() {
        let request = json!({
            "protocol": "lekalo/runtime/v1", "request_id": "id",
            "operation": "layout", "input": {}
        });
        let case = json!({"operation":"layout","input":{},"result":{}});
        let ambiguous: Vec<Case> = serde_json::from_value(json!([case, case])).unwrap();
        assert!(response(request.clone(), &ambiguous, Path::new(".")).is_err());
        let mut refusal: Case = serde_json::from_value(case).unwrap();
        refusal.result = Value::Null;
        assert!(response(request, &[refusal], Path::new(".")).is_err());
    }

    #[test]
    fn replay_binds_operation_input_and_staged_bytes() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("lekalo-source");
        let input = json!({"sourceFile":"lekalo-source","sourceDigest":format!("sha256:{}", sha256(b"exact"))});
        let mut request = json!({"protocol":"lekalo/runtime/v1", "request_id":"case", "operation":"inspect","input":input});
        let cases: Vec<Case> = serde_json::from_value(
            json!([{"operation":"inspect","input":input,"result":{"ok":true}}]),
        )
        .unwrap();
        let run = |req: &Value| response(req.clone(), &cases, root.path());
        assert!(run(&request).is_err());
        fs::write(&file, b"drift").unwrap();
        assert!(run(&request).is_err());
        fs::write(&file, b"exact").unwrap();
        let reply = run(&request).unwrap();
        assert_eq!(reply["request_id"], "case");
        assert_eq!(reply["result"]["ok"], true);
        request["operation"] = json!("render");
        assert!(run(&request).is_err());
        request["operation"] = json!("inspect");
        request["input"]["extra"] = json!(true);
        assert!(run(&request).is_err());
    }
}
