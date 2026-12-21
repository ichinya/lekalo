//! Pure semantic comparison of two MCP tool transport attachments
//! (issue #187, ADR-0051).
//!
//! Classifies every change as `breaking`, `non-breaking`, or `policy-change`:
//! - Removing or renaming a tool `(server, name)` is `breaking`.
//! - Changing a tool's `invokes` target or `inputBindings` is `breaking`.
//! - Narrowing `inputSchema` (adding a required input property, removing a
//!   property, changing type, tightening bounds) is `breaking`; adding an
//!   optional property or relaxing bounds is `non-breaking`.
//! - Removing `result.structured` or removing/changing structured output
//!   fields or content kinds is `breaking`; adding optional output or content
//!   is `non-breaking`.
//! - Removing a declared tool error is `breaking`; changing code/message is
//!   `policy-change`; adding a new error entry is `non-breaking`.
//! - Changing `auth` (actor, roles, policyRef) is `policy-change` (or
//!   `breaking` when authentication requirements tighten/change).

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::diagnostics::DiagnosticSet;
use crate::transport_http::{self, DiffClass};

use super::schema::{diff_schema, SchemaDirection};
use super::types::{McpTransportDocument, ToolBinding};

/// One changed path in an MCP transport comparison.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct McpDiffPath {
    pub path: String,
    pub class: DiffClass,
}

/// Complete classified comparison between two MCP transport attachments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpDiffResult {
    pub equal: bool,
    pub paths: Vec<McpDiffPath>,
    pub affected_tools: Vec<String>,
    pub affected_operations: Vec<String>,
}

impl McpDiffResult {
    pub fn breaking(&self) -> bool {
        self.paths.iter().any(|p| p.class == DiffClass::Breaking)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "equal": self.equal,
            "breaking": self.breaking(),
            "affectedTools": self.affected_tools,
            "affectedOperations": self.affected_operations,
            "paths": self.paths.iter().map(|p| json!({
                "path": p.path,
                "class": p.class.key(),
            })).collect::<Vec<_>>(),
        })
    }
}

/// Compare two same-project MCP transport attachments. Pure and read-only.
pub fn compare(
    base: &McpTransportDocument,
    candidate: &McpTransportDocument,
) -> Result<McpDiffResult, DiagnosticSet> {
    if base.project_id().as_str() != candidate.project_id().as_str() {
        return Err(transport_http::io_failure("diff-project-mismatch"));
    }

    let mut raw_paths: Vec<(String, DiffClass)> = Vec::new();
    let mut affected_tools: BTreeSet<String> = BTreeSet::new();
    let mut affected_operations: BTreeSet<String> = BTreeSet::new();

    // Servers
    for b_srv in base.servers() {
        match candidate.server(b_srv.id.as_str()) {
            None => raw_paths.push((
                format!("servers/{}", b_srv.id.as_str()),
                DiffClass::Breaking,
            )),
            Some(c_srv) => {
                if b_srv.surface != c_srv.surface {
                    raw_paths.push((
                        format!("servers/{}/surface", b_srv.id.as_str()),
                        DiffClass::Breaking,
                    ));
                }
                if b_srv.title != c_srv.title {
                    raw_paths.push((
                        format!("servers/{}/title", b_srv.id.as_str()),
                        DiffClass::NonBreaking,
                    ));
                }
            }
        }
    }
    for c_srv in candidate.servers() {
        if base.server(c_srv.id.as_str()).is_none() {
            raw_paths.push((
                format!("servers/{}", c_srv.id.as_str()),
                DiffClass::NonBreaking,
            ));
        }
    }

    // Tools
    for b_tool in base.tools() {
        let key = b_tool.key();
        match candidate.tool(b_tool.server.as_str(), &b_tool.name) {
            None => {
                raw_paths.push((format!("tools/{key}"), DiffClass::Breaking));
                affected_tools.insert(key);
                affected_operations.insert(b_tool.invokes.as_str().to_owned());
            }
            Some(c_tool) => {
                let before_len = raw_paths.len();
                compare_tool(&key, b_tool, c_tool, &mut raw_paths);
                if raw_paths.len() > before_len {
                    affected_tools.insert(key);
                    affected_operations.insert(b_tool.invokes.as_str().to_owned());
                    affected_operations.insert(c_tool.invokes.as_str().to_owned());
                }
            }
        }
    }
    for c_tool in candidate.tools() {
        if base.tool(c_tool.server.as_str(), &c_tool.name).is_none() {
            let key = c_tool.key();
            raw_paths.push((format!("tools/{key}"), DiffClass::NonBreaking));
            affected_tools.insert(key);
            affected_operations.insert(c_tool.invokes.as_str().to_owned());
        }
    }

    // Defensive catch-all when canonical bytes differ on non-pin fields.
    if raw_paths.is_empty()
        && (base.servers() != candidate.servers() || base.tools() != candidate.tools())
    {
        return Err(transport_http::io_failure("diff-unclassified-change"));
    }

    let mut paths: Vec<McpDiffPath> = raw_paths
        .into_iter()
        .map(|(path, class)| McpDiffPath { path, class })
        .collect();
    paths.sort();
    paths.dedup();

    Ok(McpDiffResult {
        equal: paths.is_empty(),
        paths,
        affected_tools: affected_tools.into_iter().collect(),
        affected_operations: affected_operations.into_iter().collect(),
    })
}

fn compare_tool(
    key: &str,
    base: &ToolBinding,
    candidate: &ToolBinding,
    out: &mut Vec<(String, DiffClass)>,
) {
    if base.invokes != candidate.invokes {
        out.push((format!("tools/{key}/invokes"), DiffClass::Breaking));
    }
    if base.title != candidate.title {
        out.push((format!("tools/{key}/title"), DiffClass::NonBreaking));
    }
    if base.description != candidate.description {
        out.push((format!("tools/{key}/description"), DiffClass::NonBreaking));
    }

    diff_schema(
        &format!("tools/{key}/inputSchema"),
        &base.input_schema,
        &candidate.input_schema,
        SchemaDirection::Input,
        out,
    );

    if base.input_bindings != candidate.input_bindings {
        out.push((format!("tools/{key}/inputBindings"), DiffClass::Breaking));
    }

    // Result: structured
    match (&base.result.structured, &candidate.result.structured) {
        (Some(_), None) => out.push((
            format!("tools/{key}/result/structured"),
            DiffClass::Breaking,
        )),
        (None, Some(_)) => out.push((
            format!("tools/{key}/result/structured"),
            DiffClass::NonBreaking,
        )),
        (Some(b_st), Some(c_st)) => {
            diff_schema(
                &format!("tools/{key}/result/structured/schema"),
                &b_st.schema,
                &c_st.schema,
                SchemaDirection::Output,
                out,
            );
            if b_st.bindings != c_st.bindings {
                out.push((
                    format!("tools/{key}/result/structured/bindings"),
                    DiffClass::Breaking,
                ));
            }
        }
        (None, None) => {}
    }

    // Result: content
    if base.result.content != candidate.result.content {
        let removed_or_changed = base
            .result
            .content
            .iter()
            .any(|block| !candidate.result.content.contains(block));
        out.push((
            format!("tools/{key}/result/content"),
            if removed_or_changed {
                DiffClass::Breaking
            } else {
                DiffClass::NonBreaking
            },
        ));
    }

    // Result: errors
    for b_err in &base.result.errors {
        match candidate
            .result
            .errors
            .iter()
            .find(|e| e.error == b_err.error)
        {
            None => out.push((
                format!("tools/{key}/result/errors/{}", b_err.error.as_str()),
                DiffClass::Breaking,
            )),
            Some(c_err) if b_err != c_err => out.push((
                format!("tools/{key}/result/errors/{}", b_err.error.as_str()),
                DiffClass::PolicyChange,
            )),
            Some(_) => {}
        }
    }
    for c_err in &candidate.result.errors {
        if !base.result.errors.iter().any(|e| e.error == c_err.error) {
            out.push((
                format!("tools/{key}/result/errors/{}", c_err.error.as_str()),
                DiffClass::NonBreaking,
            ));
        }
    }

    if base.result.error_defaults != candidate.result.error_defaults {
        out.push((
            format!("tools/{key}/result/errorDefaults"),
            DiffClass::PolicyChange,
        ));
    }

    if base.auth != candidate.auth {
        out.push((format!("tools/{key}/auth"), DiffClass::PolicyChange));
    }

    if base.native_binding != candidate.native_binding {
        out.push((
            format!("tools/{key}/nativeBinding"),
            DiffClass::PolicyChange,
        ));
    }

    if base.scenarios != candidate.scenarios {
        out.push((format!("tools/{key}/scenarios"), DiffClass::NonBreaking));
    }
}
