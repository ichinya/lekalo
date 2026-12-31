//! Compare the wire schemas and the CLI, including evidence from a copied fixture.
use super::*;
use lekalo_contract_gates::diagnostic_registry::{entries, id, verify_live_union, Registry};
use lekalo_contract_gates::Contracts;
use std::collections::BTreeSet;

const COMPOSITION_SCHEMA: &str = "worklog-changelog-pilot.schema.v0.8.0.json";
const REGISTRY_SCHEMA: &str = "diagnostic-registry.schema.v0.8.0.json";
const CONSUMED: [(&str, &str); 6] = [
    ("authorization", "model/lekalo/authorization.yaml"),
    (
        "transaction-concurrency",
        "attachments/transaction-concurrency.json",
    ),
    ("extended-effects", "attachments/extended-effects.json"),
    ("error-contract", "attachments/error-registry.json"),
    (
        "invariant-transition",
        "attachments/invariant-transition.json",
    ),
    ("requirements", "attachments/requirements.json"),
];

fn registry(root: &Path, schemas: &Contracts) -> Result<usize> {
    verify_live_union(root)?;
    let registry = Registry::load_at(root)?;
    schemas.validate("registry", &registry.successor)?;
    registry.assert_admitted_family("worklog-changelog.", 7)?;
    registry.assert_family_codes(
        "worklog-changelog.",
        &[
            ("worklog-changelog.approval-unbound", "LEK-WC-003"),
            ("worklog-changelog.effects-coupled", "LEK-WC-002"),
            ("worklog-changelog.evidence-incomplete", "LEK-WC-007"),
            ("worklog-changelog.input-invalid", "LEK-WC-001"),
            ("worklog-changelog.public-data-unsafe", "LEK-WC-005"),
            ("worklog-changelog.replay-scope-invalid", "LEK-WC-006"),
            ("worklog-changelog.snapshot-mutable", "LEK-WC-004"),
        ],
    );
    let prior = read(&root.join("contracts/diagnostic-registry.v0.6.4.json"))?;
    let ids: BTreeSet<_> = entries(&registry.predecessor).iter().map(id).collect();
    for row in entries(&prior) {
        assert!(ids.contains(id(row)), "predecessor lost: {}", id(row));
    }
    for row in entries(&registry.successor) {
        assert_eq!(row["message_id"], row["id"]);
        assert!(matches!(
            row["lifecycle"].as_str(),
            Some("active" | "reserved" | "retired")
        ));
        let mut names = BTreeSet::new();
        for f in rows(row, "data_fields")? {
            assert!(
                names.insert(field(f, "name")?),
                "duplicate data field: {}",
                id(row)
            );
        }
    }
    Ok(entries(&registry.successor).len())
}

pub(super) fn verify(host: &Host) -> Result<Value> {
    let root = &host.root;
    let base = host.fixture();
    let files = [COMPOSITION_SCHEMA, EVIDENCE_SCHEMA, REGISTRY_SCHEMA];
    let paths = files.map(|f| format!("contracts/{f}"));
    for (p, name) in paths.iter().zip(["pilot", "evidence"]) {
        assert_eq!(
            read(&root.join(p))?["$id"],
            format!("dev.lekalo.worklog-changelog-{name}.schema@0.8.0")
        );
    }
    let schema = read(&root.join(&paths[2]))?;
    assert_eq!(
        schema["properties"]["schema_version"]["const"],
        "lekalo/diagnostic-registry/v0.8.0"
    );
    assert_eq!(
        schema["properties"]["identity"]["const"],
        "dev.lekalo.diagnostic-registry@0.8.0"
    );
    let schemas = crate::schema_names_at(
        root,
        &[
            ("pilot", files[0]),
            ("evidence", files[1]),
            ("registry", files[2]),
        ],
    )?;
    let pilot = read(&root.join(PILOT))?;
    let evidence = read(&base.join(EVIDENCE))?;
    schemas.validate("pilot", &pilot)?;
    schemas.validate("evidence", &evidence)?;
    let count = registry(root, &schemas)?;
    let mut ids = vec![];
    for module in ["worklog", "changelog"] {
        let catalog = read(&base.join(format!("model/lekalo/modules/{module}/scenarios.yaml")))?;
        assert_eq!(catalog["schema_version"], "0.2.16");
        for def in rows(&catalog, "definitions")?
            .iter()
            .filter(|d| d["kind"] == "scenario")
        {
            ids.push(field(def, "id")?.to_owned());
        }
    }
    ids.sort();
    let docs = host.scenarios()?;
    assert!(
        ids.iter()
            .map(String::as_str)
            .eq(docs.iter().map(|d| d["scenarioId"].as_str().unwrap())),
        "catalog-document-parity"
    );
    let artifacts = [
        "attachments/pilot.json",
        EVIDENCE,
        ORACLE,
        "go/refusal.json",
        "php/port-manifest.json",
    ];
    let mut canonical = 0;
    for name in artifacts
        .into_iter()
        .chain(CONSUMED[1..].iter().map(|(_, p)| *p))
    {
        let p = base.join(name);
        assert_eq!(
            fs::read_to_string(&p)?,
            crate::canonical(&read(&p)?),
            "non-canonical-bytes: {name}"
        );
        canonical += 1;
    }
    let duplicate = fs::read_to_string(base.join("invalid/duplicate-key.json"))?;
    assert!(
        duplicate.matches("\"schemaVersion\"").count() > 1
            && serde_json::from_str::<Value>(&duplicate).is_ok()
            && unique_json::parse(&duplicate).is_err(),
        "duplicate-vector-missing"
    );
    let pins = host.pins()?;
    check_pins(&pilot, &pins)?;
    for doc in &docs {
        check_pins(doc, &pins)?;
    }
    host.run(&["validate", "--strict", "--project", MODEL])?;
    for command in ["validate", "trace"] {
        host.run(&[
            "requirements",
            command,
            "tests/fixtures/pilot/worklog-changelog/attachments/requirements.json",
            "--project",
            MODEL,
            "--no-cache",
        ])?;
    }
    for (family, file) in CONSUMED {
        let pin = rows(&pilot, "consumed")?
            .iter()
            .find(|r| r["family"] == family)
            .ok_or_else(|| format!("consumed-family-missing: {family}"))?;
        assert_eq!(
            pin["ref"]["digest"],
            sha256(fs::read(base.join(file))?),
            "consumed-pin-drift: {family}"
        );
    }
    differential(host, &schemas, &pilot, &evidence)?;
    oracle_controls(host, &schemas, &evidence)?;
    Ok(
        json!({"ok":true,"gate":"test-worklog-changelog-contracts","schemas":paths,"registryEntries":count,
     "pilotRules":7,"canonicalArtifacts":canonical,"catalogScenarios":ids.len(),"scenarioDocuments":docs.len(),
     "enginePins":"verified","fixtureParity":"verified"}),
    )
}

fn invalid(out: &Output, reason: &str) -> Result<()> {
    check_status(out, &["pilot", reason], 1)?;
    let error = unique_json::parse(std::str::from_utf8(&out.stderr)?)?;
    assert_eq!(
        error["diagnostics"][0]["data"]["detail"], reason,
        "unexpected refusal"
    );
    Ok(())
}

fn differential(host: &Host, schemas: &Contracts, pilot: &Value, evidence: &Value) -> Result<()> {
    let work = tempfile::tempdir()?;
    let attachments = work.path().join("attachments");
    copy_fixture(&host.fixture().join("attachments"), &attachments)?;
    let file = attachments.join("pilot.json");
    let validate = || {
        host.cli(
            &host.root,
            &host.profiles,
            &["pilot", "validate", path(&file)?, "--project", MODEL],
        )
    };
    let index = rows(pilot, "capabilityRequirements")?
        .iter()
        .position(|row| {
            row["operationRefs"]
                .as_array()
                .is_some_and(|ops| ops.contains(&json!("worklog.request_provider_comment")))
        })
        .ok_or("missing capability")?;
    let ops = format!("/capabilityRequirements/{index}/operationRefs");
    let duplicate = |a: &Value| json!([a[0], a[0]]);
    let identity = "/consumed/0/ref/identity";
    for (key, value, reason) in [
        (
            "/approvals/0/approvalId",
            json!("plain/nodot"),
            "approval-id",
        ),
        (
            "/correlations/0/correlationId",
            json!("a/b"),
            "correlation-id",
        ),
        (
            "/independentEffects/0/mustNotEnable",
            duplicate(&pilot["independentEffects"][0]["mustNotEnable"]),
            "independence-unique",
        ),
        (
            "/correlations/0/memberOperations",
            json!([
                "worklog.complete_task",
                "worklog.write_worklog",
                "worklog.complete_task"
            ]),
            "correlations-unique",
        ),
        (
            &ops,
            duplicate(&pilot["capabilityRequirements"][index]["operationRefs"]),
            "capability-operation-unique",
        ),
        (
            "/publicAllowlist/excluded",
            duplicate(&pilot["publicAllowlist"]["excluded"]),
            "allowlist-excluded-unique",
        ),
        (
            "/publicAllowlist/rendering/urlPolicy/schemes",
            json!(["https", "https"]),
            "url-scheme-unique",
        ),
        (
            identity,
            json!("dev.lekalo.invented@9.9.9"),
            "consumed-identity",
        ),
        (
            identity,
            json!("dev.lekalo.extended-effects@0.2.16"),
            "consumed-identity",
        ),
    ] {
        let mut altered = pilot.clone();
        let slot = altered.pointer_mut(key).ok_or("missing mutation field")?;
        assert_ne!(*slot, value, "ineffective mutation: {key}");
        let family_probe = key == identity && value == "dev.lekalo.extended-effects@0.2.16";
        *slot = value;
        // A well-formed identity from the wrong family is rejected by the semantic check.
        if !family_probe {
            schemas.rejects("pilot", &altered);
        }
        write(&file, &altered)?;
        invalid(&validate()?, reason)?;
    }
    let mut over = evidence.clone();
    let assertions = over["targets"][0]["assertions"]
        .as_array_mut()
        .ok_or("missing assertions")?;
    let status = assertions[0]["status"].clone();
    for i in 0..257 - assertions.len() {
        assertions.push(json!({"scenario":format!("worklog.scenario.pad.{i}"),"status":status}));
    }
    schemas.rejects("evidence", &over);
    let p = work.path().join("evidence-overbound.json");
    write(&p, &over)?;
    let out = host.cli(
        &host.root,
        &host.profiles,
        &[
            "pilot",
            "admit",
            path(&p)?,
            path(&host.root.join(PILOT))?,
            "--profile",
            "strict",
            "--project",
            MODEL,
        ],
    )?;
    invalid(&out, "assertions-bound")?;
    write(&file, pilot)?;
    check_status(&validate()?, &["pilot", "validate"], 0)
}

fn oracle_controls(host: &Host, schemas: &Contracts, evidence: &Value) -> Result<()> {
    let work = tempfile::tempdir()?;
    let fixture = work.path().join("fixture");
    copy_fixture(&host.fixture(), &fixture)?;
    let composition = fixture.join("attachments/pilot.json");
    let report = fixture.join(EVIDENCE);
    let (exit, control) = host.admit(&report, Path::new(PILOT), "strict")?;
    assert_eq!(exit, 4);
    assert_eq!(
        target(&control, "php")?["verdict"],
        "pass",
        "relative composition"
    );
    #[cfg(windows)]
    {
        let junction = work.path().join("fixture-junction");
        let output = execute(
            Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&fixture),
        )?;
        check_status(&output, &["mklink"], 0)?;
        let result = host.cli(
            &host.root,
            &host.profiles,
            &[
                "pilot",
                "validate",
                path(&junction.join("attachments/pilot.json"))?,
                "--project",
                MODEL,
            ],
        )?;
        assert!(
            matches!(result.status.code(), Some(1 | 3 | 4)),
            "junction validated"
        );
    }
    #[cfg(not(windows))]
    eprintln!(
        r#"{{"warning":"root-junction-leg-skipped","detail":"posix host has no junctions"}}"#
    );
    let file = fixture.join(ORACLE);
    let original = fs::read_to_string(&file)?;
    let duplicate = original.replacen(
        "\"identity\":",
        r#""identity":"dev.lekalo.invented@9.9.9","identity":"#,
        1,
    );
    assert_ne!(original, duplicate);
    fs::write(&file, duplicate)?;
    let (exit, denied) = host.admit(&report, &composition, "strict")?;
    assert_eq!(exit, 4);
    assert_ne!(
        target(&denied, "php")?["verdict"],
        "pass",
        "duplicate oracle identity"
    );
    let mut oracle = unique_json::parse(&original)?;
    let mut pruned = evidence.clone();
    for doc in [&mut oracle["expectedConsumers"], &mut pruned["consumers"]] {
        let list = doc.as_array_mut().ok_or("missing consumers")?;
        let n = list.len();
        list.retain(|row| {
            !row["consumer"]
                .as_str()
                .is_some_and(|s| s.starts_with("taskhub."))
        });
        assert!(list.len() < n, "no file witness removed");
    }
    write(&file, &oracle)?;
    let reduced = work.path().join("evidence-pruned.json");
    write(&reduced, &pruned)?;
    let (exit, denied) = host.admit(&reduced, &composition, "strict")?;
    assert_eq!(exit, 4);
    assert!(rows(&denied, "blockers")?.contains(&json!("consumers:oracle:file-witness")));
    // Check the scalar boundary with the file witnesses still missing, then
    // restore them and require a positive PHP control for the same note.
    for n in [2000, 2001] {
        let mut bounded = evidence.clone();
        bounded["targets"][0]["capabilities"][0]["note"] = json!("é".repeat(n));
        assert_eq!(schemas.validate("evidence", &bounded).is_ok(), n == 2000);
        let name = if n == 2000 {
            "evidence-unicode.json"
        } else {
            "evidence-unicode-over.json"
        };
        let p = work.path().join(name);
        write(&p, &bounded)?;
        let out = host.cli(
            &host.root,
            &host.profiles,
            &[
                "pilot",
                "admit",
                path(&p)?,
                path(&composition)?,
                "--profile",
                "strict",
                "--project",
                MODEL,
            ],
        )?;
        if n == 2000 {
            let (exit, result) = receipt(&out)?;
            assert_eq!(exit, 4);
            assert!(rows(&result, "blockers")?.contains(&json!("consumers:oracle:file-witness")));
            assert!(!String::from_utf8_lossy(&out.stdout).contains("note-text"));
        } else {
            invalid(&out, "note-text")?;
        }
    }
    fs::write(file, original)?;
    let (exit, accepted) = host.admit(
        &work.path().join("evidence-unicode.json"),
        &composition,
        "strict",
    )?;
    assert_eq!(exit, 4);
    assert_eq!(target(&accepted, "php")?["verdict"], "pass");
    Ok(())
}
