//! Temporal business decisions attachment, validation, deterministic reference
//! evaluation, portable immutable snapshots, replay checks, and structural +
//! behavioral diff (issues #212, #213, #214, #215, #216; ADR-0052).

pub mod diff;
pub mod evaluate;
pub mod snapshot;
pub mod types;
pub mod validate;

pub use diff::diff_decision_sets;
pub use evaluate::evaluate_decision_set;
pub use snapshot::{
    create_snapshot, evidence_digest, project_input_facts, replay_snapshot, verify_snapshot,
    SnapshotOptions,
};
pub use types::*;
pub use validate::validate_decision_set;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn lit_bool(b: bool) -> Expr {
        Expr {
            op: "literal".to_owned(),
            path: None,
            value: Some(TypedValue::Boolean(b)),
            values: None,
            left: None,
            right: None,
            arg: None,
            args: None,
            r#ref: None,
            description: None,
        }
    }

    fn lit_money(amount: &str, currency: &str) -> Expr {
        Expr {
            op: "literal".to_owned(),
            path: None,
            value: Some(TypedValue::Money(MoneyValue {
                amount: amount.to_owned(),
                currency: currency.to_owned(),
            })),
            values: None,
            left: None,
            right: None,
            arg: None,
            args: None,
            r#ref: None,
            description: None,
        }
    }

    fn lit_str(s: &str) -> Expr {
        Expr {
            op: "literal".to_owned(),
            path: None,
            value: Some(TypedValue::String(s.to_owned())),
            values: None,
            left: None,
            right: None,
            arg: None,
            args: None,
            r#ref: None,
            description: None,
        }
    }

    fn field(path: &str) -> Expr {
        Expr {
            op: "field".to_owned(),
            path: Some(path.to_owned()),
            value: None,
            values: None,
            left: None,
            right: None,
            arg: None,
            args: None,
            r#ref: None,
            description: None,
        }
    }

    fn eq(left: Expr, right: Expr) -> Expr {
        Expr {
            op: "eq".to_owned(),
            path: None,
            value: None,
            values: None,
            left: Some(Box::new(left)),
            right: Some(Box::new(right)),
            arg: None,
            args: None,
            r#ref: None,
            description: None,
        }
    }

    fn and(args: Vec<Expr>) -> Expr {
        Expr {
            op: "and".to_owned(),
            path: None,
            value: None,
            values: None,
            left: None,
            right: None,
            arg: None,
            args: Some(args),
            r#ref: None,
            description: None,
        }
    }

    fn vehicle_pricing_set() -> DecisionSet {
        let mut subject = BTreeMap::new();
        subject.insert(
            "powertrain".to_owned(),
            FieldSpec {
                field_type: ValueKind::String,
                required: true,
                nullable: false,
                currency: None,
                privacy: PrivacyClass::Public,
                include_in_replay_projection: true,
                description: Some("Vehicle powertrain (ev, ice, hybrid)".to_owned()),
            },
        );
        subject.insert(
            "country".to_owned(),
            FieldSpec {
                field_type: ValueKind::String,
                required: true,
                nullable: false,
                currency: None,
                privacy: PrivacyClass::Public,
                include_in_replay_projection: true,
                description: Some("ISO country code".to_owned()),
            },
        );
        subject.insert(
            "customer_email".to_owned(),
            FieldSpec {
                field_type: ValueKind::String,
                required: false,
                nullable: true,
                currency: None,
                privacy: PrivacyClass::Pii,
                include_in_replay_projection: true, // MUST still be omitted because PII!
                description: Some("Customer email (PII)".to_owned()),
            },
        );

        let mut context = BTreeMap::new();
        context.insert(
            "channel".to_owned(),
            FieldSpec {
                field_type: ValueKind::String,
                required: false,
                nullable: false,
                currency: None,
                privacy: PrivacyClass::Internal,
                include_in_replay_projection: true,
                description: None,
            },
        );

        DecisionSet {
            schema_version: DECISION_SET_SCHEMA_VERSION.to_owned(),
            identity: DECISION_SET_IDENTITY.to_owned(),
            id: "fleet.vehicle_pricing".to_owned(),
            title: Some("Vehicle Pricing Temporal Policy".to_owned()),
            description: Some(
                "Dated pricing with fallback, country, and yearly EV policies".to_owned(),
            ),
            policy_version: "2026.1".to_owned(),
            semantics_version: SEMANTICS_VERSION.to_owned(),
            implementation_revision: "git:abc1234".to_owned(),
            model_ref: Some(ModelPin {
                project_id: "fleet".to_owned(),
                schema_version: "1.3.6".to_owned(),
                digest: format!("sha256:{}", "a".repeat(64)),
                operation_id: Some("fleet.quote_vehicle_price".to_owned()),
            }),
            ir_ref: Some(IrPin {
                identity: "dev.lekalo.ir@1.3.6".to_owned(),
                digest: format!("sha256:{}", "b".repeat(64)),
            }),
            resolution_strategy: ResolutionStrategy::HighestPrioritySingleWinner,
            coverage_policy: CoveragePolicy::DefaultRequired,
            outcome_type: OutcomeTypeSpec {
                kind: ValueKind::Money,
                nullable: false,
                currency: Some("EUR".to_owned()),
                fields: BTreeMap::new(),
            },
            inputs: InputsSpec { subject, context },
            limits: LimitsSpec::default(),
            rules: vec![
                Rule {
                    id: "pricing.global_default".to_owned(),
                    policy_version: "1.0".to_owned(),
                    description: Some("Global open-ended fallback".to_owned()),
                    priority: 10,
                    is_default: true,
                    validity: ValidityPeriod {
                        from: None,
                        until: None,
                    },
                    condition: lit_bool(true),
                    outcome: lit_money("500.00", "EUR"),
                    reason: "Global fallback vehicle tariff applied".to_owned(),
                    reason_code: Some("PRICE_GLOBAL_DEFAULT".to_owned()),
                    non_applicable_reason: None,
                    diagnostic_data: BTreeMap::new(),
                },
                Rule {
                    id: "pricing.de_standard".to_owned(),
                    policy_version: "1.0".to_owned(),
                    description: Some("Germany standard tariff".to_owned()),
                    priority: 50,
                    is_default: false,
                    validity: ValidityPeriod {
                        from: Some("2025-01-01T00:00:00Z".to_owned()),
                        until: None,
                    },
                    condition: eq(field("subject.country"), lit_str("DE")),
                    outcome: lit_money("450.00", "EUR"),
                    reason: "Germany country-specific vehicle tariff applied".to_owned(),
                    reason_code: Some("PRICE_DE_STANDARD".to_owned()),
                    non_applicable_reason: Some("Vehicle country is not DE".to_owned()),
                    diagnostic_data: BTreeMap::new(),
                },
                Rule {
                    id: "pricing.ev_2025".to_owned(),
                    policy_version: "2025.1".to_owned(),
                    description: Some("2025 EV incentive tariff".to_owned()),
                    priority: 100,
                    is_default: false,
                    validity: ValidityPeriod {
                        from: Some("2025-01-01T00:00:00Z".to_owned()),
                        until: Some("2026-01-01T00:00:00Z".to_owned()),
                    },
                    condition: and(vec![
                        eq(field("subject.country"), lit_str("DE")),
                        eq(field("subject.powertrain"), lit_str("ev")),
                    ]),
                    outcome: lit_money("320.00", "EUR"),
                    reason: "2025 German EV incentive tariff applied".to_owned(),
                    reason_code: Some("PRICE_DE_EV_2025".to_owned()),
                    non_applicable_reason: Some("Requires DE EV vehicle".to_owned()),
                    diagnostic_data: BTreeMap::new(),
                },
                Rule {
                    id: "pricing.ev_2026".to_owned(),
                    policy_version: "2026.1".to_owned(),
                    description: Some("2026 EV tariff".to_owned()),
                    priority: 100,
                    is_default: false,
                    validity: ValidityPeriod {
                        from: Some("2026-01-01T00:00:00Z".to_owned()),
                        until: Some("2027-01-01T00:00:00Z".to_owned()),
                    },
                    condition: and(vec![
                        eq(field("subject.country"), lit_str("DE")),
                        eq(field("subject.powertrain"), lit_str("ev")),
                    ]),
                    outcome: lit_money("360.00", "EUR"),
                    reason: "2026 German EV tariff applied".to_owned(),
                    reason_code: Some("PRICE_DE_EV_2026".to_owned()),
                    non_applicable_reason: Some("Requires DE EV vehicle".to_owned()),
                    diagnostic_data: BTreeMap::new(),
                },
            ],
        }
    }

    fn ev_de_input(effective_at: &str) -> EvaluationInput {
        let mut subject = BTreeMap::new();
        subject.insert("country".to_owned(), TypedValue::String("DE".to_owned()));
        subject.insert("powertrain".to_owned(), TypedValue::String("ev".to_owned()));
        subject.insert(
            "customer_email".to_owned(),
            TypedValue::String("alice@example.org".to_owned()),
        );
        EvaluationInput {
            effective_at: effective_at.to_owned(),
            executed_at: "2026-06-15T12:00:00Z".to_owned(),
            subject,
            context: BTreeMap::new(),
            operational_faults: BTreeMap::new(),
        }
    }

    #[test]
    fn validates_boundaries_offsets_shadowed_and_skips_outside_validity() {
        let set = vehicle_pricing_set();
        let val = validate_decision_set(&set).expect("validate");
        assert_eq!(val.status, ValidationStatus::Valid);
        assert!(val.overlaps.is_empty());
        assert!(val.coverage_analysis.complete_coverage_proven);

        // Before 2025 -> only global default is in-window; 2025/2026/DE skipped
        let before = evaluate_decision_set(&set, &ev_de_input("2024-12-31T23:59:59Z")).unwrap();
        assert_eq!(before.resolution.status, ResolutionStatus::Winner);
        assert_eq!(
            before.resolution.winner_rule_id.as_deref(),
            Some("pricing.global_default")
        );
        assert_eq!(before.candidates.iter().filter(|c| !c.evaluated).count(), 3);

        // Exactly at 2026-01-01T00:00:00Z: [from, until) means 2025 ends (excluded) & 2026 starts (included)!
        let at_utc = evaluate_decision_set(&set, &ev_de_input("2026-01-01T00:00:00Z")).unwrap();
        let at_plus2 =
            evaluate_decision_set(&set, &ev_de_input("2026-01-01T02:00:00+02:00")).unwrap();
        let at_minus5 =
            evaluate_decision_set(&set, &ev_de_input("2025-12-31T19:00:00-05:00")).unwrap();

        for rep in [&at_utc, &at_plus2, &at_minus5] {
            assert_eq!(rep.timing.effective_at, "2026-01-01T00:00:00Z");
            assert_eq!(rep.resolution.status, ResolutionStatus::Winner);
            assert_eq!(
                rep.resolution.winner_rule_id.as_deref(),
                Some("pricing.ev_2026")
            );
            assert_eq!(
                rep.resolution.outcome,
                Some(TypedValue::Money(MoneyValue {
                    amount: "360.00".to_owned(),
                    currency: "EUR".to_owned(),
                }))
            );
            // Lower-priority applicable fallbacks MUST be evaluated and marked Shadowed
            let de = rep
                .candidates
                .iter()
                .find(|c| c.rule_id == "pricing.de_standard")
                .unwrap();
            assert!(de.evaluated);
            assert_eq!(de.applicability, ApplicabilityStatus::Applicable);
            assert_eq!(de.role, CandidateRole::Shadowed);
            // 2025 EV rule MUST NOT be evaluated (outside validity)
            let ev25 = rep
                .candidates
                .iter()
                .find(|c| c.rule_id == "pricing.ev_2025")
                .unwrap();
            assert!(!ev25.evaluated);
            assert_eq!(ev25.applicability, ApplicabilityStatus::OutsideValidity);
            assert_eq!(ev25.role, CandidateRole::OutsideValidity);
        }
    }

    #[test]
    fn permutation_invariance_conflict_nomatch_and_nullable_outcome() {
        let mut set = vehicle_pricing_set();
        // Add a conflicting priority-100 rule for 2026 DE EV
        let mut conflict_rule = set.rules[3].clone();
        conflict_rule.id = "pricing.ev_2026_promo".to_owned();
        conflict_rule.outcome = lit_money("340.00", "EUR");
        set.rules.push(conflict_rule);

        let eval_a = evaluate_decision_set(&set, &ev_de_input("2026-06-01T00:00:00Z")).unwrap();
        assert_eq!(eval_a.resolution.status, ResolutionStatus::Conflict);
        assert_eq!(
            eval_a.resolution.conflicting_rule_ids,
            vec!["pricing.ev_2026", "pricing.ev_2026_promo"]
        );
        assert!(!eval_a.resolution.outcome_present);
        assert_eq!(eval_a.candidates.len(), 5); // complete breakdown survives conflict!

        // Reverse rule registration order -> semantic and canonical candidate output MUST match identically
        let mut permuted = set.clone();
        permuted.rules.reverse();
        let eval_b =
            evaluate_decision_set(&permuted, &ev_de_input("2026-06-01T00:00:00Z")).unwrap();
        assert_eq!(eval_a.resolution, eval_b.resolution);
        assert_eq!(eval_a.candidates, eval_b.candidates);

        // No-match when default is removed and country is FR
        let mut no_default = vehicle_pricing_set();
        no_default.coverage_policy = CoveragePolicy::Optional;
        no_default
            .rules
            .retain(|r| r.id != "pricing.global_default");
        let mut fr_in = ev_de_input("2026-06-01T00:00:00Z");
        fr_in
            .subject
            .insert("country".to_owned(), TypedValue::String("FR".to_owned()));
        let nomatch = evaluate_decision_set(&no_default, &fr_in).unwrap();
        assert_eq!(nomatch.resolution.status, ResolutionStatus::NoMatch);
        assert!(!nomatch.resolution.outcome_present);
        assert!(nomatch.resolution.outcome.is_none());
        assert_eq!(nomatch.candidates.len(), 3);

        // Legitimate null outcome when nullable=true (distinct from no-match!)
        let mut nullable_set = vehicle_pricing_set();
        nullable_set.outcome_type.nullable = true;
        nullable_set.rules[3].outcome = Expr {
            op: "literal".to_owned(),
            path: None,
            value: Some(TypedValue::Null),
            values: None,
            left: None,
            right: None,
            arg: None,
            args: None,
            r#ref: None,
            description: None,
        };
        let null_win =
            evaluate_decision_set(&nullable_set, &ev_de_input("2026-06-01T00:00:00Z")).unwrap();
        assert_eq!(null_win.resolution.status, ResolutionStatus::Winner);
        assert!(null_win.resolution.outcome_present);
        assert_eq!(null_win.resolution.outcome, Some(TypedValue::Null));
    }

    #[test]
    fn rejects_invalid_intervals_duplicates_and_isolates_operational_failures() {
        let mut bad = vehicle_pricing_set();
        bad.rules[2].validity = ValidityPeriod {
            from: Some("2026-01-01T00:00:00Z".to_owned()),
            until: Some("2026-01-01T00:00:00Z".to_owned()),
        };
        let dup = bad.rules[0].clone();
        bad.rules.push(dup);
        let rep = validate_decision_set(&bad).unwrap();
        assert_eq!(rep.status, ValidationStatus::Invalid);
        assert!(rep
            .diagnostics
            .iter()
            .any(|d| d.code == "temporal.invalid-validity-interval"));
        assert!(rep
            .diagnostics
            .iter()
            .any(|d| d.code == "temporal.duplicate-rule-id"));

        // Operational fault on in-window rule MUST NOT silently fall back to global_default!
        let set = vehicle_pricing_set();
        let mut faulty = ev_de_input("2026-06-01T00:00:00Z");
        faulty.operational_faults.insert(
            "pricing.ev_2026".to_owned(),
            "rate lookup timeout".to_owned(),
        );
        let err_rep = evaluate_decision_set(&set, &faulty).unwrap();
        assert_eq!(
            err_rep.resolution.status,
            ResolutionStatus::OperationalError
        );
        assert!(err_rep.resolution.winner_rule_id.is_none());
        assert!(!err_rep.resolution.outcome_present);

        // Fault on an OUTSIDE-VALIDITY rule (pricing.ev_2025 at 2026 date) MUST NOT fire
        // because outside-validity candidates are never evaluated!
        let mut outside_fault = ev_de_input("2026-06-01T00:00:00Z");
        outside_fault.operational_faults.insert(
            "pricing.ev_2025".to_owned(),
            "would fail if evaluated".to_owned(),
        );
        let ok_rep = evaluate_decision_set(&set, &outside_fault).unwrap();
        assert_eq!(ok_rep.resolution.status, ResolutionStatus::Winner);
        assert_eq!(
            ok_rep.resolution.winner_rule_id.as_deref(),
            Some("pricing.ev_2026")
        );
    }

    #[test]
    fn snapshot_immutability_privacy_verify_and_replay_bounds() {
        let mut set = vehicle_pricing_set();
        let mut input = ev_de_input("2026-03-10T10:00:00Z");
        let eval = evaluate_decision_set(&set, &input).unwrap();

        // 1. Evidence-only snapshot (no replay material)
        let opts_evidence =
            SnapshotOptions::for_business_record("invoice", "INV-2026-001", "issued-price");
        let snap_evidence = create_snapshot(&set, &eval, &input, &opts_evidence).unwrap();

        // PII customer_email MUST be omitted from projectedFacts even though include_in_replay_projection was true
        assert!(!snap_evidence
            .input_fact_projection
            .projected_facts
            .subject
            .contains_key("customer_email"));
        assert!(snap_evidence
            .input_fact_projection
            .omitted_fields
            .contains(&"subject.customer_email".to_owned()));

        // Verify passes cleanly
        let ver = verify_snapshot(&snap_evidence).unwrap();
        assert!(ver.valid);
        assert!(!ver.has_complete_replay_material);

        // Replay WITHOUT replay material MUST fail closed as replay-material-missing
        let rep_missing = replay_snapshot(&set, &snap_evidence).unwrap();
        assert_eq!(rep_missing.status, ReplayStatus::ReplayMaterialMissing);

        // 2. Normal replay material never carries PII and cannot claim completeness.
        let mut opts_replay = opts_evidence.clone();
        opts_replay.include_replay_material = true;
        let partial = create_snapshot(&set, &eval, &input, &opts_replay).unwrap();
        let material = partial.replay_material.as_ref().unwrap();
        assert_eq!(material.completeness, ReplayCompleteness::Partial);
        assert!(!material
            .frozen_inputs
            .subject
            .contains_key("customer_email"));
        let verified_partial = verify_snapshot(&partial).unwrap();
        assert!(!verified_partial.has_complete_replay_material);
        assert_eq!(
            replay_snapshot(&set, &partial).unwrap().status,
            ReplayStatus::ReplayMaterialMissing
        );

        // An explicit private retention opt-in can freeze a replay-allowlisted PII
        // fact without adding it to the normal projection.
        opts_replay.include_private_replay_material = true;
        assert!(create_snapshot(&set, &eval, &input, &opts_replay).is_err());
        opts_replay.retention_policy = "private-invoice-fixture".to_owned();
        let snap_replay = create_snapshot(&set, &eval, &input, &opts_replay).unwrap();
        let material = snap_replay.replay_material.as_ref().unwrap();
        assert_eq!(material.completeness, ReplayCompleteness::Complete);
        assert!(material
            .frozen_inputs
            .subject
            .contains_key("customer_email"));
        assert!(!snap_replay
            .input_fact_projection
            .projected_facts
            .subject
            .contains_key("customer_email"));

        // Mutate original decision set & input AFTER snapshot creation -> snapshot stays immutable!
        let original_set = set.clone();
        set.rules[3].outcome = lit_money("999.00", "EUR");
        input
            .subject
            .insert("country".to_owned(), TypedValue::String("US".to_owned()));
        assert_eq!(
            snap_replay.decision_evidence.resolution.outcome,
            Some(TypedValue::Money(MoneyValue {
                amount: "360.00".to_owned(),
                currency: "EUR".to_owned(),
            }))
        );
        assert!(verify_snapshot(&snap_replay).unwrap().valid);

        // Replay against original pinned set -> Reproduced
        let reproduced = replay_snapshot(&original_set, &snap_replay).unwrap();
        assert_eq!(reproduced.status, ReplayStatus::Reproduced);
        assert!(reproduced.decision_set_digest_match);

        // Same result and candidate explanations at a different revision are
        // a recalculation, not successful historical replay.
        let mut revised = original_set.clone();
        revised.implementation_revision.push_str("-revised");
        let recalculated = replay_snapshot(&revised, &snap_replay).unwrap();
        assert_eq!(recalculated.status, ReplayStatus::Diverged);
        assert!(!recalculated.decision_set_digest_match);
        assert_eq!(recalculated.outcome_matched, Some(true));
        assert_eq!(recalculated.explanation_matched, Some(true));

        // Replay against modified set -> Diverged with decision_set_digest_match = false
        let diverged = replay_snapshot(&set, &snap_replay).unwrap();
        assert_eq!(diverged.status, ReplayStatus::Diverged);
        assert!(!diverged.decision_set_digest_match);
        assert_eq!(diverged.outcome_matched, Some(false));

        // Tampered snapshot fails verification & replay
        let mut tampered = snap_replay.clone();
        tampered.decision_evidence.resolution.reason = "Forged reason".to_owned();
        assert!(!verify_snapshot(&tampered).unwrap().valid);
        assert_eq!(
            replay_snapshot(&original_set, &tampered).unwrap().status,
            ReplayStatus::InvalidSnapshot
        );
    }

    #[test]
    fn snapshot_rejects_a_different_projection_policy_after_evaluation() {
        let mut set = vehicle_pricing_set();
        let input = ev_de_input("2026-03-10T10:00:00Z");
        let eval = evaluate_decision_set(&set, &input).unwrap();
        let mut opts = SnapshotOptions::for_business_record("invoice", "fixture", "issued-price");

        // A later policy must not expose PII under the original evaluation's provenance.
        set.inputs
            .subject
            .get_mut("customer_email")
            .unwrap()
            .privacy = PrivacyClass::Public;
        for include_replay in [false, true] {
            opts.include_replay_material = include_replay;
            assert!(create_snapshot(&set, &eval, &input, &opts).is_err());
        }
    }

    #[test]
    fn replay_material_respects_allowlist_and_fault_boundary() {
        let mut set = vehicle_pricing_set();
        let mut input = ev_de_input("2026-03-10T10:00:00Z");
        let mut field = set.inputs.subject["customer_email"].clone();
        field.privacy = PrivacyClass::Restricted;
        set.inputs
            .context
            .insert("secret".to_owned(), field.clone());
        field.include_in_replay_projection = false;
        set.inputs.context.insert("denied".to_owned(), field);
        input.context.insert(
            "secret".to_owned(),
            TypedValue::String("fixture-restricted".to_owned()),
        );
        input.context.insert(
            "denied".to_owned(),
            TypedValue::String("fixture-denied".to_owned()),
        );
        let eval = evaluate_decision_set(&set, &input).unwrap();
        let mut opts = SnapshotOptions::for_business_record("invoice", "fixture", "issued-price");
        opts.include_replay_material = true;
        let normal = create_snapshot(&set, &eval, &input, &opts).unwrap();
        let frozen = &normal.replay_material.as_ref().unwrap().frozen_inputs;
        assert!(!frozen.subject.contains_key("customer_email"));
        assert!(!frozen.context.contains_key("secret"));
        assert!(!frozen.context.contains_key("denied"));

        opts.include_private_replay_material = true;
        opts.retention_policy = "private-fixture".to_owned();
        let private = create_snapshot(&set, &eval, &input, &opts).unwrap();
        let material = private.replay_material.as_ref().unwrap();
        assert!(material.frozen_inputs.context.contains_key("secret"));
        assert!(!material.frozen_inputs.context.contains_key("denied"));
        assert_eq!(material.completeness, ReplayCompleteness::Partial);
        assert_eq!(
            replay_snapshot(&set, &private).unwrap().status,
            ReplayStatus::ReplayMaterialMissing
        );

        // Even complete allowlisted data cannot reconstruct the fault map.
        input.context.remove("denied");
        input
            .operational_faults
            .insert("pricing.ev_2026".to_owned(), "fixture fault".to_owned());
        let fault_eval = evaluate_decision_set(&set, &input).unwrap();
        let fault = create_snapshot(&set, &fault_eval, &input, &opts).unwrap();
        assert_eq!(
            fault.replay_material.as_ref().unwrap().completeness,
            ReplayCompleteness::Partial
        );
    }

    #[test]
    fn behavioral_diff_classifies_all_delta_types_and_never_fakes_verdict_on_error() {
        let base = vehicle_pricing_set();
        let mut candidate = vehicle_pricing_set();
        candidate.policy_version = "2026.2".to_owned();
        // Change 2026 EV tariff price: 360 -> 390 EUR (outcome-changed on 2026 DE EV)
        candidate.rules[3].outcome = lit_money("390.00", "EUR");
        // Change reason text only on DE standard rule (reason-changed-same-winner on 2026 DE ICE)
        candidate.rules[1].reason =
            "Updated wording for Germany standard vehicle tariff".to_owned();
        // Add a higher-priority rule matching FR with SAME 500 EUR outcome (winner-changed-same-outcome)
        candidate.rules.push(Rule {
            id: "pricing.fr_parity".to_owned(),
            policy_version: "2026.2".to_owned(),
            description: None,
            priority: 40,
            is_default: false,
            validity: ValidityPeriod {
                from: Some("2026-01-01T00:00:00Z".to_owned()),
                until: None,
            },
            condition: eq(field("subject.country"), lit_str("FR")),
            outcome: lit_money("500.00", "EUR"),
            reason: "France parity tariff matches global price".to_owned(),
            reason_code: Some("PRICE_FR_PARITY".to_owned()),
            non_applicable_reason: None,
            diagnostic_data: BTreeMap::new(),
        });

        let make_case = |id: &str, date: &str, country: &str, pt: &str| {
            let mut subject = BTreeMap::new();
            subject.insert("country".to_owned(), TypedValue::String(country.to_owned()));
            subject.insert("powertrain".to_owned(), TypedValue::String(pt.to_owned()));
            subject.insert(
                "customer_email".to_owned(),
                TypedValue::String("secret@example.org".to_owned()),
            );
            ScenarioCase {
                case_id: id.to_owned(),
                description: None,
                effective_at: date.to_owned(),
                executed_at: "2026-07-01T00:00:00Z".to_owned(),
                subject,
                context: BTreeMap::new(),
                operational_faults: BTreeMap::new(),
            }
        };

        let corpus = ScenarioCorpus {
            id: "fleet.pricing.2026-rollout".to_owned(),
            description: Some("2026 tariff revision check".to_owned()),
            cases: vec![
                make_case("ev-2025-historical", "2025-07-01T10:00:00Z", "DE", "ev"),
                make_case("ev-2026-updated", "2026-07-01T10:00:00Z", "DE", "ev"),
                make_case("ice-2026-reason-only", "2026-07-01T10:00:00Z", "DE", "ice"),
                make_case(
                    "fr-2026-same-price-new-winner",
                    "2026-07-01T10:00:00Z",
                    "FR",
                    "ice",
                ),
            ],
        };

        let diff = diff_decision_sets(&base, &candidate, &corpus).unwrap();
        assert!(diff.structural_diff.changed);
        assert_eq!(diff.structural_diff.rules_added, vec!["pricing.fr_parity"]);
        assert_eq!(diff.behavioral_diff.verdict, DiffVerdict::BehaviorChanged);
        assert!(diff.scope_and_limits.tested_corpus_only);
        assert!(!diff.scope_and_limits.universal_equivalence_claimed);

        let by_id: BTreeMap<&str, &CaseDiff> = diff
            .behavioral_diff
            .cases
            .iter()
            .map(|c| (c.case_id.as_str(), c))
            .collect();
        assert_eq!(
            by_id["ev-2025-historical"].classification,
            CaseClassification::Unchanged
        );
        assert_eq!(
            by_id["ev-2026-updated"].classification,
            CaseClassification::OutcomeChanged
        );
        assert_eq!(
            by_id["ice-2026-reason-only"].classification,
            CaseClassification::ReasonChangedSameWinner
        );
        assert_eq!(
            by_id["fr-2026-same-price-new-winner"].classification,
            CaseClassification::WinnerChangedSameOutcome
        );
        // Privacy-safe counterexample MUST omit customer_email
        let cx = by_id["ev-2026-updated"].counterexample.as_ref().unwrap();
        assert!(cx.privacy_safe);
        assert!(!cx.projected_facts.subject.contains_key("customer_email"));
        assert!(cx
            .omitted_fields
            .contains(&"subject.customer_email".to_owned()));

        // Adding a case with an operational fault MUST force verdict = Inconclusive!
        let mut corpus_err = corpus;
        let mut fault_case = make_case("fault-case", "2026-07-01T10:00:00Z", "DE", "ev");
        fault_case
            .operational_faults
            .insert("pricing.ev_2026".to_owned(), "upstream timeout".to_owned());
        corpus_err.cases.push(fault_case);
        let diff_err = diff_decision_sets(&base, &candidate, &corpus_err).unwrap();
        assert_eq!(diff_err.behavioral_diff.verdict, DiffVerdict::Inconclusive);
        assert_eq!(diff_err.behavioral_diff.summary.error_or_unsupported, 1);
    }

    #[test]
    fn static_overlaps_opaque_predicates_and_resolution_transitions() {
        // Definite vs potential equal-priority overlaps + opaque predicate unsupported
        let mut set = vehicle_pricing_set();
        // Add an opaque predicate rule at priority 100 overlapping pricing.ev_2026
        let mut opaque_rule = set.rules[3].clone();
        opaque_rule.id = "pricing.ev_2026_php_custom".to_owned();
        opaque_rule.condition = Expr {
            op: "opaque".to_owned(),
            path: None,
            value: None,
            values: None,
            left: None,
            right: None,
            arg: None,
            args: None,
            r#ref: Some("App\\Pricing\\CustomEvRule::applies".to_owned()),
            description: Some("Opaque foreign PHP predicate".to_owned()),
        };
        set.rules.push(opaque_rule);
        // Add an identical-condition duplicate priority-100 rule -> DefiniteConflict
        let mut definite_rule = set.rules[3].clone();
        definite_rule.id = "pricing.ev_2026_dup_cond".to_owned();
        set.rules.push(definite_rule);

        let val = validate_decision_set(&set).unwrap();
        assert_eq!(val.status, ValidationStatus::Valid);
        assert!(val
            .opaque_predicates
            .contains(&"pricing.ev_2026_php_custom".to_owned()));
        assert!(val
            .overlaps
            .iter()
            .any(|o| o.classification == OverlapClassification::DefiniteConflict));
        assert!(val
            .overlaps
            .iter()
            .any(|o| o.classification == OverlapClassification::PotentialConflict));

        // Evaluating at 2026 hits the opaque rule -> explicit Unsupported (never guesses!)
        let eval_unsup = evaluate_decision_set(&set, &ev_de_input("2026-06-01T00:00:00Z")).unwrap();
        assert_eq!(eval_unsup.resolution.status, ResolutionStatus::Unsupported);
        assert!(eval_unsup
            .unsupported_capabilities
            .iter()
            .any(|c| c.contains("CustomEvRule")));

        // Resolution transition: base has winner, candidate loses rule -> NoMatch
        let mut base_opt = vehicle_pricing_set();
        base_opt.coverage_policy = CoveragePolicy::Optional;
        base_opt.rules.retain(|r| r.id != "pricing.global_default");
        let mut cand_opt = base_opt.clone();
        cand_opt.rules.retain(|r| r.id != "pricing.de_standard");
        let mut subject = BTreeMap::new();
        subject.insert("country".to_owned(), TypedValue::String("DE".to_owned()));
        subject.insert(
            "powertrain".to_owned(),
            TypedValue::String("ice".to_owned()),
        );
        let corpus = ScenarioCorpus {
            id: "transition-check".to_owned(),
            description: None,
            cases: vec![ScenarioCase {
                case_id: "de-ice-lost-match".to_owned(),
                description: None,
                effective_at: "2026-06-01T00:00:00Z".to_owned(),
                executed_at: "2026-06-01T00:00:00Z".to_owned(),
                subject,
                context: BTreeMap::new(),
                operational_faults: BTreeMap::new(),
            }],
        };
        let diff = diff_decision_sets(&base_opt, &cand_opt, &corpus).unwrap();
        assert_eq!(diff.behavioral_diff.summary.resolution_transition, 1);
        assert_eq!(
            diff.behavioral_diff.cases[0].classification,
            CaseClassification::ResolutionTransition
        );
        assert_eq!(
            diff.behavioral_diff.cases[0].base.status,
            ResolutionStatus::Winner
        );
        assert_eq!(
            diff.behavioral_diff.cases[0].candidate.status,
            ResolutionStatus::NoMatch
        );
    }
}
