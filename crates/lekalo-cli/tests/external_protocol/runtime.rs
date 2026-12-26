use super::*;

#[test]
fn init_writes_a_reviewable_config_only_once() {
    let p = Project::new();
    let config = p.root.join("lekalo.yaml");
    fs::remove_file(&config).unwrap();
    ok(&mut p.cli(&["init", "--dry-run", "--project-id", "legacy"]));
    assert!(!config.exists());
    let init = ["init", "--runtime", "gh/example/unknown"];
    ok(p.cli(&init)
        .args(["--rules", "gh/example/contracts", "--component-path", "src"]));
    let before = fs::read(&config).unwrap();
    assert_eq!(
        read(&config)["components"]["app"]["runtime"],
        "gh/example/unknown"
    );
    assert_detail(&mut p.cli(&init), "config-exists");
    assert_eq!(fs::read(config).unwrap(), before);
}

fn assert_detail(cmd: &mut Command, expected: &str) {
    let output = refused(cmd, expected);
    let response: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(response["diagnostics"][0]["data"]["detail"], expected);
}

#[test]
fn platform_updates_preserve_foreign_entries_and_reject_drift_atomically() {
    let mut p = Project::new();
    fs::create_dir(p.root.join("src")).unwrap();
    fs::create_dir(p.root.join("other")).unwrap();
    p.provider["description"] = json!({"id":"multi-platform-runtime","version":"1.0.0",
        "rules_api":["lekalo/contract-rules/v1"],"capabilities":["http.routes/v1"],"operations":["check"]});
    p.config = json!({"schema":"lekalo/runtime-config/v1","components":{"app":{
        "path":"src","runtime":{"command":[p.executable,p.entry]}}}});
    p.save();
    let lock = p.root.join("lekalo.runtime.lock");
    let legacy = p.lock();
    let mut shared = ok(p.cli(LOCK).arg("--platform"))["lock"].take();
    let host = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    assert_eq!(shared["schema"], "lekalo/runtime-lock/v3");
    assert_eq!(shared["platforms"][&host], legacy);
    let foreign = if cfg!(target_os = "linux") {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    shared["platforms"][foreign] = legacy;
    shared["platforms"][foreign]["components"]["app"]["runtime"]["files"]["0"] =
        json!(format!("sha256:{}", "a".repeat(64)));
    save(&lock, &shared);
    let check = ["runtime", "check"];
    ok(&mut p.cli(&check));
    assert_eq!(ok(p.cli(LOCK).arg("--offline"))["lock"], shared);
    assert_eq!(ok(&mut p.cli(&["runtime", "restore"]))["lock"], shared);
    assert_eq!(p.lock(), shared);

    let mut missing = shared.clone();
    missing["platforms"].as_object_mut().unwrap().remove(&host);
    save(&lock, &missing);
    assert_detail(&mut p.cli(&check), "lock-platform-unavailable");
    assert_eq!(ok(p.cli(LOCK).arg("--platform"))["lock"], shared);
    let mut tampered = shared.clone();
    tampered["platforms"][&host]["components"]["app"]["runtime"]["files"]["0"] =
        json!(format!("sha256:{}", "b".repeat(64)));
    save(&lock, &tampered);
    assert_detail(&mut p.cli(&check), "runtime-changed");

    save(&lock, &shared);
    let before = fs::read(&lock).unwrap();
    p.provider["description"]["version"] = json!("2.0.0");
    p.save();
    assert_detail(
        p.cli(LOCK).arg("--platform"),
        "lock-platform-composition-changed",
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
    p.provider["description"]["version"] = json!("1.0.0");
    p.config["components"]["app"]["path"] = json!("other");
    p.save();
    assert_detail(
        p.cli(LOCK).arg("--platform"),
        "lock-platform-config-changed",
    );
    assert_eq!(fs::read(&lock).unwrap(), before);
}

#[test]
fn runtime_yaml_examples_parse_offline() {
    let p = Project::new();
    for doc in ["external-services.md", "external-runtimes.md"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs")
            .join(doc);
        let text = fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        let mut count = 0;
        for section in text.split("```yaml\n").skip(1) {
            let (block, _) = section.split_once("```").expect("unclosed YAML block");
            if !block.contains("schema: lekalo/runtime-config/v1") {
                continue;
            }
            count += 1;
            fs::write(p.root.join("lekalo.yaml"), block).unwrap();
            let output = run(p.cli(LOCK).arg("--offline"));
            if !output.status.success() {
                let report: Value = serde_json::from_slice(&output.stderr).unwrap();
                let detail = &report["diagnostics"][0]["data"]["detail"];
                assert!(
                    detail != "document-invalid" && detail != "config-invalid",
                    "{doc}: {block}\n{report}"
                );
            }
        }
        assert!(count > 0, "no runtime examples in {doc}");
    }
}
