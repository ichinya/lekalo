mod trace_fixtures;
mod trace_manifest_gate;
mod trace_manifest_semantics;

use lekalo_contract_gates::{
    capture, check_status, checkout_binary, read_json, repository, sha256, snapshot_files,
    Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, ExitCode, Output};
use std::{env, fs};

const FAMILY: &str = "tests/fixtures/trace-assessment";
const EVIDENCE: &str = "trace-validation-evidence";
const ASSESSMENT: &str = "trace-assessment";
const DIAGNOSTIC: &str = "diagnostic";

fn entry(path: &str) -> Result<Value> {
    read_json(&format!("{FAMILY}/{path}"))
}

fn order_string(array: &mut Value) {
    array
        .as_array_mut()
        .expect("string array")
        .sort_by(|left, right| left.as_str().cmp(&right.as_str()));
}

fn normalized(input: &Value) -> Value {
    let mut document = input.clone();
    for list in document["scope"]
        .as_object_mut()
        .expect("scope")
        .values_mut()
    {
        order_string(list);
    }
    order_string(&mut document["requiredProviders"]);
    document["providerPins"]
        .as_array_mut()
        .expect("provider pins")
        .sort_by(|left, right| left["provider"].as_str().cmp(&right["provider"].as_str()));
    for chain in document["chains"].as_array_mut().expect("chain list") {
        order_string(&mut chain["relationRefs"]);
        order_string(&mut chain["evidenceRefs"]);
    }
    for field in ["chains", "evidence"] {
        document[field]
            .as_array_mut()
            .expect("identified rows")
            .sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    }
    fn severity(diagnostic: &Value) -> usize {
        match diagnostic["severity"].as_str() {
            Some("error") => 0,
            Some("warning") => 1,
            Some("info") => 2,
            _ => 3,
        }
    }
    for row in document["evidence"].as_array_mut().expect("evidence") {
        row["diagnostics"]
            .as_array_mut()
            .expect("diagnostics")
            .sort_by(|left, right| {
                left["code"]
                    .as_str()
                    .cmp(&right["code"].as_str())
                    .then_with(|| left["subject"].as_str().cmp(&right["subject"].as_str()))
                    .then_with(|| severity(left).cmp(&severity(right)))
            });
    }
    document
}

fn digest(mut value: Value) -> String {
    value.sort_all_objects();
    sha256(value.to_string())
}

fn mapping_digest(input: &Value) -> String {
    let normalized = normalized(input);
    digest(json!([
        "lekalo/trace-validation-evidence/v0.6.4/mapping",
        normalized["scope"],
        normalized["chains"],
    ]))
}

fn schemas(assessment: bool) -> Result<Contracts> {
    let root = repository();
    let resources = if assessment {
        vec![
            SchemaResource::read(
                root,
                ASSESSMENT,
                "trace-assessment.schema.v0.6.4.json",
                None,
            )?,
            SchemaResource::read(
                root,
                DIAGNOSTIC,
                "diagnostic.schema.v0.2.16.json",
                Some("https://dev.lekalo/diagnostic.schema.v0.2.16.json".into()),
            )?,
        ]
    } else {
        vec![SchemaResource::read(
            root,
            EVIDENCE,
            "trace-validation-evidence.schema.v0.6.4.json",
            None,
        )?]
    };
    Contracts::compile(resources)
}

fn evidence() -> Result<Value> {
    let contracts = schemas(false)?;
    let cases = entry("cases.json")?;
    let mut count = 0;
    for item in cases.as_array().unwrap() {
        let id = item["id"].as_str().unwrap();
        if matches!(id, "duplicate-key" | "escaped-duplicate") {
            continue;
        }
        let document = entry(&format!("input/{id}.json"))?;
        if matches!(
            id,
            "unknown-member" | "contradictory-pass" | "null-test" | "overlong-code"
        ) {
            contracts.rejects(EVIDENCE, &document);
        } else {
            contracts.validate(EVIDENCE, &document)?;
        }
        if item["expect"]["status"] != "invalid" {
            assert_eq!(document["mappingDigest"], mapping_digest(&document), "{id}");
        }
        count += 1;
    }
    for layout in ["greenfield", "adopt"] {
        contracts.validate(EVIDENCE, &entry(&format!("{layout}/evidence.json"))?)?;
    }
    let ready = entry("input/ready.json")?;
    for case in 0..12 {
        let mut document = ready.clone();
        match case {
            0 => document["rawStdout"] = json!("secret"),
            1 => document["evidence"][0]["protocol"]["command"] = json!("hlv check"),
            2 => document["evidence"][0]["diagnostics"]
                .as_array_mut()
                .unwrap()
                .push(json!({"code": "CTR-030", "severity": "info", "subject": "bad/path"})),
            3 => document["evidence"][2]["artifactDigest"] = Value::Null,
            4 => document["evidence"][0]["gate"] = json!("gate:injected"),
            5 => {
                document["evidence"][2]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("test");
            }
            6 => {
                document["evidence"][0]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("tool");
            }
            7 => {
                let refs = document["chains"][0]["relationRefs"]
                    .as_array_mut()
                    .unwrap();
                refs.push(refs[0].clone());
            }
            8 => document["requiredProviders"]
                .as_array_mut()
                .unwrap()
                .push(json!("unknown")),
            9 => document["scope"]["scenarios"] = json!([]),
            10 => document["chains"] = json!(vec![ready["chains"][0].clone(); 10001]),
            11 => document["evidence"] = json!(vec![ready["evidence"][0].clone(); 2001]),
            _ => unreachable!(),
        }
        contracts.rejects(EVIDENCE, &document);
        count += 1;
    }
    Ok(
        json!({"ok": true, "gate": "trace-evidence-contracts", "validator": "boon", "checks": count, "synthetic": true}),
    )
}

fn report(receipt: &Value) -> &Value {
    receipt
        .get("assessment")
        .filter(|value| !value.is_null())
        .or_else(|| receipt["payload"].get("assessment"))
        .expect("assessment payload")
}

fn goldens(contracts: &Contracts, cases: &[Value]) -> Result<Value> {
    let mut rules = BTreeSet::new();
    for item in cases {
        let id = item["id"].as_str().unwrap();
        let receipt = entry(&format!("golden/{id}.json"))?;
        let expected = &item["expect"];
        assert_eq!(receipt["status"], expected["status"], "{id}");
        let diagnostics = receipt
            .get("diagnostics")
            .or_else(|| report(&receipt).get("diagnostics"));
        if let Some(diagnostics) = diagnostics {
            for diagnostic in diagnostics.as_array().unwrap() {
                contracts.validate(DIAGNOSTIC, diagnostic)?;
                assert_eq!(diagnostic["registry_version"], "0.6.4");
                rules.insert(diagnostic["id"].as_str().unwrap().to_owned());
            }
        }
        if expected["status"] == "invalid" {
            assert_eq!(receipt["diagnostics"][0]["id"], expected["rule"], "{id}");
            continue;
        }
        contracts.validate(ASSESSMENT, &receipt)?;
        let report = report(&receipt);
        for key in ["verdict", "coverage"] {
            assert_eq!(report[key], expected[key], "{id}/{key}");
        }
        if let Some(execution) = expected.get("execution") {
            assert_eq!(&report["chains"][0]["execution"], execution, "{id}");
        }
        let input = normalized(&entry(&format!("input/{id}.json"))?);
        assert_eq!(report["evidenceDigest"], digest(input.clone()), "{id}");
        assert_eq!(report["mappingDigest"], mapping_digest(&input), "{id}");
        assert_eq!(report["evidence"], input["evidence"], "{id}: receipt loss");
        if receipt["status"] == "denied" {
            assert_eq!(receipt["diagnostics"], report["diagnostics"]);
            let reason_ids: Vec<_> = report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| &d["id"])
                .collect();
            assert_eq!(receipt["reasonCodes"], json!(reason_ids));
        }
    }
    let registry = read_json("contracts/diagnostic-registry.v0.6.4.json")?;
    for row in registry["entries"].as_array().unwrap() {
        let rule = row["id"].as_str().unwrap();
        if rule.starts_with("trace.bridge-") {
            assert!(rules.contains(rule), "no golden diagnostic witness: {rule}");
        }
    }
    let failed = entry("golden/hlv-fail.json")?;
    let unavailable = entry("golden/hlv-unavailable.json")?;
    assert_ne!(
        report(&failed)["evidence"][0],
        report(&unavailable)["evidence"][0]
    );
    let hlv = report(&failed)["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "hlv")
        .unwrap();
    let codes: Vec<_> = hlv["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|diagnostic| &diagnostic["code"])
        .collect();
    assert_eq!(json!(codes), json!(["CTR-030", "GATE-005"]));
    let ready = entry("golden/ready.json")?;
    let mut mutated = ready.clone();
    mutated["assessment"]["evidence"][0]["diagnostics"]
        .as_array_mut()
        .unwrap()
        .push(json!({"code": "CTR-030", "severity": "error", "subject": "gate:focus"}));
    contracts.rejects(ASSESSMENT, &mutated);
    Ok(ready)
}

fn assess(binary: &Path, cwd: &Path, trace: &Path, evidence: &Path) -> Result<Output> {
    capture(
        Command::new(binary)
            .args(["--json", "trace", "assess"])
            .arg(trace)
            .arg("--evidence")
            .arg(evidence)
            .current_dir(cwd),
        32 * 1024 * 1024,
    )
}

fn assert_result(output: Output, case: &str, code: i32, expected: &Value) -> Result<()> {
    check_status(&output, &["trace", "assess", case], code)?;
    let (active, inactive) = if code == 1 {
        (output.stderr, output.stdout)
    } else {
        (output.stdout, output.stderr)
    };
    assert!(inactive.is_empty(), "{case}: incorrect output stream");
    assert_eq!(
        &serde_json::from_slice::<Value>(&active)?,
        expected,
        "{case}: golden drift"
    );
    Ok(())
}

fn replay(binary: &Path, cases: &[Value], ready: &Value) -> Result<()> {
    let fixture = repository().join(FAMILY);
    let cwd = fixture.join("greenfield");
    let trace = fixture.join("trace.json");
    let before = snapshot_files(&fixture)?;
    for item in cases {
        let id = item["id"].as_str().unwrap();
        let status = match item["expect"]["status"].as_str().unwrap() {
            "valid" => 0,
            "invalid" => 1,
            "denied" => 3,
            value => return Err(format!("unexpected assessment status {value}").into()),
        };
        let input = fixture.join("input").join(format!("{id}.json"));
        let selected_trace = fixture.join(item["trace"].as_str().unwrap_or("trace.json"));
        let output = assess(binary, &cwd, &selected_trace, &input)?;
        assert_result(output, id, status, &entry(&format!("golden/{id}.json"))?)?;
    }
    for layout in ["greenfield", "adopt"] {
        let root = fixture.join(layout);
        assert_result(
            assess(binary, &root, &trace, &root.join("evidence.json"))?,
            layout,
            0,
            ready,
        )?;
    }
    assert_eq!(
        snapshot_files(&fixture)?,
        before,
        "assessment changed fixture or provider artifacts"
    );

    let sandbox = tempfile::tempdir()?;
    let input = entry("input/ready.json")?;
    let mut permuted = input.clone();
    for pointer in [
        "/evidence",
        "/providerPins",
        "/requiredProviders",
        "/chains/0/relationRefs",
        "/chains/0/evidenceRefs",
    ] {
        permuted
            .pointer_mut(pointer)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .reverse();
    }
    let path = sandbox.path().join("permuted.json");
    fs::write(&path, serde_json::to_vec(&permuted)?)?;
    assert_result(assess(binary, &cwd, &trace, &path)?, "permuted", 0, ready)?;
    for name in ["total-diagnostics", "total-scope", "unicode-identity"] {
        let mut invalid = input.clone();
        match name {
            "total-diagnostics" => {
                invalid["evidence"] = json!((0..16)
                    .map(|index| {
                        let mut row = input["evidence"][0].clone();
                        row["id"] = json!(format!("receipt:many-{index}"));
                        row["diagnostics"] = json!(vec![
                            json!({"code": "CTR-001", "severity": "info", "subject": "gate:focus"});
                            128
                        ]);
                        row
                    })
                    .collect::<Vec<_>>())
            }
            "total-scope" => {
                invalid["scope"]["requirements"] = json!((0..10000)
                    .map(|index| format!("requirement:r{index}"))
                    .collect::<Vec<_>>())
            }
            "unicode-identity" => invalid["chains"][0]["id"] = json!("chain:秘密"),
            _ => unreachable!(),
        }
        let path = sandbox.path().join(format!("{name}.json"));
        fs::write(&path, serde_json::to_vec(&invalid)?)?;
        let output = assess(binary, &cwd, &trace, &path)?;
        check_status(&output, &["trace", "assess", name], 1)?;
        let issue: Value = serde_json::from_slice(&output.stderr)?;
        assert_eq!(
            issue["diagnostics"][0]["id"], "trace.bridge-input-invalid",
            "{name}"
        );
    }
    let oversized = sandbox.path().join("oversized.json");
    fs::write(&oversized, vec![b' '; 8 * 1024 * 1024 + 1])?;
    check_status(
        &assess(binary, &cwd, &trace, &oversized)?,
        &["trace", "assess", "oversized"],
        1,
    )?;
    Ok(())
}

fn assessment(require_binary: bool) -> Result<Value> {
    let contracts = schemas(true)?;
    let document = entry("cases.json")?;
    let cases = document.as_array().unwrap();
    let ready = goldens(&contracts, cases)?;
    let binary = checkout_binary()?;
    let live = binary.is_file();
    if live {
        replay(&binary, cases, &ready)?;
    } else if require_binary {
        return Err(format!("Built Lekalo binary required: {}", binary.display()).into());
    }
    Ok(json!({
        "ok": true, "gate": "trace-assessment-contracts", "validator": "boon",
        "cases": cases.len(), "live": live, "execution": "synthetic receipts with a Rust trace mapping service",
    }))
}

fn run() -> Result<Value> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [gate] if gate == "evidence" => evidence(),
        [gate] if gate == "manifest" => trace_manifest_gate::verify(&env::current_dir()?),
        [gate] if gate == "assessment" => assessment(false),
        [gate, flag] if gate == "assessment" && flag == "--require-binary" => assessment(true),
        [gate] if gate == "--write" => trace_fixtures::write(),
        _ => Err(
            "Usage: trace-contract-gates manifest|evidence|assessment [--require-binary]|--write"
                .into(),
        ),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
