//! Typed IR diagnostics and the terminal failure (issue #8).
//!
//! The closed code registry, the diagnostic wire shape, the 100-diagnostic
//! phase bound, and the failure envelope are shared with the accepted #7
//! loader contract; IR codes live in the `ir.` namespace so no code is
//! duplicated across owners. Free-form operating-system messages, absolute
//! paths, and timestamps never appear in a diagnostic.

use crate::loader::error::{
    bounded_import_echo, finalize_diagnostics, Diagnostic, MAX_PHASE_DIAGNOSTICS,
};
use crate::result::DomainResult;

/// A key was present that the closed schema for this node does not accept.
pub const UNKNOWN_FIELD: &str = "ir.unknown-field";
/// A schema-required key was absent.
pub const MISSING_FIELD: &str = "ir.missing-field";
/// A definition kind appeared in a document home that does not accept it.
pub const KIND_PLACEMENT: &str = "ir.kind-placement";
/// A `kind` value outside the closed 14-kind vocabulary.
pub const KIND_UNKNOWN: &str = "ir.kind-unknown";
/// A present value violated its grammar, closed enum, cardinality, depth, or
/// length rule; `data.detail` names the rule.
pub const VALUE_INVALID: &str = "ir.value-invalid";
/// A set-like array declared the same member twice.
pub const DUPLICATE_MEMBER: &str = "ir.duplicate-member";

/// The terminal result of compiling one normalized model into typed IR.
///
/// Any diagnostic makes the whole compilation fail: the IR is either fully
/// typed or absent. Diagnostics are finalized (sorted, bounded) exactly like
#[derive(Debug)]
pub struct IrFailure {
    pub diagnostics: Vec<Diagnostic>,
}

impl IrFailure {
    pub(crate) fn new(mut diagnostics: Vec<Diagnostic>) -> Self {
        diagnostics = finalize_diagnostics(diagnostics);
        Self { diagnostics }
    }

    /// True once the bound stopped further collection; callers stop decoding.
    pub(crate) fn is_full(diagnostics: &[Diagnostic]) -> bool {
        diagnostics.len() >= MAX_PHASE_DIAGNOSTICS
    }

    /// The terminal envelope for an IR failure: `invalid`, exit 1, stderr,
    /// projected through the #11 diagnostic wire.
    pub fn into_result(self) -> DomainResult {
        crate::loader::diagnostic::failure(crate::result::Status::Invalid, self.diagnostics)
    }
}

/// Echo a field key inside diagnostic `data.field`: grammar-legal keys are
/// short, but hostile keys arrive through parsed documents, so the echo is
/// bounded exactly like import echoes.
pub(crate) fn bounded_field_echo(field: &str) -> std::borrow::Cow<'_, str> {
    bounded_import_echo(field)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::error::{Span, SpanPos};

    #[test]
    fn failure_envelope_matches_loader_shape_and_binds_to_exit_one() {
        let span = Span {
            start: SpanPos {
                byte: 4,
                line: 2,
                column: 3,
            },
            end: SpanPos {
                byte: 20,
                line: 2,
                column: 19,
            },
        };
        let failure = IrFailure::new(vec![
            Diagnostic::new(VALUE_INVALID)
                .with_path("lekalo/modules/planner/entities.yaml")
                .with_span(span)
                .with_data(serde_json::json!({ "detail": "version-integer", "field": "version" })),
            Diagnostic::new(UNKNOWN_FIELD)
                .with_data(serde_json::json!({ "field": bounded_field_echo("mystery") })),
        ]);
        let output = failure.into_result();
        assert_eq!(output.status(), crate::result::Status::Invalid);
        assert_eq!(output.exit_code(), 1);
        assert!(output.writes_stderr());
        let json = output.to_json_string();
        assert!(json.starts_with("{\n  \"status\": \"invalid\",\n  \"diagnostics\": ["));
        assert!(json.contains("\"id\": \"ir.unknown-field\""));
        assert!(json.contains("\"id\": \"ir.value-invalid\""));
        assert_eq!(
            output.to_human_string("lekalo"),
            "invalid error [LEK-IR-005] ir.unknown-field: A key is not accepted by the closed schema.\n\
             invalid error [LEK-IR-006] ir.value-invalid lekalo/modules/planner/entities.yaml:2:3: A value violates its grammar or rule."
        );
    }

    #[test]
    fn hostile_field_keys_are_bounded_in_echoes() {
        let hostile = "x".repeat(10_000);
        let echo = bounded_field_echo(&hostile);
        assert!(echo.chars().count() <= 65);
        assert!(echo.ends_with('…'));
    }

    #[test]
    fn unknown_scalar_base_lists_all_admitted_bases() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("lekalo/modules/game")).expect("mkdir");
        std::fs::write(
            dir.path().join("lekalo/project.yaml"),
            "schema_version: \"0.2.16\"\ndefinitions:\n  - id: game_app\n    kind: project\n    version: 1\n    description: \"Game project\"\n",
        )
        .expect("write project");
        std::fs::write(
            dir.path().join("lekalo/modules/game/module.yaml"),
            "schema_version: \"0.2.16\"\ndefinitions:\n  - id: game\n    kind: module\n    version: 1\n    description: \"Game module\"\n",
        )
        .expect("write module");
        std::fs::write(
            dir.path().join("lekalo/modules/game/entities.yaml"),
            "schema_version: \"0.2.16\"\ndefinitions:\n  - id: game.rubles\n    kind: scalar\n    version: 1\n    description: \"Money in rubles\"\n    base: integer\n",
        )
        .expect("write entities");

        let model = crate::loader::normalize_captured_root(dir.path()).expect("model normalizes");
        let failure = crate::ir::compile(&model).expect_err("integer base must fail IR compile");
        let output = failure.into_result();
        assert_eq!(output.status(), crate::result::Status::Invalid);
        let envelope: serde_json::Value =
            serde_json::from_str(&output.to_json_string()).expect("envelope parses");
        assert_eq!(envelope["diagnostics"][0]["code"], "LEK-IR-006");
        assert_eq!(envelope["diagnostics"][0]["id"], "ir.value-invalid");
        assert_eq!(envelope["diagnostics"][0]["data"]["detail"], "base-unknown");
        assert_eq!(envelope["diagnostics"][0]["data"]["value"], "integer");

        let human = output.to_human_string("lekalo");
        assert!(human.contains("integer"), "got: {human}");
        for base in [
            "string", "number", "boolean", "date", "datetime", "uuid", "uri",
        ] {
            assert!(human.contains(base), "missing base {base} in: {human}");
        }
    }

    #[test]
    fn model_0_8_0_refuses_integer_scalar_base_with_upgrade_hint() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("lekalo/modules/game")).expect("mkdir");
        std::fs::write(
            dir.path().join("lekalo/project.yaml"),
            "schema_version: \"0.8.0\"\ndefinitions:\n  - id: game_app\n    kind: project\n    version: 1\n    description: \"Game project\"\n",
        )
        .expect("write project");
        std::fs::write(
            dir.path().join("lekalo/modules/game/module.yaml"),
            "schema_version: \"0.8.0\"\ndefinitions:\n  - id: game\n    kind: module\n    version: 1\n    description: \"Game module\"\n",
        )
        .expect("write module");
        std::fs::write(
            dir.path().join("lekalo/modules/game/entities.yaml"),
            "schema_version: \"0.8.0\"\ndefinitions:\n  - id: game.rubles\n    kind: scalar\n    version: 1\n    base: integer\n",
        )
        .expect("write entities");

        let model = crate::loader::normalize_captured_root(dir.path()).expect("model normalizes");
        let failure = crate::ir::compile(&model).expect_err("0.8.0 must refuse integer base");
        let output = failure.into_result();
        let human = output.to_human_string("lekalo");
        assert!(human.contains("1.3.6"), "got: {human}");
    }

    #[test]
    fn model_1_3_6_admits_integer_scalar_base_and_validates_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("lekalo/modules/game")).expect("mkdir");
        std::fs::write(
            dir.path().join("lekalo/project.yaml"),
            "schema_version: \"1.3.6\"\ndefinitions:\n  - id: game_app\n    kind: project\n    version: 1\n    description: \"Game project\"\n",
        )
        .expect("write project");
        std::fs::write(
            dir.path().join("lekalo/modules/game/module.yaml"),
            "schema_version: \"1.3.6\"\ndefinitions:\n  - id: game\n    kind: module\n    version: 1\n    description: \"Game module\"\n",
        )
        .expect("write module");
        std::fs::write(
            dir.path().join("lekalo/modules/game/entities.yaml"),
            "schema_version: \"1.3.6\"\ndefinitions:\n  - id: game.rubles\n    kind: scalar\n    version: 1\n    base: integer\n  - id: game.wallet\n    kind: value-object\n    version: 1\n    fields:\n      - name: balance\n        type: game.rubles\n        required: true\n        default: 42\n",
        )
        .expect("write entities");

        let model = crate::loader::normalize_captured_root(dir.path()).expect("model normalizes");
        assert_eq!(model.model_version, crate::loader::ModelVersion::V1_3_6);
        let compiled = crate::ir::compile(&model).expect("1.3.6 compiles integer scalar");
        assert!(compiled.project.has_integer_scalars());
        let json = compiled.project.to_canonical_json();
        assert!(json.contains("\"contract\":\"dev.lekalo.ir@1.3.6\""));
        assert!(json.contains("\"modelVersion\":\"1.3.6\""));
        assert!(json.contains("\"base\":\"integer\""));

        // Non-integer default (e.g. string) on an integer scalar must fail semantic validation.
        std::fs::write(
            dir.path().join("lekalo/modules/game/entities.yaml"),
            "schema_version: \"1.3.6\"\ndefinitions:\n  - id: game.rubles\n    kind: scalar\n    version: 1\n    base: integer\n  - id: game.wallet\n    kind: value-object\n    version: 1\n    fields:\n      - name: balance\n        type: game.rubles\n        required: true\n        default: \"42\"\n",
        )
        .expect("write entities with string default");
        let bad_model =
            crate::loader::normalize_captured_root(dir.path()).expect("model normalizes");
        let failure =
            crate::ir::compile(&bad_model).expect_err("string default must fail integer base");
        assert_eq!(
            failure.into_result().status(),
            crate::result::Status::Invalid
        );
    }
}
