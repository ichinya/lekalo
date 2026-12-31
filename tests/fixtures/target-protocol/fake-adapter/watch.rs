// Synthetic read-only watch target. The two binaries negotiate independently.
use lekalo_fake_adapter::digest;
use serde_json::{json, Value};
use std::io;
use std::process::{self, Command, Stdio};
use std::time::Duration;
use std::{env, fs, thread};

const MODEL_VERSIONS: [&str; 2] = ["0.2.16", "0.8.0"];
const HANG: Duration = Duration::from_secs(30);
const CONTROL: &str = "src/control.txt";

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{}", digest(bytes))
}

fn check(condition: bool, message: &'static str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}

fn linux_limits() -> io::Result<()> {
    let limits = fs::read_to_string("/proc/self/limits")?;
    for (name, expected) in [
        ("Max address space", ["8589934592", "8589934592", "bytes"]),
        ("Max processes", ["64", "64", "processes"]),
    ] {
        check(
            limits.lines().any(|line| {
                line.strip_prefix(name)
                    .is_some_and(|field| field.split_ascii_whitespace().eq(expected))
            }),
            "namespace bounds missing",
        )?;
    }
    Ok(())
}

fn fault(control: &str, program: &std::path::Path) -> io::Result<()> {
    match control {
        "linux-limits" => linux_limits()?,
        "tree-hang" => {
            let mut child = Command::new(program)
                .arg("--owned-child")
                .stdin(Stdio::null())
                .spawn()?;
            thread::sleep(HANG);
            child.wait()?;
        }
        "child" => {
            if let Ok(mut child) = Command::new(program)
                .arg("--owned-child")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let _ = child.kill();
                child.wait()?;
                return Err(io::Error::other("child was not denied before execution"));
            }
        }
        "crash" => process::exit(23),
        "hang" => thread::sleep(HANG),
        "write" => check(
            fs::write(CONTROL, "UNAUTHORIZED").is_err(),
            "write unexpectedly allowed",
        )?,
        _ => {}
    }
    Ok(())
}

fn capabilities(adapter: &Value, selective: bool, protocol: &Value) -> Value {
    let versions = if selective {
        json!(["0.3.2", "0.8.0"])
    } else {
        json!(["0.3.2"])
    };
    let mut result = json!({
        "adapter": adapter, "protocol_versions": versions,
        "operations": ["describe", "scan", "validate", "verify"],
        "targets": ["watch-fixture"], "profiles": ["default"],
        "read_scopes": [".lekalo/cache/ir/**", "src/**"], "write_scopes": [],
        "transports": ["stdin"], "progress": false, "ir_versions": MODEL_VERSIONS,
        "capabilities": {"scan.symbols": "full"}, "constraints": {"max_entries": 1000}
    });
    if selective && protocol == "0.8.0" {
        result["watch"] = json!({"selection": true, "model_versions": MODEL_VERSIONS});
    }
    result
}

fn ir(request: &Value) -> io::Result<(Vec<u8>, Value)> {
    let bytes = fs::read(request["ir_path"].as_str().expect("captured IR path"))?;
    let document = serde_json::from_slice(&bytes)?;
    Ok((bytes, document))
}

fn run_operation(
    request: &Value,
    response: &mut Value,
    selective: bool,
    program: &std::path::Path,
) -> io::Result<()> {
    let control = fs::read_to_string(CONTROL)?;
    let control = control.trim();
    fault(control, program)?;
    let selection = request
        .get("watch_request")
        .filter(|value| !value.is_null());
    if let Some(selection) = selection {
        check(
            selective && request["protocol_version"] == "0.8.0",
            "unnegotiated selection",
        )?;
        let pins = &selection["pins"];
        let (bytes, document) = ir(request)?;
        check(
            pins["model_version"]
                .as_str()
                .is_some_and(|version| MODEL_VERSIONS.contains(&version))
                && pins["ir_version"] == pins["model_version"]
                && document["contract"]
                    == format!("dev.lekalo.ir@{}", pins["ir_version"].as_str().unwrap())
                && document["modelVersion"] == pins["model_version"]
                && pins["ir_digest"] == sha256(bytes),
            "stale or unknown pins",
        )?;
        let isolated_planner_change = matches!(
            selection["changed_paths"].as_array().map(Vec::as_slice),
            Some([path]) if path.as_str().is_some_and(|p| p.starts_with("lekalo/modules/planner/"))
        );
        check(
            !(selection["scope"] == "module"
                && selection["module"] == "unrelated"
                && isolated_planner_change),
            "unrelated validation executed",
        )?;
        response["evidence"]["watch_digest"] = if control == "bad-echo" {
            json!(format!("sha256:{}", "0".repeat(64)))
        } else {
            json!(sha256(serde_json::to_vec(selection)?))
        };
    }
    let result = match request["operation"].as_str() {
        Some("scan") => {
            let entries = if selection.is_some_and(|selection| selection["module"] != "planner") {
                json!([])
            } else {
                let path = if control == "bad-scan" {
                    "../escape"
                } else {
                    CONTROL
                };
                let detail = if control == "bad-detail" {
                    r#"{"unexpected":true}"#
                } else {
                    r#"{"s":"planner.title","n":"fixture:planner.title","q":"high","l":1}"#
                };
                json!([{"path": path, "kind": "scalar", "detail": detail}])
            };
            json!({"entries": entries, "truncated": false})
        }
        Some("validate" | "verify") => {
            let (_, document) = ir(request)?;
            let version = selection
                .and_then(|selection| selection["pins"]["ir_version"].as_str())
                .unwrap_or("0.2.16");
            check(
                document["contract"] == format!("dev.lekalo.ir@{version}"),
                "captured IR missing",
            )?;
            let invalid = control == "invalid"
                || (control == "unrelated-invalid"
                    && selection.is_none_or(|selection| selection["module"] == "unrelated"));
            json!({"ok": !invalid, "findings": []})
        }
        _ => return Err(io::Error::other("mutating/unexpected operation")),
    };
    response["result"] = result;
    Ok(())
}

fn main() -> io::Result<()> {
    if env::args().nth(1).as_deref() == Some("--owned-child") {
        thread::sleep(HANG);
        return Ok(());
    }
    let program = env::current_exe()?;
    let adapter = json!({
        "id": "watch-fixture", "version": "0.8.0", "digest": sha256(fs::read(&program)?)
    });
    let request: Value = serde_json::from_reader(io::stdin().lock())?;
    let mut response = json!({
        "protocol": "lekalo.target/v1", "status": "ok", "evidence": {"adapter": adapter},
        "protocol_version": request["protocol_version"], "operation": request["operation"],
        "request_id": request["request_id"]
    });
    let selective = env!("CARGO_BIN_NAME") == "watch-selective-adapter";
    if request["operation"] == "describe" {
        response["capabilities"] = capabilities(&adapter, selective, &request["protocol_version"]);
        if let Some(selection) = request
            .get("watch_request")
            .filter(|value| !value.is_null())
        {
            response["evidence"]["watch_digest"] = json!(sha256(serde_json::to_vec(selection)?));
        }
    } else {
        run_operation(&request, &mut response, selective, &program)?;
    }
    serde_json::to_writer(io::stdout().lock(), &response)?;
    Ok(())
}
