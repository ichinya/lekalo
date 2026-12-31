use crate::module_api_fixtures::copy_tree;
use lekalo_contract_gates::{
    capture_for, check_status, read_json_at, sha256, snapshot_files, Contracts, Result,
    SchemaResource,
};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs};
use tempfile::TempDir;

const FIXTURE: &str = "tests/fixtures/coupling";
const PLANNER: &str = "tests/fixtures/coupling/planner";
const ROOT_ENTITY: &str = "entity:planner.task";
const ARGS: &[&str] = &["coupling", "--symbol", "planner.task", "--project", PLANNER];
const SCHEMAS: &[(&str, &str)] = &[
    ("report", "planner.report.json"),
    ("profile", "advisory.profile.json"),
    ("comparison", "planner.comparison.json"),
    ("evidence", "planner.evidence.json"),
    ("change-input", "planner.change-input.json"),
];

fn rows<'a>(document: &'a Value, key: &str) -> &'a [Value] {
    document[key].as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn subject<'a>(report: &'a Value, id: &str) -> &'a Value {
    rows(report, "subjects")
        .iter()
        .find(|row| row["subject"] == id)
        .unwrap_or_else(|| panic!("missing subject {id}"))
}

fn subject_mut<'a>(report: &'a mut Value, id: &str) -> &'a mut Value {
    report["subjects"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["subject"] == id)
        .unwrap_or_else(|| panic!("missing subject {id}"))
}

fn finding(report: &Value, id: &str) -> bool {
    rows(report, "findings")
        .iter()
        .any(|entry| entry["rule"] == id)
}

struct Reply {
    document: Value,
    stdout: Vec<u8>,
}

impl Reply {
    fn report(&self) -> &Value {
        self.document
            .get("coupling")
            .filter(|value| !value.is_null())
            .unwrap_or(&self.document["payload"]["coupling"])
    }
}

struct Gate<'a> {
    root: &'a Path,
    binary: PathBuf,
    work: TempDir,
    contracts: Contracts,
    checked: Vec<&'static str>,
}

impl<'a> Gate<'a> {
    fn new(root: &'a Path) -> Result<Self> {
        let binary = match env::var_os("LEKALO_COUPLING_BIN").or_else(|| env::var_os("LEKALO_BIN"))
        {
            Some(path) => std::path::absolute(path)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        if !binary.is_file() {
            return Err(
                json!({"ok": false, "gate": "coupling-contracts", "reason": "binary-missing",
                "detail": "cargo build --workspace --locked"})
                .to_string()
                .into(),
            );
        }
        let contracts = SCHEMAS
            .iter()
            .map(|(family, _)| {
                SchemaResource::read(
                    root,
                    family,
                    &format!("coupling-{family}.schema.v0.6.4.json"),
                    None,
                )
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            root,
            binary,
            work: tempfile::Builder::new()
                .prefix("lekalo-coupling-gate-")
                .tempdir()?,
            contracts: Contracts::compile(contracts)?,
            checked: Vec::new(),
        })
    }

    fn file(&self, name: &str, value: &Value) -> Result<String> {
        self.raw_file(name, &serde_json::to_string(value)?)
    }

    fn raw_file(&self, name: &str, contents: &str) -> Result<String> {
        let path = self.work.path().join(name);
        fs::write(&path, contents)?;
        path.into_os_string()
            .into_string()
            .map_err(|_| "fixture path is not UTF-8".into())
    }

    fn fixture(&self, relative: &str) -> Result<Value> {
        read_json_at(self.root, &format!("{FIXTURE}/{relative}"))
    }

    fn pin_path(&self, relative: &str) -> Result<String> {
        self.root
            .join(FIXTURE)
            .join(relative)
            .into_os_string()
            .into_string()
            .map_err(|_| "fixture path is not UTF-8".into())
    }

    fn run(&self, args: &[&str], cwd: &Path, exit: i32) -> Result<Reply> {
        let result = capture_for(
            Command::new(&self.binary)
                .arg("--json")
                .args(args)
                .current_dir(cwd),
            32 * 1024 * 1024,
            Duration::from_secs(120),
        )?;
        check_status(&result, args, exit)?;
        let bytes = if matches!(exit, 0 | 3) {
            assert!(result.stderr.is_empty(), "unexpected CLI stderr");
            &result.stdout
        } else {
            assert!(result.stdout.is_empty(), "unexpected CLI stdout");
            &result.stderr
        };
        let document: Value = serde_json::from_slice(bytes)?;
        for section in [&document, &document["payload"]] {
            for (key, family) in [("coupling", "report"), ("couplingComparison", "comparison")] {
                if let Some(result) = section.get(key).filter(|value| !value.is_null()) {
                    self.contracts.validate(family, result)?;
                }
            }
        }
        Ok(Reply {
            document,
            stdout: result.stdout,
        })
    }

    fn replay(&self, args: &[&str], exit: i32) -> Result<Reply> {
        self.run(args, self.root, exit)
    }

    fn run_fixture(&self, args: &[&str], exit: i32) -> Result<Reply> {
        self.run(args, self.work.path(), exit)
    }

    fn preflight(&mut self) -> Result<()> {
        let model = snapshot_files(
            &self
                .root
                .join("tests/fixtures/context-budget/planner/lekalo"),
        )?;
        for directory in [
            PLANNER,
            "crates/lekalo-core/tests/fixtures/coupling/planner",
        ] {
            let path = self.root.join(directory);
            assert_eq!(snapshot_files(&path.join("lekalo"))?, model);
            assert!(
                !path.join(".lekalo/cache/cache.sqlite").exists(),
                "no copied runtime cache in coupling corpus"
            );
        }
        self.checked.push("accepted-planner-byte-parity");
        let registry = read_json_at(self.root, "contracts/diagnostic-registry.v0.6.4.json")?;
        let mut codes: Vec<_> = rows(&registry, "entries")
            .iter()
            .filter(|entry| text(&entry["id"]).starts_with("coupling."))
            .map(|entry| text(&entry["code"]))
            .collect();
        codes.sort_unstable();
        assert_eq!(
            codes,
            (1..=15)
                .map(|id| format!("LEK-COUPLING-{id:03}"))
                .collect::<Vec<_>>()
        );
        let provenance = read_json_at(self.root, "tests/fixtures/fixture-provenance.json")?;
        assert!(rows(&provenance, "families")
            .iter()
            .any(|f| f["family"] == "coupling" && f["origin"] == "synthetic"));

        for &(name, file) in SCHEMAS {
            let sample = self.fixture(&format!("golden/{file}"))?;
            self.contracts.validate(name, &sample)?;
        }
        self.checked.extend([
            "golden-report",
            "golden-profile",
            "golden-comparison",
            "golden-evidence",
            "golden-change-input",
        ]);
        for name in [
            "planner.evidence-report.json",
            "taskhub.report.json",
            "provider.report.json",
        ] {
            self.contracts
                .validate("report", &self.fixture(&format!("golden/{name}"))?)?;
        }
        for (family, path) in [
            ("profile", "unknown-member.profile.json"),
            ("comparison", "unavailable-value.comparison.json"),
        ] {
            self.contracts
                .rejects(family, &self.fixture(&format!("invalid/{path}"))?);
        }
        Ok(())
    }

    fn baseline(&mut self) -> Result<Value> {
        let first = self.replay(ARGS, 0)?;
        assert_eq!(first.stdout, self.replay(ARGS, 0)?.stdout);
        let report = first.report();
        assert_eq!(*report, self.fixture("golden/planner.report.json")?);
        copy_tree(
            &self.root.join(PLANNER).join("lekalo"),
            &self.work.path().join("graph-oracle/lekalo"),
        )?;
        let graph = self
            .run_fixture(&["graph", "export", "--project", "graph-oracle"], 0)?
            .document["graph"]
            .clone();
        assert_graph(report, &graph);
        self.checked.extend([
            "unique-semantic-neighbors",
            "reverse-closure-oracle",
            "actual-path-witnesses",
            "centrality-advisory",
            "union-arithmetic",
        ]);
        let task = self.replay(
            &[
                "coupling",
                "--symbol",
                "tasks.task",
                "--project",
                "tests/fixtures/coupling/taskhub",
            ],
            0,
        )?;
        assert_eq!(*task.report(), self.fixture("golden/taskhub.report.json")?);
        let task = subject(task.report(), "entity:tasks.task");
        assert!(
            rows(&task["impact"], "internalSymbols").contains(&json!("type:sync.local_request"))
        );
        assert!(
            rows(&task["impact"], "publicContracts").contains(&json!("operation:sync.sync_event"))
        );
        assert_eq!(task["metrics"]["sharedMutableResources"]["value"], 0);
        let provider = self.replay(
            &[
                "coupling",
                "--symbol",
                "provider.manifest",
                "--project",
                "tests/fixtures/coupling/provider",
            ],
            0,
        )?;
        assert_eq!(
            *provider.report(),
            self.fixture("golden/provider.report.json")?
        );
        assert_eq!(
            subject(provider.report(), "type:provider.manifest")["metrics"]["fanInSymbols"]
                ["value"],
            10
        );
        self.checked
            .extend(["task-provider-planner", "internal-bridge"]);
        Ok(report.clone())
    }

    fn evidence(&mut self, report: &Value) -> Result<Value> {
        let field = self.replay(&[ARGS, &["--field", "state"]].concat(), 0)?;
        let member = subject(field.report(), "entity:planner.task#field.state");
        assert_eq!(
            member["metrics"]["publicContractsAffected"]["state"],
            "unknown"
        );
        assert!(!rows(member, "possible").is_empty());
        assert_eq!(member["lowerBounds"], json!({}));
        self.replay(&[ARGS, &["--field", "not_a_member"]].concat(), 1)?;
        self.checked.push("member-fallback-is-not-exact");
        let evidence = self.fixture("golden/planner.evidence.json")?;
        let revision = text(&evidence["inputs"]["sourceRevision"]["value"]);
        let file = self.pin_path("golden/planner.evidence.json")?;
        let attached = self.replay(
            &[ARGS, &["--evidence", &file, "--source-revision", revision]].concat(),
            0,
        )?;
        assert_eq!(
            *attached.report(),
            self.fixture("golden/planner.evidence-report.json")?
        );
        for metric in ["affectedArtifacts", "affectedTests", "requiredChecks"] {
            assert_eq!(
                subject(attached.report(), ROOT_ENTITY)["metrics"][metric]["value"],
                1
            );
        }
        let stale = self.pin_path("invalid/stale-input.evidence.json")?;
        self.replay(
            &[ARGS, &["--evidence", &stale, "--source-revision", revision]].concat(),
            1,
        )?;
        let mut bad = evidence.clone();
        bad["artifacts"]["value"]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
        let bad = self.file("bad-attachment.json", &bad)?;
        self.replay(
            &[ARGS, &["--evidence", &bad, "--source-revision", revision]].concat(),
            1,
        )?;
        self.checked.push("attachment-owner-and-current-pins");

        for (metric, rule, symbol) in [
            ("fanInSymbols", "fan-exceeded", "planner.task"),
            (
                "publicContractsAffected",
                "public-contract-amplification",
                "planner.task",
            ),
            (
                "sharedAbstractionRadius",
                "shared-abstraction-radius",
                "planner.due_date",
            ),
            ("affectedArtifacts", "change-amplification", "planner.task"),
        ] {
            let mut profile = report["profile"].clone();
            profile["project"]["limits"] = json!([{"metric": metric, "maximum": 0}]);
            let path = self.file(&format!("threshold-{metric}.json"), &profile)?;
            let mut args = vec![
                "coupling",
                "--symbol",
                symbol,
                "--project",
                PLANNER,
                "--coupling-profile",
                "advisory",
                "--profiles",
                &path,
            ];
            if metric == "affectedArtifacts" {
                args.extend(["--evidence", &file, "--source-revision", revision]);
            }
            let measured = self.replay(&args, 0)?;
            assert!(rows(measured.report(), "findings")
                .iter()
                .any(|f| { f["rule"] == format!("coupling.{rule}") && f["metric"] == metric }));
        }
        self.checked.extend([
            "configured-neighbor-threshold",
            "configured-public-radius",
            "shared-abstraction-threshold",
            "artifact-amplification-threshold",
        ]);
        Ok(evidence)
    }

    fn replicas(&mut self, evidence: &Value) -> Result<()> {
        let project = self.work.path().join("replicas");
        copy_tree(&self.root.join(PLANNER), &project)?;
        let path = project.join("lekalo/modules/planner/entities.yaml");
        let mut source = fs::read_to_string(&path)?;
        source.push_str(
            r#"
  - id: planner.replica_a
    kind: value-object
    version: 1
    fields:
      - name: at
        type: "planner.due_date"
  - id: planner.replica_b
    kind: value-object
    version: 1
    fields:
      - name: at
        type: "planner.due_date"
"#,
        );
        fs::write(&path, &source)?;
        let run = || {
            let args = [
                "coupling",
                "--symbol",
                "planner.replica_a",
                "--project",
                "replicas",
            ];
            let sampled = self.run_fixture(&args, 0)?;
            let mut input = evidence.clone();
            input["inputs"] = sampled.report()["provenance"]["inputs"].clone();
            input["artifacts"] = json!({"state": "unknown"});
            input["trace"] = json!({"state": "unknown"});
            input["replicas"] = json!([{
                "obligation": "planner.replicated-date", "subjects": ["type:planner.replica_a", "type:planner.replica_b"],
                "reviewRef": "issue:77-replica-probe",
            }]);
            let file = self.file("replicas.json", &input)?;
            self.run_fixture(&[args.as_slice(), &["--evidence", &file]].concat(), 0)
        };
        assert_eq!(
            subject(run()?.report(), "type:planner.replica_a")["metrics"]["duplicationDivergence"]
                ["value"],
            0
        );
        let start = source
            .find("id: planner.replica_b")
            .ok_or("missing replica B")?;
        let right = source[start..].replacen("planner.due_date", "planner.task_id", 1);
        source.replace_range(start.., &right);
        fs::write(path, source)?;
        let divergent = run()?;
        assert_eq!(
            subject(divergent.report(), "type:planner.replica_a")["metrics"]
                ["duplicationDivergence"]["value"],
            1
        );
        assert!(finding(
            divergent.report(),
            "coupling.duplication-divergence"
        ));
        self.checked
            .extend(["explicit-replica-divergence", "harmless-typed-duplication"]);
        Ok(())
    }

    fn comparisons(&mut self, report: &Value) -> Result<()> {
        let baseline = serde_json::to_string(report)?;
        let base_path = self.raw_file("baseline.json", &baseline)?;
        let baseline_args = [ARGS, &["--baseline", &base_path]].concat();
        let same = self.replay(&baseline_args, 0)?;
        let same = &same.document["couplingComparison"];
        assert_eq!(same["regressions"], 0);
        let tests = rows(same, "rows")
            .iter()
            .find(|row| row["subject"] == ROOT_ENTITY && row["metric"] == "affectedTests")
            .unwrap();
        assert_eq!(tests["state"], "incomparable");
        let bad = self.pin_path("invalid/forged-count.report.json")?;
        self.replay(&[ARGS, &["--baseline", &bad]].concat(), 1)?;

        let mut missing_witness = report.clone();
        missing_witness["witnesses"] = json!([]);
        let bad = self.file("bad-witness.json", &missing_witness)?;
        self.replay(&[ARGS, &["--baseline", &bad]].concat(), 1)?;

        let mut missing_metric = report.clone();
        missing_metric["subjects"][0]["metrics"]
            .as_object_mut()
            .unwrap()
            .shift_remove("semanticSymbolsAffected");
        let bad = self.file("missing-metric.json", &missing_metric)?;
        self.replay(&[ARGS, &["--baseline", &bad]].concat(), 1)?;
        self.checked.push("missing-metric-refuses-before-replay");

        let mut impossible = report.clone();
        subject_mut(&mut impossible, ROOT_ENTITY)["metrics"]["sharedAbstractionRadius"] =
            json!({"state": "known", "value": 1});
        let bad = self.file("non-type-radius.json", &impossible)?;
        self.replay(&[ARGS, &["--baseline", &bad]].concat(), 1)?;

        for (name, field, value) in [
            (
                "extra-report.json",
                "extra",
                json!({"state": "known", "value": 1}),
            ),
            (
                "bad-state.json",
                "affectedTests",
                json!({"state": "unknown", "value": 0}),
            ),
        ] {
            let mut bad = report.clone();
            bad["subjects"][0]["metrics"][field] = value;
            self.contracts.rejects("report", &bad);
            let path = self.file(name, &bad)?;
            self.replay(&[ARGS, &["--baseline", &path]].concat(), 1)?;
        }

        let mut profile = report["profile"].clone();
        profile["profileId"] = json!("strict");
        profile["gate"] = json!({
            "mode": "strict", "failOn": ["baseline-regression"],
            "baselineReadyRef": {"state": "known", "value": sha256(&baseline)},
        });
        profile["project"]["regressionLimits"] = json!([{
            "metric": "fanInSymbols", "absoluteIncrease": 0, "relativeIncrease": {"state": "unknown"},
        }]);
        let profile_path = self.file("strict.json", &profile)?;
        let selected = ["--coupling-profile", "strict", "--profiles", &profile_path];
        let first = self.replay(&[ARGS, &selected].concat(), 3)?;
        assert_eq!(first.document["status"], "denied");
        assert!(!rows(first.report(), "subjects").is_empty());

        let candidate = self.work.path().join("candidate");
        copy_tree(&self.root.join(PLANNER), &candidate)?;
        let path = candidate.join("lekalo/modules/planner/entities.yaml");
        let original = fs::read_to_string(&path)?;
        let updated = original.replacen(
            "name: from\n        type: \"planner.due_date\"",
            "name: from\n        type: \"planner.task\"",
            1,
        );
        assert_ne!(original, updated, "candidate source edit was applied");
        fs::write(path, updated)?;
        let args = [
            [
                "coupling",
                "--symbol",
                "planner.task",
                "--project",
                "candidate",
            ]
            .as_slice(),
            &selected,
            &["--baseline", &base_path],
        ]
        .concat();
        let before = snapshot_files(&candidate)?;
        let denied = self.run_fixture(&args, 3)?;
        assert_eq!(
            snapshot_files(&candidate)?,
            before,
            "denial preserves the project"
        );
        assert!(rows(&denied.document, "reasonCodes").contains(&json!("coupling.policy-denied")));
        assert_eq!(
            subject(denied.report(), ROOT_ENTITY)["metrics"]["fanInSymbols"]["value"],
            7
        );
        assert!(
            denied.document["payload"]["couplingComparison"]["regressions"]
                .as_u64()
                .unwrap()
                > 0
        );
        profile["project"]["regressionLimits"][0]["absoluteIncrease"] = json!(1);
        self.file("strict.json", &profile)?;
        assert_eq!(self.run_fixture(&args, 0)?.document["status"], "valid");
        profile["project"]["regressionLimits"][0]["metric"] = json!("affectedTests");
        self.file("strict.json", &profile)?;
        self.run_fixture(&args, 3)?;
        self.checked.extend([
            "strict-baseline-regression",
            "equality-passes",
            "unknown-required-denies",
            "denial-retains-report",
            "read-only-producer",
        ]);
        Ok(())
    }

    fn custody(&mut self, report: &Value) -> Result<()> {
        let unknown = self.file(
            "unknown-profile.json",
            &self.fixture("invalid/unknown-member.profile.json")?,
        )?;
        let inspect = |path: &str, exit| {
            self.replay(
                &[
                    ARGS,
                    &["--coupling-profile", "advisory", "--profiles", path],
                ]
                .concat(),
                exit,
            )
        };
        inspect(&unknown, 1)?;
        let duplicate = serde_json::to_string(&report["profile"])?.replacen(
            "\"profileId\":\"advisory\"",
            "\"profileId\":\"advisory\",\"profileId\":\"advisory\"",
            1,
        );
        let duplicate = self.raw_file("duplicate.json", &duplicate)?;
        inspect(&duplicate, 1)?;
        let mut future = report["profile"].clone();
        future["schemaVersion"] = json!("lekalo/coupling-profile/v99.0.0");
        let future = self.file("future.json", &future)?;
        inspect(&future, 5)?;

        let file = self.pin_path("golden/planner.change-input.json")?;
        let changed = self.replay(
            &["coupling", "--changed-input", &file, "--project", PLANNER],
            0,
        )?;
        assert_eq!(changed.report()["scope"]["kind"], "changed");
        let conflicts = &changed.report()["planning"]["runtimeConflicts"];
        assert_eq!(conflicts["state"], "known");
        let conflicts: Value = serde_json::from_str(text(&conflicts["value"]))?;
        assert_eq!(conflicts["coverage"], "declared-only");
        self.checked.push("affected-operations-use-effects-owner");
        let file = self.pin_path("invalid/traversal.change-input.json")?;
        self.replay(
            &["coupling", "--changed-input", &file, "--project", PLANNER],
            1,
        )?;
        self.checked.extend([
            "duplicate-keys-fail",
            "unsupported-version",
            "typed-change-input",
            "closed-schemas",
        ]);

        let formatting = self.work.path().join("formatting");
        copy_tree(&self.root.join(PLANNER), &formatting)?;
        for name in snapshot_files(&formatting)?
            .keys()
            .filter(|name| name.extension().is_some_and(|ext| ext == "yaml"))
        {
            let file = formatting.join(name);
            let source = fs::read_to_string(&file)?;
            fs::write(
                file,
                format!("# whitespace control\n\n{}", source.replace('\n', "\r\n")),
            )?;
        }
        let formatted = self.run_fixture(
            &[
                "coupling",
                "--symbol",
                "planner.task",
                "--project",
                "formatting",
            ],
            0,
        )?;
        assert_eq!(formatted.report(), report);
        self.checked.push("formatting-invariant");

        let split = self.work.path().join("split");
        copy_tree(&self.root.join(PLANNER), &split)?;
        let path = split.join("lekalo/modules/planner/entities.yaml");
        let original = fs::read_to_string(&path)?;
        let rules = Regex::new("(?m)^  - id:")?;
        let definitions: Vec<_> = rules.find_iter(&original).map(|row| row.start()).collect();
        assert!(definitions.len() > 1);
        let index = definitions.get(2).copied().unwrap_or(original.len());
        fs::write(&path, &original[..index])?;
        let commands = path.with_file_name("commands.yaml");
        fs::write(
            &commands,
            format!("{}\n{}", fs::read_to_string(&commands)?, &original[index..]),
        )?;
        let invalid = self.run_fixture(
            &["coupling", "--symbol", "planner.task", "--project", "split"],
            1,
        )?;
        assert!(rows(&invalid.document, "reasonCodes").contains(&json!("ir.kind-placement")));
        self.checked.push("canonical-placement-remains-enforced");

        let planned = self.replay(&[ARGS, &["--context-budget", "1"]].concat(), 0)?;
        let context = &planned.report()["planning"]["contextBudget"];
        assert_eq!(context["state"], "known");
        let context: Value = serde_json::from_str(text(&context["value"]))?;
        assert_eq!(
            context["identity"],
            "dev.lekalo.context-budget-report@0.6.3"
        );
        self.checked.push("context-plan-required-facts");
        let absent = capture_for(
            Command::new(env::current_exe()?)
                .args(["coupling-gate", "--check"])
                .current_dir(self.root)
                .env("LEKALO_COUPLING_BIN", self.work.path().join("absent")),
            16 * 1024,
            Duration::from_secs(30),
        )?;
        assert!(!absent.status.success());
        assert!(String::from_utf8_lossy(&absent.stderr).contains("binary-missing"));
        self.checked.push("binary-missing-fails-closed");
        Ok(())
    }
}

fn assert_graph(report: &Value, graph: &Value) {
    // This reverse closure uses the graph export, independently of the
    // producer's subject projections and classification arithmetic.
    let roles = [
        "entity-field",
        "value-object-field",
        "event-payload",
        "command-effect",
        "effect-entity",
        "command-input",
        "query-returns",
        "query-reads",
        "endpoint-invokes",
        "effect-emits",
    ];
    let edges: Vec<_> = rows(graph, "edges")
        .iter()
        .filter(|edge| roles.contains(&text(&edge["provenance"]["referenceRole"])))
        .collect();
    let selected = subject(report, ROOT_ENTITY);
    let fan_in: BTreeSet<_> = edges
        .iter()
        .filter(|edge| edge["to"] == ROOT_ENTITY && edge["from"] != ROOT_ENTITY)
        .map(|edge| text(&edge["from"]))
        .collect();
    let fan_out: BTreeSet<_> = edges
        .iter()
        .filter(|edge| edge["from"] == ROOT_ENTITY && edge["to"] != ROOT_ENTITY)
        .map(|edge| text(&edge["to"]))
        .collect();
    assert_eq!(selected["fanIn"], json!(fan_in));
    assert_eq!(selected["fanOut"], json!(fan_out));
    let mut reachable = BTreeSet::from([ROOT_ENTITY]);
    loop {
        let prior = reachable.len();
        for edge in &edges {
            if reachable.contains(text(&edge["to"])) {
                reachable.insert(text(&edge["from"]));
            }
        }
        if reachable.len() == prior {
            break;
        }
    }
    let classified: BTreeSet<_> = [
        "publicContracts",
        "internalSymbols",
        "supportingSymbols",
        "unclassifiedSymbols",
    ]
    .into_iter()
    .flat_map(|key| rows(&selected["impact"], key).iter().map(text))
    .collect();
    assert_eq!(classified, reachable);
    for (field, count) in [
        ("fanInSymbols", 6),
        ("fanOutSymbols", 5),
        ("fanInModules", 0),
        ("publicContractsAffected", 8),
        ("sharedMutableResources", 1),
    ] {
        assert_eq!(selected["metrics"][field]["value"], count, "{field}");
    }
    assert_eq!(selected["metrics"]["affectedTests"]["state"], "unknown");
    assert_eq!(
        selected["metrics"]["affectedTargets"]["state"],
        "unsupported"
    );
    assert_eq!(report["profile"]["gate"]["mode"], "advisory");
    assert!(!finding(report, "coupling.fan-exceeded"));
    assert_eq!(
        subject(report, "project:planner")["metrics"]["publicContractsAffected"]["value"],
        8
    );
    for witness in rows(report, "witnesses") {
        for edge in rows(witness, "edges") {
            assert!(rows(graph, "edges").iter().any(|entry| {
                let key = format!(
                    "{}|{}|{}|{}",
                    text(&entry["from"]),
                    text(&entry["relation"]),
                    text(&entry["to"]),
                    entry["occurrence"]
                        .as_str()
                        .map_or_else(|| entry["occurrence"].to_string(), str::to_owned)
                );
                edge["key"] == key && edge["role"] == entry["provenance"]["referenceRole"]
            }));
        }
    }
    assert!(rows(report, "suggestions")
        .iter()
        .all(|suggestion| suggestion["applied"] == false
            && !rows(suggestion, "witnessRefs").is_empty()
            && rows(suggestion, "preserve").contains(&json!("invariants-ownership"))));
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let mut gate = Gate::new(root)?;
    let checked = root.join(FIXTURE);
    let tree = snapshot_files(&checked)?;
    let result = (|| {
        gate.preflight()?;
        let report = gate.baseline()?;
        let evidence = gate.evidence(&report)?;
        gate.replicas(&evidence)?;
        gate.comparisons(&report)?;
        gate.custody(&report)?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })();
    assert_eq!(
        snapshot_files(&checked)?,
        tree,
        "coupling gate preserves the checkout fixtures"
    );
    result?;
    Ok(json!({
        "ok": true, "gate": "coupling-contracts", "validator": "boon",
        "schemas": SCHEMAS.len(), "checks": gate.checked.len(), "checked": gate.checked,
    }))
}
