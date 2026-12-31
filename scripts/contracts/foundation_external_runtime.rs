use lekalo_contract_gates::{capture_for, check_status, checkout_binary, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const LOCKFILE: &str = "lekalo.runtime.lock";
const LOCK: &[&str] = &["runtime", "lock"];
const CHECK: &[&str] = &["runtime", "check"];
// The TypeScript package exercises its language bindings with the public CLI
// in test/portable-framework-packs.mjs. Here the host composes independent
// policies over the same files without depending on a language interpreter.
const ROUTES: &[(&str, &str, &str)] = &[
    ("service/health.txt", "/health", "health-route"),
    ("service/orders.txt", "/orders", "orders-route"),
    ("service/ready.txt", "/ready", "ready-route"),
    ("neutral/empty.txt", "", ""),
];
const PYTHON: &[(&str, &str, &str)] = &[
    ("py/main.py", "from fastapi import FastAPI\napp=FastAPI()\n@app.get('/health')\ndef health(): return {}\n", "health-route"),
    ("mcp/server.py", "from fastmcp import FastMCP\nserver = FastMCP('demo')\n@server.tool()\ndef health():\n    return 'ok'\n", "registered-tools"),
];

struct Runtime<'a> {
    binary: &'a Path,
    scratch: tempfile::TempDir,
    project: PathBuf,
    isolated_services: bool,
    calls: usize,
}

fn emit(file: &Path, doc: &Value) -> Result<()> {
    fs::write(file, serde_json::to_vec_pretty(doc)?)?;
    Ok(())
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        format!(
            "external runtime fixture path is not UTF-8: {}",
            path.display()
        )
        .into()
    })
}

fn external_package(root: &Path, name: &str) -> Result<String> {
    let mut command = if let Some(binary) = std::env::var_os("LEKALO_EXTERNAL_TOOL_BIN") {
        Command::new(std::path::absolute(binary)?)
    } else {
        let mut cargo = Command::new("cargo");
        cargo.args([
            "run",
            "--quiet",
            "--manifest-path",
            "scripts/ci/Cargo.toml",
            "--locked",
            "--bin",
            "lekalo-external-tool",
            "--",
        ]);
        cargo
    };
    let output = capture_for(
        command.current_dir(root).arg(name),
        1024 * 1024,
        Duration::from_secs(180),
    )?;
    check_status(&output, &[name], 0)?;
    let path = std::str::from_utf8(&output.stdout)?.trim();
    if path.is_empty() || !root.join(path).is_dir() {
        return Err(format!("missing pinned external package {name}").into());
    }
    Ok(format!("path:{path}"))
}

impl<'a> Runtime<'a> {
    fn new(
        binary: &'a Path,
        prefix: &str,
        components: &[&str],
        isolated_services: bool,
    ) -> Result<Self> {
        let scratch = tempfile::Builder::new().prefix(prefix).tempdir()?;
        let project = scratch.path().join("project");
        for component in components {
            fs::create_dir_all(project.join(component))?;
        }
        Ok(Self {
            binary,
            scratch,
            project,
            isolated_services,
            calls: 0,
        })
    }

    fn fixture(&self, mode: &str) -> Result<Value> {
        let executable = self
            .scratch
            .path()
            .join(format!("runtime-fixture{}", std::env::consts::EXE_SUFFIX));
        if !executable.is_file() {
            fs::copy(std::env::current_exe()?, &executable)?;
        }
        Ok(json!([
            utf8(&executable)?,
            "external-runtime-fixture",
            mode
        ]))
    }

    fn run(&mut self, cwd: &Path, args: &[&str], services: Option<&Value>) -> Result<Output> {
        let mut command = Command::new(self.binary);
        command
            .current_dir(cwd)
            .arg("--json")
            .args(args)
            .env("LEKALO_PACKAGE_HOME", self.scratch.path().join("cache"));
        if self.isolated_services {
            command
                .env_remove("LEKALO_SERVICES")
                .env_remove("LEKALO_STORAGE_PROVIDER");
        }
        if let Some(services) = services {
            command.env("LEKALO_SERVICES", services.to_string());
        }
        let output = capture_for(&mut command, 16 * 1024 * 1024, Duration::from_secs(120))?;
        self.calls += 1;
        Ok(output)
    }

    fn local(&mut self, args: &[&str]) -> Result<Output> {
        self.run(&self.project.clone(), args, None)
    }
}

fn ok(output: Output) -> Result<Value> {
    check_status(&output, &["external runtime"], 0)?;
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn refused(output: Output, code: Option<i32>, detail: &str) -> Result<()> {
    if let Some(code) = code {
        check_status(&output, &["external runtime"], code)?;
    } else {
        assert!(!output.status.success(), "unexpected success for {detail}");
    }
    let result: Value = serde_json::from_slice(&output.stderr)?;
    assert_eq!(result["diagnostics"][0]["data"]["detail"], detail);
    Ok(())
}

#[cfg(windows)]
pub(super) fn windows_launch(binary: &Path) -> Result<usize> {
    let mut runtime = Runtime::new(binary, "lekalo-runtime-start-", &["app"], false)?;
    let file = runtime.project.join("lekalo.yaml");
    let lock = runtime.project.join(LOCKFILE);
    let valid = json!({
        "schema":"lekalo/runtime-config/v1",
        "components":{"app":{"path":"app","runtime":{"command":runtime.fixture("startup-fixture")?}}}
    });
    let mut config = valid.clone();
    let missing = runtime.scratch.path().join("missing-executable");
    let cases = [
        ("executable-missing", json!([utf8(&missing)?])),
        ("runtime-exit-failed", runtime.fixture("exit-7")?),
        ("runtime-dll-not-found", runtime.fixture("dll-not-found")?),
    ];
    let mut before = None;
    for existing in [false, true] {
        if existing {
            emit(&file, &valid)?;
            ok(runtime.local(LOCK)?)?;
            before = Some(fs::read(&lock)?);
        }
        for (detail, command) in &cases {
            config["components"]["app"]["runtime"]["command"] = command.clone();
            emit(&file, &config)?;
            refused(runtime.local(LOCK)?, Some(1), detail)?;
            if let Some(before) = &before {
                assert_eq!(
                    &fs::read(&lock)?,
                    before,
                    "{detail}: existing runtime lock changed"
                );
            } else {
                assert!(!lock.try_exists()?, "{detail}: failed startup wrote a lock");
            }
        }
    }
    Ok(runtime.calls)
}

fn snapshot(dialect: &str, column: &str) -> Value {
    json!({
        "schemaVersion":"lekalo/storage-catalog/v1.0.0", "dialect":dialect,
        "tables":[{"name":"notes","columns":[{"name":"body","type":column,"nullable":true}]}]
    })
}

fn compare(
    runtime: &mut Runtime<'_>,
    dir: &Path,
    dialect: &str,
    options: &[&str],
    services: Option<&Value>,
) -> Result<Output> {
    let declared = runtime.scratch.path().join("declared.json");
    let observed = runtime.scratch.path().join("observed.json");
    emit(&declared, &snapshot(dialect, "varchar(64)"))?;
    emit(&observed, &snapshot(dialect, "varchar(128)"))?;
    let args = [
        "storage",
        "catalog-check",
        "--declared",
        utf8(&declared)?,
        "--observed",
        utf8(&observed)?,
    ];
    runtime.run(dir, &[&args[..], options].concat(), services)
}

fn sql(binary: &Path) -> Result<usize> {
    let mut runtime = Runtime::new(binary, "lekalo-component-sql-", &["app", "api"], true)?;
    let provider = std::env::var("LEKALO_STORAGE_PROVIDER")
        .ok()
        .map(|value| serde_json::from_str::<Value>(&value))
        .transpose()?
        .unwrap_or_else(|| json!({"command":["lekalo-sql"]}));
    let application = json!({"command":runtime.fixture("application-reader")?});
    let mut config = json!({
        "schema":"lekalo/runtime-config/v1",
        "services":{"sql":provider},
        "components":{
            "api":{"path":"api","runtime":application,"sql":{"service":"sql","dialect":"postgres"}},
            "app":{"path":"app","runtime":application,"sql":{"service":"sql","dialect":"sqlite"}},
        }
    });
    let project = runtime.project.clone();
    let manifest = project.join("lekalo.yaml");
    emit(&manifest, &config)?;
    let pinned = ok(runtime.local(LOCK)?)?;
    assert_eq!(
        pinned["lock"]["services"]["sql"]["description"]["id"],
        "lekalo-sql"
    );
    assert_eq!(
        pinned["lock"]["components"]["app"]["runtime"]["description"]["id"],
        "application-reader"
    );
    let lock_path = project.join(LOCKFILE);
    let before = fs::read(&lock_path)?;

    let sqlite = ok(compare(
        &mut runtime,
        &project.join("app"),
        "sqlite",
        &[],
        None,
    )?)?;
    assert_eq!(sqlite["catalogCheck"], json!({"equal":true,"drifts":[]}));
    let pg = ok(compare(
        &mut runtime,
        &project.join("api"),
        "postgres",
        &[],
        None,
    )?)?;
    assert_eq!(pg["catalogCheck"]["equal"], false);
    let drifts: Vec<_> = pg["catalogCheck"]["drifts"]
        .as_array()
        .expect("SQL drifts")
        .iter()
        .map(|drift| [&drift["table"]["name"], &drift["column"], &drift["kind"]])
        .collect();
    assert_eq!(
        drifts,
        [[&json!("notes"), &json!("body"), &json!("type-mismatch")]]
    );
    let explicit = ok(compare(
        &mut runtime,
        &project,
        "postgres",
        &["--component", "api"],
        None,
    )?)?;
    assert_eq!(explicit["catalogCheck"], pg["catalogCheck"]);
    refused(
        compare(&mut runtime, &project.join("app"), "postgres", &[], None)?,
        None,
        "sql-dialect-mismatch",
    )?;
    refused(
        compare(
            &mut runtime,
            &project,
            "sqlite",
            &["--component", "unknown"],
            None,
        )?,
        None,
        "sql-component-unknown",
    )?;
    for dialect in ["mariadb", "mysql"] {
        let result = ok(compare(&mut runtime, &project, dialect, &[], None)?)?;
        assert_eq!(result["catalogCheck"]["equal"], false);
    }
    refused(
        compare(
            &mut runtime,
            &project,
            "mysql",
            &[],
            Some(&json!({"sql/a/b":application})),
        )?,
        None,
        "services-invalid",
    )?;
    config["components"]["app"]["sql"]["dialect"] = json!("future-db");
    emit(&manifest, &config)?;
    refused(runtime.local(LOCK)?, None, "sql-dialect-unsupported")?;
    config["components"]["app"]["sql"] = Value::Null;
    emit(&manifest, &config)?;
    refused(runtime.local(LOCK)?, None, "config-invalid")?;
    assert_eq!(
        fs::read(lock_path)?,
        before,
        "invalid config changed the runtime lock"
    );
    Ok(runtime.calls)
}

fn framework_rules(root: &Path, binary: &Path) -> Result<usize> {
    let linux = cfg!(target_os = "linux");
    let names = if linux {
        &["service", "py", "mcp", "neutral"][..]
    } else {
        &["service", "neutral"]
    };
    let mut runtime = Runtime::new(binary, "lekalo-real-packs-", names, false)?;
    let project = runtime.project.clone();
    let reader = json!({"command":runtime.fixture("application-reader")?});
    let mut rules = Vec::new();
    for &(_, route, id) in ROUTES {
        if id.is_empty() {
            continue;
        }
        let pack = project.join(id);
        fs::create_dir(&pack)?;
        emit(
            &pack.join("lekalo.package.json"),
            &json!({
                "schema":"lekalo/package/v1", "id":id, "version":"1.0.0",
                "kind":"rules", "files":["rules.json"], "rules":"rules.json"
            }),
        )?;
        emit(
            &pack.join("rules.json"),
            &json!({
                "schema":"lekalo/contract-rules/v1", "requires":["http.routes/v1"],
                "checks":[{"id":id, "schema":{
                    "type":"object", "required":["routes"],
                    "properties":{"routes":{"type":"array","contains":{"const":{"method":"GET","path":route}}}}
                }}]
            }),
        )?;
        rules.push(format!("path:{id}"));
    }
    let python_sources = if linux { PYTHON } else { &[] };
    for (path, source, _) in ROUTES.iter().chain(python_sources) {
        fs::write(project.join(path), source)?;
    }
    let mut config = json!({
        "schema":"lekalo/runtime-config/v1",
        "components":{
            "service":{"path":"service","runtime":reader,"rules":rules},
            "neutral":{"path":"neutral","runtime":reader,"rules":[]},
        }
    });
    if linux {
        let python = external_package(root, "lekalo-python")?;
        config["components"]["py"] = json!({"path":"py","runtime":python,"rules":[external_package(root,"lekalo-python-fastapi")?]});
        config["components"]["mcp"] = json!({"path":"mcp","runtime":python,"rules":[external_package(root,"lekalo-python-fastmcp")?]});
    }
    let config_file = project.join("lekalo.yaml");
    let lock_file = project.join(LOCKFILE);
    emit(&config_file, &config)?;
    let locked = ok(runtime.local(LOCK)?)?;
    let components = &locked["lock"]["components"];
    assert_eq!(
        components["service"]["rules"]
            .as_array()
            .expect("composed rules")
            .len(),
        3
    );
    assert_eq!(components["neutral"]["rules"], json!([]));
    if linux {
        let python = &components["py"];
        assert_eq!(python["rules"].as_array().expect("Python rules").len(), 1);
        assert_eq!(python["runtime"]["description"]["version"], "0.3.3");
        assert!(python["runtime"]["description"]["binding_apis"]
            .as_array()
            .expect("Python binding APIs")
            .contains(&json!("python.decorated-routes/v2")));
        let mcp = &components["mcp"]["rules"];
        assert_eq!(mcp.as_array().expect("FastMCP rules").len(), 1);
        for manifest in [&python["rules"][0]["manifest"], &mcp[0]["manifest"]] {
            assert_eq!(manifest["version"], "0.3.1");
            assert_eq!(
                manifest["compatibility"]["runtimes"],
                json!([{"id":"lekalo-python","version":">=0.3.3, <1.0.0"}])
            );
        }
        assert!(mcp[0]["manifest"]["compatibility"]["bindings"]
            .as_array()
            .expect("FastMCP bindings")
            .contains(&json!("python.tool-registration/v1")));
    }
    let report = ok(runtime.local(CHECK)?)?;
    assert_eq!(report["status"], "valid");
    let rows = report["components"]
        .as_array()
        .expect("external runtime components");
    assert_eq!(rows.len(), names.len());
    assert!(rows.iter().all(|row| row["status"] == "valid"));

    for &(path, original, id) in ROUTES.iter().chain(python_sources) {
        let broken = match id {
            "health-route" => original.replacen("/health", "/wrong", 1),
            "orders-route" | "ready-route" => "/wrong".into(),
            "registered-tools" => "from fastmcp import FastMCP\nserver = FastMCP('empty')\n".into(),
            _ => continue,
        };
        let component = path.split_once('/').expect("component source").0;
        let file = project.join(path);
        fs::write(&file, &broken)?;
        let output = runtime.local(&["runtime", "check", "--component", component])?;
        check_status(&output, &["runtime", "check", "--component", component], 1)?;
        let result: Value = serde_json::from_slice(&output.stderr)?;
        assert!(result["diagnostics"]
            .as_array()
            .expect("runtime diagnostics")
            .iter()
            .any(|row| row["data"]["rule"] == id));
        assert_eq!(fs::read_to_string(&file)?, broken);
        fs::write(file, original)?;
    }

    let before = fs::read(&lock_file)?;
    let mut wrong = config.clone();
    wrong["components"]["service"]["rules"] =
        json!([external_package(root, "lekalo-python-fastapi")?]);
    emit(&config_file, &wrong)?;
    refused(runtime.local(LOCK)?, Some(5), "rules-runtime-incompatible")?;
    assert_eq!(fs::read(lock_file)?, before);
    emit(&config_file, &config)?;
    ok(runtime.local(CHECK)?)?;
    for (path, expected, _) in ROUTES.iter().chain(python_sources) {
        assert_eq!(fs::read_to_string(project.join(path))?, *expected);
    }
    Ok(runtime.calls)
}

pub(super) fn verify(root: &Path, launch_only: bool) -> Result<Value> {
    let binary = checkout_binary()?;
    if launch_only {
        #[cfg(windows)]
        return Ok(
            json!({"ok":true,"gate":"external-runtime-launch","cliCalls":windows_launch(&binary)?}),
        );
        #[cfg(not(windows))]
        return Err("external runtime launch diagnostics require Windows".into());
    }
    #[cfg(windows)]
    let windows = windows_launch(&binary)?;
    #[cfg(not(windows))]
    let windows = 0;
    let calls = windows + sql(&binary)? + framework_rules(root, &binary)?;
    Ok(json!({"ok":true,"gate":"external-runtime","cliCalls":calls}))
}
