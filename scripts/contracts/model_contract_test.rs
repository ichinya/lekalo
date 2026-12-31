use crate::{foundation_model, model_shape, structure_contract_test};
use lekalo_contract_gates::{capture_for, read_json_at, snapshot_files, Contracts, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

#[path = "model_contract_meta.rs"]
mod meta;
#[path = "model_contract_mutations.rs"]
mod mutations;

const BASE: &str = "tests/fixtures/model/valid-planner";
const CURRENT: &str = "tests/fixtures/model-v1/valid-planner";
const PROJECT: &str = "lekalo/project.yaml";
const MODULE: &str = "lekalo/modules/planner";

struct Suite<'a> {
    repo: &'a Path,
    scratch: tempfile::TempDir,
    schemas: Contracts,
    calls: usize,
}

impl Suite<'_> {
    fn run(&mut self, args: &[&OsStr], ambient: bool) -> Result<Output> {
        let mut command = Command::new(std::env::current_exe()?);
        command.current_dir(self.repo).arg("model").args(args);
        if ambient {
            command.env(
                "NODE_OPTIONS",
                "--require ./lekalo-ambient-node-options-probe.mjs",
            );
        }
        let output = capture_for(&mut command, 4 * 1024 * 1024, Duration::from_secs(30))?;
        self.calls += 1;
        Ok(output)
    }

    fn simple(&mut self, args: &[&str]) -> Result<Output> {
        self.run(&args.iter().map(OsStr::new).collect::<Vec<_>>(), false)
    }

    fn check(&mut self, project: &Path) -> Result<Output> {
        self.run(&[OsStr::new("--project"), project.as_os_str()], false)
    }

    fn fixture(&self, source: &str, name: &str) -> Result<PathBuf> {
        let output = self.scratch.path().join(name);
        for (logical, bytes) in snapshot_files(&self.repo.join(source))? {
            let file = output.join(logical);
            fs::create_dir_all(file.parent().expect("Model fixture parent"))?;
            fs::write(file, bytes)?;
        }
        Ok(output)
    }

    fn schema(&self, logical: &str, value: &Value, valid: bool) -> Result<()> {
        let filename = Path::new(logical)
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or("schema document kind")?;
        let specialized = self.schemas.validate(filename, value).is_ok();
        let umbrella = self.schemas.validate("model", value).is_ok();
        assert_eq!(
            specialized && umbrella,
            valid,
            "schema classification of {logical}"
        );
        Ok(())
    }
}

fn emit(file: &Path, document: &Value) -> Result<()> {
    fs::write(file, format!("{document}\n"))?;
    Ok(())
}

fn result(output: &Output, status: &str, first_reason: Option<&str>) -> Result<Value> {
    structure_contract_test::outcome(output, status, first_reason)
}

fn exact(output: &Output, status: &str, reasons: &[&str]) -> Result<()> {
    let doc = result(output, status, reasons.first().copied())?;
    let expected = json!({"status":status,"reasonCodes":reasons});
    assert_eq!(doc, expected);
    let stream = if status == "denied" {
        &output.stdout
    } else {
        &output.stderr
    };
    assert_eq!(
        stream,
        &(serde_json::to_string_pretty(&expected)? + "\n").into_bytes(),
        "non-canonical failure envelope"
    );
    Ok(())
}

fn same(first: Output, second: Output) {
    assert_eq!(
        (first.status, first.stdout, first.stderr),
        (second.status, second.stdout, second.stderr)
    );
}

fn fixtures(suite: &mut Suite<'_>, manifest: &foundation_model::Manifest) -> Result<usize> {
    let conformance = json!({
        "status":"valid","fixtures":{"valid":1,"invalid":12},
        "versionedFixtures":{"0.2.16":{"valid":11,"invalid":36}},
    });
    assert_eq!(result(&suite.simple(&[])?, "valid", None)?, conformance);
    let mut registry = 0;
    for (index, set) in manifest.fixture_sets.iter().enumerate() {
        if index == 1 {
            assert_eq!(result(&suite.simple(&[])?, "valid", None)?, conformance);
        }
        let base = suite.repo.join(&set.fixtures);
        let directories = foundation_model::fixtures(&base)?;
        set.check(&directories)?;
        for name in directories {
            let selector = format!("{}/{}", set.fixtures, name);
            let command = ["--project", &selector];
            let output = suite.simple(&command)?;
            if name.starts_with("valid-") {
                let report = result(&output, "valid", None)?;
                assert_eq!(report["schemaVersion"], "0.2.16");
                let symbols = report["symbols"]
                    .as_array()
                    .expect("canonical Model symbols");
                assert!(symbols
                    .iter()
                    .map(|symbol| symbol.as_str().expect("symbol"))
                    .is_sorted());
                if index == 0 && name == "valid-planner" {
                    let kinds: BTreeSet<_> = report["kinds"]
                        .as_object()
                        .expect("model kind counts")
                        .keys()
                        .map(String::as_str)
                        .collect();
                    let expected: BTreeSet<_> = model_shape::FILE_KINDS
                        .iter()
                        .flat_map(|(_, kinds)| kinds.iter().copied())
                        .collect();
                    assert_eq!(kinds, expected);
                }
                if name == "valid-module-move" {
                    assert_eq!(report["modules"], json!(["planner"]));
                }
                if name == "valid-target-canonical-key" {
                    assert!(symbols.contains(&json!("planner.target_binding.node")));
                }
            } else {
                let expect = read_json_at(&base.join(&name), "expect.json")?;
                let reason = expect["reasonCodes"][0]
                    .as_str()
                    .ok_or("Model fixture reason")?;
                result(&output, "invalid", Some(reason))?;
                if index == 1
                    && ["alias", "rename", "registry", "tombstone"]
                        .iter()
                        .any(|token| name.contains(token))
                {
                    registry += 1;
                }
            }
            if index == 1 {
                same(output, suite.simple(&command)?);
            }
        }
    }
    Ok(registry)
}

fn cli(suite: &mut Suite<'_>) -> Result<()> {
    result(
        &suite.simple(&["--project", "tests/fixtures/model/does-not-exist"])?,
        "invalid",
        Some("model.structure-invalid"),
    )?;
    for args in [
        &["--wat"][..],
        &["--project"],
        &["--project", "--project"],
        &["--project", BASE, "--project", BASE],
        &["--SECRET_SOURCE_PAYLOAD"],
        &["--C:\\Users\\operator\\secret.key"],
        &["--\\\\?\\UNC\\host\\share\\secret.key"],
        &["--planner.focüs🙂"],
        &["--\u{7}\u{1b}[31m"],
        &["--wat", "SECRET_SOURCE_PAYLOAD"],
        &[
            "--check-id",
            "planner.focus",
            "--check-id",
            "C:\\secret\\path",
        ],
        &["--SECRET_SOURCE_PAYLOAD"],
    ] {
        exact(&suite.simple(args)?, "invalid", &["model.usage"])?;
    }
    let baseline = suite.simple(&["--project", BASE])?;
    let copy = suite.simple(&["--project", BASE])?;
    assert_eq!(
        (&baseline.status, &baseline.stdout, &baseline.stderr),
        (&copy.status, &copy.stdout, &copy.stderr)
    );
    let poisoned = suite.run(&[OsStr::new("--project"), OsStr::new(BASE)], true)?;
    same(poisoned, baseline);
    Ok(())
}

fn ids(suite: &mut Suite<'_>, contract: &Value) -> Result<usize> {
    let before = suite.calls;
    let tokens = contract["kindNamespaces"]["tokens"]
        .as_array()
        .ok_or("semantic namespace tokens")?;
    let plain = format!("{}.{}", "a".repeat(63), "z".repeat(63));
    let contextual = format!("{}.target_binding.{}", "a".repeat(63), "z".repeat(63));
    assert_eq!(plain.len(), 127);
    assert_eq!(contextual.len(), 142);
    let valid = ["planner.focus_task".to_owned()]
        .into_iter()
        .chain(
            tokens
                .iter()
                .map(|token| format!("planner.{}.item", token.as_str().expect("namespace token"))),
        )
        .chain([contextual, plain]);
    for id in valid {
        let document = result(&suite.simple(&["--check-id", &id])?, "valid", None)?;
        assert_eq!(document["semanticId"], id);
        assert_eq!(document["canonicalKey"], id);
    }
    let ceiling = format!("{}.{}.{}", "a".repeat(63), "b".repeat(63), "c".repeat(63));
    let overflow = format!("{}.target_binding.{}", "a".repeat(63), "z".repeat(64));
    let too_long = format!("planner.{}", "a".repeat(64));
    assert_eq!(ceiling.len(), 191);
    assert_eq!(overflow.len(), 143);
    for (id, reason) in [
        (ceiling.as_str(), "semantic-id.kind-namespace"),
        (overflow.as_str(), "semantic-id.grammar"),
        ("Planner.focus", "semantic-id.grammar"),
        ("planner.focus-task", "semantic-id.grammar"),
        ("planner.focús", "semantic-id.grammar"),
        ("planner.focus task", "semantic-id.grammar"),
        ("planner/focus", "semantic-id.grammar"),
        ("planner:focus", "semantic-id.grammar"),
        ("planner..focus", "semantic-id.grammar"),
        ("planner.1focus", "semantic-id.grammar"),
        ("planner", "semantic-id.id-class"),
        ("planner.event.focus.changed", "semantic-id.id-class"),
        (too_long.as_str(), "semantic-id.grammar"),
        ("planner.unknown.focus", "semantic-id.kind-namespace"),
    ] {
        result(&suite.simple(&["--check-id", id])?, "invalid", Some(reason))?;
    }
    for id in contract["segment"]["forbiddenExamples"]
        .as_array()
        .ok_or("contract forbidden examples")?
    {
        result(
            &suite.simple(&["--check-id", id.as_str().expect("forbidden ID")])?,
            "invalid",
            Some("semantic-id.grammar"),
        )?;
    }
    let cases = suite.calls - before;
    for args in [
        &["--check-id"][..],
        &["--check-id", "planner.focus", "--check-id", "planner.focus"],
        &[
            "--check-id",
            "planner.focus",
            "--project",
            "tests/fixtures/model-v1/valid-minimal",
        ],
    ] {
        exact(&suite.simple(args)?, "invalid", &["model.usage"])?;
    }
    Ok(cases)
}

pub(super) fn verify(repo: &Path) -> Result<Value> {
    let bytes = fs::read(repo.join(foundation_model::MANIFEST))?;
    let manifest = foundation_model::Manifest::read(&bytes)?;
    let (semantic, controls) = meta::verify(repo, &manifest, &bytes)?;
    let schema_report = foundation_model::verify()?;
    let mut suite = Suite {
        repo,
        scratch: tempfile::Builder::new()
            .prefix("lekalo-model-contract-")
            .tempdir()?,
        schemas: foundation_model::schemas(&manifest.documents)?,
        calls: 0,
    };
    let registry = fixtures(&mut suite, &manifest)?;
    cli(&mut suite)?;
    let ids = ids(&mut suite, &semantic)?;
    let probe = mutations::verify(&mut suite)?;
    Ok(json!({
        "ok":true,"gate":"model-contracts","fixtureCases":schema_report["fixtureCases"],"subprocessCases":suite.calls,
        "semanticIdCases":ids,"registryCases":registry+1,"manifestRefusals":controls,
        "mutationCases":probe.mutations,"unicodeCases":probe.unicode,"readFailureCases":probe.read_failures,
        "physicalContainmentCases":probe.physical,"duplicateJsonCases":probe.duplicates,
        "unknownFieldPrivacyCases":probe.unknown,"hostileKindCases":probe.hostile,
    }))
}
