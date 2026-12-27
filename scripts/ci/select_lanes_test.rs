use super::*;
use std::collections::BTreeMap;

fn select(event: &str, paths: &[&str]) -> Value {
    let paths = paths
        .iter()
        .map(|path| (*path).to_owned())
        .collect::<Vec<_>>();
    select_lanes(&contract(), event, "", &paths)
}

fn assert_lanes(plan: &Value, enabled: &[&str]) {
    for lane in contract().lanes {
        assert_eq!(plan[&lane], enabled.contains(&lane.as_str()), "{lane}");
    }
}

fn full(plan: &Value) {
    assert_eq!(plan["mode"], "full");
    for lane in contract().lanes {
        assert_eq!(plan[&lane], true, "{lane}");
    }
}

fn needs(plan: &Value) -> Value {
    let contract = contract();
    let mut needs = json!({
        "changes": {"result": "success", "outputs": {
            "mode": plan["mode"],
            "areas": plan["areas"].as_array().unwrap().iter().map(|area| area.as_str().unwrap()).collect::<Vec<_>>().join(",")
        }},
        "release-version": {"result": "skipped"}
    });
    for lane in contract.lanes {
        needs["changes"]["outputs"][&lane] = json!(plan[&lane].to_string());
    }
    for (job, lane) in [
        ("contracts-rust", "contracts_rust"),
        ("contracts", "contracts"),
        ("fmt", "rust_checks"),
        ("clippy", "rust_checks"),
        ("msrv", "rust_checks"),
        ("platform", "platform"),
        ("runtime-packages", "runtime_packages"),
    ] {
        let result = if plan[lane] == true {
            "success"
        } else {
            "skipped"
        };
        needs[job] = json!({"result": result});
    }
    needs
}

#[test]
fn all_tracked_paths_match_a_documented_area() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tracked = git_paths(&root, &["ls-files", "-z"], 32 * 1024 * 1024).expect("list files");
    assert!(!tracked.is_empty());
    let unknown = tracked
        .iter()
        .filter(|path| area(path) == "unclassified")
        .collect::<Vec<_>>();
    assert!(
        unknown.is_empty(),
        "Unclassified tracked files: {unknown:?}"
    );
}

#[test]
fn non_pr_events_run_all_lanes() {
    for event in ["push", "workflow_dispatch", "schedule"] {
        let plan = select(event, &["docs/model.md"]);
        full(&plan);
        assert_eq!(plan["reason"], format!("non-pull-request:{event}"));
    }
}

#[test]
fn narrow_areas_each_select_the_required_lanes() {
    for (paths, areas, enabled) in [
        (
            &[
                "docs/contributing.md",
                "README.md",
                "adapters/php-laravel/README.md",
                "scripts/README.md",
                "tests/fixtures/docs/examples.json",
            ][..],
            &["docs"][..],
            &["platform", "run_docs"][..],
        ),
        (
            &[
                "examples/planner-shared/workflow.md",
                "examples/reference-projects.lock.json",
            ][..],
            &["examples-reference"][..],
            &["platform", "run_docs"][..],
        ),
        (
            &["examples/mcp/ai-factory-extension.json"][..],
            &["examples-mcp"][..],
            &["contracts_rust", "contracts", "platform", "run_mcp"][..],
        ),
        (
            &["lekalo.yaml", "lekalo/rules/runtime-protocol/rules.json"][..],
            &["self-runtime"][..],
            &["contracts_rust", "runtime_packages"][..],
        ),
        (
            &["package.json", "package-lock.json"][..],
            &["npm-deps"][..],
            &["contracts_rust", "contracts"][..],
        ),
        (
            &[
                "docs/mcp.md",
                "examples/mcp/ai-factory-extension.json",
                "lekalo.yaml",
            ][..],
            &["docs", "examples-mcp", "self-runtime"][..],
            &[
                "contracts_rust",
                "contracts",
                "runtime_packages",
                "platform",
                "run_docs",
                "run_mcp",
            ][..],
        ),
    ] {
        let plan = select("pull_request", paths);
        assert_eq!(plan["mode"], "filtered", "{paths:?}");
        assert_eq!(plan["areas"], json!(areas), "{paths:?}");
        assert_lanes(&plan, enabled);
    }
}

#[test]
fn broad_areas_expand_to_all_lanes() {
    for path in [
        "crates/lekalo-core/src/lib.rs",
        "Cargo.toml",
        "Cargo.lock",
        "contracts/model.schema.v1.3.6.json",
        "external-tools.lock.json",
        "scripts/check-ci-platform.mjs",
        "tests/fixtures/model/minimal/project.yaml",
        ".github/workflows/ci.yml",
        ".github/dependabot.yml",
        ".gitattributes",
    ] {
        let plan = select("pull_request", &["docs/model.md", path]);
        full(&plan);
        assert_eq!(plan["reason"], format!("full-area:{}", area(path)));
    }
}

#[test]
fn empty_unsafe_and_unclassified_paths_fail_closed() {
    let plan = select("pull_request", &[]);
    full(&plan);
    assert_eq!(plan["reason"], "fail-closed-empty-or-unavailable-diff");
    for path in [
        "unknown-top-level/file.txt",
        "new-root-file.toml",
        "adapters/node-typescript/adapter.mjs",
        "../outside.txt",
        "/absolute/path",
        "docs\\model.md",
        "",
    ] {
        let plan = select("pull_request", &["docs/model.md", path]);
        full(&plan);
        assert_eq!(plan["reason"], format!("unclassified-path:{path}"));
    }
}

#[test]
fn github_outputs_match_the_contract_and_keep_reasons_on_one_line() {
    let contract = contract();
    let plan = select("pull_request", &["docs/cli.md"]);
    let text = github_outputs(&contract, &plan);
    let outputs = text
        .lines()
        .map(|line| line.split_once('=').unwrap())
        .collect::<BTreeMap<_, _>>();
    assert_eq!(outputs.len(), contract.lanes.len() + 3);
    assert_eq!(outputs["mode"], "filtered");
    assert_eq!(outputs["reason"], "path-filter");
    assert_eq!(outputs["areas"], "docs");
    for lane in &contract.lanes {
        assert_eq!(outputs[lane.as_str()], plan[lane].to_string(), "{lane}");
    }
    let plan = select("pull_request", &["unknown/line\nbreak\r.txt"]);
    let text = github_outputs(&contract, &plan);
    assert_eq!(text.lines().count(), contract.lanes.len() + 3);
    assert!(text.contains("unknown/line\\nbreak\\r.txt"));
}

#[test]
fn gate_accepts_docs_main_and_release_success() {
    let contract = contract();
    let docs = select("pull_request", &["docs/cli.md"]);
    let summary = evaluate_gate(&contract, &needs(&docs), "").unwrap();
    assert_eq!(summary["ok"], true);
    assert_eq!(summary["succeeded"], json!(["changes", "platform"]));
    assert!(summary["skipped"]
        .as_array()
        .unwrap()
        .contains(&json!("fmt")));
    assert!(summary["skipped"]
        .as_array()
        .unwrap()
        .contains(&json!("contracts")));
    let push = select("push", &[]);
    let mut needs = needs(&push);
    let summary = evaluate_gate(&contract, &needs, "refs/heads/main").unwrap();
    assert_eq!(summary["skipped"], json!(["release-version"]));
    needs["release-version"]["result"] = json!("success");
    let summary = evaluate_gate(&contract, &needs, "refs/tags/v1.3.9").unwrap();
    assert_eq!(summary["skipped"], json!([]));
}

#[test]
fn gate_rejects_bad_results_missing_jobs_and_missing_outputs() {
    let contract = contract();
    let docs = select("pull_request", &["docs/cli.md"]);
    for (job, result, detail) in [
        ("platform", "failure", "platform: failure"),
        ("platform", "cancelled", "platform: cancelled"),
        ("platform", "skipped", "selected lane ended as skipped"),
        (
            "changes",
            "failure",
            "Lane selector job \"changes\" did not succeed",
        ),
        ("clippy", "cancelled", "clippy: cancelled"),
    ] {
        let mut needs = needs(&docs);
        needs[job]["result"] = json!(result);
        assert!(evaluate_gate(&contract, &needs, "")
            .unwrap_err()
            .contains(detail));
    }
    let mut missing = needs(&docs);
    missing.as_object_mut().unwrap().remove("clippy");
    assert!(evaluate_gate(&contract, &missing, "")
        .unwrap_err()
        .contains("CI gate needs mismatch"));
    let mut invalid = needs(&docs);
    invalid["changes"]["outputs"]["run_docs"] = json!(true);
    assert!(evaluate_gate(&contract, &invalid, "")
        .unwrap_err()
        .contains("Invalid or missing changes output \"run_docs\""));
    let push = select("push", &[]);
    assert!(evaluate_gate(&contract, &needs(&push), "refs/tags/v1.3.9")
        .unwrap_err()
        .contains("release-version: selected lane ended as skipped"));
}
