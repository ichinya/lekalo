use lekalo_contract_gates::workflow::{self, RuntimeGate};
use lekalo_contract_gates::{
    diagnostic_registry::{verify_live_union, Registry},
    Result,
};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const PROTOCOL: &str =
    "cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool --";

struct Boundary {
    checks: usize,
}

impl Boundary {
    fn check(&mut self, passed: bool, label: &str) -> Result<()> {
        self.checks += 1;
        if passed {
            Ok(())
        } else {
            Err(format!("mcp-boundary {label}").into())
        }
    }

    fn contains(&mut self, text: &str, members: &[&str], label: &str) -> Result<()> {
        for member in members {
            self.check(text.contains(member), &format!("{label}: {member}"))?;
        }
        Ok(())
    }

    fn excludes(&mut self, text: &str, members: &[&str], label: &str) -> Result<()> {
        for member in members {
            self.check(!text.contains(member), &format!("{label}: {member}"))?;
        }
        Ok(())
    }
}

fn rust_filenames(root: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in root.read_dir()? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str().filter(|name| name.ends_with(".rs")) {
            files.push(name.to_owned());
        }
    }
    files.sort();
    Ok(files)
}

pub fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    let mut guard = Boundary { checks: 0 };
    let read = |path: &str| fs::read_to_string(root.join(path));
    let transport = "crates/lekalo-cli/src/mcp";
    let files = rust_filenames(&root.join(transport))?;
    guard.check(
        files
            == [
                "cache.rs",
                "catalog.rs",
                "dispatch.rs",
                "execution.rs",
                "mod.rs",
                "read.rs",
                "snapshot.rs",
                "stdio.rs",
                "work.rs",
            ],
        "cli-module-layout",
    )?;
    let transport = files
        .iter()
        .map(|name| read(&format!("{transport}/{name}")))
        .collect::<std::io::Result<Vec<_>>>()?
        .join("\n");

    guard.excludes(
        &transport,
        &[
            "std::net",
            "TcpStream",
            "TcpListener",
            "UdpSocket",
            "reqwest",
            "ureq",
            "hyper",
            "tokio",
        ],
        "no-network-in-transport",
    )?;
    guard.excludes(
        &transport,
        &[
            "adapter_package",
            "native_gate",
            "InstallPlan",
            "orchestration::AdapterSupply",
            "std::process::Command",
        ],
        "no-adapter-or-install",
    )?;
    guard.check(!transport.contains("cache::Session"), "no-cache-session")?;
    guard.check(!transport.contains("record_graph"), "no-graph-cache-record")?;

    let tools = read("crates/lekalo-core/src/mcp/tools.rs")?;
    let catalog = tools
        .split_once("pub const CATALOG")
        .and_then(|(_, tail)| tail.split_once("/// Look up one descriptor by exact tool name."))
        .map(|(catalog, _)| catalog)
        .ok_or("Missing MCP tool catalog")?;
    for name in [
        "lekalo_inspect",
        "lekalo_impact",
        "lekalo_context",
        "lekalo_graph",
        "lekalo_validate",
        "lekalo_target_status",
        "lekalo_trace_export",
    ] {
        guard.check(
            catalog.contains(&format!("\"{name}\"")),
            &format!("catalog-tool: {name}"),
        )?;
    }
    for name in [
        "lekalo_generate",
        "lekalo_write",
        "lekalo_collect",
        "lekalo_install",
        "lekalo_migrate",
        "lekalo_scan",
        "lekalo_report",
        "lekalo_history",
    ] {
        guard.check(
            !catalog.contains(&format!("\"{name}\"")),
            &format!("catalog-clean: {name}"),
        )?;
    }
    guard.check(
        !tools.contains("\"write\"") || !catalog.contains("write"),
        "no-write-mode",
    )?;
    let code = tools
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    guard.excludes(
        &code,
        &[
            "destination",
            "argv",
            "environment",
            "output_path",
            "reportFile",
            "cwd",
            "env",
        ],
        "no-smuggled-member",
    )?;

    let policy = read("crates/lekalo-core/src/mcp/policy.rs")?;
    guard.contains(
        &policy,
        &[
            "\".env\"",
            "DotSegment",
            "Traversal",
            "StreamOrNul",
            "SecretLocation",
        ],
        "policy-refusal",
    )?;
    let cli = read("crates/lekalo-cli/src/mcp/read.rs")?;
    guard.contains(
        &cli,
        &["symlink_metadata", "REPARSE_POINT", "MANIFEST_READ_CAP"],
        "read-seam",
    )?;

    let main = read("crates/lekalo-cli/src/main.rs")?;
    let references = Regex::new(r"(?-u:\bmcp\b)|McpCommands|McpRun")?;
    guard.check(
        main.lines()
            .filter(|line| !line.trim_start().starts_with("//") && references.is_match(line))
            .count()
            <= 6,
        "cli-mcp-references",
    )?;
    guard.check(
        !Regex::new(r"(?-u:\bserve\b)")?.is_match(&main),
        "cli-no-serve-startup",
    )?;

    let registry = Registry::load_at(root)?;
    guard.check(registry.family("mcp.").len() == 11, "registry-family-size")?;
    let embedding = read("crates/lekalo-core/src/diagnostics/registry.rs")?;
    guard.check(
        embedding.contains("MCP_REGISTRY_BYTES"),
        "registry-embedded",
    )?;
    guard.check(embedding.contains("mcp_successor"), "registry-successor")?;
    let normalize = read("crates/lekalo-core/src/diagnostics/normalize.rs")?;
    let producer = read("crates/lekalo-core/src/diagnostics/producer.rs")?;
    guard.check(
        normalize.contains("crate::producer::{build") && producer.contains("mcp_successor"),
        "normalize-consults-mcp-registry",
    )?;

    let mut count = 0;
    for entry in root.join("contracts").read_dir()? {
        if entry?
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("mcp") && name.ends_with(".v0.8.0.json"))
        {
            count += 1;
        }
    }
    guard.check(count == 18, "contract-family-size")?;
    let caller = workflow::jobs(&read(".github/workflows/ci.yml")?)?;
    let platform = workflow::platform(&caller, &read(".github/workflows/ci-platform.yml")?)?;
    for command in ["mcp-gate", "mcp-boundaries"] {
        workflow::contracts_gate(&caller, &format!("{PROTOCOL} {command} --check"))?;
    }
    workflow::runtime_gate(
        &platform,
        &format!("{PROTOCOL} mcp-stdio --check"),
        RuntimeGate::default(),
    )?;

    guard.check(read("docs/mcp.md").is_ok(), "docs-mcp")?;
    guard.check(
        read("examples/mcp/ai-factory-extension.json").is_ok(),
        "extension-example",
    )?;
    Ok(json!({"ok":true,"checks":guard.checks}))
}
