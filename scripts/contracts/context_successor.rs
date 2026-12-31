const COMMANDS: &str = r#"schema_version: '0.8.0'
definitions:
  - id: tasks.complete
    kind: command
    version: 1
    input:
      - name: title
        type: tasks.text
        required: true
        default: sample
    returns: 'list<tasks.task>?'
    emits:
      - tasks.completed
"#;
const QUERIES: &str = r#"schema_version: '0.8.0'
definitions:
  - id: tasks.find
    kind: query
    version: 1
    input:
      - name: tags
        type: 'list<tasks.text?>?'
        default: null
      - name: maximum
        type: tasks.integer
        default: 9223372036854775807
    reads:
      - tasks.task
    returns: tasks.task
  - id: tasks.empty
    kind: query
    version: 1
    reads:
      - tasks.task
    returns: tasks.task
"#;
const EVENTS: &str = r#"schema_version: '0.8.0'
definitions:
  - id: tasks.completed
    kind: event
    version: 1
    payload:
      - name: title
        type: tasks.text
        default: event-title
"#;
const ENTITIES: &str = r#"    relations:
      - id: tasks.rel.parent
        target: tasks.task
        localFields:
          - title
        targetFields:
          - title
        min: 0
        max: null
        ownership: local
        onDetach: retain-history
        onDelete: restrict
    uniqueConstraints:
      - id: tasks.unique.title
        fields:
          - title
        comparison: exact-text
        scope: global
  - id: tasks.integer
    kind: scalar
    version: 1
    base: number
"#;

use crate::mcp_process::{self, Session};
use lekalo_contract_gates::{
    capture, check_status, physical_project_path, snapshot_files, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CAPSULE: &str = "context-capsule";
const RESULT: &str = "context-result";
const CONTEXT_OUTPUT: &str = "mcp-tool-context-output";
const GRAPH_OUTPUT: &str = "mcp-tool-graph-output";
const SYMBOLS: [&str; 6] = [
    "tasks.complete",
    "tasks.find",
    "tasks.empty",
    "tasks.task",
    "tasks.priority",
    "tasks.completed",
];
const PROJECT: &str = "mcp.local.json";
const TASKS: &str = "lekalo/modules/tasks";
const LIMIT: u64 = 8 * 1024 * 1024;

struct Suite {
    project: PathBuf,
    binary: PathBuf,
    schemas: Contracts,
    calls: Cell<usize>,
}

fn fixture(root: &Path, project: &Path) -> Result<()> {
    let source = root.join("tests/fixtures/change/field-vertical");
    let versioned = [
        "lekalo/project.yaml",
        "lekalo/modules/tasks/module.yaml",
        "lekalo/modules/tasks/entities.yaml",
    ];
    for (path, mut bytes) in snapshot_files(&source)? {
        if path.starts_with(".lekalo") {
            continue;
        }
        if versioned.iter().any(|name| path == Path::new(name)) {
            bytes = String::from_utf8(bytes)?
                .replace("0.2.16", "0.8.0")
                .into_bytes();
        }
        let destination = project.join(path);
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::write(destination, bytes)?;
    }
    let tasks = project.join(TASKS);
    for (name, yaml) in [
        ("commands", COMMANDS),
        ("queries", QUERIES),
        ("events", EVENTS),
    ] {
        fs::write(tasks.join(format!("{name}.yaml")), yaml)?;
    }
    let entities = tasks.join("entities.yaml");
    let mut source = fs::read_to_string(&entities)?.replacen(
        "      - value: low",
        "      - value: low\n        wire_value: 17",
        1,
    );
    source.push_str(ENTITIES);
    fs::write(entities, source)?;
    Ok(())
}

impl Suite {
    fn context(&self, symbol: &str, budget: &str, json: bool) -> Result<String> {
        let mut args = vec![
            "context",
            symbol,
            "--budget",
            budget,
            "--project",
            ".",
            "--no-cache",
        ];
        if json {
            args.push("--json");
        }
        self.calls.set(self.calls.get() + 1);
        let output = capture(
            Command::new(&self.binary)
                .args(&args)
                .current_dir(&self.project)
                .env("LEKALO_PROJECT", ""),
            LIMIT,
        )?;
        check_status(&output, &args, 0)?;
        Ok(String::from_utf8(output.stdout)?)
    }

    fn capsule(&self, symbol: &str, budget: &str) -> Result<Value> {
        let document: Value = serde_json::from_str(&self.context(symbol, budget, true)?)?;
        self.schemas.validate(CAPSULE, &document["context"])?;
        Ok(document["context"].clone())
    }

    fn tool(&self, mcp: &mut Session, name: &str, args: Value, schema: &str) -> Result<Value> {
        self.calls.set(self.calls.get() + 1);
        let response = mcp.request("tools/call", json!({"name":name,"arguments":args}))?;
        assert_eq!(response["result"]["isError"], false, "{response}");
        let envelope = &response["result"]["structuredContent"];
        self.schemas.validate(schema, envelope)?;
        Ok(envelope.clone())
    }
}

fn card<'a>(capsule: &'a Value, symbol: &str) -> &'a Value {
    capsule["sections"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|facts| facts.as_array().unwrap())
        .find(|fact| {
            ["operation", "entity", "type"]
                .iter()
                .any(|kind| fact["id"] == format!("{kind}:{symbol}"))
        })
        .unwrap_or_else(|| panic!("No context fact for {symbol}"))
}

fn collect_context(suite: &Suite) -> Result<BTreeMap<&'static str, Value>> {
    let mut values = BTreeMap::new();
    for symbol in SYMBOLS {
        let first = suite.context(symbol, "100000", true)?;
        assert_eq!(
            first,
            suite.context(symbol, "100000", true)?,
            "{symbol}: JSON changed"
        );
        let markdown = suite.context(symbol, "100000", false)?;
        assert_eq!(
            markdown,
            suite.context(symbol, "100000", false)?,
            "{symbol}: Markdown changed"
        );
        assert!(markdown.contains("dev.lekalo.context@0.8.0"));
        let markers: &[&str] = match symbol {
            "tasks.find" => &["9223372036854775807", "default input tags: null"],
            "tasks.complete" => &["returns: list<tasks.task>?", "emits: tasks.completed"],
            "tasks.task" => &["tasks.rel.parent", "tasks.unique.title"],
            _ => &[],
        };
        for marker in markers {
            assert!(markdown.contains(marker), "{symbol}: missing {marker}");
        }
        let document: Value = serde_json::from_str(&first)?;
        suite.schemas.validate(RESULT, &document)?;
        let capsule = &document["context"];
        suite.schemas.validate(CAPSULE, capsule)?;
        assert_eq!(capsule["modelVersion"], "0.8.0");
        if symbol == "tasks.find" {
            assert!(first.contains(r#""default":9223372036854775807"#));
        }
        values.insert(symbol, capsule.clone());
    }
    Ok(values)
}

fn verify_facts(suite: &Suite, capsules: &BTreeMap<&str, Value>) -> Result<Value> {
    let command = &card(&capsules["tasks.complete"], "tasks.complete")["contract"];
    assert_eq!(command["emits"], json!(["tasks.completed"]));
    assert_eq!(command["input"][0]["default"], "sample");
    assert_eq!(
        command["returns"],
        json!({"optional":{"list":{"ref":"tasks.task"}}})
    );
    assert!(capsules["tasks.complete"]["sections"]["effects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|fact| fact["kind"] == "emit-event" && fact["resource"]["id"] == "tasks.completed"));
    let query = &card(&capsules["tasks.find"], "tasks.find")["contract"];
    let tags = query["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == "tags")
        .unwrap();
    assert_eq!(
        tags["type"],
        json!({"optional":{"list":{"optional":{"ref":"tasks.text"}}}})
    );
    assert_eq!(tags.get("default"), Some(&Value::Null));
    assert_eq!(
        card(&capsules["tasks.empty"], "tasks.empty")["contract"]["input"],
        json!([])
    );
    let entity = &card(&capsules["tasks.task"], "tasks.task")["contract"];
    assert_eq!(entity["relations"][0]["id"], "tasks.rel.parent");
    assert_eq!(entity["uniqueConstraints"][0]["id"], "tasks.unique.title");
    let low = card(&capsules["tasks.priority"], "tasks.priority")["contract"]["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["value"] == "low")
        .unwrap();
    assert_eq!(low["wireValue"], 17);

    let tiny = suite.capsule("tasks.find", "1")?;
    assert_eq!(tiny["budget"]["fits"], false);
    assert_eq!(tiny["sections"], json!({}));
    assert!(tiny["manifest"]["excluded"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == "operation:tasks.find" && row["reason"] == "budget"));
    assert_eq!(
        tiny["budget"]["minimumRequired"],
        capsules["tasks.find"]["budget"]["minimumRequired"]
    );
    let root_tokens = capsules["tasks.find"]["manifest"]["included"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "operation:tasks.find")
        .unwrap()["tokens"]
        .to_string();
    let root_only = suite.capsule("tasks.find", &root_tokens)?;
    assert_eq!(card(&root_only, "tasks.find")["contract"], *query);
    Ok(tiny)
}

fn verify_host(suite: &Suite, capsules: &BTreeMap<&str, Value>, tiny: &Value) -> Result<()> {
    fs::write(
        suite.project.join(PROJECT),
        serde_json::to_vec(&json!({
            "schemaVersion":"lekalo/mcp-server-config/v0.8.0",
            "identity":"dev.lekalo.mcp-server-config@0.8.0",
            "projects":[{"id":"tasks","root":"."}],
        }))?,
    )?;
    let mut mcp = Session::spawn(
        Command::new(&suite.binary)
            .args(["mcp", "serve", "--stdio", "--catalog-config", PROJECT])
            .current_dir(&suite.project)
            .env("LEKALO_PROJECT", ""),
    )?;
    let initialized = mcp.request(
        "initialize",
        json!({
            "protocolVersion":"2025-11-25", "capabilities":{},
            "clientInfo":{"name":"lekalo-context-successor-gate","version":"0.8.0"},
        }),
    )?;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    mcp.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
    for symbol in SYMBOLS {
        let mut output = suite.tool(
            &mut mcp,
            "lekalo_context",
            json!({
                "projectId":"tasks", "mode":"symbol", "symbol":symbol, "budget":100000,
            }),
            CONTEXT_OUTPUT,
        )?;
        assert_eq!(output["contractPins"]["context"], "0.8.0");
        assert_eq!(output["result"]["context"], capsules[symbol]);
        output["contractPins"]["context"] = json!("0.2.16");
        suite.schemas.rejects(CONTEXT_OUTPUT, &output);
    }
    suite.tool(&mut mcp, "lekalo_context", json!({
        "projectId":"tasks", "mode":"changed", "changedSymbols":["tasks.complete","tasks.find"], "budget":100000,
    }), CONTEXT_OUTPUT)?;
    let bounded = suite.tool(
        &mut mcp,
        "lekalo_context",
        json!({
            "projectId":"tasks", "mode":"symbol", "symbol":"tasks.find", "budget":1,
        }),
        CONTEXT_OUTPUT,
    )?;
    assert_eq!(bounded["result"]["context"], *tiny);
    for mode in ["show", "callers", "path", "export"] {
        let mut args = json!({"projectId":"tasks","mode":mode});
        match mode {
            "path" => {
                args["from"] = json!("tasks.complete");
                args["to"] = json!("tasks.completed");
            }
            "export" => {}
            _ => args["symbol"] = json!("tasks.completed"),
        }
        let mut output = suite.tool(&mut mcp, "lekalo_graph", args, GRAPH_OUTPUT)?;
        assert_eq!(output["contractPins"]["graph"], "0.8.0");
        if mode == "export" {
            output["contractPins"]["graph"] = json!("0.2.16");
            suite.schemas.rejects(GRAPH_OUTPUT, &output);
        }
    }
    mcp.finish()?;
    fs::remove_file(suite.project.join(PROJECT))?;
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let work = tempfile::Builder::new()
        .prefix("lekalo-context-successor-")
        .tempdir()?;
    let mut resources = Vec::new();
    for name in [CAPSULE, RESULT, CONTEXT_OUTPUT, GRAPH_OUTPUT] {
        resources.push(SchemaResource::read(
            root,
            name,
            &format!("{name}.schema.v0.8.0.json"),
            None,
        )?);
    }
    let suite = Suite {
        project: physical_project_path(work.path())?,
        binary: mcp_process::binary()?,
        schemas: Contracts::compile(resources)?,
        calls: Cell::new(0),
    };
    fixture(root, &suite.project)?;
    let before = snapshot_files(&suite.project)?;
    let capsules = collect_context(&suite)?;
    let tiny = verify_facts(&suite, &capsules)?;
    verify_host(&suite, &capsules, &tiny)?;
    let commands = suite.project.join(TASKS).join("commands.yaml");
    let enlarged = COMMANDS.replacen(
        "default: sample",
        &format!("default: {}", "x".repeat(2000)),
        1,
    );
    fs::write(&commands, enlarged)?;
    let enlarged = suite.capsule("tasks.complete", "100000")?;
    assert!(
        enlarged["budget"]["minimumRequired"].as_u64().unwrap()
            > capsules["tasks.complete"]["budget"]["minimumRequired"]
                .as_u64()
                .unwrap()
    );
    fs::write(commands, COMMANDS)?;
    assert_eq!(snapshot_files(&suite.project)?, before);
    assert!(!suite.project.join(".lekalo").exists());
    assert_eq!(suite.calls.get(), 39);
    Ok(
        json!({"ok":true,"gate":"context-successor","calls":suite.calls.get(),"schemas":4,
        "mcpStdio":true,"readOnlySourcePreserved":true}),
    )
}
