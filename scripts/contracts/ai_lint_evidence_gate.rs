use crate::ai_lint_fixture::{
    add, add_edge, diagnostic, hash, known, rows, select, select_mut, unknown, Project,
};
use lekalo_contract_gates::{sha256, Contracts, Result};
use serde_json::{json, Value};
use std::fs;

const TARGET: &str = "node-typescript";
const DEPTH: &str = "indirection.depth-exceeded";
const OWNER: &str = "hidden.path-without-trace-owner";
const OBSERVER: &str = "hidden.observer-write";
const UNDECLARED: &str = "hidden.undeclared-effect";

fn effect_rule(mechanism: &str) -> &str {
    if mechanism == "observer" {
        OBSERVER
    } else {
        UNDECLARED
    }
}

fn coverage<'a>(report: &'a Value, rule: &str) -> &'a Value {
    rows(report, "coverage")
        .iter()
        .find(|row| row["target"] == TARGET && row["rule"] == rule)
        .unwrap_or_else(|| panic!("missing evidence coverage for {rule}"))
}

fn effect_actions(schemas: &Contracts, project: &Project, evidence: &Value) -> Result<()> {
    // Unavailable actions cannot prove that a current declaration is missing.
    let mut policy = project.policy.clone();
    for profile in policy["profiles"].as_array_mut().unwrap() {
        profile["thresholds"] = json!({
            "semanticDependencyDepth": unknown(), "nativeCallDepth": unknown(), "uncoveredWriterGroups": unknown(),
        });
    }
    let config = project.write("effect-action-config.json", &policy)?;
    for mechanism in ["observer", "direct"] {
        let rule = effect_rule(mechanism);
        for state in ["known", "unknown", "unsupported", "withheld"] {
            let mut control = evidence.clone();
            let mut effect = rows(evidence, "records")
                .iter()
                .find(|row| row["kind"] == "effect" && row["mechanism"] == mechanism)
                .unwrap()
                .clone();
            control["records"] = json!([]);
            effect["subject"] = json!("planner.edit_task_cmd");
            effect["nativeId"] = json!(format!("fixture/edit-{mechanism}"));
            effect["semanticSymbol"] = known("planner.edit_task_cmd");
            effect["operation"] = known("planner.edit_task_cmd");
            effect["key"] = if state == "known" {
                known("update")
            } else {
                json!({"state": state})
            };
            add(&mut control, effect.clone());
            schemas.validate("evidence", &control)?;
            let file = project.write("effect-action.json", &control)?;
            let args = ["--config", &config, "--evidence", &file];
            let result = project.lint(&args, "valid")?;
            let ci = project.lint(
                &[args.as_slice(), &["--lint-profile", "ci", "--check"]].concat(),
                "valid",
            )?;
            for report in [&result.report, &ci.report] {
                assert!(
                    !rows(report, "findings")
                        .iter()
                        .any(|f| f["ruleId"] == OBSERVER || f["ruleId"] == UNDECLARED),
                    "{mechanism}/{state} cannot prove undeclared effect"
                );
                let row = coverage(report, rule);
                assert_eq!(
                    row["state"],
                    if state == "known" {
                        "complete"
                    } else {
                        "partial"
                    }
                );
                if state != "known" {
                    assert!(rows(row, "limitations")
                        .contains(&json!("effect-comparison-input-unavailable")));
                }
            }
            if state == "known" {
                effect["key"] = known("create");
                control["records"] = json!([]);
                add(&mut control, effect);
                let file = project.write("known-missing-action.json", &control)?;
                let missing = project
                    .lint(
                        &[
                            "--config",
                            &config,
                            "--evidence",
                            &file,
                            "--lint-profile",
                            "ci",
                            "--check",
                        ],
                        "denied",
                    )?
                    .report;
                select(&missing["findings"], "ruleId", rule);
            } else {
                assert!(diagnostic(&ci.envelope, "ai-lint.coverage-incomplete"));
            }
        }
    }
    Ok(())
}

pub(super) fn verify(
    schemas: &Contracts,
    project: &Project,
    golden: impl FnOnce(&Value) -> Result<()>,
) -> Result<()> {
    let evidence = project.all_evidence(TARGET)?;
    schemas.validate("evidence", &evidence)?;
    golden(&evidence)?;
    let attachments = project.attachments()?;
    let run = |file: &str| {
        project.configured(
            &[["--evidence", file].as_slice(), &attachments.args()].concat(),
            "valid",
        )
    };
    let live = run(&project.write("input.json", &evidence)?)?.report;
    let observer = select(&live["findings"], "ruleId", OBSERVER);
    assert_eq!(observer["confidence"], "high");
    assert_eq!(observer["claim"], "possible-behavior");

    effect_actions(schemas, project, &evidence)?;
    let mut low = evidence.clone();
    select_mut(&mut low["records"], "mechanism", "observer")["activation"][2]["confidence"] =
        json!("low");
    let report = run(&project.write("low.json", &low)?)?.report;
    assert_eq!(
        select(&report["findings"], "ruleId", OBSERVER)["severity"],
        "info"
    );

    let mut low_depth = evidence.clone();
    for record in low_depth["records"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|row| row["kind"] == "native-edge")
    {
        record["confidence"] = json!("low");
    }
    let file = project.write("low-depth.json", &low_depth)?;
    let low_native = project.configured(&["--evidence", &file], "valid")?.report;
    let finding = rows(&low_native, "findings")
        .iter()
        .find(|f| f["ruleId"] == DEPTH && f["target"] == TARGET)
        .unwrap();
    assert_eq!(finding["confidence"], "low");
    assert_eq!(finding["severity"], "info");

    for (field, value) in [
        ("confidence", json!("unknown")),
        ("value", unknown()),
        ("currency", json!("stale")),
    ] {
        let mut missing = evidence.clone();
        select_mut(&mut missing["records"], "kind", "native-edge")[field] = value;
        let file = project.write("incomplete-depth.json", &missing)?;
        let report = project.configured(&["--evidence", &file], "valid")?.report;
        assert_eq!(
            select(&report["depths"], "dimension", "native-call")["maximum"]["state"],
            "unknown"
        );
        assert_eq!(coverage(&report, DEPTH)["state"], "partial");
        assert!(!rows(&report, "findings")
            .iter()
            .any(|f| f["ruleId"] == DEPTH && f["target"] == TARGET));
    }

    let mut bounded = project.evidence(TARGET)?;
    for index in 0..33 {
        add_edge(&mut bounded, "bounded", index);
    }
    let mut policy = project.policy.clone();
    for profile in policy["profiles"].as_array_mut().unwrap() {
        profile["thresholds"]["semanticDependencyDepth"] = known(100);
        profile["gate"]["failOnActiveWarnings"] = json!(false);
        profile["gate"]["requiredCoverage"] = if profile["id"] == "off" {
            json!([])
        } else {
            json!([DEPTH])
        };
    }
    let config = project.write("bounded-config.json", &policy)?;
    let bounded_path = project.write("bounded-depth.json", &bounded)?;
    let denied = project
        .lint(
            &[
                "--config",
                &config,
                "--evidence",
                &bounded_path,
                "--lint-profile",
                "ci",
                "--check",
            ],
            "denied",
        )?
        .report;
    assert_eq!(
        select(&denied["depths"], "dimension", "native-call")["maximum"]["state"],
        "unknown"
    );
    let partial = coverage(&denied, DEPTH);
    assert_eq!(partial["state"], "partial");
    assert!(rows(partial, "limitations").contains(&json!("native-depth-incomplete-or-bounded")));

    let negatives: &[fn(&mut Value)] = &[
        |v| v["pins"]["model"] = known(sha256("other-model")),
        |v| v["locations"][0]["end"] = json!(v["locations"][0]["end"].as_u64().unwrap() + 1),
        |v| v["sources"][0]["fingerprint"] = json!(sha256("stale")),
        |v| v["records"][0]["claim"] = json!("verified-behavior"),
        |v| select_mut(&mut v["records"], "kind", "effect")["claim"] = json!("structural"),
        |v| {
            select_mut(&mut v["records"], "kind", "effect")["activation"]
                .as_array_mut()
                .unwrap()
                .pop()
                .unwrap();
        },
        |v| v["coverage"][0]["examined"] = known(2),
        |v| v["records"][0]["resource"] = known("planner.absent"),
        |v| select_mut(&mut v["records"], "kind", "field-write")["field"] = known("absent"),
    ];
    for mutate in negatives {
        let mut invalid = evidence.clone();
        mutate(&mut invalid);
        let path = project.write("bad-evidence.json", &invalid)?;
        project.refusal(
            &["--config", &project.policy_path, "--evidence", &path],
            "ai-lint.input-invalid",
            "invalid",
        )?;
    }

    let mut partial = evidence.clone();
    for row in partial["coverage"].as_array_mut().unwrap() {
        row["state"] = json!("partial");
        row["limitations"] = json!(["unresolved-external"]);
    }
    let path = project.write("partial.json", &partial)?;
    let report = project.configured(&["--evidence", &path], "valid")?.report;
    assert!(!rows(&report, "findings")
        .iter()
        .any(|f| f["ruleId"] == "hidden.dispatch-without-binding"
            || f["ruleId"] == "hidden.convention-only-path"));

    let mut old = evidence.clone();
    for record in old["records"].as_array_mut().unwrap() {
        record["currency"] = json!("stale");
    }
    let path = project.write("old.json", &old)?;
    let report = project.configured(&["--evidence", &path], "valid")?.report;
    assert!(rows(&report, "findings")
        .iter()
        .all(|finding| finding["target"] != TARGET));
    assert!(rows(&report, "coverage")
        .iter()
        .any(|row| row["state"] == "partial"));

    let owned = project.attachments()?;
    let mut manifest = owned.manifest;
    manifest["artifacts"] = json!([{
        "semantic_owner": "planner.focus_task", "path": "src/events.ts", "artifact_kind": "source",
        "lifecycle": "custom", "content": {
            "algorithm": "sha256", "digest": evidence["sources"][0]["fingerprint"],
            "canonicalization": "exact-file-bytes",
        },
        "input_refs": ["planner.focus_task"], "regeneration_policy": "manual-only",
    }]);
    manifest
        .as_object_mut()
        .unwrap()
        .shift_remove("manifest_digest");
    manifest["manifest_digest"] = json!(hash(&manifest));
    let mut trace = owned.trace;
    let artifact = select_mut(&mut trace["nodes"], "nodeKind", "artifact");
    artifact["path"] = json!("src/events.ts");
    artifact["contentDigest"] = evidence["sources"][0]["fingerprint"].clone();
    artifact["ownership"] = json!("custom");
    trace["artifactManifestRef"]["digest"] = manifest["manifest_digest"].clone();
    let exact = project
        .configured(
            &[
                "--evidence",
                &project.write("owned-input.json", &evidence)?,
                "--transitions",
                &project.write("owned-transitions.json", &owned.transition)?,
                "--trace",
                &project.write("owned-trace.json", &trace)?,
                "--artifacts",
                &project.write("owned-artifacts.json", &manifest)?,
            ],
            "valid",
        )?
        .report;
    assert!(
        !rows(&exact, "findings")
            .iter()
            .any(|f| f["ruleId"] == OWNER),
        "current file + exact manifest owner + trace binding"
    );

    let original = fs::read_to_string(project.path().join("src/events.ts"))?;
    project.write_raw("src/events.ts", format!("// shifted caf? ??\n{original}"))?;
    let shifted = project.all_evidence(TARGET)?;
    let after_shift = run(&project.write("shifted.json", &shifted)?)?.report;
    let target_findings = |report: &Value| {
        rows(report, "findings")
            .iter()
            .filter(|f| f["target"] == TARGET)
            .map(|f| f["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        target_findings(&after_shift),
        target_findings(&live),
        "stable semantic identities exclude spans"
    );
    for finding in rows(&after_shift, "findings")
        .iter()
        .filter(|f| f["target"] == TARGET)
    {
        let old = select(&live["findings"], "id", finding["id"].as_str().unwrap());
        assert_ne!(
            finding["conditionDigest"], old["conditionDigest"],
            "source changes revoke target condition pins"
        );
    }
    project.write_raw("src/events.ts", original)?;
    let report = project
        .configured(
            &["--evidence", &project.write("no-trace.json", &evidence)?],
            "valid",
        )?
        .report;
    assert!(!rows(&report, "findings")
        .iter()
        .any(|f| f["ruleId"] == OWNER));
    assert!(rows(&report, "coverage")
        .iter()
        .any(|row| row["rule"] == OWNER && row["state"] == "unknown"));
    Ok(())
}
