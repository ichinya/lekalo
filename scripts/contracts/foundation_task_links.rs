use crate::foundation_format::copy_fixture;
use lekalo_contract_gates::diagnostic_registry::{verify_live_union, Registry};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, snapshot_files, unique_json, Contracts, Result,
    SchemaResource,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const FIXTURES: &str = "tests/fixtures/task-external-links";
const PROJECT: &str = "tests/fixtures/task-external-links/project";
const ATTACHMENT: &str = "tests/fixtures/task-external-links/contracts/integration.json";
const EVIDENCE: &str = "tests/fixtures/task-external-links/evidence/mock-run.json";
const SUBJECT: &str = "tasklinks.task_external_link";
const SCHEMAS: &[(&str, &str)] = &[
    ("integration", "task-links-integration"),
    ("evidence", "task-links-evidence"),
    ("report", "task-links-report"),
    ("portability", "task-links-portability"),
    ("execution", "task-links-execution"),
    ("model", "model"),
    ("ir", "ir"),
    ("transactions", "transaction-concurrency"),
    ("extended", "extended-effects"),
    ("registry", "diagnostic-registry"),
];

fn compile(root: &Path) -> Result<Contracts> {
    let mut schemas = Vec::new();
    for &(name, family) in SCHEMAS {
        let file = format!("{family}.schema.v0.8.0.json");
        schemas.push(SchemaResource::read(root, name, &file, None)?);
    }
    for (name, fragment) in [
        ("relation", "#/$defs/relation"),
        ("uniqueConstraint", "#/$defs/uniqueConstraint"),
    ] {
        let mut resource = SchemaResource::read(root, name, "model.schema.v0.8.0.json", None)?;
        resource.fragment = fragment;
        schemas.push(resource);
    }
    Contracts::compile(schemas)
}

fn rule_registry(root: &Path, contracts: &Contracts) -> Result<()> {
    let registry = Registry::load_at(root)?;
    contracts.validate("registry", &registry.successor)?;
    let expected = [
        ("conflict-resolution-invalid", "005", "semantic"),
        ("decision-incomplete", "002", "security"),
        ("delivery-contract-invalid", "004", "semantic"),
        ("evidence-invalid", "008", "compatibility"),
        ("fanout-not-admitted", "003", "security"),
        ("history-or-ownership-violation", "006", "semantic"),
        ("relation-identity-invalid", "001", "model"),
        ("required-guarantee-unsupported", "007", "adapter"),
    ];
    registry.assert_admitted_family("tasklink.", expected.len())?;
    for (entry, (suffix, code, category)) in registry.family("tasklink.").iter().zip(expected) {
        let id = format!("tasklink.{suffix}");
        assert_eq!(entry["id"], id);
        assert_eq!(entry["code"], format!("LEK-TASKLINK-{code}"), "{id}");
        assert_eq!(entry["category"], category, "{id}");
        assert_eq!(entry["default_severity"], "error", "{id}");
        assert_eq!(entry["message_id"], id);
        assert_eq!(entry["lifecycle"], "active", "{id}");
    }
    Ok(())
}

fn model_grammar(contracts: &Contracts) -> Result<()> {
    let relation = |id: &str, target: &str, min: u8, max: Value| {
        json!({
            "id": id, "target": target, "localFields": ["id"], "targetFields": ["id"],
            "min": min, "max": max, "ownership": "local",
            "onDetach": "retain-history", "onDelete": "restrict"
        })
    };
    let constraint = |id: &str, field: &str| json!({"id": id, "fields": [field], "comparison": "exact-text", "scope": "é".repeat(128)});
    let mut pilot_relation = relation("tasklinks.rel.task_links", "planner.task", 1, json!(1));
    pilot_relation["localFields"] = json!(["task_id"]);
    pilot_relation["targetFields"] = json!(["task_id"]);
    contracts.validate("relation", &pilot_relation)?;
    for invalid in [
        "a!b".into(),
        "a/b".into(),
        "a_b".into(),
        format!("a.{}", "a".repeat(64)),
    ] {
        let mut mutation = pilot_relation.clone();
        mutation["id"] = json!(invalid);
        contracts.rejects("relation", &mutation);
    }

    contracts.validate(
        "relation",
        &relation("alpha.rel.thing", "alpha.right", 0, Value::Null),
    )?;
    for (id, target) in [
        ("alpha!rel!thing", "alpha.right"),
        ("alpha.rel.thing", "alpha/right"),
        (&format!("alpha.{}", "b".repeat(64)), "alpha.right"),
    ] {
        contracts.rejects("relation", &relation(id, target, 0, Value::Null));
    }
    contracts.validate(
        "relation",
        &relation(
            &format!("alpha.{}", "b".repeat(63)),
            "alpha.right",
            0,
            Value::Null,
        ),
    )?;

    for (id, field, null_scope) in [
        (
            "tasklinks.uq_external_identity",
            "external_id",
            "é".repeat(128),
        ),
        ("alpha.uq.thing", "id", "alpha-record-id".to_owned()),
    ] {
        let valid = constraint(id, field);
        contracts.validate("uniqueConstraint", &valid)?;
        let mut long = valid.clone();
        long["scope"] = json!("é".repeat(129));
        contracts.rejects("uniqueConstraint", &long);
        let mut explicit_null = valid;
        explicit_null["scope"] = json!(null_scope);
        explicit_null["normalizationRef"] = Value::Null;
        contracts.rejects("uniqueConstraint", &explicit_null);
    }
    Ok(())
}

fn shape_controls(contracts: &Contracts, integration: &Value, evidence: &Value) -> Result<()> {
    contracts.validate("integration", integration)?;
    contracts.validate("evidence", evidence)?;
    for (pointer, value) in [
        (
            "/identity",
            json!("dev.lekalo.task-links-integration@0.7.0"),
        ),
        (
            "/schemaVersion",
            json!("lekalo/task-links-integration/v0.7.0"),
        ),
        ("/attachmentRevision", json!("sha256:xyz")),
        ("/relations/0/onDelete", json!("cascade-external-delete")),
        ("/deliveryRules/networkInsideTransaction", json!(true)),
        ("/deliveryRules/externalDeleteImplicit", json!(true)),
    ] {
        let mut invalid = integration.clone();
        *invalid
            .pointer_mut(pointer)
            .ok_or_else(|| format!("Missing mutation field {pointer}"))? = value;
        contracts.rejects("integration", &invalid);
    }
    let mut unknown = integration.clone();
    unknown["phantom"] = json!(true);
    contracts.rejects("integration", &unknown);
    let mut wrong_origin = evidence.clone();
    wrong_origin["origin"] = json!("live-provider");
    contracts.rejects("evidence", &wrong_origin);
    Ok(())
}

struct Suite<'a> {
    root: &'a Path,
    binary: PathBuf,
    contracts: &'a Contracts,
}

impl Suite<'_> {
    fn run(&self, expected: i32, args: &[&str]) -> Result<Value> {
        let output = capture_for(
            Command::new(&self.binary)
                .current_dir(self.root)
                .args(["--no-cache", "--json"])
                .args(args),
            1024 * 1024,
            Duration::from_secs(120),
        )?;
        check_status(&output, args, expected)?;
        let bytes = if expected == 0 {
            output.stdout
        } else {
            output.stderr
        };
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn validate(&self, expected: i32, attachment: &str) -> Result<Value> {
        self.run(
            expected,
            &[
                "task-links",
                "validate",
                attachment,
                "--project",
                PROJECT,
                "--profile",
                "strict",
            ],
        )
    }

    fn inspect(&self, expected: i32, attachment: &str, evidence: Option<&str>) -> Result<Value> {
        let mut args = vec![
            "task-links",
            "inspect",
            SUBJECT,
            "--project",
            PROJECT,
            "--attachment",
            attachment,
        ];
        if let Some(evidence) = evidence {
            args.extend(["--evidence", evidence]);
        }
        self.run(expected, &args)
    }

    fn portability(
        &self,
        expected: i32,
        attachment: &str,
        evidence: bool,
        profile: &str,
    ) -> Result<Value> {
        let mut args = vec![
            "task-links",
            "portability",
            attachment,
            "--project",
            PROJECT,
            "--from-profile",
            "tests/fixtures/task-external-links/profiles/laravel.json",
            "--to-profile",
            "tests/fixtures/task-external-links/profiles/node.json",
        ];
        if evidence {
            args.extend(["--evidence", EVIDENCE]);
        }
        args.extend(["--profile", profile]);
        self.run(expected, &args)
    }
}

fn model_loader(suite: &Suite<'_>) -> Result<()> {
    const ENTITIES: &str = "lekalo/modules/tasklinks/entities.yaml";
    let target = suite.root.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("tasklinks-model-parity-")
        .tempdir_in(target)?;
    let original =
        fs::read_to_string(suite.root.join(PROJECT).join(ENTITIES))?.replace("\r\n", "\n");
    let scope_prefix = "        scope: ";
    let scope = original
        .lines()
        .find(|line| line.starts_with(scope_prefix))
        .ok_or("Missing constraint scope")?;
    let id = "id: \"tasklinks.rel.task_links\"";
    let comparison = "        comparison: exact-text";
    let cases = [
        (
            "separator",
            original.replacen(id, "id: \"tasklinks!rel!task_links\"", 1),
            1,
        ),
        (
            "long-segment",
            original.replacen(id, &format!("id: \"a.{}\"", "a".repeat(64)), 1),
            1,
        ),
        (
            "explicit-null",
            original.replacen(
                comparison,
                &format!("{comparison}\n        normalizationRef: null"),
                1,
            ),
            1,
        ),
        (
            "unicode-128",
            original.replacen(scope, &format!("{scope_prefix}\"{}\"", "é".repeat(128)), 1),
            0,
        ),
        (
            "unicode-129",
            original.replacen(scope, &format!("{scope_prefix}\"{}\"", "é".repeat(129)), 1),
            1,
        ),
    ];
    for (name, mutated, expected) in cases {
        assert_ne!(original, mutated, "{name}: model mutation was a no-op");
        let project = scratch.path().join(name);
        copy_fixture(&suite.root.join(PROJECT), &project)?;
        fs::write(project.join(ENTITIES), mutated)?;
        let project = project
            .strip_prefix(suite.root)?
            .to_str()
            .ok_or("Invalid project path")?
            .replace('\\', "/");
        let loaded = suite.run(expected, &["load", "--project", &project, "--ir"])?;
        if expected == 0 {
            suite.contracts.validate("ir", &loaded["ir"])?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Matrix {
    pairs: Vec<Trigger>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trigger {
    rule: String,
    code: String,
    trigger: String,
    command: String,
    detail_tag: String,
}

fn mutation_matrix(suite: &Suite<'_>, matrix: &Value) -> Result<usize> {
    let Matrix { pairs } = serde_json::from_value(matrix.clone())?;
    for pair in &pairs {
        let path = format!("{FIXTURES}/{}", pair.trigger);
        let envelope = match pair.command.as_str() {
            "inspect" => suite.inspect(1, ATTACHMENT, Some(&path))?,
            "validate" => suite.validate(1, &path)?,
            // The profile-polarity tests exercise this rule below.
            "portability-strict" => continue,
            other => return Err(format!("Unknown Task Links trigger command {other}").into()),
        };
        let diagnostic = &envelope["diagnostics"][0];
        assert_eq!(envelope["reasonCodes"][0], pair.rule, "{path}");
        assert_eq!(diagnostic["data"]["detail"], pair.detail_tag, "{path}");
        if pair.command == "validate" {
            assert_eq!(envelope["status"], "invalid", "{path}");
            assert_eq!(diagnostic["code"], pair.code, "{path}");
            assert_eq!(diagnostic["registry_version"], "0.8.0", "{path}");
            suite.validate(0, ATTACHMENT)?;
        }
    }
    Ok(pairs.len())
}

fn live(suite: &Suite<'_>, matrix: &Value) -> Result<usize> {
    let report = suite.validate(0, ATTACHMENT)?;
    let task_links = &report["taskLinks"];
    assert_eq!(report["status"], "valid");
    assert_eq!(task_links["checks"]["relationsChecked"], 3);
    assert_eq!(
        task_links["schemaVersion"],
        "lekalo/task-links-report/v0.8.0"
    );
    assert_eq!(task_links["identity"], "dev.lekalo.task-links-report@0.8.0");

    model_loader(suite)?;
    let executed = suite.run(
        0,
        &["task-links", "execute", ATTACHMENT, "--project", PROJECT],
    )?;
    suite
        .contracts
        .validate("execution", &executed["taskLinks"])?;
    let loaded = suite.run(0, &["load", "--project", PROJECT, "--ir"])?;
    suite.contracts.validate("ir", &loaded["ir"])?;

    let inspected = suite.inspect(0, ATTACHMENT, Some(EVIDENCE))?;
    let relations = inspected["taskLinks"]["relations"]
        .as_array()
        .ok_or("Missing inspected relations")?;
    for (id, cardinality) in [
        ("tasklinks.rel.task_links", "1..1"),
        ("tasklinks.rel.task_owns_links", "0..N"),
    ] {
        assert!(
            relations
                .iter()
                .any(|row| row["id"] == id && row["cardinality"] == cardinality),
            "Missing {id} ({cardinality})"
        );
    }
    assert_eq!(inspected["taskLinks"]["evidence"]["origin"], "mock");

    let trigger_pairs = mutation_matrix(suite, matrix)?;
    let unsupported = json!("tasklink.required-guarantee-unsupported");
    let strict = suite.portability(1, ATTACHMENT, false, "strict")?;
    let permissive = suite.portability(0, ATTACHMENT, true, "permissive")?;
    for envelope in [&strict, &permissive] {
        assert!(envelope["reasonCodes"]
            .as_array()
            .is_some_and(|codes| codes.contains(&unsupported)));
    }
    assert_eq!(permissive["status"], "valid");

    let stale = suite.inspect(
        1,
        ATTACHMENT,
        Some("tests/fixtures/task-external-links/invalid/evidence-stale.json"),
    )?;
    assert_eq!(stale["reasonCodes"][0], "tasklink.evidence-invalid");
    let inspect_off = suite.inspect(
        1,
        "tests/fixtures/task-external-links/invalid/contrib-inspect-off.json",
        None,
    )?;
    let impact_off = suite.portability(
        1,
        "tests/fixtures/task-external-links/invalid/contrib-impact-off.json",
        false,
        "permissive",
    )?;
    for refusal in [&inspect_off, &impact_off] {
        assert_eq!(
            refusal["diagnostics"][0]["data"]["detail"],
            "contribution-disabled"
        );
    }

    let portable = suite.portability(0, ATTACHMENT, true, "permissive")?;
    suite
        .contracts
        .validate("portability", &portable["taskLinks"])?;
    let validated = suite.validate(0, ATTACHMENT)?;
    suite
        .contracts
        .validate("report", &validated["taskLinks"])?;
    Ok(trigger_pairs)
}

pub fn verify(root: &Path, schema_only: bool) -> Result<Value> {
    verify_live_union(root)?;
    let contracts = compile(root)?;
    rule_registry(root, &contracts)?;
    let files = snapshot_files(&root.join(FIXTURES))?;
    let mut documents = std::collections::BTreeMap::new();
    for (path, bytes) in &files {
        if path.extension().is_some_and(|ext| ext == "json") {
            let path = path
                .to_str()
                .ok_or("Invalid fixture path")?
                .replace('\\', "/");
            let value = unique_json::parse(std::str::from_utf8(bytes)?)
                .map_err(|error| format!("{FIXTURES}/{path}: {error}"))?;
            documents.insert(path, value);
        }
    }
    shape_controls(
        &contracts,
        &documents["contracts/integration.json"],
        &documents["evidence/mock-run.json"],
    )?;
    contracts.validate(
        "transactions",
        &documents["contracts/transaction-concurrency.json"],
    )?;
    contracts.validate("extended", &documents["contracts/extended-effects.json"])?;
    model_grammar(&contracts)?;

    for slug in [
        "two_providers",
        "duplicate_import",
        "identity_collision",
        "attributed_inbound",
        "decision_matrix",
        "partial_delivery",
        "stale_conflict",
        "detach_history",
        "retry_echo_crash",
        "secret_canary",
    ] {
        let path = format!("scenarios/{slug}.json");
        let scenario = documents
            .get(&path)
            .ok_or_else(|| format!("Missing {path}"))?;
        assert_eq!(scenario["scenarioId"], format!("tasklinks.scenario.{slug}"));
        assert_eq!(scenario["origin"], "mock", "{slug}");
        assert!(
            scenario["expects"]
                .as_array()
                .is_some_and(|expects| !expects.is_empty()),
            "{slug}: scenario expects are empty"
        );
    }
    let trigger_pairs = if schema_only {
        0
    } else {
        let binary = checkout_binary()?;
        if !binary.is_file() {
            return Err(
                "binary-missing: build the workspace first: cargo build --workspace --locked"
                    .into(),
            );
        }
        live(
            &Suite {
                root,
                binary,
                contracts: &contracts,
            },
            &documents["invalid/expect.json"],
        )?
    };
    Ok(json!({
        "ok": true, "gate": "task-links-contracts", "schemaOnly": schema_only,
        "schemasValidated": SCHEMAS.len(), "jsonFilesScanned": documents.len(),
        "triggerPairs": trigger_pairs,
    }))
}
