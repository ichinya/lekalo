//! Cross-package contracts needed by the service implementations.

use lekalo_core::{
    ai_lint, diagnostics::types::limits, diagnostics::DiagnosticSet, ir, lockfile::Sha256Digest,
    runtime, storage_projection::ModelPin,
};
use lekalo_kernel::producer::{bound_token, build, singleton_set, BuildError};
use serde_json::json;

#[test]
fn producers_return_the_public_diagnostic_types_and_reject_unknown_rules() {
    let set: DiagnosticSet = singleton_set("ir.missing-field");
    assert!(!set.is_empty());
    let id = "unregistered.rule";
    assert!(matches!(
        build(id, None, None, Default::default()),
        Err(BuildError::UnknownRule(rule)) if rule == id
    ));
    let text = format!("\n{}é", "x".repeat(limits::TOKEN_BYTES - 2));
    assert_eq!(
        bound_token(&text),
        format!(" {}", "x".repeat(limits::TOKEN_BYTES - 2))
    );
}

#[test]
fn storage_references_keep_the_closed_schema_and_error_details() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let model = json!({"modelVersion":"0.2.16","digest":digest});
    let pin: lekalo_workflows::storage_projection::ModelPin =
        ModelPin::parse_reference(&model).unwrap();
    let ir_ref = json!({"identity":ir::IDENTITY,"digest":digest});
    assert_eq!(
        pin.digest(),
        &Sha256Digest::parse_reference(&ir_ref, ir::IDENTITY).unwrap()
    );

    for (input, reason) in [
        (json!(null), "model-ref"),
        (
            json!({"modelVersion":"0.2.17","digest":digest}),
            "model-version",
        ),
        (
            json!({"modelVersion":"0.2.16","digest":"sha256:abc"}),
            "model-digest",
        ),
        (json!({"extra":true}), "unknown-field"),
    ] {
        assert_eq!(ModelPin::parse_reference(&input).unwrap_err(), reason);
    }
    for (input, reason) in [
        (json!([]), "ir-ref"),
        (
            json!({"identity":"other","digest":digest}),
            "contract-identity",
        ),
        (
            json!({"identity":ir::IDENTITY,"digest":digest.to_uppercase()}),
            "ir-digest",
        ),
        (json!({"extra":true}), "unknown-field"),
    ] {
        assert_eq!(
            Sha256Digest::parse_reference(&input, ir::IDENTITY).unwrap_err(),
            reason
        );
    }
}

#[test]
fn protocol_and_service_entry_points_accept_the_same_inputs() {
    assert!(runtime::config::relative("./package/adapter"));
    for path in ["", "/absolute", "a/../b", "a//b", "C:\\package", "a\0b"] {
        assert!(!runtime::config::relative(path));
    }
    assert!(ai_lint::input::token("target:handler"));
    assert!(!ai_lint::input::token("-handler"));
    assert!(!ai_lint::input::sorted(&["handler", "handler"]));
    let _: Option<ai_lint::wire::Pins> = None::<lekalo_kernel::lint_wire::Pins>;
}
