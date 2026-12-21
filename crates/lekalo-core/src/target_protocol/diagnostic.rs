//! The target protocol → diagnostic wire adapter (issue #27).
//!
//! Maps every closed [`TargetFailure`] variant onto its registered rule
//! with typed bounded data. The status — and therefore the exit class —
//! lives here and nowhere else; every echoed token passes the bounded-token
//! invariant, and no raw operating-system text, host data, or child output
//! enters a diagnostic item.

use crate::diagnostics::normalize::build;
use crate::diagnostics::types::token_value;
use crate::diagnostics::DataObject;
use crate::result::{DomainResult, Status};

use super::TargetFailure;

/// Build one wire diagnostic for a target rule.
fn one(id: &str, data: DataObject) -> crate::diagnostics::Diagnostic {
    build(id, None, None, data).expect("target rules are registered and active")
}

// Opaque correlation subjects retain machine meaning without publishing
// provider-controlled paths, credentials, codes or log text.
fn subject(raw: &str) -> crate::diagnostics::types::DataValue {
    token_value(&format!(
        "subject-{}",
        super::plan::sha256_hex(raw.as_bytes())
    ))
}

/// Whether a `target.scope-violation` detail comes from a host-walked
/// project-relative snapshot path (safe to project into `diagnostic.source`)
/// rather than an untrusted adapter-supplied scope string.
fn is_host_snapshot_scope_detail(detail: &str) -> bool {
    matches!(
        detail,
        "unverifiable-scope-segment"
            | "unverifiable-scope-symlink"
            | "unverifiable-scope-special"
            | "unverifiable-scope-case"
            | "unverifiable-scope-entry"
    )
}

/// Bound and sanitize one host-observed logical path for `diagnostic.source`.
fn bounded_host_logical_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.starts_with('/') || raw.starts_with('\\') {
        return None;
    }
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.len() <= 512 {
        return Some(cleaned);
    }
    let mut end = 512;
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    Some(cleaned[..end].to_owned())
}

/// Bounded information from a scan error. File paths come from the host snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScanContext {
    File {
        reason: &'static str,
        path: String,
        line: u32,
        range: Option<crate::diagnostics::Range>,
    },
    Bytes {
        found: u64,
        limit: u64,
    },
}

pub(super) fn scan_context(
    operation: super::wire::Operation,
    error: &super::wire::OperationError,
    snapshot: Option<(&super::plan::Snapshot, &crate::project_fs::Fs)>,
) -> Vec<ScanContext> {
    if operation != super::wire::Operation::Scan {
        return Vec::new();
    }
    let Some(details) = &error.detail else {
        return Vec::new();
    };
    let Some((snapshot, fs)) = snapshot else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for row in details.iter().take(8) {
        let mut parts = row.split(':');
        let (Some(kind), Some(value), Some(number), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if (kind == "bytes" && error.code == "outcome-failed-scan-source-budget")
            || (matches!(kind, "bytes" | "bound")
                && matches!(
                    error.code.as_str(),
                    "outcome-partial-native-inventory-bound"
                        | "outcome-failed-scan-inventory-bound"
                ))
        {
            if let (Ok(found), Ok(limit)) = (value.parse::<u64>(), number.parse::<u64>()) {
                if found > limit && found <= 64 * 1024 * 1024 {
                    result.push(ScanContext::Bytes { found, limit });
                }
            }
            continue;
        }
        let reason = match kind {
            "scan-unresolved-import" => "scan-unresolved-import",
            "scan-reference-budget" => "scan-reference-budget",
            "scan-compiler-error" => "scan-compiler-error",
            "scan-uncertain-symbol" => "scan-uncertain-symbol",
            "native-inventory-bound" => "native-inventory-bound",
            "scan-inventory-bound" => "scan-inventory-bound",
            _ => continue,
        };
        if !matches!(
            error.code.as_str(),
            "outcome-partial-scan-unresolved-import"
                | "outcome-partial-scan-reference-budget"
                | "outcome-partial-scan-compiler-error"
                | "outcome-partial-scan-uncertain-symbol"
                | "outcome-partial-native-inventory-bound"
                | "outcome-failed-scan-inventory-bound"
        ) {
            continue;
        }
        let (line, span) = number
            .split_once('.')
            .map_or((number, None), |(line, span)| (line, Some(span)));
        let Ok(line) = line.parse::<u32>() else {
            continue;
        };
        if line > 1_000_000 || value.len() != 64 || (span.is_some() && line == 0) {
            continue;
        }
        if let Some((path, digest)) = snapshot.iter().find(|(path, digest)| {
            digest.as_str() != "directory" && super::plan::sha256_hex(path.as_bytes()) == value
        }) {
            let item = ScanContext::File {
                reason,
                path: path.clone(),
                line,
                range: span.and_then(|span| source_range(fs, path, digest, line, span)),
            };
            if !result.contains(&item) {
                result.push(item);
            }
        }
    }
    result
}

/// Resolve the adapter's UTF-16 columns against admitted, digest-checked source.
fn source_range(
    fs: &crate::project_fs::Fs,
    path: &str,
    digest: &str,
    line: u32,
    span: &str,
) -> Option<crate::diagnostics::Range> {
    use crate::diagnostics::{Position, Range};
    let (column, width) = span.split_once('.')?;
    let column = column.parse::<usize>().ok()?.checked_sub(1)?;
    let width = width.parse::<usize>().ok()?;
    if !(1..=128).contains(&width) {
        return None;
    }
    let end = column.checked_add(width)?;
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let bytes = fs
        .read_file_opt(dir, name, super::version::MAX_FILE_BYTES)
        .ok()??;
    if super::plan::sha256_hex(&bytes) != digest {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut lines = text.split_inclusive('\n');
    let mut offset = 0;
    for _ in 1..line {
        offset += lines.next()?.len();
    }
    let text_line = lines.next()?.trim_end_matches(['\r', '\n']);
    let mut units = 0;
    let mut start = None;
    for (index, (byte, ch)) in text_line
        .char_indices()
        .chain(std::iter::once((text_line.len(), '\0')))
        .enumerate()
    {
        let position = Position {
            byte: offset + byte,
            line: line as usize,
            column: index + 1,
        };
        if units == column {
            start = Some(position);
        }
        if units == end {
            return Some(Range {
                start: start?,
                end: position,
            });
        }
        units += ch.len_utf16();
    }
    None
}

fn cause(id: &str, data: DataObject) -> crate::diagnostics::DiagnosticCause {
    let d = one(id, data);
    crate::diagnostics::DiagnosticCause {
        id: d.id,
        code: d.code,
        message_id: d.message_id,
        message: d.message,
        data: d.data,
    }
}

/// The registered rule id and status of one failure.
pub fn rule_for(failure: &TargetFailure) -> (&'static str, Status) {
    match failure {
        TargetFailure::ProtocolUnpublished => (
            "versioning.protocol-unpublished",
            Status::UnsupportedVersion,
        ),
        TargetFailure::RegistryInvalid => ("versioning.registry-invalid", Status::Invalid),
        TargetFailure::RequestInvalid { .. } => ("target.request-invalid", Status::Invalid),
        TargetFailure::HandshakeRequired { .. } => ("target.handshake-required", Status::Invalid),
        TargetFailure::ProtocolMismatch { .. } => ("target.protocol-mismatch", Status::Unsupported),
        TargetFailure::CapabilityUnsupported { .. } => {
            ("target.capability-unsupported", Status::Unsupported)
        }
        TargetFailure::IrUnsupported => ("target.ir-unsupported", Status::Unsupported),
        TargetFailure::ScopeViolation { .. } => ("target.scope-violation", Status::Denied),
        TargetFailure::ProtectedPath { .. } => ("target.protected-path", Status::Denied),
        TargetFailure::DryRunMutation { .. } => ("target.dry-run-mutation", Status::Denied),
        TargetFailure::PlanMismatch { .. } => ("target.plan-mismatch", Status::Invalid),
        TargetFailure::OperationFailed { .. } => ("target.operation-failed", Status::Invalid),
        TargetFailure::ResponseInvalid { .. } => ("target.response-invalid", Status::Unavailable),
        TargetFailure::TransportFailed { .. } => ("target.transport-failed", Status::Unavailable),
        TargetFailure::Timeout => ("target.timeout", Status::Unavailable),
        TargetFailure::Crash { .. } => ("target.crash", Status::Unavailable),
        TargetFailure::OutputLimit { .. } => ("target.output-limit", Status::Unavailable),
        TargetFailure::Cancelled => ("target.cancelled", Status::Unavailable),
        TargetFailure::PermissionEscalated { .. } => {
            ("adapter.permission-escalated", Status::Denied)
        }
        TargetFailure::SecurityRefusal { .. } => ("adapter.security-failure", Status::Denied),
    }
}

impl From<&TargetFailure> for DomainResult {
    fn from(failure: &TargetFailure) -> Self {
        let (id, status) = rule_for(failure);
        let mut data = DataObject::new();
        match failure {
            TargetFailure::ProtocolUnpublished | TargetFailure::RegistryInvalid => {}
            TargetFailure::RequestInvalid { detail } => {
                data.insert("detail".to_owned(), token_value(detail));
            }
            TargetFailure::HandshakeRequired { operation } => {
                data.insert("operation".to_owned(), token_value(operation.as_str()));
            }
            TargetFailure::ProtocolMismatch { detail } => {
                data.insert("detail".to_owned(), token_value(detail.detail()));
            }
            TargetFailure::CapabilityUnsupported { detail } => {
                data.insert("detail".to_owned(), token_value(detail));
            }
            TargetFailure::IrUnsupported => {
                data.insert("detail".to_owned(), token_value("ir-version"));
            }
            TargetFailure::ScopeViolation { path, detail } => {
                if let Some(path) = path {
                    data.insert("path".to_owned(), subject(path));
                }
                data.insert("detail".to_owned(), token_value(detail));
            }
            TargetFailure::ProtectedPath { path, home } => {
                data.insert("path".to_owned(), subject(path));
                data.insert("detail".to_owned(), token_value(home));
            }
            TargetFailure::DryRunMutation { path } => {
                if let Some(path) = path {
                    data.insert("path".to_owned(), subject(path));
                }
            }
            TargetFailure::PlanMismatch { path, detail } => {
                if let Some(path) = path {
                    data.insert("path".to_owned(), subject(path));
                }
                data.insert("detail".to_owned(), token_value(detail));
            }
            TargetFailure::OperationFailed {
                class,
                code,
                partial,
                ..
            } => {
                data.insert("class".to_owned(), token_value(class.as_str()));
                data.insert(
                    "code".to_owned(),
                    token_value(match code.as_str() {
                        "profile-provenance-disposition" => "profile-provenance-disposition",
                        "root-invalid" | "outcome-failed-root-invalid" => "scan-root-invalid",
                        "outcome-failed-compiler" => "scan-compiler-error",
                        "outcome-failed-read-denied" => "scan-read-denied",
                        "outcome-failed-enumeration" => "scan-enumeration",
                        "outcome-failed-scan-failed" => "scan-analysis-failed",
                        "outcome-partial-native-inventory-unrepresentable"
                        | "outcome-unrepresentable" => "unrepresentable-result",
                        "outcome-failed-scan-source-budget" => "scan-source-budget",
                        "outcome-failed-scan-inventory-bound" => "scan-inventory-bound",
                        "outcome-partial-native-inventory-bound" => "scan-inventory-bound",
                        "outcome-partial-scan-unresolved-import" => "scan-unresolved-import",
                        "outcome-partial-scan-reference-budget" => "scan-reference-budget",
                        "outcome-partial-scan-compiler-error" => "scan-compiler-error",
                        "outcome-partial-scan-uncertain-symbol" => "scan-uncertain-symbol",
                        _ if *partial => "adapter-error-partial",
                        _ => "adapter-error",
                    }),
                );
            }
            TargetFailure::ResponseInvalid { detail } => {
                data.insert("detail".to_owned(), token_value(detail.detail()));
            }
            TargetFailure::TransportFailed { detail } => {
                data.insert("detail".to_owned(), token_value(detail));
            }
            TargetFailure::Timeout => {
                data.insert("detail".to_owned(), token_value("deadline"));
            }
            TargetFailure::Crash { .. } => {
                data.insert("detail".to_owned(), token_value("abnormal-exit"));
            }
            TargetFailure::OutputLimit { stream } => {
                data.insert("stream".to_owned(), token_value(stream.as_str()));
            }
            TargetFailure::Cancelled => {
                data.insert("detail".to_owned(), token_value("caller"));
            }
            TargetFailure::PermissionEscalated { member, adapter } => {
                data.insert("adapter".to_owned(), token_value(adapter));
                // The exceeded capability member, spelled on the closed
                // capabilities surface (never scope or path contents).
                data.insert("member".to_owned(), token_value(member));
            }
            TargetFailure::SecurityRefusal { check, detail } => {
                data.insert("check".to_owned(), token_value(check));
                data.insert("class".to_owned(), token_value("security"));
                data.insert("detail".to_owned(), token_value(detail));
            }
        }
        let mut diagnostic = one(id, data);
        if let TargetFailure::ScopeViolation { path, detail } = failure {
            let safe_path = path
                .as_deref()
                .filter(|_| is_host_snapshot_scope_detail(detail))
                .and_then(bounded_host_logical_path);
            if let Some(safe_path) = safe_path {
                diagnostic.source = Some(crate::diagnostics::SourceLocation {
                    path: Some(safe_path),
                    range: None,
                });
            }
        }
        if let TargetFailure::OperationFailed { context, code, .. } = failure {
            if code == "profile-provenance-disposition" {
                diagnostic.causes.push(cause(
                    "target.request-invalid",
                    DataObject::from([(
                        "detail".into(),
                        token_value(
                            "provenance.disposition=public-fixture|user-confirmed|unconfirmed",
                        ),
                    )]),
                ));
            }
            for item in context {
                match item {
                    ScanContext::Bytes { found, limit } => {
                        diagnostic.causes.push(cause(
                            "observed.scan-limit",
                            DataObject::from([
                                (
                                    "found".into(),
                                    crate::diagnostics::types::DataValue::Count(*found),
                                ),
                                (
                                    "limit".into(),
                                    crate::diagnostics::types::DataValue::Count(*limit),
                                ),
                            ]),
                        ));
                    }
                    ScanContext::File {
                        path,
                        reason,
                        line,
                        range,
                    } => {
                        let location = crate::diagnostics::SourceLocation {
                            path: Some(path.clone()),
                            range: *range,
                        };
                        if diagnostic.source.is_none() {
                            diagnostic.source = Some(location.clone());
                        }
                        let mut data = DataObject::from([("detail".into(), token_value(reason))]);
                        if *line > 0 {
                            data.insert("target".into(), token_value(&format!("line-{line}")));
                        }
                        let row = cause("observed.scan-invalid", data);
                        diagnostic
                            .related_locations
                            .push(crate::diagnostics::RelatedLocation {
                                relation: row.id.clone(),
                                message_id: row.message_id.clone(),
                                location,
                            });
                        diagnostic.causes.push(row);
                    }
                }
            }
        }
        let set = DomainResult::from_wire_set(status, vec![diagnostic]);
        match status {
            Status::Invalid => DomainResult::Invalid { diagnostics: set },
            Status::Denied => DomainResult::Denied { diagnostics: set },
            Status::Unavailable => DomainResult::Unavailable { diagnostics: set },
            Status::Unsupported => DomainResult::UnsupportedOperation { diagnostics: set },
            Status::UnsupportedVersion => DomainResult::UnsupportedVersion { diagnostics: set },
            _ => DomainResult::Unavailable { diagnostics: set },
        }
    }
}

impl From<TargetFailure> for DomainResult {
    fn from(failure: TargetFailure) -> Self {
        Self::from(&failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_projects_a_registered_rule_and_status() {
        let cases: Vec<(TargetFailure, &'static str, Status)> = vec![
            (
                TargetFailure::ProtocolMismatch {
                    detail: crate::target_protocol::wire::ProtocolMismatch::Token,
                },
                "target.protocol-mismatch",
                Status::Unsupported,
            ),
            (
                TargetFailure::Timeout,
                "target.timeout",
                Status::Unavailable,
            ),
            (
                TargetFailure::ProtectedPath {
                    path: "lekalo/project.yaml".to_owned(),
                    home: "lekalo-model",
                },
                "target.protected-path",
                Status::Denied,
            ),
            (
                TargetFailure::RequestInvalid { detail: "dry-run" },
                "target.request-invalid",
                Status::Invalid,
            ),
        ];
        for (failure, id, status) in cases {
            assert_eq!(failure.rule(), (id, status));
            let result = DomainResult::from(failure);
            assert_eq!(result.status(), status);
        }
    }

    #[test]
    fn unpublished_protocol_keeps_the_version_specific_result() {
        let failure = TargetFailure::ProtocolUnpublished;
        assert_eq!(
            failure.rule(),
            (
                "versioning.protocol-unpublished",
                Status::UnsupportedVersion
            )
        );
        let result = DomainResult::from(failure);
        let envelope: serde_json::Value = serde_json::from_str(&result.to_json_string()).unwrap();
        assert_eq!(result.status(), Status::UnsupportedVersion);
        assert_eq!(result.exit_code(), 5);
        assert!(result.writes_stderr());
        assert_eq!(envelope["status"], "unsupported-version");
        assert_eq!(
            envelope["reasonCodes"],
            serde_json::json!(["versioning.protocol-unpublished"])
        );
    }

    #[test]
    fn missing_bubblewrap_transport_failure_names_required_sandbox_programs() {
        let result = DomainResult::from(TargetFailure::TransportFailed {
            detail: "bubblewrap-missing",
        });
        assert_eq!(result.status(), Status::Unavailable);
        assert_eq!(result.exit_code(), 4);
        let envelope: serde_json::Value = serde_json::from_str(&result.to_json_string()).unwrap();
        assert_eq!(envelope["diagnostics"][0]["code"], "LEK-TGT-011");
        assert_eq!(envelope["diagnostics"][0]["id"], "target.transport-failed");
        assert_eq!(
            envelope["diagnostics"][0]["data"]["detail"],
            "bubblewrap-missing"
        );
        let human = result.to_human_string("lekalo");
        assert!(human.contains("/usr/bin/bwrap"), "got: {human}");
        assert!(human.contains("bubblewrap"), "got: {human}");
        assert!(human.contains("prlimit"), "got: {human}");
    }

    #[test]
    fn host_snapshot_scope_violation_reports_logical_path_and_reason() {
        let symlink_failure = TargetFailure::ScopeViolation {
            path: Some("node_modules/.bin/tsc".into()),
            detail: "unverifiable-scope-symlink",
        };
        let result = DomainResult::from(&symlink_failure);
        assert_eq!(result.status(), Status::Denied);
        assert_eq!(result.exit_code(), 3);
        let envelope: serde_json::Value = serde_json::from_str(&result.to_json_string()).unwrap();
        let diag = &envelope["diagnostics"][0];
        assert_eq!(diag["code"], "LEK-TGT-005");
        assert_eq!(diag["id"], "target.scope-violation");
        assert_eq!(diag["source"]["path"], "node_modules/.bin/tsc");
        assert_eq!(diag["data"]["detail"], "unverifiable-scope-symlink");
        assert!(diag["data"]["path"]
            .as_str()
            .is_some_and(|p| p.starts_with("subject-")));
        let human = result.to_human_string("lekalo");
        assert!(human.contains("node_modules/.bin/tsc"), "got: {human}");
        assert!(human.contains("unverifiable-scope-symlink"), "got: {human}");

        let segment_failure = TargetFailure::ScopeViolation {
            path: Some("node_modules/bad$pkg".into()),
            detail: "unverifiable-scope-segment",
        };
        let seg_result = DomainResult::from(&segment_failure);
        let seg_env: serde_json::Value =
            serde_json::from_str(&seg_result.to_json_string()).unwrap();
        assert_eq!(
            seg_env["diagnostics"][0]["source"]["path"],
            "node_modules/bad$pkg"
        );
        assert_eq!(
            seg_env["diagnostics"][0]["data"]["detail"],
            "unverifiable-scope-segment"
        );

        // Untrusted adapter-supplied grammar failures keep source omitted and never echo raw paths.
        let untrusted = TargetFailure::ScopeViolation {
            path: Some("C:/Users/private-secret/token".into()),
            detail: "grammar",
        };
        let untrusted_json = DomainResult::from(&untrusted).to_json_string();
        assert!(!untrusted_json.contains("private-secret"));
        let untrusted_env: serde_json::Value = serde_json::from_str(&untrusted_json).unwrap();
        assert!(untrusted_env["diagnostics"][0].get("source").is_none());
    }

    #[test]
    fn native_inventory_bound_resolves_host_path_line_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let bytes = b"export interface BigIface {\n  p0: number;\n}\n";
        std::fs::write(dir.path().join("src/index.ts"), bytes).unwrap();
        let fs = crate::project_fs::Fs::open(dir.path()).unwrap();
        let mut snapshot = super::super::plan::Snapshot::new();
        snapshot.insert(
            "src/index.ts".to_owned(),
            super::super::plan::sha256_hex(bytes),
        );
        let path_digest = super::super::plan::sha256_hex(b"src/index.ts");
        let forged_digest = super::super::plan::sha256_hex(b"../secret.ts");
        let error = super::super::wire::OperationError {
            class: super::super::wire::ErrorClass::Invalid,
            code: "outcome-partial-native-inventory-bound".to_owned(),
            message: "bound exceeded".to_owned(),
            retryable: Some(false),
            partial: Some(true),
            detail: Some(vec![
                format!("native-inventory-bound:{path_digest}:1"),
                format!("native-inventory-bound:{forged_digest}:1"),
                "bound:257:256".to_owned(),
            ]),
        };
        let context = scan_context(
            super::super::wire::Operation::Scan,
            &error,
            Some((&snapshot, &fs)),
        );
        let failure = TargetFailure::OperationFailed {
            class: error.class,
            code: error.code,
            partial: true,
            context,
        };
        let result = DomainResult::from(&failure);
        assert_eq!(result.status(), Status::Invalid);
        let envelope: serde_json::Value = serde_json::from_str(&result.to_json_string()).unwrap();
        let diag = &envelope["diagnostics"][0];
        assert_eq!(diag["data"]["code"], "scan-inventory-bound");
        assert_eq!(diag["source"]["path"], "src/index.ts");
        assert_eq!(diag["related_locations"].as_array().unwrap().len(), 1);
        assert_eq!(diag["causes"][0]["id"], "observed.scan-invalid");
        assert_eq!(
            diag["causes"][0]["data"]["detail"],
            "native-inventory-bound"
        );
        assert_eq!(diag["causes"][0]["data"]["target"], "line-1");
        assert_eq!(diag["causes"][1]["id"], "observed.scan-limit");
        assert_eq!(diag["causes"][1]["data"]["found"], 257);
        assert_eq!(diag["causes"][1]["data"]["limit"], 256);
    }
}
