//! CLI surface and project-home integration for MCP tool transport
//! attachments (issue #187, ADR-0051).

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use clap::Subcommand;
use lekalo_core::authorization;
use lekalo_core::context::CapsuleScope;
use lekalo_core::error_contract::ErrorRegistry;
use lekalo_core::impact::ImpactResult;
use lekalo_core::ir::Compilation;
use lekalo_core::loader::{LoadSelection, NormalizedModel};
use lekalo_core::observed::{self, types::ObservedIndex, ObservedContext};
use lekalo_core::query_model::QueryModelAttachment;
use lekalo_core::transport_http::{self, DiffClass};
use lekalo_core::transport_mcp::{self, McpTransportDocument, ValidationContext};
use lekalo_core::DomainResult;
use serde_json::{json, Value};

/// The `transport mcp` subcommands (issue #187): validate, inspect, diff, and
/// impact over closed, versioned MCP tool transport attachments without
/// colliding with Lekalo's own MCP server (`lekalo mcp`, issue #33).
#[derive(Debug, Subcommand)]
pub(crate) enum ToolTransportCommands {
    /// Validate an MCP transport attachment against the selected project:
    /// bounded JSON Schema subset, tool identity uniqueness, semantic
    /// operation references, input/result/error bindings, and authorization.
    Validate {
        /// Path to the MCP transport attachment (YAML or JSON).
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Optional path to the bound #62 error registry.
        #[arg(long, value_name = "FILE")]
        errors: Option<String>,
        /// Optional path to the bound #64 query-model attachment.
        #[arg(long, value_name = "FILE")]
        query_model: Option<String>,
        /// Optional path to the bound #25 authorization document.
        #[arg(long, value_name = "FILE")]
        authorization: Option<String>,
        /// Enforce strict error-union mapping gates.
        #[arg(long)]
        strict: bool,
    },
    /// Inspect one MCP tool binding joined with its semantic operation,
    /// sibling HTTP endpoints, and observed native-binding freshness.
    Inspect {
        /// Path to the MCP transport attachment (YAML or JSON).
        path: String,
        /// Declared MCP server id.
        #[arg(long, value_name = "SERVER")]
        server: String,
        /// Declared MCP tool name on that server.
        #[arg(long, value_name = "TOOL")]
        tool: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Compare two MCP transport attachments and classify every tool rename,
    /// schema, binding, result, and authorization change.
    Diff {
        /// Path to the base MCP transport attachment.
        base: String,
        /// Path to the candidate MCP transport attachment.
        candidate: String,
    },
    /// Compute affected tools, affected semantic operations, sibling HTTP
    /// endpoints, and native-binding freshness for an MCP transport change.
    Impact {
        /// Path to the base MCP transport attachment.
        base: String,
        /// Path to the candidate MCP transport attachment.
        candidate: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

pub(crate) fn run(command: ToolTransportCommands) -> DomainResult {
    match command {
        ToolTransportCommands::Validate {
            path,
            project,
            errors,
            query_model,
            authorization,
            strict,
        } => cmd_validate(
            &path,
            &project,
            errors.as_deref(),
            query_model.as_deref(),
            authorization.as_deref(),
            strict,
        ),
        ToolTransportCommands::Inspect {
            path,
            server,
            tool,
            project,
        } => cmd_inspect(&path, &server, &tool, &project),
        ToolTransportCommands::Diff { base, candidate } => cmd_diff(&base, &candidate),
        ToolTransportCommands::Impact {
            base,
            candidate,
            project,
        } => cmd_impact(&base, &candidate, &project),
    }
}

fn read_attachment_file(path: &str) -> Result<McpTransportDocument, DomainResult> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return Err(DomainResult::invalid(transport_http::io_failure(detail)));
        }
    };
    transport_mcp::parse_text(&text).map_err(DomainResult::invalid)
}

fn read_opt_json(path: Option<&str>) -> Result<Option<Value>, DomainResult> {
    match path {
        None => Ok(None),
        Some(path) => {
            let bytes = match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    let detail = match error.kind() {
                        io::ErrorKind::NotFound => "file-missing",
                        _ => "file-unreadable",
                    };
                    return Err(DomainResult::invalid(transport_http::io_failure(detail)));
                }
            };
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| DomainResult::invalid(transport_http::io_failure("invalid-json")))
        }
    }
}

fn read_opt_auth(
    path: Option<&str>,
    root: &Path,
) -> Result<Option<authorization::Document>, DomainResult> {
    match path {
        Some(file) => {
            let text = std::fs::read_to_string(file).map_err(|_| {
                DomainResult::invalid(transport_http::io_failure("file-unreadable"))
            })?;
            authorization::parse::parse_text(&text)
                .map(Some)
                .map_err(DomainResult::invalid)
        }
        None => authorization::parse::read_document(root).map_err(DomainResult::invalid),
    }
}

fn selection_for(project: &Option<String>) -> LoadSelection {
    LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    }
}

fn load_observed_index(
    root: &Path,
    model: &NormalizedModel,
) -> Result<Option<ObservedIndex>, DomainResult> {
    let ctx = ObservedContext {
        model: model.clone(),
        root: root.to_path_buf(),
    };
    observed::load_index(&ctx).map_err(DomainResult::invalid)
}

fn cmd_validate(
    path: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
    authorization_path: Option<&str>,
    strict: bool,
) -> DomainResult {
    let attachment = match read_attachment_file(path) {
        Ok(doc) => doc,
        Err(result) => return result,
    };
    let selection = selection_for(project);
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Ok(model) => model,
        Err(result) => return result,
    };
    if let Err(set) = attachment.validate_model_pin(&model) {
        return DomainResult::invalid(set);
    }
    let compilation = match lekalo_core::ir::compile(&model) {
        Ok(compilation) => compilation,
        Err(failure) => return failure.into_result(),
    };
    let root = match lekalo_core::loader::project_root(&selection) {
        Ok(root) => root,
        Err(result) => return result,
    };

    let errors = match read_opt_json(errors_path) {
        Ok(Some(json)) => match serde_json::to_string(&json)
            .map_err(|_| transport_http::io_failure("errors-registry-invalid"))
            .and_then(|s| ErrorRegistry::from_bytes(s.as_bytes()))
        {
            Ok(reg) => Some(reg),
            Err(set) => return DomainResult::invalid(set),
        },
        Ok(None) => match lekalo_core::error_contract::source::read(&root) {
            Ok(reg) => reg,
            Err(set) => return DomainResult::invalid(set),
        },
        Err(result) => return result,
    };

    let query_model = match read_opt_json(query_model_path) {
        Ok(Some(json)) => match QueryModelAttachment::from_value(&json) {
            Ok(qm) => Some(qm),
            Err(set) => return DomainResult::invalid(set),
        },
        Ok(None) => match lekalo_core::client_sdk::source::read_query_model(&root) {
            Ok(qm) => qm,
            Err(set) => return DomainResult::invalid(set),
        },
        Err(result) => return result,
    };

    let auth_doc = match read_opt_auth(authorization_path, &root) {
        Ok(doc) => doc,
        Err(result) => return result,
    };

    let mut ctx = ValidationContext::new(&compilation.project);
    if let Some(reg) = &errors {
        ctx = ctx.with_errors(reg);
    }
    if let Some(qm) = &query_model {
        ctx = ctx.with_query_model(qm);
    }
    if let Some(auth) = &auth_doc {
        ctx = ctx.with_authorization(auth);
    }
    if strict {
        ctx = ctx.strict();
    }
    if let Err(set) = transport_mcp::validate(&attachment, &ctx) {
        return DomainResult::invalid(set);
    }

    let digest = attachment
        .digest()
        .map(|d| d.as_str().to_owned())
        .unwrap_or_default();
    let payload = json!({
        "status": "valid",
        "transportMcp": {
            "schemaVersion": attachment.schema_version(),
            "identity": attachment.identity(),
            "projectId": attachment.project_id().as_str(),
            "servers": attachment.servers().len(),
            "tools": attachment.tools().len(),
            "canonicalDigest": digest,
        }
    });
    let human = format!(
        "transport-mcp {}: {} servers, {} tools",
        attachment.project_id().as_str(),
        attachment.servers().len(),
        attachment.tools().len(),
    );
    DomainResult::receipt(serde_json::to_string(&payload).unwrap(), human)
}

fn cmd_inspect(path: &str, server: &str, tool: &str, project: &Option<String>) -> DomainResult {
    let attachment = match read_attachment_file(path) {
        Ok(doc) => doc,
        Err(result) => return result,
    };
    let selection = selection_for(project);
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Ok(model) => model,
        Err(result) => return result,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Ok(compilation) => compilation,
        Err(failure) => return failure.into_result(),
    };
    let root = match lekalo_core::loader::project_root(&selection) {
        Ok(root) => root,
        Err(result) => return result,
    };
    let observed = match load_observed_index(&root, &model) {
        Ok(obs) => obs,
        Err(result) => return result,
    };
    let inspection = match transport_mcp::inspect_tool(
        &attachment,
        server,
        tool,
        &compilation.project,
        observed.as_ref(),
        Some(&root),
    ) {
        Ok(value) => value,
        Err(set) => return DomainResult::invalid(set),
    };
    let payload = json!({
        "status": "valid",
        "transportMcpTool": inspection,
    });
    let human = format!(
        "transport-mcp {server}/{tool}: invokes {} (freshness: {})",
        inspection["operation"]["id"].as_str().unwrap_or("unknown"),
        inspection["freshness"]["freshness"]
            .as_str()
            .unwrap_or("unknown"),
    );
    DomainResult::receipt(serde_json::to_string(&payload).unwrap(), human)
}

fn cmd_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let base = match read_attachment_file(base_path) {
        Ok(doc) => doc,
        Err(result) => return result,
    };
    let candidate = match read_attachment_file(candidate_path) {
        Ok(doc) => doc,
        Err(result) => return result,
    };
    let diff = match transport_mcp::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(set) => return DomainResult::invalid(set),
    };
    let count = |class| diff.paths.iter().filter(|p| p.class == class).count();
    let breaking = count(DiffClass::Breaking);
    let non_breaking = count(DiffClass::NonBreaking);
    let policy_change = count(DiffClass::PolicyChange);
    let payload = json!({
        "status": "valid",
        "transportMcpDiff": {
            "equal": diff.equal,
            "breaking": breaking,
            "nonBreaking": non_breaking,
            "policyChange": policy_change,
            "wireConsumerBlocked": diff.breaking(),
            "affectedTools": diff.affected_tools,
            "affectedOperations": diff.affected_operations,
            "paths": diff.paths.iter().map(|p| json!({
                "path": p.path,
                "class": p.class.key(),
            })).collect::<Vec<_>>(),
        }
    });
    let human = format!(
        "transport-mcp diff: {breaking} breaking, {non_breaking} non-breaking, {policy_change} policy-change (affected tools: {})",
        diff.affected_tools.len()
    );
    DomainResult::diff(serde_json::to_string(&payload).unwrap(), human, Vec::new())
}

fn cmd_impact(base_path: &str, candidate_path: &str, project: &Option<String>) -> DomainResult {
    let base = match read_attachment_file(base_path) {
        Ok(doc) => doc,
        Err(result) => return result,
    };
    let candidate = match read_attachment_file(candidate_path) {
        Ok(doc) => doc,
        Err(result) => return result,
    };
    let selection = selection_for(project);
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Ok(model) => model,
        Err(result) => return result,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Ok(compilation) => compilation,
        Err(failure) => return failure.into_result(),
    };
    let root = match lekalo_core::loader::project_root(&selection) {
        Ok(root) => root,
        Err(result) => return result,
    };
    let observed = match load_observed_index(&root, &model) {
        Ok(obs) => obs,
        Err(result) => return result,
    };
    let (diff, report) = match transport_mcp::diff_impact(
        &base,
        &candidate,
        &compilation.project,
        observed.as_ref(),
        Some(&root),
    ) {
        Ok(out) => out,
        Err(set) => return DomainResult::invalid(set),
    };
    let payload = json!({
        "status": "valid",
        "transportMcpImpact": report,
    });
    let human = format!(
        "transport-mcp impact: {} affected tools, {} affected operations (breaking: {})",
        diff.affected_tools.len(),
        diff.affected_operations.len(),
        diff.breaking(),
    );
    DomainResult::impact(serde_json::to_string(&payload).unwrap(), human, Vec::new())
}

/// Project-home validation hook called by `lekalo validate` when
/// `lekalo/transport-mcp.yaml` is present.
pub(crate) fn validate_home(
    root: &Path,
    model: &NormalizedModel,
    compilation: &Compilation,
    error_registry: Option<&ErrorRegistry>,
    strict: bool,
) -> Result<(), DomainResult> {
    let Some(attachment) = transport_mcp::read_document(root).map_err(DomainResult::invalid)?
    else {
        return Ok(());
    };
    attachment
        .validate_model_pin(model)
        .map_err(DomainResult::invalid)?;
    let query_model =
        lekalo_core::client_sdk::source::read_query_model(root).map_err(DomainResult::invalid)?;
    let auth_doc = authorization::parse::read_document(root).map_err(DomainResult::invalid)?;
    let mut ctx = ValidationContext::new(&compilation.project);
    if let Some(reg) = error_registry {
        ctx = ctx.with_errors(reg);
    }
    if let Some(qm) = &query_model {
        ctx = ctx.with_query_model(qm);
    }
    if let Some(auth) = &auth_doc {
        ctx = ctx.with_authorization(auth);
    }
    if strict {
        ctx = ctx.strict();
    }
    transport_mcp::validate(&attachment, &ctx).map_err(DomainResult::invalid)
}

/// Project-home diff hook called by `lekalo diff` when either revision has
/// `lekalo/transport-mcp.yaml`. Returns `Ok(None)` when neither revision has it.
pub(crate) fn diff_homes(
    base_root: &Path,
    candidate_root: &Path,
) -> Result<Option<Value>, DomainResult> {
    let base = transport_mcp::read_document(base_root).map_err(DomainResult::invalid)?;
    let cand = transport_mcp::read_document(candidate_root).map_err(DomainResult::invalid)?;
    match (base, cand) {
        (None, None) => Ok(None),
        (Some(b), Some(c)) => {
            let diff = transport_mcp::compare(&b, &c).map_err(DomainResult::invalid)?;
            Ok(Some(diff.to_json()))
        }
        (None, Some(c)) => {
            let affected_tools: Vec<String> = c.tools().iter().map(|t| t.key()).collect();
            let affected_ops: BTreeSet<String> = c
                .tools()
                .iter()
                .map(|t| t.invokes.as_str().to_owned())
                .collect();
            Ok(Some(json!({
                "equal": false,
                "breaking": false,
                "status": "added",
                "affectedTools": affected_tools,
                "affectedOperations": affected_ops.into_iter().collect::<Vec<_>>(),
                "paths": [{"path": "transport-mcp", "class": "non-breaking"}],
            })))
        }
        (Some(b), None) => {
            let affected_tools: Vec<String> = b.tools().iter().map(|t| t.key()).collect();
            let affected_ops: BTreeSet<String> = b
                .tools()
                .iter()
                .map(|t| t.invokes.as_str().to_owned())
                .collect();
            Ok(Some(json!({
                "equal": false,
                "breaking": true,
                "status": "removed",
                "affectedTools": affected_tools,
                "affectedOperations": affected_ops.into_iter().collect::<Vec<_>>(),
                "paths": [{"path": "transport-mcp", "class": "breaking"}],
            })))
        }
    }
}

/// Project-home context hook called by `lekalo context` when
/// `lekalo/transport-mcp.yaml` is present and covers any root symbol.
pub(crate) fn context_home(
    root: &Path,
    model: &NormalizedModel,
    compilation: &Compilation,
    scope: &CapsuleScope,
) -> Result<Option<Value>, DomainResult> {
    let Some(attachment) = transport_mcp::read_document(root).map_err(DomainResult::invalid)?
    else {
        return Ok(None);
    };
    let observed = load_observed_index(root, model)?;
    let roots: Vec<String> = match scope {
        CapsuleScope::Symbol(sym) => vec![sym.clone()],
        CapsuleScope::Changed(syms) => syms.clone(),
    };
    let normalized_roots: Vec<String> = roots
        .into_iter()
        .map(|s| {
            s.split_once(':')
                .map(|(_, bare)| bare.to_owned())
                .unwrap_or(s)
        })
        .collect();
    Ok(transport_mcp::operation_context(
        &attachment,
        &normalized_roots,
        &compilation.project,
        observed.as_ref(),
        Some(root),
    ))
}

/// Project-home impact hook called by `lekalo impact` when
/// `lekalo/transport-mcp.yaml` is present and covers any root or affected
/// semantic symbol.
pub(crate) fn impact_home(
    root: &Path,
    model: &NormalizedModel,
    compilation: &Compilation,
    result: &ImpactResult,
) -> Result<Option<Value>, DomainResult> {
    let Some(attachment) = transport_mcp::read_document(root).map_err(DomainResult::invalid)?
    else {
        return Ok(None);
    };
    let observed = load_observed_index(root, model)?;
    let mut symbols = BTreeSet::new();
    for root_id in result.roots() {
        symbols.insert(root_id.semantic_id().to_owned());
    }
    for item in result
        .direct()
        .items
        .iter()
        .chain(result.transitive().items.iter())
        .chain(result.mandatory_public().items.iter())
    {
        symbols.insert(item.subject.semantic_id().to_owned());
    }
    Ok(transport_mcp::operation_impact(
        &attachment,
        &symbols,
        &compilation.project,
        observed.as_ref(),
        Some(root),
    ))
}

/// Attach optional `mcpTransport` projection to `lekalo diff` JSON & human lines.
pub(crate) fn format_diff_envelope(
    payload: &str,
    human: &mut Vec<String>,
    attachment: Option<&Value>,
) -> String {
    match attachment {
        Some(val) => {
            human.push(format!(
                "  mcp-transport equal={} breaking={} affected-tools={}",
                val["equal"].as_bool().unwrap_or(true),
                val["breaking"].as_bool().unwrap_or(false),
                val["affectedTools"].as_array().map_or(0, Vec::len),
            ));
            format!(
                "{{\"status\":\"valid\",\"diff\":{payload},\"mcpTransport\":{}}}",
                serde_json::to_string(val).unwrap()
            )
        }
        None => format!("{{\"status\":\"valid\",\"diff\":{payload}}}"),
    }
}

/// Attach optional `mcpTransport` projection to `lekalo context` JSON & Markdown.
pub(crate) fn format_context_envelope(
    capsule_json: &str,
    markdown: &mut String,
    attachment: Option<&Value>,
) -> String {
    match attachment {
        Some(val) => {
            if let Some(tools) = val["tools"].as_array() {
                markdown.push_str("\n## MCP Transport\n");
                for tool in tools {
                    markdown.push_str(&format!(
                        "- `{}` -> `{}` (freshness: {})\n",
                        tool["key"].as_str().unwrap_or(""),
                        tool["invokes"].as_str().unwrap_or(""),
                        tool["freshness"]["freshness"].as_str().unwrap_or("unknown"),
                    ));
                }
            }
            format!(
                "{{\"status\":\"valid\",\"context\":{capsule_json},\"mcpTransport\":{}}}",
                serde_json::to_string(val).unwrap()
            )
        }
        None => format!("{{\"status\":\"valid\",\"context\":{capsule_json}}}"),
    }
}

/// Attach optional `mcpTransport` projection to `lekalo impact` JSON & human lines.
pub(crate) fn format_impact_envelope(
    bytes: &str,
    human: &mut Vec<String>,
    attachment: Option<&Value>,
) -> String {
    match attachment {
        Some(val) => {
            human.push(format!(
                "  mcp-transport affected-tools {}",
                val["affectedTools"].as_array().map_or(0, Vec::len)
            ));
            format!(
                "{{\"status\":\"valid\",\"impact\":{bytes},\"mcpTransport\":{}}}",
                serde_json::to_string(val).unwrap()
            )
        }
        None => format!("{{\"status\":\"valid\",\"impact\":{bytes}}}"),
    }
}
