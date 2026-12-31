//! Package acceptance with local directories, a disposable Git repository
//! and a file-backed platform release. No network or provider installation.
#[path = "../support/hash.rs"]
mod hash;
use super::*;
use hash::digest;

mod launch;
mod portable;
mod workspace;

const CHECK: &[&str] = &["runtime", "check"];
const LOCKFILE: &str = "lekalo.runtime.lock";

fn description(id: &str) -> Value {
    json!({"id":id,"version":"1.0.0","rules_api":["lekalo/contract-rules/v1"],
        "capabilities":["http.routes/v1"],"operations":["check"]})
}

fn app(id: &str) -> Project {
    let mut p = Project::new();
    fs::create_dir(p.root.join("app")).unwrap();
    p.provider = json!({"description":description(id)});
    p.config = json!({"schema":"lekalo/runtime-config/v1","components":{
        "app":{"path":"app","runtime":{"command":[p.executable,p.entry]},"rules":[]}
    }});
    p.save();
    p
}

fn dir(p: &Project, name: &str) -> PathBuf {
    let path = p.dir.path().join(name);
    fs::create_dir(&path).unwrap();
    path
}

fn local(path: &Path) -> String {
    format!("path:{}", path.display())
}

fn file_url(path: &Path) -> String {
    use std::fmt::Write;
    assert!(path.is_absolute());
    let mut url = String::from(if cfg!(windows) { "file:///" } else { "file://" });
    // Preserve drive letters and separators. Escape spaces and bytes which
    // could otherwise be interpreted as URL, revision or credential delimiters.
    for b in path.to_str().unwrap().bytes() {
        match b {
            b'\\' if cfg!(windows) => url.push('/'),
            b'/' | b':' | b'-' | b'.' | b'_' | b'~' => url.push(b as char),
            c if c.is_ascii_alphanumeric() => url.push(c as char),
            _ => write!(url, "%{b:02X}").unwrap(),
        }
    }
    url
}

fn restore(p: &Project, root: &Path) {
    let cache = p.dir.path().join("fresh-cache");
    assert!(!cache.exists());
    let run = |args: &[&str]| {
        ok(p.cli(args)
            .current_dir(root)
            .env("LEKALO_PACKAGE_HOME", &cache));
    };
    let before = fs::read(root.join(LOCKFILE)).unwrap();
    run(&["runtime", "restore"]);
    assert_eq!(fs::read(root.join(LOCKFILE)).unwrap(), before);
    run(&["runtime", "lock", "--offline"]);
    run(CHECK);
}

#[test]
fn platform_asset_selection_restore_and_tamper() {
    let mut p = app("asset-zen");
    let package = dir(&p, "asset-runtime-pkg");
    let release = dir(&p, "release artifacts").join("provider.json");
    let bytes = fs::read(&p.entry).unwrap();
    fs::write(&release, &bytes).unwrap();
    let sha = digest(&bytes);
    let host = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let other = if cfg!(target_os = "linux") {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    let foreign_sha = format!("sha256:{}", "f".repeat(64));
    let entry = "bin/asset-zen.json";
    let foreign_entry = "bin/asset-foreign.json";
    let manifest_file = package.join("lekalo.package.json");
    let mut manifest = json!({
        "schema":"lekalo/package/v1","id":"asset-zen","version":"1.0.0","kind":"runtime",
        "files":["README.md"], "command":[p.executable,"$asset"],
        "assets":{
            (host.clone()):{"url":file_url(&release),"sha256":sha,"path":entry},
            (other):{"url":"https://example.invalid/foreign.json","sha256":foreign_sha,"path":foreign_entry}
        }
    });
    save(&manifest_file, &manifest);
    fs::write(package.join("README.md"), "asset runtime fixture\n").unwrap();
    fs::write(p.root.join("app/app.zen"), "route GET /health\n").unwrap();
    p.config["components"]["app"]["runtime"] = json!(local(&package));
    p.save();

    let lock = p.lock();
    let pin = &lock["components"]["app"]["runtime"];
    assert_eq!(pin["command"], manifest["command"]);
    let mut expected = manifest["assets"][&host].clone();
    expected["platform"] = json!(host);
    assert_eq!(pin["package"]["asset"], expected);
    assert_eq!(pin["package"]["files"][entry], sha);
    ok(&mut p.cli(CHECK));

    // Add a valid foreign platform row. A host relock must preserve it,
    // without fetching its unreachable artifact.
    let mut shared = ok(p.cli(LOCK).arg("--platform"))["lock"].take();
    let mut row = shared["platforms"][&host].clone();
    let runtime = &mut row["components"]["app"]["runtime"];
    let pkg = &mut runtime["package"];
    pkg["files"].as_object_mut().unwrap().remove(entry).unwrap();
    pkg["files"][foreign_entry] = json!(foreign_sha);
    pkg["asset"] = manifest["assets"][other].clone();
    pkg["asset"]["platform"] = json!(other);
    pkg["digest"] = json!(digest(&serde_json::to_vec(&pkg["files"]).unwrap()));
    runtime["files"]["1"] = json!(foreign_sha);
    shared["platforms"][other] = row;
    let path = p.root.join(LOCKFILE);
    save(&path, &shared);
    schemas::platform("1.3.8").validate(&shared).unwrap();
    ok(&mut p.cli(CHECK));
    assert_eq!(ok(p.cli(LOCK).arg("--platform"))["lock"], shared);
    restore(&p, &p.root);

    fs::remove_file(&path).unwrap();
    fs::write(&release, b"tampered").unwrap();
    diagnostic(
        p.cli(LOCK)
            .env("LEKALO_PACKAGE_HOME", p.dir.path().join("tamper-cache")),
        "asset-digest-mismatch",
        None,
    );
    assert!(!path.exists());
    fs::write(&release, bytes).unwrap();
    manifest["assets"].as_object_mut().unwrap().remove(&host);
    save(&manifest_file, &manifest);
    diagnostic(&mut p.cli(LOCK), "asset-platform-unavailable", Some(5));
    assert!(!path.exists());
}

fn rules_manifest(id: &str) -> Value {
    json!({"schema":"lekalo/package/v1","id":id,"version":"1.0.0",
        "kind":"rules","files":["rules.json"],"rules":"rules.json"})
}

fn rules_pack(p: &Project, manifest: &Value, rules: &Value) -> PathBuf {
    let path = dir(p, manifest["id"].as_str().unwrap());
    save(&path.join("lekalo.package.json"), manifest);
    save(&path.join("rules.json"), rules);
    path
}

fn routes(check: &str) -> Value {
    json!({"schema":"lekalo/contract-rules/v1","requires":["http.routes/v1"],
        "checks":[{"id":check,"schema":{"type":"object","required":["routes"]}}]})
}

#[test]
fn patch_preview_and_widening_require_different_permissions() {
    let mut p = app("esc-rt");
    let mut manifest = rules_manifest("pack-a");
    let pack_a = rules_pack(&p, &manifest, &routes("c1"));
    let pack_b = rules_pack(&p, &rules_manifest("pack-b"), &routes("c2"));
    let file = pack_a.join("lekalo.package.json");
    fs::write(p.root.join("app/a.zen"), "route GET /health\n").unwrap();
    p.config["components"]["app"]["rules"] = json!([local(&pack_a)]);
    p.save();
    p.lock();

    let lock = p.root.join(LOCKFILE);
    let preview = || {
        let before = fs::read(&lock).unwrap();
        let response = ok(p.cli(LOCK).arg("--dry-run"));
        assert_eq!(response["dryRun"], true);
        assert_eq!(fs::read(&lock).unwrap(), before);
        response["diff"].clone()
    };
    manifest["version"] = json!("1.0.1");
    save(&file, &manifest);
    let patch = preview();
    assert_eq!(patch["escalated"], false);
    assert_eq!(
        patch["components_changed"]["app"]["rules"]["packages_updated"][0]["after_version"],
        "1.0.1"
    );
    assert_eq!(ok(&mut p.cli(LOCK))["diff"]["escalated"], false);

    manifest["version"] = json!("1.1.0");
    manifest["dependencies"] = json!([{"id":"pack-b","source":local(&pack_b)}]);
    save(&file, &manifest);
    let before = fs::read(&lock).unwrap();
    let diff = preview();
    let escalation = "component:app:rules.dependencies+pack-b";
    assert_eq!(diff["escalated"], true);
    assert_eq!(diff["escalations"], json!([escalation]));
    let error = diagnostic(&mut p.cli(LOCK), "permission-escalated", None);
    assert_eq!(error["data"]["component"], "app");
    assert_eq!(error["data"]["subject"], escalation);
    assert_eq!(error["data"]["reason"], "allow-escalation-required");
    assert_eq!(fs::read(&lock).unwrap(), before);
    let allowed = ok(p.cli(LOCK).arg("--allow-escalation"));
    assert_eq!(allowed["diff"]["escalated"], true);
    assert_eq!(
        allowed["lock"]["components"]["app"]["rule_dependencies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let desc = &mut p.provider["description"];
    desc["version"] = json!("1.1.0");
    desc["operations"] = json!(["check", "target.version"]);
    desc["capabilities"] = json!(["http.routes/v1", "mcp.tools/v1"]);
    p.save();
    let before = fs::read(&lock).unwrap();
    diagnostic(&mut p.cli(LOCK), "permission-escalated", None);
    assert_eq!(fs::read(&lock).unwrap(), before);
    let allowed = ok(p.cli(LOCK).arg("--allow-escalation"));
    assert_eq!(allowed["diff"]["escalated"], true);
    let delta = &allowed["diff"]["components_changed"]["app"]["runtime"];
    assert_eq!(delta["operations"]["added"], json!(["target.version"]));
    assert_eq!(delta["capabilities"]["added"], json!(["mcp.tools/v1"]));
}

#[test]
fn bindings_compose_per_component_and_overlaps_preserve_the_lock() {
    let mut p = Project::new();
    let mut desc = description("third-party-multi");
    desc["capabilities"] = json!(["http.routes/v1", "mcp.tools/v1"]);
    desc["binding_apis"] = json!(["multi.extractor/v1", "alt.http/v1"]);
    p.provider = json!({"description":desc});
    let mut a = routes("health");
    a["bindings"] = json!({"multi.extractor/v1":{"capability":"http.routes/v1","style":"a"}});
    let mut b = routes("health");
    b["bindings"] = json!({"alt.http/v1":{"style":"b"}});
    let mcp = json!({"schema":"lekalo/contract-rules/v1","requires":["mcp.tools/v1"],
        "bindings":{"multi.extractor/v1":{"capability":"mcp.tools/v1","style":"mcp"}},
        "checks":[{"id":"tools","schema":{"type":"object","required":["tools"]}}]});
    let pack = |id, rules: &Value| local(&rules_pack(&p, &rules_manifest(id), rules));
    let http_a = pack("http-provider-a", &a);
    let http_b = pack("http-provider-b", &b);
    let tools = pack("mcp-provider", &mcp);
    let policy = pack("portable-http-policy", &routes("has-routes"));
    for component in ["service", "neutral"] {
        let root = p.root.join(component);
        fs::create_dir(&root).unwrap();
        fs::write(root.join("server.zen"), "route GET /health\n").unwrap();
    }
    let runtime = json!({"command":[p.executable,p.entry]});
    p.config = json!({"schema":"lekalo/runtime-config/v1","components":{
        "neutral":{"path":"neutral","runtime":runtime,"rules":[]},
        "service":{"path":"service","runtime":runtime,"rules":[http_a,tools,policy]}
    }});
    p.save();
    let lock = p.lock();
    assert_eq!(lock["components"]["neutral"]["rules"], json!([]));
    assert_eq!(
        lock["components"]["service"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let checked = ok(&mut p.cli(CHECK));
    assert_eq!(checked["status"], "valid");
    assert_eq!(checked["components"].as_array().unwrap().len(), 2);
    ok(&mut p.cli(&["validate", "--strict"]));

    let before = fs::read(p.root.join(LOCKFILE)).unwrap();
    p.config["components"]["service"]["rules"] = json!([http_a, http_b]);
    p.save();
    let error = diagnostic(&mut p.cli(LOCK), "rules-capability-conflict", Some(5));
    assert_eq!(error["id"], "runtime.incompatible");
    assert_eq!(error["data"]["component"], "service");
    assert_eq!(error["data"]["subject"], "http.routes/v1");
    assert_eq!(
        error["data"]["reason"],
        "http-provider-a vs http-provider-b"
    );
    assert_eq!(fs::read(p.root.join(LOCKFILE)).unwrap(), before);
}

#[test]
fn runtime_add_reports_lock_state_and_contextual_compatibility_errors() {
    let p = Project::new();
    fs::remove_file(p.root.join("lekalo.yaml")).unwrap();
    for component in ["api", "ml"] {
        fs::create_dir(p.root.join(component)).unwrap();
    }
    let runtime = |id: &str, version: &str, binding: &str| {
        let package = dir(&p, id);
        let mut desc = description(id);
        desc["version"] = json!(version);
        desc["binding_apis"] = json!([binding]);
        save(&package.join("main.json"), &json!({"description":desc}));
        save(
            &package.join("lekalo.package.json"),
            &json!({"schema":"lekalo/package/v1",
            "id":id,"version":version,"kind":"runtime","command":[p.executable,"main.json"],"files":["main.json"]}),
        );
        local(&package)
    };
    let php = runtime("demo-php", "0.3.0", "php.static-router/v1");
    let python = runtime("demo-py", "0.2.0", "python.decorated-object/v1");
    let mut rules = routes("health");
    rules["bindings"] = json!({"php.static-router/v1":{"files":["routes.php"]}});
    let mut manifest = rules_manifest("demo-php-rules");
    manifest["compatibility"] = json!({"runtimes":[{"id":"demo-php","version":">=0.3.0, <1.0.0"}],
        "bindings":["php.static-router/v1"]});
    let pack = rules_pack(&p, &manifest, &rules);
    let config_file = p.root.join("lekalo.yaml");
    ok(&mut p.cli(&[
        "init",
        "--runtime",
        &php,
        "--rules",
        &local(&pack),
        "--component",
        "api",
        "--component-path",
        "api",
    ]));
    assert!(fs::read(&config_file).unwrap().ends_with(b"\n"));
    let add = ["runtime", "add", "ml", "--path", "ml", "--runtime", &python];
    ok(&mut p.cli(&add));
    let dup = diagnostic(&mut p.cli(&add), "component-exists", None);
    assert_eq!(dup["data"]["component"], "ml");
    let before = ok(&mut p.cli(&["status"]));
    assert_eq!(before["schema"], "lekalo/runtime-status/v1");
    assert_eq!(before["verdict"], "blocked");
    assert_eq!(before["lockState"], "missing");
    p.lock();
    for args in [&["doctor"][..], &["status"], &["runtime", "status"]] {
        let report = ok(&mut p.cli(args));
        assert_eq!(report["schema"], "lekalo/runtime-status/v1");
        assert_eq!(report["verdict"], "ready");
        assert_eq!(report["lockState"], "pinned");
        assert_eq!(report["components"].as_array().unwrap().len(), 2);
    }
    ok(&mut p.cli(CHECK));
    let mut config = read(&config_file);
    config["components"]["ml"]["rules"] = json!([local(&pack)]);
    save(&config_file, &config);
    let bad_runtime = diagnostic(&mut p.cli(LOCK), "rules-runtime-incompatible", Some(5));
    assert_eq!(bad_runtime["data"]["component"], "ml");
    assert_eq!(bad_runtime["data"]["subject"], "demo-php-rules");
    save(
        &pack.join("lekalo.package.json"),
        &rules_manifest("demo-php-rules"),
    );
    let bad_binding = diagnostic(&mut p.cli(LOCK), "rules-binding-unsupported", Some(5));
    assert_eq!(bad_binding["data"]["component"], "ml");
    assert_eq!(bad_binding["data"]["subject"], "php.static-router/v1");
    fs::write(
        config_file,
        "schema: lekalo/runtime-config/v1\ncomponents: {}\n",
    )
    .unwrap();
    let flow = diagnostic(&mut p.cli(LOCK), "document-invalid", None);
    assert_eq!(flow["data"]["reason"], "flow-style");
}

fn route_rule(id: &str, path: &str) -> Value {
    let mut doc = routes(id);
    doc["checks"][0]["schema"]["properties"] = json!({
        "routes":{"type":"array","contains":{"type":"object","required":["method","path"],
            "properties":{"method":{"const":"GET"},"path":{"const":path}}}}
    });
    doc
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = run(Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args));
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn base_revision(repo: &Path, version: &str, path: &str) -> String {
    let mut manifest = rules_manifest("base-http-rules");
    manifest["version"] = json!(version);
    save(&repo.join("lekalo.package.json"), &manifest);
    save(&repo.join("rules.json"), &route_rule("health-route", path));
    git(repo, &["add", "."]);
    git(repo, &["commit", "-qm", version]);
    git(repo, &["rev-parse", "HEAD"])
}

#[test]
fn shared_dependencies_are_pinned_checked_and_restored_once() {
    let mut p = app("zen-deps-runtime");
    let base = dir(&p, "base-http-rules");
    git(&base, &["init", "-q"]);
    let rev = base_revision(&base, "1.0.0", "/health");
    let v1 = format!("git+{}#{rev}", file_url(&base));
    let v2 = format!(
        "git+{}#{}",
        file_url(&base),
        base_revision(&base, "2.0.0", "/healthz")
    );
    let mut service = rules_manifest("service-rules");
    service["dependencies"] =
        json!([{"id":"base-http-rules","source":v1,"version":">=1.0.0, <2.0.0"}]);
    let service_dir = rules_pack(&p, &service, &route_rule("orders-route", "/orders"));
    let mut extra = rules_manifest("extra-rules");
    extra["dependencies"] = json!([{"id":"base-http-rules","source":v1,"version":"^1.0.0"}]);
    let extra_dir = rules_pack(&p, &extra, &route_rule("ready-route", "/ready"));
    let source = p.root.join("app/server.zen");
    let all_routes = "route GET /health\nroute GET /orders\nroute GET /ready\n";
    fs::write(&source, all_routes).unwrap();
    p.config["components"]["app"]["rules"] = json!([local(&service_dir), local(&extra_dir)]);
    p.save();

    let lock = p.lock();
    let component = &lock["components"]["app"];
    assert_eq!(component["rules"].as_array().unwrap().len(), 2);
    let deps = component["rule_dependencies"].as_array().unwrap();
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0]["manifest"]["id"], "base-http-rules");
    assert_eq!(deps[0]["revision"], rev);
    let status = ok(&mut p.cli(&["runtime", "status"]));
    assert_eq!(status["verdict"], "ready");
    let reported = status["components"][0]["ruleDependencies"]
        .as_array()
        .unwrap();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0]["id"], "base-http-rules");

    ok(&mut p.cli(CHECK));
    fs::write(&source, "route GET /orders\nroute GET /ready\n").unwrap();
    let missing = run(&mut p.cli(CHECK));
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let report: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(report["diagnostics"][0]["data"]["rule"], "health-route");
    fs::write(&source, all_routes).unwrap();

    let hash = deps[0]["digest"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let cached = p.dir.path().join("cache").join(hash).join("rules.json");
    let original = fs::read(&cached).unwrap();
    fs::write(&cached, [original.as_slice(), b"\n"].concat()).unwrap();
    diagnostic(&mut p.cli(CHECK), "package-changed", None);
    fs::write(&cached, original).unwrap();
    let relocated = dir(&p, "relocated");
    copy_tree(&p.root, &relocated);
    restore(&p, &relocated);

    let before = fs::read(p.root.join(LOCKFILE)).unwrap();
    for (dependency, detail, code) in [
        (
            json!({"id":"base-http-rules","source":v1,"version":">=2.0.0"}),
            "package-dependency-version",
            Some(5),
        ),
        (
            json!({"id":"wrong-id","source":v1}),
            "package-dependency-identity",
            None,
        ),
        (
            json!({"id":"base-http-rules","source":v2}),
            "rules-dependency-conflict",
            Some(5),
        ),
    ] {
        extra["dependencies"] = json!([dependency]);
        save(&extra_dir.join("lekalo.package.json"), &extra);
        diagnostic(&mut p.cli(LOCK), detail, code);
        assert_eq!(fs::read(p.root.join(LOCKFILE)).unwrap(), before);
    }
}

#[test]
fn cycles_and_transitive_binding_conflicts_preserve_the_lock() {
    let mut p = app("zen-deps-runtime");
    p.lock();
    let before = fs::read(p.root.join(LOCKFILE)).unwrap();
    for (a, b) in [("cycle-a", "cycle-b"), ("cycle-b", "cycle-a")] {
        let mut manifest = rules_manifest(a);
        manifest["dependencies"] = json!([{"id":b,"source":local(&p.dir.path().join(b))}]);
        rules_pack(&p, &manifest, &route_rule(a, "/health"));
    }
    p.config["components"]["app"]["rules"] = json!([local(&p.dir.path().join("cycle-a"))]);
    p.save();
    diagnostic(&mut p.cli(LOCK), "package-dependency-cycle", None);
    assert_eq!(fs::read(p.root.join(LOCKFILE)).unwrap(), before);

    let mut b = route_rule("bb", "/health");
    b["bindings"] = json!({"zen.routes-b/v1":{"capability":"http.routes/v1"}});
    let binding_b = rules_pack(&p, &rules_manifest("binding-b"), &b);
    let mut a = route_rule("ba", "/orders");
    a["bindings"] = json!({"zen.routes-a/v1":{"capability":"http.routes/v1"}});
    let mut manifest = rules_manifest("binding-a");
    manifest["dependencies"] = json!([{"id":"binding-b","source":local(&binding_b)}]);
    let binding_a = rules_pack(&p, &manifest, &a);
    p.config["components"]["app"]["rules"] = json!([local(&binding_a)]);
    p.save();
    diagnostic(&mut p.cli(LOCK), "rules-capability-conflict", Some(5));
    assert_eq!(fs::read(p.root.join(LOCKFILE)).unwrap(), before);
}
