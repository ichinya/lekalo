use super::*;
use std::collections::BTreeSet;

const CLASSES: &[(&str, &str)] = &[
    ("unsupported", "unsupported"),
    ("partial", "partial"),
    ("unknown", "unknown"),
    ("target-specific", "targetSpecific"),
    ("supported-with-mapping", "supportedWithMapping"),
    ("portable", "portable"),
    ("non-applicable", "nonApplicable"),
];
const VERIFICATION: &[(&str, &str)] = &[
    ("not-applicable", "notApplicable"),
    ("untested", "untested"),
    ("recorded-pass", "recordedPass"),
    ("recorded-fail", "recordedFail"),
];

fn counted(subjects: &[Value], destination: &str, dimension: &str, summary: &Value) {
    let mut classes = [0; 7];
    let mut verification = [0; 4];
    for subject in subjects {
        let eligible = rows(subject, "rows")
            .iter()
            .filter(|row| row["destination"] == destination && row["dimension"] == dimension)
            .collect::<Vec<_>>();
        let mut applicable = eligible
            .iter()
            .copied()
            .filter(|row| row["classification"] != "non-applicable")
            .peekable();
        if applicable.peek().is_none() {
            if !eligible.is_empty() {
                classes[6] += 1;
            }
            continue;
        }
        let (class, verified) = applicable.fold((6, 0), |(class, verified), row| {
            let priority = CLASSES
                .iter()
                .position(|(name, _)| row["classification"] == *name)
                .expect("known admissible class");
            let evidence = VERIFICATION
                .iter()
                .position(|(name, _)| row["verification"] == *name)
                .expect("known verification state");
            (class.min(priority), verified.max(evidence))
        });
        classes[class] += 1;
        verification[verified] += 1;
    }
    for ((_, bucket), value) in CLASSES.iter().zip(classes) {
        assert_eq!(
            summary[bucket], value,
            "{destination}/{dimension} class {bucket}"
        );
    }
    let denominator: i32 = classes[..6].iter().sum();
    assert_eq!(
        summary["eligibleApplicable"], denominator,
        "{destination}/{dimension} denominator"
    );
    if dimension == "structural" {
        let ratio = if denominator == 0 {
            Value::Null
        } else {
            json!({"numerator": classes[5], "denominator": denominator})
        };
        assert_eq!(summary["structuralPortable"], ratio);
    }
    for ((_, bucket), value) in VERIFICATION.iter().zip(verification) {
        assert_eq!(
            summary["verification"][bucket], value,
            "{destination}/{dimension} verification {bucket}"
        );
    }
}

fn totals(report: &Value) {
    let subjects = rows(report, "subjects");
    let all = subjects.iter().flat_map(|subject| rows(subject, "rows"));
    assert_eq!(report["coverage"]["obligationRows"], all.clone().count());
    assert_eq!(
        report["coverage"]["nonApplicableRows"],
        all.clone()
            .filter(|row| row["classification"] == "non-applicable")
            .count()
    );
    for summary in rows(report, "summaries") {
        let destination = summary["destination"].as_str().expect("destination");
        for (dimension, data) in summary["dimensions"].as_object().expect("dimensions") {
            counted(subjects, destination, dimension, data);
        }
        let destination_rows = all.clone().filter(|row| row["destination"] == destination);
        assert_eq!(
            summary["blockers"],
            destination_rows
                .clone()
                .filter(|row| row["blocking"] == true)
                .count()
        );
        assert_eq!(
            summary["unknowns"],
            destination_rows
                .filter(|row| row["classification"] == "unknown")
                .count()
        );
        let hooks = subjects
            .iter()
            .filter(|subject| {
                let id = subject["subject"].as_str().expect("subject identity");
                (id.starts_with("command:") || id.starts_with("query:"))
                    && rows(subject, "rows").iter().any(|row| {
                        row["destination"] == destination
                            && row["classification"] == "supported-with-mapping"
                            && row["binding"] == "custom"
                    })
            })
            .map(|subject| subject["subject"].as_str().expect("subject identity"))
            .collect::<BTreeSet<_>>();
        assert_eq!(summary["customObligations"], hooks.len());
    }
}

fn receipt(gate: &Gate, report: &Value) -> Result<()> {
    let migration = &report["migrationSurface"];
    let subjects = rows(report, "subjects");
    let all_rows = subjects
        .iter()
        .flat_map(|subject| rows(subject, "rows").iter().map(move |row| (subject, row)));
    let blockers = all_rows.filter(|(_, row)| row["blocking"] == true).map(|(subject, row)| {
        json!({"subject": subject["subject"], "destination": row["destination"], "dimension": row["dimension"], "reason": row["reason"]})
    }).collect::<Vec<_>>();
    let planning = rows(migration, "rows");
    let ids = planning
        .iter()
        .map(|row| row["id"].as_str().expect("planning identity"))
        .collect::<BTreeSet<_>>();
    assert_eq!(ids.len(), planning.len());
    let mut implementations = Vec::new();
    let mut storage = Vec::new();
    let mut verification = Vec::new();
    for row in planning {
        let mut member =
            json!({"id": row["id"], "subject": row["subject"], "destination": row["destination"]});
        match row["action"].as_str() {
            Some("implement-hook") => implementations.push(member),
            Some("review-storage-policy") => {
                let subject = row["subject"].as_str().expect("planning subject");
                let destination = row["destination"].as_str().expect("planning destination");
                member["required"] =
                    subject_row(report, subject, destination, "storage")["required"].clone();
                storage.push(member);
            }
            Some("verify-scenario") => verification.push(member),
            _ => {}
        }
    }
    assert!(implementations
        .iter()
        .any(|row| row["subject"] == SCHEDULE && row["destination"] == GO));
    assert!(!storage.is_empty());
    assert_eq!(migration["unresolvedObligations"], blockers.len());
    let schedule = subject_row(report, SCHEDULE, GO, "behavioral");
    assert_eq!(schedule["classification"], "unsupported");
    assert_eq!(schedule["binding"], "missing");
    assert_eq!(schedule["blocking"], true);
    if let Some(effect) = subjects
        .iter()
        .find(|subject| subject["subject"] == "effect:planner.schedule_write")
    {
        let go = rows(effect, "rows")
            .iter()
            .find(|row| row["destination"] == GO && row["dimension"] == "behavioral");
        if go.is_some_and(|row| row["classification"] == "unsupported") {
            assert!(
                implementations
                    .iter()
                    .filter(|row| row["destination"] == GO)
                    .count()
                    >= 2
            );
        }
    }
    assert_eq!(migration["missingImplementations"], 1);
    let structural = find(report, "summaries", "destination", GO);
    assert!(
        structural["dimensions"]["structural"]["portable"]
            .as_u64()
            .unwrap_or_default()
            > 0
    );
    assert!(structural["blockers"].as_u64().unwrap_or_default() > 0);

    let affected_scenarios = rows(report, "affectedScenarios").iter().map(|row| {
        json!({"scenario": row["scenario"], "state": row["state"], "subjects": row["subjects"]})
    }).collect::<Vec<_>>();
    let affected_gates = rows(report, "affectedGates").iter().map(|row| {
        json!({"gate": row["gate"], "state": row["state"], "scenarios": row["scenarios"]})
    }).collect::<Vec<_>>();
    let projection = json!({
        "schemaVersion": "lekalo/portability-report/v0.8.0",
        "consumer": "migration-planning/1",
        "blockers": blockers,
        "requiredImplementations": implementations,
        "storageReviews": storage,
        "verificationTasks": verification,
        "affectedScenarios": affected_scenarios,
        "affectedGates": affected_gates,
        "totals": {
            "blockers": blockers.len(), "requiredImplementations": implementations.len(),
            "storageReviews": storage.len(), "verificationTasks": verification.len(),
            "unresolvedObligations": migration["unresolvedObligations"],
        },
    });
    let pinned = fs::read(gate.fixtures.join("planning/consumer-receipt.json"))?;
    assert_eq!(
        serde_json::from_slice::<Value>(&pinned)?.to_string(),
        projection.to_string()
    );
    Ok(())
}

pub(super) fn verify(gate: &Gate, report: &Value) -> Result<()> {
    totals(report);
    receipt(gate, report)
}
