//! Structural and behavioral differential comparison between two pinned
//! temporal business decision set revisions over a frozen scenario corpus
//! (issue #216, ADR-0052).
//!
//! Aligns with issue #99 discipline (exact pins, error-is-not-diff,
//! privacy-safe counterexamples, explicit tested-domain bounds) as a bounded
//! temporal-rule profile without duplicating a general cross-target
//! equivalence engine.

use super::evaluate::evaluate_decision_set;
use super::snapshot::{evidence_digest, project_input_facts};
use super::types::{
    canonical_json_bytes, canonical_sha256, ApplicabilityStatus, BehavioralDiff,
    BehavioralDiffReport, BehavioralDiffSummary, CaseClassification, CaseDiff, CorpusPin,
    DecisionEvidence, DecisionSet, DiffCounterexample, DiffProvenance, DiffVerdict,
    EvaluationInput, EvaluationReport, ResolutionStatus, ResolutionSummary, RevisionPin, Rule,
    RuleModification, ScenarioCorpus, ScopeAndLimits, StructuralDiff, DIFF_IDENTITY,
    DIFF_SCHEMA_VERSION, SEMANTICS_VERSION,
};
use std::collections::{BTreeMap, BTreeSet};

/// Compare two pinned temporal business decision sets (`base` vs `candidate`)
/// on one frozen scenario corpus.
pub fn diff_decision_sets(
    base: &DecisionSet,
    candidate: &DecisionSet,
    corpus: &ScenarioCorpus,
) -> Result<BehavioralDiffReport, String> {
    let base_digest = base.digest()?;
    let candidate_digest = candidate.digest()?;
    let corpus_digest = canonical_sha256(corpus)?;

    let structural_diff = compute_structural_diff(base, candidate)?;

    let mut cases = Vec::with_capacity(corpus.cases.len());
    let mut summary = BehavioralDiffSummary {
        total_cases: corpus.cases.len(),
        ..BehavioralDiffSummary::default()
    };
    let mut tested_effective_dates = BTreeSet::new();
    let mut covered_base_rule_ids = BTreeSet::new();
    let mut covered_candidate_rule_ids = BTreeSet::new();

    for case in &corpus.cases {
        let input = EvaluationInput {
            effective_at: case.effective_at.clone(),
            executed_at: case.executed_at.clone(),
            subject: case.subject.clone(),
            context: case.context.clone(),
            operational_faults: case.operational_faults.clone(),
        };

        let base_eval = evaluate_decision_set(base, &input)?;
        let cand_eval = evaluate_decision_set(candidate, &input)?;
        tested_effective_dates.insert(base_eval.timing.effective_at.clone());

        for c in &base_eval.candidates {
            if c.applicability == ApplicabilityStatus::Applicable {
                covered_base_rule_ids.insert(c.rule_id.clone());
            }
        }
        for c in &cand_eval.candidates {
            if c.applicability == ApplicabilityStatus::Applicable {
                covered_candidate_rule_ids.insert(c.rule_id.clone());
            }
        }

        let (classification, change_tags) = classify_case(&base_eval, &cand_eval);
        match classification {
            CaseClassification::Unchanged => summary.unchanged += 1,
            CaseClassification::OutcomeChanged => summary.outcome_changed += 1,
            CaseClassification::WinnerChangedSameOutcome => {
                summary.winner_changed_same_outcome += 1
            }
            CaseClassification::ReasonChangedSameWinner => summary.reason_changed_same_winner += 1,
            CaseClassification::ResolutionTransition => summary.resolution_transition += 1,
            CaseClassification::ApplicabilityChanged => summary.applicability_changed += 1,
            CaseClassification::ErrorOrUnsupported => summary.error_or_unsupported += 1,
        }

        let base_summary = to_resolution_summary(&base_eval);
        let cand_summary = to_resolution_summary(&cand_eval);

        let counterexample = if classification == CaseClassification::Unchanged {
            None
        } else {
            // Privacy-safe projection: allow only facts permitted by BOTH revisions'
            // explicit non-PII/non-restricted allowlists.
            let proj_base =
                project_input_facts(base, &case.subject, &case.context, "diff-counterexample")?;
            let proj_cand = project_input_facts(
                candidate,
                &case.subject,
                &case.context,
                "diff-counterexample",
            )?;
            let mut safe_facts = super::types::FactBag::default();
            let mut omitted = BTreeSet::new();
            for (k, v) in &proj_cand.projected_facts.subject {
                if proj_base.projected_facts.subject.contains_key(k) {
                    safe_facts.subject.insert(k.clone(), v.clone());
                } else {
                    omitted.insert(format!("subject.{k}"));
                }
            }
            for (k, v) in &proj_cand.projected_facts.context {
                if proj_base.projected_facts.context.contains_key(k) {
                    safe_facts.context.insert(k.clone(), v.clone());
                } else {
                    omitted.insert(format!("context.{k}"));
                }
            }
            for f in proj_base
                .omitted_fields
                .into_iter()
                .chain(proj_cand.omitted_fields.into_iter())
            {
                omitted.insert(f);
            }

            let base_evidence = DecisionEvidence {
                outcome_type_kind: base.outcome_type.kind,
                outcome_nullable: base.outcome_type.nullable,
                resolution: base_eval.resolution.clone(),
                candidates: base_eval.candidates.clone(),
            };
            let cand_evidence = DecisionEvidence {
                outcome_type_kind: candidate.outcome_type.kind,
                outcome_nullable: candidate.outcome_type.nullable,
                resolution: cand_eval.resolution.clone(),
                candidates: cand_eval.candidates.clone(),
            };

            Some(DiffCounterexample {
                privacy_safe: true,
                effective_at: base_eval.timing.effective_at.clone(),
                projected_facts: safe_facts,
                omitted_fields: omitted.into_iter().collect(),
                base_evidence_digest: evidence_digest(&base_evidence)?,
                candidate_evidence_digest: evidence_digest(&cand_evidence)?,
                base_resolution: base_summary.clone(),
                candidate_resolution: cand_summary.clone(),
            })
        };

        cases.push(CaseDiff {
            case_id: case.case_id.clone(),
            description: case.description.clone(),
            effective_at: base_eval.timing.effective_at.clone(),
            classification,
            change_tags,
            base: base_summary,
            candidate: cand_summary,
            counterexample,
        });
    }

    // Operational failure or unsupported NEVER becomes proven equivalence or
    // proven behavioral difference: overall verdict stays `inconclusive`.
    let verdict = if summary.error_or_unsupported > 0 {
        DiffVerdict::Inconclusive
    } else if summary.unchanged == summary.total_cases {
        DiffVerdict::EquivalentOnTestedCorpus
    } else {
        DiffVerdict::BehaviorChanged
    };

    let mut uncovered_candidate_rule_ids = Vec::new();
    let mut all_cand_ids: Vec<String> = candidate.rules.iter().map(|r| r.id.clone()).collect();
    all_cand_ids.sort();
    for rid in all_cand_ids {
        if !covered_candidate_rule_ids.contains(&rid) {
            uncovered_candidate_rule_ids.push(rid);
        }
    }

    let mut limitations = vec![
        "Conclusions apply strictly to the tested frozen scenario corpus; sampled equivalence on this corpus does NOT prove universal equivalence across untested dates or inputs.".to_owned(),
    ];
    if summary.error_or_unsupported > 0 {
        limitations.push(format!(
            "{} case(s) encountered operational-error or unsupported capabilities and are reported as inconclusive rather than proven equivalence or behavioral difference.",
            summary.error_or_unsupported
        ));
    }
    if !uncovered_candidate_rule_ids.is_empty() {
        limitations.push(format!(
            "{} candidate rule(s) were never applicable in the tested corpus: {}.",
            uncovered_candidate_rule_ids.len(),
            uncovered_candidate_rule_ids.join(", ")
        ));
    }

    Ok(BehavioralDiffReport {
        schema_version: DIFF_SCHEMA_VERSION.to_owned(),
        identity: DIFF_IDENTITY.to_owned(),
        provenance: DiffProvenance {
            base: RevisionPin {
                decision_set_id: base.id.clone(),
                decision_set_digest: base_digest,
                policy_version: base.policy_version.clone(),
                implementation_revision: base.implementation_revision.clone(),
            },
            candidate: RevisionPin {
                decision_set_id: candidate.id.clone(),
                decision_set_digest: candidate_digest,
                policy_version: candidate.policy_version.clone(),
                implementation_revision: candidate.implementation_revision.clone(),
            },
            corpus: CorpusPin {
                id: corpus.id.clone(),
                digest: corpus_digest,
                case_count: corpus.cases.len(),
            },
            semantics_version: SEMANTICS_VERSION.to_owned(),
            implementation_revision: format!(
                "{} -> {}",
                base.implementation_revision, candidate.implementation_revision
            ),
        },
        structural_diff,
        behavioral_diff: BehavioralDiff {
            verdict,
            summary,
            cases,
        },
        scope_and_limits: ScopeAndLimits {
            tested_corpus_only: true,
            universal_equivalence_claimed: false,
            tested_effective_dates: tested_effective_dates.into_iter().collect(),
            covered_base_rule_ids: covered_base_rule_ids.into_iter().collect(),
            covered_candidate_rule_ids: covered_candidate_rule_ids.into_iter().collect(),
            uncovered_candidate_rule_ids,
            issue99_boundary_note: "Bounded temporal-rule differential profile aligned with issue #99 verification principles (pinned provenance, error-is-not-diff, privacy-safe counterexamples, tested-domain limits); does not duplicate the general cross-target equivalence engine.".to_owned(),
            limitations,
        },
    })
}

fn compute_structural_diff(
    base: &DecisionSet,
    candidate: &DecisionSet,
) -> Result<StructuralDiff, String> {
    let mut set_level_changes = Vec::new();
    if base.policy_version != candidate.policy_version {
        set_level_changes.push("policyVersion".to_owned());
    }
    if base.implementation_revision != candidate.implementation_revision {
        set_level_changes.push("implementationRevision".to_owned());
    }
    if base.coverage_policy != candidate.coverage_policy {
        set_level_changes.push("coveragePolicy".to_owned());
    }
    if base.outcome_type != candidate.outcome_type {
        set_level_changes.push("outcomeType".to_owned());
    }
    if base.inputs != candidate.inputs {
        set_level_changes.push("inputs".to_owned());
    }

    let base_map: BTreeMap<&str, &Rule> = base.rules.iter().map(|r| (r.id.as_str(), r)).collect();
    let cand_map: BTreeMap<&str, &Rule> =
        candidate.rules.iter().map(|r| (r.id.as_str(), r)).collect();

    let mut rules_added = Vec::new();
    let mut rules_removed = Vec::new();
    let mut rules_modified = Vec::new();

    for &id in cand_map.keys() {
        if !base_map.contains_key(id) {
            rules_added.push(id.to_owned());
        }
    }
    for &id in base_map.keys() {
        if !cand_map.contains_key(id) {
            rules_removed.push(id.to_owned());
        }
    }
    for (&id, &b_rule) in &base_map {
        if let Some(&c_rule) = cand_map.get(id) {
            let mut changed_fields = Vec::new();
            if b_rule.policy_version != c_rule.policy_version {
                changed_fields.push("policyVersion".to_owned());
            }
            if b_rule.priority != c_rule.priority {
                changed_fields.push("priority".to_owned());
            }
            if b_rule.validity.normalized()? != c_rule.validity.normalized()? {
                changed_fields.push("validity".to_owned());
            }
            if canonical_json_bytes(&b_rule.condition)? != canonical_json_bytes(&c_rule.condition)?
            {
                changed_fields.push("condition".to_owned());
            }
            if canonical_json_bytes(&b_rule.outcome)? != canonical_json_bytes(&c_rule.outcome)? {
                changed_fields.push("outcome".to_owned());
            }
            if b_rule.reason != c_rule.reason {
                changed_fields.push("reason".to_owned());
            }
            if b_rule.reason_code != c_rule.reason_code {
                changed_fields.push("reasonCode".to_owned());
            }
            if b_rule.non_applicable_reason != c_rule.non_applicable_reason {
                changed_fields.push("nonApplicableReason".to_owned());
            }
            if b_rule.is_default != c_rule.is_default {
                changed_fields.push("isDefault".to_owned());
            }
            if b_rule.diagnostic_data != c_rule.diagnostic_data {
                changed_fields.push("diagnosticData".to_owned());
            }
            if !changed_fields.is_empty() {
                rules_modified.push(RuleModification {
                    rule_id: id.to_owned(),
                    changed_fields,
                });
            }
        }
    }

    let changed = !set_level_changes.is_empty()
        || !rules_added.is_empty()
        || !rules_removed.is_empty()
        || !rules_modified.is_empty();

    Ok(StructuralDiff {
        changed,
        set_level_changes,
        rules_added,
        rules_removed,
        rules_modified,
    })
}

fn to_resolution_summary(eval: &EvaluationReport) -> ResolutionSummary {
    ResolutionSummary {
        status: eval.resolution.status,
        winner_rule_id: eval.resolution.winner_rule_id.clone(),
        conflicting_rule_ids: eval.resolution.conflicting_rule_ids.clone(),
        outcome_present: eval.resolution.outcome_present,
        outcome: eval.resolution.outcome.clone(),
        reason: eval.resolution.reason.clone(),
        reason_code: eval.resolution.reason_code.clone(),
    }
}

fn classify_case(
    base: &EvaluationReport,
    cand: &EvaluationReport,
) -> (CaseClassification, Vec<String>) {
    let mut tags = Vec::new();
    let is_err_or_unsup = |s: ResolutionStatus| {
        matches!(
            s,
            ResolutionStatus::OperationalError | ResolutionStatus::Unsupported
        )
    };
    if is_err_or_unsup(base.resolution.status) || is_err_or_unsup(cand.resolution.status) {
        if base.resolution.status == ResolutionStatus::OperationalError
            || cand.resolution.status == ResolutionStatus::OperationalError
        {
            tags.push("operational-error".to_owned());
        }
        if base.resolution.status == ResolutionStatus::Unsupported
            || cand.resolution.status == ResolutionStatus::Unsupported
        {
            tags.push("unsupported".to_owned());
        }
        return (CaseClassification::ErrorOrUnsupported, tags);
    }

    let status_changed = base.resolution.status != cand.resolution.status;
    let outcome_changed = base.resolution.outcome_present != cand.resolution.outcome_present
        || base.resolution.outcome != cand.resolution.outcome;
    let winner_changed = base.resolution.winner_rule_id != cand.resolution.winner_rule_id
        || base.resolution.conflicting_rule_ids != cand.resolution.conflicting_rule_ids;
    let reason_text_changed = base.resolution.reason != cand.resolution.reason;
    let reason_code_changed = base.resolution.reason_code != cand.resolution.reason_code;

    let base_applicable: Vec<(&str, super::types::CandidateRole)> = base
        .candidates
        .iter()
        .filter(|c| c.applicability == ApplicabilityStatus::Applicable)
        .map(|c| (c.rule_id.as_str(), c.role))
        .collect();
    let cand_applicable: Vec<(&str, super::types::CandidateRole)> = cand
        .candidates
        .iter()
        .filter(|c| c.applicability == ApplicabilityStatus::Applicable)
        .map(|c| (c.rule_id.as_str(), c.role))
        .collect();
    let base_by_id: BTreeMap<&str, ApplicabilityStatus> = base
        .candidates
        .iter()
        .map(|c| (c.rule_id.as_str(), c.applicability))
        .collect();
    let shared_applicability_changed = cand.candidates.iter().any(|c| {
        base_by_id
            .get(c.rule_id.as_str())
            .is_some_and(|&prev| prev != c.applicability)
    });
    let applicability_changed = base_applicable != cand_applicable || shared_applicability_changed;

    if status_changed {
        tags.push("resolution-status".to_owned());
    }
    if outcome_changed {
        tags.push("outcome".to_owned());
    }
    if winner_changed {
        tags.push("winner".to_owned());
    }
    if applicability_changed {
        tags.push("applicability".to_owned());
    }
    if reason_text_changed {
        tags.push("reason-text".to_owned());
    }
    if reason_code_changed {
        tags.push("reason-code".to_owned());
    }

    let classification = if status_changed {
        CaseClassification::ResolutionTransition
    } else if outcome_changed {
        CaseClassification::OutcomeChanged
    } else if winner_changed {
        CaseClassification::WinnerChangedSameOutcome
    } else if reason_text_changed || reason_code_changed {
        CaseClassification::ReasonChangedSameWinner
    } else if applicability_changed {
        CaseClassification::ApplicabilityChanged
    } else {
        CaseClassification::Unchanged
    };

    (classification, tags)
}
