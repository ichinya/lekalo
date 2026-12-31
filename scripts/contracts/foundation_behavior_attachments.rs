use crate::{canonical, fixtures, read_unique_fixture, schema_names};
use lekalo_contract_gates::{read_json, repository, unique_json, Contracts, Result};
use serde_json::{json, Value};
use std::fs;

enum Refusals {
    ConstantMismatch(&'static str),
    DuplicateKeys,
}

struct Family {
    name: &'static str,
    schema: &'static str,
    allows_final_lf: bool,
    refusals: Refusals,
    semantic_details: &'static [&'static str],
}

fn json_fixtures(folder: &str) -> Result<Vec<String>> {
    let names = fixtures(folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !name.ends_with(".expect.json"))
        .collect::<Vec<_>>();
    assert!(!names.is_empty(), "missing fixtures in {folder}");
    Ok(names)
}

fn check_refusal(
    schemas: &Contracts,
    family: &Family,
    path: &str,
    expectation: &Value,
) -> Result<()> {
    let rule = expectation["rule"]
        .as_str()
        .ok_or_else(|| format!("{path}: missing expectation rule"))?;
    let detail = expectation["detail"]
        .as_str()
        .ok_or_else(|| format!("{path}: missing expectation detail"))?;
    let doc = match family.refusals {
        Refusals::ConstantMismatch(_) => read_json(path)?,
        Refusals::DuplicateKeys if rule == "raw-duplicate-key" => {
            let source = fs::read_to_string(repository().join(path))?;
            let error = unique_json::parse(&source).expect_err("missing duplicate object key");
            assert!(
                error.to_string().contains("duplicate object key"),
                "{path}: {error}"
            );
            serde_json::from_str::<Value>(&source)?;
            return Ok(());
        }
        Refusals::DuplicateKeys => read_unique_fixture(path)?,
    };

    if schemas.validate(family.name, &doc).is_ok() {
        assert!(
            family.semantic_details.contains(&detail),
            "{path}: expected a schema refusal for {detail}"
        );
    } else if let Refusals::ConstantMismatch(input_rule) = family.refusals {
        if rule != input_rule {
            let errors = schemas.rejection_details(family.name, &doc)?;
            let mismatch = errors["errors"].as_array().unwrap().iter().any(|error| {
                error["keywordLocation"]
                    .as_str()
                    .is_some_and(|location| location.ends_with("/const"))
            });
            assert!(!mismatch, "{path}: unexpected constant mismatch: {errors}");
        }
    }
    Ok(())
}

fn verify(family: Family) -> Result<Value> {
    let root = format!("tests/fixtures/{}", family.name);
    let schemas = schema_names(&[(family.name, family.schema)])?;
    let valid = format!("{root}/valid");
    let goldens = json_fixtures(&valid)?;
    for name in &goldens {
        let path = format!("{valid}/{name}");
        let source = fs::read_to_string(repository().join(&path))?;
        let document = unique_json::parse(&source).map_err(|error| format!("{path}: {error}"))?;
        schemas.validate(family.name, &document)?;
        let payload = if family.allows_final_lf {
            source.strip_suffix('\n').unwrap_or(&source)
        } else {
            &source
        };
        assert_eq!(canonical(&document), payload, "noncanonical fixture {path}");
    }

    let diff = format!("{root}/diff");
    let vectors = json_fixtures(&diff)?;
    for name in &vectors {
        // The native normalizers cover how array permutations collapse.
        let document = read_json(&format!("{diff}/{name}"))?;
        schemas.validate(family.name, &document)?;
    }

    let invalid = format!("{root}/invalid");
    let refusals = json_fixtures(&invalid)?;
    for name in &refusals {
        let base = name.strip_suffix(".json").unwrap();
        let expectation = read_json(&format!("{invalid}/{base}.expect.json"))?;
        check_refusal(
            &schemas,
            &family,
            &format!("{invalid}/{name}"),
            &expectation,
        )?;
    }
    let mut report = json!({
        "ok":true,"gate":family.name,"validator":"boon",
        "goldens":goldens.len(),"diffVectors":vectors.len(),"invalidVectors":refusals.len(),
    });
    if matches!(family.refusals, Refusals::DuplicateKeys) {
        report["schema"] = json!(format!("contracts/{}", family.schema));
    }
    Ok(report)
}

pub fn effects() -> Result<Value> {
    verify(Family {
        name: "extended-effects",
        schema: "extended-effects.schema.v0.2.16.json",
        allows_final_lf: true,
        refusals: Refusals::ConstantMismatch("extended.input-invalid"),
        semantic_details: &[
            "duplicate-contract-ref",
            "dedup-key-mismatch",
            "effect-kind-binding",
            "missing-capability",
            "retry-without-idempotency",
            "missing-compensation",
            "approved-without-approver",
            "sensitive-without-gate",
            "operation-kind-mismatch",
            "unresolved-capability-ref",
            "cyclic-schedule",
            "unknown-step",
            "unscheduled-step",
            "missing-outcome",
            "fault-outcome-mismatch",
            "target-profile-missing",
            "no-contracts",
        ],
    })
}

pub fn transition() -> Result<Value> {
    verify(Family {
        name: "invariant-transition",
        schema: "invariant-transition.schema.v0.2.16.json",
        allows_final_lf: false,
        refusals: Refusals::DuplicateKeys,
        semantic_details: &[
            "duplicate-state-space",
            "duplicate-state",
            "missing-initial-state",
            "unknown-state",
            "unknown-state-space",
            "duplicate-invariant",
            "field-value-shape",
            "cross-field-shape",
            "uniqueness-shape",
            "cardinality-shape",
            "temporal-shape",
            "aggregate-shape",
            "conditional-shape",
            "one-active-shape",
            "member-of-set-shape",
            "immutable-after-state-shape",
            "target-capability-shape",
            "cross-entity-field",
            "unknown-from-state",
            "unknown-to-state",
            "duplicate-assignment",
            "missing-error-ref",
            "duplicate-transition",
            "transition-from-terminal",
            "prior-read-after-write",
            "unknown-subject",
            "duplicate-mapping",
            "forbidden-cycle",
            "unreachable-state",
            "dead-nonterminal-state",
            "status-without-evidence",
            "gap-with-evidence",
            "stale-evidence",
            "predicate-depth",
        ],
    })
}

pub fn concurrency() -> Result<Value> {
    verify(Family {
        name: "transaction-concurrency",
        schema: "transaction-concurrency.schema.v0.2.16.json",
        allows_final_lf: true,
        refusals: Refusals::ConstantMismatch("transaction.input-invalid"),
        semantic_details: &[
            "required-without-group",
            "external-effect-in-group",
            "duplicate-effect-ref",
            "foreign-effect-ref",
            "duplicate-group-id",
            "missing-compensation",
            "duplicate-lock-order-key",
            "key-ref-mismatch",
            "safety-condition-mismatch",
            "missing-required-capability",
            "unresolved-requirement-ref",
            "unresolved-invariant-ref",
            "cyclic-schedule",
            "unknown-participant",
            "outcome-mismatch",
            "unscheduled-invocation",
            "effect-kind",
        ],
    })
}
