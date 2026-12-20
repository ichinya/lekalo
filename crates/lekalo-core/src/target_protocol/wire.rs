//! The closed wire types of the target protocol (issue #27).
//!
//! Request envelopes are built here (and serialized to compact canonical
//! JSON: sorted keys, no whitespace — `serde_json`'s `BTreeMap` ordering);
//! response envelopes are parsed and semantically validated here. Unknown
//! members are rejected on both sides: the protocol is closed. Wire names
//! are snake_case exactly as the issue specifies; the frozen schema artifact
//! `tests/fixtures/target-protocol/frozen-0.3.1/target-protocol.schema.v0.3.1.json`
//! documents the retired 0.3.1 bounds, and the current contract lives at
//! `contracts/target-protocol.schema.v0.3.2.json`.

use serde::{Deserialize, Serialize};

use super::scopes;
use super::version::{
    is_supported_version, MAX_CONSTRAINT_VALUE, MAX_DECLARED_CAPABILITIES, MAX_IR_VERSIONS,
    MAX_PLAN_ENTRIES, PROTOCOL_TOKEN, REQUEST_ID_PREFIX,
};

// An omitted optional member is legal; explicit null is never part of v1.
// Parsing directly into closed structs also rejects decoded duplicate keys
// (including escaped spellings) before any Value map can collapse them.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Decode and validate the closed request contract, also used by adapter
/// authors and the executable Rust conformance gate.
pub fn decode_request(bytes: &[u8]) -> Result<RequestEnvelope, super::TargetFailure> {
    let request: RequestEnvelope = serde_json::from_slice(bytes).map_err(|error| {
        let detail = if error.to_string().contains("unknown variant") {
            "operation"
        } else {
            "shape"
        };
        super::TargetFailure::RequestInvalid { detail }
    })?;
    if super::version::supports_complete_native_plan(&request.protocol_version)
        && !super::native_schema::valid_request(bytes, &request)
    {
        return Err(super::TargetFailure::RequestInvalid { detail: "shape" });
    }
    validate_request(&request)?;
    Ok(request)
}

pub fn validate_request(request: &RequestEnvelope) -> Result<(), super::TargetFailure> {
    let invalid = |detail| Err(super::TargetFailure::RequestInvalid { detail });
    super::watch::validate(request)?;
    if request.protocol != PROTOCOL_TOKEN {
        return Err(super::TargetFailure::ProtocolMismatch {
            detail: ProtocolMismatch::Token,
        });
    }
    if !is_supported_version(&request.protocol_version) {
        return Err(super::TargetFailure::ProtocolMismatch {
            detail: ProtocolMismatch::Version,
        });
    }
    if (request.operation == Operation::Lint) != request.lint_request.is_some() {
        return invalid("lint-request");
    }
    if let Some(lint) = &request.lint_request {
        let valid_path = if request.protocol_version == super::version::SOURCE_PATH_VERSION {
            scopes::is_read_path
        } else {
            scopes::is_logical_path
        };
        if !matches!(
            request.protocol_version.as_str(),
            super::version::LINT_VERSION
                | super::version::WATCH_VERSION
                | super::version::SCAN_VERSION
                | super::version::EXEC_VERSION
                | super::version::NATIVE_SCAN_VERSION
                | super::version::SOURCE_PATH_VERSION
                | super::version::EVIDENCE_SCAN_VERSION
                | super::version::HTTP_SCAN_VERSION
        ) || request.target.is_none()
            || request.profile.is_some()
            || request.profile_digest.is_some()
            || request.profile_capabilities.is_some()
            || request.ir_path.is_some()
            || request.native_request.is_some()
            || request.dry_run.is_some()
            || request.plan_id.is_some()
            || lint.scope.is_empty()
            || lint.scope.len() > 10_000
            || !crate::lint_wire::sorted(&lint.scope)
            || lint.scope.iter().any(|s| !crate::lint_wire::token(s))
            || lint.bindings.len() > 10_000
            || lint.files.len() > 4096
            || !crate::lint_wire::sorted(&lint.files)
            || lint.files.iter().any(|p| !valid_path(p))
        {
            return invalid("lint-request");
        }
        for pin in [&lint.pins.model, &lint.pins.ir] {
            if pin.known().is_none_or(|p| !is_sha256_digest(p)) {
                return invalid("lint-pin");
            }
        }
        let mut binding_keys = std::collections::BTreeSet::new();
        for binding in &lint.bindings {
            if !valid_path(&binding.path)
                || !binding_keys.insert((&binding.path, &binding.native_id, &binding.kind))
                || !lint.files.contains(&binding.path)
                || !is_sha256_digest(&binding.fingerprint)
                || !crate::lint_wire::token(&binding.native_id)
                || !crate::lint_wire::token(&binding.symbol)
                || !["command", "entity"].contains(&binding.kind.as_str())
            {
                return invalid("lint-binding");
            }
        }
        for pin in [
            &lint.pins.observed,
            &lint.pins.profile,
            &lint.pins.capabilities,
        ] {
            if pin.known().is_some_and(|p| !is_sha256_digest(p)) {
                return invalid("lint-pin");
            }
        }
        if lint
            .pins
            .revision
            .known()
            .is_some_and(|p| !crate::lint_wire::token(p))
        {
            return invalid("lint-pin");
        }
    }
    // Issue #48: plan-native requires the current contract. A frozen
    // 0.3.1 request naming the new operation is a version mismatch (the
    // frozen documents keep their exact meanings), checked before the
    // member pairing so the refusal names the protocol.
    if request.operation == Operation::PlanNative
        && !super::version::is_supported_version(&request.protocol_version)
    {
        return Err(super::TargetFailure::ProtocolMismatch {
            detail: ProtocolMismatch::Version,
        });
    }
    if !request.request_id.strip_prefix("req-").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return invalid("request-id");
    }
    if request.project_root != "."
        || request
            .ir_path
            .as_ref()
            .is_some_and(|p| !scopes::is_logical_path(p))
        || request
            .target
            .as_ref()
            .is_some_and(|p| !scopes::is_token(p))
        || request
            .profile
            .as_ref()
            .is_some_and(|p| !scopes::is_token(p))
    {
        return invalid("grammar");
    }
    if let Some(limits) = request.limits {
        if !limits
            .timeout_ms
            .is_some_and(|v| (1..=3600000).contains(&v))
            || !limits
                .max_output_bytes
                .is_some_and(|v| (1..=1073741824).contains(&v))
        {
            return invalid("shape");
        }
    }
    let apply = request.operation == Operation::Clean
        || (request.operation == Operation::Generate && request.dry_run == Some(false));
    if apply != request.plan_id.is_some()
        || request.plan_id.as_ref().is_some_and(|id| !is_plan_id(id))
    {
        return invalid("plan-id");
    }
    if (request.operation == Operation::Generate) != request.dry_run.is_some() {
        return invalid("dry-run");
    }
    if request.operation.requires_ir() && request.ir_path.is_none() {
        return invalid("ir-path");
    }
    // Issue #48: `native_request` is required on plan-native and forbidden
    // on every other operation. plan-native is read-only: dry_run and
    // plan_id are forbidden there and it requires the current version.
    if request.operation.carries_native_request() != request.native_request.is_some() {
        return invalid("native-request");
    }
    if request.operation == Operation::PlanNative {
        if request.dry_run.is_some() || request.plan_id.is_some() {
            return invalid("plan-id");
        }
        if !super::version::SUPPORTED_VERSIONS.contains(&request.protocol_version.as_str()) {
            return invalid("member");
        }
        let native = request.native_request.as_ref().expect("paired above");
        if !is_sha256_digest(&native.input_manifest_digest)
            || !is_sha256_digest(&native.tool_catalog_digest)
            || !is_sha256_digest(&native.capability_snapshot_digest)
        {
            return invalid("native-request");
        }
        if native.changes.files.len() > 1024 || native.changes.symbols.len() > 1024 {
            return invalid("native-request");
        }
        for file in &native.changes.files {
            if !scopes::is_logical_path(&file.path) {
                return invalid("native-request");
            }
            if file
                .before_digest
                .as_ref()
                .is_some_and(|digest| !is_sha256_digest(digest))
                || file
                    .after_digest
                    .as_ref()
                    .is_some_and(|digest| !is_sha256_digest(digest))
            {
                return invalid("native-request");
            }
        }
        for reference in std::iter::once(&native.scan_ref)
            .chain(std::iter::once(&native.execution_policy_ref))
            .chain(native.observed_ref.iter())
        {
            if !is_sha256_digest(&reference.digest)
                || reference
                    .adapter
                    .as_ref()
                    .is_some_and(|adapter| !scopes::is_token(adapter))
            {
                return invalid("native-request");
            }
        }
    }
    if matches!(request.operation, Operation::Generate | Operation::Bind)
        && request.target.is_none()
    {
        return invalid("target");
    }
    if request.operation == Operation::Bind && request.profile.is_none() {
        return invalid("profile");
    }
    if request.operation == Operation::Describe
        && (request.target.is_some()
            || request.profile.is_some()
            || request.profile_digest.is_some()
            || request.profile_capabilities.is_some()
            || request.native_request.is_some()
            || request.ir_path.is_some())
    {
        return invalid("member");
    }
    let profile_resolution =
        request.profile_digest.is_some() || request.profile_capabilities.is_some();
    if profile_resolution
        && (request.profile_digest.is_none() || request.profile_capabilities.is_none())
    {
        return invalid("profile-capabilities");
    }
    if profile_resolution {
        if !super::version::SUPPORTED_VERSIONS.contains(&request.protocol_version.as_str()) {
            return invalid("member");
        }
        if request.profile.is_none() {
            return invalid("profile");
        }
        if !request
            .profile_digest
            .as_ref()
            .is_some_and(|digest| is_sha256_digest(digest))
        {
            return invalid("profile-digest");
        }
    }
    if let Some(capabilities) = &request.profile_capabilities {
        let mut sorted_unique = !capabilities.is_empty();
        let mut previous: Option<&str> = None;
        for capability in capabilities {
            if !is_capability_id(&capability.id) {
                sorted_unique = false;
                break;
            }
            if let Some(previous) = previous {
                if capability.id.as_bytes() <= previous.as_bytes() {
                    sorted_unique = false;
                    break;
                }
            }
            previous = Some(&capability.id);
        }
        if !sorted_unique || capabilities.len() > MAX_DECLARED_CAPABILITIES {
            return invalid("profile-capabilities");
        }
    }
    if let Some(limits) = request.limits {
        if !limits
            .timeout_ms
            .is_some_and(|v| (1..=3600000).contains(&v))
            || !limits
                .max_output_bytes
                .is_some_and(|v| (1..=1073741824).contains(&v))
        {
            return invalid("shape");
        }
    }
    Ok(())
}

/// Decode the real response wire, including closed shapes and value bounds.
pub fn decode_response(bytes: &[u8]) -> Result<ResponseEnvelope, ResponseInvalidity> {
    let response: ResponseEnvelope = serde_json::from_slice(bytes).map_err(|error| {
        if error.is_syntax() || error.is_eof() {
            ResponseInvalidity::NotJson
        } else {
            ResponseInvalidity::Shape
        }
    })?;
    if super::version::supports_complete_native_plan(&response.protocol_version)
        && !super::native_schema::valid_response(bytes, &response)
    {
        return Err(ResponseInvalidity::Shape);
    }
    validate_bounds(&response)?;
    Ok(response)
}

fn bounded(value: &str, limit: usize) -> bool {
    value.chars().count() <= limit
}

pub(crate) fn contract_version(value: &str) -> bool {
    value.len() <= 32
        && value.split('.').count() == 3
        && value
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn unique<T: Ord>(values: &[T], min: usize, max: usize) -> bool {
    values.len() >= min
        && values.len() <= max
        && values
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == values.len()
}

fn identity_valid(identity: &AdapterIdentity) -> bool {
    scopes::is_token(&identity.id)
        && contract_version(&identity.version)
        && is_sha256_digest(&identity.digest)
}

pub fn is_plan_id(value: &str) -> bool {
    value.strip_prefix("plan-").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Whether every declared optional constraint value is inside the closed
/// bound (issue #28).
fn constraints_bounded(constraints: Option<&AdapterConstraints>) -> bool {
    constraints.is_none_or(|constraints| {
        [constraints.max_entries, constraints.max_writes]
            .into_iter()
            .all(|value| match value {
                Some(value) => (1..=MAX_CONSTRAINT_VALUE).contains(&value),
                None => true,
            })
    })
}

/// Schema value constraints. Contextual operation/plan checks follow this
/// shared decoder in the client; no test-only parser owns these decisions.
fn validate_bounds(response: &ResponseEnvelope) -> Result<(), ResponseInvalidity> {
    let invalid = Err(ResponseInvalidity::Shape);
    if response.evidence.compiler_runtime.is_some()
        && !super::version::supports_compiler_runtime(&response.protocol_version)
    {
        return invalid;
    }
    let public_scan = super::version::supports_scan_custody(&response.protocol_version)
        && response.operation == Operation::Scan
        && response.status == ResponseStatus::Ok;
    let evidence_groups = response
        .result
        .as_ref()
        .and_then(|r| r.evidence_groups.as_ref());
    if public_scan && response.protocol_version == super::version::EVIDENCE_SCAN_VERSION {
        if evidence_groups.is_none_or(|groups| !super::scan_evidence::valid_groups(groups)) {
            return invalid;
        }
        if response
            .result
            .as_ref()
            .is_some_and(|r| r.truncated == Some(true))
            && evidence_groups.is_some_and(|groups| {
                groups
                    .iter()
                    .any(|group| group.coverage == super::scan_evidence::Coverage::Complete)
            })
        {
            return invalid;
        }
    } else if evidence_groups.is_some() {
        return invalid;
    }
    if public_scan {
        if response
            .evidence
            .scan_profile_digest
            .as_deref()
            .is_none_or(|v| !is_sha256_digest(v))
            || response
                .result
                .as_ref()
                .and_then(|v| v.entries.as_ref())
                .is_none()
        {
            return invalid;
        }
    } else if response.evidence.scan_profile_digest.is_some() {
        return invalid;
    }
    if public_scan && super::version::supports_native_scan(&response.protocol_version) {
        if response
            .evidence
            .native_uncertainty
            .as_ref()
            .is_none_or(|rows| {
                !crate::native_symbols::valid_uncertainty_for(
                    rows,
                    matches!(
                        response.protocol_version.as_str(),
                        super::version::HTTP_SCAN_VERSION | super::version::EVIDENCE_SCAN_VERSION
                    ),
                )
            })
        {
            return invalid;
        }
    } else if response.evidence.native_uncertainty.is_some() {
        return invalid;
    }
    if let Some(summary) = response
        .result
        .as_ref()
        .and_then(|result| result.native_plan.as_ref())
    {
        if super::version::supports_complete_native_plan(&response.protocol_version) {
            let Some(plan) = &summary.plan else {
                return invalid;
            };
            let bytes = serde_json::to_vec(plan).map_err(|_| ResponseInvalidity::Shape)?;
            if crate::native_gate::validate_plan(&bytes).is_err()
                || summary.digest != plan.plan_digest
                || plan.adapter.id != response.evidence.adapter.id
                || plan.adapter.version != response.evidence.adapter.version
                || plan.adapter.digest != response.evidence.adapter.digest
                || summary
                    .commands
                    .is_some_and(|n| n as usize != plan.commands.len())
                || summary
                    .packages
                    .is_some_and(|n| n as usize != plan.workspace.packages.len())
                || summary.completeness.as_ref().is_some_and(|v| {
                    serde_json::to_value(v).ok()
                        != Some(serde_json::Value::String(
                            plan.workspace.completeness.clone(),
                        ))
                })
                || summary.run_eligibility.as_ref().is_some_and(|v| {
                    serde_json::to_value(v).ok()
                        != Some(serde_json::Value::String(
                            plan.run_eligibility.state.clone(),
                        ))
                })
            {
                return invalid;
            }
        } else if summary.plan.is_some() {
            return invalid;
        }
    }
    if response
        .result
        .as_ref()
        .is_some_and(|r| r.lint_evidence.is_some())
        && (!matches!(
            response.protocol_version.as_str(),
            super::version::LINT_VERSION
                | super::version::WATCH_VERSION
                | super::version::SCAN_VERSION
                | super::version::EXEC_VERSION
                | super::version::NATIVE_SCAN_VERSION
                | super::version::SOURCE_PATH_VERSION
                | super::version::EVIDENCE_SCAN_VERSION
                | super::version::HTTP_SCAN_VERSION
        ) || response.operation != Operation::Lint)
    {
        return invalid;
    }
    if !identity_valid(&response.evidence.adapter)
        || response
            .evidence
            .plan_id
            .as_ref()
            .is_some_and(|id| !is_plan_id(id))
        || !response.request_id.strip_prefix("req-").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return invalid;
    }
    if response
        .evidence
        .watch_digest
        .as_ref()
        .is_some_and(|digest| {
            !super::version::supports_watch(&response.protocol_version) || !is_sha256_digest(digest)
        })
    {
        return invalid;
    }
    if let Some(c) = &response.capabilities {
        if c.watch.as_ref().is_some_and(|support| {
            !super::version::supports_watch(&response.protocol_version) || !support.valid()
        }) {
            return invalid;
        }
        if !identity_valid(&c.adapter)
            || !unique(&c.protocol_versions, 1, 8)
            || !c.protocol_versions.iter().all(|v| contract_version(v))
            || !unique(
                &c.operations,
                1,
                if matches!(
                    response.protocol_version.as_str(),
                    super::version::LINT_VERSION
                        | super::version::WATCH_VERSION
                        | super::version::SCAN_VERSION
                        | super::version::EXEC_VERSION
                        | super::version::NATIVE_SCAN_VERSION
                        | super::version::SOURCE_PATH_VERSION
                        | super::version::EVIDENCE_SCAN_VERSION
                        | super::version::HTTP_SCAN_VERSION
                ) {
                    10
                } else {
                    9
                },
            )
            || (!matches!(
                response.protocol_version.as_str(),
                super::version::LINT_VERSION
                    | super::version::WATCH_VERSION
                    | super::version::SCAN_VERSION
                    | super::version::EXEC_VERSION
                    | super::version::NATIVE_SCAN_VERSION
                    | super::version::SOURCE_PATH_VERSION
                    | super::version::EVIDENCE_SCAN_VERSION
                    | super::version::HTTP_SCAN_VERSION
            ) && c.operations.contains(&Operation::Lint))
            || !unique(&c.transports, 1, 2)
            || !unique(&c.targets, 0, 64)
            || !unique(&c.profiles, 0, 64)
            || !c
                .targets
                .iter()
                .chain(&c.profiles)
                .all(|v| scopes::is_token(v))
            || !unique(&c.read_scopes, 0, 64)
            || !unique(&c.write_scopes, 0, 64)
            || !unique(&c.ir_versions, 0, MAX_IR_VERSIONS)
            || !c.ir_versions.iter().all(|v| contract_version(v))
            || c.capabilities.len() > MAX_DECLARED_CAPABILITIES
            || !c.capabilities.keys().all(|id| is_capability_id(id))
            || !c
                .capabilities
                .keys()
                .all(|id| crate::target_protocol::capability::definition(id).is_some())
            || !constraints_bounded(c.constraints.as_ref())
        {
            return invalid;
        }
        // Scope grammar is projected by the client as a policy refusal.
    }
    if let Some(writes) = &response.writes {
        if writes.len() > MAX_PLAN_ENTRIES {
            return invalid;
        }
    }
    if let Some(steps) = &response.progress {
        if steps.len() > 256
            || steps.iter().any(|step| {
                !bounded(&step.step, 128) || step.detail.as_ref().is_some_and(|v| !bounded(v, 128))
            })
        {
            return invalid;
        }
    }
    if let Some(error) = &response.error {
        if !bounded(&error.code, 128)
            || error.code.is_empty()
            || error.message.is_empty()
            || !bounded(&error.message, 256)
            || error.detail.as_ref().is_some_and(|details| {
                details.len() > 16 || details.iter().any(|detail| !bounded(detail, 128))
            })
        {
            return invalid;
        }
    }
    if let Some(result) = &response.result {
        if result.lint_evidence.as_ref().is_some_and(|evidence| {
            evidence.schema_version == "lekalo/ai-lint-evidence/v1.3.2"
                && response.protocol_version != super::version::SOURCE_PATH_VERSION
        }) {
            return invalid;
        }
        if result.entries.as_ref().is_some_and(|entries| {
            entries.len() > 10000
                || entries.iter().any(|e| {
                    !(if response.protocol_version == super::version::SOURCE_PATH_VERSION && response.operation == Operation::Scan { scopes::is_read_path(&e.path) } else { scopes::is_logical_path(&e.path) })
                        || (public_scan && e.evidence.as_ref().and_then(|v| v.source_digest.as_deref()).is_none_or(|v| !is_sha256_digest(v)))
                        || (!public_scan && e.evidence.as_ref().is_some_and(|v| v.source_digest.is_some()))
                        || !bounded(&e.kind, 128)
                        || e.detail.as_ref().is_some_and(|v| {
                            !bounded(v, super::version::scan_detail_limit(&response.protocol_version, response.operation))
                        })
                        // Issue #44: the typed evidence member is
                        // bounded exactly as the 0.3.1 schema declares
                        // (references maxItems 8, sha256 signature,
                        // semantic-id target ≤192).
                        || e.evidence.as_ref().is_some_and(|ev| {
                            ev.references.len() > if super::version::supports_native_scan(&response.protocol_version) { 256 } else { 8 }
                                || if super::version::supports_native_scan(&response.protocol_version) {
                                    ev.native_symbols.as_ref().is_none_or(|symbols| {
                                        let detail = e.detail.as_ref().and_then(|d|serde_json::from_str::<serde_json::Value>(d).ok());
                                        let native = detail.as_ref().and_then(|d|d.get("n")).and_then(|n|n.as_str());
                                        native.is_none_or(|n| !crate::native_symbols::valid_entry(symbols,n,&e.path)
                                            || symbols.iter().find(|s|s.native==n).map(|s|&s.signature)!=Some(&ev.signature))
                                    })
                                } else { ev.native_symbols.is_some() }
                                || ev.http_routes.as_ref().is_some_and(|routes| {
                                    response.protocol_version != super::version::HTTP_SCAN_VERSION
                                        || !public_scan || e.kind != "endpoint" || routes.is_empty() || routes.len() > 64
                                        || !routes.windows(2).all(|pair| pair[0] < pair[1])
                                        || routes.iter().any(|route| !route.valid() || ev.native_symbols.as_ref().is_none_or(|nodes| {
                                            !nodes.iter().any(|n| n.native == route.handler_native && n.member_of.is_none())
                                        }))
                                })
                                || ev
                                    .signature
                                    .as_ref()
                                    .is_some_and(|digest| !is_sha256_digest(digest))
                                || ev.references.iter().any(|reference| {
                                    !crate::trace::id::is_semantic_id(&reference.target)
                                })
                        })
                })
        }) || result.findings.as_ref().is_some_and(|entries| {
            entries.len() > 10000
                || entries.iter().any(|e| {
                    !scopes::is_logical_path(&e.path)
                        || !bounded(&e.code, 128)
                        || e.detail.as_ref().is_some_and(|v| !bounded(v, 128))
                })
        }) || result.bindings.as_ref().is_some_and(|entries| {
            entries.len() > 4096
                || entries.iter().any(|e| {
                    !scopes::is_token(&e.module)
                        || !scopes::is_token(&e.target)
                        || !scopes::is_token(&e.profile)
                })
        }) {
            return invalid;
        }
    }
    Ok(())
}

/// The closed v1 operation set.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Operation {
    Describe,
    Scan,
    Bind,
    Validate,
    Generate,
    Verify,
    #[serde(rename = "clean")]
    Clean,
    #[serde(rename = "plan-clean")]
    PlanClean,
    /// The read-only native gate planning exchange (issue #48, protocol
    /// 0.3.2): the adapter proposes one immutable native gate plan over
    /// the changed inputs and never reads beyond its declared scopes or
    /// executes anything.
    #[serde(rename = "plan-native")]
    PlanNative,
    Lint,
}

impl Operation {
    /// The stable wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Describe => "describe",
            Self::Scan => "scan",
            Self::Bind => "bind",
            Self::Validate => "validate",
            Self::Generate => "generate",
            Self::Verify => "verify",
            Self::Clean => "clean",
            Self::PlanClean => "plan-clean",
            Self::PlanNative => "plan-native",
            Self::Lint => "lint",
        }
    }

    /// Operations that consume the compiled IR and therefore require
    /// `ir_path` on the request.
    pub fn requires_ir(self) -> bool {
        matches!(self, Self::Validate | Self::Generate | Self::Verify)
    }

    /// Operations that mutate the project. Each requires a prior successful
    /// planning exchange (`generate --dry-run` or `plan-clean`) whose plan
    /// identifier the apply echoes.
    pub fn is_destructive_apply(self) -> bool {
        matches!(self, Self::Clean)
    }

    /// Operations whose response declares writes (plans or applied writes).
    pub fn declares_writes(self) -> bool {
        matches!(self, Self::Generate | Self::Clean | Self::PlanClean)
    }

    /// Whether the operation carries the closed `native_request` member
    /// (required there, forbidden everywhere else).
    pub fn carries_native_request(self) -> bool {
        matches!(self, Self::PlanNative)
    }

    /// Whether a successful result may carry the closed `native_plan`
    /// member (required exactly there, forbidden everywhere else).
    pub fn carries_native_plan(self) -> bool {
        matches!(self, Self::PlanNative)
    }
}

/// The closed transport set: request delivery over stdin or a bounded
/// temporary file whose path the core appends as
/// `--lekalo-request-file <PATH>`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Stdin,
    File,
}

/// The core-declared operation limits, mirrored into the request envelope so
/// the adapter can honor the same deadline and response bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(skip_serializing_if = "Self::absent")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Self::absent")]
    pub max_output_bytes: Option<u64>,
}

impl Limits {
    fn absent(value: &Option<u64>) -> bool {
        value.is_none()
    }
}

/// One request envelope. `request_id` is filled in by the client from the
/// canonical bytes of the remaining members; optional members are omitted
/// from the wire while absent.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LintBinding {
    pub path: String,
    pub native_id: String,
    pub symbol: String,
    pub kind: String,
    pub fingerprint: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LintRequest {
    pub scope: Vec<String>,
    pub pins: crate::lint_wire::Pins,
    pub bindings: Vec<LintBinding>,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub protocol: String,
    pub protocol_version: String,
    pub operation: Operation,
    pub request_id: String,
    pub project_root: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub ir_path: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub target: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile: Option<String>,
    /// The resolved profile snapshot digest (`sha256:…`, issue #29,
    /// protocol 0.3.1). Legal only on a 0.3.1 request and only together
    /// with `profile_capabilities`; a 0.3.1 or 0.3.1 request carrying it
    /// is refused so the frozen documents keep their exact meanings.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile_digest: Option<String>,
    /// The resolved profile capability snapshot (issue #29, protocol
    /// 0.3.1), sorted strictly by capability id: the negotiated
    /// capabilities an adapter receives instead of arbitrary YAML.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile_capabilities: Option<Vec<ProfileCapability>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub dry_run: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limits: Option<Limits>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan_id: Option<String>,
    /// The read-only native gate planning input (issue #48, protocol
    /// 0.3.2): the bounded changed inputs plus the custody and policy
    /// references the planner may join. Required on `plan-native`, and
    /// forbidden on every other operation.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_request: Option<NativeRequest>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub lint_request: Option<LintRequest>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub watch_request: Option<super::watch::WatchSelection>,
}

/// The adapter identity every response binds its evidence to.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterIdentity {
    pub id: String,
    pub version: String,
    pub digest: String,
}

/// The capability map returned by `describe`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub adapter: AdapterIdentity,
    pub protocol_versions: Vec<String>,
    pub operations: Vec<Operation>,
    pub transports: Vec<Transport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scopes: Vec<String>,
    #[serde(default)]
    pub progress: bool,
    /// The IR contract versions the adapter accepts (issue #28, protocol
    /// 0.3.1). Absent on a 0.3.1 session: IR compatibility is then
    /// governed upstream by the #9 compatibility preflight, never
    /// guessed here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ir_versions: Vec<String>,
    /// The named capability support states the adapter declares
    /// (issue #28, protocol 0.3.1). Canonical byte order comes from the
    /// `BTreeMap`; an absent id is undeclared, never optimistically
    /// available.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub capabilities: std::collections::BTreeMap<String, SupportState>,
    /// Optional declared constraints (issue #28, protocol 0.3.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraints: Option<AdapterConstraints>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub watch: Option<super::watch::WatchSupport>,
}

/// The closed support-state set of one named capability (issue #28).
///
/// `unknown` is a declared state and a discovery verdict, never an
/// optimistic yes: only the explicit non-strict selection policy may
/// proceed past it, and it never satisfies a required capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportState {
    Full,
    Partial,
    Unsupported,
    Unknown,
}

impl SupportState {
    /// The stable wire token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }
}

/// The optional constraints an adapter declares about itself (issue #28).
///
/// Values are advisory declared bounds for future operation consumers;
/// discovery validates, records, and projects them, and never derives
/// authority from them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterConstraints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entries: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_writes: Option<u64>,
}

/// One resolved profile capability carried on a 0.3.1 request (issue
/// #29): the support state the whole profile guarantees for the id.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileCapability {
    /// The stable dotted capability id.
    pub id: String,
    /// The support state the resolved profile guarantees.
    pub support: SupportState,
}

/// The resolved profile snapshot a caller binds to an operation (issue
/// #29): the digest over the canonical resolved profile bytes plus the
/// capability snapshot the adapter receives. Built from
/// `target_profile::ResolvedProfile`; never from raw YAML.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileResolution {
    /// The canonical resolved profile snapshot digest (`sha256:…`).
    pub digest: String,
    /// The resolved capabilities, sorted strictly by id.
    pub capabilities: Vec<ProfileCapability>,
}

/// Whether one string is a capability identifier: the closed lowercase
/// dotted-segment grammar shared with the lock's `CapabilityId`.
pub fn is_capability_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.split('.').all(|segment| {
            !segment.is_empty()
                && segment.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && segment.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'-'
                        || byte == b'_'
                })
        })
}

/// One declared or observed write: the logical path, the action, and — for
/// `create` and `replace` — the SHA-256 of the exact resulting bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteEntry {
    pub path: String,
    pub action: WriteAction,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub sha256: Option<String>,
}

/// The closed write action set.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WriteAction {
    Create,
    Replace,
    Delete,
}

/// Exact selected native compiler provenance, provided by protocols that support supervised runtimes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerRuntime {
    pub schema_version: String,
    pub kind: String,
    pub version: String,
    pub platform: String,
    pub digest: String,
    pub libraries_digest: String,
}

/// The evidence binding of a response: which adapter produced it and — for
/// planned or applied writes — which plan identity it honors.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub adapter: AdapterIdentity,
    /// The selected host-admitted native resource. Entry digest semantics stay
    /// unchanged; newer protocols can carry this separate provenance.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub compiler_runtime: Option<CompilerRuntime>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub watch_digest: Option<String>,
    /// Exact normalized trusted launch profile, public scan protocol 0.9.0 only.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub scan_profile_digest: Option<String>,
    /// Explicit type uncertainty, source-bound and only on 1.1.0 scans.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_uncertainty: Option<Vec<crate::native_symbols::NativeUncertainty>>,
}

/// One optional structured progress step.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgressStep {
    pub step: String,
    pub state: ProgressState,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<String>,
}

/// The closed progress state set.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressState {
    Started,
    Done,
    Failed,
}

/// One adapter finding (validate/verify results).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub path: String,
    pub code: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<String>,
}

/// One typed evidence row of one scan entry (issue #44): an outbound
/// semantic reference with the confidence the adapter claims.
#[derive(Clone, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanEntryReference {
    pub target: String,
    pub role: ScanEntryReferenceRole,
    pub confidence: ScanEntryConfidence,
}

/// The closed role set of one scan entry reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanEntryReferenceRole {
    Read,
    Create,
    Update,
    Delete,
    Emit,
    Call,
    Reference,
}

/// The closed confidence set of one scan entry fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanEntryConfidence {
    Exact,
    High,
    Medium,
    Low,
    Unknown,
}

/// The closed typed evidence of one scan entry (issue #44): the
/// structural signature digest and up to eight outbound references.
/// Missing members mean unknown, never absence.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanEntryEvidence {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ScanEntryReference>,
    // Append successor fields: historical Serde sequence spellings retain
    // their frozen positional signature/references layout.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_digest: Option<String>,
    /// Complete native declaration subtree; admitted only by 1.1.0 scan.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_symbols: Option<Vec<crate::native_symbols::NativeSymbol>>,
    /// Opt-in source-bound HTTP registration facts, only on 1.2.0 scan.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub http_routes: Option<Vec<crate::http_routes::HttpRouteEvidence>>,
}

/// One scan entry (scan results).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanEntry {
    pub path: String,
    pub kind: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub evidence: Option<ScanEntryEvidence>,
}

/// One binding proposal (bind results).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub module: String,
    pub target: String,
    pub profile: String,
}

/// The closed operation result payload; members are interpreted per
/// operation and every member is optional so one closed shape serves all
/// eight operations without a per-operation wire family.
#[derive(Clone, Debug, Eq, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationResult {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub ok: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub truncated: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub entries: Option<Vec<ScanEntry>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub findings: Option<Vec<Finding>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub bindings: Option<Vec<Binding>>,
    /// The proposed immutable native gate plan reference (issue #48,
    /// protocol 0.3.2): required on a successful `plan-native` result and
    /// forbidden everywhere else. Carries the plan digest and bounded
    /// summary only — the plan document itself travels through its own
    /// contract family, never inside this envelope.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_plan: Option<NativePlanRef>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub lint_evidence: Option<crate::lint_wire::Evidence>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub evidence_groups: Option<Vec<super::scan_evidence::Group>>,
}

/// The closed adapter error class set of an in-envelope operation error.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorClass {
    Invalid,
    Unsupported,
    Infrastructure,
    Conflict,
}

impl ErrorClass {
    /// The stable wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Unsupported => "unsupported",
            Self::Infrastructure => "infrastructure",
            Self::Conflict => "conflict",
        }
    }
}

/// An in-envelope operation error reported by the adapter.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationError {
    pub class: ErrorClass,
    pub code: String,
    pub message: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub retryable: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub partial: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<Vec<String>>,
}

/// The closed response status set.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponseStatus {
    Ok,
    Error,
}

/// One response envelope. Parsed with closed shapes; semantic validation
/// happens in [`validate_response`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseEnvelope {
    pub protocol: String,
    pub protocol_version: String,
    pub operation: Operation,
    pub request_id: String,
    pub status: ResponseStatus,
    pub evidence: Evidence,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub capabilities: Option<Capabilities>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub result: Option<OperationResult>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub writes: Option<Vec<WriteEntry>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub progress: Option<Vec<ProgressStep>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub error: Option<OperationError>,
}

/// Why a parsed response was refused before its payload could be used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResponseInvalidity {
    /// The envelope is not JSON.
    NotJson,
    /// The envelope violates its shape or bounds.
    Shape,
    /// The echoed request id differs from the request.
    RequestId,
    /// The echoed operation differs from the request.
    Operation,
    /// The evidence binds a different adapter than the handshake.
    Evidence,
    /// A response member is present that the operation forbids.
    UnexpectedMember,
    /// The writes member is missing for an operation that must declare it.
    WritesMissing,
    /// A write entry's digest member contradicts its action.
    WriteDigest,
    /// `status: "error"` without a well-formed error member, or the
    /// inverse pairing.
    ErrorPairing,
}

/// The combined rejection of one response identity check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResponseRejection {
    /// The response speaks a different protocol line or version.
    Protocol(ProtocolMismatch),
    /// The response is well-formed JSON but semantically malformed.
    Invalid(ResponseInvalidity),
}

/// Validate the identity members every response must carry against the
/// exact negotiated session version. Protocol token/version deviations
/// are protocol mismatches (`unsupported` before any generation); echo
/// mismatches are malformed responses.
pub fn validate_response_identity(
    response: &ResponseEnvelope,
    expected_protocol_version: &str,
    expected_request_id: &str,
    expected_operation: Operation,
) -> Result<(), ResponseRejection> {
    if response.protocol != PROTOCOL_TOKEN {
        return Err(ResponseRejection::Protocol(ProtocolMismatch::Token));
    }
    if response.protocol_version != expected_protocol_version {
        return Err(ResponseRejection::Protocol(ProtocolMismatch::Version));
    }
    if response.operation != expected_operation {
        return Err(ResponseRejection::Invalid(ResponseInvalidity::Operation));
    }
    if response.request_id != expected_request_id {
        return Err(ResponseRejection::Invalid(ResponseInvalidity::RequestId));
    }
    Ok(())
}
impl ResponseInvalidity {
    /// The bounded wire token carried in diagnostic data.
    pub fn detail(self) -> &'static str {
        match self {
            Self::NotJson => "json",
            Self::Shape => "shape",
            Self::RequestId => "request-id",
            Self::Operation => "operation",
            Self::Evidence => "evidence",
            Self::UnexpectedMember => "member",
            Self::WritesMissing => "writes-missing",
            Self::WriteDigest => "write-digest",
            Self::ErrorPairing => "error-pairing",
        }
    }
}

/// Why a protocol identity was refused: the closed mismatch taxonomy that
/// maps onto `unsupported` before any generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolMismatch {
    /// The `protocol` token is not `lekalo.target/v1`.
    Token,
    /// The echoed `protocol_version` is not the negotiated one.
    Version,
    /// The negotiated version is absent from the adapter's declared set.
    Negotiation,
}

impl ProtocolMismatch {
    /// The bounded wire token carried in diagnostic data.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::Version => "version",
            Self::Negotiation => "negotiation",
        }
    }
}

/// Compute the deterministic request identifier over the canonical JSON of
/// the envelope with its `request_id` member absent: sorted keys, compact,
/// no timestamps, no absolute paths, no host data.
pub fn request_id(envelope: &RequestEnvelope) -> String {
    let mut value = serde_json::to_value(envelope).expect("envelope serializes");
    value
        .as_object_mut()
        .expect("envelope is an object")
        .remove("request_id");
    let bytes = serde_json::to_string(&value).expect("canonical value serializes");
    format!(
        "{}{}",
        REQUEST_ID_PREFIX,
        super::plan::sha256_hex(bytes.as_bytes())
    )
}

/// Compute the deterministic plan identifier over the canonical JSON of the
/// ordered plan entries.
pub fn plan_id(entries: &[WriteEntry]) -> String {
    let value = serde_json::to_value(entries).expect("entries serialize");
    let bytes = serde_json::to_string(&value).expect("canonical value serializes");
    format!(
        "{}{}",
        super::version::PLAN_ID_PREFIX,
        super::plan::sha256_hex(bytes.as_bytes())
    )
}

/// Validate write entries semantically: canonical order, digest/action
/// pairing, scope coverage, protected homes.
pub fn validate_writes(
    entries: &[WriteEntry],
    write_scopes: &[String],
) -> Result<(), super::TargetFailure> {
    if entries.len() > MAX_PLAN_ENTRIES {
        return Err(super::TargetFailure::plan_mismatch(None, "plan-limit"));
    }
    let mut sorted: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.len() != entries.len()
        || entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>() != sorted
    {
        return Err(super::TargetFailure::plan_mismatch(None, "unsorted"));
    }
    for entry in entries {
        if !scopes::is_logical_path(&entry.path) {
            return Err(super::TargetFailure::plan_mismatch(
                Some(entry.path.clone()),
                "path",
            ));
        }
        if let Some(home) = scopes::protected_home(&entry.path) {
            return Err(super::TargetFailure::protected_path(&entry.path, home));
        }
        let covered = write_scopes
            .iter()
            .any(|scope| scopes::scope_covers(scope, &entry.path));
        if !covered {
            return Err(super::TargetFailure::scope_violation(
                Some(entry.path.clone()),
                "uncovered",
            ));
        }
        match (&entry.action, &entry.sha256) {
            (WriteAction::Delete, Some(_)) => {
                return Err(super::TargetFailure::plan_mismatch(
                    Some(entry.path.clone()),
                    "digest",
                ));
            }
            (WriteAction::Delete, None) => {}
            (_, None) => {
                return Err(super::TargetFailure::plan_mismatch(
                    Some(entry.path.clone()),
                    "digest",
                ));
            }
            (_, Some(digest)) => {
                if !is_sha256_digest(digest) {
                    return Err(super::TargetFailure::plan_mismatch(
                        Some(entry.path.clone()),
                        "digest",
                    ));
                }
            }
        }
    }
    Ok(())
}

/// One bounded changed-file row of a native gate planning request
/// (issue #48): the logical path, the change class, and the optional
/// before/after content digests the caller can already prove.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeFileChange {
    pub path: String,
    pub change: NativeChangeKind,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub before_digest: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub after_digest: Option<String>,
}

/// The closed changed-input class set of one native gate file change.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// One bounded content reference (digest plus optional revision/adapter
/// provenance): a content reference, never a command or an absolute URL.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeContentRef {
    pub digest: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub revision: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub adapter: Option<String>,
}

/// The closed `native_request` member of a `plan-native` request
/// (issue #48): everything the planner may join, bounded and digest-
/// addressed. The core verifies origin and shape before the adapter
/// call and fixes the bytes; the adapter cannot raise its own trust.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRequest {
    pub changes: NativeChanges,
    pub scan_ref: NativeContentRef,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub observed_ref: Option<NativeContentRef>,
    pub execution_policy_ref: NativeContentRef,
    pub input_manifest_digest: String,
    pub tool_catalog_digest: String,
    pub capability_snapshot_digest: String,
}

/// The bounded changed-input set of one native gate planning request.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeChanges {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<NativeFileChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
}

/// The closed `native_plan` result member of a successful `plan-native`
/// exchange (issue #48): the digest of the proposed immutable plan over
/// its own contract domain plus a bounded summary. Never a `plan_id`:
/// the generation write-plan seam is not reused, and this member can
/// never authorize a publish.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativePlanRef {
    pub kind: NativePlanKind,
    pub digest: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub commands: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub packages: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub completeness: Option<NativeCompleteness>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_eligibility: Option<NativeRunEligibility>,
    /// Append successor fields to preserve historical positional spellings.
    /// Complete plan, admitted only by the negotiated 0.9.1 seam.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan: Option<Box<crate::native_gate::NativePlan>>,
}

/// The one legal `kind` spelling of a native plan reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NativePlanKind {
    NativePlan,
}

/// The closed completeness spelling of a native plan summary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeCompleteness {
    Complete,
    Incomplete,
    Unknown,
}

/// The closed run-eligibility spelling of a native plan summary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NativeRunEligibility {
    Runnable,
    Blocked,
    PlanOnly,
}

/// Whether one string is the canonical `sha256:<64 lowercase hex>` spelling.
pub fn is_sha256_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The highest supported protocol version an adapter declared. The
/// caller has proven the session version's membership before calling.
pub fn negotiated(capabilities: &Capabilities) -> &'static str {
    super::version::negotiate(&capabilities.protocol_versions)
        .expect("session version membership checked before negotiation")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_scan_evidence_sequence_retains_its_original_field_positions() {
        let response = decode_response(include_bytes!(
            "../../../../tests/fixtures/target-protocol/r10-struct-scan-evidence-seq.json"
        ))
        .expect("the frozen 0.3.2 SDK response remains admissible");
        let entry = &response.result.unwrap().entries.unwrap()[0];
        let evidence = entry.evidence.as_ref().unwrap();
        assert!(evidence.signature.is_some());
        assert_eq!(evidence.references.len(), 2);
        assert!(evidence.source_digest.is_none());
    }

    #[test]
    fn historical_native_summary_sequences_retain_their_original_field_positions() {
        for bytes in [
            include_bytes!(
                "../../../../tests/fixtures/target-protocol/r10-native-plan-prefix-3.json"
            )
            .as_slice(),
            include_bytes!(
                "../../../../tests/fixtures/target-protocol/r10-native-plan-prefix-4.json"
            )
            .as_slice(),
        ] {
            let response =
                decode_response(bytes).expect("frozen 0.3.2 native summary remains valid");
            let summary = response.result.unwrap().native_plan.unwrap();
            assert_eq!(summary.commands, Some(2));
            assert!(summary.plan.is_none());
        }
    }

    #[test]
    fn public_scan_requires_custody_and_keeps_predecessor_detail_bounds() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let valid = serde_json::json!({
            "protocol": PROTOCOL_TOKEN,
            "protocol_version": super::super::version::SCAN_VERSION,
            "operation": "scan", "status": "ok",
            "request_id": format!("req-{}", "0".repeat(64)),
            "evidence": {"adapter": {"id":"example", "version":"1.0.0", "digest":digest}, "scan_profile_digest":digest},
            "result": {"entries": [{"path":"src/score.ts", "kind":"entity", "detail":"x".repeat(200), "evidence":{"source_digest":digest}}]}
        });
        let check = |value: &serde_json::Value| {
            let response: ResponseEnvelope = serde_json::from_value(value.clone())?;
            Ok::<_, serde_json::Error>(validate_bounds(&response).is_ok())
        };
        assert!(check(&valid).unwrap());
        for key in [
            "source_digest",
            "all-entry-evidence",
            "scan_profile_digest",
            "oversize",
            "unknown-member",
        ] {
            let mut bad = valid.clone();
            match key {
                "source_digest" => {
                    bad["result"]["entries"][0]["evidence"]
                        .as_object_mut()
                        .unwrap()
                        .remove("source_digest");
                }
                "all-entry-evidence" => {
                    bad["result"]["entries"][0]
                        .as_object_mut()
                        .unwrap()
                        .remove("evidence");
                }
                "scan_profile_digest" => {
                    bad["evidence"]
                        .as_object_mut()
                        .unwrap()
                        .remove("scan_profile_digest");
                }
                "oversize" => {
                    bad["result"]["entries"][0]["detail"] = serde_json::json!("x".repeat(2049));
                }
                _ => {
                    bad["result"]["entries"][0]["evidence"]["invented"] = serde_json::json!(true);
                }
            }
            assert!(!check(&bad).unwrap_or(false), "{key}");
        }
        for version in ["0.3.2", "0.6.4", "0.8.0"] {
            let mut old = valid.clone();
            old["protocol_version"] = serde_json::json!(version);
            old["evidence"]
                .as_object_mut()
                .unwrap()
                .remove("scan_profile_digest");
            old["result"]["entries"][0]["evidence"]
                .as_object_mut()
                .unwrap()
                .remove("source_digest");
            assert!(!check(&old).unwrap(), "{version} retains its 128 bound");
            old["result"]["entries"][0]["detail"] = serde_json::json!("x".repeat(128));
            assert!(check(&old).unwrap());
        }
        let mut wrong_operation = valid;
        wrong_operation["operation"] = serde_json::json!("validate");
        assert!(!check(&wrong_operation).unwrap());
    }
    use crate::target_protocol::version::VERSION;

    fn base_request() -> RequestEnvelope {
        RequestEnvelope {
            protocol: PROTOCOL_TOKEN.to_owned(),
            protocol_version: VERSION.to_owned(),
            operation: Operation::Describe,
            request_id: String::new(),
            project_root: ".".to_owned(),
            ir_path: None,
            target: None,
            profile: None,
            profile_digest: None,
            profile_capabilities: None,
            dry_run: None,
            limits: None,
            plan_id: None,
            native_request: None,

            lint_request: None,
            watch_request: None,
        }
    }

    #[test]
    fn request_ids_are_deterministic_and_content_bound() {
        let mut a = base_request();
        let mut b = base_request();
        assert_eq!(request_id(&a), request_id(&b));
        b.operation = Operation::Generate;
        assert_ne!(request_id(&a), request_id(&b));
        a.ir_path = Some(".lekalo/ir/planner.json".to_owned());
        assert_ne!(request_id(&a), request_id(&b));
        assert!(request_id(&a).starts_with(REQUEST_ID_PREFIX));
        assert_eq!(request_id(&a).len(), 68);
    }

    #[test]
    fn request_ids_ignore_the_identifier_member() {
        let mut a = base_request();
        a.request_id = "req-deadbeef".to_owned();
        let b = base_request();
        assert_eq!(request_id(&a), request_id(&b));
    }

    #[test]
    fn plan_ids_are_deterministic_and_order_sensitive() {
        let entry = |path: &str, action: WriteAction, digest: Option<&str>| WriteEntry {
            path: path.to_owned(),
            action,
            sha256: digest.map(str::to_owned),
        };
        let a = vec![entry("a.ts", WriteAction::Create, Some("sha256:00"))];
        let b = vec![entry("a.ts", WriteAction::Create, Some("sha256:00"))];
        let c = vec![entry("b.ts", WriteAction::Create, Some("sha256:00"))];
        assert_eq!(plan_id(&a), plan_id(&b));
        assert_ne!(plan_id(&a), plan_id(&c));
    }

    #[test]
    fn digest_spelling_is_exact() {
        let good = format!("sha256:{}", "a".repeat(64));
        assert!(is_sha256_digest(&good));
        assert!(!is_sha256_digest("sha256:ZZ"));
        assert!(!is_sha256_digest("00"));
        assert!(!is_sha256_digest(&format!("sha256:{}", "a".repeat(63))));
    }

    #[test]
    fn operation_wire_names_round_trip() {
        for operation in [
            Operation::Describe,
            Operation::Scan,
            Operation::Bind,
            Operation::Validate,
            Operation::Generate,
            Operation::Verify,
            Operation::Clean,
            Operation::PlanClean,
        ] {
            let text = serde_json::to_string(&operation).expect("serializes");
            let back: Operation = serde_json::from_str(&text).expect("parses");
            assert_eq!(back, operation);
            assert_eq!(back.as_str(), text.trim_matches('"'));
        }
        assert_eq!(
            serde_json::to_string(&Operation::PlanClean).unwrap(),
            "\"plan-clean\""
        );
    }

    use crate::target_protocol::TargetFailure;

    #[test]
    fn resolved_profile_members_are_paired() {
        let resolution = ProfileResolution {
            digest: format!("sha256:{}", "a".repeat(64)),
            capabilities: vec![ProfileCapability {
                id: "runtime.async".to_owned(),
                support: SupportState::Full,
            }],
        };
        let mut request = base_request();
        request.request_id = format!("req-{}", "0".repeat(64));
        request.operation = Operation::Validate;
        request.ir_path = Some(".lekalo/ir/planner.json".to_owned());
        request.profile = Some("default".to_owned());
        request.profile_digest = Some(resolution.digest.clone());
        request.profile_capabilities = Some(resolution.capabilities.clone());
        assert!(
            validate_request(&request).is_ok(),
            "legal on a 0.3.1 request"
        );

        // Pair rule: one member without the other is invalid.
        request.protocol_version = VERSION.to_owned();
        request.profile_capabilities = None;
        assert_eq!(
            validate_request(&request),
            Err(TargetFailure::RequestInvalid {
                detail: "profile-capabilities"
            })
        );
        request.profile_capabilities = Some(resolution.capabilities.clone());
        request.profile_digest = None;
        assert_eq!(
            validate_request(&request),
            Err(TargetFailure::RequestInvalid {
                detail: "profile-capabilities"
            })
        );

        // A profile token is required and the digest spelling is exact.
        request.profile_digest = Some(resolution.digest.clone());
        request.profile = None;
        assert_eq!(
            validate_request(&request),
            Err(TargetFailure::RequestInvalid { detail: "profile" })
        );
        request.profile = Some("default".to_owned());
        request.profile_digest = Some("sha256:short".to_owned());
        assert_eq!(
            validate_request(&request),
            Err(TargetFailure::RequestInvalid {
                detail: "profile-digest"
            })
        );

        // Capability pairs are sorted strictly by id and bounded.
        request.profile_digest = Some(resolution.digest.clone());
        request.profile_capabilities = Some(vec![
            ProfileCapability {
                id: "zeta.capability".to_owned(),
                support: SupportState::Partial,
            },
            ProfileCapability {
                id: "alpha.capability".to_owned(),
                support: SupportState::Full,
            },
        ]);
        assert_eq!(
            validate_request(&request),
            Err(TargetFailure::RequestInvalid {
                detail: "profile-capabilities"
            })
        );
        request.profile_capabilities = Some(
            (0..MAX_DECLARED_CAPABILITIES + 1)
                .map(|index| ProfileCapability {
                    id: format!("cap.a{:02}.x", index),
                    support: SupportState::Full,
                })
                .collect(),
        );
        assert_eq!(
            validate_request(&request),
            Err(TargetFailure::RequestInvalid {
                detail: "profile-capabilities"
            })
        );

        // Describe never carries a profile or a resolution.
        let mut describe = base_request();
        describe.request_id = format!("req-{}", "0".repeat(64));
        describe.profile_digest = Some(resolution.digest.clone());
        describe.profile_capabilities = Some(resolution.capabilities.clone());
        assert_eq!(
            validate_request(&describe),
            Err(TargetFailure::RequestInvalid { detail: "member" })
        );
    }
}
