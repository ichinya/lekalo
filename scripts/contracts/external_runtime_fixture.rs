use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Map, Value};
use std::io::{self, Read, Write};

pub(super) fn service(mode: &str) -> Result<()> {
    let id = match mode {
        "application-reader" | "startup-fixture" => mode,
        "exit-7" => std::process::exit(7),
        "dll-not-found" if cfg!(windows) => std::process::exit(0xC000_0135_u32 as i32),
        _ => return Err(format!("unknown external runtime fixture mode {mode}").into()),
    };
    let mut buffer = Vec::new();
    io::stdin()
        .take(16 * 1024 * 1024)
        .read_to_end(&mut buffer)?;
    let request: Value = serde_json::from_slice(&buffer)?;
    let result = if request["operation"] == "check" {
        let files = request["input"]["files"]
            .as_array()
            .ok_or("runtime fixture missing files")?;
        let mut routes = Vec::new();
        for file in files {
            let content = file["content"]
                .as_str()
                .ok_or("runtime fixture missing file content")?;
            if file["digest"] != sha256(content) {
                return Err("runtime fixture source digest mismatch".into());
            }
            if !content.is_empty() {
                routes.push(json!({"method":"GET","path":content}));
            }
        }
        let mut facts = Map::new();
        let rules = request["input"]["rules"]
            .as_array()
            .ok_or("runtime fixture missing rules")?;
        for pack in rules {
            let id = pack["id"].as_str().ok_or("missing rule pack ID")?;
            let mut rows = Map::new();
            let checks = pack["rules"]["checks"]
                .as_array()
                .ok_or("missing package checks")?;
            for check in checks {
                let id = check["id"].as_str().ok_or("missing check ID")?;
                rows.insert(id.to_owned(), json!({"routes":routes}));
            }
            facts.insert(id.to_owned(), Value::Object(rows));
        }
        json!({"state":"complete","facts":facts})
    } else {
        json!({
            "id":id, "version":"1.0.0", "rules_api":["lekalo/contract-rules/v1"],
            "capabilities":["http.routes/v1"], "operations":["check"]
        })
    };
    let envelope = json!({
        "protocol":request["protocol"], "request_id":request["request_id"], "result":result
    });
    io::stdout().write_all(envelope.to_string().as_bytes())?;
    Ok(())
}
