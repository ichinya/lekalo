//! Closed typed admission for target-protocol v0.9.1–v1.4.0 exchanges.
//!
//! Replaces runtime JSON Schema compilation of the five ~125 KiB
//! `target-protocol.schema.v*.json` documents with a zero-DOM duplicate-key
//! and forbidden-null pass plus typed Rust checks that enforce every constraint
//! of the published Draft 2020-12 schemas. Parity against the checked-in
//! schema artifacts is verified in unit tests.

use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use std::collections::BTreeSet;

use super::scan_evidence::Coverage as ScanCoverage;
use super::scopes;
use super::version::{
    EVIDENCE_SCAN_VERSION, EXEC_VERSION, HTTP_SCAN_VERSION, NATIVE_SCAN_VERSION, PROTOCOL_TOKEN,
    SOURCE_PATH_VERSION,
};
use super::wire::{
    contract_version, is_capability_id, is_plan_id, is_sha256_digest, AdapterIdentity,
    CompilerRuntime, Operation, RequestEnvelope, ResponseEnvelope, ResponseStatus,
};
use crate::http_routes::{HttpRouteEvidence, METHODS};
use crate::lint_wire;
use crate::native_symbols::NativeSymbol;

/// Stream over raw JSON bytes without constructing a `serde_json::Value` DOM:
/// rejects invalid UTF-8, trailing tokens, duplicate decoded keys (including
/// escaped spellings), and explicit `null` values outside the two schema-legal
/// nullable positions (`NativePlan.selection.fallback_rule_ref` and v1.4.0
/// `scanFact.payload`).
fn has_unique_keys(
    bytes: &[u8],
    allow_payload_null: bool,
    allow_selection_fallback_null: bool,
) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut decoder = serde_json::Deserializer::from_str(text);
    let seed = UniqueSeed {
        allow_payload_null,
        allow_selection_fallback_null,
        in_payload: false,
        in_selection: false,
        allow_null: false,
    };
    seed.deserialize(&mut decoder).is_ok() && decoder.end().is_ok()
}

#[derive(Clone, Copy)]
struct UniqueSeed {
    allow_payload_null: bool,
    allow_selection_fallback_null: bool,
    in_payload: bool,
    in_selection: bool,
    allow_null: bool,
}

impl<'de> DeserializeSeed<'de> for UniqueSeed {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for UniqueSeed {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value with unique decoded object keys")
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        if self.allow_null {
            Ok(())
        } else {
            Err(serde::de::Error::custom("unexpected-null"))
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let child = UniqueSeed {
            allow_payload_null: self.allow_payload_null,
            allow_selection_fallback_null: self.allow_selection_fallback_null,
            in_payload: self.in_payload,
            in_selection: false,
            allow_null: self.in_payload,
        };
        while seq.next_element_seed(child)?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let child_in_payload = self.in_payload || (self.allow_payload_null && key == "payload");
            let child_allow_null = child_in_payload
                || (self.allow_selection_fallback_null
                    && self.in_selection
                    && key == "fallback_rule_ref");
            let child_in_selection = !child_in_payload && key == "selection";
            if !seen.insert(key) {
                return Err(serde::de::Error::custom("duplicate-key"));
            }
            map.next_value_seed(UniqueSeed {
                allow_payload_null: self.allow_payload_null,
                allow_selection_fallback_null: self.allow_selection_fallback_null,
                in_payload: child_in_payload,
                in_selection: child_in_selection,
                allow_null: child_allow_null,
            })?;
        }
        Ok(())
    }
}

fn bounded(value: &str, max_chars: usize) -> bool {
    value.chars().count() <= max_chars
}

fn is_request_id(value: &str) -> bool {
    value.strip_prefix("req-").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn is_dotted_capability_id(value: &str) -> bool {
    value.contains('.') && is_capability_id(value)
}

fn is_symbol_ref(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 192
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn is_watch_ident(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.split('.').all(|segment| {
            let bytes = segment.as_bytes();
            !bytes.is_empty()
                && bytes[0].is_ascii_lowercase()
                && bytes.iter().all(|&b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                })
        })
}

fn is_non_control(value: &str, max_chars: usize) -> bool {
    !value.is_empty() && bounded(value, max_chars) && !value.chars().any(char::is_control)
}

fn is_fact_key(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let last = chars.clone().next_back().unwrap_or(first);
    !first.is_whitespace()
        && !last.is_whitespace()
        && bounded(value, 256)
        && !value
            .chars()
            .any(|c| matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}'))
}

/// Exact matcher for `$defs.Source.properties.path` in v0.6.4 lint evidence.
fn is_lint_source_path(value: &str) -> bool {
    if value.is_empty() || value.len() > 512 || value.starts_with('/') {
        return false;
    }
    value.split('/').all(|segment| {
        let bytes = segment.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 64
            && segment != "."
            && segment != ".."
            && !segment.ends_with('.')
            && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_')
            && bytes.iter().all(|&b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
    })
}

fn identity_valid(identity: &AdapterIdentity) -> bool {
    scopes::is_token(&identity.id)
        && contract_version(&identity.version)
        && is_sha256_digest(&identity.digest)
}

fn unique_items<T: Ord>(values: &[T], min: usize, max: usize) -> bool {
    if values.len() < min || values.len() > max {
        return false;
    }
    let mut seen = BTreeSet::new();
    values.iter().all(|v| seen.insert(v))
}

fn unique_tokens(values: &[String], min: usize, max: usize) -> bool {
    unique_items(values, min, max) && values.iter().all(|v| lint_wire::token(v))
}

fn state_token(state: &lint_wire::State<String>) -> bool {
    state.known().is_none_or(|v| lint_wire::token(v))
}

fn state_u64(state: &lint_wire::State<u64>) -> bool {
    state.known().is_none_or(|&n| n <= 10_000_000)
}

fn valid_lint_pins(pins: &lint_wire::Pins) -> bool {
    state_token(&pins.model)
        && state_token(&pins.ir)
        && state_token(&pins.observed)
        && state_token(&pins.revision)
        && state_token(&pins.profile)
        && state_token(&pins.capabilities)
}

fn valid_lint_evidence(ev: &lint_wire::Evidence, protocol_version: &str) -> bool {
    let source_path_ok: fn(&str) -> bool = match (
        ev.schema_version.as_str(),
        ev.identity.as_str(),
        protocol_version,
    ) {
        ("lekalo/ai-lint-evidence/v0.6.4", "dev.lekalo.ai-lint-evidence@0.6.4", _) => {
            is_lint_source_path
        }
        (
            "lekalo/ai-lint-evidence/v1.3.2",
            "dev.lekalo.ai-lint-evidence@1.3.2",
            SOURCE_PATH_VERSION,
        ) => scopes::is_read_path,
        _ => return false,
    };
    let producer = &ev.producer;
    lint_wire::token(&ev.target)
        && unique_tokens(&ev.scope, 0, 10_000)
        && lint_wire::token(&producer.id)
        && lint_wire::token(&producer.version)
        && is_sha256_digest(&producer.artifact_digest)
        && lint_wire::token(&producer.tool)
        && state_token(&producer.compiler)
        && state_token(&producer.framework)
        && lint_wire::token(&producer.recipe)
        && valid_lint_pins(&ev.pins)
        && is_sha256_digest(&ev.input_manifest_digest)
        && ev.sources.len() <= 10_000
        && ev.sources.iter().all(|s| {
            lint_wire::token(&s.id)
                && source_path_ok(&s.path)
                && is_sha256_digest(&s.fingerprint)
                && s.bytes <= 8_388_608
        })
        && ev.locations.len() <= 32
        && (0..ev.locations.len()).all(|i| !ev.locations[i + 1..].contains(&ev.locations[i]))
        && ev.locations.iter().all(|span| {
            lint_wire::token(&span.id)
                && lint_wire::token(&span.source)
                && span.start <= 8_388_608
                && span.end <= 8_388_608
                && (1..=8_388_608).contains(&span.line)
                && (1..=8_388_608).contains(&span.column)
                && (1..=8_388_608).contains(&span.end_line)
                && (1..=8_388_608).contains(&span.end_column)
        })
        && ev.coverage.len() <= 10_000
        && ev.coverage.iter().all(|cov| {
            lint_wire::token(&cov.rule)
                && lint_wire::token(&cov.target)
                && lint_wire::token(&cov.scope)
                && state_u64(&cov.eligible)
                && state_u64(&cov.examined)
                && unique_tokens(&cov.limitations, 0, 10_000)
        })
        && ev.records.len() <= 10_000
        && ev.records.iter().all(|rec| {
            lint_wire::token(&rec.id)
                && lint_wire::token(&rec.subject)
                && state_token(&rec.semantic_symbol)
                && state_token(&rec.operation)
                && state_token(&rec.resource)
                && state_token(&rec.field)
                && lint_wire::token(&rec.native_id)
                && state_token(&rec.value)
                && state_token(&rec.key)
                && rec.candidates.len() <= 32
                && rec.candidates.iter().all(|c| lint_wire::token(&c.identity))
                && rec.activation.len() <= 32
                && rec.activation.iter().all(|step| {
                    lint_wire::token(&step.identity)
                        && unique_tokens(&step.locations, 0, 32)
                        && unique_tokens(&step.guards, 0, 32)
                })
                && unique_tokens(&rec.locations, 0, 32)
                && unique_tokens(&rec.guards, 0, 32)
        })
        && unique_tokens(&ev.limitations, 0, 10_000)
}

fn valid_compiler_runtime(cr: &CompilerRuntime) -> bool {
    cr.schema_version == "lekalo/compiler-runtime/v1.3.1"
        && scopes::is_token(&cr.kind)
        && !cr.version.is_empty()
        && cr.version.len() <= 64
        && cr
            .version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
        && scopes::is_token(&cr.platform)
        && is_sha256_digest(&cr.digest)
        && is_sha256_digest(&cr.libraries_digest)
}

fn valid_native_symbol(symbol: &NativeSymbol, protocol_version: &str) -> bool {
    let path_ok = if protocol_version == SOURCE_PATH_VERSION {
        scopes::is_read_path(&symbol.path)
    } else {
        scopes::is_logical_path(&symbol.path)
    };
    is_non_control(&symbol.native, 256)
        && is_non_control(&symbol.qualified_name, 256)
        && !symbol.family.is_empty()
        && bounded(&symbol.family, 128)
        && symbol.family.split('+').all(|word| {
            matches!(
                word,
                "class"
                    | "interface"
                    | "enum"
                    | "type-alias"
                    | "function"
                    | "method"
                    | "variable"
                    | "property"
                    | "module"
                    | "symbol"
            )
        })
        && path_ok
        && (1..=1_000_000).contains(&symbol.line)
        && (1..=1_000_000).contains(&symbol.end_line)
        && matches!(symbol.slot.as_str(), "static" | "instance")
        && symbol
            .member_of
            .as_deref()
            .is_none_or(|m| is_non_control(m, 256))
        && symbol.signature.as_deref().is_none_or(is_sha256_digest)
}

fn valid_http_route(route: &HttpRouteEvidence) -> bool {
    scopes::is_token(&route.provider)
        && is_non_control(&route.rules_revision, 64)
        && is_sha256_digest(&route.policy_digest)
        && METHODS.contains(&route.method.as_str())
        && route.path.starts_with('/')
        && is_non_control(&route.path, 2048)
        && is_non_control(&route.application_native, 256)
        && is_non_control(&route.handler_native, 256)
        && route
            .operation_id
            .as_deref()
            .is_none_or(|id| is_non_control(id, 256))
        && scopes::is_logical_path(&route.registration_path)
        && (1..=1_000_000).contains(&route.registration_line)
        && (1..=64).contains(&route.sources.len())
        && route
            .sources
            .iter()
            .all(|s| scopes::is_logical_path(&s.path) && is_sha256_digest(&s.source_digest))
        && matches!(
            route.confidence.as_str(),
            "exact" | "high" | "medium" | "low" | "unknown"
        )
}

pub(super) fn valid_request(bytes: &[u8], request: &RequestEnvelope) -> bool {
    let ver = request.protocol_version.as_str();
    if !matches!(
        ver,
        EXEC_VERSION
            | NATIVE_SCAN_VERSION
            | HTTP_SCAN_VERSION
            | SOURCE_PATH_VERSION
            | EVIDENCE_SCAN_VERSION
    ) {
        return false;
    }
    if !has_unique_keys(bytes, false, false) {
        return false;
    }
    if request.protocol != PROTOCOL_TOKEN
        || !is_request_id(&request.request_id)
        || request.project_root != "."
        || request
            .ir_path
            .as_deref()
            .is_some_and(|p| !scopes::is_logical_path(p))
        || request
            .target
            .as_deref()
            .is_some_and(|t| !scopes::is_token(t))
        || request
            .profile
            .as_deref()
            .is_some_and(|p| !scopes::is_token(p))
        || request.plan_id.as_deref().is_some_and(|id| !is_plan_id(id))
        || request
            .profile_digest
            .as_deref()
            .is_some_and(|d| !is_sha256_digest(d))
    {
        return false;
    }
    if request.limits.is_some_and(|limits| {
        !limits
            .timeout_ms
            .is_some_and(|v| (1..=3_600_000).contains(&v))
            || !limits
                .max_output_bytes
                .is_some_and(|v| (1..=1_073_741_824).contains(&v))
    }) {
        return false;
    }
    if request.profile_capabilities.as_ref().is_some_and(|caps| {
        !unique_items(caps, 0, 64) || !caps.iter().all(|c| is_dotted_capability_id(&c.id))
    }) {
        return false;
    }
    if let Some(native) = &request.native_request {
        if native.changes.files.len() > 1024
            || !native.changes.files.iter().all(|f| {
                scopes::is_logical_path(&f.path)
                    && f.before_digest.as_deref().is_none_or(is_sha256_digest)
                    && f.after_digest.as_deref().is_none_or(is_sha256_digest)
            })
            || !unique_items(&native.changes.symbols, 0, 1024)
            || !native.changes.symbols.iter().all(|s| is_symbol_ref(s))
            || !is_sha256_digest(&native.input_manifest_digest)
            || !is_sha256_digest(&native.tool_catalog_digest)
            || !is_sha256_digest(&native.capability_snapshot_digest)
        {
            return false;
        }
        for content_ref in std::iter::once(&native.scan_ref)
            .chain(std::iter::once(&native.execution_policy_ref))
            .chain(native.observed_ref.iter())
        {
            if !is_sha256_digest(&content_ref.digest)
                || content_ref
                    .revision
                    .as_deref()
                    .is_some_and(|r| r.is_empty() || !bounded(r, 128))
                || content_ref
                    .adapter
                    .as_deref()
                    .is_some_and(|a| !scopes::is_token(a))
            {
                return false;
            }
        }
    }
    if request.operation == Operation::Lint {
        let Some(lint) = &request.lint_request else {
            return false;
        };
        let path_ok = if ver == SOURCE_PATH_VERSION {
            scopes::is_read_path
        } else {
            scopes::is_logical_path
        };
        if request.target.is_none()
            || request.ir_path.is_some()
            || request.profile.is_some()
            || request.profile_digest.is_some()
            || request.profile_capabilities.is_some()
            || request.native_request.is_some()
            || request.dry_run.is_some()
            || request.plan_id.is_some()
            || !unique_tokens(&lint.scope, 1, 10_000)
            || !valid_lint_pins(&lint.pins)
            || lint.bindings.len() > 10_000
            || !lint.bindings.iter().all(|b| {
                path_ok(&b.path)
                    && lint_wire::token(&b.native_id)
                    && lint_wire::token(&b.symbol)
                    && matches!(b.kind.as_str(), "command" | "entity")
                    && is_sha256_digest(&b.fingerprint)
            })
            || !unique_items(&lint.files, 0, 4096)
            || !lint.files.iter().all(|p| path_ok(p))
        {
            return false;
        }
    } else if request.lint_request.is_some() {
        return false;
    }
    if let Some(watch) = &request.watch_request {
        let scope_ok = match watch.scope.as_str() {
            "module" => watch.module.as_deref().is_some_and(is_watch_ident),
            "global" => watch.module.is_none() && watch.symbols.is_empty(),
            _ => false,
        };
        if !scope_ok
            || !matches!(request.operation, Operation::Scan | Operation::Validate)
            || request.target.is_none()
            || request.ir_path.is_none()
            || !is_sha256_digest(&watch.source_revision)
            || !matches!(
                (
                    watch.pins.model_version.as_str(),
                    watch.pins.ir_version.as_str()
                ),
                ("0.2.16", "0.2.16") | ("0.8.0", "0.8.0")
            )
            || !is_sha256_digest(&watch.pins.ir_digest)
            || !unique_items(&watch.symbols, 0, 4096)
            || !watch.symbols.iter().all(|s| is_watch_ident(s))
            || !unique_items(&watch.changed_paths, 0, 4096)
            || !watch
                .changed_paths
                .iter()
                .all(|p| scopes::is_logical_path(p))
        {
            return false;
        }
    }
    true
}

pub(super) fn valid_response(bytes: &[u8], response: &ResponseEnvelope) -> bool {
    let ver = response.protocol_version.as_str();
    if !matches!(
        ver,
        EXEC_VERSION
            | NATIVE_SCAN_VERSION
            | HTTP_SCAN_VERSION
            | SOURCE_PATH_VERSION
            | EVIDENCE_SCAN_VERSION
    ) {
        return false;
    }
    if !has_unique_keys(bytes, ver == EVIDENCE_SCAN_VERSION, true) {
        return false;
    }
    if response.protocol != PROTOCOL_TOKEN || !is_request_id(&response.request_id) {
        return false;
    }
    let ev = &response.evidence;
    if !identity_valid(&ev.adapter)
        || ev.plan_id.as_deref().is_some_and(|id| !is_plan_id(id))
        || ev
            .watch_digest
            .as_deref()
            .is_some_and(|d| !is_sha256_digest(d))
        || ev
            .scan_profile_digest
            .as_deref()
            .is_some_and(|d| !is_sha256_digest(d))
    {
        return false;
    }
    if ev.compiler_runtime.as_ref().is_some_and(|cr| {
        !matches!(ver, SOURCE_PATH_VERSION | EVIDENCE_SCAN_VERSION) || !valid_compiler_runtime(cr)
    }) {
        return false;
    }
    if let Some(rows) = &ev.native_uncertainty {
        let allow_framework = matches!(ver, HTTP_SCAN_VERSION | EVIDENCE_SCAN_VERSION);
        let path_ok = if ver == SOURCE_PATH_VERSION {
            scopes::is_read_path
        } else {
            scopes::is_logical_path
        };
        if ver == EXEC_VERSION
            || rows.len() > 4096
            || !rows.iter().all(|r| {
                path_ok(&r.path)
                    && (r.kind == "any-surface" || (allow_framework && r.kind == "framework-route"))
                    && is_non_control(&r.detail, 64)
                    && r.line.is_none_or(|l| (1..=1_000_000).contains(&l))
                    && is_sha256_digest(&r.source_digest)
            })
        {
            return false;
        }
    }
    if let Some(c) = &response.capabilities {
        let read_scope_ok = if ver == SOURCE_PATH_VERSION {
            scopes::is_read_scope
        } else {
            scopes::is_scope
        };
        if !identity_valid(&c.adapter)
            || !unique_items(&c.protocol_versions, 1, 8)
            || !c.protocol_versions.iter().all(|v| contract_version(v))
            || !unique_items(&c.operations, 1, 10)
            || !unique_items(&c.transports, 1, 2)
            || !unique_items(&c.targets, 0, 64)
            || !c.targets.iter().all(|t| scopes::is_token(t))
            || !unique_items(&c.profiles, 0, 64)
            || !c.profiles.iter().all(|p| scopes::is_token(p))
            || !unique_items(&c.read_scopes, 0, 64)
            || !c.read_scopes.iter().all(|s| read_scope_ok(s))
            || !unique_items(&c.write_scopes, 0, 64)
            || !c.write_scopes.iter().all(|s| scopes::is_scope(s))
            || !unique_items(&c.ir_versions, 0, 8)
            || !c.ir_versions.iter().all(|v| contract_version(v))
            || c.capabilities.len() > 64
            || !c.capabilities.keys().all(|k| is_dotted_capability_id(k))
            || c.constraints.as_ref().is_some_and(|cs| {
                (cs.max_entries.is_none() && cs.max_writes.is_none())
                    || cs
                        .max_entries
                        .is_some_and(|v| !(1..=1_073_741_824).contains(&v))
                    || cs
                        .max_writes
                        .is_some_and(|v| !(1..=1_073_741_824).contains(&v))
            })
            || c.watch.as_ref().is_some_and(|w| {
                !w.selection
                    || !unique_items(&w.model_versions, 1, 2)
                    || !w
                        .model_versions
                        .iter()
                        .all(|v| matches!(v.as_str(), "0.2.16" | "0.8.0"))
            })
        {
            return false;
        }
    }
    if response.writes.as_ref().is_some_and(|writes| {
        writes.len() > 10_000
            || !writes.iter().all(|w| {
                scopes::is_logical_path(&w.path) && w.sha256.as_deref().is_none_or(is_sha256_digest)
            })
    }) {
        return false;
    }
    if response.progress.as_ref().is_some_and(|progress| {
        progress.len() > 256
            || !progress.iter().all(|s| {
                bounded(&s.step, 128) && s.detail.as_deref().is_none_or(|d| bounded(d, 128))
            })
    }) {
        return false;
    }
    if response.error.as_ref().is_some_and(|err| {
        err.code.is_empty()
            || !bounded(&err.code, 128)
            || err.message.is_empty()
            || !bounded(&err.message, 256)
            || err
                .detail
                .as_ref()
                .is_some_and(|ds| ds.len() > 16 || ds.iter().any(|d| !bounded(d, 128)))
    }) {
        return false;
    }
    let is_scan_ok = response.operation == Operation::Scan && response.status == ResponseStatus::Ok;
    if let Some(result) = &response.result {
        if let Some(entries) = &result.entries {
            let entry_path_ok = if ver == SOURCE_PATH_VERSION {
                scopes::is_read_path
            } else {
                scopes::is_logical_path
            };
            let max_refs = if ver == EXEC_VERSION { 8 } else { 256 };
            let max_detail = if response.operation == Operation::Scan {
                2048
            } else {
                128
            };
            if entries.len() > 10_000 {
                return false;
            }
            for entry in entries {
                if !entry_path_ok(&entry.path)
                    || !bounded(&entry.kind, 128)
                    || entry
                        .detail
                        .as_deref()
                        .is_some_and(|d| !bounded(d, max_detail))
                {
                    return false;
                }
                if entry.evidence.as_ref().is_some_and(|entry_ev| {
                    entry_ev
                        .signature
                        .as_deref()
                        .is_some_and(|s| !is_sha256_digest(s))
                        || entry_ev.references.len() > max_refs
                        || !entry_ev.references.iter().all(|r| is_symbol_ref(&r.target))
                        || entry_ev
                            .source_digest
                            .as_deref()
                            .is_some_and(|d| !is_sha256_digest(d))
                        || entry_ev.native_symbols.as_ref().is_some_and(|symbols| {
                            ver == EXEC_VERSION
                                || symbols.is_empty()
                                || symbols.len() > 256
                                || !symbols.iter().all(|s| valid_native_symbol(s, ver))
                        })
                        || entry_ev.http_routes.as_ref().is_some_and(|routes| {
                            ver != HTTP_SCAN_VERSION
                                || !is_scan_ok
                                || routes.is_empty()
                                || routes.len() > 64
                                || !routes.iter().all(valid_http_route)
                        })
                }) {
                    return false;
                }
            }
        }
        if result.findings.as_ref().is_some_and(|findings| {
            findings.len() > 10_000
                || !findings.iter().all(|f| {
                    scopes::is_logical_path(&f.path)
                        && bounded(&f.code, 128)
                        && f.detail.as_deref().is_none_or(|d| bounded(d, 128))
                })
        }) || result.bindings.as_ref().is_some_and(|bindings| {
            bindings.len() > 4096
                || !bindings.iter().all(|b| {
                    scopes::is_token(&b.module)
                        && scopes::is_token(&b.target)
                        && scopes::is_token(&b.profile)
                })
        }) || result.native_plan.as_ref().is_some_and(|native_plan| {
            !is_sha256_digest(&native_plan.digest)
                || native_plan.commands.is_some_and(|n| n > 128)
                || native_plan.packages.is_some_and(|n| n > 1024)
                || native_plan.plan.as_ref().is_some_and(|plan| {
                    plan.schema_version != crate::native_gate::PLAN_SCHEMA_VERSION
                        || plan.kind != "native-plan"
                })
        }) || result
            .lint_evidence
            .as_ref()
            .is_some_and(|lint_ev| !valid_lint_evidence(lint_ev, ver))
            || result.evidence_groups.as_ref().is_some_and(|groups| {
                ver != EVIDENCE_SCAN_VERSION
                    || groups.len() > 16
                    || !groups.iter().all(|g| {
                        scopes::is_token(&g.family)
                            && is_sha256_digest(&g.package_digest)
                            && is_sha256_digest(&g.schema_digest)
                            && matches!(g.coverage, ScanCoverage::Complete | ScanCoverage::Partial)
                            && g.facts.len() <= 2048
                            && g.facts.iter().all(|f| {
                                is_fact_key(&f.subject)
                                    && is_fact_key(&f.key)
                                    && f.references.len() <= 16
                                    && f.references.iter().all(|(role, native)| {
                                        scopes::is_token(role) && is_fact_key(native)
                                    })
                                    && (1..=64).contains(&f.sources.len())
                                    && f.sources.iter().all(|s| {
                                        scopes::is_logical_path(&s.path)
                                            && is_sha256_digest(&s.source_digest)
                                    })
                            })
                    })
            })
        {
            return false;
        }
    }
    // Cross-field allOf rules
    if response.operation == Operation::Lint {
        if response.writes.is_some()
            || response.capabilities.is_some()
            || response.progress.is_some()
        {
            return false;
        }
        if response.status == ResponseStatus::Ok {
            let Some(result) = &response.result else {
                return false;
            };
            if result.lint_evidence.is_none()
                || result.ok.is_some()
                || result.truncated.is_some()
                || result.entries.is_some()
                || result.findings.is_some()
                || result.bindings.is_some()
                || result.native_plan.is_some()
            {
                return false;
            }
        } else if response.error.is_none() || response.result.is_some() {
            return false;
        }
    } else if response
        .result
        .as_ref()
        .is_some_and(|r| r.lint_evidence.is_some())
    {
        return false;
    }

    if is_scan_ok {
        if ev.scan_profile_digest.is_none() {
            return false;
        }
        let Some(entries) = response.result.as_ref().and_then(|r| r.entries.as_ref()) else {
            return false;
        };
        if !entries.iter().all(|e| {
            e.evidence
                .as_ref()
                .is_some_and(|x| x.source_digest.is_some())
        }) {
            return false;
        }
        if ver != EXEC_VERSION
            && (ev.native_uncertainty.is_none()
                || !entries.iter().all(|e| {
                    e.evidence
                        .as_ref()
                        .is_some_and(|x| x.native_symbols.as_ref().is_some_and(|s| !s.is_empty()))
                }))
        {
            return false;
        }
        if ver == EVIDENCE_SCAN_VERSION {
            let Some(result) = response.result.as_ref() else {
                return false;
            };
            let Some(groups) = result.evidence_groups.as_ref() else {
                return false;
            };
            if result.truncated == Some(true)
                && !groups.iter().all(|g| g.coverage == ScanCoverage::Partial)
            {
                return false;
            }
        }
    } else if ev.scan_profile_digest.is_some()
        || ev.native_uncertainty.is_some()
        || response
            .result
            .as_ref()
            .and_then(|r| r.entries.as_ref())
            .is_some_and(|entries| {
                entries.iter().any(|e| {
                    e.evidence.as_ref().is_some_and(|x| {
                        x.source_digest.is_some()
                            || x.native_symbols.is_some()
                            || x.http_routes.is_some()
                    })
                })
            })
        || response
            .result
            .as_ref()
            .is_some_and(|r| r.evidence_groups.is_some())
    {
        return false;
    }

    if response.operation == Operation::PlanNative && response.status == ResponseStatus::Ok {
        let has_plan = response
            .result
            .as_ref()
            .and_then(|r| r.native_plan.as_ref())
            .is_some_and(|np| np.plan.is_some());
        if !has_plan {
            return false;
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonschema::{Draft, Retrieve, Uri, Validator};
    use serde_json::{json, Value};
    use std::path::Path;

    struct EmbeddedOnly;
    impl Retrieve for EmbeddedOnly {
        fn retrieve(
            &self,
            _uri: &Uri<String>,
        ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
            Err("external schema retrieval is forbidden".into())
        }
    }

    fn compile(schema: &Value) -> Result<Validator, ()> {
        jsonschema::options()
            .with_draft(Draft::Draft202012)
            .with_retriever(EmbeddedOnly)
            .build(schema)
            .map_err(|_| ())
    }

    fn load_schema(version: &str) -> Validator {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../contracts/target-protocol.schema.v{version}.json"
        ));
        let schema: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("schema file")).expect("json");
        compile(&schema).expect("valid schema")
    }

    #[test]
    fn references_are_embedded_only_and_malformed_schemas_refuse() {
        for value in [
            json!({"$ref":"https://example.invalid/native.json"}),
            json!({"$ref":"file:///native.json"}),
            json!({"type":"not-a-type"}),
        ] {
            assert!(compile(&value).is_err());
        }
    }

    #[test]
    fn complete_native_plans_bind_digest_summary_and_envelope_identity() {
        let plan = crate::native_gate::validate_plan(include_bytes!(
            "../../../../tests/fixtures/node-native-gates/protocol/plan.golden.json"
        ))
        .unwrap();
        let response = json!({"protocol":"lekalo.target/v1", "protocol_version":"0.9.1", "operation":"plan-native", "status":"ok", "request_id":format!("req-{}","0".repeat(64)),
            "evidence":{"adapter":plan.adapter}, "result":{"native_plan":{"kind":"native-plan","digest":plan.plan_digest,"commands":plan.commands.len(),"packages":plan.workspace.packages.len(),"plan":plan}}});
        let encode = |value: &Value| serde_json::to_vec(value).unwrap();
        assert!(super::super::wire::decode_response(&encode(&response)).is_ok());
        let mut missing = response.clone();
        missing["result"]["native_plan"]
            .as_object_mut()
            .unwrap()
            .remove("plan");
        assert!(super::super::wire::decode_response(&encode(&missing)).is_err());
        let mut stale = response.clone();
        stale["result"]["native_plan"]["plan"]["planner_version"] = json!("0.4.1");
        assert!(super::super::wire::decode_response(&encode(&stale)).is_err());
        let mut summary = response.clone();
        summary["result"]["native_plan"]["commands"] = json!(0);
        assert!(super::super::wire::decode_response(&encode(&summary)).is_err());
        let mut identity = response.clone();
        let mut foreign = plan.clone();
        foreign.adapter.version = "99.0.0".into();
        foreign.plan_digest = crate::native_gate::plan_digest(&foreign);
        identity["result"]["native_plan"]["digest"] = json!(foreign.plan_digest);
        identity["result"]["native_plan"]["plan"] = serde_json::to_value(foreign).unwrap();
        assert!(super::super::wire::decode_response(&encode(&identity)).is_err());
        let mut predecessor = response.clone();
        predecessor["protocol_version"] = json!("0.9.0");
        assert!(super::super::wire::decode_response(&encode(&predecessor)).is_err());
        let raw = serde_json::to_string(&response).unwrap();
        let key = format!("\"planner_version\":\"{}\"", plan.planner_version);
        let duplicate = raw.replace(
            &key,
            &format!(
                "{key},\"planner_versio\\u006e\":\"{}\"",
                plan.planner_version
            ),
        );
        assert_ne!(raw, duplicate);
        assert!(super::super::wire::decode_response(duplicate.as_bytes()).is_err());
    }

    #[test]
    fn typed_admission_matches_published_target_protocol_schemas() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let req_id = format!("req-{}", "0".repeat(64));
        for version in [
            EXEC_VERSION,
            NATIVE_SCAN_VERSION,
            HTTP_SCAN_VERSION,
            SOURCE_PATH_VERSION,
            EVIDENCE_SCAN_VERSION,
        ] {
            let validator = load_schema(version);
            let describe_req = json!({
                "protocol": PROTOCOL_TOKEN,
                "protocol_version": version,
                "operation": "describe",
                "request_id": req_id,
                "project_root": "."
            });
            let bytes = serde_json::to_vec(&describe_req).unwrap();
            let parsed_req: RequestEnvelope = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                valid_request(&bytes, &parsed_req),
                validator.is_valid(&describe_req),
                "v{version} valid describe request"
            );
            assert!(valid_request(&bytes, &parsed_req));

            let mut bad_cap = describe_req.clone();
            bad_cap["operation"] = json!("validate");
            bad_cap["ir_path"] = json!(".lekalo/ir/app.json");
            bad_cap["profile"] = json!("default");
            bad_cap["profile_digest"] = json!(digest);
            bad_cap["profile_capabilities"] = json!([{"id": "nodot", "support": "full"}]);
            let bad_bytes = serde_json::to_vec(&bad_cap).unwrap();
            let bad_parsed: RequestEnvelope = serde_json::from_slice(&bad_bytes).unwrap();
            assert_eq!(
                valid_request(&bad_bytes, &bad_parsed),
                validator.is_valid(&bad_cap),
                "v{version} capability without dot"
            );
            assert!(!valid_request(&bad_bytes, &bad_parsed));

            let describe_resp = json!({
                "protocol": PROTOCOL_TOKEN,
                "protocol_version": version,
                "operation": "describe",
                "request_id": req_id,
                "status": "ok",
                "evidence": {"adapter": {"id": "example", "version": "1.0.0", "digest": digest}},
                "capabilities": {
                    "adapter": {"id": "example", "version": "1.0.0", "digest": digest},
                    "protocol_versions": [version],
                    "operations": ["describe", "scan"],
                    "transports": ["stdin"],
                    "read_scopes": ["src/**"],
                    "write_scopes": [".lekalo/generated/**"]
                }
            });
            let resp_bytes = serde_json::to_vec(&describe_resp).unwrap();
            let parsed_resp: ResponseEnvelope = serde_json::from_slice(&resp_bytes).unwrap();
            assert_eq!(
                valid_response(&resp_bytes, &parsed_resp),
                validator.is_valid(&describe_resp),
                "v{version} valid describe response"
            );
            assert!(valid_response(&resp_bytes, &parsed_resp));

            // Null constraints must be refused in all versions.
            let mut null_constraints = describe_resp.clone();
            null_constraints["capabilities"]["constraints"] = Value::Null;
            let nc_bytes = serde_json::to_vec(&null_constraints).unwrap();
            let nc_parsed: ResponseEnvelope = serde_json::from_slice(&nc_bytes).unwrap();
            assert_eq!(
                valid_response(&nc_bytes, &nc_parsed),
                validator.is_valid(&null_constraints),
                "v{version} null constraints"
            );
            assert!(!valid_response(&nc_bytes, &nc_parsed));

            // Uppercase read_scope is valid only on 1.3.1.
            let mut mixed_scope = describe_resp.clone();
            mixed_scope["capabilities"]["read_scopes"] = json!(["Src/**"]);
            let ms_bytes = serde_json::to_vec(&mixed_scope).unwrap();
            let ms_parsed: ResponseEnvelope = serde_json::from_slice(&ms_bytes).unwrap();
            assert_eq!(
                valid_response(&ms_bytes, &ms_parsed),
                validator.is_valid(&mixed_scope),
                "v{version} mixed-case read_scope"
            );
            assert_eq!(
                valid_response(&ms_bytes, &ms_parsed),
                version == SOURCE_PATH_VERSION
            );

            // compiler_runtime is valid only on 1.3.1 and 1.4.0.
            let mut with_rt = describe_resp.clone();
            with_rt["evidence"]["compiler_runtime"] = json!({
                "schema_version": "lekalo/compiler-runtime/v1.3.1",
                "kind": "rustc",
                "version": "1.86.0",
                "platform": "linux-x86-64",
                "digest": digest,
                "libraries_digest": digest
            });
            let rt_bytes = serde_json::to_vec(&with_rt).unwrap();
            let rt_parsed: ResponseEnvelope = serde_json::from_slice(&rt_bytes).unwrap();
            assert_eq!(
                valid_response(&rt_bytes, &rt_parsed),
                validator.is_valid(&with_rt),
                "v{version} compiler_runtime"
            );
            assert_eq!(
                valid_response(&rt_bytes, &rt_parsed),
                matches!(version, SOURCE_PATH_VERSION | EVIDENCE_SCAN_VERSION)
            );
        }
    }
}
