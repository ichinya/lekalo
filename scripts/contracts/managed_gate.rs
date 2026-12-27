use crate::managed_schemas::{Recipes, REGISTRY_PATH, REGISTRY_SCHEMA, VERSION};
use lekalo_contract_gates::diagnostic_registry::{
    entries, entries_mut, id, verify_live_union, Registry,
};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, managed_fixture, read_json_at, Contracts, Result,
    SchemaResource,
};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const FIXTURES: &str = "tests/fixtures/managed";
const OWNERSHIP: &str = "managed-ownership";
const COVERAGE: &str = "managed-coverage";
const REGISTRY: &str = "diagnostic-registry";
const MANAGED_CODES: &[(&str, &str)] = &[
    ("managed.artifact-coverage-incomplete", "LEK-MGD-007"),
    ("managed.capability-gap", "LEK-MGD-003"),
    ("managed.equivalence-failed", "LEK-MGD-008"),
    ("managed.equivalence-incomplete", "LEK-MGD-009"),
    ("managed.extension-unresolved", "LEK-MGD-005"),
    ("managed.generated-drift", "LEK-MGD-004"),
    ("managed.input-invalid", "LEK-MGD-001"),
    ("managed.ownership-denied", "LEK-MGD-012"),
    ("managed.plan-stale", "LEK-MGD-006"),
    ("managed.recovery-required", "LEK-MGD-011"),
    ("managed.rollback-refused", "LEK-MGD-010"),
    ("managed.version-unsupported", "LEK-MGD-002"),
];

fn require(condition: bool, detail: &str) -> Result<()> {
    if !condition {
        return Err(format!("managed contract gate: {detail}").into());
    }
    Ok(())
}

fn read(root: &Path, path: &str) -> Result<Value> {
    read_json_at(root, &format!("{FIXTURES}/{path}"))
}

fn refuse(schemas: &Contracts, name: &str, document: &Value) -> Result<()> {
    require(
        schemas.validate(name, document).is_err(),
        &format!("{name} admitted a hostile document"),
    )
}

fn schemas(root: &Path, recipes: &Recipes) -> Result<Contracts> {
    let mut schemas = Vec::new();
    for family in recipes.families().chain([REGISTRY]) {
        let filename = if family == REGISTRY {
            REGISTRY_SCHEMA.to_owned()
        } else {
            format!("{family}.schema.v{VERSION}.json")
        };
        schemas.push(SchemaResource::read(
            root,
            family,
            &filename,
            Some(format!("https://dev.lekalo/{filename}")),
        )?);
    }
    Contracts::compile(schemas)
}

fn registry_checks(
    root: &Path,
    schemas: &Contracts,
    recipes: &Recipes,
    registry: &Registry,
) -> Result<()> {
    registry.assert_admitted_family("managed.", MANAGED_CODES.len())?;
    registry.assert_family_codes("managed.", MANAGED_CODES);
    schemas.validate(REGISTRY, &registry.successor)?;

    let original = fs::read_to_string(root.join(REGISTRY_PATH))?;
    for remove in [true, false] {
        let mut hostile = registry.successor.clone();
        let entries = entries_mut(&mut hostile);
        let index = entries
            .iter()
            .position(|row| id(row) == "managed.plan-stale")
            .ok_or("missing managed.plan-stale")?;
        if remove {
            entries.remove(index);
        } else {
            entries[index]["default_message"] = json!("drift");
        }
        let repaired =
            serde_json::to_string_pretty(&recipes.registry(&registry.predecessor, &hostile)?)?
                + "\n";
        require(
            repaired != serde_json::to_string_pretty(&hostile)? + "\n",
            "managed rule drift passed byte parity",
        )?;
        require(
            repaired == original,
            "managed rule repair changed other registry bytes",
        )?;
    }
    Ok(())
}

fn wire_checks(root: &Path, schemas: &Contracts) -> Result<()> {
    for (schema, file) in [
        (OWNERSHIP, "planner/ownership.json"),
        (COVERAGE, "planner/coverage.json"),
        ("managed-generation-plan", "wire/valid/generation-plan.json"),
        (
            "managed-generation-record",
            "wire/valid/generation-record.json",
        ),
        ("managed-transaction", "wire/valid/managed-transaction.json"),
        ("managed-equivalence", "planner/equivalence.json"),
        (OWNERSHIP, "mixed/ownership.json"),
    ] {
        schemas.validate(schema, &read(root, file)?)?;
    }

    let ownership = read(root, "planner/ownership.json")?;
    let mut extra = ownership.clone();
    extra["extra"] = json!(true);
    refuse(schemas, OWNERSHIP, &extra)?;
    let mut bad_pin = ownership.clone();
    bad_pin["modules"][0]["targets"][0]["profileRef"]["digest"] = json!("sha256:zz");
    refuse(schemas, OWNERSHIP, &bad_pin)?;
    let mut coverage = read(root, "planner/coverage.json")?;
    coverage["complete"] = json!("yes");
    refuse(schemas, COVERAGE, &coverage)?;

    let mut inputs = ownership;
    inputs
        .as_object_mut()
        .ok_or("ownership document must be an object")?
        .shift_remove("inputs");
    schemas.validate(OWNERSHIP, &inputs)?;
    inputs["inputs"] = json!(["aa.yaml", "zz.yaml"]);
    schemas.validate(OWNERSHIP, &inputs)?;
    for hostile in [
        json!(["../outside"]),
        json!(["aa.yaml", "aa.yaml"]),
        json!("aa.yaml"),
    ] {
        inputs["inputs"] = hostile;
        refuse(schemas, OWNERSHIP, &inputs)?;
    }
    Ok(())
}

fn copy_fixture(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "apps" || name == ".lekalo" {
            continue;
        }
        let kind = entry.file_type()?;
        let output = target.join(name);
        if kind.is_dir() {
            copy_fixture(&entry.path(), &output)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), output)?;
        } else {
            return Err(format!(
                "unsupported managed fixture entry: {}",
                entry.path().display()
            )
            .into());
        }
    }
    Ok(())
}

struct Live<'a> {
    binary: &'a Path,
    registry: &'a Registry,
    services: &'a str,
}

impl Live<'_> {
    fn invoke(&self, project: &Path, command: &[&str], status: &str, code: i32) -> Result<Value> {
        let output = capture_for(
            Command::new(self.binary)
                .args(["--json", "managed"])
                .args(command)
                .arg("--project")
                .arg(project)
                .env("LEKALO_SERVICES", self.services)
                .current_dir(project),
            32 * 1024 * 1024,
            Duration::from_secs(60),
        )?;
        check_status(&output, command, code)?;
        let stdout = std::str::from_utf8(&output.stdout)?.trim();
        let document: Value = if stdout.is_empty() {
            serde_json::from_slice(&output.stderr)?
        } else {
            serde_json::from_str(stdout)?
        };
        require(
            document["status"] == status,
            &format!("expected managed status {status}"),
        )?;
        if status == "valid" {
            require(
                output.stderr.is_empty(),
                "valid managed response wrote stderr",
            )?;
        }
        if let Some(diagnostics) = document["diagnostics"].as_array() {
            for diagnostic in diagnostics {
                let rule = diagnostic["id"]
                    .as_str()
                    .ok_or("managed diagnostic lacks rule ID")?;
                if rule.starts_with("managed.") {
                    require(
                        diagnostic["registry_version"] == VERSION,
                        "managed diagnostic registry version",
                    )?;
                    require(
                        entries(&self.registry.successor)
                            .iter()
                            .any(|entry| id(entry) == rule && entry["code"] == diagnostic["code"]),
                        rule,
                    )?;
                }
            }
        }
        Ok(document)
    }

    fn refuse(
        &self,
        project: &Path,
        args: &[&str],
        status: &str,
        code: i32,
        rule: &str,
    ) -> Result<()> {
        let result = self.invoke(project, args, status, code)?;
        let reasons = result["reasonCodes"]
            .as_array()
            .ok_or("expected managed reason codes")?;
        require(reasons.iter().any(|cell| *cell == rule), rule)
    }

    fn wire(&self, fixtures: &Path) -> Result<()> {
        let project = fixtures.join("planner");
        let ownership = ["check", "--ownership", "ownership.json"];
        self.invoke(&project, &ownership, "valid", 0)?;
        let admitted = self.invoke(
            &project,
            &[&ownership[..], &["--coverage", "coverage.json"]].concat(),
            "valid",
            0,
        )?;
        require(
            admitted["managed"]["admitted"] == json!(["planner/node-typescript"]),
            "planner assignment was not admitted",
        )?;
        for (file, status, code, rule) in [
            (
                "../wire/invalid/partial-coverage.json",
                "unsupported",
                4,
                "managed.capability-gap",
            ),
            (
                "../wire/invalid/old-protocol-coverage.json",
                "unsupported-version",
                5,
                "managed.version-unsupported",
            ),
        ] {
            self.refuse(
                &project,
                &[&ownership[..], &["--coverage", file]].concat(),
                status,
                code,
                rule,
            )?;
        }
        self.refuse(
            &project,
            &[
                "apply",
                "--plan",
                "../wire/invalid/tampered-plan.json",
                "--coverage",
                "coverage.json",
                "--ownership",
                "ownership.json",
                "--confirm",
                "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            ],
            "invalid",
            1,
            "managed.input-invalid",
        )?;
        for file in [
            "../hostile/traversal-ownership.json",
            "../wire/invalid/overlap-ownership.json",
        ] {
            self.refuse(
                &project,
                &["check", "--ownership", file],
                "invalid",
                1,
                "managed.input-invalid",
            )?;
        }
        let view = self.invoke(&fixtures.join("mixed"), &ownership, "valid", 0)?;
        let rows = view["managed"]["assignments"]
            .as_array()
            .ok_or("missing mixed-mode assignments")?;
        require(
            rows.len() == 2
                && rows[0]["module"] == "billing"
                && rows[0]["mode"] == "observed"
                && rows[1]["module"] == "planner"
                && rows[1]["mode"] == "managed",
            "mixed ownership modes",
        )
    }
}

fn write_mutation(
    schemas: &Contracts,
    family: &str,
    project: &Path,
    name: &str,
    document: &Value,
) -> Result<()> {
    refuse(schemas, family, document)?;
    fs::write(
        project.join(name),
        serde_json::to_string_pretty(document)? + "\n",
    )?;
    Ok(())
}

fn parity(root: &Path, fixture: &Path, live: &Live<'_>, schemas: &Contracts) -> Result<()> {
    let planner = fixture.join("planner");
    let coverage = read(root, "planner/coverage.json")?;
    let mut omitted = coverage.clone();
    let requirement = omitted["requirements"][0]
        .as_object_mut()
        .ok_or("expected coverage requirement")?;
    requirement.shift_remove("projection");
    requirement.shift_remove("sample");
    let mut recipe = coverage.clone();
    recipe["recipe"]["digest"] = json!("not-a-digest");
    let mut adapter = coverage;
    adapter["adapter"]["packageDigest"] = json!("not-a-digest");
    for document in [omitted, recipe, adapter] {
        let name = "coverage-parity.json";
        write_mutation(schemas, COVERAGE, &planner, name, &document)?;
        live.refuse(
            &planner,
            &["check", "--ownership", "ownership.json", "--coverage", name],
            "invalid",
            1,
            "managed.input-invalid",
        )?;
    }

    let ownership = read(root, "planner/ownership.json")?;
    let mut bad_digest = ownership.clone();
    bad_digest["modules"][0]["targets"][0]["profileRef"]["digest"] = json!("not-a-digest");
    let mut bad_version = ownership;
    bad_version["modules"][0]["targets"][0]["implementationRef"]["version"] = json!("has space");
    for document in [bad_digest, bad_version] {
        let name = "ownership-parity.json";
        write_mutation(schemas, OWNERSHIP, &planner, name, &document)?;
        live.refuse(
            &planner,
            &["check", "--ownership", name],
            "invalid",
            1,
            "managed.input-invalid",
        )?;
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    let registry = Registry::load_at(root)?;
    let recipes = Recipes::load()?;
    require(
        recipes.generate(root, &registry, true)? == 8,
        "managed artifact inventory",
    )?;
    let schemas = schemas(root, &recipes)?;
    registry_checks(root, &schemas, &recipes, &registry)?;
    wire_checks(root, &schemas)?;
    let binary = checkout_binary()?;
    require(binary.is_file(), "binary-missing: build the debug CLI")?;
    let provider = managed_fixture::Provider::new()?;
    let live = Live {
        binary: &binary,
        registry: &registry,
        services: provider.services(),
    };
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-managed-contracts-")
        .tempdir()?;
    let fixtures = scratch.path().join("managed");
    copy_fixture(&root.join(FIXTURES), &fixtures)?;
    live.wire(&fixtures)?;
    parity(root, &fixtures, &live, &schemas)?;
    Ok(json!({
        "ok": true, "gate": "test-managed-contracts", "families": recipes.families().count(),
        "registryEntries": entries(&registry.successor).len(), "managedRules": MANAGED_CODES.len(),
    }))
}
