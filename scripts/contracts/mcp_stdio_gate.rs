use crate::{mcp_contract_gate, mcp_process, mcp_stdio_policy};
use lekalo_contract_gates::diagnostic_registry::verify_live_union;
use lekalo_contract_gates::{
    capture_for, capture_with_pipe, check_status, physical_project_path, snapshot_files, Contracts,
    Result,
};
use serde_json::{json, Value};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub(super) const PLANNER: &str = "planner";
pub(super) const FOCUS: &str = "planner.focus_task";
pub(super) const COMMANDS: &str = "planner/lekalo/modules/planner/commands.yaml";
const CATALOG: &str = "mcp.local.json";
const GROUP: &str = "planner-review";
const LIMIT: u64 = 8 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Project,
    Catalog,
    Group,
}

pub(super) struct Suite {
    pub(super) stage: PathBuf,
    binary: PathBuf,
    schemas: Contracts,
    checks: Cell<usize>,
}

pub(super) struct Wire {
    pub(super) frames: Vec<Value>,
    pub(super) stdout: String,
    stderr: String,
}

impl Wire {
    pub(super) fn response(&self, id: u64) -> &Value {
        self.frames
            .iter()
            .find(|frame| frame["id"] == id)
            .unwrap_or(&Value::Null)
    }

    pub(super) fn code(&self, id: u64) -> &Value {
        &self.response(id)["error"]["code"]
    }

    pub(super) fn message(&self, id: u64) -> &Value {
        &self.response(id)["error"]["message"]
    }

    pub(super) fn has_error(&self, message: &str) -> bool {
        self.frames
            .iter()
            .any(|frame| frame["error"]["message"] == message)
    }
}

pub(super) fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

pub(super) fn notice(method: &str) -> Value {
    json!({"jsonrpc":"2.0","method":method})
}

pub(super) fn call(id: u64, tool: &str, arguments: Value) -> Value {
    request(
        id,
        "tools/call",
        json!({"name":format!("lekalo_{}", tool.replace('-', "_")),"arguments":arguments}),
    )
}

pub(super) fn inspect(id: u64, project: &str, symbol: &str) -> Value {
    call(id, "inspect", json!({"projectId":project,"symbol":symbol}))
}

pub(super) fn uri(id: u64, method: &str, resource: &str) -> Value {
    request(id, method, json!({"uri":resource}))
}

fn lifecycle() -> [Value; 2] {
    [
        request(
            1,
            "initialize",
            json!({
                "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"lekalo-stdio-test","version":"0.8.0"}
            }),
        ),
        notice("notifications/initialized"),
    ]
}

pub(super) fn cancelled(id: u64) -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}})
}

impl Suite {
    pub(super) fn check(&self, condition: bool, label: &str) {
        self.checks.set(self.checks.get() + 1);
        assert!(condition, "{label}");
    }

    pub(super) fn schema(&self, family: &str, document: &Value) -> Result<()> {
        self.checks.set(self.checks.get() + 1);
        self.schemas
            .validate(&format!("{family}.schema.v0.8.0.json"), document)
    }

    pub(super) fn reject_schema(&self, family: &str, document: &Value) {
        self.checks.set(self.checks.get() + 1);
        self.schemas
            .rejects(&format!("{family}.schema.v0.8.0.json"), document);
    }

    pub(super) fn tool<'a>(&self, wire: &'a Wire, id: u64) -> &'a Value {
        let response = wire.response(id);
        self.check(!response.is_null(), &format!("Missing tool response {id}"));
        &response["result"]["structuredContent"]
    }

    pub(super) fn validated<'a>(&self, wire: &'a Wire, id: u64, slug: &str) -> Result<&'a Value> {
        let output = self.tool(wire, id);
        let family = format!("mcp-tool-{slug}-output");
        self.schema(&family, output)?;
        let text = wire.response(id)["result"]["content"][0]["text"]
            .as_str()
            .ok_or("Missing MCP tool text content")?;
        let text: Value = serde_json::from_str(text)?;
        self.check(
            serde_json::to_vec(&text)? == serde_json::to_vec(output)?,
            "Tool text and structured content agree",
        );
        self.check(
            output["schemaVersion"] == format!("lekalo/{family}/v0.8.0"),
            "Tool output discriminator",
        );
        self.check(
            output["identity"] == format!("dev.lekalo.{family}@0.8.0"),
            "Tool output identity",
        );
        Ok(output)
    }

    pub(super) fn serve(&self, scope: Scope, calls: &[Value]) -> Result<Wire> {
        self.session(scope, &[], calls)
    }

    pub(super) fn session(&self, scope: Scope, options: &[&str], calls: &[Value]) -> Result<Wire> {
        let frames: Vec<_> = lifecycle()
            .iter()
            .chain(calls)
            .map(Value::to_string)
            .collect();
        self.raw(scope, options, &frames)
    }

    pub(super) fn raw_after_init(&self, scope: Scope, calls: &[String]) -> Result<Wire> {
        let frames: Vec<_> = lifecycle()
            .iter()
            .map(Value::to_string)
            .chain(calls.iter().cloned())
            .collect();
        self.raw(scope, &[], &frames)
    }

    fn raw(&self, scope: Scope, options: &[&str], frames: &[String]) -> Result<Wire> {
        let mut command = Command::new(&self.binary);
        command
            .current_dir(&self.stage)
            .args(["mcp", "serve", "--stdio"])
            .env("LEKALO_PROJECT", "");
        match scope {
            Scope::Project => command.args(["--project", PLANNER]),
            Scope::Catalog => command.args(["--catalog-config", CATALOG]),
            Scope::Group => command.args(["--catalog-config", CATALOG, "--group", GROUP]),
        };
        command.args(options);
        let input = frames.join("\n") + "\n";
        let result = capture_with_pipe(&mut command, input.as_bytes(), LIMIT, WAIT)?;
        check_status(&result, &["mcp", "serve", "--stdio"], 0)?;
        let stdout = String::from_utf8(result.stdout)?;
        let frames = stdout
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<serde_json::Result<_>>()?;
        Ok(Wire {
            frames,
            stdout,
            stderr: String::from_utf8(result.stderr)?,
        })
    }

    fn describe(&self) -> Result<()> {
        let run = || {
            capture_for(
                Command::new(&self.binary)
                    .current_dir(&self.stage)
                    .args(["mcp", "describe", "--json"]),
                LIMIT,
                WAIT,
            )
        };
        let first = run()?;
        self.check(first.status.success(), "Describe exit");
        let document: Value = serde_json::from_slice(&first.stdout)?;
        self.check(document["status"] == "valid", "Describe status");
        let capabilities = &document["capabilities"];
        self.schema("mcp-capabilities", capabilities)?;
        self.check(
            rows(&capabilities["tools"]).len() == 7,
            "Describe lists seven tools",
        );
        self.check(
            rows(&capabilities["resources"]).len() == 5,
            "Describe lists five resources",
        );
        self.check(
            first.stdout == run()?.stdout,
            "Describe bytes are deterministic",
        );
        Ok(())
    }
}

pub(super) fn rows(value: &Value) -> &[Value] {
    value.as_array().expect("Expected MCP array")
}

pub(super) fn string(value: &Value) -> &str {
    value.as_str().expect("Expected MCP string")
}

fn lifecycle_controls(suite: &Suite) -> Result<()> {
    let wire = suite.serve(
        Scope::Project,
        &[
            request(2, "ping", json!({})),
            json!({"broken":true}),
            request(3, "no/such/method", json!({})),
        ],
    )?;
    suite.check(wire.frames.len() == 4, "Lifecycle response count");
    suite.check(
        wire.response(1)["result"]["protocolVersion"] == "2025-11-25",
        "Protocol pin",
    );
    suite.check(wire.response(2)["result"] == json!({}), "Ping result");
    suite.check(
        wire.frames
            .iter()
            .any(|frame| frame["id"].is_null() && frame["error"]["code"] == -32600),
        "Bad envelope has JSON-RPC code -32600",
    );
    suite.check(wire.code(3) == -32601, "Method not found");
    suite.check(
        wire.stderr.contains("lekalo-mcp"),
        "Server logging stays on stderr",
    );
    let invalid = suite.raw_after_init(Scope::Project, &["not json at all".into()])?;
    suite.check(
        invalid
            .frames
            .iter()
            .any(|frame| frame["id"].is_null() && frame["error"]["code"] == -32700),
        "Raw parse error",
    );

    let malformed = suite.serve(
        Scope::Project,
        &[
            json!({"id":20,"method":"ping"}),
            json!({"jsonrpc":"1.0","id":21,"method":"ping"}),
            notice("ping"),
            json!({"jsonrpc":"2.0","id":{"structured":true},"method":"ping"}),
        ],
    )?;
    suite.check(malformed.code(20) == -32600, "Missing RPC version refused");
    suite.check(malformed.code(21) == -32600, "Wrong RPC version refused");
    suite.check(
        malformed
            .frames
            .iter()
            .filter(|frame| frame["id"] == 20 || frame["id"] == 21)
            .count()
            == 2,
        "Malformed envelope IDs stay distinct",
    );
    suite.check(
        malformed
            .frames
            .iter()
            .all(|frame| !frame["id"].is_object()),
        "Structured IDs are rejected",
    );
    let bypass = suite.raw(
        Scope::Project,
        &[],
        &[
            notice("notifications/initialized").to_string(),
            inspect(30, PLANNER, FOCUS).to_string(),
        ],
    )?;
    suite.check(
        bypass.message(30) == "mcp.lifecycle-not-initialized",
        "Initialized notification requires a prior initialize",
    );

    let raw = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"lekalo_inspect","arguments":{"projectId":"planner","projectId":"evil","symbol":"planner.focus_task"}}}"#;
    let duplicate = suite.raw(
        Scope::Project,
        &[],
        &[json!(lifecycle()).to_string(), raw.to_owned()],
    )?;
    suite.check(
        duplicate.has_error("mcp.duplicate-key"),
        "Duplicate input keys refuse",
    );
    suite.check(
        duplicate
            .frames
            .iter()
            .all(|frame| frame["error"].get("message").is_some() || frame["id"] == 1),
        "Duplicate frame executes no tool",
    );
    let capabilities = suite.serve(Scope::Project, &[])?;
    let capabilities = &capabilities.response(1)["result"]["capabilities"];
    suite.check(
        capabilities["resources"]["subscribe"] == true,
        "Advertised subscription support",
    );
    suite.check(
        capabilities["resources"]["listChanged"] == false,
        "Advertised catalog stability",
    );
    let early = suite.raw(
        Scope::Project,
        &[],
        &[inspect(5, PLANNER, FOCUS).to_string()],
    )?;
    suite.check(
        early.message(5) == "mcp.lifecycle-not-initialized",
        "Calls before initialize are refused",
    );
    let cancelled_call = suite.serve(
        Scope::Project,
        &[inspect(77, PLANNER, FOCUS), cancelled(77)],
    )?;
    suite.check(
        cancelled_call.response(77).is_null(),
        "In-flight cancellation suppresses the response",
    );
    let capped = suite.session(
        Scope::Project,
        &["--max-response-bytes", "512"],
        &[inspect(2, PLANNER, FOCUS)],
    )?;
    suite.check(
        capped.has_error("mcp.output-limit"),
        "Oversized response is replaced by a typed refusal",
    );
    suite.check(
        capped.response(2)["error"]["data"]["code"] == "LEK-MCP-005",
        "Output limit registry code",
    );
    suite.check(
        capped.response(2)["error"]["data"]["limit"] == 512,
        "Output limit count",
    );
    suite.check(
        capped.message(2) == "mcp.output-limit",
        "Output limit preserves the pending request ID",
    );
    suite.check(
        !capped.stdout.contains("structuredContent"),
        "Output cap discloses no partial result",
    );
    Ok(())
}

pub(super) fn resource(frame: &Value) -> Result<Value> {
    let text = frame["result"]["contents"][0]["text"]
        .as_str()
        .ok_or("Missing MCP resource text")?;
    Ok(serde_json::from_str(text)?)
}

fn tools_and_resources(suite: &Suite) -> Result<()> {
    let wire = suite.serve(Scope::Project, &[request(2, "tools/list", json!({}))])?;
    let tools = rows(&wire.response(2)["result"]["tools"]);
    suite.check(tools.len() == 7, "Read-only tool catalog size");
    for forbidden in ["write", "generate", "collect", "install", "migrate", "scan"] {
        suite.check(
            tools
                .iter()
                .all(|tool| !string(&tool["name"]).to_lowercase().contains(forbidden)),
            "Write-capable tool absent",
        );
    }
    let unknown = suite.serve(
        Scope::Project,
        &[call(3, "generate", json!({"projectId":PLANNER}))],
    )?;
    suite.check(unknown.code(3) == -32602, "Unknown write tool refuses");
    let before = snapshot_files(&suite.stage)?;
    let wire = suite.serve(
        Scope::Catalog,
        &[
            request(3, "resources/list", json!({})),
            uri(4, "resources/read", "lekalo://planner/project-summary"),
            inspect(10, PLANNER, FOCUS),
            call(
                11,
                "impact",
                json!({"projectId":PLANNER,"mode":"symbol","symbol":FOCUS}),
            ),
            call(
                12,
                "context",
                json!({"projectId":PLANNER,"mode":"symbol","symbol":FOCUS,"budget":5000}),
            ),
            call(
                13,
                "graph",
                json!({"projectId":PLANNER,"mode":"show","symbol":FOCUS}),
            ),
            call(14, "validate", json!({"projectId":PLANNER})),
            call(15, "target-status", json!({"projectId":PLANNER})),
            call(
                16,
                "trace-export",
                json!({"projectId":PLANNER,"manifestRef":"baseline"}),
            ),
        ],
    )?;
    suite.check(
        rows(&wire.response(3)["result"]["resources"]).len() >= 4,
        "Authorized resource list",
    );
    suite.check(
        wire.response(4)["result"]["contents"][0]["mimeType"] == "application/json",
        "Summary MIME type",
    );
    let summary = resource(wire.response(4))?;
    suite.check(
        summary["schemaVersion"] == "lekalo/mcp-resource/v0.8.0",
        "Resource discriminator",
    );
    suite.check(
        string(&summary["revision"]).starts_with("sha256-"),
        "Resource revision",
    );
    for (id, slug) in [
        (10, "inspect"),
        (11, "impact"),
        (12, "context"),
        (13, "graph"),
        (14, "validate"),
        (15, "target-status"),
        (16, "trace-export"),
    ] {
        let output = suite.validated(&wire, id, slug)?;
        suite.check(output["status"] == "valid", "Read tool succeeded");
        suite.check(output.get("result").is_some(), "Read tool returns a result");
        suite.check(
            output.get("failure").is_none(),
            "Successful read tool omits failure",
        );
    }
    let context = &suite.tool(&wire, 12)["result"]["context"];
    suite.check(context["budget"]["limit"] == 5000, "Context budget");
    suite.check(
        context["coverage"]["included"].as_u64().unwrap_or(0) >= 1,
        "Context coverage",
    );
    suite.check(
        context["budget"].get("minimumRequired").is_some(),
        "Context minimum budget",
    );
    let trace = &suite.tool(&wire, 16)["result"];
    suite.check(
        string(&trace["manifestDigest"]).starts_with("sha256:"),
        "Trace manifest digest",
    );
    suite.check(
        snapshot_files(&suite.stage)? == before,
        "Read-only session preserves served fixture bytes",
    );

    let families = [
        ("project-summary", "project-summary"),
        ("modules", "module-list"),
        ("symbol/planner.focus_task", "symbol-metadata"),
        ("targets", "target-status"),
        ("diagnostics", "diagnostics"),
    ];
    let frames: Vec<_> = families
        .iter()
        .enumerate()
        .map(|(index, (path, _))| {
            uri(
                index as u64 + 2,
                "resources/read",
                &format!("lekalo://planner/{path}"),
            )
        })
        .collect();
    let wire = suite.serve(Scope::Catalog, &frames)?;
    for (index, (_, kind)) in families.into_iter().enumerate() {
        let frame = wire.response(index as u64 + 2);
        suite.check(
            frame["result"]["contents"][0]["text"].is_string(),
            "Resource text",
        );
        let doc = resource(frame)?;
        suite.check(doc["kind"] == kind, "Resource family");
        suite.check(
            string(&doc["revision"]).starts_with("sha256-"),
            "Resource revision",
        );
        suite.check(
            doc["schemaVersion"] == "lekalo/mcp-resource/v0.8.0"
                && doc["identity"] == "dev.lekalo.mcp-resource@0.8.0",
            "Resource identity",
        );
        suite.schema("mcp-resource", &doc)?;
    }
    Ok(())
}

fn stage(root: &Path, binary: PathBuf, schemas: Contracts) -> Result<(Suite, tempfile::TempDir)> {
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("mcp-stdio-")
        .tempdir_in(target)?;
    let stage = physical_project_path(scratch.path())?;
    for (file, bytes) in snapshot_files(&root.join("tests/fixtures/inspect/planner"))? {
        let destination = stage.join(PLANNER).join(file);
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::write(destination, bytes)?;
    }
    fs::create_dir_all(stage.join("planner/traces"))?;
    fs::copy(
        root.join("tests/fixtures/trace/full.trace.json"),
        stage.join("planner/traces/full.trace.json"),
    )?;
    let catalog = json!({
        "schemaVersion":"lekalo/mcp-server-config/v0.8.0","identity":"dev.lekalo.mcp-server-config@0.8.0",
        "projects":[{"id":"planner","root":"planner"}],
        "groups":[{"id":"planner-review","projectId":"planner","modules":["planner"]}],
        "manifests":[{"id":"baseline","projectId":"planner","path":"traces/full.trace.json"}],"git":{"changedMode":false}
    });
    fs::write(stage.join(CATALOG), serde_json::to_vec_pretty(&catalog)?)?;
    Ok((
        Suite {
            stage,
            binary,
            schemas,
            checks: Cell::new(0),
        },
        scratch,
    ))
}

pub fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    let mut binary = mcp_process::binary()?;
    if !binary.is_file()
        && std::env::var_os("LEKALO_MCP_BIN").is_none()
        && std::env::var_os("LEKALO_BIN").is_none()
    {
        binary = root
            .join("target/release")
            .join(format!("lekalo{}", std::env::consts::EXE_SUFFIX));
    }
    if !binary.is_file() {
        return Err("server-binary-unavailable: build the CLI or set LEKALO_MCP_BIN".into());
    }
    let (suite, _scratch) = stage(root, binary, mcp_contract_gate::load(root)?)?;
    suite.describe()?;
    lifecycle_controls(&suite)?;
    tools_and_resources(&suite)?;
    mcp_stdio_policy::verify(&suite)?;
    Ok(json!({"ok":true,"gate":"mcp-stdio","checks":suite.checks.get(),"tools":7}))
}
