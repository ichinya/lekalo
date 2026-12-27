use crate::{
    fix_contracts::{golden, FIX_SCHEMAS},
    harness::{check_status, repository, sha256, Project, Result},
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const FIXTURE: &str = "tests/fixtures/fix/project";
const SOURCE: &str = "lekalo";
const PROJECT_YAML: &str = "lekalo/project.yaml";
const CUSTODY: &str = ".lekalo/change-history-pin.json";

fn run(project: &mut Project, args: &[&str], expected: i32) -> Result<Value> {
    let output = project.invoke_from_checkout(&[args, &["--json"]].concat())?;
    check_status(&output, args, expected)?;
    let (active, inactive) = if matches!(expected, 1 | 5) {
        (output.stderr, output.stdout)
    } else {
        (output.stdout, output.stderr)
    };
    assert!(
        inactive.is_empty(),
        "expected status-owned stream: {args:?}"
    );
    Ok(serde_json::from_slice(&active)?)
}

fn valid(project: &mut Project, args: &[&str]) -> Result<Value> {
    let result = run(project, args, 0)?;
    project.contracts.validate("fix-result", &result)?;
    Ok(result)
}

fn snapshot(path: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    fn collect(root: &Path, path: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
        for entry in path.read_dir()? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                collect(root, &path, files)?;
            } else {
                files.insert(path.strip_prefix(root)?.to_owned(), fs::read(&path)?);
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    collect(path, path, &mut files)?;
    Ok(files)
}

fn reason(response: &Value, id: &str) {
    assert_eq!(response["reasonCodes"], json!([id]));
}

fn wire_path(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| format!("Path must be UTF-8: {}", path.display()).into())
}

fn project_arg(project: &Project, path: &str) -> Result<String> {
    let path = project.path(path);
    Ok(wire_path(path.strip_prefix(repository())?)?.replace('\\', "/"))
}

fn plan_id(plan: &Value) -> &str {
    plan["planId"].as_str().expect("plan ID")
}

fn safe(project: &mut Project, home: &str) -> Result<(Value, usize)> {
    let list = valid(project, &["fix", "--list"])?;
    assert_eq!(list["state"], "listed");
    assert!(list["recipes"][0]["preconditions"]
        .get("sourceFingerprint")
        .is_some_and(Value::is_null));
    let before = snapshot(&project.path(SOURCE))?;
    let preview = valid(project, &["fix", "--safe", "--dry-run", "--project", home])?;
    assert_eq!(preview, golden("safe-preview")?);
    assert_eq!(snapshot(&project.path(SOURCE))?, before);
    assert!(!project.path(".lekalo").exists());
    let selected = run(
        project,
        &["fix", "LEK-FORMAT-001", "--dry-run", "--project", home],
        0,
    )?;
    assert_eq!(selected, preview);
    let args = ["fix", "--safe", "--project", home];
    let human = project.invoke_from_checkout(&args)?;
    check_status(&human, &args, 0)?;
    let text = std::str::from_utf8(&human.stdout)?;
    for snippet in [
        "semantic equal: true",
        "--- lekalo/",
        "--apply --expect-plan",
    ] {
        assert!(text.contains(snippet), "{snippet}: {text}");
    }

    let no_consent = run(project, &["fix", "--safe", "--apply", "--project", home], 3)?;
    reason(&no_consent, "fix.confirmation-required");
    assert_eq!(snapshot(&project.path(SOURCE))?, before);
    let stale_pin = format!("sha256:{}", "0".repeat(64));
    let conflict = run(
        project,
        &[
            "fix",
            "--safe",
            "--apply",
            "--expect-plan",
            &stale_pin,
            "--project",
            home,
        ],
        3,
    )?;
    reason(&conflict, "fix.conflict");
    assert_eq!(snapshot(&project.path(SOURCE))?, before);

    let recipe = "bound-recipe.json";
    project.write_json(recipe, &preview["recipes"][0])?;
    let path = project.path(recipe);
    let original = fs::read(project.path(PROJECT_YAML))?;
    project.write(PROJECT_YAML, [original.as_slice(), b"\n"].concat())?;
    let drifted = snapshot(&project.path(SOURCE))?;
    let stale = run(
        project,
        &[
            "fix",
            "--recipe",
            wire_path(&path)?,
            "--apply",
            "--expect-plan",
            plan_id(&preview),
            "--project",
            home,
        ],
        3,
    )?;
    reason(&stale, "fix.precondition-failed");
    assert_eq!(snapshot(&project.path(SOURCE))?, drifted);
    assert!(!project.path("lekalo/change-history.json").exists());
    project.write(PROJECT_YAML, original)?;

    let apply = [
        "fix",
        "--safe",
        "--apply",
        "--expect-plan",
        plan_id(&preview),
        "--project",
        home,
    ];
    let applied = valid(project, &apply)?;
    assert_eq!(applied["state"], "committed");
    assert_eq!(applied["postValidation"], "passed");
    assert_eq!(applied["dryRun"], false);
    let history: Value = serde_json::from_str(&project.read("lekalo/change-history.json")?)?;
    assert_eq!(history["records"].as_array().unwrap().len(), 1);
    assert!(project.path(CUSTODY).exists());
    let after = snapshot(&project.path(SOURCE))?;
    let pin = fs::read(project.path(CUSTODY))?;
    let replay = valid(project, &apply)?;
    assert_eq!(replay["state"], "replayed");
    assert_eq!(replay["receipt"]["replayed"], true);
    assert_eq!(snapshot(&project.path(SOURCE))?, after);
    assert_eq!(fs::read(project.path(CUSTODY))?, pin);
    let no_op = valid(project, &args)?;
    assert!(no_op["plan"]["fileEdits"].as_array().unwrap().is_empty());
    assert_eq!(no_op["plan"]["semanticDiff"]["equal"], true);
    assert_eq!(snapshot(&project.path(SOURCE))?, after);
    Ok((preview, 10))
}

fn options(project: &mut Project) -> Result<usize> {
    let policy = json!({
        "schemaVersion": "lekalo/change-policy/v0.8.0",
        "identity": "dev.lekalo.change-policy@0.8.0",
        "allowBreakingClasses": [],
    });
    let wire = policy.to_string();
    let digest = json!(sha256(&wire));
    project.write("policy.json", &wire)?;
    project.write("changed-policy.json", format!("{wire}\n"))?;
    let policy_path = project.path("policy.json");
    let changed_path = project.path("changed-policy.json");
    let policy_flag = ["--policy", wire_path(&policy_path)?];
    let changed_policy = ["--policy", wire_path(&changed_path)?];
    let mut checks = 0;
    for (name, selection, has_policy, has_ack) in [
        ("policy", "--safe", true, false),
        ("acknowledgement", "LEK-FORMAT-001", false, true),
        ("policy-and-acknowledgement", "LEK-FORMAT-001", true, true),
    ] {
        project.copy_fixture(FIXTURE, name)?;
        let home = project_arg(project, name)?;
        let policy_flags = if has_policy {
            policy_flag.as_slice()
        } else {
            &[]
        };
        let ack_flags: &[&str] = if has_ack { &["--allow-breaking"] } else { &[] };
        let base = [
            &["fix", selection][..],
            policy_flags,
            ack_flags,
            &["--project", &home],
        ]
        .concat();
        let preview = valid(project, &base)?;
        let completion = ["--apply", "--expect-plan", plan_id(&preview)];
        let apply = [base.as_slice(), &completion].concat();
        let applied = valid(project, &apply)?;
        assert_eq!(applied["state"], "committed");
        let after = snapshot(&project.path(name))?;
        let replay = valid(project, &apply)?;
        assert_eq!(replay["state"], "replayed");
        assert_eq!(replay["receipt"]["replayed"], true);
        assert_eq!(
            snapshot(&project.path(name))?,
            after,
            "same-command replay preserves sources, ledger and custody"
        );
        let expected = if has_policy { &digest } else { &Value::Null };
        assert_eq!(&applied["plan"]["policyDigest"], expected);
        assert_eq!(
            applied["receipt"]["policy"]["policyDigest"],
            applied["plan"]["policyDigest"]
        );
        assert_eq!(applied["receipt"]["policy"]["allowBreaking"], has_ack);
        let toggled: &[&str] = if has_ack { &[] } else { &["--allow-breaking"] };
        for flags in [
            vec![],
            [changed_policy.as_slice(), ack_flags].concat(),
            [policy_flags, toggled].concat(),
        ] {
            let args = [
                &["fix", "LEK-FORMAT-001"][..],
                &flags,
                &["--project", &home],
                &completion,
            ]
            .concat();
            reason(&run(project, &args, 3)?, "fix.conflict");
            assert_eq!(
                snapshot(&project.path(name))?,
                after,
                "different option intent cannot replay or mutate"
            );
        }
        checks += 1;
    }

    let name = "option-refusals";
    project.copy_fixture(FIXTURE, name)?;
    let home = project_arg(project, name)?;
    let preview = run(project, &["fix", "--safe", "--project", &home], 0)?;
    let mut invalid_policy = policy;
    invalid_policy["force"] = json!(true);
    project.write_json("invalid-policy.json", &invalid_policy)?;
    let invalid_path = project.path("invalid-policy.json");
    let apply = ["--apply", "--expect-plan", plan_id(&preview)];
    for phase in ["before-commit", "after-commit"] {
        let before = snapshot(&project.path(name))?;
        for (flags, code, id) in [
            (&["--allow-unsafe"][..], 3, "fix.class-denied"),
            (
                &["--policy", wire_path(&invalid_path)?][..],
                1,
                "change.request-invalid",
            ),
        ] {
            for mode in [&[][..], apply.as_slice()] {
                let args = [
                    &["fix", "LEK-FORMAT-001"][..],
                    flags,
                    mode,
                    &["--project", &home],
                ]
                .concat();
                reason(&run(project, &args, code)?, id);
                assert_eq!(snapshot(&project.path(name))?, before, "{phase}");
            }
            checks += 1;
        }
        if phase == "before-commit" {
            assert!(!project.path("option-refusals/.lekalo").exists());
            let args = [&["fix", "--safe"][..], &apply, &["--project", &home]].concat();
            assert_eq!(run(project, &args, 0)?["state"], "committed");
        }
    }
    Ok(checks)
}

fn adapter(project: &mut Project, home: &str, preview: &Value) -> Result<usize> {
    let after = snapshot(&project.path(SOURCE))?;
    let unavailable = run(
        project,
        &["fix", "LEK-REF-014", "--dry-run", "--project", home],
        4,
    )?;
    reason(&unavailable, "fix.recipe-unavailable");
    let mut manual = preview["recipes"][0].clone();
    for (field, value) in [
        ("id", json!("adapter.node-typescript.manual-resolution")),
        ("owner", json!("adapter.node-typescript")),
        ("target", json!("node-typescript")),
        ("class", json!("manual-only")),
        ("operation", json!({"kind": "manual-only"})),
        ("scope", json!({"operations": [], "subjects": []})),
        ("postValidation", json!("manual-only")),
    ] {
        manual[field] = value;
    }
    project.write_json("manual.json", &manual)?;
    let manual_path = project.path("manual.json");
    let manual_path = wire_path(&manual_path)?;
    let manual_preview = valid(
        project,
        &[
            "fix",
            "--recipe",
            manual_path,
            "--project",
            "missing-project",
        ],
    )?;
    assert_eq!(manual_preview["state"], "manual-only");
    let manual_apply = run(
        project,
        &[
            "fix",
            "--recipe",
            manual_path,
            "--apply",
            "--allow-unsafe",
            "--allow-breaking",
            "--project",
            "missing-project",
        ],
        3,
    )?;
    reason(&manual_apply, "fix.manual-only");
    project
        .contracts
        .validate("fix-result", &manual_apply["payload"])?;
    assert_eq!(snapshot(&project.path(SOURCE))?, after);

    let mut semantic = manual;
    semantic["id"] = json!("adapter.node-typescript.add-field");
    semantic["diagnosticCodes"] = json!(["LEK-SEM-009"]);
    semantic["operation"] = json!({
        "kind": "model-change",
        "request": {"schemaVersion": "lekalo/change-request/v0.8.0", "operations": [
            {"operation": "entity-field:add", "entity": "tasks.task", "field": {"name": "extra", "type": {"ref": "tasks.text"}}}
        ]}
    });
    semantic["scope"] = json!({"operations": ["entity-field:add"], "subjects": ["tasks.task"]});
    semantic["postValidation"] = json!("validate");
    let semantic_path = project.path("semantic.json");
    let recipe = ["fix", "--recipe", wire_path(&semantic_path)?];
    for risk in ["unsafe", "breaking"] {
        semantic["class"] = json!(risk);
        project.write_json("semantic.json", &semantic)?;
        let args = [
            recipe.as_slice(),
            &[
                "--apply",
                "--expect-plan",
                plan_id(preview),
                "--project",
                home,
            ],
        ]
        .concat();
        reason(&run(project, &args, 3)?, "fix.class-denied");
    }
    semantic["class"] = json!("unsafe");
    semantic["scope"]["subjects"] = json!(["tasks.someone-else"]);
    project.write_json("semantic.json", &semantic)?;
    let args = [recipe.as_slice(), &["--dry-run", "--project", home]].concat();
    reason(&run(project, &args, 3)?, "fix.scope-denied");
    assert_eq!(snapshot(&project.path(SOURCE))?, after);

    const REPAIR: &str = "adapter-project";
    project.copy_fixture(FIXTURE, REPAIR)?;
    let home = project_arg(project, REPAIR)?;
    let entities = "adapter-project/lekalo/modules/tasks/entities.yaml";
    project.write(
        entities,
        project
            .read(entities)?
            .replacen("      - title", "      - extra", 1),
    )?;
    let mut pins = Vec::new();
    for pin in preview["plan"]["inputs"].as_array().unwrap() {
        let path = pin["path"].as_str().unwrap();
        if matches!(
            path,
            "lekalo/change-history.json" | "lekalo/error-registry.json"
        ) {
            continue;
        }
        pins.push((path, sha256(fs::read(project.path(REPAIR).join(path))?)));
    }
    pins.sort_by_key(|(path, _)| *path);
    semantic["scope"]["subjects"] = json!(["tasks.task"]);
    semantic["class"] = json!("breaking");
    semantic["preconditions"]["sourceFingerprint"] = json!(sha256(serde_json::to_vec(&pins)?));
    semantic["explanation"] = json!(
        "Declare the missing entity identity field through its exact scoped semantic operation."
    );
    project.write_json("semantic.json", &semantic)?;
    let repair_args = [recipe.as_slice(), &["--allow-breaking", "--project", &home]].concat();
    let review = valid(project, &repair_args)?;
    assert_eq!(review["plan"]["semanticDiff"]["equal"], false);
    let apply = [
        recipe.as_slice(),
        &[
            "--allow-breaking",
            "--apply",
            "--expect-plan",
            plan_id(&review),
            "--project",
            &home,
        ],
    ]
    .concat();
    let repair = valid(project, &apply)?;
    assert_eq!(repair["state"], "committed");
    assert_eq!(
        repair["receipt"]["operations"][0]["operation"],
        "entity-field:add"
    );
    assert_eq!(
        run(project, &["validate", "--project", &home], 0)?["status"],
        "valid"
    );
    let repaired = snapshot(&project.path("adapter-project/lekalo"))?;
    let replay = valid(project, &apply)?;
    assert_eq!(replay["state"], "replayed");
    assert_eq!(snapshot(&project.path("adapter-project/lekalo"))?, repaired);
    semantic["version"] = json!("2.0.0");
    project.write_json("semantic.json", &semantic)?;
    reason(&run(project, &apply, 3)?, "fix.conflict");
    assert_eq!(snapshot(&project.path("adapter-project/lekalo"))?, repaired);
    Ok(9)
}

pub fn verify() -> Result<Value> {
    let mut project = Project::checkout_fixture(FIXTURE, FIX_SCHEMAS, "fix-cli-")?;
    let home = project_arg(&project, "")?;
    let (preview, mut checks) = safe(&mut project, &home)?;
    checks += options(&mut project)?;
    checks += adapter(&mut project, &home, &preview)?;
    Ok(json!({
        "ok": true, "gate": "test-fix-cli", "checks": checks, "safe": true, "stale": true,
        "conflict": true, "replay": true, "optionReplay": true, "optionConflicts": true,
        "optionAdmission": true, "audit": true, "riskGates": true, "adapterScope": true,
        "adapterRepair": true, "recipeVersion": true,
    }))
}
