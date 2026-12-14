//! Issue #117 CLI tests: every new `storage`/`storage-profile`
//! subcommand's envelope on the accepted 0/1/3/4/5 exit surface, the
//! data-only verdicts, and the hermetic read-only behavior — no
//! database connection flag exists anywhere on the surface.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROJECTION: &str = "tests/fixtures/storage-projection/valid/planner-storage.json";
const MYSQL_PROFILE: &str = "tests/fixtures/storage-engine-profile/valid/mysql-8.0.json";
const MARIADB_PROFILE: &str = "tests/fixtures/storage-engine-profile/valid/mariadb-10.11.json";
const EVIDENCE: &str = "tests/fixtures/storage-introspection/valid/mysql-8.0-planner.json";

fn lekalo(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .args(args)
        .output()
        .expect("run the real lekalo binary")
}

fn workspace_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../")
        .join(relative)
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout utf8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr utf8")
}

#[test]
fn storage_validate_emits_the_summary_envelope() {
    let path = workspace_path(PROJECTION);
    let output = lekalo(&[
        "--json",
        "storage",
        "validate",
        path.to_str().expect("path"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let stdout = stdout(&output);
    assert!(stdout.contains("\"projectId\":\"planner\""));
    assert!(stdout.contains("\"namespaces\":[\"laravel\",\"mariadb\",\"mysql\",\"postgres\"]"));
}

#[test]
fn storage_project_emits_the_derived_canonical_bytes() {
    let path = workspace_path(PROJECTION);
    let output = lekalo(&[
        "--json",
        "storage",
        "project",
        path.to_str().expect("path"),
        "--namespace",
        "mysql",
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let stdout = stdout(&output);
    // The canonical derived bytes are the committed golden's payload.
    let golden = std::fs::read_to_string(workspace_path(
        "tests/fixtures/storage-projection/derived/mysql.json",
    ))
    .expect("golden");
    assert_eq!(stdout.trim_end(), golden.trim_end());
}

#[test]
fn storage_diff_classifies_and_stays_data() {
    let base = workspace_path("tests/fixtures/storage-projection/diff/base.json");
    let candidate = workspace_path("tests/fixtures/storage-projection/diff/candidate-storage.json");
    let output = lekalo(&[
        "--json",
        "storage",
        "diff",
        base.to_str().expect("base"),
        candidate.to_str().expect("candidate"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let stdout = stdout(&output);
    assert!(stdout.contains("\"equal\":false"));
    assert!(stdout.contains("\"breaking\":1"));
    // The data-risk evidence rides the path record.
    assert!(stdout.contains("\"risk\":\"destructive\""));
}

#[test]
fn storage_introspect_check_reports_drift_as_data() {
    let project = tempfile::tempdir().expect("private fixture project");
    let inputs = project.path().join("model");
    std::fs::create_dir(&inputs).unwrap();
    std::fs::copy(workspace_path(PROJECTION), inputs.join("projection.json")).unwrap();
    std::fs::copy(workspace_path(EVIDENCE), inputs.join("evidence.json")).unwrap();
    let package = workspace_path("tests/external/lekalo-sql");
    for role in ["sql", "storage-catalog/fixture"] {
        let config = serde_json::json!({
            "schema":"lekalo/runtime-config/v1",
            "components":{},
            "services":{role:format!("path:{}", package.display())}
        });
        std::fs::write(project.path().join("lekalo.yaml"), config.to_string()).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_lekalo"))
                .current_dir(cwd)
                .env_remove("LEKALO_SERVICES")
                .args(args)
                .output()
                .expect("run the real lekalo binary")
        };
        let lock = run(project.path(), &["runtime", "lock"]);
        assert!(lock.status.success(), "{role}: {}", stderr(&lock));
        let output = run(
            &inputs,
            &[
                "--json",
                "storage",
                "introspect-check",
                "--projection",
                "projection.json",
                "--evidence",
                "evidence.json",
                "--namespace",
                "mysql",
            ],
        );
        assert_eq!(
            output.status.code(),
            Some(0),
            "{role}: {:?}",
            stderr(&output)
        );
        let stdout = stdout(&output);
        // The agreeing facts of the fixture evidence hold; the drift
        // entries stay closed kinds, never repairs.
        assert!(stdout.contains("\"status\":\"valid\""));
        assert!(stdout.contains("\"introspectCheck\""));
        assert!(stdout.contains("\"kind\":\"missing-table\""));
    }
}

#[test]
fn storage_profile_validate_and_capabilities_emit_summaries() {
    let path = workspace_path(MYSQL_PROFILE);
    let output = lekalo(&[
        "--json",
        "storage-profile",
        "validate",
        path.to_str().expect("path"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let validate_stdout = stdout(&output);
    assert!(validate_stdout.contains("\"engine\":\"mysql\""));
    assert!(validate_stdout.contains("\"engineVersion\":\"8.0.36\""));

    let output = lekalo(&[
        "--json",
        "storage-profile",
        "capabilities",
        path.to_str().expect("path"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let capabilities_stdout = stdout(&output);
    assert!(capabilities_stdout
        .contains("\"capability\":\"isolation.repeatable_read\",\"support\":\"full\""));
    assert!(capabilities_stdout
        .contains("\"capability\":\"isolation.snapshot\",\"support\":\"unsupported\""));
    assert!(capabilities_stdout.contains("\"capability\":\"lock.range\",\"support\":\"partial\""));
}

#[test]
fn storage_profile_portability_names_the_deltas() {
    let base = workspace_path(MYSQL_PROFILE);
    let target = workspace_path(MARIADB_PROFILE);
    let output = lekalo(&[
        "--json",
        "storage-profile",
        "portability",
        base.to_str().expect("base"),
        target.to_str().expect("target"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let portability_stdout = stdout(&output);
    assert!(portability_stdout.contains("\"source\":\"mysql\""));
    assert!(portability_stdout.contains("\"target\":\"mariadb\""));
    assert!(portability_stdout.contains("\"storage.sequences\""));
    // The named PostgreSQL divergence block is opt-in.
    assert!(!portability_stdout.contains("postgresDivergences"));
    let output = lekalo(&[
        "--json",
        "storage-profile",
        "portability",
        base.to_str().expect("base"),
        target.to_str().expect("target"),
        "--postgres-divergences",
    ]);
    assert_eq!(output.status.code(), Some(0));
    let divergences_stdout = stdout(&output);
    assert!(divergences_stdout.contains("postgresDivergences"));
    assert!(divergences_stdout.contains("deferrableConstraints"));
}

#[test]
fn storage_profile_diff_classifies_profile_changes() {
    let base = workspace_path(MYSQL_PROFILE);
    let target = workspace_path(MARIADB_PROFILE);
    let output = lekalo(&[
        "--json",
        "storage-profile",
        "diff",
        base.to_str().expect("base"),
        target.to_str().expect("target"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let stdout = stdout(&output);
    assert!(stdout.contains("\"equal\":false"));
    assert!(
        stdout.contains("\"breaking\":2"),
        "capability narrowings are breaking"
    );
}

#[test]
fn storage_plan_gates_destructive_steps_and_confirms_by_identity() {
    let base = workspace_path("tests/fixtures/storage-projection/diff/base.json");
    let candidate = workspace_path("tests/fixtures/storage-projection/diff/candidate-storage.json");
    let output = lekalo(&[
        "--json",
        "storage",
        "plan",
        base.to_str().expect("base"),
        candidate.to_str().expect("candidate"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let plan_stdout = stdout(&output);
    assert!(plan_stdout.contains("\"acknowledged\":false"));
    assert!(plan_stdout.contains("\"gate\":\"explicit\""));
    assert!(plan_stdout.contains("\"risk\":\"destructive\""));
    // The plan identity is content-bound: extract and re-confirm.
    let plan: serde_json::Value = serde_json::from_str(plan_stdout.trim()).expect("json");
    let plan_id = plan["plan"]["planId"].as_str().expect("plan id");
    let output = lekalo(&[
        "--json",
        "storage",
        "plan",
        base.to_str().expect("base"),
        candidate.to_str().expect("candidate"),
        "--confirm",
        plan_id,
    ]);
    assert_eq!(output.status.code(), Some(0), "{:?}", stderr(&output));
    let confirmed_stdout = stdout(&output);
    assert!(confirmed_stdout.contains("\"acknowledged\":true"));
    // A wrong identity refuses as stale, never acknowledges.
    let output = lekalo(&[
        "--json",
        "storage",
        "plan",
        base.to_str().expect("base"),
        candidate.to_str().expect("candidate"),
        "--confirm",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    ]);
    assert_eq!(output.status.code(), Some(1), "{:?}", stderr(&output));
    assert!(stderr(&output).contains("plan-changed"));
}

#[test]
fn missing_documents_are_typed_invalid_never_panics() {
    let output = lekalo(&["storage", "validate", "missing-file.json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("storage.input-invalid"));
    let output = lekalo(&["storage-profile", "validate", "missing-file.json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
}

#[test]
fn catalog_check_uses_the_locked_dialect_and_preserves_opaque_coordinates() {
    use serde_json::{json, Value};
    use std::fs;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("project");
    let nested = root.join("component");
    fs::create_dir_all(&nested).unwrap();
    let script = fixture.path().join("provider.cjs");
    fs::write(
        &script,
        r#"
const req = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
let result;
if (req.operation === "describe") {
  result = {id:"independent-ledger", version:"1.0.0", rules_api:["lekalo/contract-rules/v1"],
    capabilities:["sql/v1/ledger-v2/storage.compare-types", "sql/v1/mysql/storage.compare-types"],
    operations:["check", "sql.dispatch"]};
} else if (req.operation === "sql.dispatch" && req.input.operation === "storage.compare-types") {
  const {dialect, input} = req.input;
  if (dialect === "mysql") result = {error:{kind:"unsupported",detail:"legacy-catalog-received"}};
  else if (dialect !== "ledger-v2") process.exit(1);
  else if (input.types.length === 0) result = {value:{equal:[]}};
  else if (input.types[0].declared === "malformed") result = {value:{equal:[]}};
  else if (input.types.length === 2 && input.types[0].declared === "one" &&
           input.types[0].observed === "other" && input.types[1].declared === "same" &&
           input.types[1].observed === "same") result = {value:{equal:[true,false]}};
  else process.exit(1);
} else process.exit(1);
process.stdout.write(JSON.stringify({protocol:req.protocol, request_id:req.request_id, result}));
"#,
    )
    .unwrap();
    let command = json!({"command":["node", script]});
    let config = json!({
        "schema":"lekalo/runtime-config/v1",
        "services":{"sql/vendor":command},
        "components":{"app":{"path":"component","runtime":command,"sql":{"service":"sql/vendor","dialect":"ledger-v2"}}}
    });
    fs::write(root.join("lekalo.yaml"), config.to_string()).unwrap();
    let run = |cwd: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_lekalo"))
            .current_dir(cwd)
            .env_remove("LEKALO_SERVICES")
            .env_remove("LEKALO_PROJECT")
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let lock = run(&root, &["runtime", "lock"]);
    assert!(lock.status.success(), "{}", stderr(&lock));

    let table = |first: &str| {
        json!({"namespace":"a.b","name":"c","columns":[
            {"name":"q/r","type":first,"nullable":false},
            {"name":"z","type":"same","nullable":true}
        ]})
    };
    let docs = |first: &str| {
        json!({
            "schemaVersion":"lekalo/storage-catalog/v1.0.0","dialect":"ledger-v2",
            "tables":[table(first),{"namespace":"a","name":"b.c","columns":[]}]
        })
    };
    fs::write(nested.join("declared.json"), docs("one").to_string()).unwrap();
    fs::write(nested.join("observed.json"), docs("other").to_string()).unwrap();
    let cmd = [
        "storage",
        "catalog-check",
        "--declared",
        "declared.json",
        "--observed",
        "observed.json",
    ];
    let success = |output: Output| {
        assert!(output.status.success(), "{}", stderr(&output));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let expected = json!({"equal":false,"drifts":[{"kind":"type-mismatch","table":{"namespace":"a.b","name":"c"},"column":"z"}]});
    assert_eq!(success(run(&nested, &cmd))["catalogCheck"], expected);
    let mut explicit = cmd.to_vec();
    explicit.extend(["--project", root.to_str().unwrap(), "--component", "app"]);
    assert_eq!(success(run(&nested, &explicit))["catalogCheck"], expected);

    let refused = |output: Output, detail: &str| {
        assert!(!output.status.success());
        let reply: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(reply["diagnostics"][0]["data"]["detail"], detail);
    };
    fs::write(nested.join("declared.json"), docs("malformed").to_string()).unwrap();
    refused(run(&nested, &cmd), "provider-response");
    let mut other = docs("other");
    other["dialect"] = json!("foreign");
    fs::write(nested.join("observed.json"), other.to_string()).unwrap();
    refused(run(&nested, &cmd), "catalog-dialect-mismatch");

    let projection = workspace_path(PROJECTION);
    let evidence = workspace_path(EVIDENCE);
    let legacy = [
        "storage",
        "introspect-check",
        "--projection",
        projection.to_str().unwrap(),
        "--evidence",
        evidence.to_str().unwrap(),
        "--namespace",
        "mysql",
    ];
    refused(run(&nested, &legacy), "sql-dialect-mismatch");
    refused(run(&root, &legacy), "legacy-catalog-received");
}
