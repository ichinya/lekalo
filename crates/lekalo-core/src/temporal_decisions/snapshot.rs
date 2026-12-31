//! Portable immutable decision snapshots, integrity verification, and
//! bounded replay checks (issue #215, ADR-0052).
//!
//! Snapshotting is strictly separate from pure evaluation:
//! - Decision evidence records WHAT happened (winner, no-match, conflict,
//!   or legitimate null outcome) with provenance and canonical integrity digest.
//! - Input fact projection uses an explicit allowlist and omits undeclared,
//!   restricted, or PII fields by default.
//! - Replay material is optional and explicit; replaying without complete
//!   replay material fails closed (`replay-material-missing`) and NEVER claims
//!   replay succeeded.

use super::evaluate::evaluate_decision_set;
use super::types::{
    canonical_json_bytes, sha256_hex, sha256_prefixed, BusinessRecordRef, DecisionEvidence,
    DecisionSet, DecisionSnapshot, EvaluationInput, EvaluationReport, FactBag, InputFactProjection,
    PersistenceBoundary, PrivacyClass, Provenance, ReplayCompleteness, ReplayMaterial,
    ReplayStatus, SnapshotReplayReport, SnapshotVerifyReport, Timing, SEMANTICS_VERSION,
    SNAPSHOT_IDENTITY, SNAPSHOT_SCHEMA_VERSION,
};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct SnapshotOptions {
    pub business_record_ref: BusinessRecordRef,
    pub atomicity_required: bool,
    pub retention_policy: String,
    pub include_replay_material: bool,
    /// Explicit authorization to freeze allowlisted PII/restricted facts for private retention.
    pub include_private_replay_material: bool,
    /// Optional dependency version pins recorded in replay material.
    pub dependency_versions: BTreeMap<String, String>,
    /// Override replay completeness (e.g. `Partial` when external deps were not frozen).
    pub replay_completeness: ReplayCompleteness,
}

impl SnapshotOptions {
    pub fn for_business_record(
        kind: impl Into<String>,
        id: impl Into<String>,
        association: impl Into<String>,
    ) -> Self {
        Self {
            business_record_ref: BusinessRecordRef {
                kind: kind.into(),
                id: id.into(),
                association: association.into(),
            },
            atomicity_required: true,
            retention_policy: "application-defined-explicit-projection".to_owned(),
            include_replay_material: false,
            include_private_replay_material: false,
            dependency_versions: BTreeMap::new(),
            replay_completeness: ReplayCompleteness::Complete,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotPayloadForDigest<'a> {
    schema_version: &'a str,
    identity: &'a str,
    provenance: &'a Provenance,
    timing: &'a Timing,
    business_record_ref: &'a BusinessRecordRef,
    persistence_boundary: &'a PersistenceBoundary,
    decision_evidence: &'a DecisionEvidence,
    input_fact_projection: &'a InputFactProjection,
    replay_material: &'a Option<ReplayMaterial>,
}

/// Build an explicit privacy-safe projection of input facts based on the
/// decision set's allowlist (`includeInReplayProjection: true` and not
/// `restricted` / `pii`). Live objects are NEVER implicitly dumped.
pub fn project_input_facts(
    set: &DecisionSet,
    subject: &BTreeMap<String, super::types::TypedValue>,
    context: &BTreeMap<String, super::types::TypedValue>,
    retention_policy: &str,
) -> Result<InputFactProjection, String> {
    let mut projected = FactBag::default();
    let mut omitted_fields = Vec::new();

    for (key, value) in subject {
        value
            .validate_portable(0)
            .map_err(|e| format!("non-portable subject.{key}: {e}"))?;
        let allowed = set.inputs.subject.get(key).is_some_and(|spec| {
            spec.include_in_replay_projection
                && !matches!(spec.privacy, PrivacyClass::Restricted | PrivacyClass::Pii)
        });
        if allowed {
            projected.subject.insert(key.clone(), value.canonicalize()?);
        } else {
            omitted_fields.push(format!("subject.{key}"));
        }
    }

    for (key, value) in context {
        value
            .validate_portable(0)
            .map_err(|e| format!("non-portable context.{key}: {e}"))?;
        let allowed = set.inputs.context.get(key).is_some_and(|spec| {
            spec.include_in_replay_projection
                && !matches!(spec.privacy, PrivacyClass::Restricted | PrivacyClass::Pii)
        });
        if allowed {
            projected.context.insert(key.clone(), value.canonicalize()?);
        } else {
            omitted_fields.push(format!("context.{key}"));
        }
    }

    omitted_fields.sort();

    Ok(InputFactProjection {
        mode: "explicit-allowlist".to_owned(),
        projected_facts: projected,
        omitted_fields,
        retention_policy: retention_policy.to_owned(),
        privacy_notice: "Only explicitly allowlisted non-PII/non-restricted facts are projected. Integrity digests do not replace source data or grant retention/export authority.".to_owned(),
    })
}

/// Create a portable immutable snapshot from an already-completed pure
/// evaluation (recording is explicitly separated from evaluation).
pub fn create_snapshot(
    set: &DecisionSet,
    evaluation: &EvaluationReport,
    input: &EvaluationInput,
    options: &SnapshotOptions,
) -> Result<DecisionSnapshot, String> {
    if options.business_record_ref.kind.trim().is_empty()
        || options.business_record_ref.id.trim().is_empty()
        || options.business_record_ref.association.trim().is_empty()
    {
        return Err("businessRecordRef kind, id, and association must be non-empty".to_owned());
    }

    if options.include_private_replay_material
        && (!options.include_replay_material
            || options.retention_policy.trim().is_empty()
            || options.retention_policy.trim() == "application-defined-explicit-projection")
    {
        return Err(
            "private replay material requires replay material and an explicit private retention policy"
                .to_owned(),
        );
    }

    // Apply the exact projection policy in force when the decision was evaluated.
    if evaluation.provenance != set.provenance()? {
        return Err("decision set does not match evaluation provenance".to_owned());
    }

    let decision_evidence = DecisionEvidence {
        outcome_type_kind: set.outcome_type.kind,
        outcome_nullable: set.outcome_type.nullable,
        resolution: evaluation.resolution.clone(),
        candidates: evaluation.candidates.clone(),
    };

    let input_fact_projection = project_input_facts(
        set,
        &input.subject,
        &input.context,
        &options.retention_policy,
    )?;

    let replay_material = if options.include_replay_material {
        let mut frozen = input_fact_projection.projected_facts.clone();
        let mut limitations = vec![
            "Replay reproduces the portable reference semantics only when the exact pinned decision set and frozen inputs are supplied.".to_owned(),
        ];

        // The normal replay option freezes only the privacy-safe projection.
        // Sensitive values require a second explicit opt-in and must still be
        // declared and replay-allowlisted. Never silently retain arbitrary input facts.
        if options.include_private_replay_material {
            for (key, value) in &input.subject {
                if set
                    .inputs
                    .subject
                    .get(key)
                    .is_some_and(|spec| spec.include_in_replay_projection)
                {
                    frozen.subject.insert(key.clone(), value.canonicalize()?);
                }
            }
            for (key, value) in &input.context {
                if set
                    .inputs
                    .context
                    .get(key)
                    .is_some_and(|spec| spec.include_in_replay_projection)
                {
                    frozen.context.insert(key.clone(), value.canonicalize()?);
                }
            }
            limitations.push(
                "Private replay material was explicitly requested; treat this snapshot as private under the declared retention policy, not as a shareable diagnostic."
                    .to_owned(),
            );
        }
        frozen.validate_portable()?;
        let facts_omitted = frozen.subject.len() != input.subject.len()
            || frozen.context.len() != input.context.len();
        if facts_omitted {
            limitations.push(
                "One or more input facts were excluded from replay material by the replay allowlist or privacy policy."
                    .to_owned(),
            );
        }
        // The replay contract does not freeze operational faults. Even when
        // every data fact is retained, a fault-bearing evaluation is partial.
        if !input.operational_faults.is_empty() {
            let notice = "Operational faults are not frozen by this replay contract.";
            limitations.push(notice.to_owned());
        }
        let completeness = if facts_omitted || !input.operational_faults.is_empty() {
            ReplayCompleteness::Partial
        } else {
            options.replay_completeness
        };
        if completeness == ReplayCompleteness::Partial {
            limitations.push(
                "Replay material is marked partial; replay must fail closed rather than claiming reproducibility.".to_owned(),
            );
        }
        Some(ReplayMaterial {
            completeness,
            frozen_inputs: frozen,
            dependency_versions: options.dependency_versions.clone(),
            executable_semantics_version: evaluation.provenance.semantics_version.clone(),
            limitations,
        })
    } else {
        None
    };

    let persistence_boundary = PersistenceBoundary {
        owner: "application".to_owned(),
        atomicity_required: options.atomicity_required,
        canonical_model_unmodified: true,
        note: if options.atomicity_required {
            format!(
                "Application owns atomic persistence of {} '{}' together with this snapshot; snapshot is runtime evidence and never mutates canonical Model, requirements, or workflow state.",
                options.business_record_ref.kind, options.business_record_ref.id
            )
        } else {
            format!(
                "Application owns persistence of {} '{}' and this snapshot; snapshot is runtime evidence and never mutates canonical Model, requirements, or workflow state.",
                options.business_record_ref.kind, options.business_record_ref.id
            )
        },
    };

    let payload = SnapshotPayloadForDigest {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        identity: SNAPSHOT_IDENTITY,
        provenance: &evaluation.provenance,
        timing: &evaluation.timing,
        business_record_ref: &options.business_record_ref,
        persistence_boundary: &persistence_boundary,
        decision_evidence: &decision_evidence,
        input_fact_projection: &input_fact_projection,
        replay_material: &replay_material,
    };

    let canonical_payload = canonical_json_bytes(&payload)?;
    let hex = sha256_hex(&canonical_payload);
    let integrity_digest = format!("sha256:{hex}");
    let snapshot_id = format!("tds-{hex}");

    let snapshot = DecisionSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
        identity: SNAPSHOT_IDENTITY.to_owned(),
        snapshot_id,
        integrity_digest,
        provenance: evaluation.provenance.clone(),
        timing: evaluation.timing.clone(),
        business_record_ref: options.business_record_ref.clone(),
        persistence_boundary,
        decision_evidence,
        input_fact_projection,
        replay_material,
    };

    let final_bytes = canonical_json_bytes(&snapshot)?;
    if final_bytes.len() > set.limits.max_snapshot_bytes {
        return Err(format!(
            "snapshot canonical size {} bytes exceeds maxSnapshotBytes limit {}",
            final_bytes.len(),
            set.limits.max_snapshot_bytes
        ));
    }

    Ok(snapshot)
}

/// Verify snapshot integrity digest, canonical ID binding, portability limits,
/// and replay-material presence without executing any rules.
pub fn verify_snapshot(snapshot: &DecisionSnapshot) -> Result<SnapshotVerifyReport, String> {
    let mut issues = Vec::new();
    if snapshot.schema_version != SNAPSHOT_SCHEMA_VERSION {
        issues.push(format!(
            "unexpected schemaVersion '{}', expected '{SNAPSHOT_SCHEMA_VERSION}'",
            snapshot.schema_version
        ));
    }
    if snapshot.identity != SNAPSHOT_IDENTITY {
        issues.push(format!(
            "unexpected identity '{}', expected '{SNAPSHOT_IDENTITY}'",
            snapshot.identity
        ));
    }
    if !snapshot.persistence_boundary.canonical_model_unmodified {
        issues.push("persistenceBoundary.canonicalModelUnmodified must be true".to_owned());
    }

    if let Err(err) = snapshot
        .input_fact_projection
        .projected_facts
        .validate_portable()
    {
        issues.push(format!("non-portable projectedFacts: {err}"));
    }
    if let Some(rm) = &snapshot.replay_material {
        if let Err(err) = rm.frozen_inputs.validate_portable() {
            issues.push(format!("non-portable replayMaterial.frozenInputs: {err}"));
        }
    }
    if let Some(outcome) = &snapshot.decision_evidence.resolution.outcome {
        if let Err(err) = outcome.validate_portable(0) {
            issues.push(format!("non-portable resolution.outcome: {err}"));
        }
    }

    let payload = SnapshotPayloadForDigest {
        schema_version: &snapshot.schema_version,
        identity: &snapshot.identity,
        provenance: &snapshot.provenance,
        timing: &snapshot.timing,
        business_record_ref: &snapshot.business_record_ref,
        persistence_boundary: &snapshot.persistence_boundary,
        decision_evidence: &snapshot.decision_evidence,
        input_fact_projection: &snapshot.input_fact_projection,
        replay_material: &snapshot.replay_material,
    };

    let bytes = canonical_json_bytes(&payload)?;
    let actual_hex = sha256_hex(&bytes);
    let actual_digest = format!("sha256:{actual_hex}");
    let expected_snapshot_id = format!("tds-{actual_hex}");

    if snapshot.integrity_digest != actual_digest {
        issues.push(format!(
            "integrityDigest mismatch: recorded '{}' != recomputed '{actual_digest}'",
            snapshot.integrity_digest
        ));
    }
    if snapshot.snapshot_id != expected_snapshot_id {
        issues.push(format!(
            "snapshotId mismatch: recorded '{}' != expected '{expected_snapshot_id}'",
            snapshot.snapshot_id
        ));
    }

    let has_complete_replay_material = snapshot
        .replay_material
        .as_ref()
        .is_some_and(|rm| rm.completeness == ReplayCompleteness::Complete);

    Ok(SnapshotVerifyReport {
        schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
        snapshot_id: snapshot.snapshot_id.clone(),
        valid: issues.is_empty(),
        expected_digest: snapshot.integrity_digest.clone(),
        actual_digest,
        has_complete_replay_material,
        issues,
    })
}

/// Attempt deterministic replay of a snapshot against a supplied decision set.
///
/// Fails closed:
/// - Invalid/tampered snapshot -> `invalid-snapshot`
/// - Missing or partial `replayMaterial` -> `replay-material-missing`
/// - Unsupported executable semantics version -> `unsupported`
/// - Complete replay material -> re-evaluates and returns `reproduced` or `diverged`.
pub fn replay_snapshot(
    set: &DecisionSet,
    snapshot: &DecisionSnapshot,
) -> Result<SnapshotReplayReport, String> {
    let verify = verify_snapshot(snapshot)?;
    let set_digest = set.digest()?;
    let decision_set_digest_match = set_digest == snapshot.provenance.decision_set_digest;
    let semantics_version_match = snapshot.provenance.semantics_version == SEMANTICS_VERSION
        && set.semantics_version == SEMANTICS_VERSION;

    if !verify.valid {
        return Ok(SnapshotReplayReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
            snapshot_id: snapshot.snapshot_id.clone(),
            status: ReplayStatus::InvalidSnapshot,
            decision_set_digest_match,
            semantics_version_match,
            outcome_matched: None,
            winner_matched: None,
            resolution_status_matched: None,
            explanation_matched: None,
            reason: format!(
                "Snapshot integrity verification failed: {}",
                verify.issues.join("; ")
            ),
            limitations: vec!["Tampered or malformed snapshots cannot be replayed.".to_owned()],
        });
    }

    let Some(replay_material) = &snapshot.replay_material else {
        return Ok(SnapshotReplayReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
            snapshot_id: snapshot.snapshot_id.clone(),
            status: ReplayStatus::ReplayMaterialMissing,
            decision_set_digest_match,
            semantics_version_match,
            outcome_matched: None,
            winner_matched: None,
            resolution_status_matched: None,
            explanation_matched: None,
            reason: "Snapshot preserves decision evidence only and carries no replayMaterial; replay cannot be claimed.".to_owned(),
            limitations: vec![
                "Reading decision evidence explains what was decided, but reproducing the calculation requires explicit frozen replayMaterial.".to_owned(),
            ],
        });
    };

    if replay_material.completeness != ReplayCompleteness::Complete {
        return Ok(SnapshotReplayReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
            snapshot_id: snapshot.snapshot_id.clone(),
            status: ReplayStatus::ReplayMaterialMissing,
            decision_set_digest_match,
            semantics_version_match,
            outcome_matched: None,
            winner_matched: None,
            resolution_status_matched: None,
            explanation_matched: None,
            reason: "Snapshot replayMaterial is marked partial; replay failed closed without claiming reproducibility.".to_owned(),
            limitations: replay_material.limitations.clone(),
        });
    }

    if replay_material.executable_semantics_version != SEMANTICS_VERSION || !semantics_version_match
    {
        return Ok(SnapshotReplayReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
            snapshot_id: snapshot.snapshot_id.clone(),
            status: ReplayStatus::Unsupported,
            decision_set_digest_match,
            semantics_version_match: false,
            outcome_matched: None,
            winner_matched: None,
            resolution_status_matched: None,
            explanation_matched: None,
            reason: format!(
                "Replay requires semantics '{}', but this reference evaluator implements '{SEMANTICS_VERSION}'.",
                replay_material.executable_semantics_version
            ),
            limitations: vec![
                "Historical replay across differing executable semantics versions is explicitly unsupported.".to_owned(),
            ],
        });
    }

    let replay_input = EvaluationInput {
        effective_at: snapshot.timing.effective_at.clone(),
        executed_at: snapshot.timing.executed_at.clone(),
        subject: replay_material.frozen_inputs.subject.clone(),
        context: replay_material.frozen_inputs.context.clone(),
        operational_faults: BTreeMap::new(),
    };

    let replayed = evaluate_decision_set(set, &replay_input)?;
    if replayed.resolution.status == super::types::ResolutionStatus::Unsupported {
        return Ok(SnapshotReplayReport {
            schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
            snapshot_id: snapshot.snapshot_id.clone(),
            status: ReplayStatus::Unsupported,
            decision_set_digest_match,
            semantics_version_match,
            outcome_matched: None,
            winner_matched: None,
            resolution_status_matched: None,
            explanation_matched: None,
            reason: "Replayed decision set contains unsupported/opaque capabilities that cannot be executed by the reference profile.".to_owned(),
            limitations: replayed.limitations,
        });
    }

    let outcome_matched = replayed.resolution.outcome_present
        == snapshot.decision_evidence.resolution.outcome_present
        && replayed.resolution.outcome == snapshot.decision_evidence.resolution.outcome;
    let winner_matched =
        replayed.resolution.winner_rule_id == snapshot.decision_evidence.resolution.winner_rule_id;
    let resolution_status_matched =
        replayed.resolution.status == snapshot.decision_evidence.resolution.status;
    let explanation_matched = replayed.candidates == snapshot.decision_evidence.candidates
        && replayed.resolution.reason == snapshot.decision_evidence.resolution.reason
        && replayed.resolution.reason_code == snapshot.decision_evidence.resolution.reason_code;

    let calculation_matched =
        outcome_matched && winner_matched && resolution_status_matched && explanation_matched;
    let reproduced = decision_set_digest_match && calculation_matched;

    let mut limitations = vec![
        "Replay executed under the deterministic reference profile with frozen inputs; does not prove historical external system state.".to_owned(),
    ];
    if !decision_set_digest_match {
        limitations.push(format!(
            "Supplied decision set digest '{set_digest}' differs from snapshot provenance digest '{}' (recalculation against modified rules).",
            snapshot.provenance.decision_set_digest
        ));
    }

    Ok(SnapshotReplayReport {
        schema_version: SNAPSHOT_SCHEMA_VERSION.to_owned(),
        snapshot_id: snapshot.snapshot_id.clone(),
        status: if reproduced {
            ReplayStatus::Reproduced
        } else {
            ReplayStatus::Diverged
        },
        decision_set_digest_match,
        semantics_version_match,
        outcome_matched: Some(outcome_matched),
        winner_matched: Some(winner_matched),
        resolution_status_matched: Some(resolution_status_matched),
        explanation_matched: Some(explanation_matched),
        reason: if reproduced {
            "Replayed evaluation exactly reproduced recorded outcome, winner, resolution status, and candidate explanations.".to_owned()
        } else if !decision_set_digest_match && calculation_matched {
            "Recalculation matched the recorded evidence, but the decision set digest differs; historical replay was not reproduced.".to_owned()
        } else {
            "Replayed evaluation diverged from recorded snapshot evidence.".to_owned()
        },
        limitations,
    })
}

/// Compute canonical evidence digest for a standalone `DecisionEvidence` record
/// (reused by #216 behavioral diff counterexamples without persistence coupling).
pub fn evidence_digest(evidence: &DecisionEvidence) -> Result<String, String> {
    let bytes = canonical_json_bytes(evidence)?;
    Ok(sha256_prefixed(&bytes))
}
