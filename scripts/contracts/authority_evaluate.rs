use crate::authority_matrix::{valid_digest, Kind, Matrix};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;

type Shape = std::result::Result<(), String>;

const ACTIONS: &[&str] = &["read", "write", "sync", "claim", "promote", "adopt"];
const CONTEXT: &[&str] = &["context"];

#[derive(Serialize)]
pub struct Decision {
    pub allowed: bool,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<String>,
}

impl Decision {
    fn new(allowed: bool, code: impl Into<String>) -> Self {
        Self {
            allowed,
            code: code.into(),
            details: None,
        }
    }

    fn missing(code: &str, detail: &str) -> Self {
        Self {
            allowed: false,
            code: code.into(),
            details: Some(detail.into()),
        }
    }
}

fn shape(condition: bool, code: impl FnOnce() -> String) -> Shape {
    if condition {
        Ok(())
    } else {
        Err(code())
    }
}

fn exact(value: &Value, required: &[&str], optional: &[&str], label: &str) -> Shape {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("{label}.object-required"))?;
    for key in required {
        shape(fields.contains_key(*key), || {
            format!("{label}.{key}-required")
        })?;
    }
    for key in fields.keys() {
        shape(
            required.contains(&key.as_str()) || optional.contains(&key.as_str()),
            || format!("{label}.{key}-unexpected"),
        )?;
    }
    Ok(())
}

fn booleans(value: &Value, keys: &[&str], label: &str) -> Shape {
    for key in keys {
        shape(value[key].is_boolean(), || format!("{label}.{key}-boolean"))?;
    }
    Ok(())
}

fn validate_evidence(evidence: &Value) -> Shape {
    exact(
        evidence,
        &["explicitAdoption", "reviewed", "provenance"],
        &[],
        "evidence",
    )?;
    booleans(evidence, &["explicitAdoption", "reviewed"], "evidence")?;
    let provenance = &evidence["provenance"];
    exact(
        provenance,
        &["sourceRevision", "sourceDigest", "recordedBy"],
        &[],
        "provenance",
    )?;
    shape(
        provenance["sourceRevision"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        || "provenance.sourceRevision-nonempty-string".into(),
    )?;
    shape(
        provenance["sourceDigest"]
            .as_str()
            .is_some_and(|digest| valid_digest(digest, true)),
        || "provenance.sourceDigest-sha256".into(),
    )?;
    shape(
        provenance["recordedBy"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        || "provenance.recordedBy-nonempty-string".into(),
    )
}

struct Operation<'a> {
    input: &'a Value,
    action: &'a str,
    actor: &'a str,
}

impl<'a> Operation<'a> {
    fn read(input: &'a Value, matrix: &Matrix) -> std::result::Result<Self, String> {
        let fields = input.as_object().ok_or("operation.root-object-required")?;
        shape(fields.contains_key("action"), || {
            "operation.action-required".into()
        })?;
        let action = input["action"]
            .as_str()
            .filter(|action| ACTIONS.contains(action))
            .ok_or("operation.action-enum")?;
        let both_refs = ["source", "target"];
        let validate_ref = |label| Self::ref_shape(&input[label], label, matrix);
        match action {
            "read" => {
                exact(input, &["action", "actor", "source"], CONTEXT, "operation")?;
                validate_ref("source")?;
            }
            "write" => {
                exact(input, &["action", "actor", "target"], CONTEXT, "operation")?;
                validate_ref("target")?;
            }
            "sync" => {
                shape(fields.contains_key("direction"), || {
                    "operation.direction-required".into()
                })?;
                match input["direction"].as_str() {
                    Some("one-way") => exact(
                        input,
                        &["action", "actor", "direction", "source", "target"],
                        CONTEXT,
                        "operation",
                    )?,
                    Some("bidirectional") => {
                        exact(
                            input,
                            &[
                                "action",
                                "actor",
                                "direction",
                                "automatic",
                                "writesCanonical",
                                "source",
                                "target",
                                "reports",
                            ],
                            CONTEXT,
                            "operation",
                        )?;
                        booleans(input, &["automatic", "writesCanonical"], "operation")?;
                        let reports = &input["reports"];
                        let report_keys = &["loss", "conflict", "provenance"];
                        exact(reports, report_keys, &[], "reports")?;
                        booleans(reports, report_keys, "reports")?;
                    }
                    _ => return Err("operation.direction-enum".into()),
                }
                for label in both_refs {
                    validate_ref(label)?;
                }
            }
            "claim" => {
                exact(
                    input,
                    &["action", "actor", "substitute", "source", "target"],
                    CONTEXT,
                    "operation",
                )?;
                booleans(input, &["substitute"], "operation")?;
                for label in both_refs {
                    validate_ref(label)?;
                }
            }
            "promote" | "adopt" => {
                exact(
                    input,
                    &["action", "actor", "source", "target", "evidence"],
                    &[],
                    "operation",
                )?;
                for label in both_refs {
                    validate_ref(label)?;
                }
                validate_evidence(&input["evidence"])?;
            }
            _ => unreachable!(),
        }
        let actor = input["actor"]
            .as_str()
            .filter(|actor| matrix.actors.iter().any(|known| known == actor))
            .ok_or("operation.actor-enum")?;
        if let Some(context) = input.get("context") {
            exact(context, &["hlvLayoutConfirmed"], &[], "context")?;
            booleans(context, &["hlvLayoutConfirmed"], "context")?;
        }
        Ok(Self {
            input,
            action,
            actor,
        })
    }

    fn ref_shape(reference: &Value, label: &str, matrix: &Matrix) -> Shape {
        exact(reference, &["artifactKind", "path"], &[], label)?;
        shape(
            reference["artifactKind"]
                .as_str()
                .and_then(|id| matrix.kind(id))
                .is_some(),
            || format!("{label}.artifactKind-enum"),
        )?;
        shape(reference["path"].is_string(), || {
            format!("{label}.path-string")
        })
    }

    fn actor_denied(&self, label: &str) -> String {
        match (self.action, label) {
            ("promote", "target") => "promote.target-owner-required".into(),
            ("adopt", "target") => "adopt.kind-pair-or-actor-unsupported".into(),
            ("promote" | "adopt", _) => format!("{}.{label}-reader-not-allowed", self.action),
            _ => format!("{}.actor-not-allowed", self.action),
        }
    }

    fn ref_kind<'m>(
        &self,
        matrix: &'m Matrix,
        label: &str,
    ) -> std::result::Result<&'m Kind, String> {
        let reference = &self.input[label];
        let kind = matrix
            .kind(reference["artifactKind"].as_str().unwrap())
            .unwrap();
        let path = reference["path"].as_str().unwrap();
        shape(valid_logical_path(path), || format!("{label}.path-invalid"))?;
        shape(kind.path_allowed(path), || {
            format!("{label}.path-not-allowed")
        })?;
        let boundary = matrix
            .boundary(kind, path, &self.input["context"])
            .map_err(|code| format!("{label}.{code}"))?;
        let read = label == "source"
            || self.action == "claim"
            || self.action == "sync" && self.input["direction"] == "bidirectional";
        let actor_allowed = |actors: &[String]| actors.iter().any(|actor| actor == self.actor);
        if let Some(boundary) = boundary {
            shape(boundary.owner == kind.canonical_owner, || {
                format!("{label}.boundary-owner-mismatch")
            })?;
            shape(boundary.artifact_kinds.contains(&kind.id), || {
                format!("{label}.boundary-kind-not-allowed")
            })?;
            shape(actor_allowed(boundary.actors(read)), || {
                self.actor_denied(label)
            })?;
        }
        shape(actor_allowed(kind.actors(read)), || {
            self.actor_denied(label)
        })?;
        Ok(kind)
    }

    fn evidence(&self, required: &[String], code: &str) -> Option<Decision> {
        let evidence = &self.input["evidence"];
        required
            .iter()
            .find(|key| {
                if *key == "provenance" {
                    evidence.get(*key).is_none()
                } else {
                    evidence[*key] != true
                }
            })
            .map(|key| Decision::missing(code, key))
    }

    fn one_way_sync(&self, matrix: &Matrix, source: &Kind, target: &Kind) -> Decision {
        let code = match (
            source.id.as_str(),
            target.id.as_str(),
            target.classification.as_str(),
        ) {
            ("generated.code", "source-native.source-code", "canonical" | "direct-evidence") => {
                "generated.explicit-adoption-required"
            }
            (
                "lekalo.observed-model-draft",
                "lekalo.semantic-model",
                "canonical" | "direct-evidence",
            ) => "adoption.explicit-action-required",
            (_, _, "canonical" | "direct-evidence") => {
                if matches!(
                    source.classification.as_str(),
                    "derived" | "cached" | "runtime-only"
                ) {
                    "sync.noncanonical-to-authoritative-forbidden"
                } else {
                    "sync.authoritative-target-forbidden"
                }
            }
            _ if !matrix
                .sync_policy
                .allowed_source_classifications
                .contains(&source.classification) =>
            {
                "sync.source-classification-forbidden"
            }
            _ if !matrix
                .sync_policy
                .allowed_target_classifications
                .contains(&target.classification) =>
            {
                "sync.target-classification-forbidden"
            }
            _ => return Decision::new(true, "sync.allowed"),
        };
        Decision::new(false, code)
    }

    fn bidirectional_sync(&self, matrix: &Matrix) -> Decision {
        if self.input["automatic"] == true {
            return Decision::new(false, "sync.bidirectional-automatic-forbidden");
        }
        if let Some(report) = matrix
            .sync_policy
            .required_reconciliation_reports
            .iter()
            .find(|report| self.input["reports"][*report] != true)
        {
            return Decision::missing("sync.reports-required", report);
        }
        if self.input["writesCanonical"] == true {
            return Decision::new(false, "sync.reconciliation-canonical-write-forbidden");
        }
        Decision::new(true, "sync.reconciliation-proposal-allowed")
    }

    fn decide(&self, matrix: &Matrix) -> std::result::Result<Decision, String> {
        if self.action == "write" {
            self.ref_kind(matrix, "target")?;
            return Ok(Decision::new(true, "write.allowed"));
        }
        let source = self.ref_kind(matrix, "source")?;
        if self.action == "read" {
            return Ok(Decision::new(true, "read.allowed"));
        }
        let target = self.ref_kind(matrix, "target")?;
        Ok(match self.action {
            "claim" if self.input["substitute"] != matrix.required_substitute() => {
                Decision::new(false, "claim.substitution-forbidden")
            }
            "claim" => Decision::new(true, "claim.reference-allowed"),
            "promote"
                if source.id != "generated.code" || target.id != "source-native.source-code" =>
            {
                Decision::new(false, "promote.kind-pair-unsupported")
            }
            "promote" if self.actor != target.canonical_owner => {
                Decision::new(false, "promote.target-owner-required")
            }
            "promote" => self
                .evidence(
                    &matrix.generated_promotion_policy.required_evidence,
                    "promote.evidence-required",
                )
                .unwrap_or_else(|| Decision::new(true, "promote.allowed")),
            "adopt" => {
                let policy = &matrix.brownfield_adoption_policy;
                if source.id != policy.source_kind
                    || target.id != policy.target_kind
                    || self.actor != policy.actor
                {
                    Decision::new(false, "adopt.kind-pair-or-actor-unsupported")
                } else {
                    self.evidence(&policy.required_evidence, "adopt.evidence-required")
                        .unwrap_or_else(|| Decision::new(true, "adopt.allowed"))
                }
            }
            "sync" if self.input["direction"] == "bidirectional" => self.bidirectional_sync(matrix),
            "sync" => self.one_way_sync(matrix, source, target),
            _ => unreachable!(),
        })
    }
}

fn valid_logical_path(value: &str) -> bool {
    static ENCODED_ALIAS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)%(?:2e|2f|5c)").unwrap());
    static SHORT_ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"~[0-9]").unwrap());
    static DEVICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\A(?:con|prn|aux|nul|clock\$|conin\$|conout\$|com[1-9¹²³]|lpt[1-9¹²³])\z")
            .unwrap()
    });
    if value.contains('\\')
        || value.bytes().any(|byte| byte.is_ascii_control())
        || ENCODED_ALIAS.is_match(value)
    {
        return false;
    }
    value.split('/').all(|segment| {
        !segment.is_empty()
            && !segment.ends_with(['.', ' '])
            && !segment.contains(':')
            && !SHORT_ALIAS.is_match(segment)
            && !DEVICE.is_match(
                segment
                    .split('.')
                    .next()
                    .unwrap()
                    .trim_end_matches(['.', ' ']),
            )
    })
}

impl Matrix {
    pub fn evaluate(&self, input: &Value) -> std::result::Result<Decision, String> {
        let operation = Operation::read(input, self)?;
        Ok(operation
            .decide(self)
            .unwrap_or_else(|code| Decision::new(false, code)))
    }
}
