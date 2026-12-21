//! Issue #187 transport-mcp contract identity and hard denial limits
//! (ADR-0051).

/// The transport-mcp contract family identifier.
pub const FAMILY: &str = "dev.lekalo.transport-mcp";

/// The exact transport-mcp contract version.
pub const VERSION: &str = "1.3.7";

/// The exact contract identity: family and version joined with `@`.
pub const IDENTITY: &str = "dev.lekalo.transport-mcp@1.3.7";

/// The exact wire discriminator of the transport-mcp contract.
pub const SCHEMA_VERSION: &str = "lekalo/transport-mcp/v1.3.7";

/// The canonical per-project MCP transport attachment home.
pub const SOURCE_PATH: &str = "lekalo/transport-mcp.yaml";

/// Maximum number of MCP servers declared in one attachment.
pub const MAX_SERVERS: usize = 32;

/// Maximum number of MCP tools declared in one attachment.
pub const MAX_TOOLS: usize = 512;

/// Maximum number of input bindings on one MCP tool.
pub const MAX_INPUT_BINDINGS: usize = 64;

/// Maximum number of structured output bindings on one MCP tool.
pub const MAX_OUTPUT_BINDINGS: usize = 64;

/// Maximum number of content blocks on one MCP tool result.
pub const MAX_CONTENT_BLOCKS: usize = 16;

/// Maximum number of error mappings on one MCP tool result.
pub const MAX_ERRORS: usize = 128;

/// Maximum number of declared roles on one MCP tool auth block.
pub const MAX_ROLES: usize = 16;

/// Maximum number of scenario references on one MCP tool.
pub const MAX_SCENARIOS: usize = 32;

/// Maximum nesting depth of a bounded JSON Schema node.
pub const MAX_SCHEMA_DEPTH: usize = 8;

/// Maximum number of properties in one bounded JSON Schema object.
pub const MAX_SCHEMA_PROPERTIES: usize = 64;

/// Maximum number of total schema nodes in one tool schema.
pub const MAX_SCHEMA_NODES: usize = 256;

/// Maximum number of entries in one bounded `enum` constraint.
pub const MAX_SCHEMA_ENUM: usize = 64;

/// Maximum size in bytes of one canonical attachment payload (1 MiB).
pub const MAX_CANONICAL_BYTES: usize = 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_parts_are_consistent() {
        assert_eq!(IDENTITY, format!("{FAMILY}@{VERSION}"));
        assert!(SCHEMA_VERSION.ends_with(VERSION));
        assert_eq!(SOURCE_PATH, "lekalo/transport-mcp.yaml");
    }
}
