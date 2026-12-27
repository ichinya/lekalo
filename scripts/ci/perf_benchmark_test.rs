use super::*;

#[test]
fn measures_median_mean_and_p95_over_ordered_samples() {
    let stats = statistics(&[50.0, 10.0, 30.0, 20.0, 40.0]);
    assert_eq!(stats.count, 5);
    assert_eq!(stats.min, 10.0);
    assert_eq!(stats.median, 30.0);
    assert_eq!(stats.mean, 30.0);
    assert_eq!(stats.p95, 50.0);
    assert_eq!(stats.max, 50.0);
    assert_eq!(statistics(&[10.0, 20.0, 30.0, 40.0]).median, 25.0);
}

#[test]
fn stages_three_initial_projects_without_cached_output() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let work = tempfile::tempdir()?;
    let small = stage(root, work.path(), "small")?;
    assert_eq!(small.source, "examples/planner-shared");
    assert_eq!(small.yaml_files, 6);
    assert!(!small.template.join(".lekalo").exists());
    assert!(small.template.join(ORCHESTRATION_ENTRY).is_file());

    let medium = stage(root, work.path(), "medium")?;
    assert_eq!(medium.source, "tests/fixtures/inspect/planner");
    assert_eq!(medium.yaml_files, 14);
    assert_eq!(medium.symbol, "planner.task");
    assert!(!medium.template.join(".lekalo").exists());

    let large = stage(root, work.path(), "large")?;
    assert_eq!(large.yaml_files, 141);
    assert_eq!(large.symbol, "mod_10.item");
    assert_eq!(fs::read_dir(large.template.join("src"))?.count(), 20);
    assert!(large.template.join("lekalo/project.yaml").is_file());
    assert!(large
        .template
        .join("lekalo/modules/mod_00/module.yaml")
        .is_file());
    assert!(large
        .template
        .join("lekalo/modules/mod_19/scenarios.yaml")
        .is_file());
    assert!(large.template.join("src/mod_10.ts").is_file());
    let mod10 = fs::read_to_string(large.template.join("lekalo/modules/mod_10/module.yaml"))?;
    assert!(mod10.contains(r#"- "mod_00""#));
    assert!(mod10.contains(r#"- "mod_09""#));
    Ok(())
}

#[test]
fn renders_the_single_operating_system_report() {
    let report = json!({
        "schema": "lekalo.perf-baseline/v1", "git_sha": "head111", "invariance_verified": true,
        "environment": {"os_label":"ubuntu-26.04","platform":"linux","arch":"x64","cpu_count":4},
        "projects": [],
        "results": [{
            "project":"large","command":"validate","mode":"cold",
            "wall_ms":{"median":100},"cli_total_ms":{"median":90},"startup_overhead_ms":10,
            "top_phases":[{"phase":"parse.yaml","self_ms":50,"pct_self":55.56}]
        }],
        "global_top_phases":{"phases":[{"phase":"parse.yaml","sum_self_ms":50,"share_pct":55.56}]},
    });
    let text = markdown(&report);
    assert!(text.contains("Lekalo CLI Performance Baseline (ubuntu-26.04)"));
    assert!(text.contains("`parse.yaml`"));
}
