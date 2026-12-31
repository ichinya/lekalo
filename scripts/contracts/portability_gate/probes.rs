use super::*;

const WEIGHT: &str = "scalar:planner.weight";
pub(super) const FOCUS: &str = "command:planner.focus_task";
pub(super) const GATE: &str = "planner.native-scenario-gate";

pub(super) fn diagnostic_detail(report: &Value, detail: &str) -> bool {
    rows(report, "diagnostics")
        .iter()
        .any(|row| row["detail"] == detail)
}

fn diagnostic(report: &Value, id: &str, detail: &str) -> bool {
    rows(report, "diagnostics")
        .iter()
        .any(|row| row["code"] == id && row["detail"] == detail)
}

fn evidence_gap(report: &Value, detail: &str) -> bool {
    diagnostic(report, "portability.evidence-incomplete", detail)
}

fn fixture_mapping(gate: &Gate) -> Result<()> {
    for (name, subject, destination, class, reason) in [
        ("cross-target-mapping", SCHEDULE, GO, None, None),
        (
            "mapping-unqualified",
            SCHEDULE,
            PHP,
            None,
            Some("hook-foreign-unmapped"),
        ),
        ("mapping-conflict", READING, GO, Some("partial"), None),
    ] {
        let project = gate.control(&format!("invalid/{name}.evidence.json"))?;
        let report = gate.report(&project.root, REPORT_ARGS)?;
        let row = subject_row(&report, subject, destination, "behavioral");
        if let Some(class) = class {
            assert_eq!(row["classification"], class);
        } else {
            assert_ne!(row["classification"], "supported-with-mapping");
        }
        assert_eq!(row["blocking"], true);
        if let Some(reason) = reason {
            assert_eq!(row["reason"], reason);
        }
    }
    Ok(())
}

fn mapping_qualification(gate: &Gate) -> Result<()> {
    let args = scoped(GO, "planner.count_focused");
    for conditions in [
        Some(json!([])),
        Some(json!(["php-84", "laravel-11"])),
        Some(json!(["go-122"])),
        None,
    ] {
        let project = gate.scratch()?;
        project.evidence(|manifest| {
            let mapping = edit(manifest, "mappings", "id", "map.reading-go");
            if let Some(conditions) = conditions {
                mapping["conditions"] = conditions;
            } else {
                edit_rows(mapping, "definitionPins")
                    .push(json!({"id": "storage.returning", "version": "99.0.0"}));
            }
        })?;
        let report = gate.report(&project.root, &args)?;
        let row = subject_row(&report, READING, GO, "behavioral");
        assert_ne!(row["classification"], "supported-with-mapping");
        assert_eq!(row["blocking"], true);
        assert_eq!(row["reason"], "mapping-unqualified");
        gate.run(&project.root, &strict(&args), 3)?;
    }
    let project = gate.scratch()?;
    project.evidence(|manifest| {
        for requirement in ["verify.operations", "storage.transactions"] {
            edit_rows(manifest, "operationalRequirements").push(json!({
                "subject": FOCUS, "requirement": requirement, "conditions": [], "definitionPins": [],
            }));
        }
    })?;
    let report = gate.report(&project.root, &scoped(PHP, "planner.focus_task"))?;
    let focus = find(&report, "subjects", "subject", FOCUS);
    let operational = rows(focus, "rows")
        .iter()
        .filter(|row| row["destination"] == PHP && row["dimension"] == "operational")
        .collect::<Vec<_>>();
    assert!(operational
        .iter()
        .all(|row| row["classification"] != "portable"));
    assert_eq!(
        operational
            .iter()
            .filter(|row| row["reason"] == "requirement-unqualified")
            .count(),
        2
    );
    assert!(operational
        .iter()
        .any(|row| rows(row, "evidenceRefs").contains(&json!("storage.transactions"))));
    Ok(())
}

fn storage_artifact(project: &Project, document: &Value) -> Result<()> {
    let path = "reports/storage.json";
    let bytes = serde_json::to_string_pretty(document)? + "\n";
    project.evidence(|manifest| {
        let family = edit(manifest, "families", "family", "storage");
        family["complete"] = json!(true);
        family["artifactRef"] = json!(path);
        family["digest"] = json!(sha256(&bytes));
    })?;
    project.write(path, bytes)
}

fn storage_custody(gate: &Gate) -> Result<()> {
    let args = scoped(GO, "planner.weight");
    let project = gate.control("invalid/forged-storage.evidence.json")?;
    let report = gate.report(&project.root, &args)?;
    let weight = subject_row(&report, WEIGHT, GO, "storage");
    assert_eq!(weight["classification"], "unknown");
    assert_eq!(weight["blocking"], true);
    gate.run(&project.root, &strict(&args), 3)?;

    let evidence = read_json_at(&gate.project, EVIDENCE)?;
    let ir = &evidence["projectRef"]["irDigest"];
    let artifact = |id: &str, inventory: Value| {
        json!({
            "schemaVersion": "lekalo/portability-family/v0.8.0",
            "identity": "dev.lekalo.portability-family@0.8.0", "family": "storage",
            "projectRef": {"projectId": id, "modelVersion": "0.2.16", "irDigest": ir},
            "storageRequired": inventory,
        })
    };
    let decimal = json!([{"subject": WEIGHT, "policy": {"kind": "decimal", "value": "exact", "precision": 18, "scale": 6}}]);
    for (document, reason) in [
        (json!({}), Some("family-shape")),
        (
            artifact("foreign-project", json!([])),
            Some("family-project-pin"),
        ),
        (artifact("planner", decimal), Some("family-inventory")),
        (artifact("planner", json!([])), None),
    ] {
        let project = gate.scratch()?;
        project.evidence(|manifest| manifest["storageRequired"] = json!([]))?;
        storage_artifact(&project, &document)?;
        if let Some(reason) = reason {
            gate.refuses(&project.root, &args, 1, reason)?;
        } else {
            let report = gate.report(&project.root, &args)?;
            let row = subject_row(&report, WEIGHT, GO, "storage");
            assert_eq!(row["classification"], "portable");
            assert_eq!(row["reason"], "no-restricted-policy");
            gate.schemas.validate("family", &document)?;
        }
    }
    Ok(())
}

pub(super) fn write_receipt(
    project: &Project,
    kind: &str,
    name: &str,
    target: &str,
    result: &str,
    filename: &str,
) -> Result<(Value, String)> {
    let evidence = project.read(EVIDENCE)?;
    let targets = project.read(TARGETS)?;
    let profile = &find(&targets, "targets", "targetId", target)["profileRef"];
    let receipt = json!({
        "schemaVersion": "lekalo/portability-receipt/v0.8.0",
        "identity": "dev.lekalo.portability-receipt@0.8.0",
        "kind": kind, "subject": name, "targetId": target, "result": result,
        "projectRef": evidence["projectRef"],
        "profileRef": {"id": profile["id"], "version": profile["version"], "resolvedDigest": profile["resolvedDigest"]},
    });
    let body = serde_json::to_string_pretty(&receipt)? + "\n";
    let digest = sha256(&body);
    project.write(filename, body)?;
    Ok((receipt, digest))
}

fn receipt_custody(gate: &Gate) -> Result<()> {
    let project = gate.control("invalid/forged-receipt.evidence.json")?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    let joined = find(
        &report,
        "affectedScenarios",
        "scenario",
        "planner.schedule_flow",
    );
    assert!(!matches!(
        joined["state"].as_str(),
        Some("executed" | "failed")
    ));
    assert!(evidence_gap(&report, "receipt-unqualified"));

    let project = gate.scratch()?;
    project.evidence(|manifest| manifest["scenarios"][0]["state"] = json!("recorded-fail"))?;
    gate.refuses(&project.root, REPORT_ARGS, 1, "receipt-result")?;

    let project = gate.scratch()?;
    let filename = "reports/receipts/focus-flow-fail.json";
    let (receipt, digest) = write_receipt(
        &project,
        "scenario",
        "planner.focus_flow",
        PHP,
        "fail",
        filename,
    )?;
    project.evidence(|manifest| {
        manifest["scenarios"][0] = json!({
            "scenario": "planner.focus_flow", "targetId": PHP, "state": "recorded-fail",
            "receiptRef": filename, "receiptDigest": digest,
        })
    })?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    assert_eq!(
        find(
            &report,
            "affectedScenarios",
            "scenario",
            "planner.focus_flow"
        )["state"],
        "failed"
    );
    gate.schemas.validate("receipt", &receipt)?;

    let project = gate.scratch()?;
    project.evidence(|manifest| {
        let reference = manifest["scenarios"][0]["receiptRef"].clone();
        let digest = manifest["scenarios"][0]["receiptDigest"].clone();
        let gate = &mut manifest["gates"][0];
        gate["state"] = json!("executed");
        gate["targetId"] = json!(PHP);
        gate["receiptRef"] = reference;
        gate["receiptDigest"] = digest;
    })?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    let native_gate = find(&report, "affectedGates", "gate", GATE);
    assert!(!matches!(
        native_gate["state"].as_str(),
        Some("executed" | "failed")
    ));
    assert!(evidence_gap(&report, "gate-unqualified"));

    let project = gate.scratch()?;
    project.evidence(|manifest| manifest["gates"] = json!([]))?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    assert!(!rows(&report, "affectedScenarios").is_empty());
    assert!(rows(&report, "affectedGates").is_empty());
    assert!(evidence_gap(&report, "gate-coverage-unknown"));

    let project = gate.scratch()?;
    let filename = "reports/receipts/gate-fail.json";
    let (_, digest) = write_receipt(&project, "gate", GATE, PHP, "fail", filename)?;
    project.evidence(|manifest| {
        let gate = &mut manifest["gates"][0];
        gate["state"] = json!("executed");
        gate["targetId"] = json!(PHP);
        gate["receiptRef"] = json!(filename);
        gate["receiptDigest"] = json!(digest);
    })?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    assert_eq!(
        find(&report, "affectedGates", "gate", GATE)["state"],
        "failed"
    );
    assert!(!rows(&report, "diagnostics")
        .iter()
        .any(|d| d["detail"] == "gate-unqualified"));
    Ok(())
}

fn project_obligations(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    project.evidence(|manifest| {
        let policy = json!({"kind": "isolation", "value": "repeatable-read"});
        edit_rows(manifest, "storageRequired").push(json!({"subject": WEIGHT, "policy": policy}));
        edit_rows(manifest, "storageOffered").push(json!({"targetId": GO, "policy": policy}));
    })?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    let weight = find(&report, "subjects", "subject", WEIGHT);
    let policies = rows(weight, "rows")
        .iter()
        .filter(|row| row["destination"] == PHP && row["dimension"] == "storage")
        .collect::<Vec<_>>();
    assert_eq!(policies.len(), 2);
    let decimal = policies
        .iter()
        .find(|row| row["required"]["kind"] == "decimal")
        .expect("decimal row");
    assert_eq!(decimal["classification"], "partial");
    assert_eq!(decimal["reason"], "storage-policy-loss");
    assert_eq!(decimal["offered"]["precision"], 10);
    assert_eq!(decimal["offered"]["scale"], 2);
    let isolation = policies
        .iter()
        .find(|row| row["required"]["kind"] == "isolation")
        .expect("isolation row");
    assert_eq!(isolation["classification"], "unknown");

    let report = gate.report(&gate.project, &scoped(GO, "planner.task"))?;
    find(
        &report,
        "affectedScenarios",
        "scenario",
        "planner.schedule_flow",
    );
    assert!(!rows(&report, "affectedGates").is_empty());
    let report = gate.report(&gate.project, REPORT_ARGS)?;
    let plan = rows(&report["migrationSurface"], "rows")
        .iter()
        .find(|row| {
            row["subject"] == SCHEDULE
                && row["destination"] == GO
                && row["action"] == "implement-hook"
        })
        .expect("missing implementation plan");
    assert!(!rows(plan, "gates").is_empty());
    assert!(rows(plan, "scenarios").contains(&json!("planner.schedule_flow")));

    let project = gate.scratch()?;
    let mut config = project.read(TARGETS)?;
    let mut alias = find(&config, "targets", "targetId", GO).clone();
    alias["targetId"] = json!("goservice");
    edit_rows(&mut config, "targets").push(alias);
    config["defaultDestinations"] = json!([GO, "goservice", PHP]);
    project.json(TARGETS, &config)?;
    project.evidence(|manifest| manifest["storageOffered"] = json!([]))?;
    let report = gate.report(
        &project.root,
        &[
            "--json",
            "portability",
            "--symbol",
            "planner.weight",
            "--evidence",
            EVIDENCE,
        ],
    )?;
    let plan = rows(&report["migrationSurface"], "rows");
    let storage_for = |destination| {
        plan.iter()
            .find(|row| {
                row["destination"] == destination
                    && row["subject"] == WEIGHT
                    && row["dimension"] == "storage"
            })
            .expect("storage plan")
    };
    assert_ne!(storage_for(GO)["id"], storage_for("goservice")["id"]);
    let ids = plan
        .iter()
        .map(|row| row["id"].as_str().expect("planning identity"))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), plan.len());

    let project = gate.scratch()?;
    project.evidence(|manifest| {
        edit_rows(manifest, "operationalRequirements").extend([
            json!({"subject": FOCUS, "requirement": "verify.operations", "conditions": ["recorded-scenario-receipt"],
                "definitionPins": [{"id": "testing.native-scenario", "version": "0.4.0"}]}),
            json!({"subject": FOCUS, "requirement": "unmapped.requirement", "conditions": [], "definitionPins": []}),
        ]);
    })?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    let focus = find(&report, "subjects", "subject", FOCUS);
    let operational = rows(focus, "rows")
        .iter()
        .filter(|row| row["destination"] == GO && row["dimension"] == "operational")
        .collect::<Vec<_>>();
    assert!(operational.len() >= 3);
    assert!(operational
        .iter()
        .any(|row| row["reason"] == "implicit-hook-unsupported"));
    let unmapped = operational
        .iter()
        .filter(|row| rows(row, "evidenceRefs").contains(&json!("unmapped.requirement")))
        .collect::<Vec<_>>();
    assert_eq!(unmapped.len(), 1);
    assert_eq!(unmapped[0]["blocking"], true);

    let project = gate.scratch()?;
    let mut config = project.read(TARGETS)?;
    config
        .as_object_mut()
        .unwrap()
        .shift_remove("defaultDestinations");
    edit_rows(&mut config, "targets").retain(|row| row["targetId"] == "node-typescript");
    project.json(TARGETS, &config)?;
    let bare = ["--json", "portability"];
    let report = gate.report(&project.root, &bare)?;
    assert!(rows(&report, "destinations").is_empty());
    assert!(!rows(&report, "subjects").is_empty());
    assert!(evidence_gap(&report, "destination-evidence-gap"));
    gate.run(&project.root, &strict(&bare), 3)?;
    Ok(())
}

fn planning(gate: &Gate) -> Result<()> {
    let args = scoped(PHP, "planner.weight");
    let project = gate.scratch()?;
    project.evidence(|manifest| {
        let offered = edit_rows(manifest, "storageOffered")
            .iter_mut()
            .find(|row| row["targetId"] == PHP && row["policy"]["kind"] == "decimal")
            .expect("decimal offer");
        offered["policy"] = json!({"kind": "decimal", "value": "unsupported"});
    })?;
    let report = gate.report(&project.root, &args)?;
    let row = subject_row(&report, WEIGHT, PHP, "storage");
    assert_eq!(row["classification"], "unsupported");
    assert_eq!(row["blocking"], true);
    let migration = &report["migrationSurface"];
    let row = rows(migration, "rows")
        .iter()
        .find(|row| {
            row["destination"] == PHP && row["subject"] == WEIGHT && row["dimension"] == "storage"
        })
        .expect("storage plan");
    assert_eq!(row["action"], "review-storage-policy");
    assert_eq!(row["required"]["kind"], "decimal");
    assert_eq!(row["required"]["precision"], 18);
    assert_ne!(migration["unresolvedObligations"], 0);

    let project = gate.scratch()?;
    project.evidence(|manifest| edit_rows(manifest, "storageRequired").push(json!({
        "subject": WEIGHT, "policy": {"kind": "decimal", "value": "exact", "precision": 16, "scale": 4},
    })))?;
    let report = gate.report(&project.root, &args)?;
    let plan = rows(&report["migrationSurface"], "rows")
        .iter()
        .filter(|row| {
            row["destination"] == PHP
                && row["subject"] == WEIGHT
                && row["action"] == "review-storage-policy"
        })
        .collect::<Vec<_>>();
    assert_eq!(plan.len(), 2);
    assert_ne!(plan[0]["id"], plan[1]["id"]);
    let mut precisions = plan
        .iter()
        .map(|row| row["required"]["precision"].as_u64().unwrap_or_default())
        .collect::<Vec<_>>();
    precisions.sort_unstable();
    assert_eq!(precisions, [16, 18]);
    assert!(plan.iter().all(|row| row["offered"]["precision"] == 10));

    let project = gate.scratch()?;
    let entities = "lekalo/modules/planner/entities.yaml";
    let content = fs::read_to_string(project.root.join(entities))?;
    project.write(
        entities,
        content.replacen("portability: portable", "portability: target-specific", 1),
    )?;
    let args = [
        "--json",
        "portability",
        "--to",
        GO,
        "--symbol",
        "planner.weight",
    ];
    let report = gate.report(&project.root, &args)?;
    let row = subject_row(&report, WEIGHT, GO, "structural");
    assert_eq!(row["classification"], "target-specific");
    assert_eq!(row["blocking"], true);
    assert!(rows(&report["migrationSurface"], "rows").iter().any(|row| {
        row["destination"] == GO && row["subject"] == WEIGHT && row["action"] == "bind-target"
    }));
    gate.run(&project.root, &strict(&args), 3)?;
    Ok(())
}

fn configuration(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    project.write("lekalo.lock", "this is not a lock\n")?;
    gate.refuses(&project.root, REPORT_ARGS, 1, "lock-shape")?;

    for case in 0..4 {
        let project = gate.scratch()?;
        let mut config = project.read(TARGETS)?;
        let capability_digest = format!("sha256:{}", "7".repeat(64));
        let adapter_path = "reports/adapter.json";
        if case > 0 {
            edit(&mut config, "targets", "targetId", PHP)["adapterEvidenceRef"] =
                json!(adapter_path);
        }
        project.json(TARGETS, &config)?;
        project.evidence(|manifest| manifest["adapters"][1] = json!({
            "targetId": PHP, "state": "recorded", "identity": "composer/lekalo-planner-adapter",
            "version": "1.4.2", "protocol": "http.json/1", "capabilityDigest": capability_digest,
        }))?;
        let adapter = if case == 2 {
            json!({"identity": "go-modules/other-adapter", "version": "9.9.9", "protocol": "grpc.proto/1", "capabilityDigest": capability_digest})
        } else {
            json!({"identity": "composer/lekalo-planner-adapter", "version": "1.4.2", "protocol": "http.json/1", "capabilityDigest": capability_digest})
        };
        let profile = &find(
            &config,
            "targets",
            "targetId",
            if case == 2 { GO } else { PHP },
        )["profileRef"];
        let snapshot = json!({
            "schemaVersion": "lekalo/portability-adapter-snapshot/v0.8.0",
            "identity": "dev.lekalo.portability-adapter-snapshot@0.8.0", "targetId": PHP, "adapter": adapter,
            "profileRef": {"id": profile["id"], "version": profile["version"], "resolvedDigest": profile["resolvedDigest"]},
        });
        match case {
            0 => {
                gate.refuses(&project.root, REPORT_ARGS, 1, "adapter-provenance")?;
            }
            1 => {
                project.json(adapter_path, &json!({}))?;
                gate.refuses(&project.root, REPORT_ARGS, 1, "adapter-shape")?;
            }
            2 => {
                project.json(adapter_path, &snapshot)?;
                gate.refuses(&project.root, REPORT_ARGS, 1, "adapter-provenance")?;
            }
            _ => {
                project.json(adapter_path, &snapshot)?;
                let report = gate.report(&project.root, REPORT_ARGS)?;
                let adapter = &find(&report, "destinations", "targetId", PHP)["adapter"];
                assert_eq!(adapter["state"], "recorded");
                assert_eq!(adapter["identity"], "composer/lekalo-planner-adapter");
                assert_eq!(adapter["version"], "1.4.2");
                assert!(adapter["evidenceDigest"]
                    .as_str()
                    .is_some_and(|pin| !pin.is_empty()));
                gate.schemas.validate("adapter-snapshot", &snapshot)?;
            }
        }
    }

    let project = gate.scratch()?;
    gate.run(&project.root, &["lock"], 0)?;
    let report = gate.report(&project.root, REPORT_ARGS)?;
    let lock = &report["inputs"]["lockDigest"];
    assert_eq!(lock["state"], "unreconciled");
    assert!(lock["value"].as_str().is_some_and(|pin| !pin.is_empty()));

    let project = gate.scratch()?;
    let bindings = "lekalo/modules/planner/bindings.yaml";
    let text = fs::read_to_string(project.root.join(bindings))?;
    let re = regex::Regex::new(r"target: (node-typescript|php-laravel|go-service)")?;
    project.write(
        bindings,
        re.replace_all(&text, "target: orphan-tgt").as_bytes(),
    )?;
    let mut config = project.read(TARGETS)?;
    config
        .as_object_mut()
        .unwrap()
        .shift_remove("defaultSource");
    project.json(TARGETS, &config)?;
    gate.refuses(
        &project.root,
        &["--json", "portability"],
        1,
        "target-unknown",
    )?;
    gate.refuses(
        &gate.project,
        &[
            "--json",
            "portability",
            "--to",
            "node-typescript",
            "--evidence",
            EVIDENCE,
        ],
        1,
        "destination-source",
    )?;
    Ok(())
}

pub(super) fn verify(gate: &Gate) -> Result<()> {
    fixture_mapping(gate)?;
    mapping_qualification(gate)?;
    storage_custody(gate)?;
    receipt_custody(gate)?;
    project_obligations(gate)?;
    planning(gate)?;
    configuration(gate)
}
