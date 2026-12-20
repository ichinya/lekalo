//! Issue #15 inspect contract identity and recorded v1 limits.
//!
//! The inspect contract is its own family: independent of the product
//! release, of the source Model versions, of the IR/graph/effect
//! contracts, and of the diagnostic registry. The limits below are the
//! owner-approved v1 constants (ADR-0014): every bound degrades the
//! result visibly with returned/omitted counts and a reason, and only
//! the whole-payload bound fails the invocation outright.

/// The inspect contract family identifier.
pub const FAMILY: &str = "dev.lekalo.inspect";

/// The exact inspect contract version.
///
/// The 0.8.0 successor admits Model 0.8.0 sources (typed relation and
/// secondary-uniqueness invariants in the invariants section) while
/// keeping every 0.2.16 source inspectable unchanged: the modelVersion
/// member stays source-dependent and the predecessor schema stays
/// frozen byte-for-byte.
pub const VERSION: &str = "0.8.0";

/// The exact contract identity: family and version joined with `@`.
pub const IDENTITY: &str = "dev.lekalo.inspect@0.8.0";

/// The exact wire discriminator of the inspect contract.
pub const SCHEMA_VERSION: &str = "lekalo/inspect/v0.8.0";

/// Model 1.3.6 inspect contract identity (admitting scalar base `integer`).
pub const V1_3_6_IDENTITY: &str = "dev.lekalo.inspect@1.3.6";

/// Model 1.3.6 inspect wire discriminator.
pub const V1_3_6_SCHEMA_VERSION: &str = "lekalo/inspect/v1.3.6";

/// The exact contract identity for a compiled source Model version.
pub fn identity_for_model(model_version: &str) -> &'static str {
    match model_version {
        "1.3.6" => V1_3_6_IDENTITY,
        _ => IDENTITY,
    }
}

/// The exact wire discriminator for a compiled source Model version.
pub fn schema_version_for_model(model_version: &str) -> &'static str {
    match model_version {
        "1.3.6" => V1_3_6_SCHEMA_VERSION,
        _ => SCHEMA_VERSION,
    }
}

/// The maximum number of items one bounded section may return.
pub const MAX_SECTION_ITEMS: usize = 256;

/// The maximum number of candidate ids one ambiguous short-name
/// diagnostic may carry.
pub const MAX_CANDIDATES: usize = 32;

/// The maximum byte length of one echoed semantic id.
pub const MAX_SYMBOL_ID_BYTES: usize = 192;

/// The maximum byte length of one description or message value.
pub const MAX_TEXT_BYTES: usize = 4096;

/// The maximum number of provenance references one item may carry.
pub const MAX_PROVENANCE_REFS: usize = 8;

/// The maximum size in bytes of one canonical inspect payload; beyond
/// it the invocation fails with `inspect.output-limit` instead of
/// emitting a silently partial answer.
pub const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_family_and_version() {
        assert_eq!(IDENTITY, format!("{FAMILY}@{VERSION}"));
        assert_eq!(FAMILY, "dev.lekalo.inspect");
        assert_eq!(VERSION, "0.8.0");
        assert_eq!(SCHEMA_VERSION, "lekalo/inspect/v0.8.0");
        assert_eq!(identity_for_model("0.2.16"), IDENTITY);
        assert_eq!(identity_for_model("0.8.0"), IDENTITY);
        assert_eq!(identity_for_model("1.3.6"), V1_3_6_IDENTITY);
        assert_eq!(schema_version_for_model("1.3.6"), V1_3_6_SCHEMA_VERSION);
    }

    #[test]
    fn limits_match_the_recorded_owner_decisions() {
        assert_eq!(MAX_SECTION_ITEMS, 256);
        assert_eq!(MAX_CANDIDATES, 32);
        assert_eq!(MAX_SYMBOL_ID_BYTES, 192);
        assert_eq!(MAX_TEXT_BYTES, 4096);
        assert_eq!(MAX_PROVENANCE_REFS, 8);
        assert_eq!(MAX_OUTPUT_BYTES, 1024 * 1024);
    }
}
