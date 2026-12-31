//! Admission controls for a reviewed backend, modified profiles and rejected evidence.
use super::*;

const SINGLE: &str = "scenarios/worklog.scenario.completion_without_worklog.scenario.json";

fn admit(host: &Host, fixture: &Path, profiles: &Path) -> Result<Value> {
    let out = host.cli(
        fixture,
        profiles,
        &[
            "pilot",
            "admit",
            path(&fixture.join("evidence/live.json"))?,
            path(&fixture.join("attachments/pilot.json"))?,
            "--profile",
            "strict",
            "--project",
            "model",
        ],
    )?;
    let (exit, doc) = receipt(&out)?;
    assert_eq!(
        exit, 4,
        "strict admission must retain the unsupported target"
    );
    Ok(doc)
}

fn refused(doc: &Value, reason: &str) -> Result<()> {
    assert_eq!(target(doc, "php")?["verdict"], "unsupported");
    assert!(
        rows(doc, "blockers")?.contains(&json!(reason)),
        "missing blocker: {reason}"
    );
    Ok(())
}

fn mutations(original: &Value) -> Result<Vec<(&'static str, Value)>> {
    let mut cases = Vec::new();
    for (name, key, value) in [
        ("missing-when", "when", None),
        ("missing-then", "then", None),
        ("empty-when", "when", Some(json!([]))),
        ("empty-then", "then", Some(json!([]))),
        (
            "version",
            "schemaVersion",
            Some(json!("lekalo/scenario-ir/v9.9.9")),
        ),
        ("rogue", "rogue", Some(json!(true))),
    ] {
        let mut doc = original.clone();
        if let Some(v) = value {
            doc[key] = v;
        } else {
            doc.as_object_mut()
                .ok_or("invalid scenario")?
                .shift_remove(key);
        }
        cases.push((name, doc));
    }
    let mut version = original.clone();
    version["modelRef"]["modelVersion"] = json!("9.9.9");
    cases.push(("ref-version", version));
    let mut shape = original.clone();
    shape["irRef"]["rogue"] = json!(true);
    cases.push(("ref-shape", shape));
    Ok(cases)
}

pub(super) fn verify(host: &Host) -> Result<Value> {
    let php = php()?;
    let journal = php_json(
        &php,
        &host.root,
        &host.root.join("tests/pilot/worklog-changelog-journal.php"),
        &[],
    )?;
    let mut cases = rows(&journal, "cases")?.to_vec();
    assert!(
        journal["ok"] == true && !cases.is_empty(),
        "journal controls did not run"
    );
    let lane = php_json(&php, &host.root, &host.fixture().join("php/run.php"), &[])?;
    let work = tempfile::tempdir()?;
    let temp = work.path();
    let fixture = temp.join("fixture");
    copy_fixture(&host.fixture(), &fixture)?;
    let cache = fixture.join("model/.lekalo");
    if cache.exists() {
        fs::remove_dir_all(cache)?;
    }
    let mut report = read(&fixture.join(EVIDENCE))?;
    pilot::bind_lane(&mut report, &lane)?;
    let report_path = fixture.join("evidence/live.json");
    write(&report_path, &report)?;
    let checked = || admit(host, &fixture, &host.profiles);
    assert_eq!(target(&checked()?, "php")?["verdict"], "pass");
    cases.push(json!("F2-reviewed-backend-control"));
    let profiles = temp.join("profiles");
    fs::create_dir(&profiles)?;
    let mut bytes = fs::read(host.profiles.join("worklog.json"))?;
    bytes.push(b' ');
    fs::write(profiles.join("worklog.json"), bytes)?;
    let untrusted = admit(host, &fixture, &profiles)?;
    assert!(rows(&untrusted, "blockers")?.contains(&json!("php:backend:provenance")));
    cases.push(json!("modified-profile-refused"));

    let schemas = crate::schema_names_at(
        &host.root,
        &[("scenario", "scenario-ir.schema.v0.2.16.json")],
    )?;
    let scenario = fixture.join(SINGLE);
    let bytes = fs::read(&scenario)?;
    let original = read(&scenario)?;
    schemas.validate("scenario", &original)?;
    for (name, doc) in mutations(&original)? {
        schemas.rejects("scenario", &doc);
        write(&scenario, &doc)?;
        refused(&checked()?, "php:execution:battery-scenario-invalid")?;
        cases.push(json!(format!("F5-{name}")));
    }
    fs::write(&scenario, bytes)?;
    assert_eq!(
        target(&checked()?, "php")?["verdict"],
        "pass",
        "corpus not restored"
    );

    // A convincing reply from an unreviewed program must never grant it eligibility.
    let script = fixture.join("php/run.php");
    let marker = fixture.join("php/printer-executed");
    fs::copy(
        host.root.join("tests/pilot/worklog-changelog-printer.php"),
        &script,
    )?;
    write(&fixture.join("php/captured.json"), &lane)?;
    let row = report["targets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["target"] == "php")
        .ok_or("missing php target")?;
    row["backend"]["digest"] = json!(sha256(fs::read(&script)?));
    write(&report_path, &report)?;
    let denied = checked()?;
    refused(&denied, "php:backend:provenance")?;
    refused(&denied, "php:execution:backend-untrusted")?;
    assert!(!marker.exists(), "admission launched the untrusted program");
    cases.push(json!("F2-battery-aware-fabricator-admission"));

    // Execute the test double explicitly to verify that this control is effective.
    let nonce = "fresh-regression-nonce";
    let battery = json!({"nonce":nonce,"corpus":[{"scenarioId":original["scenarioId"],"given":original["given"],
        "when":original["when"],"then":original["then"]}],
        "probe":{"entryId":format!("battery-probe-{nonce}"),"body":format!("battery probe body {nonce}")}});
    let input = temp.join("battery.json");
    write(&input, &battery)?;
    let answered = php_json(&php, &host.root, &script, &[path(&input)?])?;
    assert!(marker.is_file());
    assert_eq!(answered["battery"]["nonce"], nonce);
    assert_eq!(answered["battery"]["digest"], sha256(fs::read(input)?));
    assert_eq!(
        answered["probe"]["rows"][0]["draft_body"],
        battery["probe"]["body"]
    );
    cases.push(json!("F2-adaptive-printer-control"));

    let gate = temp.join("gate");
    copy_fixture(&fixture, &gate.join(FIXTURE))?;
    fs::create_dir_all(gate.join("contracts"))?;
    let file = Path::new("contracts").join(EVIDENCE_SCHEMA);
    fs::copy(host.root.join(&file), gate.join(&file))?;
    let result = execute(
        Command::new(env::current_exe()?)
            .current_dir(&gate)
            .env("LEKALO_BIN", &host.binary)
            .env("LEKALO_PHP", &php)
            .env("LEKALO_PILOT_PROFILES", &host.profiles)
            .args([
                "worklog-changelog-pilot",
                "--target",
                "php",
                "--profile",
                "strict",
                "--case",
                "all",
            ]),
    )?;
    check_status(&result, &["worklog-changelog-pilot"], 1)?;
    let stderr = std::str::from_utf8(&result.stderr)?;
    let verdict = serde_json::Deserializer::from_str(stderr)
        .into_iter::<Value>()
        .last()
        .ok_or("missing strict verdict")??;
    assert_eq!(
        verdict["reason"], "required-evidence-unsupported",
        "{stderr}"
    );
    assert_eq!(verdict["receiptVerdict"], "unsupported");
    cases.push(json!("F2-battery-aware-fabricator-full-strict-gate"));
    Ok(json!({"ok":true,"gate":"test-worklog-changelog-admission","cases":cases}))
}
