use crate::ai_lint_fixture::{
    add_edge, canonical, diagnostic, document, hash, known, read, rows, select, select_mut,
    unknown, Project, FIXTURES, RULES, VERSION,
};
use lekalo_contract_gates::{
    capture_for, check_status, separate_pattern_assertions, sha256, Contracts, Result,
    SchemaResource,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

const FAMILIES: &[&str] = &["report", "evidence", "config", "waivers", "comparison"];
const PRODUCTS: &[&str] = &[
    "0.6.4", "0.6.5", "0.8.0", "0.8.14", "0.8.15", "0.9.0", "1.0.0", "1.1.0", "1.2.0", "1.3.0",
    "1.3.1", "1.3.2", "1.3.3", "1.3.4", "1.3.5", "1.3.6", "1.3.7", "1.3.8", "1.3.9",
];
const PINNED_GOLDENS: &[&str] = &[
    "report",
    "report-waived",
    "waivers",
    "comparison",
    "comparison-incomparable",
];
const TARGET: &str = "node-typescript";
const INVALID: &str = "ai-lint.input-invalid";
const WAIVER_INVALID: &str = "ai-lint.waiver-invalid";
type Mutation = fn(&mut Value);

pub(super) fn verify(family: &str, write: bool) -> Result<Value> {
    let root = env::current_dir()?;
    let gate = Gate::new(&root, write)?;
    let project = Project::create(&root, &gate.binary)?;
    match family {
        "report" => {
            crate::lint_schemas::ai_lint(true)?;
            crate::protocol_predecessors::ai_lint(true)?;
            gate.report(&project)?;
        }
        "evidence" => crate::ai_lint_evidence_gate::verify(&gate.schemas, &project, |evidence| {
            gate.golden("evidence", "evidence", evidence)
        })?,
        "config" => gate.config(&project)?,
        "waivers" => {
            gate.waivers(&project)?;
        }
        "comparison" => gate.comparison(&project)?,
        _ => return Err(format!("unknown AI lint contract family {family}").into()),
    }
    Ok(json!({"ok": true, "family": format!("ai-lint-{family}"), "schema": VERSION, "live": true}))
}

struct Gate<'a> {
    root: &'a Path,
    binary: PathBuf,
    schemas: Contracts,
    product: String,
    write: bool,
}

impl<'a> Gate<'a> {
    fn new(root: &'a Path, write: bool) -> Result<Self> {
        let binary = match env::var_os("LEKALO_BIN") {
            Some(path) => std::path::absolute(path)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
        let product = manifest
            .split_once("[workspace.package]")
            .and_then(|(_, package)| {
                package
                    .lines()
                    .skip(1)
                    .take_while(|line| !line.starts_with('['))
                    .find_map(|line| line.trim().strip_prefix("version = \"")?.strip_suffix('"'))
            })
            .filter(|value| PRODUCTS.contains(value))
            .ok_or("explicit product golden admission required")?;
        let version = capture_for(
            Command::new(&binary).arg("--version").current_dir(root),
            4096,
            Duration::from_secs(10),
        )?;
        check_status(&version, &["--version"], 0)?;
        assert_eq!(
            std::str::from_utf8(&version.stdout)?.trim(),
            format!("lekalo {product}")
        );
        let provenance = read(root, "tests/fixtures/fixture-provenance.json")?;
        let mut resources = Vec::new();
        for &family in FAMILIES {
            let name = format!("ai-lint-{family}");
            assert_eq!(
                select(&provenance["families"], "family", &name)["origin"],
                "synthetic"
            );
            let mut resource = SchemaResource::read(
                root,
                family,
                &format!("{name}.schema.v{VERSION}.json"),
                None,
            )?;
            // Any dot segment excluded by the first lookahead also ends in a dot.
            separate_pattern_assertions(
                &mut resource.document,
                &[(
                    r"^(?!.*(?:^|/)\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
                    r"^[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
                    r"\.(?:/|$)",
                )],
            );
            resources.push(resource);
        }
        Ok(Self {
            root,
            binary,
            schemas: Contracts::compile(resources)?,
            product: product.to_owned(),
            write,
        })
    }

    fn golden(&self, family: &str, name: &str, value: &Value) -> Result<()> {
        let directory = self
            .root
            .join(FIXTURES)
            .with_file_name(format!("ai-lint-{family}"))
            .join("golden");
        let legacy_path = directory.join(format!("{name}.json"));
        let path = if self.product != "0.6.4" && PINNED_GOLDENS.contains(&name) {
            self.schemas
                .validate(family, &serde_json::from_slice(&fs::read(legacy_path)?)?)?;
            directory.join(format!("{name}.product-{}.json", self.product))
        } else {
            legacy_path
        };
        let bytes = canonical(value) + "\n";
        if self.write {
            fs::create_dir_all(directory)?;
            fs::write(path, bytes)?;
        } else if fs::read(&path)? != bytes.as_bytes() {
            return Err(format!("golden drift: {}", path.display()).into());
        }
        Ok(())
    }

    fn report(&self, project: &Project) -> Result<()> {
        let evidence = project.all_evidence(TARGET)?;
        let php_evidence = project.all_evidence("php-laravel")?;
        let attachments = project.attachments()?;
        let evidence_file = project.write("evidence.json", &evidence)?;
        let php_file = project.write("php-evidence.json", &php_evidence)?;
        let args = [
            ["--evidence", &evidence_file, "--evidence", &php_file].as_slice(),
            &attachments.args(),
        ]
        .concat();
        let reply = project.configured(&args, "valid")?;
        let report = &reply.report;
        self.schemas.validate("report", report)?;
        self.schemas.validate("evidence", &evidence)?;
        self.schemas.validate("evidence", &php_evidence)?;
        let findings = rows(report, "findings");
        for &rule in RULES {
            select(&report["findings"], "ruleId", rule);
            assert!(
                diagnostic(&reply.envelope, rule),
                "missing diagnostic for {rule}"
            );
        }
        assert!(rows(&reply.envelope, "diagnostics")
            .iter()
            .all(|d| d["registry_version"] == VERSION));
        assert!(
            !canonical(report).contains("src/events.ts"),
            "default report privacy"
        );
        for finding in findings {
            assert!(!rows(finding, "evidence").is_empty());
            assert_eq!(finding["scope"], json!(["planner"]));
            assert!(finding["conditionDigest"]
                .as_str()
                .is_some_and(|s| !s.is_empty()));
            assert_eq!(finding["disposition"], "active");
            assert!(!finding["alternative"].is_null());
            if finding["ruleId"].as_str().unwrap().starts_with("hidden.") {
                assert_ne!(finding["claim"], "verified-behavior");
            }
        }
        assert_eq!(report["summary"]["verifiedEffects"], 0);
        assert_eq!(
            &project.configured(&args, "valid")?.report,
            report,
            "determinism"
        );
        self.golden("report", "report", report)?;
        self.golden("evidence", "evidence", &evidence)?;
        self.golden("evidence", "evidence-php", &php_evidence)?;
        self.golden("config", "config", &project.policy)?;
        let check = project.configured(
            &[args.as_slice(), &["--lint-profile", "ci", "--check"]].concat(),
            "denied",
        )?;
        assert!(diagnostic(&check.envelope, "ai-lint.policy-denied"));
        project.configured(
            &[args.as_slice(), &["--lint-profile", "ci"]].concat(),
            "valid",
        )?;
        let spans = project.configured(&[args.as_slice(), &["--spans"]].concat(), "valid")?;
        assert!(canonical(&spans.envelope["sourceLocations"]).contains("src/events.ts"));
        let off = project
            .configured(
                &[args.as_slice(), &["--lint-profile", "off"]].concat(),
                "valid",
            )?
            .report;
        assert_eq!(off["summary"]["raw"], 0);
        assert!(rows(&off, "coverage")
            .iter()
            .all(|row| row["state"] == "disabled"));
        let gap = project.configured(&[], "valid")?.report;
        assert!(rows(&gap, "coverage")
            .iter()
            .any(|row| row["state"] == "unknown"));
        assert_eq!(gap["summary"]["verifiedEffects"], 0);
        Ok(())
    }

    fn config(&self, project: &Project) -> Result<()> {
        let policy = &project.policy;
        self.schemas.validate("config", policy)?;
        self.golden("config", "config", policy)?;
        let mutations: &[Mutation] = &[
            |v| v["extra"] = json!(1),
            |v| v["profiles"][0]["rules"][0]["severity"] = known("error"),
            |v| v["profiles"][0]["rules"][0]["id"] = json!("unknown.rule"),
            |v| v["profiles"].as_array_mut().unwrap().reverse(),
            |v| v["profiles"][0]["gate"]["minimumConfidence"] = json!("low"),
            |v| v["profiles"][0]["gate"]["requiredCoverage"] = json!(["unregistered.rule"]),
        ];
        for mutate in mutations {
            let mut invalid = policy.clone();
            mutate(&mut invalid);
            let path = project.write("invalid-config.json", &invalid)?;
            project.refusal(&["--config", &path], INVALID, "invalid")?;
        }
        let mut unsupported = policy.clone();
        unsupported["schemaVersion"] = json!("lekalo/ai-lint-config/v999");
        let path = project.write("wrong-version.json", &unsupported)?;
        project.refusal(
            &["--config", &path],
            "ai-lint.version-unsupported",
            "unsupported-version",
        )?;
        let evidence = project.all_evidence(TARGET)?;
        let attachments = project.attachments()?;
        let evidence_path = project.write("config-evidence.json", &evidence)?;
        let args = [
            ["--evidence", &evidence_path].as_slice(),
            &attachments.args(),
        ]
        .concat();

        let mut related = policy.clone();
        related["relatedWriterGroups"] = json!([{
            "resource": "planner.task", "field": "state",
            "operations": ["planner.edit_task_cmd", "planner.focus_task"],
            "owner": "task-owner", "reason": "One coordinated workflow.",
        }]);
        related["profiles"][0]["thresholds"]["uncoveredWriterGroups"] = known(1);
        let path = project.write("related.json", &related)?;
        let grouped = project
            .lint(&[["--config", &path].as_slice(), &args].concat(), "valid")?
            .report;
        assert!(!rows(&grouped, "findings")
            .iter()
            .any(|f| f["ruleId"] == "ambiguity.scattered-state-writes"));

        let mut downgraded = policy.clone();
        for rule in downgraded["profiles"][1]["rules"].as_array_mut().unwrap() {
            rule["severity"] = known("info");
        }
        let path = project.write("info.json", &downgraded)?;
        let info = project
            .lint(
                &[
                    ["--config", &path].as_slice(),
                    &args,
                    &["--lint-profile", "ci", "--check"],
                ]
                .concat(),
                "valid",
            )?
            .report;
        assert!(rows(&info, "findings")
            .iter()
            .all(|f| f["severity"] == "info"));

        let mut required = policy.clone();
        required["profiles"][1]["gate"]["requiredCoverage"] = json!(["hidden.observer-write"]);
        let path = project.write("required.json", &required)?;
        project.lint(
            &["--config", &path, "--lint-profile", "ci", "--check"],
            "denied",
        )?;

        let duplicate =
            canonical(policy).replacen("\"profiles\":", "\"profiles\":[],\"profiles\":", 1);
        let path = project.write_raw("duplicate.json", duplicate)?;
        project.refusal(&["--config", &path], INVALID, "invalid")?;

        let mut null = policy.clone();
        null["profiles"][0]["thresholds"]["nativeCallDepth"] = Value::Null;
        self.schemas.rejects("config", &null);
        let path = project.write("null.json", &null)?;
        project.refusal(&["--config", &path], INVALID, "invalid")?;
        Ok(())
    }

    fn waivers(&self, project: &Project) -> Result<WaiverRun> {
        let evidence = project.all_evidence(TARGET)?;
        let attachments = project.attachments()?;
        let evidence_path = project.write("waiver-input.json", &evidence)?;
        let mut args = vec!["--evidence".to_owned(), evidence_path];
        args.extend(attachments.args().into_iter().map(str::to_owned));
        let input: Vec<_> = args.iter().map(String::as_str).collect();
        let report = project.configured(&input, "valid")?.report;
        let entries: Vec<_> = rows(&report, "findings").iter().enumerate().map(|(index, finding)| json!({
            "id": format!("waiver-{index}"), "ruleId": finding["ruleId"], "subject": finding["subject"],
            "target": finding["target"], "conditionDigest": finding["conditionDigest"],
            "owner": "issue-76-owner", "reason": "Intentional fixture exception with exact semantic scope.",
            "expiresOn": known("2026-10-03"), "sourceDigest": unknown(),
        })).collect();
        let waiver = document(
            "waivers",
            json!({"configRef": hash(&project.policy), "entries": entries}),
        );
        self.schemas.validate("waivers", &waiver)?;
        self.golden("waivers", "waivers", &waiver)?;
        let path = project.write("waivers.json", &waiver)?;
        let result = project
            .configured(
                &[
                    input.as_slice(),
                    &["--waivers", &path, "--as-of", "2026-10-03"],
                ]
                .concat(),
                "valid",
            )?
            .report;
        assert_eq!(result["summary"]["raw"], report["summary"]["raw"]);
        assert_eq!(result["summary"]["active"], 0);
        assert_eq!(result["summary"]["waived"], result["summary"]["raw"]);
        self.golden("report", "report-waived", &result)?;
        let expired = project
            .configured(
                &[
                    input.as_slice(),
                    &["--waivers", &path, "--as-of", "2026-10-04"],
                ]
                .concat(),
                "valid",
            )?
            .report;
        assert_eq!(expired["summary"]["waived"], 0);
        let check = |extra: &[&str]| {
            project.refusal(
                &[
                    ["--config", project.policy_path.as_str()].as_slice(),
                    &input,
                    extra,
                ]
                .concat(),
                WAIVER_INVALID,
                "invalid",
            )
        };
        check(&["--waivers", &path])?;
        let mut conflict = waiver.clone();
        let mut duplicate = conflict["entries"][0].clone();
        duplicate["id"] = json!("duplicate-scope");
        conflict["entries"].as_array_mut().unwrap().push(duplicate);
        let path = project.write("conflict.json", &conflict)?;
        check(&["--waivers", &path, "--as-of", "2026-10-03"])?;
        for (field, value) in [
            ("subject", json!("*")),
            ("reason", json!(" ")),
            ("expiresOn", known("2026-02-30")),
        ] {
            let mut invalid = waiver.clone();
            invalid["entries"][0][field] = value;
            let path = project.write("bad-waiver.json", &invalid)?;
            check(&["--waivers", &path, "--as-of", "2026-10-03"])?;
        }
        let mut permanent = waiver.clone();
        for entry in permanent["entries"].as_array_mut().unwrap() {
            entry["expiresOn"] = unknown();
        }
        let path = project.write("permanent.json", &permanent)?;
        let applied = project
            .configured(&[input.as_slice(), &["--waivers", &path]].concat(), "valid")?
            .report;
        assert_eq!(applied["summary"]["waived"], report["summary"]["raw"]);
        let mut foreign = permanent;
        for entry in foreign["entries"].as_array_mut().unwrap() {
            entry["target"] = json!("php-laravel");
        }
        let path = project.write("foreign-waivers.json", &foreign)?;
        let applied = project
            .configured(&[input.as_slice(), &["--waivers", &path]].concat(), "valid")?
            .report;
        assert_eq!(applied["summary"]["waived"], 0);
        let mut changed = waiver;
        for entry in changed["entries"].as_array_mut().unwrap() {
            entry["conditionDigest"] = json!(sha256("changed"));
        }
        let path = project.write("changed-waiver.json", &changed)?;
        let stale = project
            .configured(
                &[
                    input.as_slice(),
                    &["--waivers", &path, "--as-of", "2026-10-03"],
                ]
                .concat(),
                "valid",
            )?
            .report;
        assert_eq!(stale["summary"]["waived"], 0);
        assert!(rows(&stale, "waiverAudit")
            .iter()
            .all(|entry| entry["disposition"] == "condition-changed"));
        Ok(WaiverRun {
            report,
            result,
            args,
        })
    }

    fn comparison(&self, project: &Project) -> Result<()> {
        let WaiverRun {
            report,
            result,
            args,
        } = self.waivers(project)?;
        let input: Vec<_> = args.iter().map(String::as_str).collect();
        let base = project.write("baseline.json", &report)?;
        let compare = |args: &[&str], baseline: &str| {
            Ok::<_, Box<dyn std::error::Error>>(
                project
                    .configured(&[args, &["--baseline", baseline]].concat(), "valid")?
                    .report["comparison"]["value"]
                    .clone(),
            )
        };

        let same = compare(&input, &base)?;
        self.schemas.validate("comparison", &same)?;
        assert_eq!(same["comparable"], true);
        assert_eq!(same["regression"]["value"], false);
        self.golden("comparison", "comparison", &same)?;

        let waived = project.write("waived-baseline.json", &result)?;
        let churn = compare(&input, &waived)?;
        assert_eq!(churn["regression"]["value"], false);
        assert!(rows(&churn, "deltas")
            .iter()
            .any(|d| d["active"].as_i64().unwrap() > 0 && d["raw"] == 0));
        let gap = compare(&[], &base)?;
        assert_eq!(gap["comparable"], false);
        assert_eq!(gap["regression"]["state"], "unknown");
        self.golden("comparison", "comparison-incomparable", &gap)?;

        let before = fs::read(&base)?;
        let mut next = project.all_evidence(TARGET)?;
        next["pins"]["revision"] = known("b".repeat(40));
        let mut attachments = project.attachments()?;
        let next_trace: Value = serde_json::from_str(
            &attachments
                .trace
                .to_string()
                .replace(&"a".repeat(40), &"b".repeat(40)),
        )?;
        attachments.trace_path = project.write("next-trace.json", &next_trace)?;
        let compare_next = |name, evidence: &Value| {
            let input_path = project.write(name, evidence)?;
            compare(
                &[["--evidence", &input_path].as_slice(), &attachments.args()].concat(),
                &base,
            )
        };
        let compared = compare_next("next-revision.json", &next)?;
        assert_eq!(compared["comparable"], true);
        assert_eq!(compared["regression"]["value"], false);
        assert_eq!(fs::read(&base)?, before, "immutable baseline");

        let mut confidence_only = next.clone();
        let binding = select_mut(
            &mut confidence_only["records"],
            "kind",
            "binding-candidates",
        );
        binding["confidence"] = json!("high");
        for candidate in binding["candidates"].as_array_mut().unwrap() {
            candidate["confidence"] = json!("high");
        }
        let churn = compare_next("confidence-only.json", &confidence_only)?;
        assert_eq!(churn["regression"]["value"], false);
        assert_eq!(
            rows(&churn, "deltas")
                .iter()
                .filter(|d| d["rule"] == "ambiguity.multiple-resolutions")
                .map(|d| d["raw"].as_i64().unwrap())
                .sum::<i64>(),
            0
        );
        let mut deeper = next.clone();
        add_edge(&mut deeper, "call", 3);
        let deepened = compare_next("deeper.json", &deeper)?;
        assert_eq!(deepened["regression"]["value"], true);
        assert!(rows(&deepened, "depthDeltas")
            .iter()
            .any(|d| d["dimension"] == "native-call" && d["change"] == 1));

        let mut fewer = next;
        select_mut(&mut fewer["records"], "kind", "binding-candidates")["candidates"]
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
        let improved = compare_next("unambiguous.json", &fewer)?;
        assert!(rows(&improved, "deltas")
            .iter()
            .any(|d| d["rule"] == "ambiguity.multiple-resolutions" && d["raw"] == -1));
        assert_eq!(improved["regression"]["value"], false);

        let invalid = |path: &str| {
            project.refusal(
                &["--config", &project.policy_path, "--baseline", path],
                INVALID,
                "invalid",
            )
        };
        let mut bad = report.clone();
        bad["summary"]["raw"] = json!(bad["summary"]["raw"].as_u64().unwrap() + 1);
        invalid(&project.write("bad-baseline.json", &bad)?)?;
        let mut overflow = report.clone();
        overflow["depths"][0]["maximum"] = known(31);
        let oversized = canonical(&overflow).replacen(
            "\"maximum\":{\"state\":\"known\",\"value\":31}",
            "\"maximum\":{\"state\":\"known\",\"value\":18446744073709551615}",
            1,
        );
        invalid(&project.write_raw("overflow-baseline.json", oversized)?)?;
        let mut metrics = report.clone();
        metrics["metrics"].as_array_mut().unwrap().reverse();
        invalid(&project.write("unordered-baseline.json", &metrics)?)?;

        let mut regression = report;
        regression["findings"] = json!([]);
        for metric in regression["metrics"].as_array_mut().unwrap() {
            for field in ["raw", "active", "waived"] {
                metric[field] = json!(0);
            }
        }
        for field in [
            "raw",
            "active",
            "waived",
            "possibleEffects",
            "ambiguitySets",
        ] {
            regression["summary"][field] = json!(0);
        }
        let clean = project.write("clean-baseline.json", &regression)?;
        let deterioration = compare(&input, &clean)?;
        assert_eq!(deterioration["regression"]["value"], true);
        assert!(rows(&deterioration, "deltas")
            .iter()
            .any(|d| d["raw"].as_i64().unwrap() > 0));
        Ok(())
    }
}

struct WaiverRun {
    report: Value,
    result: Value,
    args: Vec<String>,
}
