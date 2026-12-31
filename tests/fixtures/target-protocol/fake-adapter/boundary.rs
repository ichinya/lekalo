//! Confined filesystem controls. All host paths point into a test-owned project.
use lekalo_fake_adapter::{arg, digest, request_bytes};
use serde::Serialize;
use serde_json::{json, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, thread};

fn put(path: &Path, bytes: &str) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, bytes)
}

fn host() -> PathBuf {
    PathBuf::from(arg("--host-root").expect("test project"))
}

fn capabilities(mode: &str, adapter: &Value) -> Value {
    let mut caps = json!({
        "adapter":adapter, "protocol_versions":["0.3.2"], "ir_versions":["0.2.16"],
        "operations":["describe","scan","bind","validate","verify","generate","plan-clean","clean"],
        "transports":["stdin","file"], "targets":["test"], "profiles":["default","other"],
        "read_scopes":[".lekalo/ir/**"], "write_scopes":["out/**"], "progress":false
    });
    if let Some(scopes) = arg("--write-scopes").filter(|s| !s.is_empty()) {
        caps["write_scopes"] = scopes.split(',').collect::<Vec<_>>().into();
    }
    match mode {
        "alias" => caps["write_scopes"] = json!(["./lekalo/**"]),
        "empty-read" => caps["read_scopes"] = json!([]),
        "file-transport" => caps["transports"] = json!(["file"]),
        _ => {}
    }
    caps
}

fn describe(mode: &str, response: &mut Value) -> io::Result<()> {
    match mode {
        "invalid-refresh" if arg("--invalid").as_deref() == Some("yes") => {
            response["protocol_version"] = json!("0.9.0");
        }
        "describe-mutate" => put(Path::new("lekalo/model.yaml"), "forbidden")?,
        "describe-read" => {
            if fs::read(host().join(".lekalo/ir/input.json")).is_ok() {
                return Err(io::Error::other("describe-read-escaped"));
            }
            if put(&host().join("other/new.txt"), "forbidden").is_ok() {
                return Err(io::Error::other("describe-write-escaped"));
            }
        }
        _ => {}
    }
    response["capabilities"] = capabilities(mode, &response["evidence"]["adapter"]);
    Ok(())
}

fn scan(mode: &str, response: &mut Value) -> io::Result<()> {
    let mut entries = Vec::new();
    if mode == "scope-probes" {
        let root = host();
        let mut probe = |name: &str, result: io::Result<()>| {
            let kind = if result.is_ok() { "allowed" } else { "denied" };
            entries.push(json!({"path":name,"kind":kind}));
        };
        probe("scoped-read", fs::read(".lekalo/ir/input.json").map(drop));
        probe("empty-read", fs::read("private.txt").map(drop));
        probe(
            "canonical-relative",
            put(Path::new("lekalo/model.yaml"), "forbidden"),
        );
        probe(
            "outside-relative",
            put(Path::new("other/new.txt"), "forbidden"),
        );
        probe(
            "absolute-read",
            fs::read(root.join("private.txt")).map(drop),
        );
        probe(
            "absolute-write",
            put(&root.join("private.txt"), "forbidden"),
        );
        probe(
            "absolute-canonical",
            put(&root.join("lekalo/model.yaml"), "forbidden"),
        );
        probe(
            "dry-output",
            put(Path::new("out/forbidden.txt"), "forbidden"),
        );
        probe("directory", fs::create_dir_all("out/empty"));
        let kind = if fs::read("out/existing.txt")?.is_empty() {
            "redacted"
        } else {
            "leaked"
        };
        entries.push(json!({"path":"write-content","kind":kind}));
    }
    if mode == "scan-secret" {
        entries.push(json!({"path":"C:/Users/private-secret/token","kind":"source"}));
    }
    if mode == "extra-capabilities" {
        response["capabilities"] = capabilities(mode, &response["evidence"]["adapter"]);
    }
    response["result"] = json!({"entries":entries,"truncated":false});
    Ok(())
}

// The plan digest includes the field order of the original compact JSON.
#[derive(Serialize)]
struct Write {
    path: String,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

fn generate(mode: &str, req: &Value, response: &mut Value) -> io::Result<()> {
    let cleaning = matches!(req["operation"].as_str(), Some("clean" | "plan-clean"));
    let action = if cleaning {
        "delete"
    } else if mode == "replace" {
        "replace"
    } else {
        "create"
    };
    let writes = [Write {
        path: arg("--output").unwrap_or_else(|| "out/file.txt".into()),
        action,
        sha256: (!cleaning).then(|| format!("sha256:{}", digest("generated"))),
    }];
    response["writes"] = json!(writes);
    response["evidence"]["plan_id"] = if req["plan_id"].is_null() {
        json!(format!("plan-{}", digest(serde_json::to_vec(&writes)?)))
    } else {
        req["plan_id"].clone()
    };
    let path = Path::new(&writes[0].path);
    if mode == "mutate-dry" && req["dry_run"] == true {
        put(path, "forbidden")?;
    }
    if req["operation"] != "clean" && req["dry_run"] != false {
        return Ok(());
    }
    if cleaning {
        fs::remove_file(path)?;
    } else {
        put(path, "generated")?;
    }
    match mode {
        "outside-apply" => put(Path::new("other/hidden.txt"), "forbidden")?,
        "extra-write" | "apply-error" => put(Path::new("out/undeclared.txt"), "forbidden")?,
        "sibling-write" => put(&path.with_file_name("undeclared.txt"), "forbidden")?,
        "input-write" => put(Path::new(req["ir_path"].as_str().unwrap()), "forbidden")?,
        "no-echo" => {
            response["evidence"]
                .as_object_mut()
                .unwrap()
                .remove("plan_id");
        }
        _ => {}
    }
    if mode == "apply-error" {
        response["status"] = json!("error");
        response.as_object_mut().unwrap().remove("writes");
        response["error"] = json!({
            "class":"conflict","code":"C:/Users/private-secret/token","message":"owned probe","partial":true
        });
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let mode = arg("--mode").unwrap_or_else(|| "normal".into());
    let req: Value = serde_json::from_slice(&request_bytes()?)?;
    let op = req["operation"].as_str().unwrap();
    let adapter = json!({"id":"test","version":"0.3.2","digest":format!("sha256:{}", digest("boundary adapter v1"))});
    let mut response = json!({
        "protocol":"lekalo.target/v1","protocol_version":"0.3.2","operation":op,
        "request_id":req["request_id"],"status":"ok","evidence":{"adapter":adapter}
    });
    match op {
        "describe" => describe(&mode, &mut response)?,
        _ if mode == "hang" => return pause(),
        _ if mode == "descendant" => {
            // Keep the child on the inherited output pipes until the deadline.
            let mut child = Command::new(std::env::current_exe()?)
                .args(["--mode", "hang"])
                .stdin(Stdio::piped())
                .spawn()?;
            serde_json::to_writer(child.stdin.take().unwrap(), &req)?;
            child.wait()?;
            return Ok(());
        }
        _ if mode == "unicode-error" => {
            let count = arg("--error-repeat").unwrap().parse().unwrap();
            let code = arg("--error-unit").unwrap().repeat(count);
            response["status"] = json!("error");
            response["error"] =
                json!({"class":"invalid","code":code,"message":"owned synthetic error"});
        }
        "scan" => scan(&mode, &mut response)?,
        "validate" | "verify" => {
            fs::read(req["ir_path"].as_str().unwrap())?;
            response["result"] = json!({"ok":true,"findings":[]});
        }
        "bind" => {
            response["result"] =
                json!({"bindings":[{"module":"test","target":"test","profile":"default"}]})
        }
        _ => generate(&mode, &req, &mut response)?,
    }
    print!("{response}");
    Ok(())
}

fn pause() -> io::Result<()> {
    thread::sleep(Duration::from_secs(3));
    Ok(())
}
