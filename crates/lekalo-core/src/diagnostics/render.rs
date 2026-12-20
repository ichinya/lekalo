//! The deterministic human projection of diagnostics (issue #11).
//!
//! One item per line: status, severity, `[LEK-CODE]`, dotted id, optional
//! `path:start-line:start-column`, then the rendered message. Related
//! locations, causes, and fixes render as fixed-indent children in that
//! order. No ANSI escapes exist in v1.

use super::Diagnostic;

/// Render one diagnostic with its envelope status as human text.
pub fn diagnostic_lines(status: &str, diagnostic: &Diagnostic) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = format!(
        "{status} {} [{}] {}",
        diagnostic.severity.as_str(),
        diagnostic.code(),
        diagnostic.id()
    );
    if let (Some(path), Some(start)) = (diagnostic.path(), diagnostic.start()) {
        line.push_str(&format!(" {path}:{}:{}", start.line, start.column));
    }
    line.push_str(": ");
    line.push_str(diagnostic.message());
    if diagnostic.id() == "target.operation-failed" {
        if let Some(super::types::DataValue::Token(code)) = diagnostic.data.get("code") {
            if code.starts_with("scan-") {
                line.push_str(&format!(" ({code})"));
            } else if code == "profile-provenance-disposition" {
                line.push_str(" (provenance.disposition accepts public-fixture, user-confirmed or unconfirmed)");
            }
        }
    } else if diagnostic.id() == "ir.value-invalid" {
        if let Some(super::types::DataValue::Token(detail)) = diagnostic.data.get("detail") {
            if detail == "base-unknown" {
                if let Some(super::types::DataValue::Token(value)) = diagnostic.data.get("value") {
                    if value == "integer" {
                        line.push_str(
                            " (scalar base 'integer' requires Model 1.3.6+; allowed bases in 0.2.16/0.8.0: string, number, boolean, date, datetime, uuid, uri)",
                        );
                    } else {
                        line.push_str(&format!(
                            " (scalar base '{value}' is not admitted; allowed bases: string, number, integer (Model 1.3.6+), boolean, date, datetime, uuid, uri)"
                        ));
                    }
                } else {
                    line.push_str(
                        " (allowed scalar bases: string, number, integer (Model 1.3.6+), boolean, date, datetime, uuid, uri)",
                    );
                }
            }
        }
    } else if diagnostic.id() == "target.transport-failed" {
        if let Some(super::types::DataValue::Token(detail)) = diagnostic.data.get("detail") {
            if detail == "bubblewrap-missing" {
                line.push_str(
                    " (bubblewrap-missing: required Linux adapter sandbox /usr/bin/bwrap not found; install bubblewrap; prlimit from util-linux is used for resource bounds)",
                );
            }
        }
    } else if diagnostic.id() == "target.scope-violation" {
        if let Some(super::types::DataValue::Token(detail)) = diagnostic.data.get("detail") {
            let reason_hint = match detail.as_str() {
                "unverifiable-scope-symlink" => Some(
                    "symlink or reparse point is not allowed inside a confined scope; exclude it via exclusions or narrow readRoots to real directories",
                ),
                "unverifiable-scope-segment" => Some(
                    "path segment violates the confined scope grammar; exclude it via exclusions or narrow readRoots",
                ),
                "unverifiable-scope-special" => Some(
                    "special non-file/non-directory entry is not allowed inside a confined scope",
                ),
                "unverifiable-scope-case" => {
                    Some("case-only sibling collision inside a confined read scope")
                }
                "unverifiable-scope-entry" => {
                    Some("scope entry type does not match the declared file/tree root")
                }
                _ => None,
            };
            if let Some(reason_hint) = reason_hint {
                if let Some(path) = diagnostic.path() {
                    line.push_str(&format!(" ({detail} at {path}: {reason_hint})"));
                } else {
                    line.push_str(&format!(" ({detail}: {reason_hint})"));
                }
            }
        }
    }
    lines.push(line);
    for related in &diagnostic.related_locations {
        let location = &related.location;
        let mut line = format!(
            "  related {} {}",
            related.relation.as_str(),
            location
                .path
                .as_deref()
                .map(|path| path.to_owned())
                .unwrap_or_else(|| "<global>".to_owned())
        );
        if let Some(range) = location.range {
            line.push_str(&format!(":{}:{}", range.start.line, range.start.column));
        }
        lines.push(line);
    }
    for cause in &diagnostic.causes {
        let mut line = format!(
            "  cause [{}] {}: {}",
            cause.code.as_str(),
            cause.id.as_str(),
            cause.message
        );
        if diagnostic.id() == "target.operation-failed"
            && cause.id.as_str() == "observed.scan-invalid"
        {
            if let Some(super::types::DataValue::Token(reason)) = cause.data.get("detail") {
                line.push_str(&format!(" ({reason}"));
                if let Some(super::types::DataValue::Token(target)) = cause.data.get("target") {
                    line.push_str(&format!(", {target}"));
                }
                line.push(')');
            }
        }
        if diagnostic.id() == "target.operation-failed"
            && cause.id.as_str() == "observed.scan-limit"
        {
            if let (
                Some(super::types::DataValue::Count(found)),
                Some(super::types::DataValue::Count(limit)),
            ) = (cause.data.get("found"), cause.data.get("limit"))
            {
                line.push_str(&format!(" ({found} bytes, limit {limit})"));
            }
        }
        lines.push(line);
    }
    for fix in &diagnostic.fixes {
        lines.push(format!(
            "  fix {} {}: {}",
            fix.applicability.as_str(),
            fix.fix_id.as_str(),
            fix.message
        ));
    }
    lines
}
