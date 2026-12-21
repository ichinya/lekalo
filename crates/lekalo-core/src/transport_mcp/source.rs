//! Canonical per-project source seam for `lekalo/transport-mcp.yaml`
//! (issue #187, ADR-0051).

use std::path::Path;

use crate::diagnostics::DiagnosticSet;
use crate::loader::frontends::{parse_document, unique_document, Parsed};
use crate::loader::source::LineIndex;
use crate::transport_http;

use super::types::McpTransportDocument;
use super::version::{MAX_CANONICAL_BYTES, SOURCE_PATH};

/// Read and parse `lekalo/transport-mcp.yaml` under one project root.
/// `Ok(None)` means the project declares no MCP transport attachment.
pub fn read_document(root: &Path) -> Result<Option<McpTransportDocument>, DiagnosticSet> {
    let path = root.join(SOURCE_PATH);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        return Ok(None);
    };
    if metadata.file_type().is_symlink() {
        return Err(transport_http::io_failure("source-symlink"));
    }
    if !metadata.is_file() {
        return Err(transport_http::io_failure("source-not-file"));
    }
    if metadata.len() as usize > MAX_CANONICAL_BYTES {
        return Err(transport_http::io_failure("source-bytes"));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|_| transport_http::io_failure("source-encoding"))?;
    parse_text(&text).map(Some)
}

/// Parse one MCP transport document from YAML or JSON text.
pub fn parse_text(text: &str) -> Result<McpTransportDocument, DiagnosticSet> {
    let index = LineIndex::new(text);
    let parsed = parse_document(text, &index).map_err(|_| transport_http::io_failure("syntax"))?;
    match parsed {
        Parsed::Empty => Err(transport_http::io_failure("empty")),
        Parsed::Root(node) => {
            let value =
                unique_document(&node).map_err(|_| transport_http::io_failure("duplicate-key"))?;
            McpTransportDocument::from_value(&value)
        }
    }
}
