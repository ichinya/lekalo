//! Cross-check declared, extracted and executed effect graphs at the CLI boundary.
use super::{fs, json, Result, Suite, Value, ATTACHMENT, PROJECT};
use lekalo_contract_gates::{read_json_at, sha256};

const REQUEST: &str = "tasklinks.request_action";
const DISPATCH: &str = "tasklinks.dispatch_outbox";
const ACK: &str = "tasklinks.ack_delivery";
const DETECTED: &str = "tests/fixtures/task-external-links/contracts/detected-effects.json";
const EXTENDED: &str = "tests/fixtures/task-external-links/contracts/extended-effects.json";
const TRANSACTIONS: &str =
    "tests/fixtures/task-external-links/contracts/transaction-concurrency.json";
const PROVIDER: &str = "tasklinks.provider/github-issues";

fn show(suite: &Suite<'_>, operation: &str, options: &[&str], status: i32) -> Result<Value> {
    let mut args = vec!["effects", "show", operation, "--project", PROJECT];
    args.extend_from_slice(options);
    suite.run(status, &args)
}

fn edges(effects: &Value) -> &[Value] {
    effects["edges"].as_array().expect("effects edges")
}

fn edge<'a>(effects: &'a Value, kind: &str, id: &str) -> &'a Value {
    edges(effects)
        .iter()
        .find(|e| e["kind"] == kind && e["resource"]["id"] == id)
        .unwrap_or_else(|| panic!("missing {kind}:{id}"))
}

fn transaction<'a>(effects: &'a Value, group: &str) -> &'a Value {
    effects["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tx| tx["groupId"] == group)
        .unwrap_or_else(|| panic!("missing transaction {group}"))
}

fn executed(suite: &Suite<'_>) -> Result<()> {
    let owners = [
        "--task-links-attachment",
        ATTACHMENT,
        "--transactions",
        TRANSACTIONS,
        "--extended-effects",
        EXTENDED,
    ];
    let request = &show(suite, REQUEST, &owners, 0)?["effects"];
    let tx = &request["transactions"][0];
    assert_eq!(tx["basis"], "owner-admitted-execution");
    assert_eq!(tx["members"].as_array().unwrap().len(), 4);
    let canonical: Vec<_> = edges(request)
        .iter()
        .filter(|e| e["confidence"] == "canonical")
        .collect();
    assert_eq!(canonical.len(), 4);
    assert!(
        tx["groupId"].is_string()
            && canonical
                .iter()
                .all(|e| e["transactionGroup"] == tx["groupId"])
    );
    let dispatch = &show(suite, DISPATCH, &owners, 0)?["effects"];
    let calls: Vec<_> = edges(dispatch)
        .iter()
        .filter(|e| e["kind"] == "external-call")
        .collect();
    assert!(!calls.is_empty());
    for call in calls {
        assert_eq!(call["confidence"], "verified");
        assert_eq!(call.get("transactionGroup"), Some(&Value::Null));
    }
    let failure = &dispatch["partialFailures"][0];
    assert_eq!(failure["basis"], "owner-admitted-execution");
    assert_eq!(
        failure["retryEligible"],
        json!(["tasklinks.provider/mock-secondary"])
    );
    assert!(failure["recipients"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["result"] == "delivered"
            && r["receiptDigest"].as_str().is_some_and(|s| !s.is_empty())));
    Ok(())
}

fn partial(suite: &Suite<'_>, record: &Value) -> Result<()> {
    assert_eq!(record["basis"], "envelope-declaration");
    let declared = read_json_at(suite.root, EXTENDED)?;
    let case = declared["partialFailureCases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["caseId"] == record["caseRef"])
        .ok_or("undeclared partial failure")?;
    assert_eq!(
        case["scenarioRef"]["scenarioId"],
        "tasklinks.scenario.partial_delivery"
    );
    let recipients = record["recipients"].as_array().unwrap();
    assert_eq!(recipients.len(), 2);
    let find = |result: &str| recipients.iter().find(|r| r["result"] == result).unwrap();
    let delivered = find("delivered");
    let failed = find("failed");
    assert!(delivered["receiptDigest"].is_string() && failed["errorClass"].is_string());
    assert_eq!(delivered.get("errorClass"), Some(&Value::Null));
    assert_eq!(failed.get("receiptDigest"), Some(&Value::Null));
    assert_ne!(delivered["provider"], failed["provider"]);
    assert_eq!(record["retryEligible"], json!([failed["provider"]]));
    Ok(())
}

fn extracted(suite: &Suite<'_>) -> Result<()> {
    let options = ["--evidence", DETECTED];
    let dispatch = &show(suite, DISPATCH, &options, 0)?["effects"];
    edge(dispatch, "external-call", PROVIDER);
    edge(dispatch, "enqueue-job", "tasklinks.queue/outbox");
    assert_eq!(
        transaction(dispatch, "tasklinks/tx-intent-dispatch")["members"],
        json!([{"kind":"enqueue-job","operation":DISPATCH,"subject":"job:tasklinks.queue/outbox"}])
    );
    for e in edges(dispatch) {
        assert!(!matches!(
            e["confidence"].as_str(),
            Some("verified" | "current")
        ));
        if e["kind"] == "external-call" {
            assert_eq!(e.get("transactionGroup"), Some(&Value::Null));
            assert_eq!(e["confidence"], "extracted");
        }
    }
    partial(suite, &dispatch["partialFailures"][0])?;

    let request = &show(suite, REQUEST, &options, 0)?["effects"];
    let group = "tasklinks/tx-intent-local";
    let mut grouped: Vec<_> = edges(request)
        .iter()
        .filter(|e| e["transactionGroup"] == group)
        .map(|e| (&e["kind"], &e["resource"]["id"]))
        .collect();
    grouped.sort_by_key(|(kind, _)| kind.as_str());
    assert_eq!(
        json!(grouped),
        json!([
            ["create", "tasklinks.outbox_item"],
            ["update", "planner.task"]
        ])
    );
    let tx = transaction(request, group);
    assert_eq!(tx["basis"], "envelope-declaration");
    let mut members = tx["members"].as_array().unwrap().clone();
    members.sort_by(|l, r| l["kind"].as_str().cmp(&r["kind"].as_str()));
    assert_eq!(members.len(), 2);
    for (member, (kind, id)) in members.iter().zip(grouped) {
        assert_eq!(&member["kind"], kind);
        assert_eq!(
            member["subject"],
            format!("canonical:{}", id.as_str().unwrap())
        );
    }
    let ack = &show(suite, ACK, &options, 0)?["effects"];
    assert_eq!(
        edge(ack, "external-call", PROVIDER).get("transactionGroup"),
        Some(&Value::Null)
    );
    assert_eq!(
        edge(ack, "emit-event", "tasklinks.delivery_recorded")["transactionGroup"],
        "tasklinks/tx-intent-ack"
    );
    transaction(ack, "tasklinks/tx-intent-ack");
    Ok(())
}

// Recompute the digest independently after each semantic mutation, except
// for the case that explicitly tests the evidence digest itself.
fn refusals(suite: &Suite<'_>) -> Result<()> {
    let refuse = |file: &str, reason: &str| -> Result<()> {
        let response = show(suite, DISPATCH, &["--evidence", file], 1)?;
        assert!(
            response.to_string().contains(reason),
            "{file}: expected {reason}, got {response}"
        );
        Ok(())
    };
    refuse(
        "tests/fixtures/task-external-links/invalid/detected-effects-stale.json",
        "effects-stale-pin",
    )?;
    let tmp = tempfile::tempdir()?;
    let base = read_json_at(suite.root, DETECTED)?;
    let probe = |name: &str, reason: &str, mutate: fn(&mut Value)| -> Result<()> {
        let mut doc = base.clone();
        mutate(&mut doc);
        assert_ne!(doc, base, "unchanged control: {name}");
        if name != "tampered-digest" {
            doc.as_object_mut().unwrap().remove("evidenceDigest");
            doc["evidenceDigest"] = json!(sha256(crate::canonical(&doc)));
        }
        let path = tmp.path().join(format!("{name}.json"));
        fs::write(&path, serde_json::to_vec(&doc)?)?;
        refuse(path.to_str().ok_or("invalid evidence path")?, reason)
    };
    probe("tampered-digest", "evidence-digest-mismatch", |d| {
        d["entries"][0]["subject"] = json!("external-service:arbitrary/recipient")
    })?;
    probe("omitted-failed-retry", "partial-failure-retry", |d| {
        d["entries"][0]["partialFailure"]["retryEligible"] = json!([])
    })?;
    probe("all-recipients-failed", "partial-failure-shape", |d| {
        let recipient = &mut d["entries"][0]["partialFailure"]["recipients"][0];
        recipient["result"] = json!("failed");
        recipient.as_object_mut().unwrap().remove("receiptDigest");
        recipient["errorClass"] = json!("timeout");
    })?;
    probe("invented-local-write", "group-member-undeclared", |d| {
        d["transactions"][1]["members"][0]["subject"] = json!("canonical:tasklinks.conflict");
        d["entries"][2]["subject"] = json!("canonical:tasklinks.conflict");
    })?;
    probe("duplicate-local-member", "group-member-mismatch", |d| {
        let members = d["transactions"][1]["members"].as_array_mut().unwrap();
        members.push(members[0].clone());
    })?;
    probe("network-in-group", "network-in-group", |d| {
        for i in [0, 1] {
            d["entries"][i]["transactionGroup"] = json!("tasklinks/tx-intent-dispatch");
        }
        d["transactions"][0]["members"].as_array_mut().unwrap().push(json!({
            "operation":DISPATCH,"kind":"external-call","subject":"external-service:tasklinks.provider/github-issues"
        }));
    })?;
    probe("group-undeclared", "group-undeclared", |d| {
        d["transactions"] = json!([]);
        for entry in d["entries"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("transactionGroup");
            if entry["kind"] == "enqueue-job" {
                entry["transactionGroup"] = json!("tasklinks/tx-undeclared");
            }
        }
    })?;
    probe("group-member-mismatch", "group-member-mismatch", |d| {
        d["transactions"][0]["members"] = json!([{"operation":DISPATCH,"kind":"enqueue-job","subject":"job:tasklinks.queue/elsewhere"}]);
    })?;
    probe("partial-failure-retry", "partial-failure-retry", |d| {
        d["entries"][0]["partialFailure"]["retryEligible"] =
            json!([PROVIDER, "tasklinks.provider/mock-secondary"]);
    })?;
    probe("partial-failure-shape", "partial-failure-shape", |d| {
        d["entries"][0]["partialFailure"]["recipients"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
    })
}

pub(super) fn check(suite: &Suite<'_>) -> Result<()> {
    executed(suite)?;
    for operation in [REQUEST, DISPATCH, ACK] {
        let effects = &show(suite, operation, &[], 0)?["effects"];
        assert_eq!(effects["complete"], true);
        edge(effects, "create", "tasklinks.outbox_item");
        if operation == REQUEST {
            edge(effects, "update", "planner.task");
        }
    }
    extracted(suite)?;
    refusals(suite)
}
