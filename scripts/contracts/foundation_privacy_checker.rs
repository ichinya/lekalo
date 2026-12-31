use crate::privacy_evaluator_corpus::Change;
use crate::schema_names_at;
use lekalo_contract_gates::{
    capture, check_status, physical_project_path, read_json_at, sha256, Contracts, Result,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const FIXTURES: &str = "tests/fixtures/privacy";
const OUTPUT: &str = "contracts/privacy-export.schema.v0.3.2.output.json";
const CLI_ERROR: &str = "contracts/privacy-cli-error.schema.v0.2.16.json";
const OUT_NAME: &str = "privacy-output";
const ERROR_NAME: &str = "privacy-cli-error";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Oracle {
    format_version: u32,
    summary: Value,
    effective_refs: Value,
    base_changes: BTreeMap<String, Vec<Change>>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    id: String,
    base: String,
    input_changes: Vec<Change>,
    exit: i32,
    expected: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicyMatrices {
    format_version: u32,
    effective_refs: Value,
    base_changes: BTreeMap<String, Vec<Change>>,
    decisions: Vec<Value>,
    suites: BTreeMap<String, Vec<PolicyCase>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicyCase {
    id: Option<String>,
    base: String,
    input_changes: Vec<Change>,
    exit: i32,
    expected: usize,
    schema: Option<bool>,
}

pub(super) struct Checker<'a> {
    root: &'a Path,
    binary: PathBuf,
    stage: PathBuf,
    _temp: tempfile::TempDir,
}

impl<'a> Checker<'a> {
    pub(super) fn new(root: &'a Path) -> Result<Self> {
        let filename = format!("privacy-contract-check{}", env::consts::EXE_SUFFIX);
        let target = env::var_os("CARGO_TARGET_DIR")
            .map_or_else(|| root.join("target"), |path| root.join(path));
        let default = target.join("debug").join(filename);
        let binary = env::var_os("LEKALO_PRIVACY_CHECK_BIN").map_or(default, PathBuf::from);
        let binary = std::path::absolute(binary)?;
        if !binary.is_file() {
            return Err(format!(
                "Missing privacy-contract-check executable at {}",
                binary.display()
            )
            .into());
        }
        let temp = tempfile::Builder::new()
            .prefix("lekalo-privacy-checker-")
            .tempdir()?;
        let stage = physical_project_path(temp.path())?;
        Ok(Self {
            root,
            binary,
            stage,
            _temp: temp,
        })
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.stage.join(name)
    }

    pub(super) fn write(&self, name: &str, content: impl AsRef<[u8]>) -> Result<PathBuf> {
        let path = self.stage.join(name);
        fs::write(&path, content)?;
        Ok(path)
    }

    pub(super) fn run(&self, args: &[&OsStr], exit: i32, error: bool) -> Result<Value> {
        let output = capture(
            Command::new(&self.binary).args(args).current_dir(self.root),
            1024 * 1024,
        )?;
        check_status(&output, &["privacy-contract-check"], exit)?;
        let bytes = if error {
            assert!(
                output.stdout.is_empty(),
                "startup error emitted decision output"
            );
            &output.stderr
        } else {
            assert!(
                output.stderr.is_empty(),
                "unexpected error output: {:?}",
                output.stderr
            );
            &output.stdout
        };
        Ok(serde_json::from_slice(bytes)?)
    }

    pub(super) fn decision(&self, name: &str, input: &Value, exit: i32) -> Result<Value> {
        let path = self.write(name, serde_json::to_vec(input)?)?;
        self.run(&[OsStr::new("--decision"), path.as_os_str()], exit, false)
    }

    pub(super) fn fixture(&self, relative: &str) -> Result<Value> {
        read_json_at(self.root, &format!("{FIXTURES}/{relative}"))
    }
}

fn replay_cli(checker: &Checker<'_>) -> Result<usize> {
    let oracle: Oracle = serde_json::from_value(checker.fixture("checker-cli-parity.json")?)?;
    assert_eq!(oracle.format_version, 1);
    assert_eq!(oracle.cases.len(), 43);
    assert_eq!(checker.run(&[], 0, false)?, oracle.summary);
    let bases = bases(checker, oracle.base_changes)?;
    let mut identities = BTreeSet::new();
    for (index, case) in oracle.cases.into_iter().enumerate() {
        assert!(
            identities.insert(case.id.clone()),
            "duplicate privacy CLI case {}",
            case.id
        );
        let mut input = bases
            .get(&case.base)
            .ok_or("unknown privacy decision base")?
            .clone();
        for change in case.input_changes {
            change.apply(&mut input)?;
        }
        let name = format!("cli-{index}.json");
        let actual = checker.decision(&name, &input, case.exit)?;
        let mut expected = case.expected;
        expected["effectiveRefs"] = oracle.effective_refs.clone();
        assert_eq!(actual, expected, "{}", case.id);
    }

    let malformed = checker.write("malformed-json.json", "{not-json")?;
    let missing = checker.stage.join("missing.json");
    let cases: &[(&str, &OsStr, &str)] = &[
        (
            "--decision",
            malformed.as_os_str(),
            "custody.decision.json:",
        ),
        (
            "--manifest",
            missing.as_os_str(),
            "custody.required-file-missing:",
        ),
        (
            "--caller-policy-digest",
            OsStr::new("sha256:deadbeef"),
            "usage.unknown-or-missing-option:",
        ),
    ];
    for (flag, operand, reason) in cases {
        let error = checker.run(&[OsStr::new(flag), operand], 1, true)?;
        assert_eq!(error["status"], "invalid");
        assert!(
            error["reasonCodes"][0]
                .as_str()
                .is_some_and(|code| code.starts_with(reason)),
            "{error}"
        );
    }
    Ok(1 + identities.len() + cases.len())
}

fn bases(
    checker: &Checker<'_>,
    variants: BTreeMap<String, Vec<Change>>,
) -> Result<BTreeMap<String, Value>> {
    let allowed = checker.fixture("allowed.json")?[0]["decision"].clone();
    let mut bases = BTreeMap::from([("allowed".to_owned(), allowed.clone())]);
    for (name, changes) in variants {
        let mut input = allowed.clone();
        for change in changes {
            change.apply(&mut input)?;
        }
        assert!(bases.insert(name, input).is_none());
    }
    Ok(bases)
}

pub fn verify_policy_matrices(root: &Path) -> Result<Value> {
    let schemas = schema_names_at(
        root,
        &[("privacy-input", "privacy-export.schema.v0.3.2.json")],
    )?;
    replay_matrices(
        &Checker::new(root)?,
        "policy-matrices.json",
        &[
            ("decisions", 102),
            ("review-regressions", 97),
            ("schema-parity", 100),
        ],
        Some(&schemas),
    )
}

pub(super) fn replay_matrices(
    checker: &Checker<'_>,
    fixture: &str,
    suites: &[(&str, usize)],
    schemas: Option<&Contracts>,
) -> Result<Value> {
    let mut matrices: PolicyMatrices = serde_json::from_value(checker.fixture(fixture)?)?;
    assert_eq!(matrices.format_version, 1);
    let bases = bases(checker, matrices.base_changes)?;
    for output in &mut matrices.decisions {
        output["effectiveRefs"] = matrices.effective_refs.clone();
    }
    let mut tested = BTreeMap::new();
    let mut outcomes = BTreeSet::new();
    for &(name, expected_count) in suites {
        let cases = matrices
            .suites
            .remove(name)
            .ok_or("missing privacy policy matrix")?;
        assert_eq!(cases.len(), expected_count, "{name}");
        for (index, case) in cases.into_iter().enumerate() {
            let mut input = bases
                .get(&case.base)
                .ok_or("unknown privacy decision base")?
                .clone();
            for change in case.input_changes {
                change.apply(&mut input)?;
            }
            let expected = matrices
                .decisions
                .get(case.expected)
                .ok_or("unknown privacy policy outcome")?;
            let actual = checker.decision(&format!("{name}-{index}.json"), &input, case.exit)?;
            let id = case.id.unwrap_or_else(|| format!("{name}/{index}"));
            assert_eq!(actual, *expected, "privacy policy {id}");
            if name == "schema-parity" {
                let expected_valid = case.schema.ok_or("missing privacy input schema verdict")?;
                let validation = schemas
                    .ok_or("missing privacy input schema")?
                    .validate("privacy-input", &input);
                assert_eq!(validation.is_ok(), expected_valid, "{id}: {validation:?}");
                assert_eq!(
                    case.exit != 1,
                    expected_valid,
                    "{id}: schema and evaluator disagree"
                );
            }
            outcomes.insert(case.expected);
        }
        tested.insert(name, expected_count);
    }
    assert!(matrices.suites.is_empty());
    assert_eq!(outcomes.len(), matrices.decisions.len());
    Ok(json!({"ok":true,"suites":tested,"distinctOutcomes":outcomes.len()}))
}

fn reject_recomputed(
    checker: &Checker<'_>,
    flags: [&str; 2],
    expected_filename: &str,
    document: &Value,
    code: &str,
) -> Result<()> {
    let bytes = serde_json::to_string_pretty(document)? + "\n";
    let digest = sha256(&bytes);
    let path = checker.write("mutated-custody.json", bytes)?;
    let sidecar = checker.write(
        "mutated-custody.sha256",
        format!("{}  {expected_filename}\n", &digest[7..]),
    )?;
    let error = checker.run(
        &[
            OsStr::new(flags[0]),
            path.as_os_str(),
            OsStr::new(flags[1]),
            sidecar.as_os_str(),
        ],
        1,
        true,
    )?;
    assert_eq!(error["reasonCodes"][0], code);
    Ok(())
}

pub fn verify_evidence(root: &Path) -> Result<Value> {
    let checker = Checker::new(root)?;
    let mut report = replay_matrices(
        &checker,
        "evidence-cli-parity.json",
        &[("authorizing-evidence", 114), ("authorization-subject", 25)],
        None,
    )?;
    let filename = "privacy-authorizing-evidence.v0.2.16.json";
    let mut evidence = read_json_at(root, &format!("contracts/{filename}"))?;
    evidence["registry"][0]["expectedOutcome"] = json!("denied");
    reject_recomputed(
        &checker,
        [
            "--authorizing-evidence-contract",
            "--authorizing-evidence-sidecar",
        ],
        filename,
        &evidence,
        "custody.authorizing-evidence-bytes-mismatch",
    )?;
    let filename = "privacy-policy.v0.2.16.manifest.json";
    let mut manifest = read_json_at(root, &format!("contracts/{filename}"))?;
    manifest["acceptedContracts"][0]["authorizingEvidenceContractRef"]["digest"] =
        json!(format!("sha256:{}", "0".repeat(64)));
    reject_recomputed(
        &checker,
        ["--manifest", "--manifest-sidecar"],
        filename,
        &manifest,
        "custody.manifest-untrusted",
    )?;
    report["custodyMutations"] = json!(2);
    Ok(report)
}

fn nonconforming(schemas: &Contracts, output: &Value) {
    assert!(
        schemas.validate(OUT_NAME, output).is_err(),
        "output schema accepted {output}"
    );
}

fn invalid_outputs(
    schemas: &Contracts,
    schema: &Value,
    samples: &BTreeMap<String, Value>,
) -> usize {
    let allow = &samples["allow"];
    let deny = &samples["deny"];
    let transform = &samples["transform-required"];
    let mut count = 0;
    for (pointer, required) in [
        ("", &schema["required"]),
        (
            "/effectiveRefs",
            &schema["properties"]["effectiveRefs"]["required"],
        ),
    ] {
        for field in required.as_array().unwrap() {
            let mut mutated = allow.clone();
            let fields = mutated
                .pointer_mut(pointer)
                .unwrap()
                .as_object_mut()
                .unwrap();
            assert!(fields.shift_remove(field.as_str().unwrap()).is_some());
            nonconforming(schemas, &mutated);
            count += 1;
        }
    }
    for pointer in ["", "/effectiveRefs", "/effectiveRefs/policyRef"] {
        let mut mutated = allow.clone();
        mutated.pointer_mut(pointer).unwrap()["extra"] = json!(true);
        nonconforming(schemas, &mutated);
        count += 1;
    }
    for (original, key) in [
        (allow, "reasonCodes"),
        (transform, "requiredTransforms"),
        (transform, "derivedArtifactRequirements"),
    ] {
        let mut mutated = original.clone();
        let items = mutated[key].as_array_mut().unwrap();
        items.push(items[0].clone());
        nonconforming(schemas, &mutated);
        count += 1;
    }
    let zero = format!("sha256:{}", "0".repeat(64));
    for (original, pointer, replacement) in [
        (allow, "/reasonCodes", json!([])),
        (allow, "/reasonCodes", json!([1])),
        (allow, "/requiredTransforms", json!(["caller-transform"])),
        (
            transform,
            "/derivedArtifactRequirements/0",
            json!("caller-requirement"),
        ),
        (allow, "/sourceTransferAllowed", json!("false")),
        (
            allow,
            "/effectiveRefs/classificationContractRef/version",
            json!("0.2.15"),
        ),
        (
            allow,
            "/effectiveRefs/authorizingEvidenceContractRef/version",
            json!("0.2.15"),
        ),
        (
            allow,
            "/effectiveRefs/classificationContractRef/digest",
            json!(zero),
        ),
        (
            allow,
            "/effectiveRefs/authorizingEvidenceContractRef/digest",
            json!(zero),
        ),
        (allow, "/effectiveRefs/policyRef/version", json!("1.0.5")),
        (
            allow,
            "/effectiveRefs/decisionContractRef/version",
            json!("1.4.0"),
        ),
        (
            allow,
            "/effectiveRefs/inputSchemaRef/version",
            json!("2.4.0"),
        ),
        (
            allow,
            "/effectiveRefs/outputSchemaRef/version",
            json!("1.4.0"),
        ),
        (allow, "/requiredTransforms", json!(["redact-content"])),
        (
            allow,
            "/derivedArtifactRequirements",
            json!(["new-artifact"]),
        ),
        (deny, "/sourceTransferAllowed", json!(true)),
        (deny, "/requiredTransforms", json!(["redact-content"])),
        (transform, "/requiredTransforms", json!([])),
        (transform, "/derivedArtifactRequirements", json!([])),
        (transform, "/sourceTransferAllowed", json!(true)),
    ] {
        let mut mutated = original.clone();
        *mutated.pointer_mut(pointer).unwrap() = replacement;
        nonconforming(schemas, &mutated);
        count += 1;
    }
    count
}

fn output_custody(checker: &Checker<'_>, output_schema: &Value, schemas: &Contracts) -> Result<()> {
    let missing = checker.stage.join("missing-decision.json");
    let error = checker.run(&[OsStr::new("--decision"), missing.as_os_str()], 1, true)?;
    schemas.validate(ERROR_NAME, &error)?;
    nonconforming(schemas, &error);

    let mut output = output_schema.clone();
    output["properties"]["effectiveRefs"]["properties"]["classificationContractRef"]
        ["properties"]["version"]["const"] = json!("0.2.15");
    let mut cli = read_json_at(checker.root, CLI_ERROR)?;
    cli["additionalProperties"] = json!(true);
    for (flag, filename, mutated, reason) in [
        (
            "--output-schema",
            "mutated-output-schema.json",
            output,
            "custody.output-schema-bytes-mismatch",
        ),
        (
            "--cli-error-schema",
            "mutated-cli-error-schema.json",
            cli,
            "custody.cli-error-schema-bytes-mismatch",
        ),
    ] {
        let path = checker.write(filename, serde_json::to_vec_pretty(&mutated)?)?;
        let error = checker.run(&[OsStr::new(flag), path.as_os_str()], 1, true)?;
        assert_eq!(error["reasonCodes"][0], reason);
    }
    let mut manifest = read_json_at(
        checker.root,
        "contracts/privacy-policy.v0.2.16.manifest.json",
    )?;
    manifest["acceptedContracts"][0]["outputSchemaRef"]["digest"] =
        json!(format!("sha256:{}", "0".repeat(64)));
    reject_recomputed(
        checker,
        ["--manifest", "--manifest-sidecar"],
        "privacy-policy.v0.2.16.manifest.json",
        &manifest,
        "custody.manifest-untrusted",
    )
}

fn verify_output_schema(checker: &Checker<'_>) -> Result<(usize, usize)> {
    let schemas = schema_names_at(
        checker.root,
        &[
            (OUT_NAME, OUTPUT.strip_prefix("contracts/").unwrap()),
            (ERROR_NAME, CLI_ERROR.strip_prefix("contracts/").unwrap()),
        ],
    )?;
    let output_schema = read_json_at(checker.root, OUTPUT)?;
    let mut samples = BTreeMap::new();
    let mut fixtures = 0;
    for group in [
        "allowed",
        "forbidden",
        "ambiguous",
        "malformed",
        "transform-required",
    ] {
        let rows = checker.fixture(&format!("{group}.json"))?;
        for row in rows.as_array().unwrap() {
            let expected = &row["expected"];
            let id = row["id"].as_str().unwrap();
            let exit = expected["exitCode"].as_i64().unwrap() as i32;
            let output = checker.decision(&format!("{group}-{id}.json"), &row["decision"], exit)?;
            schemas.validate(OUT_NAME, &output)?;
            assert_eq!(output["decision"], expected["decision"]);
            assert!(output["reasonCodes"]
                .as_array()
                .unwrap()
                .contains(&expected["reasonCode"]));
            samples
                .entry(output["decision"].as_str().unwrap().to_owned())
                .or_insert(output);
            fixtures += 1;
        }
    }
    assert_eq!(fixtures, 7);
    assert_eq!(
        samples.keys().map(String::as_str).collect::<Vec<_>>(),
        ["allow", "deny", "transform-required"]
    );
    let negative = invalid_outputs(&schemas, &output_schema, &samples);
    assert_eq!(negative, 40);
    output_custody(checker, &output_schema, &schemas)?;
    Ok((fixtures, negative))
}

pub fn verify(root: &Path) -> Result<Value> {
    let checker = Checker::new(root)?;
    let cli = replay_cli(&checker)?;
    let (outputs, negative) = verify_output_schema(&checker)?;
    Ok(json!({
        "ok": true, "cliCases": cli, "outputFixtures": outputs,
        "schemaNegativeCases": negative, "outputStartupCases": 4
    }))
}
