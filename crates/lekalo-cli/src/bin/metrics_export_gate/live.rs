use super::*;
use lekalo_core::privacy::evaluate::{authorization_subject_digest, validate_decision_input};
use lekalo_core::privacy::{FrozenRefs, TrustedContext};

fn evidence(kind: &str, purpose: &str, outcome: &str, marker: char) -> Value {
    let mut value =
        serde_json::to_value(FrozenRefs::frozen().authorizing_evidence_contract).unwrap();
    value["evidenceKind"] = json!(kind);
    value["purpose"] = json!(purpose);
    value["outcome"] = json!(outcome);
    value["evidenceId"] = json!(format!("evidence-sha256:{}", marker.to_string().repeat(64)));
    value["verificationState"] = json!("verified");
    value["freshnessState"] = json!("current");
    value["binding"] = json!({});
    value
}

fn approvals(preview: &Value, transfer: bool) -> Value {
    let mut input = preview["decisionTemplate"].clone();
    input["derivedArtifact"]["aggregationDecision"]["decisionRef"] = evidence(
        "aggregation-decision",
        "authorize-public-aggregation",
        "approved",
        'a',
    );
    if transfer {
        input["provenance"]["exportTransferConsentRef"] = evidence(
            "export-transfer-consent",
            "authorize-export-transfer-or-storage",
            "granted",
            'b',
        );
    }
    input
}

fn request_declassification(input: &mut Value) {
    input["dataSensitivity"] = json!(["public"]);
    input["derivedArtifact"]["declassificationDecision"] = json!({
        "policyRef": input["policyRef"], "version": "0.2.16", "outcome": "approved",
        "removedSensitivities": ["internal"],
        "decisionRef": evidence("declassification-decision", "authorize-declassification", "approved", 'c'),
    });
}

fn bind(input: &mut Value, context: &TrustedContext) -> String {
    let digest = authorization_subject_digest(input, context.authorization_subject_profile());
    let binding = json!({
        "subjectProfileRef": FrozenRefs::frozen().authorization_subject_profile,
        "subjectDigest": digest,
    });
    for pointer in [
        "/provenance/publicFixturePermissionRef",
        "/provenance/publicFixtureLicenseRef",
        "/provenance/publicFixtureConsentRef",
        "/provenance/consumerAclPermissionRef",
        "/provenance/consumerRepositoryConsentRef",
        "/provenance/exportTransferConsentRef",
        "/conflictResolution/decisionRef",
        "/derivedArtifact/declassificationDecision/decisionRef",
        "/derivedArtifact/aggregationDecision/decisionRef",
    ] {
        if let Some(record) = input
            .pointer_mut(pointer)
            .filter(|record| record.is_object())
        {
            record["binding"] = binding.clone();
        }
    }
    digest
}

pub(super) fn authorize(preview: &Value, context: &TrustedContext, transfer: bool) -> Value {
    let mut authorization = approvals(preview, transfer);
    request_declassification(&mut authorization);
    bind(&mut authorization, context);
    authorization
}

pub(super) fn trial(unit: usize, arm: &str, run_id: &str) -> Value {
    json!({"unit":format!("trial-{unit}"),"arm":arm,"runId":run_id,"requiredAssertions":["acceptance"]})
}

pub(super) fn observation(suite: &Suite, id: usize, outcome: &str) -> Value {
    let mut row = suite.observation.clone();
    row["runId"] = json!(format!("{id:032x}"));
    row["status"] = json!({"outcome":outcome,"coverageState":"complete"});
    row["assertions"] = json!({"rows":[{"assertionId":"acceptance","subjectSemanticId":null,
        "kind":"gate","outcome":outcome,"evidenceRef":null}]});
    row
}

fn known(value: impl serde::Serialize) -> Value {
    json!({"state":"known","value":value})
}

fn paired_runs(suite: &Suite, scope: &str) -> Result<Vec<Value>> {
    let mut trials = Vec::new();
    for i in 0..10 {
        let early = i < 5;
        let arm = if early { "baseline" } else { "lekalo-assisted" };
        let outcome = if early { "pass" } else { "fail" };
        let mut row = observation(suite, i + 1, outcome);
        row["metrics"] = json!({
            "durationMs":known(if early {10} else {20}), "filesRead":known(0), "filesChanged":known(0),
            "toolCalls":known(2), "retryCount":known(0), "replanCount":known(0),
            "tokens":{"input":known(100),"output":known(20),"total":known(120)},
            "cost":{"amount":known("1.25"),"currency":known("USD"),"basis":known("reported")},
        });
        suite.record(scope, &row)?;
        trials.push(trial(i % 5 + 1, arm, row["runId"].as_str().unwrap()));
    }
    Ok(trials)
}

fn preview_checks(suite: &Suite, pending: &Value, payload: &Value) -> Result<()> {
    suite.valid(PENDING, pending)?;
    suite.valid(PAYLOAD, payload)?;
    suite.valid(MANIFEST, &pending["manifest"])?;
    assert_eq!(pending["status"], "blocked");
    assert_eq!(pending["written"], false);
    let recipe = fs::read(
        suite
            .root
            .join("contracts/metrics-aggregation-definition.v0.6.4.json"),
    )?;
    assert_eq!(payload["definitionRef"]["digest"], sha(recipe));
    let cohorts = payload["cohorts"].as_array().unwrap();
    assert_eq!(cohorts.len(), 2);
    assert_eq!(cohorts[0]["metrics"]["durationMs"]["sum"], known("50"));
    assert_eq!(cohorts[1]["metrics"]["durationMs"]["sum"], known("100"));
    assert_eq!(cohorts[0]["metrics"]["filesRead"]["sum"]["value"], "0");
    assert_eq!(
        cohorts[0]["metrics"]["cachedTokens"]["sum"]["state"],
        "unknown"
    );
    assert_eq!(cohorts[0]["verifiedSuccess"]["value"], 5);
    assert_eq!(cohorts[1]["verifiedSuccess"]["value"], 0);
    let lift = &payload["comparisons"][0]["successLift"]["value"];
    assert_eq!(
        lift["numerator"].as_str().unwrap().parse::<i64>()?,
        -lift["denominator"].as_str().unwrap().parse::<i64>()?
    );
    assert_eq!(cohorts[0]["cost"]["value"]["amount"], "6.250000");
    assert_eq!(
        cohorts[1]["cost"]["value"]["perSuccess"]["state"],
        "unknown"
    );
    assert_eq!(*payload, suite.golden(PAYLOAD, "", payload)?);
    assert_eq!(
        pending["manifest"],
        suite.golden(MANIFEST, "", &pending["manifest"])?
    );
    suite.golden(PENDING, "", pending)?;
    let payload_bytes = pending["payload"].as_str().unwrap();
    let manifest = canonical_line(&pending["manifest"]);
    assert_eq!(pending["payloadDigest"], sha(payload_bytes));
    assert_eq!(pending["manifestDigest"], sha(&manifest));
    for word in [
        "runId",
        "tenantScopeId",
        "subjectSemanticId",
        "sourceRef",
        "provenance",
        "planner.focus_task",
        "sourceMap",
        "prompt",
        "repositoryUrl",
    ] {
        assert!(
            !payload_bytes.contains(word) && !manifest.contains(word),
            "public bytes contain {word}"
        );
    }
    Ok(())
}

fn authorization_checks(
    suite: &Suite,
    scope: &str,
    pending: &Value,
    context: &TrustedContext,
) -> Result<(Value, Value)> {
    let mut aggregation_only = approvals(pending, true);
    bind(&mut aggregation_only, context);
    suite.write("aggregation-only.json", &aggregation_only)?;
    let blocked = suite.export(
        "evaluation.json",
        scope,
        &["--dry-run", "--authorization", "aggregation-only.json"],
    )?;
    assert_eq!(blocked["status"], "blocked");
    let auth = authorize(pending, context, true);
    suite.write("authorization.json", &auth)?;
    assert_eq!(validate_decision_input(&auth, context), None);
    suite.execute(
        &["privacy", "evaluate", "--decision", "authorization.json"],
        None,
        0,
    )?;

    let mut malformed = auth.clone();
    malformed["derivedArtifact"]["declassificationDecision"]["removedSensitivities"] = json!([]);
    bind(&mut malformed, context);
    suite.write("declassification.json", &malformed)?;
    assert_eq!(
        validate_decision_input(&malformed, context).as_deref(),
        Some("input.derived-artifact")
    );
    suite.execute(
        &["privacy", "evaluate", "--decision", "declassification.json"],
        None,
        1,
    )?;

    let ready = suite.export(
        "evaluation.json",
        scope,
        &["--dry-run", "--authorization", "authorization.json"],
    )?;
    assert_eq!(
        ready["authorizationSubject"],
        authorization_subject_digest(&auth, context.authorization_subject_profile())
    );
    assert_eq!(ready["status"], "ready", "{}", ready["decision"]);

    for (destination, operation, boundary, audience) in [
        (
            "workspace",
            "local-use",
            "same-local-workspace",
            "operator-only",
        ),
        (
            "repository-store",
            "repository-store",
            "same-repository",
            "repository-collaborators",
        ),
        (
            "transfer-tenant",
            "transfer",
            "same-tenant",
            "tenant-members",
        ),
        (
            "transfer-external",
            "transfer",
            "cross-repository",
            "named-external",
        ),
        (
            "transfer-cross-tenant",
            "transfer",
            "cross-tenant",
            "named-external",
        ),
        ("publish", "publish", "public", "public"),
    ] {
        let candidate = suite.export(
            "evaluation.json",
            scope,
            &["--dry-run", "--destination", destination],
        )?;
        let authorization = authorize(&candidate, context, destination != "workspace");
        suite.write("destination-auth.json", &authorization)?;
        assert_eq!(
            validate_decision_input(&authorization, context),
            None,
            "{destination}"
        );
        let allowed = suite.export(
            "evaluation.json",
            scope,
            &[
                "--dry-run",
                "--destination",
                destination,
                "--authorization",
                "destination-auth.json",
            ],
        )?;
        suite.valid(PENDING, &allowed)?;
        assert_eq!(
            allowed["status"], "ready",
            "{destination}: {}",
            allowed["decision"]
        );
        assert_eq!(allowed["decisionTemplate"]["operation"]["id"], operation);
        assert_eq!(
            allowed["decisionTemplate"]["destination"]["trustBoundary"],
            boundary
        );
        assert_eq!(allowed["decisionTemplate"]["audience"], audience);
        if destination == "repository-store" {
            assert_eq!(
                authorization["source"]["repositoryRef"],
                authorization["destination"]["repositoryRef"]
            );
            let mut contradiction = authorization;
            contradiction["destination"]["repositoryRef"] =
                json!(format!("repo-sha256:{}", "0".repeat(64)));
            bind(&mut contradiction, context);
            suite.write("destination-contradiction.json", &contradiction)?;
            let refused = suite.execute(
                &[
                    "privacy",
                    "evaluate",
                    "--decision",
                    "destination-contradiction.json",
                ],
                None,
                3,
            )?;
            assert!(
                String::from_utf8_lossy(&refused.stdout)
                    .contains("repository.same-origin-contradiction")
            );
        } else if operation == "transfer" {
            assert_ne!(
                authorization["source"]["repositoryRef"],
                authorization["destination"]["repositoryRef"]
            );
        }
    }
    Ok((auth, ready))
}

fn blocked_inputs(
    suite: &Suite,
    scope: &str,
    auth: &Value,
    evaluation: &Value,
    trials: &[Value],
) -> Result<()> {
    suite.metrics(
        "evaluation.json",
        scope,
        &["--dry-run", "--destination", "not-approved"],
        1,
    )?;
    suite.metrics(
        "evaluation.json",
        scope,
        &[
            "--dry-run",
            "--destination",
            "transfer-external",
            "--authorization",
            "authorization.json",
        ],
        3,
    )?;
    for (name, pointer, replacement) in [
        (
            "expired.json",
            "/provenance/exportTransferConsentRef/freshnessState",
            json!("expired"),
        ),
        (
            "expired-lowering.json",
            "/derivedArtifact/declassificationDecision/decisionRef/freshnessState",
            json!("expired"),
        ),
        (
            "binding.json",
            "/derivedArtifact/aggregationDecision/decisionRef/binding/subjectDigest",
            json!(format!("subject-sha256:{}", "0".repeat(64))),
        ),
    ] {
        let mut mutated = auth.clone();
        *mutated.pointer_mut(pointer).unwrap() = replacement;
        suite.write(name, &mutated)?;
        let refusal = suite.export(
            "evaluation.json",
            scope,
            &["--dry-run", "--authorization", name],
        )?;
        assert_eq!(refusal["status"], "blocked", "{name}");
    }
    for (file, field, value, exit) in [
        ("unsafe.json", "prompt", json!(UNSAFE_INPUT), 1),
        (
            "wrong.json",
            "schema_version",
            json!("lekalo/evaluation-export-input/v9.9.9"),
            3,
        ),
        ("unapproved.json", "approved", json!(false), 3),
    ] {
        let mut mutated = evaluation.clone();
        mutated[field] = value;
        suite.write(file, &mutated)?;
        suite.metrics(file, scope, &["--dry-run"], exit)?;
    }
    fs::write(
        suite.project.join("duplicate.json"),
        br#"{"approved":true,"approved":false}"#,
    )?;
    suite.metrics("duplicate.json", scope, &["--dry-run"], 1)?;
    let invalid = format!("sha256:{}", "0".repeat(64));
    suite.metrics(
        "evaluation.json",
        scope,
        &[
            "--confirm",
            &invalid,
            "--authorization",
            "authorization.json",
        ],
        3,
    )?;
    let small: Vec<_> = trials
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 5 < 4)
        .map(|(_, row)| row.clone())
        .collect();
    suite.write("small.json", &suite.evaluates(&small))?;
    let withheld = suite.export("small.json", scope, &["--dry-run"])?;
    let payload: Value = serde_json::from_str(withheld["payload"].as_str().unwrap())?;
    assert!(
        payload["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|cohort| cohort["sample"]["state"] == "withheld"
                && cohort["metrics"]["durationMs"]["sum"]["state"] == "withheld")
    );
    Ok(())
}

fn publish_and_delete(
    suite: &Suite,
    scope: &str,
    ready: &Value,
    trials: &[Value],
) -> Result<Value> {
    let digest = ready["previewDigest"].as_str().unwrap();
    let confirm = &["--confirm", digest, "--authorization", "authorization.json"];
    let published = suite.export("evaluation.json", scope, confirm)?;
    suite.valid(PENDING, &published)?;
    assert_eq!(published["payload"], ready["payload"]);
    assert_eq!(published["manifest"], ready["manifest"]);
    assert_eq!(published["written"], true);
    let overlap = suite.metrics("evaluation.json", scope, confirm, 3)?;
    assert!(String::from_utf8_lossy(&overlap.stdout).contains("metrics-export.overlap-refused"));
    let id = published["exportId"].as_str().unwrap();
    let local = read_json(&suite.project.join(format!(
        ".lekalo/privacy/decisions/aggregate/{}/{}.json",
        &id[3..35],
        &id[35..]
    )))?;
    suite.valid(MANIFEST, &local)?;
    suite.golden(MANIFEST, "-local", &local)?;
    let stranger = suite.scope()?;
    suite.invoke(&["metrics", "status", id, "--scope", &stranger], None, 3)?;
    let status = &["metrics", "status", id, "--scope", scope];
    assert_eq!(suite.call(status)?["status"], "unverified");
    let authorized = &[
        status.as_slice(),
        &["--authorization", "authorization.json"],
    ]
    .concat();
    assert_eq!(suite.call(authorized)?["status"], "valid-at-export");
    let expired = &[status.as_slice(), &["--authorization", "expired.json"]].concat();
    assert_eq!(suite.call(expired)?["status"], "invalidated");
    suite.metrics("evaluation.json", scope, confirm, 3)?;
    let run = trials[0]["runId"].as_str().unwrap();
    suite.call(&["history", "delete", run, "--scope", scope, "--apply"])?;
    assert_eq!(suite.call(authorized)?["status"], "invalidated");
    suite.metrics("evaluation.json", scope, &["--dry-run"], 3)?;
    fs::write(
        suite.project.join(format!(
            ".lekalo/privacy/aggregates/{}/payload.json",
            &id[3..]
        )),
        "{}\n",
    )?;
    suite.invoke(status, None, 1)?;
    Ok(published)
}

pub(super) fn verify(suite: &Suite) -> Result<()> {
    suite.call(&["history", "init"])?;
    let scope = suite.scope()?;
    let trials = paired_runs(suite, &scope)?;
    let evaluation = suite.evaluates(&trials);
    suite.valid(SELECTION, &evaluation)?;
    suite.write("evaluation.json", &evaluation)?;
    let before = fs::read(suite.project.join(STORE))?;
    let pending = suite.export("evaluation.json", &scope, &["--dry-run"])?;
    assert_eq!(fs::read(suite.project.join(STORE))?, before);
    assert!(!suite.project.join(".lekalo/privacy").exists());
    let payload = serde_json::from_str(pending["payload"].as_str().unwrap())?;
    preview_checks(suite, &pending, &payload)?;
    let mut reversed = trials.clone();
    reversed.reverse();
    suite.write("reversed.json", &suite.evaluates(&reversed))?;
    assert_eq!(
        suite.export("reversed.json", &scope, &["--dry-run"])?["payload"],
        pending["payload"]
    );
    assert_eq!(
        suite.export("reversed.json", &scope, &["--dry-run"])?["previewDigest"],
        pending["previewDigest"]
    );
    let context = TrustedContext::embedded()?;
    let (auth, ready) = authorization_checks(suite, &scope, &pending, context)?;
    blocked_inputs(suite, &scope, &auth, &evaluation, &trials)?;
    let published = publish_and_delete(suite, &scope, &ready, &trials)?;
    let mut mutation = payload.clone();
    mutation["cohorts"][0]["metrics"]["durationMs"]["sum"] = json!({"state":"unknown","value":"0"});
    suite.reject(PAYLOAD, &mutation);
    let mut too_small = payload.clone();
    too_small["cohorts"][0]["sample"]["value"] = json!(4);
    suite.reject(PAYLOAD, &too_small);
    let mut missing_id = published;
    missing_id.as_object_mut().unwrap().remove("exportId");
    suite.reject(PENDING, &missing_id);
    let mut leak = payload;
    leak["cohorts"][0]["profileAlias"] = json!(UNSAFE_INPUT);
    suite.reject(PAYLOAD, &leak);
    Ok(())
}
