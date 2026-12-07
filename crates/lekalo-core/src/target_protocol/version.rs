//! The identity, wire, and bound constants of the target protocol
//! (issues #27, #28, and #29; issue #48 adds the read-only native gate
//! seam).
//!
//! The wire token `lekalo.target/v1` names the protocol line. The line
//! supports the exact current contract version `0.3.2`. The client probes
//! this version and requires an explicit adapter declaration. The identity uses
//! `dev.lekalo.<topic>@<version>` spelling. Every bound here has a
//! matching JSON Schema constraint; the paired test pins them together.

/// The stable wire token of the target protocol line.
pub const PROTOCOL_TOKEN: &str = "lekalo.target/v1";

/// The describe probe version of the current contract.
pub const BASE_VERSION: &str = "0.3.2";

/// The current protocol contract version, including resolved profiles
/// and the read-only native gate plan exchange.
pub const VERSION: &str = "0.3.2";

/// The closed, ascending set of protocol versions this core decodes and
/// negotiates. The registry may only publish versions from this set;
/// anything else is a registry/decoder drift refused as a developer
/// fault before any adapter is launched.
pub const LINT_VERSION: &str = "0.6.4";
/// The explicitly negotiated read-only watch partition seam.
pub const WATCH_VERSION: &str = "0.8.0";
/// Exact source Model/IR pairs admitted by the negotiated watch seam.
/// A protocol upgrade never implies admission of another Model version.
pub const WATCH_MODEL_VERSIONS: [&str; 2] = ["0.2.16", "0.8.0"];
/// Ordinary public scan exchange with lossless bounded binding details.
/// Optional watch partition work still requires an adapter capability claim.
pub const SCAN_VERSION: &str = "0.9.0";
/// Lossless native planning for an independently approved execution plan.
pub const EXEC_VERSION: &str = "0.9.1";
/// Source-bound native declaration forests, including nested/local symbols.
pub const NATIVE_SCAN_VERSION: &str = "1.1.0";
/// Source-bound opt-in HTTP registration facts and framework uncertainty.
pub const HTTP_SCAN_VERSION: &str = "1.2.0";
pub const COMPILER_RUNTIME_VERSION: &str = "1.3.0";
/// Compiler-bound scan with case-preserving input paths.
pub const SOURCE_PATH_VERSION: &str = "1.3.1";
/// Source-bound facts with independently supplied family schemas.
pub const EVIDENCE_SCAN_VERSION: &str = "1.4.0";
pub const SUPPORTED_VERSIONS: [&str; 10] = [
    "0.3.2",
    LINT_VERSION,
    WATCH_VERSION,
    SCAN_VERSION,
    EXEC_VERSION,
    NATIVE_SCAN_VERSION,
    HTTP_SCAN_VERSION,
    COMPILER_RUNTIME_VERSION,
    SOURCE_PATH_VERSION,
    EVIDENCE_SCAN_VERSION,
];

pub fn supports_watch(protocol: &str) -> bool {
    matches!(
        protocol,
        WATCH_VERSION
            | SCAN_VERSION
            | EXEC_VERSION
            | NATIVE_SCAN_VERSION
            | HTTP_SCAN_VERSION
            | SOURCE_PATH_VERSION
            | COMPILER_RUNTIME_VERSION
            | EVIDENCE_SCAN_VERSION
    )
}

pub fn supports_scan_custody(protocol: &str) -> bool {
    matches!(
        protocol,
        SCAN_VERSION
            | EXEC_VERSION
            | NATIVE_SCAN_VERSION
            | HTTP_SCAN_VERSION
            | SOURCE_PATH_VERSION
            | COMPILER_RUNTIME_VERSION
            | EVIDENCE_SCAN_VERSION
    )
}

pub fn supports_native_scan(protocol: &str) -> bool {
    matches!(
        protocol,
        NATIVE_SCAN_VERSION
            | HTTP_SCAN_VERSION
            | SOURCE_PATH_VERSION
            | COMPILER_RUNTIME_VERSION
            | EVIDENCE_SCAN_VERSION
    )
}

/// Complete native plans are retained by the native-scan successor.
pub fn supports_complete_native_plan(protocol: &str) -> bool {
    matches!(
        protocol,
        EXEC_VERSION
            | NATIVE_SCAN_VERSION
            | HTTP_SCAN_VERSION
            | SOURCE_PATH_VERSION
            | COMPILER_RUNTIME_VERSION
            | EVIDENCE_SCAN_VERSION
    )
}

pub fn supports_compiler_runtime(protocol: &str) -> bool {
    matches!(
        protocol,
        SOURCE_PATH_VERSION | COMPILER_RUNTIME_VERSION | EVIDENCE_SCAN_VERSION
    )
}

pub fn scan_detail_limit(protocol: &str, operation: super::wire::Operation) -> usize {
    if supports_scan_custody(protocol) && operation == super::wire::Operation::Scan {
        2048
    } else {
        128
    }
}

/// The identity of the schema artifact for the current protocol version.
pub const IDENTITY: &str = "dev.lekalo.target-protocol@0.3.2";

/// The schema identity of the current wire contract
/// (`lekalo/target-protocol/v0.3.2`).
pub const SCHEMA_VERSION: &str = "lekalo/target-protocol/v0.3.2";

/// Whether one exact spelling is in the supported negotiation set.
pub fn is_supported_version(value: &str) -> bool {
    SUPPORTED_VERSIONS.contains(&value)
}

/// The highest supported spelling present in a declared set, in the
/// ascending order of [`SUPPORTED_VERSIONS`].
pub fn negotiate(declared: &[String]) -> Option<&'static str> {
    SUPPORTED_VERSIONS
        .iter()
        .rev()
        .find(|candidate| declared.iter().any(|version| version == *candidate))
        .copied()
}

/// Prefix of every deterministic request identifier.
pub const REQUEST_ID_PREFIX: &str = "req-";

/// Prefix of every deterministic plan identifier.
pub const PLAN_ID_PREFIX: &str = "plan-";

/// Maximum serialized request the client will build or hand to a child.
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Default operation deadline in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 600_000;

/// Default cap for the response envelope read from stdout.
pub const DEFAULT_MAX_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

/// Cap for the captured stderr diagnostics stream.
pub const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Maximum number of entries in one declared output plan or write report.
pub const MAX_PLAN_ENTRIES: usize = 10_000;

/// Maximum number of files one write-scope snapshot may observe before the
/// scope is refused as unverifiable.
pub const MAX_SCOPED_FILES: usize = 4_096;

/// Maximum byte size of one file read for digest verification.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of declared scopes per side (read/write).
pub const MAX_SCOPES: usize = 64;

/// Maximum number of declared IR contract versions in one describe.
pub const MAX_IR_VERSIONS: usize = 8;

/// Maximum number of named capability support states in one describe.
pub const MAX_DECLARED_CAPABILITIES: usize = 64;

/// Maximum number of declared optional constraints in one describe.
pub const MAX_CONSTRAINTS: usize = 8;

/// Inclusive upper bound of one declared optional constraint value.
pub const MAX_CONSTRAINT_VALUE: u64 = 1_073_741_824;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_the_published_contract_version() {
        assert_eq!(PROTOCOL_TOKEN, "lekalo.target/v1");
        assert_eq!(BASE_VERSION, "0.3.2");
        assert_eq!(VERSION, "0.3.2");
        assert_eq!(IDENTITY, "dev.lekalo.target-protocol@0.3.2");
        assert_eq!(SCHEMA_VERSION, "lekalo/target-protocol/v0.3.2");
    }

    #[test]
    fn negotiation_prefers_the_highest_declared_supported_version() {
        let declared = |values: &[&str]| -> Option<String> {
            negotiate(
                &values
                    .iter()
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>(),
            )
            .map(str::to_owned)
        };
        assert_eq!(negotiate(&[]), None);
        assert_eq!(
            declared(&["0.9.2", "2.0.0"]).as_deref(),
            None,
            "unsupported spellings never negotiate"
        );
        assert_eq!(declared(&["0.3.2"]).as_deref(), Some("0.3.2"));
        assert_eq!(declared(&["0.3.1"]).as_deref(), None, "0.3.1 is refused");
        for old in ["0.2.15", "1.0.0", "1.3.1"] {
            assert_eq!(declared(&[old]), None);
            assert!(!is_supported_version(old));
            assert_eq!(declared(&[old, "0.3.2"]).as_deref(), Some("0.3.2"));
        }
        assert_eq!(declared(&["1.1.0", "1.3.0"]).as_deref(), Some("1.3.0"));
        assert!(
            !is_supported_version("0.3.1"),
            "current-only: 0.3.1 refused"
        );
        assert!(is_supported_version("0.3.2"));
        assert_eq!(
            declared(&["0.9.1", NATIVE_SCAN_VERSION]).as_deref(),
            Some(NATIVE_SCAN_VERSION)
        );
        assert_eq!(
            declared(&["0.3.2", WATCH_VERSION]).as_deref(),
            Some(WATCH_VERSION)
        );
        assert_eq!(WATCH_MODEL_VERSIONS, ["0.2.16", "0.8.0"]);
        // A session that declares both still negotiates the only supported
        assert_eq!(
            declared(&["0.3.1", "0.3.2"]).as_deref(),
            Some("0.3.2"),
            "negotiation prefers the supported spelling"
        );
    }

    #[test]
    fn limits_match_the_recorded_owner_decisions() {
        assert_eq!(MAX_REQUEST_BYTES, 1_048_576);
        assert_eq!(DEFAULT_TIMEOUT_MS, 600_000);
        assert_eq!(DEFAULT_MAX_OUTPUT_BYTES, 8_388_608);
        assert_eq!(MAX_STDERR_BYTES, 65_536);
        assert_eq!(MAX_PLAN_ENTRIES, 10_000);
        assert_eq!(MAX_SCOPED_FILES, 4_096);
        assert_eq!(MAX_FILE_BYTES, 4 * 1024 * 1024);
        assert_eq!(MAX_SCOPES, 64);
        assert_eq!(MAX_IR_VERSIONS, 8);
        assert_eq!(MAX_DECLARED_CAPABILITIES, 64);
        assert_eq!(MAX_CONSTRAINTS, 8);
        assert_eq!(MAX_CONSTRAINT_VALUE, 1_073_741_824);
    }
}
