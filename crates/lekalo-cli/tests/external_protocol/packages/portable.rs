//! Two unknown providers read different inputs and share one portable contract.
use super::*;

const VALIDATE: &[&str] = &["validate", "--strict"];
const CHECK_ZEN: &[&str] = &["runtime", "check", "--component", "zen"];

fn project() -> Project {
    let mut p = app("independent-data-runtime");
    p.provider["reader"] = json!("json");
    let mut rules = route_rule("route-contract", "/health");
    let schema = &mut rules["checks"][0]["schema"];
    schema["additionalProperties"] = json!(false);
    schema["properties"]["routes"]["minItems"] = json!(1);
    let pack = local(&rules_pack(
        &p,
        &rules_manifest("portable-http-contract"),
        &rules,
    ));

    let zen = dir(&p, "zen");
    fs::create_dir(zen.join("lib")).unwrap();
    fs::write(zen.join("lib/version.txt"), "1.0.0").unwrap();
    let mut desc = description("third-party-zen");
    desc.as_object_mut().unwrap().remove("version");
    save(
        &zen.join("main.json"),
        &json!({"description":desc, "version_file":"lib/version.txt",
        "forbidden":p.root.join(".private")}),
    );
    save(
        &zen.join("lekalo.package.json"),
        &json!({"schema":"lekalo/package/v1",
        "id":"third-party-zen","version":"1.0.0","kind":"runtime",
        "command":[p.executable,"main.json"],"files":["main.json","lib/version.txt"]}),
    );
    fs::write(p.root.join("app/server.zen"), "route GET /health\n").unwrap();
    fs::create_dir(p.root.join("second")).unwrap();
    save(
        &p.root.join("second/server.json"),
        &json!({"endpoints":[{"verb":"GET","url":"/health"}]}),
    );
    p.config["components"] = json!({
        "zen":{"path":"app","runtime":local(&zen),"rules":[pack]},
        "another":{"path":"second","runtime":{"command":[p.executable,p.entry]},"rules":[pack]}
    });
    p.save();
    p
}

#[test]
fn shared_rules_validate_different_languages_and_confine_inputs() {
    let p = project();
    let lock = p.lock();
    assert_eq!(
        lock["components"]["zen"]["runtime"]["description"]["id"],
        "third-party-zen"
    );
    let report = ok(&mut p.cli(VALIDATE));
    let components = report["components"].as_array().unwrap();
    assert_eq!(components.len(), 2);
    assert!(components.iter().all(|c| c["status"] == "valid"));
    assert_eq!(
        fs::read_to_string(p.root.join(".private")).unwrap(),
        "unchanged"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&p.root, p.dir.path().join("linked-project")).unwrap();
        let linked = || {
            let mut cmd = p.cli(VALIDATE);
            cmd.current_dir(p.dir.path())
                .args(["--project", "linked-project"]);
            cmd
        };
        assert_eq!(ok(&mut linked()), report);
        let evidence = p.root.join("lekalo.evidence.json");
        save(
            &evidence,
            &json!({"schema":"lekalo/evidence-config/unknown","scans":[]}),
        );
        diagnostic(&mut linked(), "evidence-config-invalid", None);
        fs::remove_file(evidence).unwrap();
        let escape = p.root.join("app/escape");
        symlink(&p.entry, &escape).unwrap();
        diagnostic(&mut p.cli(CHECK_ZEN), "source-file-type", None);
        fs::remove_file(escape).unwrap();
    }

    fs::create_dir(p.root.join("lekalo")).unwrap();
    fs::write(p.root.join("lekalo/project.yaml"), "broken: [").unwrap();
    refused(&mut p.cli(VALIDATE), "diagnostics");
}

#[test]
fn rule_failure_and_malformed_replies_have_distinct_diagnostics() {
    let p = project();
    p.lock();
    let source = p.root.join("app/server.zen");
    fs::write(&source, "route GET /broken\n").unwrap();
    let mismatch = run(&mut p.cli(CHECK_ZEN));
    assert_eq!(mismatch.status.code(), Some(1), "{mismatch:?}");
    let report: Value = serde_json::from_slice(&mismatch.stderr).unwrap();
    assert_eq!(report["diagnostics"][0]["data"]["rule"], "route-contract");
    for (mode, detail) in [
        ("PARTIAL", "runtime-incomplete"),
        ("MISSING", "rules-result-missing"),
        ("WRONG_ID", "runtime-response-mismatch"),
        ("WRONG_VERSION", "runtime-response-mismatch"),
        ("EXTRA_ENVELOPE", "runtime-response-invalid"),
        ("EXTRA_RESULT", "runtime-result-invalid"),
        ("YAML", "runtime-response-invalid"),
    ] {
        fs::write(&source, format!("route GET /health\nMODE_{mode}\n")).unwrap();
        diagnostic(&mut p.cli(CHECK_ZEN), detail, None);
    }
}

#[test]
fn direct_and_cached_entries_and_rule_references_are_checked() {
    let mut p = project();
    let lock = p.lock();
    let sha = lock["components"]["zen"]["runtime"]["package"]["digest"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let cached = p.dir.path().join("cache").join(sha).join("main.json");
    for (file, detail) in [(&p.entry, "runtime-changed"), (&cached, "package-changed")] {
        let bytes = fs::read(file).unwrap();
        fs::write(file, [bytes.as_slice(), b"\n"].concat()).unwrap();
        diagnostic(&mut p.cli(CHECK), detail, None);
        fs::write(file, bytes).unwrap();
    }

    let before = fs::read(p.root.join(LOCKFILE)).unwrap();
    for (path, detail) in [
        ("../outside", "component-invalid"),
        (".", "component-overlap"),
    ] {
        p.config["components"]["zen"]["path"] = json!(path);
        p.save();
        diagnostic(&mut p.cli(LOCK), detail, None);
    }
    p.config["components"]["zen"]["path"] = json!("app");
    p.save();
    let rules = p.dir.path().join("portable-http-contract/rules.json");
    let mut doc = read(&rules);
    doc["requires"] = json!(["not-supported/v1"]);
    save(&rules, &doc);
    diagnostic(&mut p.cli(LOCK), "rules-capability-missing", None);
    assert_eq!(fs::read(p.root.join(LOCKFILE)).unwrap(), before);
    doc["requires"] = json!(["http.routes/v1"]);
    doc["checks"][0]["schema"] = json!({"$ref":"https://invalid.example/schema"});
    save(&rules, &doc);
    diagnostic(&mut p.cli(LOCK), "rules-schema-reference", None);
    assert_eq!(fs::read(p.root.join(LOCKFILE)).unwrap(), before);
    fs::write(
        p.root.join("lekalo.yaml"),
        r#"{"schema":"lekalo/runtime-config/v1","components":{},"components":{}}"#,
    )
    .unwrap();
    diagnostic(&mut p.cli(LOCK), "document-invalid", None);
}

#[test]
fn restore_uses_the_pinned_commit_after_the_branch_moves() {
    let mut p = project();
    p.lock();
    let cli_digest = || digest(&fs::read(env!("CARGO_BIN_EXE_lekalo")).unwrap());
    let original = cli_digest();
    ok(p.cli(LOCK).arg("--offline"));
    assert_eq!(cli_digest(), original);
    let repo = p.dir.path().join("zen");
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "fixture"]);
    let revision = git(&repo, &["rev-parse", "HEAD"]);
    p.config["components"]["zen"]["runtime"] = json!(format!("git+{}#HEAD", file_url(&repo)));
    p.save();
    let lock = p.lock();
    assert_eq!(lock["schema"], "lekalo/runtime-lock/v2");
    let pin = &lock["components"]["zen"]["runtime"];
    assert_eq!(pin["package"]["revision"], revision);
    assert_eq!(
        pin["files"].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["0", "1"]
    );
    assert!(!lock.to_string().contains(
        &p.dir
            .path()
            .join("cache")
            .to_str()
            .unwrap()
            .replace('\\', "\\\\")
    ));

    fs::write(repo.join("main.json"), "invalid upstream version").unwrap();
    git(&repo, &["commit", "-qam", "new upstream"]);
    let relocated = dir(&p, "relocated");
    copy_tree(&p.root, &relocated);
    restore(&p, &relocated);
    fs::remove_dir_all(&repo).unwrap();
    fs::remove_dir_all(p.dir.path().join("portable-http-contract")).unwrap();
    ok(p.cli(LOCK).arg("--offline"));
    ok(&mut p.cli(CHECK));
    assert_eq!(cli_digest(), original);
}
