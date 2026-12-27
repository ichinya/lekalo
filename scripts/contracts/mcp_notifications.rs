use crate::mcp_process::{binary, Session};
use lekalo_contract_gates::{physical_project_path, snapshot_files, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

const SUMMARY: &str = "lekalo://project/summary";
const DIAGNOSTICS: &str = "lekalo://project/diagnostics";
const COMMANDS: &str = "planner/lekalo/modules/planner/commands.yaml";
const ERROR_REGISTRY: &str = "planner/lekalo/error-registry.json";

fn update(frame: &Value) -> bool {
    frame["method"] == "notifications/resources/updated"
}

fn revision(response: &Value) -> Result<Value> {
    let text = response["result"]["contents"][0]["text"]
        .as_str()
        .ok_or("Missing MCP summary")?;
    let document: Value = serde_json::from_str(text)?;
    let revision = document["revision"]
        .as_str()
        .ok_or("Missing MCP summary revision")?;
    Ok(json!(revision))
}

pub fn verify(root: &Path) -> Result<Value> {
    let binary = binary()?;
    if !binary.is_file() {
        return Err("build the checkout CLI first or set LEKALO_MCP_BIN".into());
    }
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("mcp-notifications-")
        .tempdir_in(target)?;
    let stage = physical_project_path(scratch.path())?;
    for (name, bytes) in snapshot_files(&root.join("tests/fixtures/inspect/planner"))? {
        let path = stage.join("planner").join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }

    let path = stage.join(COMMANDS);
    let initial = fs::read_to_string(&path)?;
    let description = Regex::new(r"description: [^\r\n]+")?;
    assert!(
        description.is_match(&initial),
        "Missing fixture command description"
    );
    let mutate = |description_text: &str| {
        let replacement = format!("description: {}", json!(description_text));
        fs::write(
            &path,
            description
                .replacen(&initial, 1, regex::NoExpand(&replacement))
                .as_bytes(),
        )
    };
    let mut process = Session::spawn(
        Command::new(binary)
            .args(["mcp", "serve", "--stdio", "--project", "planner"])
            .current_dir(&stage)
            .env("LEKALO_PROJECT", ""),
    )?;
    let initialized = process.request("initialize", json!({
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"notification-gate","version":"1"}
    }))?;
    let resources = &initialized["result"]["capabilities"]["resources"];
    assert_eq!(resources["subscribe"], true);
    assert_eq!(
        resources["listChanged"], false,
        "Catalog identity list is fixed at startup"
    );
    process.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
    let denied = process.request(
        "resources/subscribe",
        json!({"uri":"lekalo://foreign/summary"}),
    )?;
    assert_eq!(denied["error"]["code"], -32602);
    let before = revision(&process.request("resources/read", json!({"uri":SUMMARY}))?)?;
    assert_eq!(
        process.request("resources/subscribe", json!({"uri":SUMMARY,"_meta":{}}))?["result"],
        json!({})
    );
    assert_eq!(
        process.request("resources/subscribe", json!({"uri":SUMMARY}))?["result"],
        json!({})
    );
    mutate("Notification checkpoint one")?;
    process.wait_for(0, update)?;
    let after = revision(&process.request("resources/read", json!({"uri":SUMMARY}))?)?;
    assert_ne!(before, after);
    assert!(process
        .frames()
        .iter()
        .filter(|frame| update(frame))
        .all(|frame| frame.get("id").is_none() && frame["params"]["uri"] == SUMMARY));

    let index = process.frames().len();
    fs::write(&path, "not a valid Model document\n")?;
    process.wait_for(index, update)?;
    assert!(
        process
            .request("resources/read", json!({"uri":SUMMARY}))?
            .get("error")
            .is_some(),
        "Invalidated resource must refuse"
    );
    let index = process.frames().len();
    mutate("Notification checkpoint recovered")?;
    process.wait_for(index, update)?;
    assert!(process
        .request("resources/read", json!({"uri":SUMMARY}))?
        .get("result")
        .is_some());
    assert_eq!(
        process.request("resources/unsubscribe", json!({"uri":SUMMARY}))?["result"],
        json!({})
    );
    let count = process
        .frames()
        .iter()
        .filter(|frame| update(frame))
        .count();
    mutate("Notification checkpoint unsubscribed")?;
    thread::sleep(Duration::from_millis(750));
    assert_eq!(process.request("ping", json!({}))?["result"], json!({}));
    assert_eq!(
        process
            .frames()
            .iter()
            .filter(|frame| update(frame))
            .count(),
        count,
        "Unsubscribe must stop updates"
    );

    assert!(process
        .request("resources/read", json!({"uri":DIAGNOSTICS}))?
        .get("result")
        .is_some());
    assert_eq!(
        process.request("resources/subscribe", json!({"uri":DIAGNOSTICS}))?["result"],
        json!({})
    );
    let source = stage.join(ERROR_REGISTRY);
    let index = process.frames().len();
    fs::write(&source, "{}\n")?;
    let changed = |frame: &Value| update(frame) && frame["params"]["uri"] == DIAGNOSTICS;
    process.wait_for(index, changed)?;
    assert!(
        process
            .request("resources/read", json!({"uri":DIAGNOSTICS}))?
            .get("error")
            .is_some(),
        "Invalid owner must invalidate diagnostics"
    );
    let index = process.frames().len();
    fs::remove_file(source)?;
    process.wait_for(index, changed)?;
    assert!(process
        .request("resources/read", json!({"uri":DIAGNOSTICS}))?
        .get("result")
        .is_some());
    assert_eq!(
        process.request("resources/unsubscribe", json!({"uri":DIAGNOSTICS}))?["result"],
        json!({})
    );
    assert!(
        !stage.join("planner/.lekalo").exists(),
        "Watching must preserve the project state"
    );
    let frames = process.finish()?;
    Ok(json!({
        "ok":true,"gate":"mcp-notifications","updates":frames.iter().filter(|frame| update(frame)).count(),
        "scopeDenials":1,"recovered":true,"errorSourceInvalidation":true,"unsubscribe":true
    }))
}
