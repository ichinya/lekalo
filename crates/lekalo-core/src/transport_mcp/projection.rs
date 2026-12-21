//! Deterministic inspect, context, impact, and native-binding freshness
//! projections for MCP tool transport attachments (issue #187, ADR-0051).

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Value};

use crate::diagnostics::DiagnosticSet;
use crate::ir::{CompiledProject, Definition};
use crate::observed::types::{BindingState, ObservedIndex};
use crate::observed::view::{record_completeness, Completeness};
use crate::project_fs::Fs;
use crate::transport_http;

use super::diff::{compare, McpDiffResult};
use super::types::{tool_to_json, McpTransportDocument, ToolBinding};

/// Freshness of one MCP tool linked to its selected native binding in
/// `.lekalo/observed/`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolFreshness {
    pub tool: String,
    pub invokes: String,
    pub native_binding: String,
    pub freshness: &'static str,
    pub binding_status: &'static str,
    pub completeness: &'static str,
    pub fingerprint: Option<String>,
    pub location: Option<String>,
}

impl ToolFreshness {
    pub fn to_json(&self) -> Value {
        json!({
            "tool": self.tool,
            "invokes": self.invokes,
            "nativeBinding": self.native_binding,
            "freshness": self.freshness,
            "bindingStatus": self.binding_status,
            "completeness": self.completeness,
            "fingerprint": self.fingerprint,
            "location": self.location,
        })
    }
}

/// Resolve one MCP tool's freshness against the optional observed index and
/// optional confined project root (re-checking the live source file digest
/// read-only so source edits flip freshness to `stale` immediately).
pub fn tool_freshness(
    tool: &ToolBinding,
    observed: Option<&ObservedIndex>,
    root: Option<&Path>,
) -> ToolFreshness {
    let target_symbol = tool.effective_native_binding();
    let Some(index) = observed else {
        return ToolFreshness {
            tool: tool.key(),
            invokes: tool.invokes.as_str().to_owned(),
            native_binding: target_symbol.to_owned(),
            freshness: "unbound",
            binding_status: "none",
            completeness: Completeness::Unknown.key(),
            fingerprint: None,
            location: None,
        };
    };
    let Some(record) = index.symbol(target_symbol) else {
        return ToolFreshness {
            tool: tool.key(),
            invokes: tool.invokes.as_str().to_owned(),
            native_binding: target_symbol.to_owned(),
            freshness: "unbound",
            binding_status: "none",
            completeness: Completeness::Unknown.key(),
            fingerprint: None,
            location: None,
        };
    };
    let live_drifted = record.state == BindingState::Current
        && match (root, &record.fingerprint, &record.location) {
            (Some(project_root), Some(expected), Some(loc)) => match Fs::open(project_root)
                .and_then(|fs| fs.read_logical(&loc.path, 16 * 1024 * 1024))
            {
                Ok(Some(bytes)) => {
                    let actual = format!("sha256:{}", crate::digest::sha256_hex(&bytes));
                    actual != *expected
                }
                _ => true,
            },
            _ => false,
        };
    let freshness = if live_drifted {
        "stale"
    } else {
        match record.state {
            BindingState::Current => "current",
            BindingState::Stale => "stale",
            BindingState::Unknown => "unknown",
        }
    };
    let binding_status = record.status.key();
    let completeness = if live_drifted {
        Completeness::Incomplete.key()
    } else {
        record_completeness(record).key()
    };
    let location = record.location.as_ref().map(|loc| match loc.line {
        Some(line) => format!("{}:{line}", loc.path),
        None => loc.path.clone(),
    });
    ToolFreshness {
        tool: tool.key(),
        invokes: tool.invokes.as_str().to_owned(),
        native_binding: target_symbol.to_owned(),
        freshness,
        binding_status,
        completeness,
        fingerprint: record.fingerprint.clone(),
        location,
    }
}

/// Find sibling HTTP Model endpoints that invoke the same semantic operation.
pub fn sibling_http_endpoints(project: &CompiledProject, operation: &str) -> Vec<Value> {
    let mut rows: Vec<Value> = project
        .definitions
        .iter()
        .filter_map(|def| match def {
            Definition::Endpoint(ep) if ep.invokes.as_str() == operation => Some(json!({
                "endpoint": ep.id.as_str(),
                "method": ep.method.as_str(),
                "path": ep.path.as_str(),
                "invokes": ep.invokes.as_str(),
            })),
            _ => None,
        })
        .collect();
    rows.sort_by(|a, b| a["endpoint"].as_str().cmp(&b["endpoint"].as_str()));
    rows
}

/// Inspect one MCP tool joined with its server surface, semantic operation,
/// sibling HTTP endpoints, and native-binding freshness.
pub fn inspect_tool(
    document: &McpTransportDocument,
    server: &str,
    tool_name: &str,
    project: &CompiledProject,
    observed: Option<&ObservedIndex>,
    root: Option<&Path>,
) -> Result<Value, DiagnosticSet> {
    let tool = document.tool(server, tool_name).ok_or_else(|| {
        transport_http::rule_set(
            "transport.endpoint-unresolved",
            "tool-not-found",
            Some(&format!("{server}/{tool_name}")),
        )
    })?;
    let server_decl = document.server(server).ok_or_else(|| {
        transport_http::rule_set(
            "transport.contract-invalid",
            "server-unresolved",
            Some(server),
        )
    })?;
    let op_kind = project
        .definitions
        .iter()
        .find(|def| def.id().as_str() == tool.invokes.as_str())
        .map(|def| def.kind().as_str())
        .unwrap_or("unknown");
    let freshness = tool_freshness(tool, observed, root);
    let http_siblings = sibling_http_endpoints(project, tool.invokes.as_str());

    Ok(json!({
        "schemaVersion": document.schema_version(),
        "identity": document.identity(),
        "projectId": document.project_id().as_str(),
        "server": {
            "id": server_decl.id.as_str(),
            "surface": server_decl.surface,
            "title": server_decl.title,
        },
        "operation": {
            "id": tool.invokes.as_str(),
            "kind": op_kind,
        },
        "tool": tool_to_json(tool),
        "httpSiblings": http_siblings,
        "freshness": freshness.to_json(),
    }))
}

/// Build the additive MCP transport projection for `lekalo context` over one
/// set of root semantic symbol ids. Returns `None` when no tool invokes or
/// binds any of the requested symbols.
pub fn operation_context(
    document: &McpTransportDocument,
    symbol_ids: &[String],
    project: &CompiledProject,
    observed: Option<&ObservedIndex>,
    root: Option<&Path>,
) -> Option<Value> {
    let targets: BTreeSet<&str> = symbol_ids.iter().map(String::as_str).collect();
    let matched: Vec<&ToolBinding> = document
        .tools()
        .iter()
        .filter(|tool| {
            targets.contains(tool.invokes.as_str())
                || targets.contains(tool.effective_native_binding())
        })
        .collect();
    if matched.is_empty() {
        return None;
    }
    let tools: Vec<Value> = matched
        .iter()
        .map(|tool| {
            let server = document.server(tool.server.as_str());
            json!({
                "key": tool.key(),
                "server": tool.server.as_str(),
                "surface": server.map(|s| s.surface.as_str()).unwrap_or(""),
                "name": tool.name,
                "invokes": tool.invokes.as_str(),
                "inputSchema": tool.input_schema.to_json(),
                "inputBindings": tool.input_bindings.iter().map(|b| json!({
                    "wire": b.wire,
                    "field": b.field,
                    "required": b.required,
                })).collect::<Vec<_>>(),
                "result": tool_to_json(tool)["result"],
                "auth": tool_to_json(tool).get("auth").cloned().unwrap_or(Value::Null),
                "httpSiblings": sibling_http_endpoints(project, tool.invokes.as_str()),
                "freshness": tool_freshness(tool, observed, root).to_json(),
            })
        })
        .collect();
    Some(json!({
        "schemaVersion": document.schema_version(),
        "identity": document.identity(),
        "tools": tools,
    }))
}

/// Build the additive MCP transport impact projection for `lekalo impact`
/// over a set of root + affected semantic symbol ids. Returns `None` when no
/// MCP tool is affected.
pub fn operation_impact(
    document: &McpTransportDocument,
    affected_symbols: &BTreeSet<String>,
    project: &CompiledProject,
    observed: Option<&ObservedIndex>,
    root: Option<&Path>,
) -> Option<Value> {
    let matched: Vec<&ToolBinding> = document
        .tools()
        .iter()
        .filter(|tool| {
            affected_symbols.contains(tool.invokes.as_str())
                || affected_symbols.contains(tool.effective_native_binding())
        })
        .collect();
    if matched.is_empty() {
        return None;
    }
    let affected_tools: Vec<Value> = matched
        .iter()
        .map(|tool| {
            json!({
                "key": tool.key(),
                "server": tool.server.as_str(),
                "name": tool.name,
                "invokes": tool.invokes.as_str(),
                "httpSiblings": sibling_http_endpoints(project, tool.invokes.as_str()),
                "freshness": tool_freshness(tool, observed, root).to_json(),
            })
        })
        .collect();
    Some(json!({
        "schemaVersion": document.schema_version(),
        "identity": document.identity(),
        "affectedTools": affected_tools,
    }))
}

/// Build a full impact report from a base vs candidate MCP transport diff,
/// joining affected tools, affected semantic operations, sibling HTTP
/// endpoints, and native-binding freshness.
pub fn diff_impact(
    base: &McpTransportDocument,
    candidate: &McpTransportDocument,
    project: &CompiledProject,
    observed: Option<&ObservedIndex>,
    root: Option<&Path>,
) -> Result<(McpDiffResult, Value), DiagnosticSet> {
    let diff = compare(base, candidate)?;
    let mut freshness_rows = Vec::new();
    let mut http_siblings = Vec::new();
    let mut seen_ops = BTreeSet::new();

    for key in &diff.affected_tools {
        if let Some((srv, name)) = key.split_once('/') {
            if let Some(tool) = candidate.tool(srv, name).or_else(|| base.tool(srv, name)) {
                freshness_rows.push(tool_freshness(tool, observed, root).to_json());
                if seen_ops.insert(tool.invokes.as_str().to_owned()) {
                    for ep in sibling_http_endpoints(project, tool.invokes.as_str()) {
                        http_siblings.push(ep);
                    }
                }
            }
        }
    }

    let report = json!({
        "schemaVersion": candidate.schema_version(),
        "identity": candidate.identity(),
        "projectId": candidate.project_id().as_str(),
        "equal": diff.equal,
        "breaking": diff.breaking(),
        "affectedTools": diff.affected_tools,
        "affectedOperations": diff.affected_operations,
        "httpSiblings": http_siblings,
        "freshness": freshness_rows,
        "paths": diff.paths.iter().map(|p| json!({
            "path": p.path,
            "class": p.class.key(),
        })).collect::<Vec<_>>(),
    });
    Ok((diff, report))
}
