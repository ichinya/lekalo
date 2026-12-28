//! Independent assertions on the committed issue #52 documents and the engine's test selection.
use super::{capture_for, Command, Duration, Path, Result, Value};
use std::collections::{BTreeMap, BTreeSet};

type Documents = BTreeMap<String, Value>;

fn expectation<'a>(doc: &'a Value, kind: &str) -> &'a Value {
    let mut matching = doc["expects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == kind);
    let first = matching
        .next()
        .unwrap_or_else(|| panic!("{}: missing {kind}", doc["scenarioId"]));
    assert!(matching.next().is_none(), "duplicate {kind}");
    first
}

pub(super) fn check(documents: &Documents) -> Result<()> {
    for slug in [
        "two_providers",
        "duplicate_import",
        "identity_collision",
        "attributed_inbound",
        "decision_matrix",
        "partial_delivery",
        "stale_conflict",
        "detach_history",
        "retry_echo_crash",
        "secret_canary",
    ] {
        let path = format!("scenarios/{slug}.json");
        let scenario = documents
            .get(&path)
            .ok_or_else(|| format!("Missing {path}"))?;
        assert_eq!(scenario["scenarioId"], format!("tasklinks.scenario.{slug}"));
        assert_eq!(scenario["origin"], "mock", "{slug}");
        assert!(
            scenario["issueVerbatim"]
                .as_str()
                .is_some_and(|s| s.chars().count() >= 5),
            "{slug}: issue fragment"
        );
        assert!(
            scenario["expects"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "{slug}: scenario expects are empty"
        );
    }
    let scenario = |slug| &documents[&format!("scenarios/{slug}.json")];
    let matrix = scenario("decision_matrix")["matrix"]
        .as_array()
        .ok_or("missing decision matrix")?;
    assert!(!matrix.is_empty(), "empty decision matrix");
    for row in matrix {
        let admitted = row["outcome"] == "allowed";
        assert_eq!(row["intent"], admitted, "matrix-intent: {row}");
        if admitted {
            assert_eq!(row["authorization"], "allowed");
            assert!(
                matches!(row["capability"].as_str(), Some("supported" | "partial")),
                "{row}"
            );
        }
    }
    let collision = scenario("identity_collision")["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|s| s.get("expectError"));
    assert_eq!(
        collision.and_then(Value::as_str),
        Some("tasklinks.error.identity_already_bound")
    );
    assert_eq!(
        expectation(scenario("duplicate_import"), "link-count")["value"],
        1
    );
    let partial = scenario("partial_delivery");
    assert_eq!(expectation(partial, "delivery-status")["value"], "partial");
    assert_eq!(expectation(partial, "retry-eligible")["only"], true);
    for kind in [
        "history-retained",
        "external-object-retained",
        "no-external-delete",
        "pending-cancelled",
    ] {
        assert_eq!(
            expectation(scenario("detach_history"), kind)["value"],
            true,
            "{kind}"
        );
    }
    for kind in [
        "retry-keeps-key",
        "no-new-intent-on-echo",
        "unknown-delivery-or-reconcile",
    ] {
        assert_eq!(
            expectation(scenario("retry_echo_crash"), kind)["value"],
            true,
            "{kind}"
        );
    }
    let surfaces = expectation(scenario("secret_canary"), "canary-absent")["surfaces"]
        .as_array()
        .unwrap();
    for surface in [
        "payload", "evidence", "error", "stdout", "stderr", "logs", "exports",
    ] {
        assert!(
            surfaces.iter().any(|v| v == surface),
            "missing canary surface: {surface}"
        );
    }
    let keys = expectation(scenario("attributed_inbound"), "attribution-keys")["value"]
        .as_array()
        .unwrap();
    for key in ["provider", "installation", "event-identity", "revision"] {
        assert!(
            keys.iter().any(|v| v == key),
            "missing attribution key: {key}"
        );
    }
    let evidence = &documents["evidence/mock-run.json"];
    assert_eq!(evidence["origin"], "mock");
    assert_eq!(evidence["clock"]["policy"], "injected");
    assert_ne!(
        documents["invalid/evidence-stale.json"]["attachmentRevision"],
        evidence["attachmentRevision"]
    );

    let contract = &documents["contracts/integration.json"];
    let rules = &contract["deliveryRules"];
    assert_eq!(
        rules["outboxStates"],
        serde_json::json!([
            "pending",
            "leased",
            "accepted_pending_ack",
            "delivered",
            "retry_wait",
            "conflicted",
            "cancelled",
            "dead_letter",
            "unknown_delivery"
        ])
    );
    assert_eq!(rules["networkInsideTransaction"], false);
    assert_eq!(rules["externalDeleteImplicit"], false);
    for key in ["maxAttempts", "leaseMs"] {
        assert!(rules[key].as_u64().is_some_and(|n| n > 0), "{key}");
    }
    assert!(matches!(
        rules["uncertaintyPolicy"].as_str(),
        Some("report-unknown-reconcile" | "receipt-reconciliation")
    ));
    for binding in contract["operationBindings"].as_array().unwrap() {
        assert_ne!(binding["retryGuarantee"], "none-declared");
        assert!(matches!(binding["timeoutMs"].as_u64(), Some(1..=600_000)));
    }
    Ok(())
}

// The registered suite owns CWD locking. Running its modules together also
// prevents a filtered Cargo invocation that runs zero tests from passing.
pub(super) fn engine(root: &Path) -> Result<usize> {
    let output = capture_for(
        Command::new("cargo").current_dir(root).args([
            "test",
            "--locked",
            "-p",
            "lekalo-core",
            "--test",
            "core_cwd_suite",
            "--",
            "--color",
            "never",
            "--format",
            "pretty",
            "task_links::scenario_",
            "task_links::bounded_retries_",
            "task_links::extended_effects_declare",
            "task_links_execution::",
        ]),
        4 * 1024 * 1024,
        Duration::from_secs(600),
    )?;
    if !output.status.success() {
        return Err(format!(
            "Task Links engine failed\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let stdout = std::str::from_utf8(&output.stdout)?;
    let passed: BTreeSet<_> = stdout
        .lines()
        .filter_map(|s| s.strip_prefix("test ")?.strip_suffix(" ... ok"))
        .collect();
    for name in [
        "task_links::scenario_partial_delivery_keeps_receipts_and_partial_status",
        "task_links::scenario_stale_conflict_and_bounded_retry_dead_letter",
        "task_links::bounded_retries_exhaust_into_dead_letter_keeping_the_key",
        "task_links::scenario_detach_history_cancels_pending_and_never_deletes",
        "task_links::scenario_retry_echo_crash_preserves_key_and_uncertainty",
        "task_links::extended_effects_declare_the_external_write_and_partial_failure",
        "task_links_execution::sealed_execution_checks_all_ten_scenarios_and_binds_input_build_result",
    ] {
        if !passed.contains(name) {
            return Err(format!("missing engine test: {name}").into());
        }
    }
    for (prefix, minimum) in [("task_links::scenario_", 10), ("task_links_execution::", 5)] {
        if passed
            .iter()
            .filter(|name| name.starts_with(prefix))
            .count()
            < minimum
        {
            return Err(format!("incomplete engine tests: {prefix}").into());
        }
    }
    Ok(passed.len())
}
