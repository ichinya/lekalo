use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, read_json_at, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const FIXTURES: &str = "tests/fixtures/temporal-decisions";
const SCHEMAS: &[(&str, &str, &str)] = &[
    ("set", "set", ""),
    ("evaluation", "evaluation", ""),
    ("validation", "evaluation", "#/$defs/validationReport"),
    ("snapshot", "snapshot", ""),
    ("verify", "snapshot", "#/$defs/verifyReport"),
    ("replay", "snapshot", "#/$defs/replayReport"),
    ("diff", "diff", ""),
];

struct Suite<'a> {
    root: &'a Path,
    binary: PathBuf,
    schemas: Contracts,
    work: tempfile::TempDir,
    calls: usize,
}

impl Suite<'_> {
    fn run(&mut self, schema: &str, expected: i32, args: &[&OsStr]) -> Result<Value> {
        let output = capture_for(
            Command::new(&self.binary)
                .current_dir(self.root)
                .args(["--json", "temporal"])
                .args(args),
            2 * 1024 * 1024,
            Duration::from_secs(15),
        )?;
        let display: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
        let display: Vec<_> = display.iter().map(|arg| arg.as_ref()).collect();
        check_status(&output, &display, expected)?;
        let document = serde_json::from_slice(&output.stdout)?;
        self.schemas.validate(schema, &document)?;
        self.calls += 1;
        Ok(document)
    }

    fn write_input(&self, name: &str, value: &Value, pretty: bool) -> Result<PathBuf> {
        let path = self.work.path().join(name);
        let bytes = if pretty {
            serde_json::to_vec_pretty(value)?
        } else {
            serde_json::to_vec(value)?
        };
        fs::write(&path, bytes)?;
        Ok(path)
    }

    fn fixture(&self, name: &str) -> PathBuf {
        self.root
            .join(FIXTURES)
            .join(format!("vehicle-pricing-{name}.json"))
    }
}

fn validate(suite: &mut Suite<'_>, v1: &Path) -> Result<()> {
    let valid = suite.run("validation", 0, &[OsStr::new("validate"), v1.as_os_str()])?;
    assert_eq!(valid["status"], "valid");
    assert_eq!(valid["coverageAnalysis"]["completeCoverageProven"], true);
    let set = suite.fixture("invalid");
    let rejected = suite.run("validation", 1, &[OsStr::new("validate"), set.as_os_str()])?;
    assert_eq!(rejected["status"], "invalid");
    let codes: BTreeSet<_> = rejected["diagnostics"]
        .as_array()
        .expect("validation diagnostics")
        .iter()
        .filter_map(|row| row["code"].as_str())
        .collect();
    for code in [
        "temporal.invalid-validity-interval",
        "temporal.duplicate-rule-id",
        "temporal.outcome-type-mismatch",
        "temporal.default-coverage-missing",
    ] {
        assert!(codes.contains(code), "temporal validation missing {code}");
    }
    Ok(())
}

fn evaluated_candidates(result: &Value) {
    let candidates = result["candidates"]
        .as_array()
        .expect("evaluation candidates");
    for (rule, evaluated, applicability, role) in [
        (
            "pricing.ev_2025",
            false,
            "outside-validity",
            "outside-validity",
        ),
        ("pricing.de_standard", true, "applicable", "shadowed"),
    ] {
        let row = candidates
            .iter()
            .find(|row| row["ruleId"] == rule)
            .expect("pricing candidate");
        assert_eq!(row["evaluated"], evaluated, "{rule}");
        assert_eq!(row["applicability"], applicability, "{rule}");
        assert_eq!(row["role"], role, "{rule}");
    }
}

fn evaluate(suite: &mut Suite<'_>, set: &Path) -> Result<PathBuf> {
    let input = suite.write_input(
        "input-2026-ev.json",
        &json!({
            "effectiveAt":"2026-01-01T02:00:00+02:00",
            "executedAt":"2026-06-15T12:00:00Z",
            "subject":{
                "country":{"kind":"string","value":"DE"},
                "powertrain":{"kind":"string","value":"ev"},
                "customer_email":{"kind":"string","value":"buyer@example.org"}
            },
            "context":{"channel":{"kind":"string","value":"web"}}
        }),
        false,
    )?;
    let args = [
        OsStr::new("evaluate"),
        set.as_os_str(),
        OsStr::new("--input"),
        input.as_os_str(),
    ];
    let offset = suite.run("evaluation", 0, &args)?;
    assert_eq!(offset["timing"]["effectiveAt"], "2026-01-01T00:00:00Z");
    assert_eq!(offset["timing"]["executedAt"], "2026-06-15T12:00:00Z");
    assert_eq!(offset["resolution"]["status"], "winner");
    assert_eq!(offset["resolution"]["winnerRuleId"], "pricing.ev_2026");
    assert_eq!(
        offset["resolution"]["outcome"],
        json!({"kind":"money","value":{"amount":"360.00","currency":"EUR"}})
    );
    evaluated_candidates(&offset);

    let shifted = suite.run(
        "evaluation",
        0,
        &[
            &args[..],
            &[
                OsStr::new("--effective-at"),
                OsStr::new("2025-12-31T19:00:00-05:00"),
            ],
        ]
        .concat(),
    )?;
    assert_eq!(shifted["resolution"], offset["resolution"]);
    assert_eq!(shifted["candidates"], offset["candidates"]);

    let fault = suite.write_input("input-fault.json", &json!({
        "effectiveAt":"2026-06-01T00:00:00Z",
        "executedAt":"2026-06-15T12:00:00Z",
        "subject":{"country":{"kind":"string","value":"DE"},"powertrain":{"kind":"string","value":"ev"}},
        "context":{},
        "operationalFaults":{"pricing.ev_2026":"simulated pricing service timeout"}
    }), false)?;
    let failed = suite.run(
        "evaluation",
        1,
        &[args[0], args[1], args[2], fault.as_os_str()],
    )?;
    assert_eq!(failed["resolution"]["status"], "operational-error");
    assert_eq!(failed["resolution"]["winnerRuleId"], Value::Null);
    assert_eq!(failed["resolution"]["outcomePresent"], false);
    Ok(input)
}

fn redaction(projection: &Value) {
    let subject = projection["projectedFacts"]["subject"]
        .as_object()
        .expect("projected subject");
    assert!(!subject.contains_key("customer_email"));
    let omitted = projection["omittedFields"]
        .as_array()
        .expect("omitted fields");
    assert!(omitted.contains(&json!("subject.customer_email")));
}

fn snapshot_args<'a>(v1: &'a Path, input: &'a Path, output: &'a Path) -> Vec<&'a OsStr> {
    vec![
        OsStr::new("snapshot"),
        v1.as_os_str(),
        OsStr::new("--input"),
        input.as_os_str(),
        OsStr::new("--record-kind"),
        OsStr::new("invoice"),
        OsStr::new("--record-id"),
        OsStr::new("INV-2026-001"),
        OsStr::new("--output"),
        output.as_os_str(),
    ]
}

fn private_snapshot(suite: &mut Suite<'_>, v1: &Path, input: &Path) -> Result<()> {
    let path = suite.work.path().join("snap-private.json");
    let mut args = snapshot_args(v1, input, &path);
    args.extend([
        OsStr::new("--include-replay-material"),
        OsStr::new("--include-private-replay-material"),
    ]);
    let mut capture = |args: &[&OsStr], json: bool, code| -> Result<()> {
        let mut command = Command::new(&suite.binary);
        command.current_dir(suite.root);
        if json {
            command.arg("--json");
        }
        let output = capture_for(
            command.arg("temporal").args(args),
            2 * 1024 * 1024,
            Duration::from_secs(15),
        )?;
        suite.calls += 1;
        check_status(&output, &["temporal", "snapshot"], code)?;
        for stream in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains("buyer@example.org"));
        }
        Ok(())
    };
    capture(&args, false, 1)?;
    assert!(!path.exists());
    args.extend([
        OsStr::new("--retention-policy"),
        OsStr::new("private-invoice-fixture"),
    ]);
    capture(&args, true, 1)?;
    assert!(!path.exists());
    capture(&args, false, 0)?;
    let original = fs::read(&path)?;
    let snapshot: Value = serde_json::from_slice(&original)?;
    suite.schemas.validate("snapshot", &snapshot)?;
    let material = &snapshot["replayMaterial"];
    assert_eq!(material["completeness"], "complete");
    assert_eq!(
        material["frozenInputs"]["subject"]["customer_email"]["value"],
        "buyer@example.org"
    );
    assert!(snapshot["inputFactProjection"]["projectedFacts"]["subject"]
        .get("customer_email")
        .is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
    }
    capture(&args, false, 1)?;
    assert_eq!(fs::read(&path)?, original);
    let replay = suite.run(
        "replay",
        0,
        &[
            OsStr::new("replay"),
            v1.as_os_str(),
            OsStr::new("--snapshot"),
            path.as_os_str(),
        ],
    )?;
    assert_eq!(replay["status"], "reproduced");
    Ok(())
}

fn snapshots(suite: &mut Suite<'_>, input: &Path, v1: &Path, v2: &Path) -> Result<()> {
    let evidence = suite.work.path().join("snap-evidence.json");
    let mut args = snapshot_args(v1, input, &evidence);
    args.extend([OsStr::new("--association"), OsStr::new("issued-price")]);
    let captured = suite.run("snapshot", 0, &args)?;
    assert_eq!(captured["replayMaterial"], Value::Null);
    assert_eq!(captured["persistenceBoundary"]["atomicityRequired"], true);
    assert_eq!(
        captured["persistenceBoundary"]["canonicalModelUnmodified"],
        true
    );
    redaction(&captured["inputFactProjection"]);

    let verified = suite.run(
        "verify",
        0,
        &[OsStr::new("snapshot-verify"), evidence.as_os_str()],
    )?;
    assert_eq!(verified["valid"], true);
    assert_eq!(verified["hasCompleteReplayMaterial"], false);
    let replay = [
        OsStr::new("replay"),
        v1.as_os_str(),
        OsStr::new("--snapshot"),
    ];
    let missing = suite.run(
        "replay",
        1,
        &[replay[0], replay[1], replay[2], evidence.as_os_str()],
    )?;
    assert_eq!(missing["status"], "replay-material-missing");

    let partial = suite.work.path().join("snap-partial.json");
    let mut args = snapshot_args(v1, input, &partial);
    args.push(OsStr::new("--include-replay-material"));
    let captured = suite.run("snapshot", 0, &args)?;
    assert_eq!(captured["replayMaterial"]["completeness"], "partial");
    assert!(captured["replayMaterial"]["frozenInputs"]["subject"]
        .get("customer_email")
        .is_none());
    assert!(!captured.to_string().contains("buyer@example.org"));
    let missing = suite.run(
        "replay",
        1,
        &[replay[0], replay[1], replay[2], partial.as_os_str()],
    )?;
    assert_eq!(missing["status"], "replay-material-missing");
    let verified = suite.run(
        "verify",
        0,
        &[OsStr::new("snapshot-verify"), partial.as_os_str()],
    )?;
    assert_eq!(verified["hasCompleteReplayMaterial"], false);

    private_snapshot(suite, v1, input)?;
    let mut clean: Value = serde_json::from_slice(&fs::read(input)?)?;
    clean["subject"]
        .as_object_mut()
        .unwrap()
        .remove("customer_email")
        .unwrap();
    let clean_input = suite.write_input("input-clean.json", &clean, false)?;
    let full = suite.work.path().join("snap-replay.json");
    let mut args = snapshot_args(v1, &clean_input, &full);
    args.push(OsStr::new("--include-replay-material"));
    let captured = suite.run("snapshot", 0, &args)?;
    let reproduced = suite.run(
        "replay",
        0,
        &[replay[0], replay[1], replay[2], full.as_os_str()],
    )?;
    assert_eq!(reproduced["status"], "reproduced");
    assert_eq!(reproduced["decisionSetDigestMatch"], true);
    let mut revised: Value = serde_json::from_slice(&fs::read(v1)?)?;
    revised["implementationRevision"] = json!(format!(
        "{}-revised",
        revised["implementationRevision"].as_str().unwrap()
    ));
    let revised = suite.write_input("new-revision.json", &revised, false)?;
    let recalculated = suite.run(
        "replay",
        1,
        &[replay[0], revised.as_os_str(), replay[2], full.as_os_str()],
    )?;
    assert_eq!(recalculated["status"], "diverged");
    assert_eq!(recalculated["decisionSetDigestMatch"], false);
    assert_eq!(recalculated["outcomeMatched"], true);
    assert_eq!(recalculated["explanationMatched"], true);
    let diverged = suite.run(
        "replay",
        1,
        &[replay[0], v2.as_os_str(), replay[2], full.as_os_str()],
    )?;
    assert_eq!(diverged["status"], "diverged");
    assert_eq!(diverged["decisionSetDigestMatch"], false);
    assert_eq!(diverged["outcomeMatched"], false);

    let mut tampered = captured;
    tampered["decisionEvidence"]["resolution"]["reason"] =
        json!("Tampered invoice price explanation");
    let tampered = suite.write_input("snap-tampered.json", &tampered, true)?;
    let rejected = suite.run(
        "verify",
        1,
        &[OsStr::new("snapshot-verify"), tampered.as_os_str()],
    )?;
    assert_eq!(rejected["valid"], false);
    Ok(())
}

fn behavior(suite: &mut Suite<'_>, v1: &Path, v2: &Path) -> Result<()> {
    let corpus = suite.fixture("corpus");
    let diff = suite.run(
        "diff",
        0,
        &[
            OsStr::new("diff"),
            v1.as_os_str(),
            v2.as_os_str(),
            OsStr::new("--corpus"),
            corpus.as_os_str(),
        ],
    )?;
    assert_eq!(diff["structuralDiff"]["changed"], true);
    assert_eq!(
        diff["structuralDiff"]["rulesAdded"],
        json!(["pricing.fr_parity"])
    );
    assert_eq!(diff["behavioralDiff"]["verdict"], "behavior-changed");
    assert_eq!(diff["scopeAndLimits"]["testedCorpusOnly"], true);
    assert_eq!(diff["scopeAndLimits"]["universalEquivalenceClaimed"], false);
    let cases = diff["behavioralDiff"]["cases"]
        .as_array()
        .expect("behavior cases");
    for (id, classification) in [
        ("de-ev-2025-historical", "unchanged"),
        ("es-ice-2024-unaffected-fallback", "unchanged"),
        ("de-ev-2026-boundary-offset", "outcome-changed"),
        ("de-ice-2026-reason-only", "reason-changed-same-winner"),
        (
            "fr-ice-2026-winner-same-outcome",
            "winner-changed-same-outcome",
        ),
    ] {
        let case = cases
            .iter()
            .find(|case| case["caseId"] == id)
            .unwrap_or_else(|| panic!("missing case {id}"));
        assert_eq!(case["classification"], classification, "{id}");
        if id == "de-ev-2026-boundary-offset" {
            assert_eq!(case["counterexample"]["privacySafe"], true);
            redaction(&case["counterexample"]);
        }
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let mut resources = Vec::new();
    for &(name, file, fragment) in SCHEMAS {
        let mut resource = SchemaResource::read(
            root,
            name,
            &format!("temporal-decision-{file}.schema.v1.3.8.json"),
            None,
        )?;
        resource.fragment = fragment;
        resources.push(resource);
    }
    let schemas = Contracts::compile(resources)?;
    let mut first = read_json_at(root, &format!("{FIXTURES}/vehicle-pricing-v2026-1.json"))?;
    schemas.validate("set", &first)?;
    schemas.validate(
        "set",
        &read_json_at(root, &format!("{FIXTURES}/vehicle-pricing-v2026-2.json"))?,
    )?;
    first["unreviewedExtra"] = json!(true);
    schemas.rejects("set", &first);
    let mut suite = Suite {
        root,
        binary: checkout_binary()?,
        schemas,
        work: tempfile::Builder::new()
            .prefix("lekalo-temporal-")
            .tempdir()?,
        calls: 0,
    };
    let v1 = suite.fixture("v2026-1");
    let v2 = suite.fixture("v2026-2");
    validate(&mut suite, &v1)?;
    let input = evaluate(&mut suite, &v1)?;
    snapshots(&mut suite, &input, &v1, &v2)?;
    behavior(&mut suite, &v1, &v2)?;
    Ok(json!({"ok":true,"gate":"temporal-decisions","schemas":4,"cliCalls":suite.calls}))
}
