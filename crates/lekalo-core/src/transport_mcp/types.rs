//! Typed declaration surface and fail-closed wire parser for the MCP tool
//! transport attachment (issue #187, ADR-0051).

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::authorization::ActorType;
use crate::diagnostics::DiagnosticSet;
use crate::loader::{ModelVersion, NormalizedModel};
use crate::lockfile::types::{SemVer, Sha256Digest};
use crate::scenario::id::SemanticId;
use crate::transport_http::{self, SafeToken};

use super::schema::BoundedSchema;
use super::version::{
    IDENTITY, MAX_CANONICAL_BYTES, MAX_CONTENT_BLOCKS, MAX_ERRORS, MAX_INPUT_BINDINGS,
    MAX_OUTPUT_BINDINGS, MAX_ROLES, MAX_SCENARIOS, MAX_SERVERS, MAX_TOOLS, SCHEMA_VERSION,
};

/// Bound Model pin carried by one MCP transport attachment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelPin {
    pub version: ModelVersion,
    pub digest: Sha256Digest,
}

/// One declared MCP server / transport surface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerDecl {
    pub id: SafeToken,
    pub surface: String,
    pub title: Option<String>,
}

/// One explicit input binding from a wire path in `inputSchema` to a semantic
/// operation input (`input.<field>` for commands or bare/input name for queries).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct InputBinding {
    pub wire: String,
    pub field: String,
    pub required: bool,
}

/// One explicit structured-output binding from a wire path in
/// `result.structured.schema` to `output` or `output.<field>`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct OutputBinding {
    pub wire: String,
    pub field: String,
}

/// Structured content projection of an MCP tool result.
#[derive(Clone, Debug, PartialEq)]
pub struct StructuredResult {
    pub schema: BoundedSchema,
    pub bindings: Vec<OutputBinding>,
}

/// Closed content-block kind vocabulary for MCP tool results.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ContentKind {
    Text,
    Image,
}

impl ContentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "text" => Some(Self::Text),
            "image" => Some(Self::Image),
            _ => None,
        }
    }
}

/// One content block (text or image) in an MCP tool result.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ContentBlock {
    pub kind: ContentKind,
    pub mime_type: String,
    pub field: Option<String>,
}

/// One declared MCP tool error projection (`isError: true`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ToolError {
    pub error: SemanticId,
    pub is_error: bool,
    pub code: Option<String>,
    pub message: Option<String>,
}

/// Category default codes for MCP tool errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ErrorDefaults {
    pub validation: String,
    pub auth: String,
    pub conflict: String,
    pub not_found: String,
    pub domain: String,
    pub infrastructure: String,
}

/// Complete result contract of one MCP tool.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResultContract {
    pub structured: Option<StructuredResult>,
    pub content: Vec<ContentBlock>,
    pub errors: Vec<ToolError>,
    pub error_defaults: Option<ErrorDefaults>,
}

/// Authorization projection of one MCP tool referencing #25 actor/roles/policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolAuth {
    pub actor: ActorType,
    pub roles: Vec<SafeToken>,
    pub policy_ref: Option<SemanticId>,
}

/// One MCP tool bound to a semantic command or query.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolBinding {
    pub server: SafeToken,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub invokes: SemanticId,
    pub input_schema: BoundedSchema,
    pub input_bindings: Vec<InputBinding>,
    pub result: ToolResultContract,
    pub auth: Option<ToolAuth>,
    pub native_binding: Option<SemanticId>,
    pub scenarios: Vec<SemanticId>,
}

impl ToolBinding {
    /// Stable tool key `(server, name)` formatted as `server/name`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.server.as_str(), self.name)
    }

    /// Semantic symbol id whose observed native binding tracks this tool's
    /// freshness (defaults to `invokes`).
    pub fn effective_native_binding(&self) -> &str {
        self.native_binding
            .as_ref()
            .unwrap_or(&self.invokes)
            .as_str()
    }
}

/// Immutable, canonically normalized MCP tool transport attachment.
#[derive(Clone, Debug, PartialEq)]
pub struct McpTransportDocument {
    attachment_revision: SemVer,
    project_id: SemanticId,
    model_ref: ModelPin,
    ir_identity: String,
    ir_digest: Sha256Digest,
    servers: Vec<ServerDecl>,
    tools: Vec<ToolBinding>,
}

impl McpTransportDocument {
    pub const fn schema_version(&self) -> &'static str {
        SCHEMA_VERSION
    }

    pub const fn identity(&self) -> &'static str {
        IDENTITY
    }

    pub fn attachment_revision(&self) -> &SemVer {
        &self.attachment_revision
    }

    pub fn project_id(&self) -> &SemanticId {
        &self.project_id
    }

    pub fn model_ref(&self) -> &ModelPin {
        &self.model_ref
    }

    pub fn ir_identity(&self) -> &str {
        &self.ir_identity
    }

    pub fn ir_digest(&self) -> &Sha256Digest {
        &self.ir_digest
    }

    pub fn servers(&self) -> &[ServerDecl] {
        &self.servers
    }

    pub fn tools(&self) -> &[ToolBinding] {
        &self.tools
    }

    pub fn server(&self, id: &str) -> Option<&ServerDecl> {
        self.servers.iter().find(|s| s.id.as_str() == id)
    }

    pub fn tool(&self, server: &str, name: &str) -> Option<&ToolBinding> {
        self.tools
            .iter()
            .find(|t| t.server.as_str() == server && t.name == name)
    }

    /// Tools invoking one semantic operation (`command` or `query`).
    pub fn tools_for_operation<'a>(&'a self, operation: &str) -> Vec<&'a ToolBinding> {
        self.tools
            .iter()
            .filter(|t| t.invokes.as_str() == operation)
            .collect()
    }

    /// Validate that the bound source Model matches `modelRef` version & digest.
    pub fn validate_model_pin(&self, model: &NormalizedModel) -> Result<(), DiagnosticSet> {
        if self.model_ref.version != model.model_version {
            return Err(transport_http::rule_set(
                "transport.contract-invalid",
                "model-version",
                Some(self.model_ref.version.as_str()),
            ));
        }
        let model_json = match crate::loader::render_load_output(model, false) {
            crate::DomainResult::Valid {
                payload: crate::result::SuccessPayload::Model { json, .. },
                ..
            } => json,
            _ => {
                return Err(transport_http::rule_set(
                    "transport.contract-invalid",
                    "model-digest",
                    None,
                ))
            }
        };
        let computed = format!(
            "sha256:{}",
            crate::digest::sha256_hex(model_json.as_bytes())
        );
        if self.model_ref.digest.as_str() != computed {
            return Err(transport_http::rule_set(
                "transport.contract-invalid",
                "model-digest",
                None,
            ));
        }
        Ok(())
    }

    /// Render deterministic compact JSON (keys sorted by `BTreeMap` / `Map` order).
    pub fn to_canonical_json(&self) -> Result<String, DiagnosticSet> {
        let mut root = Map::new();
        root.insert(
            "attachmentRevision".to_owned(),
            Value::String(self.attachment_revision.as_str().to_owned()),
        );
        root.insert("identity".to_owned(), Value::String(IDENTITY.to_owned()));
        let mut ir_ref = Map::new();
        ir_ref.insert(
            "digest".to_owned(),
            Value::String(self.ir_digest.as_str().to_owned()),
        );
        ir_ref.insert(
            "identity".to_owned(),
            Value::String(self.ir_identity.clone()),
        );
        root.insert("irRef".to_owned(), Value::Object(ir_ref));
        let mut model_ref = Map::new();
        model_ref.insert(
            "digest".to_owned(),
            Value::String(self.model_ref.digest.as_str().to_owned()),
        );
        model_ref.insert(
            "modelVersion".to_owned(),
            Value::String(self.model_ref.version.as_str().to_owned()),
        );
        root.insert("modelRef".to_owned(), Value::Object(model_ref));
        root.insert(
            "projectId".to_owned(),
            Value::String(self.project_id.as_str().to_owned()),
        );
        root.insert(
            "schemaVersion".to_owned(),
            Value::String(SCHEMA_VERSION.to_owned()),
        );
        root.insert(
            "servers".to_owned(),
            Value::Array(self.servers.iter().map(server_to_json).collect()),
        );
        root.insert(
            "tools".to_owned(),
            Value::Array(self.tools.iter().map(tool_to_json).collect()),
        );
        let bytes = serde_json::to_string(&Value::Object(root))
            .map_err(|_| transport_http::io_failure("canonical-encode"))?;
        if bytes.len() > MAX_CANONICAL_BYTES {
            return Err(transport_http::rule_set(
                "transport.export-limit",
                "canonical-bytes",
                None,
            ));
        }
        Ok(bytes)
    }

    /// SHA-256 digest of the canonical JSON bytes.
    pub fn digest(&self) -> Result<Sha256Digest, DiagnosticSet> {
        let canonical = self.to_canonical_json()?;
        let hex = crate::digest::sha256_hex(canonical.as_bytes());
        Sha256Digest::parse(&format!("sha256:{hex}"))
            .map_err(|_| transport_http::io_failure("canonical-digest"))
    }

    /// Fail-closed wire parser from a JSON value.
    pub fn from_value(value: &Value) -> Result<Self, DiagnosticSet> {
        let obj = value
            .as_object()
            .ok_or_else(|| transport_http::io_failure("root-not-object"))?;
        reject_unknown_keys(
            obj,
            &[
                "schemaVersion",
                "identity",
                "attachmentRevision",
                "projectId",
                "modelRef",
                "irRef",
                "servers",
                "tools",
            ],
            "root",
        )?;

        let schema_version = req_str(obj, "schemaVersion", "root")?;
        if schema_version != SCHEMA_VERSION {
            return Err(contract_invalid("schema-version", Some(schema_version)));
        }
        let identity = req_str(obj, "identity", "root")?;
        if identity != IDENTITY {
            return Err(contract_invalid("identity", Some(identity)));
        }
        let revision_text = req_str(obj, "attachmentRevision", "root")?;
        let attachment_revision = SemVer::parse(revision_text)
            .map_err(|_| contract_invalid("attachment-revision", Some(revision_text)))?;
        let project_text = req_str(obj, "projectId", "root")?;
        let project_id = parse_project_id(project_text)?;

        // modelRef
        let model_obj = req_obj(obj, "modelRef", "root")?;
        reject_unknown_keys(model_obj, &["modelVersion", "digest"], "modelRef")?;
        let mv_str = req_str(model_obj, "modelVersion", "modelRef")?;
        let model_version = parse_model_version(mv_str)?;
        let model_digest = Sha256Digest::parse(req_str(model_obj, "digest", "modelRef")?)
            .map_err(|_| contract_invalid("model-digest", None))?;

        // irRef
        let ir_obj = req_obj(obj, "irRef", "root")?;
        reject_unknown_keys(ir_obj, &["identity", "digest"], "irRef")?;
        let ir_identity = req_str(ir_obj, "identity", "irRef")?.to_owned();
        let expected_ir = transport_http::version::ir_identity_for(model_version);
        if ir_identity != expected_ir {
            return Err(contract_invalid("ir-identity", Some(&ir_identity)));
        }
        let ir_digest = Sha256Digest::parse(req_str(ir_obj, "digest", "irRef")?)
            .map_err(|_| contract_invalid("ir-digest", None))?;

        // servers
        let servers_arr = req_arr(obj, "servers", "root")?;
        if servers_arr.is_empty() || servers_arr.len() > MAX_SERVERS {
            return Err(contract_invalid("servers-bound", None));
        }
        let mut servers = Vec::with_capacity(servers_arr.len());
        let mut server_ids = BTreeSet::new();
        for entry in servers_arr {
            let server = parse_server(entry)?;
            if !server_ids.insert(server.id.as_str().to_owned()) {
                return Err(contract_invalid(
                    "duplicate-server",
                    Some(server.id.as_str()),
                ));
            }
            servers.push(server);
        }
        servers.sort_by(|a, b| a.id.cmp(&b.id));

        // tools
        let tools_arr = req_arr(obj, "tools", "root")?;
        if tools_arr.is_empty() || tools_arr.len() > MAX_TOOLS {
            return Err(contract_invalid("tools-bound", None));
        }
        let mut tools = Vec::with_capacity(tools_arr.len());
        let mut tool_keys = BTreeSet::new();
        for entry in tools_arr {
            let tool = parse_tool(entry, &server_ids)?;
            let key = (tool.server.as_str().to_owned(), tool.name.clone());
            if !tool_keys.insert(key) {
                return Err(contract_invalid("duplicate-tool-name", Some(&tool.key())));
            }
            tools.push(tool);
        }
        tools.sort_by(|a, b| (a.server.as_str(), &a.name).cmp(&(b.server.as_str(), &b.name)));

        let doc = Self {
            attachment_revision,
            project_id,
            model_ref: ModelPin {
                version: model_version,
                digest: model_digest,
            },
            ir_identity,
            ir_digest,
            servers,
            tools,
        };
        let _ = doc.to_canonical_json()?;
        Ok(doc)
    }
}

fn parse_project_id(text: &str) -> Result<SemanticId, DiagnosticSet> {
    SemanticId::parse_root(text).map_err(|_| contract_invalid("project-id", Some(text)))
}

fn parse_model_version(text: &str) -> Result<ModelVersion, DiagnosticSet> {
    match text {
        "0.2.16" => Ok(ModelVersion::Current),
        "0.8.0" => Ok(ModelVersion::Successor),
        "1.3.6" => Ok(ModelVersion::V1_3_6),
        _ => Err(contract_invalid("model-version", Some(text))),
    }
}

fn parse_server(value: &Value) -> Result<ServerDecl, DiagnosticSet> {
    let obj = value
        .as_object()
        .ok_or_else(|| contract_invalid("server-not-object", None))?;
    reject_unknown_keys(obj, &["id", "surface", "title"], "server")?;
    let id_text = req_str(obj, "id", "server")?;
    let id = SafeToken::parse(id_text).map_err(|_| contract_invalid("server-id", Some(id_text)))?;
    let surface = req_str(obj, "surface", "server")?;
    if surface.is_empty()
        || surface.len() > 64
        || !surface
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase())
        || !surface.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b'/')
        })
    {
        return Err(contract_invalid("server-surface", Some(id.as_str())));
    }
    let title = opt_bounded_str(obj, "title", 120, id.as_str())?;
    Ok(ServerDecl {
        id,
        surface: surface.to_owned(),
        title,
    })
}

fn parse_tool(value: &Value, server_ids: &BTreeSet<String>) -> Result<ToolBinding, DiagnosticSet> {
    let obj = value
        .as_object()
        .ok_or_else(|| contract_invalid("tool-not-object", None))?;
    reject_unknown_keys(
        obj,
        &[
            "server",
            "name",
            "title",
            "description",
            "invokes",
            "inputSchema",
            "inputBindings",
            "result",
            "auth",
            "nativeBinding",
            "scenarios",
        ],
        "tool",
    )?;
    let server_text = req_str(obj, "server", "tool")?;
    let server = SafeToken::parse(server_text)
        .map_err(|_| contract_invalid("tool-server", Some(server_text)))?;
    if !server_ids.contains(server.as_str()) {
        return Err(contract_invalid("server-unresolved", Some(server.as_str())));
    }
    let name = req_str(obj, "name", server.as_str())?;
    if !is_valid_tool_name(name) {
        return Err(contract_invalid("tool-name-invalid", Some(name)));
    }
    let subject = format!("{}/{name}", server.as_str());
    let title = opt_bounded_str(obj, "title", 120, &subject)?;
    let description = opt_bounded_str(obj, "description", 512, &subject)?;
    let invokes_text = req_str(obj, "invokes", &subject)?;
    let invokes = parse_qualified_semantic_id(invokes_text, &subject, "invokes-invalid")?;

    let input_schema_val = obj
        .get("inputSchema")
        .ok_or_else(|| contract_invalid("input-schema-missing", Some(&subject)))?;
    let input_schema = BoundedSchema::parse_root_object(input_schema_val, &subject)?;

    let input_bindings_arr = req_arr(obj, "inputBindings", &subject)?;
    if input_bindings_arr.len() > MAX_INPUT_BINDINGS {
        return Err(param_invalid("input-bindings-bound", &subject));
    }
    let mut input_bindings = Vec::with_capacity(input_bindings_arr.len());
    let mut seen_wires = BTreeSet::new();
    for entry in input_bindings_arr {
        let binding = parse_input_binding(entry, &subject)?;
        if !seen_wires.insert(binding.wire.clone()) {
            return Err(param_invalid("duplicate-wire-binding", &subject));
        }
        input_bindings.push(binding);
    }
    input_bindings.sort();

    let result_val = req_obj(obj, "result", &subject)?;
    let result = parse_result(result_val, &subject)?;

    let auth = match obj.get("auth") {
        None => None,
        Some(val) => Some(parse_auth(val, &subject)?),
    };

    let native_binding = match obj.get("nativeBinding") {
        None => None,
        Some(Value::String(text)) => Some(parse_qualified_semantic_id(
            text,
            &subject,
            "native-binding-invalid",
        )?),
        Some(_) => return Err(contract_invalid("native-binding-invalid", Some(&subject))),
    };

    let mut scenarios = Vec::new();
    if let Some(sc_val) = obj.get("scenarios") {
        let arr = sc_val
            .as_array()
            .ok_or_else(|| contract_invalid("scenarios-invalid", Some(&subject)))?;
        if arr.len() > MAX_SCENARIOS {
            return Err(contract_invalid("scenarios-bound", Some(&subject)));
        }
        let mut seen = BTreeSet::new();
        for item in arr {
            let text = item
                .as_str()
                .ok_or_else(|| contract_invalid("scenarios-invalid", Some(&subject)))?;
            let id = parse_qualified_semantic_id(text, &subject, "scenario-invalid")?;
            if !seen.insert(id.as_str().to_owned()) {
                return Err(contract_invalid("duplicate-scenario", Some(&subject)));
            }
            scenarios.push(id);
        }
        scenarios.sort();
    }

    Ok(ToolBinding {
        server,
        name: name.to_owned(),
        title,
        description,
        invokes,
        input_schema,
        input_bindings,
        result,
        auth,
        native_binding,
        scenarios,
    })
}

fn parse_input_binding(value: &Value, subject: &str) -> Result<InputBinding, DiagnosticSet> {
    let obj = value
        .as_object()
        .ok_or_else(|| param_invalid("input-binding-not-object", subject))?;
    reject_unknown_keys(obj, &["wire", "field", "required"], subject)?;
    let wire = req_str(obj, "wire", subject)?;
    if !is_valid_wire_path(wire) {
        return Err(param_invalid("wire-path-invalid", subject));
    }
    let field = req_str(obj, "field", subject)?;
    if !is_valid_input_field_ref(field) {
        return Err(param_invalid("input-field-invalid", subject));
    }
    let required = obj
        .get("required")
        .and_then(Value::as_bool)
        .ok_or_else(|| param_invalid("input-required-invalid", subject))?;
    Ok(InputBinding {
        wire: wire.to_owned(),
        field: field.to_owned(),
        required,
    })
}

fn parse_output_binding(value: &Value, subject: &str) -> Result<OutputBinding, DiagnosticSet> {
    let obj = value
        .as_object()
        .ok_or_else(|| param_invalid("output-binding-not-object", subject))?;
    reject_unknown_keys(obj, &["wire", "field"], subject)?;
    let wire = req_str(obj, "wire", subject)?;
    if !is_valid_wire_path(wire) {
        return Err(param_invalid("wire-path-invalid", subject));
    }
    let field = req_str(obj, "field", subject)?;
    if !is_valid_output_field_ref(field) {
        return Err(param_invalid("output-field-invalid", subject));
    }
    Ok(OutputBinding {
        wire: wire.to_owned(),
        field: field.to_owned(),
    })
}

fn parse_result(
    obj: &Map<String, Value>,
    subject: &str,
) -> Result<ToolResultContract, DiagnosticSet> {
    reject_unknown_keys(
        obj,
        &["structured", "content", "errors", "errorDefaults"],
        subject,
    )?;

    let structured = match obj.get("structured") {
        None => None,
        Some(val) => {
            let s_obj = val
                .as_object()
                .ok_or_else(|| contract_invalid("structured-not-object", Some(subject)))?;
            reject_unknown_keys(s_obj, &["schema", "bindings"], subject)?;
            let schema_val = s_obj
                .get("schema")
                .ok_or_else(|| contract_invalid("structured-schema-missing", Some(subject)))?;
            let schema = BoundedSchema::parse_root_object(schema_val, subject)?;
            let bindings_arr = req_arr(s_obj, "bindings", subject)?;
            if bindings_arr.len() > MAX_OUTPUT_BINDINGS {
                return Err(param_invalid("output-bindings-bound", subject));
            }
            let mut bindings = Vec::with_capacity(bindings_arr.len());
            let mut seen = BTreeSet::new();
            for entry in bindings_arr {
                let binding = parse_output_binding(entry, subject)?;
                if !seen.insert(binding.wire.clone()) {
                    return Err(param_invalid("duplicate-output-wire", subject));
                }
                bindings.push(binding);
            }
            bindings.sort();
            Some(StructuredResult { schema, bindings })
        }
    };

    let mut content = Vec::new();
    if let Some(c_val) = obj.get("content") {
        let arr = c_val
            .as_array()
            .ok_or_else(|| contract_invalid("content-not-array", Some(subject)))?;
        if arr.is_empty() || arr.len() > MAX_CONTENT_BLOCKS {
            return Err(contract_invalid("content-bound", Some(subject)));
        }
        for entry in arr {
            let c_obj = entry
                .as_object()
                .ok_or_else(|| contract_invalid("content-block-not-object", Some(subject)))?;
            reject_unknown_keys(c_obj, &["kind", "mimeType", "field"], subject)?;
            let kind_str = req_str(c_obj, "kind", subject)?;
            let kind = ContentKind::parse(kind_str)
                .ok_or_else(|| contract_invalid("content-kind-invalid", Some(subject)))?;
            let mime = req_str(c_obj, "mimeType", subject)?;
            if !is_valid_mime_for_kind(kind, mime) {
                return Err(param_invalid("content-mime-invalid", subject));
            }
            let field = match c_obj.get("field") {
                None => None,
                Some(Value::String(text)) => {
                    if !is_valid_output_field_ref(text) {
                        return Err(param_invalid("output-field-invalid", subject));
                    }
                    Some(text.clone())
                }
                Some(_) => return Err(param_invalid("output-field-invalid", subject)),
            };
            content.push(ContentBlock {
                kind,
                mime_type: mime.to_owned(),
                field,
            });
        }
    }

    if structured.is_none() && content.is_empty() {
        return Err(contract_invalid("result-projection-missing", Some(subject)));
    }

    let mut errors = Vec::new();
    if let Some(e_val) = obj.get("errors") {
        let arr = e_val
            .as_array()
            .ok_or_else(|| contract_invalid("errors-not-array", Some(subject)))?;
        if arr.len() > MAX_ERRORS {
            return Err(contract_invalid("errors-bound", Some(subject)));
        }
        let mut seen = BTreeSet::new();
        for entry in arr {
            let e_obj = entry
                .as_object()
                .ok_or_else(|| contract_invalid("error-not-object", Some(subject)))?;
            reject_unknown_keys(e_obj, &["error", "isError", "code", "message"], subject)?;
            let error_text = req_str(e_obj, "error", subject)?;
            let error_id = parse_qualified_semantic_id(error_text, subject, "error-id-invalid")?;
            if !seen.insert(error_id.as_str().to_owned()) {
                return Err(contract_invalid("duplicate-error-mapping", Some(subject)));
            }
            let is_error = e_obj
                .get("isError")
                .and_then(Value::as_bool)
                .ok_or_else(|| contract_invalid("error-flag-invalid", Some(subject)))?;
            if !is_error {
                return Err(contract_invalid("error-flag-invalid", Some(subject)));
            }
            let code = match e_obj.get("code") {
                None => None,
                Some(Value::String(text)) if is_valid_error_code(text) => Some(text.clone()),
                Some(_) => return Err(contract_invalid("error-code-invalid", Some(subject))),
            };
            let message = opt_bounded_str(e_obj, "message", 256, subject)?;
            errors.push(ToolError {
                error: error_id,
                is_error,
                code,
                message,
            });
        }
        errors.sort_by(|a, b| a.error.cmp(&b.error));
    }

    let error_defaults = match obj.get("errorDefaults") {
        None => None,
        Some(val) => {
            let d_obj = val
                .as_object()
                .ok_or_else(|| contract_invalid("error-defaults-invalid", Some(subject)))?;
            reject_unknown_keys(
                d_obj,
                &[
                    "validation",
                    "auth",
                    "conflict",
                    "not-found",
                    "domain",
                    "infrastructure",
                ],
                subject,
            )?;
            let parse_code = |key: &str| -> Result<String, DiagnosticSet> {
                let s = req_str(d_obj, key, subject)?;
                if !is_valid_error_code(s) {
                    return Err(contract_invalid("error-defaults-invalid", Some(subject)));
                }
                Ok(s.to_owned())
            };
            Some(ErrorDefaults {
                validation: parse_code("validation")?,
                auth: parse_code("auth")?,
                conflict: parse_code("conflict")?,
                not_found: parse_code("not-found")?,
                domain: parse_code("domain")?,
                infrastructure: parse_code("infrastructure")?,
            })
        }
    };

    Ok(ToolResultContract {
        structured,
        content,
        errors,
        error_defaults,
    })
}

fn parse_auth(value: &Value, subject: &str) -> Result<ToolAuth, DiagnosticSet> {
    let obj = value
        .as_object()
        .ok_or_else(|| security_invalid("auth-not-object", subject))?;
    reject_unknown_keys(obj, &["actor", "roles", "policyRef"], subject)?;
    let actor_str = req_str(obj, "actor", subject)?;
    let actor =
        ActorType::from_key(actor_str).ok_or_else(|| security_invalid("actor-invalid", subject))?;

    let mut roles = Vec::new();
    if let Some(r_val) = obj.get("roles") {
        let arr = r_val
            .as_array()
            .ok_or_else(|| security_invalid("roles-invalid", subject))?;
        if arr.len() > MAX_ROLES {
            return Err(security_invalid("roles-bound", subject));
        }
        let mut seen = BTreeSet::new();
        for item in arr {
            let text = item
                .as_str()
                .ok_or_else(|| security_invalid("roles-invalid", subject))?;
            let token =
                SafeToken::parse(text).map_err(|_| security_invalid("roles-invalid", subject))?;
            if !seen.insert(token.as_str().to_owned()) {
                return Err(security_invalid("duplicate-role", subject));
            }
            roles.push(token);
        }
        roles.sort();
    }

    if actor == ActorType::Public && !roles.is_empty() {
        return Err(security_invalid("public-with-roles", subject));
    }

    let policy_ref = match obj.get("policyRef") {
        None => None,
        Some(Value::String(text)) => Some(
            parse_qualified_semantic_id(text, subject, "policy-ref-invalid")
                .map_err(|_| security_invalid("policy-ref-invalid", subject))?,
        ),
        Some(_) => return Err(security_invalid("policy-ref-invalid", subject)),
    };

    Ok(ToolAuth {
        actor,
        roles,
        policy_ref,
    })
}

fn server_to_json(server: &ServerDecl) -> Value {
    let mut map = Map::new();
    map.insert(
        "id".to_owned(),
        Value::String(server.id.as_str().to_owned()),
    );
    map.insert("surface".to_owned(), Value::String(server.surface.clone()));
    if let Some(title) = &server.title {
        map.insert("title".to_owned(), Value::String(title.clone()));
    }
    Value::Object(map)
}

pub(crate) fn tool_to_json(tool: &ToolBinding) -> Value {
    let mut map = Map::new();
    if let Some(auth) = &tool.auth {
        let mut a = Map::new();
        a.insert(
            "actor".to_owned(),
            Value::String(auth.actor.as_str().to_owned()),
        );
        if let Some(policy) = &auth.policy_ref {
            a.insert(
                "policyRef".to_owned(),
                Value::String(policy.as_str().to_owned()),
            );
        }
        if !auth.roles.is_empty() {
            a.insert(
                "roles".to_owned(),
                Value::Array(
                    auth.roles
                        .iter()
                        .map(|r| Value::String(r.as_str().to_owned()))
                        .collect(),
                ),
            );
        }
        map.insert("auth".to_owned(), Value::Object(a));
    }
    if let Some(desc) = &tool.description {
        map.insert("description".to_owned(), Value::String(desc.clone()));
    }
    map.insert(
        "inputBindings".to_owned(),
        Value::Array(
            tool.input_bindings
                .iter()
                .map(|b| {
                    let mut m = Map::new();
                    m.insert("field".to_owned(), Value::String(b.field.clone()));
                    m.insert("required".to_owned(), Value::Bool(b.required));
                    m.insert("wire".to_owned(), Value::String(b.wire.clone()));
                    Value::Object(m)
                })
                .collect(),
        ),
    );
    map.insert("inputSchema".to_owned(), tool.input_schema.to_json());
    map.insert(
        "invokes".to_owned(),
        Value::String(tool.invokes.as_str().to_owned()),
    );
    map.insert("name".to_owned(), Value::String(tool.name.clone()));
    if let Some(native) = &tool.native_binding {
        map.insert(
            "nativeBinding".to_owned(),
            Value::String(native.as_str().to_owned()),
        );
    }

    let mut res = Map::new();
    if !tool.result.content.is_empty() {
        res.insert(
            "content".to_owned(),
            Value::Array(
                tool.result
                    .content
                    .iter()
                    .map(|c| {
                        let mut m = Map::new();
                        if let Some(field) = &c.field {
                            m.insert("field".to_owned(), Value::String(field.clone()));
                        }
                        m.insert("kind".to_owned(), Value::String(c.kind.as_str().to_owned()));
                        m.insert("mimeType".to_owned(), Value::String(c.mime_type.clone()));
                        Value::Object(m)
                    })
                    .collect(),
            ),
        );
    }
    if let Some(defs) = &tool.result.error_defaults {
        let mut d = Map::new();
        d.insert("auth".to_owned(), Value::String(defs.auth.clone()));
        d.insert("conflict".to_owned(), Value::String(defs.conflict.clone()));
        d.insert("domain".to_owned(), Value::String(defs.domain.clone()));
        d.insert(
            "infrastructure".to_owned(),
            Value::String(defs.infrastructure.clone()),
        );
        d.insert(
            "not-found".to_owned(),
            Value::String(defs.not_found.clone()),
        );
        d.insert(
            "validation".to_owned(),
            Value::String(defs.validation.clone()),
        );
        res.insert("errorDefaults".to_owned(), Value::Object(d));
    }
    if !tool.result.errors.is_empty() {
        res.insert(
            "errors".to_owned(),
            Value::Array(
                tool.result
                    .errors
                    .iter()
                    .map(|e| {
                        let mut m = Map::new();
                        if let Some(code) = &e.code {
                            m.insert("code".to_owned(), Value::String(code.clone()));
                        }
                        m.insert(
                            "error".to_owned(),
                            Value::String(e.error.as_str().to_owned()),
                        );
                        m.insert("isError".to_owned(), Value::Bool(e.is_error));
                        if let Some(msg) = &e.message {
                            m.insert("message".to_owned(), Value::String(msg.clone()));
                        }
                        Value::Object(m)
                    })
                    .collect(),
            ),
        );
    }
    if let Some(structured) = &tool.result.structured {
        let mut s = Map::new();
        s.insert(
            "bindings".to_owned(),
            Value::Array(
                structured
                    .bindings
                    .iter()
                    .map(|b| {
                        let mut m = Map::new();
                        m.insert("field".to_owned(), Value::String(b.field.clone()));
                        m.insert("wire".to_owned(), Value::String(b.wire.clone()));
                        Value::Object(m)
                    })
                    .collect(),
            ),
        );
        s.insert("schema".to_owned(), structured.schema.to_json());
        res.insert("structured".to_owned(), Value::Object(s));
    }
    map.insert("result".to_owned(), Value::Object(res));
    if !tool.scenarios.is_empty() {
        map.insert(
            "scenarios".to_owned(),
            Value::Array(
                tool.scenarios
                    .iter()
                    .map(|s| Value::String(s.as_str().to_owned()))
                    .collect(),
            ),
        );
    }
    map.insert(
        "server".to_owned(),
        Value::String(tool.server.as_str().to_owned()),
    );
    if let Some(title) = &tool.title {
        map.insert("title".to_owned(), Value::String(title.clone()));
    }
    Value::Object(map)
}

fn reject_unknown_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    subject: &str,
) -> Result<(), DiagnosticSet> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(contract_invalid("unknown-field", Some(subject)));
        }
    }
    Ok(())
}

fn req_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    subject: &str,
) -> Result<&'a str, DiagnosticSet> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| contract_invalid(&format!("missing-{key}"), Some(subject)))
}

fn req_obj<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    subject: &str,
) -> Result<&'a Map<String, Value>, DiagnosticSet> {
    obj.get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| contract_invalid(&format!("missing-{key}"), Some(subject)))
}

fn req_arr<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    subject: &str,
) -> Result<&'a Vec<Value>, DiagnosticSet> {
    obj.get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| contract_invalid(&format!("missing-{key}"), Some(subject)))
}

fn opt_bounded_str(
    obj: &Map<String, Value>,
    key: &str,
    max_len: usize,
    subject: &str,
) -> Result<Option<String>, DiagnosticSet> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::String(s)) if !s.is_empty() && s.len() <= max_len => Ok(Some(s.clone())),
        Some(_) => Err(contract_invalid(&format!("invalid-{key}"), Some(subject))),
    }
}

fn parse_qualified_semantic_id(
    text: &str,
    subject: &str,
    detail: &str,
) -> Result<SemanticId, DiagnosticSet> {
    if !text.contains('.') {
        return Err(contract_invalid(detail, Some(subject)));
    }
    SemanticId::parse(text).map_err(|_| contract_invalid(detail, Some(subject)))
}

fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_valid_wire_path(path: &str) -> bool {
    let segments: Vec<&str> = path.split('.').collect();
    !segments.is_empty()
        && segments.len() <= 8
        && segments.iter().all(|seg| {
            !seg.is_empty()
                && seg.len() <= 64
                && seg
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
}

fn is_valid_input_field_ref(field: &str) -> bool {
    let name = field.strip_prefix("input.").unwrap_or(field);
    is_lower_snake(name)
}

fn is_valid_output_field_ref(field: &str) -> bool {
    if field == "output" {
        return true;
    }
    field.strip_prefix("output.").is_some_and(is_lower_snake)
}

fn is_lower_snake(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_valid_error_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn is_valid_mime_for_kind(kind: ContentKind, mime: &str) -> bool {
    let Some((major, minor)) = mime.split_once('/') else {
        return false;
    };
    let valid_token = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-')
            })
    };
    if !valid_token(major) || !valid_token(minor) {
        return false;
    }
    match kind {
        ContentKind::Image => major == "image",
        ContentKind::Text => major == "text" || mime == "application/json",
    }
}

pub(crate) fn contract_invalid(detail: &str, subject: Option<&str>) -> DiagnosticSet {
    transport_http::rule_set("transport.contract-invalid", detail, subject)
}

pub(crate) fn param_invalid(detail: &str, subject: &str) -> DiagnosticSet {
    transport_http::rule_set("transport.param-invalid", detail, Some(subject))
}

pub(crate) fn security_invalid(detail: &str, subject: &str) -> DiagnosticSet {
    transport_http::rule_set("transport.security-invalid", detail, Some(subject))
}
