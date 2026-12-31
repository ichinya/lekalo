use super::probes::{diagnostic_detail, write_receipt, FOCUS, GATE};
use super::*;
use std::fmt::Write as _;
use std::io::Write as _;

const ENTITIES: &str = "lekalo/modules/planner/entities.yaml";
const SCENARIOS: &str = "lekalo/modules/planner/scenarios.yaml";
const IMPL: &str = "reports/implementation.json";
const FOCUS_RECEIPT: &str = "reports/receipts/focus-flow.json";

fn foreign_binding(project: &Project, symbol: &str, target: &str, alias: &str) -> Result<()> {
    let mut implementation = project.read(IMPL)?;
    let owner = edit(&mut implementation, "contracts", "symbol", symbol);
    edit_rows(owner, "targets").push(json!({"target": target, "kind": "foreign", "symbol": alias}));
    let bytes = serde_json::to_string_pretty(&implementation)? + "\n";
    project.write(IMPL, &bytes)?;
    project.evidence(|manifest| {
        edit(manifest, "families", "family", "implementation")["digest"] = json!(sha256(&bytes));
    })
}

fn report(gate: &Gate, project: &Project, args: &[&str]) -> Result<Value> {
    let report = gate.report(&project.root, args)?;
    gate.schemas.validate("report", &report)?;
    Ok(report)
}

fn denied(gate: &Gate, project: &Project, args: &[&str]) -> Result<Value> {
    let result: Value = serde_json::from_slice(&gate.run(&project.root, args, 3)?.stdout)?;
    let report = result["payload"]["portability"].clone();
    gate.schemas.validate("report", &report)?;
    Ok(report)
}

fn mapping_entry(
    id: &str,
    destination: &str,
    symbol: &str,
    capability: &str,
    vocabulary: &[&str],
) -> Value {
    json!({
        "id": id, "requirement": "behavior.hook", "capability": capability, "targetId": destination,
        "subject": symbol, "coverage": "full", "conditions": vocabulary,
        "definitionPins": [{"id": capability, "version": "0.2.16"}],
    })
}

fn bridges(gate: &Gate) -> Result<()> {
    let php_conditions = ["replacement-binding-declared", "php-84", "laravel-11"];
    let go_conditions = ["replacement-binding-declared", "go-122"];
    let schedule = "planner.schedule_calculate";
    let reading = "planner.count_focused";
    let ruby = "ruby-rails";
    for (id, destination, symbol, subject, capability, vocabulary) in [
        (
            "map.go-php-preconditions",
            GO,
            schedule,
            SCHEDULE,
            "runtime.async",
            &php_conditions[..],
        ),
        (
            "map.php-go-preconditions",
            PHP,
            schedule,
            SCHEDULE,
            "storage.returning",
            &go_conditions,
        ),
        (
            "map.ruby-nowhere-keyed",
            ruby,
            reading,
            READING,
            "runtime.async",
            &php_conditions,
        ),
    ] {
        let project = gate.scratch()?;
        if destination == ruby {
            let mut config = project.read(TARGETS)?;
            let mut fourth = find(&config, "targets", "targetId", PHP).clone();
            fourth["targetId"] = json!(ruby);
            edit_rows(&mut config, "targets").push(fourth);
            project.json(TARGETS, &config)?;
            foreign_binding(&project, reading, ruby, "planner.CountFocusedRuby")?;
        } else if destination == GO {
            foreign_binding(&project, schedule, GO, "planner.ScheduleCalculate")?;
        }
        project.evidence(|manifest| {
            edit_rows(manifest, "mappings").push(mapping_entry(
                id,
                destination,
                symbol,
                capability,
                vocabulary,
            ));
        })?;
        let args = scoped(destination, symbol);
        let output = report(gate, &project, &args)?;
        let row = subject_row(&output, subject, destination, "behavioral");
        if destination == PHP {
            assert_ne!(row["classification"], "supported-with-mapping");
        } else {
            assert_eq!(row["classification"], "unknown");
        }
        assert_eq!(row["reason"], "mapping-unqualified");
        assert_eq!(row["blocking"], true);
        if destination == GO {
            denied(gate, &project, &strict(&args))?;
        }
    }

    let args = scoped(PHP, "planner.focus_task");
    for proved in [false, true] {
        let project = gate.scratch()?;
        project.evidence(|manifest| {
            edit_rows(manifest, "operationalRequirements").push(json!({
                "subject": FOCUS, "requirement": "storage.transactions",
                "conditions": ["same-database-engine-family", "declared-isolation-level-at-least-required"],
                "definitionPins": [{"id": "storage.transactions", "version": "0.4.0"}],
            }));
            let policy = json!({"kind": "isolation", "value": "repeatable-read"});
            edit_rows(manifest, "storageRequired").push(json!({"subject": FOCUS, "policy": policy}));
            if proved {
                edit_rows(manifest, "storageOffered").push(json!({"targetId": PHP, "policy": policy}));
            }
        })?;
        let output = report(gate, &project, &args)?;
        let evidence = rows(find(&output, "subjects", "subject", FOCUS), "rows")
            .iter()
            .find(|row| {
                row["dimension"] == "operational"
                    && rows(row, "evidenceRefs").contains(&json!("storage.transactions"))
            })
            .expect("transaction evidence");
        if proved {
            assert_eq!(evidence["classification"], "portable");
            assert_eq!(evidence["reason"], "capability-declared");
        } else {
            assert_eq!(evidence["classification"], "unknown");
            assert_eq!(evidence["reason"], "precondition-unproved");
            assert_eq!(evidence["blocking"], true);
            gate.run(&project.root, &strict(&args), 3)?;
        }
    }
    Ok(())
}

fn gate_scoping(gate: &Gate) -> Result<()> {
    for (target, state) in [(PHP, "declared"), (GO, "executed")] {
        let project = gate.scratch()?;
        let filename = "reports/receipts/gate.json";
        let (_, receipt) = write_receipt(&project, "gate", GATE, target, "pass", filename)?;
        project.evidence(|manifest| {
            let gate = &mut manifest["gates"][0];
            gate["state"] = json!("executed");
            gate["targetId"] = json!(target);
            gate["receiptRef"] = json!(filename);
            gate["receiptDigest"] = json!(receipt);
        })?;
        let args = scoped(GO, "planner.focus_task");
        let output = if target == PHP {
            report(gate, &project, &args)?
        } else {
            gate.report(&project.root, &args)?
        };
        assert_eq!(find(&output, "affectedGates", "gate", GATE)["state"], state);
    }
    let project = gate.scratch()?;
    project.evidence(|manifest| manifest["gates"] = json!([]))?;
    let args = scoped(PHP, "planner.focus_task");
    let output = report(gate, &project, &args)?;
    assert!(diagnostic_detail(&output, "gate-coverage-unknown"));
    let row = find(
        &output["migrationSurface"],
        "rows",
        "reason",
        "gate-coverage-unknown",
    );
    assert_eq!(row["action"], "collect-evidence");
    assert!(rows(row, "evidenceNeeded").contains(&json!("gate-record")));
    assert_eq!(output["migrationSurface"]["complete"], false);
    gate.run(&project.root, &strict(&args), 3)?;
    Ok(())
}

fn bounded_lists(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    project.evidence(|manifest| {
        for index in 0..33 {
            edit_rows(manifest, "mappings").push(mapping_entry(
                &format!("map.reading-go-{index}"),
                GO,
                "planner.count_focused",
                "storage.returning",
                &["replacement-binding-declared", "go-122"],
            ));
        }
    })?;
    let output = report(gate, &project, &scoped(GO, "planner.count_focused"))?;
    let row = subject_row(&output, READING, GO, "behavioral");
    assert!(rows(row, "evidenceRefs").len() <= 32);
    assert!(diagnostic_detail(&output, "evidence-refs-clipped"));

    let project = gate.scratch()?;
    let mut config = project.read(TARGETS)?;
    let mut alias = find(&config, "targets", "targetId", GO).clone();
    let id = format!("{}x", "t".repeat(127));
    alias["targetId"] = json!(id);
    edit_rows(&mut config, "targets").push(alias);
    project.json(TARGETS, &config)?;
    project.evidence(|manifest| edit_rows(manifest, "operationalRequirements").push(json!({
        "subject": FOCUS, "requirement": format!("{}.b", "a".repeat(120)), "conditions": [], "definitionPins": [],
    })))?;
    let output = denied(gate, &project, &strict(&scoped(&id, "planner.focus_task")))?;
    assert!(rows(&output["migrationSurface"], "rows")
        .iter()
        .all(|row| row["id"].as_str().expect("plan id").len() <= 192));

    let project = gate.scratch()?;
    let mut entities = fs::read_to_string(project.root.join(ENTITIES))?;
    let mut fields = String::new();
    entities.push('\n');
    for index in 0..70 {
        let name = format!("r4dep{index:02}");
        writeln!(entities, "  - id: planner.{name}\n    kind: scalar\n    version: 1\n    description: \"R4 dependency {index}\"\n    base: string")?;
        writeln!(
            fields,
            "      - name: f{index}\n        type: \"planner.{name}\"\n        required: true"
        )?;
    }
    project.write(ENTITIES, entities)?;
    let commands = "lekalo/modules/planner/commands.yaml";
    let initial = fs::read_to_string(project.root.join(commands))?;
    project.write(commands, format!(
        "{initial}\n  - id: planner.r4_bulk_dependent\n    kind: command\n    version: 1\n    description: \"Wide dependency command\"\n    input:\n{fields}    effects:\n      - \"planner.create_task\"\n"
    ))?;
    let args = [
        "--json",
        "portability",
        "--to",
        GO,
        "--symbol",
        "planner.r4_bulk_dependent",
    ];
    let output = report(gate, &project, &args)?;
    let subject = find(
        &output,
        "subjects",
        "subject",
        "command:planner.r4_bulk_dependent",
    );
    assert!(rows(subject, "requirements").len() <= 64);
    assert!(diagnostic_detail(&output, "requirements-clipped"));

    let segment = "a".repeat(63);
    for (id, refuses) in [
        (format!("{segment}.{segment}.{segment}"), true),
        (format!("{segment}.{}", "b".repeat(63)), false),
    ] {
        let project = gate.scratch()?;
        let initial = fs::read_to_string(project.root.join(ENTITIES))?;
        project.write(ENTITIES, format!("{initial}\n  - id: {id}\n    kind: scalar\n    version: 1\n    description: \"R4 long identity\"\n    base: string\n"))?;
        let args = ["--json", "portability", "--to", GO, "--symbol", &id];
        if refuses {
            gate.refuses(&project.root, &args, 1, "subject-id-bound")?;
        } else {
            let output = report(gate, &project, &args)?;
            find(&output, "subjects", "subject", &format!("scalar:{id}"));
        }
    }
    Ok(())
}

fn diagnostic_budget(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    project.evidence(|manifest| {
        manifest["gates"] = json!([]);
        let digest = manifest["scenarios"][0]["receiptDigest"].clone();
        for index in 0..4200 {
            edit_rows(manifest, "scenarios").push(json!({
                "scenario": format!("planner.crowd-{index}"), "targetId": PHP, "state": "recorded-pass",
                "receiptRef": FOCUS_RECEIPT, "receiptDigest": digest,
            }));
        }
    })?;
    let args = scoped(PHP, "planner.focus_task");
    report(gate, &project, &args)?;
    let output = denied(gate, &project, &strict(&args))?;
    assert_eq!(output["migrationSurface"]["complete"], false);
    let diagnostics = rows(&output, "diagnostics");
    assert!(diagnostics.len() <= 4096);
    assert_eq!(
        diagnostics
            .iter()
            .filter(|row| row["detail"] == "receipt-unqualified")
            .count(),
        4088
    );
    assert_eq!(
        diagnostics.last().expect("clipping diagnostic")["detail"],
        "diagnostics-bound"
    );
    assert!(diagnostic_detail(&output, "gate-coverage-unknown"));
    Ok(())
}

fn path_bounds(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    let directory = "s".repeat(63);
    let reference = format!(
        "{directory}/{directory}/{directory}/{}.json",
        "t".repeat(55)
    );
    assert_eq!(reference.len(), 252);
    let fixture = gate
        .fixtures
        .join("../storage-engine-profile/valid/mysql-8.0.json");
    project.write(&reference, fs::read(fixture)?)?;
    let mut config = project.read(TARGETS)?;
    edit(&mut config, "targets", "targetId", PHP)["storageProfileRefs"] = json!([reference]);
    project.json(TARGETS, &config)?;
    let output = report(gate, &project, &scoped(PHP, "planner.focus_task"))?;
    let emitted = find(&output, "destinations", "targetId", PHP)["storageProfileRefs"][0]
        .as_str()
        .expect("verified storage profile reference");
    assert_eq!(emitted.len(), 324);
    assert!(regex::Regex::new(r"#sha256:[0-9a-f]{64}$")?.is_match(emitted));

    let project = gate.scratch()?;
    let directory = "d".repeat(60);
    let at = format!("{directory}/{directory}/{directory}/{directory}/targets.json");
    let over = format!("{directory}/{directory}/{directory}/{directory}d/targets.json");
    assert_eq!((at.len(), over.len()), (256, 257));
    let bytes = fs::read(project.root.join(TARGETS))?;
    for path in [&at, &over] {
        project.write(path, &bytes)?;
    }
    let output = report(
        gate,
        &project,
        &[
            "--json",
            "portability",
            "--targets",
            &at,
            "--to",
            PHP,
            "--symbol",
            "planner.focus_task",
        ],
    )?;
    let echoed = output["inputs"]["targetsConfig"]["path"]
        .as_str()
        .expect("targets selector path");
    assert_eq!(echoed, at);
    assert_eq!(echoed.len(), 256);
    gate.refuses(
        &project.root,
        &["--json", "portability", "--targets", &over],
        1,
        "targets-path-bound",
    )?;
    Ok(())
}

fn receipt_grammar(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    for (pointer, value) in [
        ("/profileRef/resolvedDigest", json!("not-a-digest")),
        ("/projectRef/projectId", json!("INVALID")),
        ("/projectRef/modelVersion", json!("m".repeat(33))),
        ("/projectRef/irDigest", json!("sha256:zz")),
    ] {
        copy_tree(&gate.project, &project.root)?;
        let mut receipt = project.read(FOCUS_RECEIPT)?;
        *receipt
            .pointer_mut(pointer)
            .ok_or("missing receipt provenance field")? = value;
        let path = "reports/receipts/bad-grammar.json";
        let bytes = serde_json::to_string_pretty(&receipt)? + "\n";
        project.write(path, &bytes)?;
        project.evidence(|manifest| {
            manifest["scenarios"][0]["receiptRef"] = json!(path);
            manifest["scenarios"][0]["receiptDigest"] = json!(sha256(&bytes));
        })?;
        gate.refuses(
            &project.root,
            &scoped(PHP, "planner.focus_task"),
            1,
            "receipt-shape",
        )?;
    }
    Ok(())
}

fn scenario(yaml: &mut String, id: &str) -> std::fmt::Result {
    writeln!(yaml,
        "  - id: {id}\n    kind: scenario\n    version: 1\n    description: \"Crowd coverage\"\n    summary: \"Crowd scenario covering planner.focus_task.\"\n    covers:\n      - \"planner.focus_task\""
    )
}

fn loaded_digest(gate: &Gate, project: &Project, key: &str, args: &[&str]) -> Result<String> {
    let out = gate.run_limit(&project.root, args, 0, 500_000_000)?;
    let stdout = std::str::from_utf8(&out.stdout)?;
    let prefix = format!("\"{key}\":");
    let (_, member) = stdout
        .split_once(&prefix)
        .ok_or("missing loaded model or IR member")?;
    let member = member
        .trim_end()
        .strip_suffix('}')
        .ok_or("invalid load response envelope")?;
    Ok(sha256(member))
}

fn repin(gate: &Gate, project: &Project) -> Result<Value> {
    let model = loaded_digest(gate, project, "model", &["--no-cache", "--json", "load"])?;
    let ir = loaded_digest(
        gate,
        project,
        "ir",
        &["--no-cache", "--json", "load", "--ir"],
    )?;
    let mut evidence = project.read(EVIDENCE)?;
    let mut implementation = project.read(IMPL)?;
    let ir = json!(ir);
    evidence["projectRef"]["irDigest"] = ir.clone();
    if let Some(reference) = implementation.get_mut("projectRef") {
        reference["irDigest"] = ir.clone();
    }
    implementation["modelRef"]["digest"] = json!(model);
    implementation["irRef"]["digest"] = ir.clone();
    let bytes = serde_json::to_string_pretty(&implementation)? + "\n";
    project.write(IMPL, &bytes)?;
    for record in edit_rows(&mut evidence, "scenarios") {
        if let Some(path) = record["receiptRef"]
            .as_str()
            .filter(|path| !path.is_empty())
        {
            let mut receipt = project.read(path)?;
            receipt["projectRef"]["irDigest"] = ir.clone();
            let bytes = serde_json::to_string_pretty(&receipt)? + "\n";
            project.write(path, &bytes)?;
            record["receiptDigest"] = json!(sha256(&bytes));
        }
    }
    edit(&mut evidence, "families", "family", "implementation")["digest"] = json!(sha256(&bytes));
    Ok(evidence)
}

fn coverage_budget(gate: &Gate) -> Result<()> {
    let project = gate.scratch()?;
    let mut planner_yaml = String::new();
    let header = "schema_version: \"0.2.16\"\ndefinitions:\n";
    let mut crowd_yaml = header.to_owned();
    let mut covered = Vec::new();
    let mut planner = Vec::new();
    for index in 0..5000 {
        let local = format!("planner.crowdp{index:05}");
        let crowd = format!("crowd.crowdn{index:05}");
        scenario(&mut planner_yaml, &local)?;
        scenario(&mut crowd_yaml, &crowd)?;
        planner.push(local);
        covered.push(crowd);
    }
    covered.extend(planner);
    fs::OpenOptions::new()
        .append(true)
        .open(project.root.join(SCENARIOS))?
        .write_all(planner_yaml.as_bytes())?;
    project.write("lekalo/modules/crowd/module.yaml", format!(
        "{header}  - id: crowd\n    kind: module\n    version: 1\n    description: \"Crowd flood module\"\n    imports:\n      - planner\n"
    ))?;
    project.write("lekalo/modules/crowd/scenarios.yaml", crowd_yaml)?;

    let mut evidence = repin(gate, &project)?;
    for (index, group) in covered.chunks(250).enumerate() {
        edit_rows(&mut evidence, "gates").push(json!({
            "gate": format!("planner.crowd-gate-{index:02}"), "scenarios": group,
            "state": "declared", "targetId": null, "receiptRef": null, "receiptDigest": null,
        }));
    }
    project.json(EVIDENCE, &evidence)?;
    let args = [
        "--no-cache",
        "--json",
        "portability",
        "--evidence",
        EVIDENCE,
        "--symbol",
        "planner.focus_task",
        "--to",
        PHP,
        "--check",
    ];
    let result: Value =
        serde_json::from_slice(&gate.run_limit(&project.root, &args, 0, 500_000_000)?.stdout)?;
    let control = &result["portability"];
    gate.schemas.validate("report", control)?;
    assert_eq!(control["migrationSurface"]["complete"], true);

    let mut uncovered = String::new();
    scenario(&mut uncovered, "planner.zzzuncovered")?;
    fs::OpenOptions::new()
        .append(true)
        .open(project.root.join(SCENARIOS))?
        .write_all(uncovered.as_bytes())?;
    let evidence = repin(gate, &project)?;
    project.json(EVIDENCE, &evidence)?;
    let result: Value =
        serde_json::from_slice(&gate.run_limit(&project.root, &args, 3, 500_000_000)?.stdout)?;
    let report = &result["payload"]["portability"];
    gate.schemas.validate("report", report)?;
    assert_eq!(report["migrationSurface"]["complete"], false);
    assert_eq!(rows(report, "affectedScenarios").len(), 10_000);
    assert_eq!(report["migrationSurface"]["affectedScenarios"], 10_002);
    assert!(!rows(report, "affectedScenarios")
        .iter()
        .any(|row| row["scenario"] == "planner.zzzuncovered"));
    assert!(diagnostic_detail(report, "affected-joins-clipped"));
    assert!(rows(report, "diagnostics")
        .iter()
        .any(|row| row["detail"] == "gate-coverage-unknown"
            && row["subject"] == "planner.zzzuncovered"));
    let collect = find(
        &report["migrationSurface"],
        "rows",
        "subject",
        "scenario:planner.zzzuncovered",
    );
    assert_eq!(collect["reason"], "gate-coverage-unknown");
    assert_eq!(collect["action"], "collect-evidence");
    Ok(())
}

pub(super) fn verify(gate: &Gate) -> Result<()> {
    bridges(gate)?;
    gate_scoping(gate)?;
    bounded_lists(gate)?;
    diagnostic_budget(gate)?;
    path_bounds(gate)?;
    receipt_grammar(gate)?;
    coverage_budget(gate)
}
