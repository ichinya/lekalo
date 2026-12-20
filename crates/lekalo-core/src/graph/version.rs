//! Issue #13 graph contract identity and hard denial limits.
//!
//! The graph contract version is its own family: independent of the product
//! release, of the source Model versions, of the IR contract, and of the
//! diagnostic registry. The limits below are the owner-approved v1 constants
//! (ADR-0012): every traversal, slice, path, and export rejects with an
//! explicit registered diagnostic instead of truncating by arrival order.

/// The graph contract family identifier.
pub const FAMILY: &str = "dev.lekalo.graph";

/// The exact graph contract version.
pub const VERSION: &str = "0.2.16";

/// The exact contract identity: family and version joined with `@`.
pub const IDENTITY: &str = "dev.lekalo.graph@0.2.16";

/// The exact wire discriminator of the graph contract.
pub const SCHEMA_VERSION: &str = "lekalo/graph/v0.2.16";

/// The exact graph contract version compiled from Model 0.8.0 sources
/// (the typed relation successor; entity relation targets become graph
/// references under the negotiated contract).
pub const SUCCESSOR_VERSION: &str = "0.8.0";

/// The exact contract identity compiled from Model 0.8.0 sources.
pub const SUCCESSOR_IDENTITY: &str = "dev.lekalo.graph@0.8.0";

/// The exact wire discriminator compiled from Model 0.8.0 sources.
pub const SUCCESSOR_SCHEMA_VERSION: &str = "lekalo/graph/v0.8.0";

/// The exact graph contract version compiled from Model 1.3.6 sources.
pub const V1_3_6_VERSION: &str = "1.3.6";

/// The exact contract identity compiled from Model 1.3.6 sources.
pub const V1_3_6_IDENTITY: &str = "dev.lekalo.graph@1.3.6";

/// The exact wire discriminator compiled from Model 1.3.6 sources.
pub const V1_3_6_SCHEMA_VERSION: &str = "lekalo/graph/v1.3.6";

/// The exact contract identity of one graph: the graph contract version
/// follows the exact source Model version it was built from, exactly
/// like the IR family it is compiled over.
pub const fn identity_for(version: crate::loader::ModelVersion) -> &'static str {
    match version {
        crate::loader::ModelVersion::Current => IDENTITY,
        crate::loader::ModelVersion::Successor => SUCCESSOR_IDENTITY,
        crate::loader::ModelVersion::V1_3_6 => V1_3_6_IDENTITY,
    }
}

/// The exact wire discriminator of one graph.
pub const fn schema_version_for(version: crate::loader::ModelVersion) -> &'static str {
    match version {
        crate::loader::ModelVersion::Current => SCHEMA_VERSION,
        crate::loader::ModelVersion::Successor => SUCCESSOR_SCHEMA_VERSION,
        crate::loader::ModelVersion::V1_3_6 => V1_3_6_SCHEMA_VERSION,
    }
}

/// The maximum number of nodes one graph may hold (fatal beyond it).
pub const MAX_NODES: usize = 100_000;

/// The maximum number of direct edges one graph may hold. Transitive
/// edges are never materialized, so this bounds the whole edge list.
pub const MAX_EDGES: usize = 1_000_000;

/// The maximum depth of one traversal, path, or slice.
pub const MAX_DEPTH: usize = 256;

/// The maximum number of nodes one query may return.
pub const MAX_RESULT_NODES: usize = 50_000;

/// The maximum number of edges one query may return.
pub const MAX_RESULT_EDGES: usize = 250_000;

/// The maximum number of nodes one shortest path may contain.
pub const MAX_PATH_NODES: usize = 256;

/// The maximum size in bytes of one canonical export.
pub const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// The maximum number of filter terms (relations, kinds, modules) one
/// filter may carry.
pub const MAX_FILTER_TERMS: usize = 128;

/// The maximum number of provenance records one edge may carry
/// (the bounded `parentEdgeKeys` chain of derived provenance).
pub const MAX_PROVENANCE_RECORDS: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_family_and_version() {
        assert_eq!(IDENTITY, format!("{FAMILY}@{VERSION}"));
        assert_eq!(FAMILY, "dev.lekalo.graph");
        assert_eq!(VERSION, "0.2.16");
        assert_eq!(SCHEMA_VERSION, "lekalo/graph/v0.2.16");
        assert_eq!(SUCCESSOR_IDENTITY, format!("{FAMILY}@{SUCCESSOR_VERSION}"));
        assert_eq!(SUCCESSOR_SCHEMA_VERSION, "lekalo/graph/v0.8.0");
        assert_eq!(identity_for(crate::loader::ModelVersion::Current), IDENTITY);
        assert_eq!(
            identity_for(crate::loader::ModelVersion::Successor),
            SUCCESSOR_IDENTITY
        );
        assert_eq!(
            identity_for(crate::loader::ModelVersion::V1_3_6),
            V1_3_6_IDENTITY
        );
        assert_eq!(
            schema_version_for(crate::loader::ModelVersion::V1_3_6),
            V1_3_6_SCHEMA_VERSION
        );
    }

    #[test]
    fn limits_match_the_recorded_owner_decisions() {
        assert_eq!(MAX_NODES, 100_000);
        assert_eq!(MAX_EDGES, 1_000_000);
        assert_eq!(MAX_DEPTH, 256);
        assert_eq!(MAX_RESULT_NODES, 50_000);
        assert_eq!(MAX_RESULT_EDGES, 250_000);
        assert_eq!(MAX_PATH_NODES, 256);
        assert_eq!(MAX_EXPORT_BYTES, 32 * 1024 * 1024);
        assert_eq!(MAX_FILTER_TERMS, 128);
        assert_eq!(MAX_PROVENANCE_RECORDS, 8);
    }
}
