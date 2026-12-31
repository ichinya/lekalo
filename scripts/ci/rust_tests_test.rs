use super::*;

fn target(name: &str, kind: &str) -> Target {
    Target {
        name: name.into(),
        kind: vec![kind.into()],
        test: kind != "example",
        doctest: kind == "lib",
        required_features: vec![],
    }
}

fn metadata() -> Metadata {
    let packages = [
        (
            "core",
            "lekalo-core",
            vec![
                target("lekalo_core", "lib"),
                target("format", "test"),
                target(CONTAINMENT, "test"),
                target(UNIX_TRANSPORT, "test"),
                target(BOUNDARIES, "test"),
                target("generate", "example"),
            ],
        ),
        (
            "kernel",
            "lekalo-kernel",
            vec![target("lekalo_kernel", "lib")],
        ),
        (
            "analysis",
            "lekalo-analysis",
            vec![target("lekalo_analysis", "lib")],
        ),
        (
            "workflows",
            "lekalo-workflows",
            vec![target("lekalo_workflows", "lib")],
        ),
        (
            "cli",
            "lekalo-cli",
            vec![
                target("lekalo", "bin"),
                target("adapter-sdk-oracle", "bin"),
                target("format", "test"),
            ],
        ),
    ]
    .into_iter()
    .map(|(id, name, targets)| Package {
        id: id.into(),
        name: name.into(),
        targets,
    });
    Metadata {
        workspace_members: strings(&["core", "cli", "kernel", "analysis", "workflows"]),
        packages: packages.collect(),
    }
}

fn group<'a>(groups: &'a [Group], id: &str) -> &'a Group {
    groups.iter().find(|group| group.id == id).unwrap()
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

#[test]
fn new_targets_compile_or_run_once_with_the_correct_owner() {
    let mut input = metadata();
    input.packages[0]
        .targets
        .push(target("new_regression", "test"));
    let mut example = target("tested_example", "example");
    example.test = true;
    input.packages[0].targets.push(example);
    let groups = build_groups(&input, "linux").unwrap();
    assert!(has(
        &group(&groups, "core-integration").args,
        "new_regression"
    ));
    assert!(has(&group(&groups, "core-doc").args, "--doc"));
    assert_eq!(group(&groups, "core-examples").args[0], "build");
    assert!(!has(
        &group(&groups, "core-examples").args,
        "tested_example"
    ));
    assert!(has(
        &group(&groups, "core-example-tests").args,
        "tested_example"
    ));
    let targets: Vec<_> = groups.iter().flat_map(|group| &group.targets).collect();
    assert_eq!(targets.len(), targets.iter().collect::<BTreeSet<_>>().len());
}

#[test]
fn every_crate_and_platform_keeps_the_expected_group_ownership() {
    for platform in ["linux", "darwin", "win32"] {
        let groups = build_groups(&metadata(), platform).unwrap();
        let delegated: Vec<_> = groups
            .iter()
            .filter(|group| group.delegated)
            .map(|group| group.id)
            .collect();
        if platform == "win32" {
            assert_eq!(delegated, ["containment"]);
            assert!(has(
                &group(&groups, "core-integration").args,
                UNIX_TRANSPORT
            ));
        } else {
            assert_eq!(
                delegated,
                ["unix-confinement", "containment", "unix-transport"]
            );
            assert!(has(
                &group(&groups, "unix-transport").args,
                "--test-threads=1"
            ));
        }
        assert!(has(&group(&groups, "containment").args, "--test-threads=1"));
        assert!(has(&group(&groups, "core-lib").args, "--skip"));
        for group in groups
            .iter()
            .filter(|group| has(&group.args, "--lib") || has(&group.args, "--doc"))
        {
            let package = match group.id {
                "services-lib" | "core-doc" => "lekalo-core",
                "analysis-lib" | "analysis-doc" => "lekalo-analysis",
                "workflows-lib" | "workflows-doc" | "windows-watch" => "lekalo-workflows",
                _ => "lekalo-kernel",
            };
            assert_eq!(
                group.args[group.args.iter().position(|arg| arg == "-p").unwrap() + 1],
                package
            );
        }
    }
}

#[test]
fn metadata_refuses_unowned_disabled_or_ambiguous_test_targets() {
    for label in ["kernel", "analysis", "workflows", "core"] {
        let mut input = metadata();
        let package = input
            .packages
            .iter_mut()
            .find(|package| package.id == label)
            .unwrap();
        package.targets[0].test = false;
        assert!(build_groups(&input, "linux")
            .unwrap_err()
            .to_string()
            .contains("unit and documentation tests"));
        let mut input = metadata();
        let package = input
            .packages
            .iter_mut()
            .find(|package| package.id == label)
            .unwrap();
        package.targets[0].doctest = false;
        assert!(build_groups(&input, "linux").is_err());
        if label != "core" {
            let package = input
                .packages
                .iter_mut()
                .find(|package| package.id == label)
                .unwrap();
            package.targets[0].doctest = true;
            package.targets.push(target("unassigned", "test"));
            assert!(build_groups(&input, "linux")
                .unwrap_err()
                .to_string()
                .contains("unclassified"));
        }
    }
    let mut unknown = metadata();
    unknown.workspace_members.push("extra".into());
    unknown.packages.push(Package {
        id: "extra".into(),
        name: "extra".into(),
        targets: vec![],
    });
    assert!(build_groups(&unknown, "linux")
        .unwrap_err()
        .to_string()
        .contains("unclassified workspace members"));
    let mut feature = target("feature_only", "test");
    feature.required_features.push("extra".into());
    for invalid in [target("bench", "bench"), target("format", "test"), feature] {
        let mut input = metadata();
        input.packages[0].targets.push(invalid);
        assert!(build_groups(&input, "linux").is_err());
    }
    for (name, platform) in [
        (CONTAINMENT, "linux"),
        (UNIX_TRANSPORT, "linux"),
        (BOUNDARIES, "win32"),
    ] {
        let mut input = metadata();
        input.packages[0]
            .targets
            .retain(|target| target.name != name);
        assert!(build_groups(&input, platform).is_err());
    }
    assert!(build_groups(&metadata(), "freebsd").is_err());
}

#[test]
fn flags_reject_duplicate_modes_unknown_lanes_and_partial_coverage() {
    assert_eq!(
        options(strings(&[])).unwrap(),
        Options {
            mode: None,
            lane: "all".into()
        }
    );
    let parsed = options(strings(&["--lane=process", "--plan"])).unwrap();
    assert_eq!(
        parsed,
        Options {
            mode: Some("--plan".into()),
            lane: "process".into()
        }
    );
    for args in [
        &["--lane=typo"][..],
        &["--lane=core", "--lane=process"][..],
        &["--plan", "--plan"][..],
        &["--plan", "--check-coverage"][..],
        &["--check-coverage", "--lane=core"][..],
        &["--check-coverage", "--lane=process"][..],
        &["--unknown"][..],
    ] {
        assert!(options(strings(args)).is_err(), "{args:?}");
    }
}

#[test]
fn failures_return_the_first_status_without_suppressing_later_groups() {
    for lane in ["all", "core", "process"] {
        let groups = select_groups(build_groups(&metadata(), "win32").unwrap(), lane).unwrap();
        for spawn_error in [false, true] {
            let mut called = Vec::new();
            let mut reports = Vec::new();
            let code = run_groups(
                &groups,
                |group| {
                    called.push(group.args.clone());
                    if called.len() == 1 && spawn_error {
                        return Err(io::Error::other("cargo missing"));
                    }
                    Ok(if called.len() == 1 { 17 } else { 0 })
                },
                |receipt| reports.push(receipt),
            );
            let expected: Vec<_> = groups
                .iter()
                .filter(|group| !group.delegated)
                .map(|group| &group.args)
                .collect();
            assert_eq!(called.iter().collect::<Vec<_>>(), expected);
            assert_eq!(code, if spawn_error { 1 } else { 17 });
            assert_eq!(reports.len(), called.len() * 2);
            assert_eq!(reports[1]["status"], code);
            if spawn_error {
                assert_eq!(reports[1]["error"], "cargo missing");
            }
        }
    }
}

fn cases_for(args: &[String]) -> Vec<&'static str> {
    let kernel = ["kernel_case", "unix_confined_case", WINDOWS_VERIFIER];
    let workflows = ["workflow_case", "watch::targets::tests::startup_case"];
    if has(args, "--workspace") {
        return [
            "cli_case",
            "core_case",
            "kernel_doc",
            "analysis_doc",
            "workflows_doc",
            "analysis_case",
            "format_case",
            "security_case",
            "transport_case",
            "boundary_case",
            "doc_case",
        ]
        .into_iter()
        .chain(kernel)
        .chain(workflows)
        .collect();
    }
    if has(args, "lekalo-cli") {
        return vec!["cli_case"];
    }
    if has(args, "--doc") {
        return vec![if has(args, "lekalo-kernel") {
            "kernel_doc"
        } else if has(args, "lekalo-analysis") {
            "analysis_doc"
        } else if has(args, "lekalo-workflows") {
            "workflows_doc"
        } else {
            "doc_case"
        }];
    }
    if has(args, "--lib") {
        if has(args, "lekalo-core") {
            return vec!["core_case"];
        }
        if has(args, "lekalo-analysis") {
            return vec!["analysis_case"];
        }
        let pool: &[&str] = if has(args, "lekalo-workflows") {
            &workflows
        } else {
            &kernel
        };
        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len());
        let filter = [UNIX_CONFINED, WINDOWS_WATCH, WINDOWS_VERIFIER]
            .into_iter()
            .find(|filter| has(&args[..separator], filter));
        let skips = args
            .windows(2)
            .filter(|pair| pair[0] == "--skip")
            .map(|pair| pair[1].as_str())
            .collect::<Vec<_>>();
        return pool
            .iter()
            .copied()
            .filter(|name| {
                filter.is_none_or(|filter| name.contains(filter))
                    && !skips.iter().any(|skip| name.contains(skip))
            })
            .collect();
    }
    [
        ("format", "format_case"),
        (CONTAINMENT, "security_case"),
        (UNIX_TRANSPORT, "transport_case"),
        (BOUNDARIES, "boundary_case"),
    ]
    .into_iter()
    .filter(|(target, _)| has(args, target))
    .map(|(_, case)| case)
    .collect()
}

fn listing(
    mut transform: impl FnMut(Vec<&'static str>, &[String]) -> Vec<&'static str>,
) -> impl FnMut(&[String]) -> Result<String> {
    move |args| {
        Ok(transform(cases_for(args), args)
            .into_iter()
            .map(|name| format!("{name}: test\n"))
            .collect())
    }
}

#[test]
fn metrics_uses_its_own_feature_without_changing_the_default_cli_suite() {
    let mut input = metadata();
    let mut metrics = target(METRICS_BIN, "bin");
    metrics.required_features.push(METRICS_FEATURE.into());
    let cli = input
        .packages
        .iter()
        .position(|p| p.name == "lekalo-cli")
        .unwrap();
    input.packages[cli].targets.push(metrics);
    for platform in ["linux", "darwin", "win32"] {
        let groups = build_groups(&input, platform).unwrap();
        let default = group(&groups, "cli");
        assert!(!has(&default.args, "--features"));
        assert!(!has(&default.targets, "cli/bin/metrics-export-gate"));
        let gate = group(&groups, "metrics");
        assert!(gate.is_process() && !gate.delegated);
        assert_eq!(gate.targets, ["cli/bin/metrics-export-gate"]);
        assert!(gate.args.ends_with(&strings(&[
            "--features",
            METRICS_FEATURE,
            "--bin",
            METRICS_BIN
        ])));
        let cases = |mut names: Vec<&'static str>, args: &[String]| {
            if has(args, "--workspace") {
                assert!(has(args, "lekalo-cli/contract-test-tools"));
                names.push("metrics_case");
            } else if has(args, METRICS_BIN) {
                return vec!["metrics_case"];
            }
            names
        };
        check_coverage(&groups, listing(cases)).unwrap();
        let mut missing = groups;
        missing.retain(|group| group.id != "metrics");
        assert!(check_coverage(&missing, listing(cases)).is_err());
    }
    let gate = input.packages[cli].targets.last_mut().unwrap();
    gate.required_features.push("extra".into());
    assert!(build_groups(&input, "linux").is_err());
    input.packages[cli]
        .targets
        .last_mut()
        .unwrap()
        .required_features
        .clear();
    assert!(build_groups(&input, "linux").is_err());
}

#[test]
fn coverage_agrees_with_the_complete_inventory_including_delegated_tests() {
    assert_eq!(
        listed_cases("Running tests\r\nfixture: test\r\n0 tests, 0 benchmarks\r\n"),
        ["fixture: test"]
    );
    for platform in ["linux", "darwin", "win32"] {
        let groups = build_groups(&metadata(), platform).unwrap();
        let identity = |names, _: &[String]| names;
        let result = check_coverage(&groups, listing(identity)).unwrap();
        assert_eq!(result["cases"], 16);
        if platform == "linux" {
            assert_eq!(result["groups"].as_array().unwrap().len(), 13);
        }
        let mut core = select_groups(groups.clone(), "core").unwrap();
        let process = select_groups(groups.clone(), "process").unwrap();
        assert_eq!(process.len(), if platform == "win32" { 4 } else { 1 });
        assert!(core.iter().all(|group| !group.is_process()));
        assert!(process
            .iter()
            .all(|group| group.is_process() && !group.delegated));
        core.extend(process);
        assert_eq!(core.len(), groups.len());
        assert_eq!(
            check_coverage(&core, listing(identity)).unwrap()["cases"],
            16
        );
        core.retain(|group| group.id != "cli");
        assert!(check_coverage(&core, listing(identity))
            .unwrap_err()
            .to_string()
            .contains("inventory differs"));
        core.extend(groups);
        assert!(check_coverage(&core, listing(identity))
            .unwrap_err()
            .to_string()
            .contains("inventory differs"));
    }
    assert!(select_groups(vec![], "process").is_err());
    assert!(select_groups(vec![], "typo").is_err());
}

#[test]
fn coverage_rejects_missing_repeated_or_unlisted_tests() {
    let unix = build_groups(&metadata(), "linux").unwrap();
    for duplicate in [false, true] {
        let broken = listing(|names, args| {
            if !has(args, "--skip") {
                names
            } else if duplicate {
                names.repeat(2)
            } else {
                vec![]
            }
        });
        assert!(check_coverage(&unix, broken)
            .unwrap_err()
            .to_string()
            .contains("inventory differs"));
    }
    let empty = listing(|names, args| {
        if has(args, UNIX_CONFINED) && !has(args, "--skip") {
            vec![]
        } else {
            names
        }
    });
    assert!(check_coverage(&unix, empty)
        .unwrap_err()
        .to_string()
        .contains("Unix qualification filter selects no tests"));
    assert!(check_coverage(&unix, |_| Err("compile failed".into()))
        .unwrap_err()
        .to_string()
        .contains("test listing failed"));
}

#[test]
fn windows_process_groups_are_bounded_and_required_by_coverage() {
    let groups = build_groups(&metadata(), "win32").unwrap();
    assert!(has(
        &group(&groups, "windows-watch").args,
        "--test-threads=2"
    ));
    assert!(has(&group(&groups, "windows-verifier").args, "--exact"));
    assert!(has(
        &group(&groups, "windows-boundaries").args,
        "--test-threads=2"
    ));
    assert!(group(&groups, "core-lib")
        .args
        .ends_with(&strings(&["--skip", WINDOWS_VERIFIER])));
    assert!(group(&groups, "workflows-lib")
        .args
        .ends_with(&strings(&["--skip", WINDOWS_WATCH])));
    assert!(!has(&group(&groups, "core-integration").args, BOUNDARIES));
    for (flag, expected) in [
        (WINDOWS_WATCH, "Windows watch filter"),
        ("--exact", "Windows native verifier"),
        (BOUNDARIES, "Windows boundary filter"),
    ] {
        let empty = listing(|names, args| {
            if has(args, flag) && !has(args, "--skip") {
                vec![]
            } else {
                names
            }
        });
        assert!(check_coverage(&groups, empty)
            .unwrap_err()
            .to_string()
            .contains(expected));
    }
}
