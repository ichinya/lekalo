//! Pure deterministic reference evaluator for temporal business decisions
//! (issue #214, ADR-0052).
//!
//! Guarantees:
//! - Explicit `effectiveAt` and `executedAt` timestamps (no implicit wall clock).
//! - Zero I/O, zero database writes, zero messages, zero hidden mutable state.
//! - Selection metadata (`ruleId`, `policyVersion`, `priority`, `validity`) is
//!   captured before evaluation.
//! - Outside-validity rules are never evaluated (`evaluated: false`).
//! - Every in-window candidate is evaluated, including lower-priority fallbacks.
//! - Highest-priority single winner, explicit `no-match`, explicit `conflict`
//!   independent of rule declaration/registration order.
//! - Operational/dependency failures propagate as `operational-error` and NEVER
//!   degrade to `does-not-apply` or silently activate a fallback.

use super::types::{
    format_decimal_scaled, parse_decimal_scaled, ApplicabilityStatus, CandidateEvaluation,
    CandidateRole, DecisionSet, DiagnosticScalar, EvaluationInput, EvaluationReport, Expr,
    MoneyValue, ParsedInstant, Resolution, ResolutionStatus, Timing, TypedValue, ValidityPeriod,
    DECIMAL_SCALE, EVALUATION_IDENTITY, EVALUATION_SCHEMA_VERSION, SEMANTICS_VERSION,
};
use super::validate::validate_decision_set;
use std::collections::{BTreeMap, BTreeSet};

enum EvalErr {
    Operational(String),
    Unsupported(String),
}

struct CapturedRule<'a> {
    rule_id: String,
    policy_version: String,
    priority: i64,
    validity: ValidityPeriod,
    rule: &'a super::types::Rule,
}

/// Evaluate one validated temporal business decision set under explicit inputs
/// and explicit timestamps (`effectiveAt` and `executedAt`).
pub fn evaluate_decision_set(
    set: &DecisionSet,
    input: &EvaluationInput,
) -> Result<EvaluationReport, String> {
    let validation = validate_decision_set(set)?;
    if validation.status == super::types::ValidationStatus::Invalid {
        let msgs: Vec<String> = validation
            .diagnostics
            .iter()
            .filter(|d| d.severity == super::types::DiagnosticSeverity::Error)
            .map(|d| format!("[{}] {}", d.code, d.message))
            .collect();
        return Err(format!(
            "invalid decision set '{}': {}",
            set.id,
            msgs.join("; ")
        ));
    }

    let effective_instant = ParsedInstant::parse(&input.effective_at)
        .map_err(|e| format!("invalid effectiveAt: {e}"))?;
    let executed_instant =
        ParsedInstant::parse(&input.executed_at).map_err(|e| format!("invalid executedAt: {e}"))?;

    let timing = Timing {
        effective_at: effective_instant.to_canonical_utc(),
        effective_at_input: input.effective_at.clone(),
        executed_at: executed_instant.to_canonical_utc(),
    };

    // Validate input values are portable and match declared input types if present.
    validate_input_types(set, input)?;

    let provenance = set.provenance()?;

    // 1. Capture selection metadata BEFORE any evaluation and normalize into
    //    canonical order `(-priority, rule_id)` so declaration order NEVER
    //    influences semantic winner, conflict, or diagnostic representation.
    let mut captured: Vec<CapturedRule<'_>> = Vec::with_capacity(set.rules.len());
    for rule in &set.rules {
        captured.push(CapturedRule {
            rule_id: rule.id.clone(),
            policy_version: rule.policy_version.clone(),
            priority: rule.priority,
            validity: rule.validity.normalized()?,
            rule,
        });
    }
    captured.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });

    let mut unsupported_capabilities: BTreeSet<String> = BTreeSet::new();
    let mut candidates: Vec<CandidateEvaluation> = Vec::with_capacity(captured.len());

    if set.semantics_version != SEMANTICS_VERSION {
        unsupported_capabilities.insert(format!("semantics:{}", set.semantics_version));
        for c in &captured {
            candidates.push(CandidateEvaluation {
                rule_id: c.rule_id.clone(),
                policy_version: c.policy_version.clone(),
                priority: c.priority,
                validity: c.validity.clone(),
                evaluated: false,
                applicability: ApplicabilityStatus::Unsupported,
                role: CandidateRole::Unsupported,
                reason: format!("Unsupported semanticsVersion '{}'", set.semantics_version),
                reason_code: Some("temporal.unsupported-semantics".to_owned()),
                outcome_present: false,
                candidate_outcome: None,
                diagnostic_data: c.rule.diagnostic_data.clone(),
            });
        }
        return Ok(EvaluationReport {
            schema_version: EVALUATION_SCHEMA_VERSION.to_owned(),
            identity: EVALUATION_IDENTITY.to_owned(),
            execution_mode: "reference-profile".to_owned(),
            provenance,
            timing,
            resolution: Resolution {
                strategy: set.resolution_strategy,
                status: ResolutionStatus::Unsupported,
                winner_rule_id: None,
                conflicting_rule_ids: Vec::new(),
                outcome_present: false,
                outcome: None,
                reason: format!(
                    "Unsupported executable semantics '{}'",
                    set.semantics_version
                ),
                reason_code: Some("temporal.unsupported-semantics".to_owned()),
                error_detail: None,
                unsupported_detail: Some(format!(
                    "expected '{SEMANTICS_VERSION}', got '{}'",
                    set.semantics_version
                )),
            },
            candidates,
            canonical_candidate_order: "priority-desc-rule-id-asc".to_owned(),
            unsupported_capabilities: unsupported_capabilities.into_iter().collect(),
            limitations: default_limitations(),
        });
    }

    // 2. Evaluate candidates SEPARATELY from resolving winner.
    //    Outside-validity candidates are skipped WITHOUT running their condition/outcome.
    //    Every in-window candidate is evaluated, including lower-priority fallbacks.
    let mut operational_errors: Vec<String> = Vec::new();
    let mut unsupported_details: Vec<String> = Vec::new();

    for c in &captured {
        let in_window = c.validity.contains(effective_instant)?;
        if !in_window {
            let reason = format!(
                "Skipped outside validity window [{}, {}) at effectiveAt {}",
                c.validity.from.as_deref().unwrap_or("-inf"),
                c.validity.until.as_deref().unwrap_or("+inf"),
                timing.effective_at
            );
            candidates.push(CandidateEvaluation {
                rule_id: c.rule_id.clone(),
                policy_version: c.policy_version.clone(),
                priority: c.priority,
                validity: c.validity.clone(),
                evaluated: false,
                applicability: ApplicabilityStatus::OutsideValidity,
                role: CandidateRole::OutsideValidity,
                reason,
                reason_code: Some("temporal.outside-validity".to_owned()),
                outcome_present: false,
                candidate_outcome: None,
                diagnostic_data: c.rule.diagnostic_data.clone(),
            });
            continue;
        }

        // Check for rule-scoped operational fault injection before evaluating condition.
        if let Some(fault_msg) = input.operational_faults.get(&c.rule_id) {
            let detail = format!("rule '{}' dependency failure: {fault_msg}", c.rule_id);
            operational_errors.push(detail.clone());
            candidates.push(CandidateEvaluation {
                rule_id: c.rule_id.clone(),
                policy_version: c.policy_version.clone(),
                priority: c.priority,
                validity: c.validity.clone(),
                evaluated: true,
                applicability: ApplicabilityStatus::OperationalError,
                role: CandidateRole::Errored,
                reason: detail,
                reason_code: Some("temporal.operational-error".to_owned()),
                outcome_present: false,
                candidate_outcome: None,
                diagnostic_data: c.rule.diagnostic_data.clone(),
            });
            continue;
        }

        match eval_bool(&c.rule.condition, input, set) {
            Ok(true) => match eval_expr(&c.rule.outcome, input, set) {
                Ok(raw_outcome) => match raw_outcome.canonicalize() {
                    Ok(canonical) => match canonical.matches_outcome_type(&set.outcome_type) {
                        Ok(()) => {
                            candidates.push(CandidateEvaluation {
                                rule_id: c.rule_id.clone(),
                                policy_version: c.policy_version.clone(),
                                priority: c.priority,
                                validity: c.validity.clone(),
                                evaluated: true,
                                applicability: ApplicabilityStatus::Applicable,
                                // Role assigned during resolution step below.
                                role: CandidateRole::Shadowed,
                                reason: c.rule.reason.clone(),
                                reason_code: c.rule.reason_code.clone(),
                                outcome_present: true,
                                candidate_outcome: Some(canonical),
                                diagnostic_data: c.rule.diagnostic_data.clone(),
                            });
                        }
                        Err(type_err) => {
                            let detail = format!(
                                "rule '{}' produced outcome violating outcomeType: {type_err}",
                                c.rule_id
                            );
                            operational_errors.push(detail.clone());
                            candidates.push(CandidateEvaluation {
                                rule_id: c.rule_id.clone(),
                                policy_version: c.policy_version.clone(),
                                priority: c.priority,
                                validity: c.validity.clone(),
                                evaluated: true,
                                applicability: ApplicabilityStatus::OperationalError,
                                role: CandidateRole::Errored,
                                reason: detail,
                                reason_code: Some("temporal.outcome-type-violation".to_owned()),
                                outcome_present: false,
                                candidate_outcome: None,
                                diagnostic_data: c.rule.diagnostic_data.clone(),
                            });
                        }
                    },
                    Err(err) => {
                        let detail = format!("rule '{}' non-portable outcome: {err}", c.rule_id);
                        operational_errors.push(detail.clone());
                        candidates.push(CandidateEvaluation {
                            rule_id: c.rule_id.clone(),
                            policy_version: c.policy_version.clone(),
                            priority: c.priority,
                            validity: c.validity.clone(),
                            evaluated: true,
                            applicability: ApplicabilityStatus::OperationalError,
                            role: CandidateRole::Errored,
                            reason: detail,
                            reason_code: Some("temporal.non-portable-outcome".to_owned()),
                            outcome_present: false,
                            candidate_outcome: None,
                            diagnostic_data: c.rule.diagnostic_data.clone(),
                        });
                    }
                },
                Err(EvalErr::Operational(msg)) => {
                    let detail = format!("rule '{}' outcome evaluation failure: {msg}", c.rule_id);
                    operational_errors.push(detail.clone());
                    candidates.push(CandidateEvaluation {
                        rule_id: c.rule_id.clone(),
                        policy_version: c.policy_version.clone(),
                        priority: c.priority,
                        validity: c.validity.clone(),
                        evaluated: true,
                        applicability: ApplicabilityStatus::OperationalError,
                        role: CandidateRole::Errored,
                        reason: detail,
                        reason_code: Some("temporal.operational-error".to_owned()),
                        outcome_present: false,
                        candidate_outcome: None,
                        diagnostic_data: c.rule.diagnostic_data.clone(),
                    });
                }
                Err(EvalErr::Unsupported(cap)) => {
                    unsupported_capabilities.insert(cap.clone());
                    let detail =
                        format!("rule '{}' unsupported outcome capability: {cap}", c.rule_id);
                    unsupported_details.push(detail.clone());
                    candidates.push(CandidateEvaluation {
                        rule_id: c.rule_id.clone(),
                        policy_version: c.policy_version.clone(),
                        priority: c.priority,
                        validity: c.validity.clone(),
                        evaluated: true,
                        applicability: ApplicabilityStatus::Unsupported,
                        role: CandidateRole::Unsupported,
                        reason: detail,
                        reason_code: Some("temporal.unsupported-capability".to_owned()),
                        outcome_present: false,
                        candidate_outcome: None,
                        diagnostic_data: c.rule.diagnostic_data.clone(),
                    });
                }
            },
            Ok(false) => {
                let reason = c.rule.non_applicable_reason.clone().unwrap_or_else(|| {
                    format!("Condition for rule '{}' did not match inputs", c.rule_id)
                });
                candidates.push(CandidateEvaluation {
                    rule_id: c.rule_id.clone(),
                    policy_version: c.policy_version.clone(),
                    priority: c.priority,
                    validity: c.validity.clone(),
                    evaluated: true,
                    applicability: ApplicabilityStatus::DoesNotApply,
                    role: CandidateRole::NotApplicable,
                    reason,
                    reason_code: Some("temporal.condition-not-met".to_owned()),
                    outcome_present: false,
                    candidate_outcome: None,
                    diagnostic_data: c.rule.diagnostic_data.clone(),
                });
            }
            Err(EvalErr::Operational(msg)) => {
                let detail = format!("rule '{}' condition dependency failure: {msg}", c.rule_id);
                operational_errors.push(detail.clone());
                candidates.push(CandidateEvaluation {
                    rule_id: c.rule_id.clone(),
                    policy_version: c.policy_version.clone(),
                    priority: c.priority,
                    validity: c.validity.clone(),
                    evaluated: true,
                    applicability: ApplicabilityStatus::OperationalError,
                    role: CandidateRole::Errored,
                    reason: detail,
                    reason_code: Some("temporal.operational-error".to_owned()),
                    outcome_present: false,
                    candidate_outcome: None,
                    diagnostic_data: c.rule.diagnostic_data.clone(),
                });
            }
            Err(EvalErr::Unsupported(cap)) => {
                unsupported_capabilities.insert(cap.clone());
                let detail = format!(
                    "rule '{}' unsupported condition capability: {cap}",
                    c.rule_id
                );
                unsupported_details.push(detail.clone());
                candidates.push(CandidateEvaluation {
                    rule_id: c.rule_id.clone(),
                    policy_version: c.policy_version.clone(),
                    priority: c.priority,
                    validity: c.validity.clone(),
                    evaluated: true,
                    applicability: ApplicabilityStatus::Unsupported,
                    role: CandidateRole::Unsupported,
                    reason: detail,
                    reason_code: Some("temporal.unsupported-capability".to_owned()),
                    outcome_present: false,
                    candidate_outcome: None,
                    diagnostic_data: c.rule.diagnostic_data.clone(),
                });
            }
        }
    }

    // 3. Resolve winner SEPARATELY from evaluation.
    //    Operational failure ALWAYS propagates as operational-error and NEVER
    //    silently activates a lower-priority applicable fallback!
    let resolution = if !operational_errors.is_empty() {
        for cand in &mut candidates {
            if cand.applicability == ApplicabilityStatus::Applicable {
                cand.role = CandidateRole::Shadowed;
            }
        }
        Resolution {
            strategy: set.resolution_strategy,
            status: ResolutionStatus::OperationalError,
            winner_rule_id: None,
            conflicting_rule_ids: Vec::new(),
            outcome_present: false,
            outcome: None,
            reason: "Operational dependency failure prevented safe resolution; fallbacks were not activated".to_owned(),
            reason_code: Some("temporal.operational-error".to_owned()),
            error_detail: Some(operational_errors.join("; ")),
            unsupported_detail: None,
        }
    } else if !unsupported_details.is_empty() {
        for cand in &mut candidates {
            if cand.applicability == ApplicabilityStatus::Applicable {
                cand.role = CandidateRole::Shadowed;
            }
        }
        Resolution {
            strategy: set.resolution_strategy,
            status: ResolutionStatus::Unsupported,
            winner_rule_id: None,
            conflicting_rule_ids: Vec::new(),
            outcome_present: false,
            outcome: None,
            reason: "One or more in-window candidates require unsupported semantics; resolution abstained".to_owned(),
            reason_code: Some("temporal.unsupported-capability".to_owned()),
            error_detail: None,
            unsupported_detail: Some(unsupported_details.join("; ")),
        }
    } else {
        // Collect indices of applicable candidates (already sorted by priority desc, rule_id asc).
        let applicable_indices: Vec<usize> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.applicability == ApplicabilityStatus::Applicable)
            .map(|(idx, _)| idx)
            .collect();

        if applicable_indices.is_empty() {
            Resolution {
                strategy: set.resolution_strategy,
                status: ResolutionStatus::NoMatch,
                winner_rule_id: None,
                conflicting_rule_ids: Vec::new(),
                outcome_present: false,
                outcome: None,
                reason: format!(
                    "No rule in '{}' applied at effectiveAt {}",
                    set.id, timing.effective_at
                ),
                reason_code: Some("temporal.no-match".to_owned()),
                error_detail: None,
                unsupported_detail: None,
            }
        } else {
            let top_priority = candidates[applicable_indices[0]].priority;
            let top_indices: Vec<usize> = applicable_indices
                .iter()
                .copied()
                .filter(|&idx| candidates[idx].priority == top_priority)
                .collect();

            if top_indices.len() == 1 {
                let win_idx = top_indices[0];
                candidates[win_idx].role = CandidateRole::Winner;
                for &idx in &applicable_indices {
                    if idx != win_idx {
                        candidates[idx].role = CandidateRole::Shadowed;
                    }
                }
                let winner = &candidates[win_idx];
                Resolution {
                    strategy: set.resolution_strategy,
                    status: ResolutionStatus::Winner,
                    winner_rule_id: Some(winner.rule_id.clone()),
                    conflicting_rule_ids: Vec::new(),
                    outcome_present: winner.outcome_present,
                    outcome: winner.candidate_outcome.clone(),
                    reason: winner.reason.clone(),
                    reason_code: winner.reason_code.clone(),
                    error_detail: None,
                    unsupported_detail: None,
                }
            } else {
                let mut conflicting_rule_ids = Vec::with_capacity(top_indices.len());
                for &idx in &top_indices {
                    candidates[idx].role = CandidateRole::Conflicting;
                    conflicting_rule_ids.push(candidates[idx].rule_id.clone());
                }
                for &idx in &applicable_indices {
                    if !top_indices.contains(&idx) {
                        candidates[idx].role = CandidateRole::Shadowed;
                    }
                }
                conflicting_rule_ids.sort();
                Resolution {
                    strategy: set.resolution_strategy,
                    status: ResolutionStatus::Conflict,
                    winner_rule_id: None,
                    conflicting_rule_ids: conflicting_rule_ids.clone(),
                    outcome_present: false,
                    outcome: None,
                    reason: format!(
                        "Ambiguous highest-priority tie at priority {top_priority} between rules: {}",
                        conflicting_rule_ids.join(", ")
                    ),
                    reason_code: Some("temporal.priority-conflict".to_owned()),
                    error_detail: None,
                    unsupported_detail: None,
                }
            }
        }
    };

    Ok(EvaluationReport {
        schema_version: EVALUATION_SCHEMA_VERSION.to_owned(),
        identity: EVALUATION_IDENTITY.to_owned(),
        execution_mode: "reference-profile".to_owned(),
        provenance,
        timing,
        resolution,
        candidates,
        canonical_candidate_order: "priority-desc-rule-id-asc".to_owned(),
        unsupported_capabilities: unsupported_capabilities.into_iter().collect(),
        limitations: default_limitations(),
    })
}

fn default_limitations() -> Vec<String> {
    vec![
        "Evaluated by the bounded deterministic reference profile; does not imply production runtime or foreign framework equivalence.".to_owned(),
        "Uses explicit effectiveAt/executedAt and explicit inputs only; no wall clock, persistence, or side effects.".to_owned(),
    ]
}

fn validate_input_types(set: &DecisionSet, input: &EvaluationInput) -> Result<(), String> {
    for (name, val) in &input.subject {
        val.validate_portable(0)
            .map_err(|e| format!("non-portable subject.{name}: {e}"))?;
        if let Some(spec) = set.inputs.subject.get(name) {
            val.matches_field_spec(&format!("subject.{name}"), spec)?;
        }
    }
    for (name, val) in &input.context {
        val.validate_portable(0)
            .map_err(|e| format!("non-portable context.{name}: {e}"))?;
        if let Some(spec) = set.inputs.context.get(name) {
            val.matches_field_spec(&format!("context.{name}"), spec)?;
        }
    }
    Ok(())
}

fn lookup_input_value(
    path: &str,
    input: &EvaluationInput,
    set: &DecisionSet,
) -> Result<Option<TypedValue>, EvalErr> {
    if let Some(fault) = input.operational_faults.get(path) {
        return Err(EvalErr::Operational(format!(
            "dependency failure reading '{path}': {fault}"
        )));
    }
    let Some((ns, key)) = path.split_once('.') else {
        return Err(EvalErr::Operational(format!("invalid field path '{path}'")));
    };
    let (bag, spec_map) = match ns {
        "subject" => (&input.subject, &set.inputs.subject),
        "context" => (&input.context, &set.inputs.context),
        _ => return Err(EvalErr::Operational(format!("unknown namespace '{ns}'"))),
    };
    match bag.get(key) {
        Some(v) => Ok(Some(v.clone())),
        None => {
            if spec_map.get(key).is_some_and(|s| s.required) {
                Err(EvalErr::Operational(format!(
                    "missing required runtime fact '{path}'"
                )))
            } else {
                Ok(None)
            }
        }
    }
}

fn eval_bool(expr: &Expr, input: &EvaluationInput, set: &DecisionSet) -> Result<bool, EvalErr> {
    match eval_expr(expr, input, set)? {
        TypedValue::Boolean(b) => Ok(b),
        other => Err(EvalErr::Operational(format!(
            "expected boolean expression result, got {other:?}"
        ))),
    }
}

fn eval_expr(
    expr: &Expr,
    input: &EvaluationInput,
    set: &DecisionSet,
) -> Result<TypedValue, EvalErr> {
    match expr.op.as_str() {
        "opaque" => {
            let reference = expr.r#ref.as_deref().unwrap_or("unnamed-opaque");
            Err(EvalErr::Unsupported(format!("opaque:{reference}")))
        }
        "literal" => expr
            .value
            .clone()
            .ok_or_else(|| EvalErr::Operational("literal missing value".to_owned())),
        "field" => {
            let path = expr
                .path
                .as_deref()
                .ok_or_else(|| EvalErr::Operational("field missing path".to_owned()))?;
            match lookup_input_value(path, input, set)? {
                Some(v) => Ok(v),
                None => Ok(TypedValue::Null),
            }
        }
        "exists" => {
            let path = expr
                .path
                .as_deref()
                .ok_or_else(|| EvalErr::Operational("exists missing path".to_owned()))?;
            let found = lookup_input_value(path, input, set)?;
            Ok(TypedValue::Boolean(matches!(
                found,
                Some(v) if v != TypedValue::Null
            )))
        }
        "not" => {
            let arg = expr
                .arg
                .as_deref()
                .ok_or_else(|| EvalErr::Operational("not missing arg".to_owned()))?;
            Ok(TypedValue::Boolean(!eval_bool(arg, input, set)?))
        }
        "and" => {
            let args = expr
                .args
                .as_ref()
                .ok_or_else(|| EvalErr::Operational("and missing args".to_owned()))?;
            // Evaluate all children so an operational error or unsupported
            // predicate is never hidden by short-circuiting.
            let mut result = true;
            for child in args {
                if !eval_bool(child, input, set)? {
                    result = false;
                }
            }
            Ok(TypedValue::Boolean(result))
        }
        "or" => {
            let args = expr
                .args
                .as_ref()
                .ok_or_else(|| EvalErr::Operational("or missing args".to_owned()))?;
            let mut result = false;
            for child in args {
                if eval_bool(child, input, set)? {
                    result = true;
                }
            }
            Ok(TypedValue::Boolean(result))
        }
        "eq" | "ne" => {
            let l = eval_expr(
                expr.left
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing left".to_owned()))?,
                input,
                set,
            )?
            .canonicalize()
            .map_err(EvalErr::Operational)?;
            let r = eval_expr(
                expr.right
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing right".to_owned()))?,
                input,
                set,
            )?
            .canonicalize()
            .map_err(EvalErr::Operational)?;
            let eq = l == r;
            Ok(TypedValue::Boolean(if expr.op == "eq" { eq } else { !eq }))
        }
        "lt" | "lte" | "gt" | "gte" => {
            let l = eval_expr(
                expr.left
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing left".to_owned()))?,
                input,
                set,
            )?;
            let r = eval_expr(
                expr.right
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing right".to_owned()))?,
                input,
                set,
            )?;
            let ord = compare_values(&l, &r)?;
            let matched = match expr.op.as_str() {
                "lt" => ord.is_lt(),
                "lte" => ord.is_le(),
                "gt" => ord.is_gt(),
                "gte" => ord.is_ge(),
                _ => unreachable!(),
            };
            Ok(TypedValue::Boolean(matched))
        }
        "in" => {
            let l = eval_expr(
                expr.left
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing left".to_owned()))?,
                input,
                set,
            )?
            .canonicalize()
            .map_err(EvalErr::Operational)?;
            let vals = expr
                .values
                .as_ref()
                .ok_or_else(|| EvalErr::Operational("in missing values".to_owned()))?;
            for v in vals {
                if v.canonicalize().map_err(EvalErr::Operational)? == l {
                    return Ok(TypedValue::Boolean(true));
                }
            }
            Ok(TypedValue::Boolean(false))
        }
        "add" | "sub" | "mul" => {
            let l = eval_expr(
                expr.left
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing left".to_owned()))?,
                input,
                set,
            )?;
            let r = eval_expr(
                expr.right
                    .as_deref()
                    .ok_or_else(|| EvalErr::Operational("missing right".to_owned()))?,
                input,
                set,
            )?;
            eval_arith(&expr.op, &l, &r)
        }
        other => Err(EvalErr::Unsupported(format!("operator:{other}"))),
    }
}

fn compare_values(l: &TypedValue, r: &TypedValue) -> Result<std::cmp::Ordering, EvalErr> {
    match (l, r) {
        (TypedValue::Integer(a), TypedValue::Integer(b)) => Ok(a.cmp(b)),
        (TypedValue::Decimal(a), TypedValue::Decimal(b)) => {
            let da = parse_decimal_scaled(a).map_err(EvalErr::Operational)?;
            let db = parse_decimal_scaled(b).map_err(EvalErr::Operational)?;
            Ok(da.cmp(&db))
        }
        (TypedValue::Money(a), TypedValue::Money(b)) => {
            if a.currency != b.currency {
                return Err(EvalErr::Operational(format!(
                    "cannot compare money with differing currencies '{}' and '{}'",
                    a.currency, b.currency
                )));
            }
            let da = parse_decimal_scaled(&a.amount).map_err(EvalErr::Operational)?;
            let db = parse_decimal_scaled(&b.amount).map_err(EvalErr::Operational)?;
            Ok(da.cmp(&db))
        }
        (TypedValue::String(a), TypedValue::String(b)) => Ok(a.cmp(b)),
        _ => Err(EvalErr::Operational(format!(
            "cannot order incompatible values {l:?} and {r:?}"
        ))),
    }
}

fn eval_arith(op: &str, l: &TypedValue, r: &TypedValue) -> Result<TypedValue, EvalErr> {
    match (op, l, r) {
        ("add", TypedValue::Integer(a), TypedValue::Integer(b)) => a
            .checked_add(*b)
            .map(TypedValue::Integer)
            .ok_or_else(|| EvalErr::Operational("integer add overflow".to_owned())),
        ("sub", TypedValue::Integer(a), TypedValue::Integer(b)) => a
            .checked_sub(*b)
            .map(TypedValue::Integer)
            .ok_or_else(|| EvalErr::Operational("integer sub overflow".to_owned())),
        ("mul", TypedValue::Integer(a), TypedValue::Integer(b)) => a
            .checked_mul(*b)
            .map(TypedValue::Integer)
            .ok_or_else(|| EvalErr::Operational("integer mul overflow".to_owned())),
        ("add", TypedValue::Decimal(a), TypedValue::Decimal(b)) => {
            let da = parse_decimal_scaled(a).map_err(EvalErr::Operational)?;
            let db = parse_decimal_scaled(b).map_err(EvalErr::Operational)?;
            let sum = da
                .checked_add(db)
                .ok_or_else(|| EvalErr::Operational("decimal add overflow".to_owned()))?;
            Ok(TypedValue::Decimal(format_decimal_scaled(sum, 0)))
        }
        ("sub", TypedValue::Decimal(a), TypedValue::Decimal(b)) => {
            let da = parse_decimal_scaled(a).map_err(EvalErr::Operational)?;
            let db = parse_decimal_scaled(b).map_err(EvalErr::Operational)?;
            let diff = da
                .checked_sub(db)
                .ok_or_else(|| EvalErr::Operational("decimal sub overflow".to_owned()))?;
            Ok(TypedValue::Decimal(format_decimal_scaled(diff, 0)))
        }
        ("mul", TypedValue::Decimal(a), TypedValue::Decimal(b)) => {
            let da = parse_decimal_scaled(a).map_err(EvalErr::Operational)?;
            let db = parse_decimal_scaled(b).map_err(EvalErr::Operational)?;
            let prod = mul_scaled(da, db)?;
            Ok(TypedValue::Decimal(format_decimal_scaled(prod, 0)))
        }
        ("mul", TypedValue::Decimal(a), TypedValue::Integer(b))
        | ("mul", TypedValue::Integer(b), TypedValue::Decimal(a)) => {
            let da = parse_decimal_scaled(a).map_err(EvalErr::Operational)?;
            let prod = da
                .checked_mul(i128::from(*b))
                .ok_or_else(|| EvalErr::Operational("decimal mul overflow".to_owned()))?;
            Ok(TypedValue::Decimal(format_decimal_scaled(prod, 0)))
        }
        ("add" | "sub", TypedValue::Money(a), TypedValue::Money(b)) => {
            if a.currency != b.currency {
                return Err(EvalErr::Operational(format!(
                    "cannot {op} money with differing currencies '{}' and '{}'",
                    a.currency, b.currency
                )));
            }
            let da = parse_decimal_scaled(&a.amount).map_err(EvalErr::Operational)?;
            let db = parse_decimal_scaled(&b.amount).map_err(EvalErr::Operational)?;
            let res = if op == "add" {
                da.checked_add(db)
            } else {
                da.checked_sub(db)
            }
            .ok_or_else(|| EvalErr::Operational("money arithmetic overflow".to_owned()))?;
            Ok(TypedValue::Money(MoneyValue {
                amount: format_decimal_scaled(res, 2),
                currency: a.currency.clone(),
            }))
        }
        ("mul", TypedValue::Money(m), TypedValue::Decimal(f))
        | ("mul", TypedValue::Decimal(f), TypedValue::Money(m)) => {
            let dm = parse_decimal_scaled(&m.amount).map_err(EvalErr::Operational)?;
            let df = parse_decimal_scaled(f).map_err(EvalErr::Operational)?;
            let res = mul_scaled(dm, df)?;
            Ok(TypedValue::Money(MoneyValue {
                amount: format_decimal_scaled(res, 2),
                currency: m.currency.clone(),
            }))
        }
        ("mul", TypedValue::Money(m), TypedValue::Integer(n))
        | ("mul", TypedValue::Integer(n), TypedValue::Money(m)) => {
            let dm = parse_decimal_scaled(&m.amount).map_err(EvalErr::Operational)?;
            let res = dm
                .checked_mul(i128::from(*n))
                .ok_or_else(|| EvalErr::Operational("money mul overflow".to_owned()))?;
            Ok(TypedValue::Money(MoneyValue {
                amount: format_decimal_scaled(res, 2),
                currency: m.currency.clone(),
            }))
        }
        _ => Err(EvalErr::Operational(format!(
            "unsupported arithmetic '{op}' on {l:?} and {r:?}"
        ))),
    }
}

fn mul_scaled(a: i128, b: i128) -> Result<i128, EvalErr> {
    a.checked_mul(b)
        .map(|p| p / DECIMAL_SCALE)
        .ok_or_else(|| EvalErr::Operational("scaled decimal multiplication overflow".to_owned()))
}

/// Convenience helper for converting diagnostic maps cleanly.
#[allow(dead_code)]
pub fn empty_diagnostics() -> BTreeMap<String, DiagnosticScalar> {
    BTreeMap::new()
}
