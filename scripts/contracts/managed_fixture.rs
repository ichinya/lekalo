//! Read-only runtime fixture for host-side managed admission checks.
use crate::{physical_project_path, sha256, Result};
use serde_json::{json, Value};
use std::{env, fs, io};

pub const ARG: &str = "--inspect-managed-fixture";

pub struct Provider {
    _directory: tempfile::TempDir,
    services: String,
}

impl Provider {
    pub fn new() -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let binary = physical_project_path(directory.path())?
            .join(format!("managed-fixture{}", env::consts::EXE_SUFFIX));
        // Cargo can hard-link its output. The runtime requires a single-link executable.
        fs::copy(env::current_exe()?, &binary)?;
        Ok(Self {
            _directory: directory,
            services: json!({"managed/node-typescript": {"command": [binary, ARG]}}).to_string(),
        })
    }

    pub fn services(&self) -> &str {
        &self.services
    }
}

pub fn inspect() -> Result<Value> {
    let request: Value = serde_json::from_reader(io::stdin().lock())?;
    if request["protocol"] != "lekalo/runtime/v1" {
        return Err("Unsupported fixture protocol".into());
    }
    let result = match request["operation"].as_str() {
        Some("describe") => json!({
            "id": "managed-admission-fixture",
            "version": "1.0.0",
            "rules_api": [],
            "capabilities": [],
            "operations": ["managed.layout", "managed.render", "managed.inspectAdapter"],
        }),
        Some("managed.inspectAdapter") => {
            let input = &request["input"];
            if input["sourceFile"] != "lekalo-source"
                || input["path"] != "adapters/managed.mjs"
                || input["sourceDigest"] != sha256(fs::read("lekalo-source")?)
            {
                return Err("Managed fixture received different adapter bytes".into());
            }
            json!({"operations": ["describe", "validate", "verify", "generate"], "protocolVersion": true})
        }
        _ => return Err("Unsupported fixture operation".into()),
    };
    Ok(
        json!({"protocol": request["protocol"], "request_id": request["request_id"], "result": result}),
    )
}
