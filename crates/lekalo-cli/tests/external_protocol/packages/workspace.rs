//! Exercise workspace checks through the CLI with separate producer and
//! consumer projects. Each consumer stores its own accepted bundle.
use super::*;

const VALIDATE: &[&str] = &["validate", "--strict"];
const DOCTOR: &[&str] = &["doctor", "--workspace"];
const MANIFEST: &str = "lekalo.workspace.yaml";
const TASKS: &str = "module-api/reference/tasks";
const WEATHER_DIGEST: &str =
    "sha256:db00f6c66989b289611572953b77d440dda1ba1b5d78b8e0a45fdca36f742651";

fn project() -> Project {
    let mut p = Project::empty("workspace");
    p.provider = json!({"description":description("independent-zen"), "reader":"http"});
    save(&p.entry, &p.provider);
    p
}

fn workspace(root: &Path, mut spec: Value) {
    spec["schema"] = json!("lekalo/workspace/v1");
    save(&root.join(MANIFEST), &spec);
}

fn runtime(p: &Project, root: &Path, name: &str, mut component: Value) -> Value {
    fs::create_dir_all(root.join(component["path"].as_str().unwrap())).unwrap();
    component["runtime"] = json!({"command":[p.executable,p.entry]});
    save(
        &root.join("lekalo.yaml"),
        &json!({
            "schema":"lekalo/runtime-config/v1", "components":{(name):component}
        }),
    );
    ok(p.cli(LOCK).current_dir(root))["lock"].take()
}

fn accept(p: &Project, name: &str) -> Value {
    let api = p.root.join("api");
    let web = p.root.join("web");
    let bundle = ok(p.cli(&["workspace", "export", name]).current_dir(api));
    let file = format!("{name}.json");
    save(&web.join(&file), &bundle);
    workspace(
        &web,
        json!({"imports":{(name):{
            "from":"api", "export":name, "bundle":file, "digest":bundle["digest"]
        }}}),
    );
    bundle
}

fn validate_detached(p: &Project) {
    let api = p.root.join("api");
    let separate = p.dir.path().join("separate-api-checkout");
    fs::rename(&api, &separate).unwrap();
    ok(p.cli(VALIDATE).current_dir(p.root.join("web")));
    fs::rename(separate, api).unwrap();
}

fn failure(cmd: &mut Command, code: i32) -> Value {
    let output = run(cmd);
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    })
    .unwrap()
}

#[test]
fn parent_tracks_runtime_exports_without_updating_the_consumer() {
    let p = project();
    let api = p.root.join("api");
    let web = p.root.join("web");
    for root in [&api, &web] {
        fs::create_dir_all(root.join("src")).unwrap();
    }
    let policy = dir(&p, "route-policy");
    let mut manifest = rules_manifest("route-policy");
    manifest["rules"] = json!("routes.json");
    manifest["files"] = json!(["routes.json"]);
    save(&policy.join("lekalo.package.json"), &manifest);
    save(
        &policy.join("routes.json"),
        &route_rule("health-route", "/health"),
    );
    let component = json!({"path":"src","rules":[local(&policy)]});
    let source = api.join("src/routes.zen");
    let client = web.join("src/http.zen");
    fs::write(&source, "GET /health\nGET /orders").unwrap();
    fs::write(&client, "GET /health\n").unwrap();
    let producer = runtime(&p, &api, "app", component.clone());
    let consumer = runtime(&p, &web, "app", component);
    let pin = &producer["components"]["app"]["rules"][0]["digest"];
    assert_eq!(pin, &consumer["components"]["app"]["rules"][0]["digest"]);
    for root in [&api, &web] {
        ok(p.cli(VALIDATE).current_dir(root));
    }
    fs::write(&client, "GET /v2/health\n").unwrap();
    let invalid = failure(p.cli(VALIDATE).current_dir(&web), 1);
    assert_eq!(invalid["diagnostics"][0]["data"]["rule"], "health-route");
    fs::write(&client, "GET /health\n").unwrap();

    workspace(
        &api,
        json!({"exports":{"routes":{
            "kind":"runtime-fact","component":"app","package":"route-policy","rule":"health-route"
        }}}),
    );
    let bundle = accept(&p, "routes");
    workspace(&p.root, json!({"children":{"api":"api","web":"web"}}));
    let mut dependency = json!({"consumer":"web","import":"routes","producer":"api",
        "export":"routes","digest":bundle["digest"]});
    assert_eq!(
        ok(&mut p.cli(VALIDATE))["dependencies"],
        json!([dependency])
    );

    // Inventory must neither execute a source check nor repair the cache.
    let lock = api.join(LOCKFILE);
    let before = fs::read(&lock).unwrap();
    let report = ok(&mut p.cli(DOCTOR));
    assert_eq!(report["identity"], "dev.lekalo.workspace-doctor@1.3.1");
    assert_eq!(report["verdict"], "incomplete");
    assert_eq!(
        report["children"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["api", "web"]
    );
    assert_eq!(report["children"]["api"]["path"], "api");
    let inventory = &report["children"]["api"]["runtime"];
    assert_eq!(inventory["state"], "pinned");
    assert_eq!(inventory["sourceCheck"], "not-run");
    let app = &inventory["components"]["app"];
    assert_eq!(app["runtime"]["id"], "independent-zen");
    assert_eq!(&app["rules"][0]["digest"], pin);
    dependency["state"] = json!("not-checked");
    dependency["detail"] = json!("runtime-export");
    assert_eq!(report["contracts"], json!([dependency]));
    let private_dir = p.dir.path().file_name().unwrap().to_str().unwrap();
    assert!(!report.to_string().contains(private_dir));
    let missing = p.dir.path().join("missing-cache");
    let blocked = ok(p.cli(DOCTOR).env("LEKALO_PACKAGE_HOME", &missing));
    assert_eq!(blocked["verdict"], "blocked");
    assert_eq!(
        blocked["children"]["api"]["runtime"],
        json!({"state":"blocked","reason":"package-home-unavailable"})
    );
    assert!(!missing.exists());
    assert_eq!(fs::read(lock).unwrap(), before);

    fs::write(&source, "GET /orders\nGET /health").unwrap();
    ok(&mut p.cli(VALIDATE));
    fs::write(&source, "GET /health\nGET /v2/orders").unwrap();
    ok(p.cli(VALIDATE).current_dir(&api));
    validate_detached(&p);
    diagnostic(
        &mut p.cli(VALIDATE),
        "workspace-contract-changed/web/routes/api/unknown",
        Some(1),
    );
    let accepted = web.join("routes.json");
    assert_eq!(read(&accepted), bundle);

    fs::write(source, "GET /orders").unwrap();
    let invalid = failure(p.cli(CHECK).current_dir(api), 1);
    assert_eq!(invalid["diagnostics"][0]["data"]["rule"], "health-route");
    let parent = failure(&mut p.cli(VALIDATE), 1);
    let errors = parent["diagnostics"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|d| d["data"]["detail"] == "workspace-child-invalid/api/runtime.rule-failed"),
        "{parent}"
    );
    assert!(
        errors
            .iter()
            .any(|d| d["data"]["detail"] == "workspace-export-unavailable/web/routes/api"),
        "{parent}"
    );
    let mut tampered = bundle;
    tampered["contract"]["fact"] = json!({"routes":[]});
    save(&accepted, &tampered);
    diagnostic(
        p.cli(VALIDATE).current_dir(web),
        "workspace-pin-mismatch/routes",
        Some(1),
    );
}

fn export_tasks(api: &Path) {
    workspace(
        api,
        json!({"exports":{"tasks":{
            "kind":"module-api","api":"module-api.json","module":"tasks"
        }}}),
    );
}

#[test]
fn configured_runtime_preserves_module_api_and_consumer_lock_checks() {
    let p = project();
    copy_tree(&fixture(TASKS), &p.root);
    let args = ["validate", "--module-api", "module-api.json"];
    let baseline = ok(&mut p.cli(&args));
    runtime(&p, &p.root, "app", json!({"path":"src"}));
    assert_eq!(ok(&mut p.cli(&args)), baseline);
    export_tasks(&p.root);
    assert_eq!(ok(&mut p.cli(&args)), baseline);

    let mut lock = ok(&mut p.cli(&[
        "module",
        "api",
        "lock",
        "--api",
        "module-api.json",
        "--module",
        "tasks",
        "--consumer",
        "planner",
    ]))["moduleApiLock"]
        .take();
    let file = p.root.join("consumer.json");
    save(&file, &lock);
    let extra = ["--module-api-lock", "consumer.json"];
    ok(p.cli(&args).args(extra));
    lock["digest"] = json!(format!("sha256:{}", "a".repeat(64)));
    save(&file, &lock);
    let stale = failure(p.cli(&args).args(extra), 3);
    assert_eq!(stale["diagnostics"][0]["id"], "module-api.lock-stale");
    assert_eq!(stale["diagnostics"][0]["data"]["detail"], "lock-digest");
    assert_eq!(stale["diagnostics"][1]["id"], "module-api.policy-denied");
    let published = ok(&mut p.cli(&["workspace", "export", "tasks"]));
    let standalone = ok(&mut p.cli(&[
        "module",
        "api",
        "export",
        "tasks",
        "--api",
        "module-api.json",
    ]));
    assert_eq!(
        published["digest"],
        standalone["modulePublicContract"]["digest"]
    );
}

#[test]
fn parent_classifies_module_api_changes_against_the_accepted_bundle() {
    let p = project();
    let api = p.root.join("api");
    copy_tree(&fixture(TASKS), &api);
    runtime(&p, &p.root.join("web"), "app", json!({"path":"src"}));
    workspace(&p.root, json!({"children":{"api":"api","web":"web"}}));
    export_tasks(&api);
    accept(&p, "tasks");
    let run_from_parent = |args: &[&str]| {
        let mut cmd = p.cli(args);
        cmd.current_dir(p.dir.path())
            .args(["--project", "workspace"]);
        cmd
    };
    let check = || run_from_parent(&["workspace", "check"]);
    let doctor = || ok(&mut run_from_parent(DOCTOR));
    ok(&mut check());
    let initial = doctor();
    assert_eq!(initial["children"]["api"]["model"]["state"], "valid");
    assert_eq!(initial["contracts"][0]["state"], "current");

    let declarations = api.join("lekalo/modules/tasks/entities.yaml");
    let previous = fs::read_to_string(&declarations).unwrap();
    fs::write(
        declarations,
        format!(
            r#"{}
  - id: tasks.reference
    kind: scalar
    version: 1
    description: "External task reference"
    base: uuid
    visibility: project
"#,
            previous.trim_end()
        ),
    )
    .unwrap();
    let path = api.join("module-api.json");
    let mut spec = read(&path);
    spec["modules"][0]["apiVersion"] = json!("1.3.0");
    spec["modules"][0]["exports"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "export":"tasks.reference","kind":"scalar","since":"1.3.0","aliasOf":null
        }));
    save(&path, &spec);
    diagnostic(
        &mut check(),
        "workspace-contract-changed/web/tasks/api/compatible",
        Some(1),
    );
    let changed = doctor();
    assert_eq!(changed["verdict"], "blocked");
    assert_eq!(changed["contracts"][0]["state"], "changed");
    assert_eq!(changed["contracts"][0]["detail"], "compatible");
    let additive = accept(&p, "tasks");
    ok(&mut check());

    spec["modules"][0]["apiVersion"] = json!("2.0.0");
    spec["modules"][0]["exports"]
        .as_array_mut()
        .unwrap()
        .pop()
        .unwrap();
    save(&path, &spec);
    validate_detached(&p);
    diagnostic(
        &mut check(),
        "workspace-contract-changed/web/tasks/api/breaking",
        Some(1),
    );
    assert_eq!(doctor()["contracts"][0]["detail"], "breaking");
    assert_eq!(read(&p.root.join("web/tasks.json")), additive);
}

#[test]
fn parent_pins_a_contract_export_by_its_package_digest() {
    let p = project();
    let api = p.root.join("api");
    copy_tree(&fixture(TASKS), &api);
    copy_tree(
        &fixture("contract-package/weather-api"),
        &api.join("spec/weather"),
    );
    runtime(&p, &p.root.join("web"), "app", json!({"path":"src"}));
    workspace(&p.root, json!({"children":{"api":"api","web":"web"}}));
    workspace(
        &api,
        json!({"exports":{"weather-api":{
            "kind":"contract","document":"spec/weather/openapi.yaml","version":"1.2.0",
            "publisher":"example","license":{"spdx":"MIT","file":"license.txt"}
        }}}),
    );
    let bundle = accept(&p, "weather-api");
    assert_eq!(bundle["kind"], "contract");
    assert_eq!(bundle["digest"], WEATHER_DIGEST);
    let run_from_parent = |args: &[&str]| {
        let mut cmd = p.cli(args);
        cmd.current_dir(p.dir.path())
            .args(["--project", "workspace"]);
        cmd
    };
    let check = || run_from_parent(&["workspace", "check"]);
    let doctor = || ok(&mut run_from_parent(DOCTOR));
    ok(&mut check());
    assert_eq!(doctor()["contracts"][0]["state"], "current");

    // A nested schema change is a different package; the parent sees the
    // drift and, until the comparison modes land (#371), classifies it
    // as unknown rather than guessing.
    let nested = api.join("spec/weather/schemas/user.yaml");
    fs::write(
        &nested,
        fs::read_to_string(&nested)
            .unwrap()
            .replace("maxLength: 80", "maxLength: 40"),
    )
    .unwrap();
    diagnostic(
        &mut check(),
        "workspace-contract-changed/web/weather-api/api/unknown",
        Some(1),
    );
    assert_eq!(doctor()["contracts"][0]["state"], "changed");
    assert_eq!(doctor()["contracts"][0]["detail"], "unknown");
    let accepted = accept(&p, "weather-api");
    ok(&mut check());

    // `--out` writes the declared package beside the receipt; the other
    // kinds refuse it.
    let out = p.dir.path().join("weather-api-1.2.0");
    let written = ok(&mut p.cli(&[
        "workspace",
        "export",
        "weather-api",
        "--project",
        "api",
        "--out",
        out.to_str().unwrap(),
    ]));
    assert_eq!(written["digest"], accepted["digest"]);
    let mut written_names: Vec<_> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
        .collect();
    written_names.sort();
    assert_eq!(
        written_names,
        vec!["license.txt", "manifest.json", "openapi.yaml", "schemas"]
    );
}

#[test]
fn parent_reports_child_schema_drift_without_rewriting_the_lock() {
    let p = project();
    let api = p.root.join("api");
    copy_tree(&fixture("validation/valid/base"), &api);
    workspace(&p.root, json!({"children":{"api":"api"}}));
    let schemas = api.join("lekalo/contracts/action");
    fs::create_dir_all(&schemas).unwrap();
    let schema = schemas.join("1.0.0.schema.json");
    save(&schema, &json!(true));
    ok(p.cli(&["lock", "--offline"]).current_dir(&api));
    let lock = api.join("lekalo.lock");
    let accepted = fs::read(&lock).unwrap();
    ok(&mut p.cli(VALIDATE));

    save(&schema, &json!(false));
    diagnostic(
        &mut p.cli(VALIDATE),
        "workspace-child-invalid/api/lock.digest-mismatch",
        Some(1),
    );
    let report = ok(&mut p.cli(DOCTOR));
    assert_eq!(report["verdict"], "blocked");
    assert_eq!(
        report["children"]["api"]["schemaPins"]["diagnostics"],
        json!(["lock.digest-mismatch"])
    );
    assert_eq!(fs::read(lock).unwrap(), accepted);
}

#[test]
fn nested_children_do_not_inherit_the_parent_route_policy() {
    let p = project();
    let web = p.root.join("web");
    fs::create_dir(p.root.join("parent-src")).unwrap();
    fs::create_dir_all(web.join("src")).unwrap();
    let policy = rules_pack(
        &p,
        &rules_manifest("parent-admin-rules"),
        &route_rule("admin-route", "/admin-only"),
    );
    let routes = p.root.join("parent-src/routes.zen");
    fs::write(&routes, "GET /admin-only\n").unwrap();
    runtime(
        &p,
        &p.root,
        "admin",
        json!({"path":"parent-src","rules":[local(&policy)]}),
    );
    fs::write(web.join("src/routes.zen"), "GET /public\n").unwrap();
    runtime(&p, &web, "app", json!({"path":"src","rules":[]}));
    workspace(&p.root, json!({"children":{"web":"web"}}));
    ok(p.cli(VALIDATE).current_dir(&web));
    let report = ok(&mut p.cli(VALIDATE));
    assert_eq!(report["children"]["web"], "valid");

    fs::write(routes, "GET /other\n").unwrap();
    let invalid = failure(&mut p.cli(VALIDATE), 1);
    assert_eq!(invalid["diagnostics"][0]["data"]["rule"], "admin-route");
    ok(p.cli(VALIDATE).current_dir(web));
}

fn paired_models() -> (Project, PathBuf, PathBuf) {
    let p = project();
    let api = p.root.join("api");
    let web = p.root.join("web");
    for child in [&api, &web] {
        copy_tree(&fixture("validation/valid/base"), child);
    }
    workspace(&p.root, json!({"children":{"api":"api","web":"web"}}));
    (p, api, web)
}

#[test]
fn cyclic_child_imports_and_self_imports_are_rejected() {
    let (p, api, web) = paired_models();
    let pin = format!("sha256:{}", "a".repeat(64));
    workspace(
        &api,
        json!({"imports":{"from_web":{
            "from":"web","export":"ui","bundle":"ui.json","digest":pin
        }}}),
    );
    workspace(
        &web,
        json!({"imports":{"from_api":{
            "from":"api","export":"routes","bundle":"routes.json","digest":pin
        }}}),
    );
    for args in [VALIDATE, DOCTOR] {
        diagnostic(&mut p.cli(args), "workspace-import-cycle", Some(1));
    }
    fs::remove_file(web.join(MANIFEST)).unwrap();
    workspace(
        &api,
        json!({"imports":{"self_ref":{
            "from":"api","export":"routes","bundle":"routes.json","digest":pin
        }}}),
    );
    diagnostic(&mut p.cli(VALIDATE), "workspace-import-cycle", Some(1));
}

#[test]
fn doctor_reports_child_evidence_and_blocks_on_payload_tampering() {
    let (p, api, web) = paired_models();
    let package = api.join("ev-pack");
    fs::create_dir(&package).unwrap();
    let manifest = package.join("lekalo.package.json");
    let payload = package.join("payload.schema.json");
    save(
        &manifest,
        &json!({"schema":"lekalo/package/v1","id":"ev-pack","version":"1.0.0",
        "kind":"evidence","files":["payload.schema.json"]}),
    );
    save(&payload, &json!({"type":"object"}));
    // Compute the expected package digest independently from the fixture bytes.
    let schema_digest = digest(&fs::read(&payload).unwrap());
    let files = json!({
        "lekalo.package.json":digest(&fs::read(&manifest).unwrap()),
        "payload.schema.json":schema_digest
    });
    let package_digest = digest(&serde_json::to_vec(&files).unwrap());
    let pin = format!("sha256:{}", "a".repeat(64));
    save(
        &api.join("lekalo.evidence.json"),
        &json!({
            "schema":"lekalo/evidence-config/v1","scans":[{
                "target":"demo","producer":{"id":"demo","version":"1.0.0","digest":pin},
                "entry_digest":pin,"program_digest":pin,
                "families":{"demo":{"source":"path:ev-pack","package_digest":package_digest,"schema_digest":schema_digest}}
            }]
        }),
    );
    let clean = ok(&mut p.cli(DOCTOR));
    assert_eq!(clean["schemaVersion"], "lekalo/workspace-doctor/v1.3.7");
    assert_eq!(clean["identity"], "dev.lekalo.workspace-doctor@1.3.7");
    assert_eq!(clean["verdict"], "ready");
    let evidence = &clean["children"]["api"]["evidence"];
    assert_eq!(evidence["state"], "valid");
    assert_eq!(
        evidence["scans"][0]["families"]["demo"]["packageDigest"],
        package_digest
    );
    assert_eq!(
        clean["children"]["web"]["evidence"]["state"],
        "not-configured"
    );

    fs::create_dir(web.join("src")).unwrap();
    fs::write(web.join("src/routes.zen"), "GET /health\n").unwrap();
    runtime(&p, &web, "app", json!({"path":"src","rules":[]}));
    let report = ok(p.cli(&["doctor"]).current_dir(web));
    assert_eq!(report["schemaVersion"], "lekalo/doctor/v1.3.7");
    let packs = &report["packs"]["runtime"];
    assert_eq!(packs["state"], "pinned");
    assert_eq!(
        packs["components"]["app"]["runtime"]["id"],
        "independent-zen"
    );

    save(&payload, &json!({"type":"string"}));
    let blocked = ok(&mut p.cli(DOCTOR));
    assert_eq!(blocked["verdict"], "blocked");
    let evidence = &blocked["children"]["api"]["evidence"];
    assert_eq!(evidence["state"], "blocked");
    assert_eq!(evidence["reason"], "evidence-package-invalid");
}
