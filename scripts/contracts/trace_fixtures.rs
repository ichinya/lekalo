use crate::{assess, mapping_digest, FAMILY};
use lekalo_contract_gates::{capture, check_status, checkout_binary, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn put(root: &Path, path: &str, value: &Value) -> Result<()> {
    write_bytes(root, path, serde_json::to_string_pretty(value)? + "\n")
}

fn write_bytes(root: &Path, path: &str, bytes: impl AsRef<[u8]>) -> Result<()> {
    let path = root.join(path);
    fs::create_dir_all(path.parent().expect("fixture parent"))?;
    fs::write(path, bytes)?;
    Ok(())
}

fn read(root: &Path, path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join(path))?)?)
}

fn fixed(character: &str) -> String {
    format!("sha256:{}", character.repeat(64))
}

fn export(root: &Path, binary: &Path, name: &str) -> Result<Value> {
    let path = format!("{FAMILY}/{name}");
    let args = ["--json", "trace", "export", &path];
    let output = capture(
        Command::new(binary).args(args).current_dir(root),
        32 * 1024 * 1024,
    )?;
    check_status(&output, &args, 0)?;
    let result: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(result["status"], "valid");
    Ok(result)
}

fn node<'a>(trace: &'a Value, kind: &str) -> &'a Value {
    trace["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["nodeKind"] == kind)
        .expect("fixture node")
}

fn node_mut<'a>(trace: &'a mut Value, kind: &str) -> &'a mut Value {
    trace["nodes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["nodeKind"] == kind)
        .expect("fixture node")
}

fn seed(root: &Path, binary: &Path) -> Result<(Value, Value)> {
    let mut trace = read(root, "tests/fixtures/trace/full.trace.json")?;
    trace["manifestId"] = json!("planner-trace-assessment");
    trace["nodes"].as_array_mut().unwrap().retain(|node| {
        !matches!(
            node["nodeId"].as_str(),
            Some(
                "requirement:PLANNER-REQ-001"
                    | "symbol:planner.switch_focus"
                    | "diagnostic:hlv-diag-focus"
            )
        )
    });
    let retained: BTreeSet<_> = trace["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["nodeId"].as_str().unwrap().to_owned())
        .collect();
    trace["relations"]
        .as_array_mut()
        .unwrap()
        .retain(|relation| {
            !matches!(
                relation["occurrence"].as_str(),
                Some(
                    "requirements.switch_focus"
                        | "bindings.focus_task_shadow"
                        | "references.focus_diag"
                )
            ) && retained.contains(relation["fromNode"].as_str().unwrap())
                && retained.contains(relation["toNode"].as_str().unwrap())
        });
    let revision = trace["sourceRevision"].clone();
    node_mut(&mut trace, "native_test")["externalRefs"].as_array_mut().unwrap().push(json!({
        "system": "hlv", "originalId": "HLV-TEST-FOCUS", "contractVersion": "1.0.0", "revision": revision,
    }));
    node_mut(&mut trace, "gate")["externalRefs"][0]["revision"] = revision.clone();
    put(root, &format!("{FAMILY}/trace.json"), &trace)?;
    let trace_export = export(root, binary, "trace.json")?;
    let pins = json!([
        {"provider": "hlv", "tool": {"id": "org.hlv/cli", "version": "1.0.0", "digest": fixed("1")},
            "protocol": {"id": "org.aifhub/hlv-cli", "version": "1.0.0", "digest": fixed("2")}},
        {"provider": "openspec", "tool": {"id": "org.openspec/cli", "version": "1.0.0", "digest": fixed("3")},
            "protocol": {"id": "org.aifhub/openspec", "version": "1.0.0", "digest": fixed("4")}},
        {"provider": "source-native", "tool": {"id": "dev.lekalo/native-runner", "version": "1.0.0", "digest": fixed("5")},
            "protocol": {"id": "dev.lekalo/native-receipt", "version": "0.4.0", "digest": fixed("6")}},
    ]);
    let model = &trace["modelRef"];
    let artifact = node(&trace, "artifact");
    let gate = node(&trace, "gate");
    let test = node(&trace, "native_test");
    let requirement = node(&trace, "requirement");
    let scenario = node(&trace, "scenario");
    let symbol = node(&trace, "symbol");
    let mut evidence: Vec<_> = pins.as_array().unwrap().iter().map(|pin| json!({
        "id": format!("receipt:{}", pin["provider"].as_str().unwrap()), "provider": pin["provider"],
        "kind": "check", "outcome": "pass", "tool": pin["tool"], "protocol": pin["protocol"],
        "sourceRevision": revision, "modelRef": model, "workingSetDigest": fixed("7"),
        "resultDigest": fixed("8"), "diagnostics": [],
    })).collect();
    let execution = &mut evidence[2];
    execution["kind"] = json!("execution");
    execution["test"] = test["nodeId"].clone();
    execution["gate"] = gate["nodeId"].clone();
    execution["artifact"] = artifact["nodeId"].clone();
    execution["artifactDigest"] = artifact["contentDigest"].clone();
    execution["resultDigest"] = gate["evidenceDigest"].clone();
    let relation_refs: Vec<_> = trace["relations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["relationId"])
        .collect();
    let evidence_refs: Vec<_> = evidence.iter().map(|row| &row["id"]).collect();
    let base = json!({
        "schemaVersion": "lekalo/trace-validation-evidence/v0.6.4",
        "identity": "dev.lekalo.trace-validation-evidence@0.6.4",
        "projectRef": trace["projectRef"], "sourceRevision": revision, "modelRef": model,
        "workingSetDigest": fixed("7"), "traceDigest": trace_export["manifestDigest"],
        "mappingDigest": fixed("0"), "policy": "required", "requiredProviders": ["hlv", "openspec"],
        "providerPins": pins, "requireExecution": true,
        "scope": {"requirements": [requirement["nodeId"]], "artifacts": [artifact["nodeId"]], "scenarios": [scenario["nodeId"]]},
        "chains": [{
            "id": "chain:focus", "occurrence": "focus.primary", "requirement": requirement["nodeId"],
            "symbol": symbol["nodeId"], "artifact": artifact["nodeId"], "scenario": scenario["nodeId"],
            "test": test["nodeId"], "gate": gate["nodeId"], "relationRefs": relation_refs, "evidenceRefs": evidence_refs,
        }],
        "evidence": evidence,
    });
    Ok((trace, base))
}

fn expectation(status: &str, verdict: &str, coverage: &str, execution: &str) -> Value {
    let mut expected = json!({"status": status, "verdict": verdict, "coverage": coverage});
    if !execution.is_empty() {
        expected["execution"] = json!(execution);
    }
    expected
}

fn denied(coverage: &str, execution: &str) -> Value {
    expectation("denied", "blocked", coverage, execution)
}

fn invalid() -> Value {
    json!({"status": "invalid", "rule": "trace.bridge-input-invalid"})
}

struct Cases<'a> {
    root: &'a Path,
    base: Value,
    cases: Vec<Value>,
}

impl Cases<'_> {
    fn add(&mut self, id: &str, expected: Value, edit: impl FnOnce(&mut Value)) -> Result<()> {
        let mut document = self.base.clone();
        edit(&mut document);
        document["mappingDigest"] = json!(mapping_digest(&document));
        self.cases.push(json!({"id": id, "expect": expected}));
        put(self.root, &format!("{FAMILY}/input/{id}.json"), &document)
    }

    fn scenario_cases(&mut self, trace: &Value) -> Result<()> {
        self.add(
            "ready",
            expectation("valid", "ready", "complete", "passed"),
            |_| {},
        )?;
        self.add(
            "optional-unavailable",
            expectation("valid", "degraded", "complete", "passed"),
            |d| {
                d["policy"] = json!("optional");
                d["evidence"][0]["outcome"] = json!("unavailable");
                d["evidence"][0]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("tool");
            },
        )?;
        for outcome in [
            "fail",
            "warn",
            "unavailable",
            "unsupported",
            "infrastructure",
            "configuration",
        ] {
            self.add(&format!("hlv-{outcome}"), denied("complete", "passed"), |d| {
                let row = &mut d["evidence"][0];
                row["outcome"] = json!(outcome);
                if outcome == "unavailable" {
                    row.as_object_mut().unwrap().shift_remove("tool");
                }
                if outcome == "fail" {
                    row["diagnostics"] = json!([
                        {"code":"CTR-030", "severity":"error", "subject":node(trace, "requirement")["nodeId"]},
                        {"code":"GATE-005", "severity":"error", "subject":node(trace, "gate")["nodeId"]},
                    ]);
                }
            })?;
        }
        let relations = trace["relations"].as_array().unwrap();
        self.add("missing-mapping", denied("partial", "unverified"), |d| {
            let chain = d["chains"][0].as_object_mut().unwrap();
            chain.shift_remove("test");
            chain.shift_remove("gate");
            chain.insert(
                "relationRefs".into(),
                json!(relations
                    .iter()
                    .filter(|row| !matches!(
                        row["relationKind"].as_str(),
                        Some("verifies" | "evidences")
                    ))
                    .map(|row| &row["relationId"])
                    .collect::<Vec<_>>()),
            );
        })?;
        self.add(
            "dangling-mapping",
            denied("conflicting", "unverified"),
            |d| d["chains"][0]["test"] = json!("test:unknown"),
        )?;
        self.add("duplicate-mapping", denied("conflicting", ""), |d| {
            let chains = d["chains"].as_array_mut().unwrap();
            let mut duplicate = chains[0].clone();
            duplicate["id"] = json!("chain:shadow");
            chains.push(duplicate);
        })?;
        self.add("uncovered-scenario", denied("partial", ""), |d| {
            d["scope"]["scenarios"]
                .as_array_mut()
                .unwrap()
                .push(json!("scenario:unknown"))
        })?;
        for (id, path, value, coverage, execution) in [
            (
                "stale-git",
                "/sourceRevision",
                json!("b".repeat(40)),
                "partial",
                "unverified",
            ),
            (
                "stale-model",
                "/modelRef/digest",
                json!(fixed("9")),
                "partial",
                "unverified",
            ),
            (
                "stale-receipt",
                "/evidence/0/sourceRevision",
                json!("b".repeat(40)),
                "partial",
                "",
            ),
            (
                "stale-worktree",
                "/workingSetDigest",
                json!(fixed("9")),
                "partial",
                "unverified",
            ),
            (
                "unsupported-protocol",
                "/evidence/0/protocol/version",
                json!("1.0.1"),
                "complete",
                "",
            ),
            (
                "unqualified-tool",
                "/evidence/0/tool/digest",
                json!(fixed("9")),
                "complete",
                "",
            ),
            (
                "execution-fail",
                "/evidence/2/outcome",
                json!("fail"),
                "complete",
                "failed",
            ),
            (
                "execution-digest",
                "/evidence/2/artifactDigest",
                json!(fixed("9")),
                "complete",
                "unverified",
            ),
        ] {
            self.add(id, denied(coverage, execution), |d| {
                *d.pointer_mut(path).unwrap() = value
            })?;
        }
        self.add(
            "execution-not-requested",
            expectation("valid", "ready", "complete", "not-requested"),
            |d| d["requireExecution"] = json!(false),
        )?;
        self.add("unreferenced-failure", denied("conflicting", ""), |d| {
            duplicate_hlv(d, false)
        })?;
        self.add("missing-provider", denied("complete", ""), |d| {
            d["requiredProviders"]
                .as_array_mut()
                .unwrap()
                .push(json!("aifhub"))
        })?;
        self.add("missing-pin", denied("complete", ""), |d| {
            d["providerPins"]
                .as_array_mut()
                .unwrap()
                .retain(|row| row["provider"] != "hlv")
        })?;
        self.add(
            "without-hlv",
            expectation("valid", "ready", "complete", "passed"),
            |d| {
                for field in ["evidence", "providerPins"] {
                    d[field]
                        .as_array_mut()
                        .unwrap()
                        .retain(|row| row["provider"] != "hlv");
                }
                d["requiredProviders"] = json!(["openspec"]);
                d["chains"][0]["evidenceRefs"] = json!(d["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| &row["id"])
                    .collect::<Vec<_>>());
            },
        )?;
        self.add("missing-binding", denied("partial", "unverified"), |d| {
            d["chains"][0]["relationRefs"] = json!(relations
                .iter()
                .filter(|row| row["relationKind"] != "binds")
                .map(|row| &row["relationId"])
                .collect::<Vec<_>>());
        })?;
        self.add(
            "unrelated-execution",
            denied("conflicting", "unverified"),
            |d| d["evidence"][2]["test"] = json!("test:other"),
        )?;
        self.add("duplicate-provider", denied("conflicting", "passed"), |d| {
            duplicate_hlv(d, true)
        })?;
        Ok(())
    }

    fn malformed(&mut self, trace: &Value, ready: &Value) -> Result<()> {
        self.add("unknown-member", invalid(), |d| {
            d["hlvRoot"] = json!(".hlv")
        })?;
        self.add("contradictory-pass", invalid(), |d| {
            d["evidence"][0]["diagnostics"].as_array_mut().unwrap().push(json!({
            "code": "CTR-030", "severity": "error", "subject": node(trace, "requirement")["nodeId"],
        }))
        })?;
        self.add("null-test", invalid(), |d| {
            d["chains"][0]["test"] = Value::Null
        })?;
        self.add("duplicate-identity", invalid(), |d| {
            let rows = d["chains"].as_array_mut().unwrap();
            rows.push(rows[0].clone());
        })?;
        self.add("overlong-code", invalid(), |d| {
            d["evidence"][0]["diagnostics"].as_array_mut().unwrap().push(json!({
            "code": "X".repeat(129), "severity": "info", "subject": node(trace, "gate")["nodeId"],
        }))
        })?;
        let mut wrong = ready.clone();
        wrong["mappingDigest"] = json!(fixed("0"));
        put(
            self.root,
            &format!("{FAMILY}/input/mapping-digest.json"),
            &wrong,
        )?;
        self.cases
            .push(json!({"id": "mapping-digest", "expect": invalid()}));
        for (id, key) in [
            ("duplicate-key", "policy"),
            ("escaped-duplicate", r"pol\u0069cy"),
        ] {
            let mut bytes = ready.to_string();
            assert_eq!(bytes.pop(), Some('}'));
            bytes.push_str(&format!(r#","{key}":"optional"}}"#));
            write_bytes(self.root, &format!("{FAMILY}/input/{id}.json"), bytes)?;
            self.cases.push(json!({"id": id, "expect": invalid()}));
        }
        Ok(())
    }
}

fn duplicate_hlv(document: &mut Value, referenced: bool) {
    let mut shadow = document["evidence"][0].clone();
    shadow["id"] = json!("receipt:hlv-shadow");
    shadow["outcome"] = json!("fail");
    document["evidence"].as_array_mut().unwrap().push(shadow);
    if referenced {
        document["chains"][0]["evidenceRefs"]
            .as_array_mut()
            .unwrap()
            .push(json!("receipt:hlv-shadow"));
    }
}

fn replay_fixture(root: &Path, binary: &Path, cases: &[Value]) -> Result<()> {
    for case in cases {
        let id = case["id"].as_str().unwrap();
        // Keep relative trace and evidence paths as part of the checkout recipe.
        let trace = PathBuf::from(FAMILY).join(case["trace"].as_str().unwrap_or("trace.json"));
        let evidence = PathBuf::from(FAMILY)
            .join("input")
            .join(format!("{id}.json"));
        let result = assess(binary, root, &trace, &evidence)?;
        let bytes = if case["expect"]["status"] == "invalid" {
            result.stderr
        } else {
            result.stdout
        };
        let report: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(report["status"], case["expect"]["status"], "{id}");
        put(root, &format!("{FAMILY}/golden/{id}.json"), &report)?;
    }
    Ok(())
}

pub fn write() -> Result<Value> {
    let root = env::current_dir()?;
    let binary = checkout_binary()?;
    let (trace, base) = seed(&root, &binary)?;
    let mut recipes = Cases {
        root: &root,
        base,
        cases: Vec::new(),
    };
    recipes.scenario_cases(&trace)?;
    let ready = read(&root, &format!("{FAMILY}/input/ready.json"))?;
    recipes.malformed(&trace, &ready)?;
    for id in ["missing-hlv-test-id", "stale-hlv-gate-id"] {
        let mut variant = trace.clone();
        if id == "missing-hlv-test-id" {
            node_mut(&mut variant, "native_test")["externalRefs"]
                .as_array_mut()
                .unwrap()
                .retain(|row| row["system"] != "hlv");
        } else {
            node_mut(&mut variant, "gate")["externalRefs"][0]["revision"] = json!("b".repeat(40));
        }
        let trace_name = format!("{id}.trace.json");
        put(&root, &format!("{FAMILY}/{trace_name}"), &variant)?;
        let result = export(&root, &binary, &trace_name)?;
        let mut document = ready.clone();
        document["traceDigest"] = result["manifestDigest"].clone();
        put(&root, &format!("{FAMILY}/input/{id}.json"), &document)?;
        recipes.cases.push(
            json!({"id": id, "trace": trace_name, "expect": denied("partial", "unverified")}),
        );
    }
    for (layout, directory) in [("greenfield", "contracts"), ("adopt", ".hlv/contracts")] {
        write_bytes(
            &root,
            &format!("{FAMILY}/{layout}/{directory}/sentinel.yaml"),
            "# Synthetic HLV-owned sentinel. Never parsed, invoked or rewritten by Lekalo.\n",
        )?;
        put(&root, &format!("{FAMILY}/{layout}/evidence.json"), &ready)?;
    }
    replay_fixture(&root, &binary, &recipes.cases)?;
    put(
        &root,
        &format!("{FAMILY}/cases.json"),
        &json!(recipes.cases),
    )?;
    Ok(json!({"ok": true, "cases": recipes.cases.len(), "synthetic": true}))
}
