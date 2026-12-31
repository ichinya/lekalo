use crate::framework_lift_executor::Inputs;
use crate::framework_lift_fixtures::{canonical, content, digest, golden};
use crate::framework_lift_schemas::{BASE, FAMILIES};
use crate::module_api_fixtures::copy_tree;
use lekalo_contract_gates::{
    capture, check_status, read_json_at, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};
use tempfile::TempDir;

pub(super) const INVALID: &str = "evaluation.protocol-invalid";
pub(super) const METRIC: &str = "evaluation.metric-inconsistent";
pub(super) const PRIVATE: &str = "evaluation.private-egress-denied";
pub(super) const ALIAS: &str = "consumer-greenfield-one";
const ARMS: &[&str] = &["a-provider", "a-retry", "b-hard-fail", "b-neutral"];
const APPLICATION: &str = "tests/fixtures/framework-lift-baseline/workspace/application.txt";

pub(super) struct Gate<'a> {
    pub root: &'a Path,
    pub binary: PathBuf,
    work: TempDir,
    pub inputs: Inputs,
    pub workspace: String,
    arms: Vec<String>,
    pub schemas: Contracts,
    checks: Cell<usize>,
    codes: RefCell<BTreeSet<String>>,
}

pub(super) struct Reply {
    pub value: Value,
    pub bytes: Vec<u8>,
}

pub(super) fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().unwrap()
}

pub(super) fn refresh_approval(value: &mut Value) {
    value["approval"]["contentDigest"] = json!(content(value));
}

fn path(path: PathBuf) -> Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| "fixture path is not UTF-8".into())
}

pub(super) fn slot<'a>(result: &'a Value, pair: &str, arm: &str) -> &'a Value {
    rows(result, "rows")
        .iter()
        .find(|row| row["slot"]["pairId"] == pair && row["slot"]["arm"] == arm)
        .unwrap()
}

pub(super) fn unknown() -> Value {
    json!({"state": "unknown"})
}

pub(super) fn known(value: u64) -> Value {
    json!({"state": "known", "value": value})
}

impl<'a> Gate<'a> {
    fn new(root: &'a Path) -> Result<Self> {
        let binary = match env::var_os("LEKALO_BIN") {
            Some(path) => std::path::absolute(path)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        if !binary.is_file() {
            return Err("binary-missing: cargo build --workspace --locked".into());
        }
        let resources = FAMILIES
            .iter()
            .map(|name| {
                SchemaResource::read(
                    root,
                    name,
                    &format!("framework-lift-{name}.schema.v{BASE}.json"),
                    None,
                )
            })
            .collect::<Result<_>>()?;
        let work = tempfile::Builder::new()
            .prefix("lekalo-framework-lift-")
            .tempdir()?;
        let workspace = work.path().join("workspace");
        copy_tree(
            &root.join("tests/fixtures/framework-lift-baseline/workspace"),
            &workspace,
        )?;
        Ok(Self {
            root,
            binary,
            work,
            workspace: path(workspace)?,
            schemas: Contracts::compile(resources)?,
            inputs: Inputs {
                baseline: path(root.join(golden("baseline", "approved")))?,
                task: path(root.join(golden("task", "priority")))?,
                campaign: path(root.join(golden("campaign", "scheduled")))?,
            },
            arms: ARMS
                .iter()
                .map(|name| path(root.join(golden("arm", name))))
                .collect::<Result<_>>()?,
            checks: Cell::new(0),
            codes: RefCell::new(BTreeSet::new()),
        })
    }

    pub(super) fn fixture(&self, family: &str, name: &str) -> Result<Value> {
        read_json_at(self.root, &golden(family, name))
    }

    pub(super) fn arm_paths(&self) -> Vec<&str> {
        self.arms.iter().map(String::as_str).collect()
    }

    pub(super) fn input_path(&self, family: &str, name: &str) -> Result<String> {
        path(self.root.join(golden(family, name)))
    }

    pub(super) fn file(&self, name: &str, value: &Value) -> Result<String> {
        self.raw_file(name, &canonical(value))
    }

    pub(super) fn raw_file(&self, name: &str, contents: &str) -> Result<String> {
        let file = self.work.path().join(name);
        fs::write(&file, contents)?;
        path(file)
    }

    pub(super) fn run(&self, args: &[&str], diagnosis: Option<&str>) -> Result<Reply> {
        let output = capture(
            Command::new(&self.binary)
                .args(["--json", "evaluation"])
                .args(args)
                .current_dir(self.root),
            8 * 1024 * 1024,
        )?;
        let code = i32::from(diagnosis.is_some());
        check_status(&output, args, code)?;
        let value: Value = if let Some(id) = diagnosis {
            assert!(output.stdout.is_empty(), "invalid evaluation uses stderr");
            let value: Value = serde_json::from_slice(&output.stderr)?;
            assert!(
                rows(&value, "diagnostics").iter().any(|d| d["id"] == id),
                "missing {id}: {value}"
            );
            self.codes.borrow_mut().insert(id.to_owned());
            value
        } else {
            assert!(output.stderr.is_empty(), "valid evaluation uses stdout");
            serde_json::from_slice(&output.stdout)?
        };
        self.checks.set(self.checks.get() + 1);
        Ok(Reply {
            value,
            bytes: output.stdout,
        })
    }

    pub(super) fn validate(
        &self,
        family: &str,
        path: &str,
        diagnosis: Option<&str>,
    ) -> Result<Reply> {
        self.run(
            &["validate", "--family", family, "--input", path],
            diagnosis,
        )
    }

    pub(super) fn denied(&self, family: &str, doc: &Value, id: &str) -> Result<()> {
        self.validate(family, &self.file("invalid.json", doc)?, Some(id))?;
        Ok(())
    }

    pub(super) fn denied_raw(&self, family: &str, source: &str, id: &str) -> Result<()> {
        self.validate(family, &self.raw_file("invalid.json", source)?, Some(id))?;
        Ok(())
    }

    pub(super) fn record(&self, arm: &Value, diagnosis: Option<&str>) -> Result<Reply> {
        let path = self.file("arm.json", arm)?;
        self.run(
            &[
                ["record-arm"].as_slice(),
                &self.inputs.args(),
                &["--input", &path],
            ]
            .concat(),
            diagnosis,
        )
    }

    pub(super) fn compare(&self, paths: &[&str], diagnosis: Option<&str>) -> Result<Reply> {
        let mut args = vec!["compare"];
        args.extend(self.inputs.args());
        for path in paths {
            args.extend(["--arm", *path]);
        }
        args.extend(["--consumer-alias", ALIAS]);
        self.run(&args, diagnosis)
    }

    pub(super) fn preflight(&self, inputs: &Inputs, diagnosis: Option<&str>) -> Result<Reply> {
        self.run(
            &[
                ["preflight"].as_slice(),
                &inputs.args(),
                &["--workspace", &self.workspace],
            ]
            .concat(),
            diagnosis,
        )
    }

    fn contracts(&self) -> Result<()> {
        for (family, name) in [
            ("baseline", "approved"),
            ("task", "priority"),
            ("campaign", "scheduled"),
            ("arm", "b-hard-fail"),
            ("result", "negative"),
        ] {
            let input = self.input_path(family, name)?;
            let valid = self.fixture(family, name)?;
            self.schemas.validate(family, &valid)?;
            assert_eq!(self.validate(family, &input, None)?.value, valid);
            let mut closed = valid;
            closed["rawPrompt"] = json!("private");
            self.schemas.rejects(family, &closed);
            self.denied(family, &closed, INVALID)?;
        }
        for name in ["a-provider", "a-retry", "b-neutral"] {
            let input = self.input_path("arm", name)?;
            let expected = self.fixture("arm", name)?;
            self.schemas.validate("arm", &expected)?;
            assert_eq!(self.validate("arm", &input, None)?.value, expected);
        }
        crate::framework_lift_tokens_gate::lexemes(self)?;

        let provenance = read_json_at(self.root, "tests/fixtures/fixture-provenance.json")?;
        for family in FAMILIES {
            assert!(rows(&provenance, "families")
                .iter()
                .any(|row| row["family"] == format!("framework-lift-{family}")
                    && row["origin"] == "synthetic"));
        }
        let registry = read_json_at(self.root, "contracts/diagnostic-registry.v0.6.4.json")?;
        let predecessor = read_json_at(
            self.root,
            "tests/fixtures/framework-lift-baseline/registry-predecessor.json",
        )?;
        let entries = rows(&registry, "entries");
        let before: Vec<_> = entries
            .iter()
            .filter(|row| {
                let id = row["id"].as_str().unwrap();
                !id.starts_with("evaluation.") && !id.starts_with("metrics-export.")
            })
            .collect();
        assert_eq!(entries.len(), 514);
        assert_eq!(predecessor["entries"], 500);
        assert_eq!(
            predecessor["digest"],
            digest(&json!(before)),
            "all predecessor entries unchanged"
        );
        Ok(())
    }

    fn custody(&self, original: &[u8]) -> Result<()> {
        let baseline = self.fixture("baseline", "approved")?;
        let task = self.fixture("task", "priority")?;
        let campaign = self.fixture("campaign", "scheduled")?;
        let arm = self.fixture("arm", "b-hard-fail")?;
        let application = Path::new(&self.workspace).join("application.txt");
        self.preflight(&self.inputs, None)?;
        fs::write(&application, "drift")?;
        self.preflight(&self.inputs, Some("evaluation.baseline-drift"))?;
        fs::write(&application, original)?;

        let mut bad = baseline.clone();
        bad["revision"] = json!("b".repeat(40));
        self.denied("baseline", &bad, "evaluation.baseline-drift")?;
        let mut mixed = baseline.clone();
        mixed["files"][0]["path"] = json!("ClassFile.vue");
        refresh_approval(&mut mixed);
        self.schemas.validate("baseline", &mixed)?;
        fs::write(Path::new(&self.workspace).join("ClassFile.vue"), original)?;
        let inputs = self.for_baseline(&mixed, &task, &campaign, "mixed")?;
        self.preflight(&inputs, None)?;

        let mut alias = baseline.clone();
        let mut file = alias["files"][0].clone();
        file["path"] = json!("Application.txt");
        alias["files"].as_array_mut().unwrap().push(file);
        refresh_approval(&mut alias);
        self.denied("baseline", &alias, INVALID)?;
        for path in ["src/../Task.php", "src//Task.php", "CON.txt", "src/file."] {
            let mut unsafe_path = baseline.clone();
            unsafe_path["files"][0]["path"] = json!(path);
            refresh_approval(&mut unsafe_path);
            self.denied("baseline", &unsafe_path, INVALID)?;
        }
        let duplicate = canonical(&task).replacen(
            "\"taskVersion\":1",
            "\"taskVersion\":1,\"taskVersion\":1",
            1,
        );
        self.denied_raw("task", &duplicate, INVALID)?;
        let mut nested = arm.clone();
        nested["metrics"]["inputTokens"]["extra"] = json!(0);
        self.schemas.rejects("arm", &nested);
        self.denied("arm", &nested, INVALID)?;
        let mut missing = arm.clone();
        missing["measurementSources"] = json!([]);
        self.denied("arm", &missing, METRIC)?;
        let zero = format!("sha256:{}", "0".repeat(64));
        let mut stale = arm.clone();
        stale["assertions"][0]["candidateDigest"] = json!(zero);
        self.record(&stale, Some("evaluation.required-evidence-missing"))?;
        let mut wrong = arm.clone();
        wrong["profileDigest"] = json!(zero);
        self.record(&wrong, Some("evaluation.arm-incomparable"))?;
        let mut exposure = self.fixture("arm", "a-retry")?;
        exposure["events"].as_array_mut().unwrap().push(json!({
            "sequence": 1, "kind": "tool-call", "tool": "lekalo", "evidenceDigest": zero,
        }));
        self.record(&exposure, Some("evaluation.arm-incomparable"))?;
        let mut subset = arm;
        subset["metrics"]["cachedInputTokens"]["value"] = json!(41);
        self.denied("arm", &subset, METRIC)?;
        Ok(())
    }

    pub(super) fn for_baseline(
        &self,
        baseline: &Value,
        task: &Value,
        campaign: &Value,
        prefix: &str,
    ) -> Result<Inputs> {
        let mut task = task.clone();
        task["baselineRef"]["digest"] = json!(digest(baseline));
        let mut campaign = campaign.clone();
        campaign["baselineRef"]["digest"] = json!(digest(baseline));
        campaign["taskRef"]["digest"] = json!(digest(&task));
        refresh_approval(&mut campaign);
        Ok(Inputs {
            baseline: self.file(&format!("{prefix}-base.json"), baseline)?,
            task: self.file(&format!("{prefix}-task.json"), &task)?,
            campaign: self.file(&format!("{prefix}-campaign.json"), &campaign)?,
        })
    }
}

pub(super) fn verify(root: &Path, selected: &str) -> Result<Value> {
    if selected != "all" && !FAMILIES.contains(&selected) {
        return Err(format!("unknown Framework Lift family {selected}").into());
    }
    let gate = Gate::new(root)?;
    let application = fs::read(root.join(APPLICATION))?;
    gate.contracts()?;
    gate.custody(&application)?;
    crate::framework_lift_tokens_gate::verify(&gate)?;
    crate::framework_lift_outcomes_gate::verify(&gate)?;
    assert_eq!(fs::read(root.join(APPLICATION))?, application);
    let negative: Vec<_> = gate.codes.into_inner().into_iter().collect();
    assert_eq!(
        negative,
        [
            "evaluation.arm-incomparable",
            "evaluation.baseline-drift",
            METRIC,
            PRIVATE,
            INVALID,
            "evaluation.required-evidence-missing",
        ]
    );
    Ok(json!({
        "ok": true, "gate": "framework-lift-contracts", "family": selected,
        "checks": gate.checks.get(), "liveFamilies": FAMILIES, "negativeCodes": negative,
        "origin": "recorded-simulation", "externalAgentRuns": 0,
    }))
}
