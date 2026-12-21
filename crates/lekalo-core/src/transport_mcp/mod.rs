//! Issue #187: closed, versioned MCP tool transport attachment
//! (`lekalo/transport-mcp/v1.3.7`, ADR-0051).
//!
//! Binds MCP `(server, toolName)` identities to semantic Model `command` and
//! `query` operations with a provable bounded JSON Schema subset, explicit
//! input/structured-output/content/error bindings, `#25` authorization policy
//! references, and observed native-binding freshness.

pub mod diff;
pub mod projection;
pub mod schema;
pub mod source;
pub mod types;
pub mod validate;
pub mod version;

pub use diff::{compare, McpDiffPath, McpDiffResult};
pub use projection::{
    diff_impact, inspect_tool, operation_context, operation_impact, sibling_http_endpoints,
    tool_freshness, ToolFreshness,
};
pub use schema::{BoundedSchema, SchemaDirection, SchemaFormat, SchemaType, SCHEMA_CAPABILITY};
pub use source::{parse_text, read_document};
pub use types::{
    ContentBlock, ContentKind, ErrorDefaults, InputBinding, McpTransportDocument, ModelPin,
    OutputBinding, ServerDecl, StructuredResult, ToolAuth, ToolBinding, ToolError,
    ToolResultContract,
};
pub use validate::{validate, ValidationContext};
pub use version::{FAMILY, IDENTITY, MAX_CANONICAL_BYTES, SCHEMA_VERSION, SOURCE_PATH, VERSION};
