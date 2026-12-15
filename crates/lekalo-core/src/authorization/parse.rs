//! The authorization source seam (issue #25).
//!
//! The canonical per-project source is exactly `lekalo/authorization.yaml`
//! (the accepted #4 successor path). [`read_document`] performs the only
//! file access in this module: a bounded, fail-closed read plus the same
//! spanned frontend the loader uses, then a duplicate-key check and the
//! closed [`Document::from_json`] gate. The evaluator and review stay
//! pure; only this seam touches the filesystem.

use super::diagnostic as diag;
use super::document::Document;
use super::version::limits;
use crate::diagnostics::DiagnosticSet;
use crate::loader::frontends::{parse_document, unique_document, Parsed};
use crate::loader::source::LineIndex;
use std::path::Path;

/// Read and parse `lekalo/authorization.yaml` under one project root.
/// `Ok(None)` means the project declares no authorization document; any
/// other outcome is a bounded registered diagnostic set.
pub fn read_document(root: &Path) -> Result<Option<Document>, DiagnosticSet> {
    let path = root.join("lekalo").join("authorization.yaml");
    let Ok(metadata) = std::fs::metadata(&path) else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Err(diag::invalid_set(
            diag::document_invalid("source-not-file", None)
                .into_iter()
                .collect(),
        ));
    }
    if metadata.len() as usize > limits::SOURCE_BYTES {
        return Err(diag::invalid_set(
            diag::limit_exceeded("source-bytes", metadata.len())
                .into_iter()
                .collect(),
        ));
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            return Err(diag::invalid_set(
                diag::document_invalid("source-encoding", None)
                    .into_iter()
                    .collect(),
            ));
        }
    };
    parse_text(&text).map(Some)
}

/// Parse one authorization document from YAML or JSON text. The
/// frontend selection matches the loader: a leading `{` or `[` selects
/// the strict JSON frontend, anything else the YAML frontend.
pub fn parse_text(text: &str) -> Result<Document, DiagnosticSet> {
    let index = LineIndex::new(text);
    let parsed = match parse_document(text, &index) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(diag::invalid_set(
                diag::document_invalid("syntax", None).into_iter().collect(),
            ));
        }
    };
    match parsed {
        Parsed::Empty => Err(diag::invalid_set(
            diag::document_invalid("empty", None).into_iter().collect(),
        )),
        Parsed::Root(node) => {
            let value = unique_document(&node).map_err(|key| {
                diag::invalid_set(
                    diag::document_invalid("duplicate-key", Some(key))
                        .into_iter()
                        .collect(),
                )
            })?;
            Document::from_json(&value)
        }
    }
}
