//! Model-bound semantic validation of `lekalo/transport-mcp.yaml`
//! (issue #187, ADR-0051).

use std::collections::{BTreeMap, BTreeSet};

use crate::authorization::Document as AuthorizationDocument;
use crate::diagnostics::DiagnosticSet;
use crate::error_contract::ErrorRegistry;
use crate::ir::{CompiledProject, Definition, Field, TypeRef};
use crate::query_model::QueryModelAttachment;
use crate::transport_http;

use super::types::{
    contract_invalid, param_invalid, security_invalid, McpTransportDocument, ToolBinding,
};

/// Validation context binding the compiled project and optional sibling
/// contracts (`#62` error registry, `#64` query model, `#25` authorization).
pub struct ValidationContext<'a> {
    pub project: &'a CompiledProject,
    pub errors: Option<&'a ErrorRegistry>,
    pub query_model: Option<&'a QueryModelAttachment>,
    pub authorization: Option<&'a AuthorizationDocument>,
    pub strict: bool,
}

impl<'a> ValidationContext<'a> {
    pub fn new(project: &'a CompiledProject) -> Self {
        Self {
            project,
            errors: None,
            query_model: None,
            authorization: None,
            strict: false,
        }
    }

    pub fn with_errors(mut self, errors: &'a ErrorRegistry) -> Self {
        self.errors = Some(errors);
        self
    }

    pub fn with_query_model(mut self, query_model: &'a QueryModelAttachment) -> Self {
        self.query_model = Some(query_model);
        self
    }

    pub fn with_authorization(mut self, authorization: &'a AuthorizationDocument) -> Self {
        self.authorization = Some(authorization);
        self
    }

    pub fn strict(mut self) -> Self {
        self.strict = true;
        self
    }
}

/// Validate an MCP transport document against the compiled project and bound
/// cross-family contexts. Pure and read-only.
pub fn validate(
    document: &McpTransportDocument,
    context: &ValidationContext,
) -> Result<(), DiagnosticSet> {
    let project_id = context
        .project
        .project
        .as_ref()
        .map(|p| p.id.as_str())
        .unwrap_or_default();
    if document.project_id().as_str() != project_id {
        return Err(contract_invalid(
            "project-id",
            Some(document.project_id().as_str()),
        ));
    }
    if document.model_ref().version.as_str() != context.project.model_version.as_str() {
        return Err(contract_invalid(
            "model-version",
            Some(document.model_ref().version.as_str()),
        ));
    }
    let ir_digest = format!(
        "sha256:{}",
        crate::digest::sha256_hex(context.project.to_canonical_json().as_bytes())
    );
    if document.ir_digest().as_str() != ir_digest {
        return Err(contract_invalid("ir-digest", None));
    }
    if let Some(query_model) = context.query_model {
        if context.project.model_version.relations_supported() {
            query_model.validate_input_bindings(context.project)?;
        }
        if query_model.model_ref().digest().as_str() != document.model_ref().digest.as_str() {
            return Err(contract_invalid("query-model-pin", None));
        }
    }

    let symbols = symbol_table(context.project);
    for tool in document.tools() {
        validate_tool(tool, &symbols, context)?;
    }
    Ok(())
}

fn symbol_table(project: &CompiledProject) -> BTreeMap<&str, &Definition> {
    let mut map = BTreeMap::new();
    for def in &project.definitions {
        map.insert(def.id().as_str(), def);
    }
    map
}

fn validate_tool(
    tool: &ToolBinding,
    symbols: &BTreeMap<&str, &Definition>,
    context: &ValidationContext,
) -> Result<(), DiagnosticSet> {
    let subject = tool.key();

    // 1. Invoked operation must resolve to a Model `command` or `query`.
    let operation = symbols.get(tool.invokes.as_str()).ok_or_else(|| {
        transport_http::rule_set(
            "transport.endpoint-unresolved",
            "operation-missing",
            Some(&subject),
        )
    })?;
    let (is_query, op_inputs, op_returns): (bool, &[Field], Option<&TypeRef>) = match operation {
        Definition::Command(cmd) => (false, &cmd.input, cmd.returns.as_ref()),
        Definition::Query(query) => (true, &query.input, query.returns.as_ref()),
        _ => {
            return Err(transport_http::rule_set(
                "transport.endpoint-unresolved",
                "operation-wrong-kind",
                Some(&subject),
            ));
        }
    };

    // 2. Validate inputBindings against inputSchema and semantic operation inputs.
    let query_decl = if is_query {
        context
            .query_model
            .and_then(|qm| qm.query(tool.invokes.as_str()))
    } else {
        None
    };

    let mut bound_top_level_wires = BTreeSet::new();
    let mut bound_required_inputs = BTreeSet::new();
    for binding in &tool.input_bindings {
        let Some((wire_schema, wire_required)) = tool.input_schema.resolve_wire_path(&binding.wire)
        else {
            return Err(param_invalid("wire-property-unresolved", &subject));
        };
        if binding.required != wire_required {
            return Err(param_invalid("input-required-mismatch", &subject));
        }
        if let Some(top) = binding.wire.split('.').next() {
            bound_top_level_wires.insert(top.to_owned());
        }

        if is_query {
            if let Some(bare) = binding.field.strip_prefix("input.") {
                let model_field = op_inputs
                    .iter()
                    .find(|f| f.name.as_str() == bare)
                    .ok_or_else(|| param_invalid("input-field-unresolved", &subject))?;
                if !wire_schema.is_compatible_with_model_type(&model_field.r#type, symbols) {
                    return Err(param_invalid("input-type-mismatch", &subject));
                }
                if binding.required {
                    bound_required_inputs.insert(bare.to_owned());
                }
            } else {
                // Bare query parameter name: check against query.input or bound query_model.
                if let Some(model_field) =
                    op_inputs.iter().find(|f| f.name.as_str() == binding.field)
                {
                    if !wire_schema.is_compatible_with_model_type(&model_field.r#type, symbols) {
                        return Err(param_invalid("input-type-mismatch", &subject));
                    }
                    if binding.required {
                        bound_required_inputs.insert(binding.field.clone());
                    }
                } else if let Some(decl) = query_decl {
                    if !decl
                        .parameters
                        .iter()
                        .any(|p| p.name.as_str() == binding.field)
                    {
                        return Err(param_invalid("input-field-unresolved", &subject));
                    }
                    if binding.required {
                        bound_required_inputs.insert(binding.field.clone());
                    }
                } else if context.query_model.is_some() || !op_inputs.is_empty() {
                    return Err(param_invalid("input-field-unresolved", &subject));
                }
            }
        } else {
            let bare = binding
                .field
                .strip_prefix("input.")
                .ok_or_else(|| param_invalid("input-field-unresolved", &subject))?;
            let model_field = op_inputs
                .iter()
                .find(|f| f.name.as_str() == bare)
                .ok_or_else(|| param_invalid("input-field-unresolved", &subject))?;
            if !wire_schema.is_compatible_with_model_type(&model_field.r#type, symbols) {
                return Err(param_invalid("input-type-mismatch", &subject));
            }
            if binding.required {
                bound_required_inputs.insert(bare.to_owned());
            }
        }
    }

    // Every top-level wire property in inputSchema must be bound.
    for prop in tool.input_schema.properties.keys() {
        if !bound_top_level_wires.contains(prop) {
            return Err(param_invalid("unbound-wire-input", &subject));
        }
    }

    // Every required semantic input on the command/query must be bound by a required binding.
    for field in op_inputs.iter().filter(|f| f.required) {
        if !bound_required_inputs.contains(field.name.as_str()) {
            return Err(transport_http::rule_set(
                "transport.mapping-missing",
                "required-input-unmapped",
                Some(&subject),
            ));
        }
    }

    // 3. Validate result.structured bindings & types against operation.returns.
    if let Some(structured) = &tool.result.structured {
        let mut bound_top_outputs = BTreeSet::new();
        for binding in &structured.bindings {
            let Some((wire_schema, _)) = structured.schema.resolve_wire_path(&binding.wire) else {
                return Err(param_invalid("output-wire-unresolved", &subject));
            };
            if let Some(top) = binding.wire.split('.').next() {
                bound_top_outputs.insert(top.to_owned());
            }
            let target_type = resolve_output_type(&binding.field, op_returns, symbols)
                .ok_or_else(|| param_invalid("output-field-unresolved", &subject))?;
            if !wire_schema.is_compatible_with_model_type(target_type, symbols) {
                return Err(param_invalid("output-type-mismatch", &subject));
            }
        }
        for prop in structured.schema.properties.keys() {
            if !bound_top_outputs.contains(prop) {
                return Err(param_invalid("unbound-wire-output", &subject));
            }
        }
    }

    // 4. Validate result.content field references against operation.returns.
    for block in &tool.result.content {
        if let Some(field) = &block.field {
            if resolve_output_type(field, op_returns, symbols).is_none() {
                return Err(param_invalid("output-field-unresolved", &subject));
            }
        }
    }

    // 5. Validate result.errors against bound #62 error registry.
    let operation_errors = context.errors.and_then(|registry| {
        let id = crate::error_contract::id::ErrorId::new(tool.invokes.as_str())?;
        registry.binding(&id)
    });
    if !tool.result.errors.is_empty() {
        if let Some(registry) = context.errors {
            let binding = operation_errors
                .ok_or_else(|| contract_invalid("operation-unbound", Some(&subject)))?;
            for entry in &tool.result.errors {
                let err_id = crate::error_contract::id::ErrorId::new(entry.error.as_str())
                    .ok_or_else(|| contract_invalid("entry-unresolved", Some(&subject)))?;
                let err = registry
                    .error(&err_id)
                    .ok_or_else(|| contract_invalid("entry-unresolved", Some(&subject)))?;
                if !binding.errors().contains(err.id()) {
                    return Err(contract_invalid("entry-outside-union", Some(&subject)));
                }
            }
        } else if context.strict {
            return Err(contract_invalid("errors-registry-absent", Some(&subject)));
        }
    }
    if context.strict {
        if let Some(binding) = operation_errors {
            for member in binding.errors().members() {
                let mapped = tool
                    .result
                    .errors
                    .iter()
                    .any(|entry| entry.error.as_str() == member.id().as_str());
                if !mapped {
                    return Err(transport_http::rule_set(
                        "transport.mapping-missing",
                        "union-member-unmapped",
                        Some(&subject),
                    ));
                }
            }
        }
    }

    // 6. Validate auth against Model `policy` and optional #25 authorization document.
    if let Some(auth) = &tool.auth {
        if let Some(policy_ref) = &auth.policy_ref {
            let policy_def = symbols
                .get(policy_ref.as_str())
                .ok_or_else(|| security_invalid("policy-unresolved", &subject))?;
            let Definition::Policy(policy) = policy_def else {
                return Err(security_invalid("policy-wrong-kind", &subject));
            };
            if !policy
                .applies_to
                .iter()
                .any(|target| target.as_str() == tool.invokes.as_str())
            {
                return Err(security_invalid("policy-not-covering-operation", &subject));
            }
            if let Some(auth_doc) = context.authorization {
                if let Some(auth_policy) = auth_doc
                    .policies
                    .iter()
                    .find(|p| p.id == policy_ref.as_str())
                {
                    if auth_policy.actor != auth.actor {
                        return Err(security_invalid("auth-actor-mismatch", &subject));
                    }
                    if !auth_policy
                        .applies_to
                        .iter()
                        .any(|op| op == tool.invokes.as_str())
                    {
                        return Err(security_invalid("policy-not-covering-operation", &subject));
                    }
                    for role in &auth.roles {
                        if !auth_doc.roles.iter().any(|r| r.id == role.as_str()) {
                            return Err(security_invalid("role-unresolved", &subject));
                        }
                    }
                }
            }
        } else if let Some(auth_doc) = context.authorization {
            for role in &auth.roles {
                if !auth_doc.roles.iter().any(|r| r.id == role.as_str()) {
                    return Err(security_invalid("role-unresolved", &subject));
                }
            }
        }
    }

    // 7. Validate optional nativeBinding and scenarios against Model symbols.
    if let Some(native_binding) = &tool.native_binding {
        if !symbols.contains_key(native_binding.as_str()) {
            return Err(contract_invalid(
                "native-binding-unresolved",
                Some(&subject),
            ));
        }
    }
    for scenario in &tool.scenarios {
        match symbols.get(scenario.as_str()) {
            Some(Definition::Scenario(_)) => {}
            _ => return Err(contract_invalid("scenario-unresolved", Some(&subject))),
        }
    }

    Ok(())
}

fn resolve_output_type<'a>(
    field_ref: &str,
    returns: Option<&'a TypeRef>,
    symbols: &'a BTreeMap<&str, &Definition>,
) -> Option<&'a TypeRef> {
    let returns = returns?;
    if field_ref == "output" {
        return Some(returns);
    }
    let member = field_ref.strip_prefix("output.")?;
    let unwrapped = match returns {
        TypeRef::Optional(inner) => inner.as_ref(),
        other => other,
    };
    let TypeRef::Ref(sym) = unwrapped else {
        return None;
    };
    let fields: &[Field] = match symbols.get(sym.as_str())? {
        Definition::ValueObject(vo) => &vo.fields,
        Definition::Entity(ent) => &ent.fields,
        _ => return None,
    };
    fields
        .iter()
        .find(|f| f.name.as_str() == member)
        .map(|f| &f.r#type)
}
