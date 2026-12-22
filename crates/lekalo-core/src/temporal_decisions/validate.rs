//! Static validation for temporal business decision sets (issues #213, #214).

use super::types::{
    canonical_json_bytes, is_valid_currency, is_valid_semantic_id, CoverageAnalysis,
    CoveragePolicy, DecisionSet, DiagnosticSeverity, Expr, FieldSpec, OverlapClassification,
    OverlapFinding, Rule, TypedValue, ValidationDiagnostic, ValidationReport, ValidationStatus,
    ValueKind, DECISION_SET_IDENTITY, DECISION_SET_SCHEMA_VERSION, EVALUATION_IDENTITY,
    EVALUATION_SCHEMA_VERSION, SEMANTICS_VERSION,
};
use std::collections::{BTreeMap, BTreeSet};

const SUPPORTED_BOOL_OPS: &[&str] = &[
    "literal", "field", "eq", "ne", "lt", "lte", "gt", "gte", "in", "and", "or", "not", "exists",
    "opaque",
];
const SUPPORTED_VALUE_OPS: &[&str] = &["literal", "field", "add", "sub", "mul", "opaque"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InferredType {
    Known(ValueKind, bool),
    Null,
    Opaque,
}

/// Statically validate a temporal business decision set without executing any
/// side effects or reading wall-clock time.
pub fn validate_decision_set(set: &DecisionSet) -> Result<ValidationReport, String> {
    let provenance = set.provenance()?;
    let mut diagnostics = Vec::new();
    let mut overlaps = Vec::new();
    let mut opaque_predicates = BTreeSet::new();

    if set.schema_version != DECISION_SET_SCHEMA_VERSION {
        push_err(
            &mut diagnostics,
            "temporal.schema-version-unsupported",
            None,
            None,
            format!(
                "unsupported decision set schemaVersion '{}', expected '{DECISION_SET_SCHEMA_VERSION}'",
                set.schema_version
            ),
        );
    }
    if set.identity != DECISION_SET_IDENTITY {
        push_err(
            &mut diagnostics,
            "temporal.identity-unsupported",
            None,
            None,
            format!(
                "unsupported decision set identity '{}', expected '{DECISION_SET_IDENTITY}'",
                set.identity
            ),
        );
    }
    if set.semantics_version != SEMANTICS_VERSION {
        diagnostics.push(ValidationDiagnostic {
            code: "temporal.semantics-version-unsupported".to_owned(),
            severity: DiagnosticSeverity::Unsupported,
            rule_id: None,
            related_rule_id: None,
            message: format!(
                "unsupported semanticsVersion '{}', supported reference semantics is '{SEMANTICS_VERSION}'",
                set.semantics_version
            ),
        });
    }
    if !is_valid_semantic_id(&set.id) {
        push_err(
            &mut diagnostics,
            "temporal.invalid-id",
            None,
            None,
            format!("invalid decision set semantic id '{}'", set.id),
        );
    }
    if let Some(cur) = &set.outcome_type.currency {
        if set.outcome_type.kind != ValueKind::Money {
            push_err(
                &mut diagnostics,
                "temporal.outcome-currency-unexpected",
                None,
                None,
                "outcomeType.currency is only allowed when outcomeType.kind is 'money'".to_owned(),
            );
        } else if !is_valid_currency(cur) {
            push_err(
                &mut diagnostics,
                "temporal.invalid-currency",
                None,
                None,
                format!("invalid ISO-4217 outcome currency '{cur}'"),
            );
        }
    }

    // Validate input field specs
    for (ns, fields) in [
        ("subject", &set.inputs.subject),
        ("context", &set.inputs.context),
    ] {
        for (name, spec) in fields {
            if !is_valid_field_name(name) {
                push_err(
                    &mut diagnostics,
                    "temporal.invalid-input-field",
                    None,
                    None,
                    format!("invalid input field name '{ns}.{name}'"),
                );
            }
            if let Some(cur) = &spec.currency {
                if spec.field_type != ValueKind::Money || !is_valid_currency(cur) {
                    push_err(
                        &mut diagnostics,
                        "temporal.invalid-input-currency",
                        None,
                        None,
                        format!("invalid currency '{cur}' on input field '{ns}.{name}'"),
                    );
                }
            }
        }
    }

    let mut seen_ids = BTreeSet::new();
    let mut valid_rules: Vec<&Rule> = Vec::new();
    let mut has_unconditional_default = false;

    for rule in &set.rules {
        if !is_valid_semantic_id(&rule.id) {
            push_err(
                &mut diagnostics,
                "temporal.invalid-rule-id",
                Some(rule.id.clone()),
                None,
                format!("invalid semantic rule id '{}'", rule.id),
            );
        }
        if !seen_ids.insert(rule.id.clone()) {
            push_err(
                &mut diagnostics,
                "temporal.duplicate-rule-id",
                Some(rule.id.clone()),
                None,
                format!("duplicate rule id '{}'", rule.id),
            );
        }
        if rule.reason.trim().is_empty() {
            push_err(
                &mut diagnostics,
                "temporal.missing-reason",
                Some(rule.id.clone()),
                None,
                "rule reason must be a non-empty human-readable explanation".to_owned(),
            );
        }
        if rule.diagnostic_data.len() > set.limits.max_diagnostic_keys {
            push_err(
                &mut diagnostics,
                "temporal.diagnostic-limit-exceeded",
                Some(rule.id.clone()),
                None,
                format!(
                    "diagnosticData has {} keys, exceeding limit {}",
                    rule.diagnostic_data.len(),
                    set.limits.max_diagnostic_keys
                ),
            );
        }

        let interval_ok = match rule.validity.parse_bounds() {
            Ok(_) => true,
            Err(err) => {
                push_err(
                    &mut diagnostics,
                    "temporal.invalid-validity-interval",
                    Some(rule.id.clone()),
                    None,
                    err,
                );
                false
            }
        };

        // Bounds check expressions
        check_expr_bounds(
            &rule.condition,
            &rule.id,
            "condition",
            set,
            &mut diagnostics,
        );
        check_expr_bounds(&rule.outcome, &rule.id, "outcome", set, &mut diagnostics);

        if rule.condition.contains_opaque() || rule.outcome.contains_opaque() {
            opaque_predicates.insert(rule.id.clone());
        }

        // Type-check condition (must resolve to boolean or opaque)
        if let Some(inferred) =
            check_condition_expr(&rule.condition, &rule.id, set, &mut diagnostics)
        {
            match inferred {
                InferredType::Known(ValueKind::Boolean, false) | InferredType::Opaque => {}
                InferredType::Known(ValueKind::Boolean, true) => {
                    push_err(
                        &mut diagnostics,
                        "temporal.condition-nullable",
                        Some(rule.id.clone()),
                        None,
                        "condition expression must produce a non-null boolean".to_owned(),
                    );
                }
                _ => {
                    push_err(
                        &mut diagnostics,
                        "temporal.condition-type-mismatch",
                        Some(rule.id.clone()),
                        None,
                        format!(
                            "condition expression must evaluate to boolean, found {inferred:?}"
                        ),
                    );
                }
            }
        }

        // Type-check outcome against declared outcomeType
        check_outcome_expr(&rule.outcome, &rule.id, set, &mut diagnostics);

        if interval_ok {
            if rule.is_default
                && rule.validity.from.is_none()
                && rule.validity.until.is_none()
                && rule.condition.is_literal_true()
            {
                has_unconditional_default = true;
            }
            valid_rules.push(rule);
        }
    }

    // Equal-priority overlap detection (sorted deterministically by ruleId)
    let mut by_priority: BTreeMap<i64, Vec<&Rule>> = BTreeMap::new();
    for r in &valid_rules {
        by_priority.entry(r.priority).or_default().push(*r);
    }
    for (priority, mut group) in by_priority {
        group.sort_by(|a, b| a.id.cmp(&b.id));
        for i in 0..group.len() {
            for j in (i + 1)..group.len() {
                let left = group[i];
                let right = group[j];
                if left.id == right.id {
                    continue;
                }
                if let Ok(Some(window)) = left.validity.intersection(&right.validity) {
                    let left_opaque = left.condition.contains_opaque();
                    let right_opaque = right.condition.contains_opaque();
                    let same_portable_condition = !left_opaque
                        && !right_opaque
                        && canonical_json_bytes(&left.condition).ok()
                            == canonical_json_bytes(&right.condition).ok();
                    let both_unconditional =
                        left.condition.is_literal_true() && right.condition.is_literal_true();

                    let (classification, reason) = if both_unconditional || same_portable_condition
                    {
                        (
                            OverlapClassification::DefiniteConflict,
                            format!(
                                "rules '{}' and '{}' share priority {priority} over overlapping validity window with unconditionally or identically matching conditions",
                                left.id, right.id
                            ),
                        )
                    } else if left_opaque || right_opaque {
                        (
                            OverlapClassification::PotentialConflict,
                            format!(
                                "rules '{}' and '{}' share priority {priority} over overlapping validity window with opaque predicate(s); conflict cannot be proven or ruled out statically",
                                left.id, right.id
                            ),
                        )
                    } else {
                        (
                            OverlapClassification::PotentialConflict,
                            format!(
                                "rules '{}' and '{}' share priority {priority} over overlapping validity window with distinct runtime conditions; conflict depends on input facts",
                                left.id, right.id
                            ),
                        )
                    };

                    diagnostics.push(ValidationDiagnostic {
                        code: match classification {
                            OverlapClassification::DefiniteConflict => {
                                "temporal.definite-priority-conflict".to_owned()
                            }
                            OverlapClassification::PotentialConflict => {
                                "temporal.potential-priority-conflict".to_owned()
                            }
                        },
                        severity: DiagnosticSeverity::Warning,
                        rule_id: Some(left.id.clone()),
                        related_rule_id: Some(right.id.clone()),
                        message: reason.clone(),
                    });

                    overlaps.push(OverlapFinding {
                        priority,
                        left_rule_id: left.id.clone(),
                        right_rule_id: right.id.clone(),
                        classification,
                        overlap_window: window,
                        reason,
                    });
                }
            }
        }
    }

    // Coverage policy check
    let complete_coverage_proven = has_unconditional_default;
    let coverage_note = if has_unconditional_default {
        "Open-ended unconditional default rule guarantees at least one applicable rule for any effective instant.".to_owned()
    } else if !opaque_predicates.is_empty() {
        "No open-ended unconditional default rule; opaque/foreign predicates cannot prove complete coverage through metadata inspection.".to_owned()
    } else {
        "No open-ended unconditional default rule; some dates or input combinations may resolve to explicit no-match.".to_owned()
    };

    if set.coverage_policy == CoveragePolicy::DefaultRequired && !has_unconditional_default {
        push_err(
            &mut diagnostics,
            "temporal.default-coverage-missing",
            None,
            None,
            "coveragePolicy is 'default-required' but no open-ended unconditional rule with isDefault=true is declared".to_owned(),
        );
    }

    let has_error = diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error);
    let has_unsupported = diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Unsupported);

    let status = if has_error {
        ValidationStatus::Invalid
    } else if has_unsupported {
        ValidationStatus::Unsupported
    } else {
        ValidationStatus::Valid
    };

    let mut limitations = vec![
        "Static validation checks declared contract syntax, intervals, types, bounds, and equal-priority overlaps; it does not prove native production runtime equivalence.".to_owned(),
    ];
    if !opaque_predicates.is_empty() {
        limitations.push(
            "Opaque foreign predicates cannot be evaluated by the portable reference profile and cannot establish coverage or disjointness statically.".to_owned(),
        );
    }

    Ok(ValidationReport {
        schema_version: EVALUATION_SCHEMA_VERSION.to_owned(),
        identity: EVALUATION_IDENTITY.to_owned(),
        status,
        provenance,
        rule_count: set.rules.len(),
        diagnostics,
        overlaps,
        opaque_predicates: opaque_predicates.into_iter().collect(),
        coverage_analysis: CoverageAnalysis {
            policy: set.coverage_policy,
            has_unconditional_default,
            complete_coverage_proven,
            note: coverage_note,
        },
        limitations,
    })
}

fn push_err(
    diagnostics: &mut Vec<ValidationDiagnostic>,
    code: &str,
    rule_id: Option<String>,
    related_rule_id: Option<String>,
    message: String,
) {
    diagnostics.push(ValidationDiagnostic {
        code: code.to_owned(),
        severity: DiagnosticSeverity::Error,
        rule_id,
        related_rule_id,
        message,
    });
}

fn is_valid_field_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn check_expr_bounds(
    expr: &Expr,
    rule_id: &str,
    slot: &str,
    set: &DecisionSet,
    diagnostics: &mut Vec<ValidationDiagnostic>,
) {
    let (depth, nodes) = expr.stats();
    if depth > set.limits.max_expression_depth {
        push_err(
            diagnostics,
            "temporal.expression-depth-exceeded",
            Some(rule_id.to_owned()),
            None,
            format!(
                "{slot} expression depth {depth} exceeds limit {}",
                set.limits.max_expression_depth
            ),
        );
    }
    if nodes > set.limits.max_expression_nodes {
        push_err(
            diagnostics,
            "temporal.expression-nodes-exceeded",
            Some(rule_id.to_owned()),
            None,
            format!(
                "{slot} expression node count {nodes} exceeds limit {}",
                set.limits.max_expression_nodes
            ),
        );
    }
}

fn lookup_field<'a>(path: &str, set: &'a DecisionSet) -> Result<&'a FieldSpec, String> {
    let Some((ns, key)) = path.split_once('.') else {
        return Err(format!(
            "field path '{path}' must start with 'subject.' or 'context.'"
        ));
    };
    let map = match ns {
        "subject" => &set.inputs.subject,
        "context" => &set.inputs.context,
        _ => return Err(format!("unknown input namespace '{ns}' in '{path}'")),
    };
    map.get(key)
        .ok_or_else(|| format!("undeclared input field '{path}'"))
}

fn infer_value_expr(
    expr: &Expr,
    rule_id: &str,
    set: &DecisionSet,
    diagnostics: &mut Vec<ValidationDiagnostic>,
) -> Option<InferredType> {
    match expr.op.as_str() {
        "opaque" => {
            if expr.r#ref.as_deref().unwrap_or("").is_empty() {
                push_err(
                    diagnostics,
                    "temporal.opaque-missing-ref",
                    Some(rule_id.to_owned()),
                    None,
                    "opaque expression requires a non-empty 'ref' identifier".to_owned(),
                );
            }
            Some(InferredType::Opaque)
        }
        "literal" => {
            let Some(val) = &expr.value else {
                push_err(
                    diagnostics,
                    "temporal.literal-missing-value",
                    Some(rule_id.to_owned()),
                    None,
                    "literal expression requires 'value'".to_owned(),
                );
                return None;
            };
            if let Err(err) = val.validate_portable(0) {
                push_err(
                    diagnostics,
                    "temporal.invalid-literal",
                    Some(rule_id.to_owned()),
                    None,
                    err,
                );
                return None;
            }
            Some(match val {
                TypedValue::Null => InferredType::Null,
                TypedValue::Boolean(_) => InferredType::Known(ValueKind::Boolean, false),
                TypedValue::Integer(_) => InferredType::Known(ValueKind::Integer, false),
                TypedValue::Decimal(_) => InferredType::Known(ValueKind::Decimal, false),
                TypedValue::String(_) => InferredType::Known(ValueKind::String, false),
                TypedValue::Money(_) => InferredType::Known(ValueKind::Money, false),
                TypedValue::Object(_) => InferredType::Known(ValueKind::Object, false),
            })
        }
        "field" => {
            let Some(path) = expr.path.as_deref() else {
                push_err(
                    diagnostics,
                    "temporal.field-missing-path",
                    Some(rule_id.to_owned()),
                    None,
                    "field expression requires 'path'".to_owned(),
                );
                return None;
            };
            match lookup_field(path, set) {
                Ok(spec) => Some(InferredType::Known(spec.field_type, spec.nullable)),
                Err(err) => {
                    push_err(
                        diagnostics,
                        "temporal.undeclared-field",
                        Some(rule_id.to_owned()),
                        None,
                        err,
                    );
                    None
                }
            }
        }
        "add" | "sub" | "mul" => {
            let (Some(l), Some(r)) = (&expr.left, &expr.right) else {
                push_err(
                    diagnostics,
                    "temporal.binary-op-arity",
                    Some(rule_id.to_owned()),
                    None,
                    format!("operator '{}' requires 'left' and 'right'", expr.op),
                );
                return None;
            };
            let lt = infer_value_expr(l, rule_id, set, diagnostics)?;
            let rt = infer_value_expr(r, rule_id, set, diagnostics)?;
            match (expr.op.as_str(), lt, rt) {
                (_, InferredType::Opaque, _) | (_, _, InferredType::Opaque) => {
                    Some(InferredType::Opaque)
                }
                (
                    "add" | "sub",
                    InferredType::Known(ValueKind::Integer, false),
                    InferredType::Known(ValueKind::Integer, false),
                ) => Some(InferredType::Known(ValueKind::Integer, false)),
                (
                    "add" | "sub",
                    InferredType::Known(ValueKind::Decimal, false),
                    InferredType::Known(ValueKind::Decimal, false),
                ) => Some(InferredType::Known(ValueKind::Decimal, false)),
                (
                    "add" | "sub",
                    InferredType::Known(ValueKind::Money, false),
                    InferredType::Known(ValueKind::Money, false),
                ) => Some(InferredType::Known(ValueKind::Money, false)),
                (
                    "mul",
                    InferredType::Known(ValueKind::Integer, false),
                    InferredType::Known(ValueKind::Integer, false),
                ) => Some(InferredType::Known(ValueKind::Integer, false)),
                (
                    "mul",
                    InferredType::Known(ValueKind::Decimal, false),
                    InferredType::Known(ValueKind::Decimal, false),
                )
                | (
                    "mul",
                    InferredType::Known(ValueKind::Integer, false),
                    InferredType::Known(ValueKind::Decimal, false),
                )
                | (
                    "mul",
                    InferredType::Known(ValueKind::Decimal, false),
                    InferredType::Known(ValueKind::Integer, false),
                ) => Some(InferredType::Known(ValueKind::Decimal, false)),
                (
                    "mul",
                    InferredType::Known(ValueKind::Money, false),
                    InferredType::Known(ValueKind::Decimal | ValueKind::Integer, false),
                )
                | (
                    "mul",
                    InferredType::Known(ValueKind::Decimal | ValueKind::Integer, false),
                    InferredType::Known(ValueKind::Money, false),
                ) => Some(InferredType::Known(ValueKind::Money, false)),
                _ => {
                    push_err(
                        diagnostics,
                        "temporal.arithmetic-type-mismatch",
                        Some(rule_id.to_owned()),
                        None,
                        format!(
                            "incompatible operand types {lt:?} and {rt:?} for '{}'",
                            expr.op
                        ),
                    );
                    None
                }
            }
        }
        other => {
            if !SUPPORTED_VALUE_OPS.contains(&other) {
                diagnostics.push(ValidationDiagnostic {
                    code: "temporal.unsupported-operator".to_owned(),
                    severity: DiagnosticSeverity::Unsupported,
                    rule_id: Some(rule_id.to_owned()),
                    related_rule_id: None,
                    message: format!("unsupported value expression operator '{other}'"),
                });
            }
            None
        }
    }
}

fn check_condition_expr(
    expr: &Expr,
    rule_id: &str,
    set: &DecisionSet,
    diagnostics: &mut Vec<ValidationDiagnostic>,
) -> Option<InferredType> {
    match expr.op.as_str() {
        "literal" | "field" | "opaque" => infer_value_expr(expr, rule_id, set, diagnostics),
        "exists" => {
            let Some(path) = expr.path.as_deref() else {
                push_err(
                    diagnostics,
                    "temporal.exists-missing-path",
                    Some(rule_id.to_owned()),
                    None,
                    "'exists' operator requires 'path'".to_owned(),
                );
                return None;
            };
            if let Err(err) = lookup_field(path, set) {
                push_err(
                    diagnostics,
                    "temporal.undeclared-field",
                    Some(rule_id.to_owned()),
                    None,
                    err,
                );
                return None;
            }
            Some(InferredType::Known(ValueKind::Boolean, false))
        }
        "not" => {
            let Some(arg) = &expr.arg else {
                push_err(
                    diagnostics,
                    "temporal.unary-op-arity",
                    Some(rule_id.to_owned()),
                    None,
                    "'not' operator requires 'arg'".to_owned(),
                );
                return None;
            };
            let t = check_condition_expr(arg, rule_id, set, diagnostics)?;
            match t {
                InferredType::Known(ValueKind::Boolean, false) => Some(t),
                InferredType::Opaque => Some(InferredType::Opaque),
                _ => {
                    push_err(
                        diagnostics,
                        "temporal.boolean-op-type-mismatch",
                        Some(rule_id.to_owned()),
                        None,
                        format!("'not' requires boolean operand, got {t:?}"),
                    );
                    None
                }
            }
        }
        "and" | "or" => {
            let Some(args) = &expr.args else {
                push_err(
                    diagnostics,
                    "temporal.variadic-op-arity",
                    Some(rule_id.to_owned()),
                    None,
                    format!("'{}' operator requires non-empty 'args'", expr.op),
                );
                return None;
            };
            if args.is_empty() {
                push_err(
                    diagnostics,
                    "temporal.variadic-op-arity",
                    Some(rule_id.to_owned()),
                    None,
                    format!(
                        "'{}' operator requires at least one item in 'args'",
                        expr.op
                    ),
                );
                return None;
            }
            let mut has_opaque = false;
            for child in args {
                match check_condition_expr(child, rule_id, set, diagnostics) {
                    Some(InferredType::Known(ValueKind::Boolean, false)) => {}
                    Some(InferredType::Opaque) => has_opaque = true,
                    Some(other) => {
                        push_err(
                            diagnostics,
                            "temporal.boolean-op-type-mismatch",
                            Some(rule_id.to_owned()),
                            None,
                            format!("'{}' requires boolean operands, got {other:?}", expr.op),
                        );
                    }
                    None => {}
                }
            }
            Some(if has_opaque {
                InferredType::Opaque
            } else {
                InferredType::Known(ValueKind::Boolean, false)
            })
        }
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" => {
            let (Some(l), Some(r)) = (&expr.left, &expr.right) else {
                push_err(
                    diagnostics,
                    "temporal.binary-op-arity",
                    Some(rule_id.to_owned()),
                    None,
                    format!("comparison '{}' requires 'left' and 'right'", expr.op),
                );
                return None;
            };
            let lt = infer_value_expr(l, rule_id, set, diagnostics)?;
            let rt = infer_value_expr(r, rule_id, set, diagnostics)?;
            if lt == InferredType::Opaque || rt == InferredType::Opaque {
                return Some(InferredType::Opaque);
            }
            let is_order = matches!(expr.op.as_str(), "lt" | "lte" | "gt" | "gte");
            let compatible = match (lt, rt) {
                (InferredType::Known(a, _), InferredType::Known(b, _)) if a == b => {
                    if is_order {
                        matches!(
                            a,
                            ValueKind::Integer
                                | ValueKind::Decimal
                                | ValueKind::Money
                                | ValueKind::String
                        )
                    } else {
                        true
                    }
                }
                (InferredType::Known(_, true), InferredType::Null)
                | (InferredType::Null, InferredType::Known(_, true))
                | (InferredType::Null, InferredType::Null)
                    if !is_order =>
                {
                    true
                }
                _ => false,
            };
            if !compatible {
                push_err(
                    diagnostics,
                    "temporal.comparison-type-mismatch",
                    Some(rule_id.to_owned()),
                    None,
                    format!(
                        "incompatible comparison '{}' between {lt:?} and {rt:?}",
                        expr.op
                    ),
                );
                return None;
            }
            Some(InferredType::Known(ValueKind::Boolean, false))
        }
        "in" => {
            let (Some(l), Some(vals)) = (&expr.left, &expr.values) else {
                push_err(
                    diagnostics,
                    "temporal.in-op-arity",
                    Some(rule_id.to_owned()),
                    None,
                    "'in' operator requires 'left' and 'values'".to_owned(),
                );
                return None;
            };
            let lt = infer_value_expr(l, rule_id, set, diagnostics)?;
            for v in vals {
                if let Err(err) = v.validate_portable(0) {
                    push_err(
                        diagnostics,
                        "temporal.invalid-literal",
                        Some(rule_id.to_owned()),
                        None,
                        err,
                    );
                }
            }
            if lt == InferredType::Opaque {
                return Some(InferredType::Opaque);
            }
            Some(InferredType::Known(ValueKind::Boolean, false))
        }
        other => {
            if !SUPPORTED_BOOL_OPS.contains(&other) {
                diagnostics.push(ValidationDiagnostic {
                    code: "temporal.unsupported-operator".to_owned(),
                    severity: DiagnosticSeverity::Unsupported,
                    rule_id: Some(rule_id.to_owned()),
                    related_rule_id: None,
                    message: format!("unsupported condition operator '{other}'"),
                });
            }
            None
        }
    }
}

fn check_outcome_expr(
    expr: &Expr,
    rule_id: &str,
    set: &DecisionSet,
    diagnostics: &mut Vec<ValidationDiagnostic>,
) {
    if expr.op == "literal" {
        if let Some(val) = &expr.value {
            if let Err(err) = val.matches_outcome_type(&set.outcome_type) {
                push_err(
                    diagnostics,
                    "temporal.outcome-type-mismatch",
                    Some(rule_id.to_owned()),
                    None,
                    err,
                );
            }
            return;
        }
    }
    if let Some(inferred) = infer_value_expr(expr, rule_id, set, diagnostics) {
        match inferred {
            InferredType::Opaque => {}
            InferredType::Null => {
                if !set.outcome_type.nullable {
                    push_err(
                        diagnostics,
                        "temporal.outcome-null-forbidden",
                        Some(rule_id.to_owned()),
                        None,
                        "null outcome is forbidden when outcomeType.nullable is false".to_owned(),
                    );
                }
            }
            InferredType::Known(kind, nullable) => {
                if kind != set.outcome_type.kind {
                    push_err(
                        diagnostics,
                        "temporal.outcome-type-mismatch",
                        Some(rule_id.to_owned()),
                        None,
                        format!(
                            "outcome expression produces {kind:?}, expected {:?}",
                            set.outcome_type.kind
                        ),
                    );
                } else if nullable && !set.outcome_type.nullable {
                    push_err(
                        diagnostics,
                        "temporal.outcome-null-forbidden",
                        Some(rule_id.to_owned()),
                        None,
                        "nullable field cannot populate non-nullable outcomeType".to_owned(),
                    );
                }
            }
        }
    }
}
