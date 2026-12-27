use crate::read;
use lekalo_contract_gates::{capture_for, sha256, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

const FIXTURES: &str = "tests/fixtures/module-api";
const CORE: &str = "crates/lekalo-core/tests/fixtures/module-api";
const DEPENDENCIES: &str = "tests/fixtures/module-api/public-dependencies";
const STANDALONE: &str = "tests/fixtures/module-api/standalone";
const DIFF: &str = "tests/fixtures/module-api/diff";

fn write(path: &Path, document: &Value) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, serde_json::to_string_pretty(document)? + "\n")?;
    Ok(())
}

fn seal(mut document: Value) -> Value {
    let mut payload = document.clone();
    payload.sort_all_objects();
    document["digest"] = json!(sha256(format!(
        "lekalo/module-mapping-evidence/1\n{payload}"
    )));
    document
}

pub fn mapping() -> Result<Value> {
    let exported = read("tests/fixtures/module-api/standalone/golden-bundle.json")?;
    let public_digest = exported["digest"]
        .as_str()
        .ok_or("missing standalone bundle digest")?;
    let in_process = seal(json!({
        "schemaVersion": "lekalo/module-mapping-evidence/v0.8.0",
        "identity": "dev.lekalo.module-mapping-evidence@0.8.0",
        "implementation": "in-process", "port": "tasks.inprocess",
        "producer": {"project":"tasks","module":"tasks"}, "publicDigest": public_digest,
        "observations": [
            {
                "operation":"tasks.get_task","kind":"query","inputs":[],
                "results":{"ref":"tasks.task_view"},"errors":[],"effects":[],
                "access":"read","capabilities":[],
            },
            {
                "operation":"tasks.list_tasks","kind":"query","inputs":[],
                "results":{"list":{"ref":"tasks.task_view"}},"errors":[],"effects":[],
                "access":"read","capabilities":[],
            },
            {
                "operation":"tasks.create_task_cmd","kind":"command",
                "inputs":[{"name":"title","required":true,"type":{"ref":"tasks.title"}}],
                "results":null,"errors":[],
                "effects":[{"entity":"tasks.task","operation":"create","emits":["tasks.task_created"]}],
                "access":"write","capabilities":[],
            },
            {
                "operation":"tasks.complete_task_cmd","kind":"command",
                "inputs":[{"name":"task_id","required":true,"type":{"ref":"tasks.task_id"}}],
                "results":null,"errors":[],
                "effects":[{"entity":"tasks.task","operation":"update","emits":[]}],
                "access":"write","capabilities":[],
            },
        ],
        "unsupported":[],"digest":"",
    }));
    // This evidence records the separately authored service port observations.
    let service = seal(json!({
        "schemaVersion": "lekalo/module-mapping-evidence/v0.8.0",
        "identity": "dev.lekalo.module-mapping-evidence@0.8.0",
        "implementation": "extracted-service", "port": "tasks.api",
        "producer": {"project":"tasks","module":"tasks"}, "publicDigest": public_digest,
        "observations": [
            {
                "operation":"tasks.get_task","kind":"query","inputs":[],
                "results":{"ref":"tasks.task_view"},"errors":[],"effects":[],
                "access":"read","capabilities":["http"],
            },
            {
                "operation":"tasks.list_tasks","kind":"query","inputs":[],
                "results":{"list":{"ref":"tasks.task_view"}},"errors":[],"effects":[],
                "access":"read","capabilities":["http"],
            },
            {
                "operation":"tasks.create_task_cmd","kind":"command",
                "inputs":[{"name":"title","required":true,"type":{"ref":"tasks.title"}}],
                "results":null,"errors":[],
                "effects":[{"entity":"tasks.task","operation":"create","emits":["tasks.task_created"]}],
                "access":"write","capabilities":["http"],
            },
            {
                "operation":"tasks.complete_task_cmd","kind":"command",
                "inputs":[{"name":"task_id","required":true,"type":{"ref":"tasks.task_id"}}],
                "results":null,"errors":[],
                "effects":[{"entity":"tasks.task","operation":"update","emits":[]}],
                "access":"write","capabilities":["http"],
            },
        ],
        "unsupported":[],"digest":"",
    }));
    for root in [FIXTURES, CORE] {
        for (port, document) in [("in-process", &in_process), ("service", &service)] {
            write(
                &Path::new(root)
                    .join("mapping")
                    .join(port)
                    .join("mapping-evidence.json"),
                document,
            )?;
        }
    }
    Ok(json!({"inProcess":in_process["digest"],"service":service["digest"]}))
}

struct Renderer {
    binary: PathBuf,
}

impl Renderer {
    fn new() -> Result<Self> {
        let binary = match env::var_os("LEKALO_BIN") {
            Some(path) => std::path::absolute(path)?,
            None => {
                env::current_dir()?.join(format!("target/debug/lekalo{}", env::consts::EXE_SUFFIX))
            }
        };
        Ok(Self { binary })
    }

    fn call(&self, args: &[&str], key: &str) -> Result<Value> {
        let output = capture_for(
            Command::new(&self.binary)
                .args(["--json", "--no-cache", "module", "api"])
                .args(args),
            64 * 1024 * 1024,
            Duration::from_secs(120),
        )?;
        if !output.status.success() {
            return Err(format!(
                "module api {} failed ({})\n{}\n{}",
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        let mut envelope: Value = serde_json::from_slice(&output.stdout)?;
        envelope
            .as_object_mut()
            .and_then(|object| object.shift_remove(key))
            .filter(|value| !value.is_null())
            .ok_or_else(|| format!("module api {} returned no {key}", args.join(" ")).into())
    }

    fn output(&self, folder: &str, name: &str, args: &[&str], key: &str) -> Result<()> {
        write(&Path::new(folder).join(name), &self.call(args, key)?)
    }

    fn source(
        &self,
        action: &str,
        module: &str,
        project: &str,
        key: &str,
        path: &Path,
    ) -> Result<()> {
        let document = self.call(
            &[
                action,
                module,
                "--project",
                project,
                "--api",
                "module-api.json",
            ],
            key,
        )?;
        write(path, &document)
    }

    fn context(&self, folder: &str, name: &str, uses: &str, budget: &str) -> Result<()> {
        let bundle = format!("{folder}/golden-bundle.json");
        self.output(
            folder,
            name,
            &[
                "context",
                &bundle,
                "--consumer",
                "planner",
                "--uses",
                uses,
                "--budget",
                budget,
            ],
            "moduleConsumerContext",
        )
    }

    fn lock(&self, folder: &str) -> Result<()> {
        self.output(
            folder,
            "golden-lock.json",
            &[
                "lock",
                "--project",
                folder,
                "--api",
                "module-api.json",
                "--module",
                "tasks",
                "--consumer",
                "planner",
            ],
            "moduleApiLock",
        )
    }
}

pub(super) fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for item in fs::read_dir(source)? {
        let item = item?;
        let target = dest.join(item.file_name());
        if item.file_type()?.is_dir() {
            copy_tree(&item.path(), &target)?;
        } else {
            fs::copy(item.path(), target)?;
        }
    }
    Ok(())
}

pub fn goldens() -> Result<Value> {
    let renderer = Renderer::new()?;
    let reference = format!("{FIXTURES}/reference/tasks");
    renderer.source(
        "export",
        "tasks",
        &reference,
        "modulePublicContract",
        &Path::new(STANDALONE).join("golden-bundle.json"),
    )?;
    renderer.source(
        "consumers",
        "tasks",
        &reference,
        "moduleApiConsumers",
        &Path::new(STANDALONE).join("golden-consumers.json"),
    )?;
    renderer.output(
        &format!("{FIXTURES}/valid"),
        "golden-report.json",
        &["check", "--project", &reference, "--api", "module-api.json"],
        "moduleApiReport",
    )?;
    let symbols = "tasks.task_view,tasks.get_task";
    renderer.context(STANDALONE, "golden-context.json", symbols, "4000")?;
    renderer.context(STANDALONE, "golden-context-tiny.json", symbols, "16")?;

    for (action, file, key) in [
        ("export", "bundle", "modulePublicContract"),
        ("consumers", "consumers", "moduleApiConsumers"),
    ] {
        for side in ["before", "after"] {
            let path = Path::new(DIFF).join(format!("golden-{file}-{side}.json"));
            renderer.source(action, "tasks", &format!("{DIFF}/{side}"), key, &path)?;
        }
    }
    let before = format!("{DIFF}/golden-bundle-before.json");
    let after = format!("{DIFF}/golden-bundle-after.json");
    let consumers_before = format!("{DIFF}/golden-consumers-before.json");
    let consumers_after = format!("{DIFF}/golden-consumers-after.json");
    let diff = renderer.call(
        &[
            "diff",
            &before,
            &after,
            "--consumers-before",
            &consumers_before,
            "--consumers-after",
            &consumers_after,
        ],
        "moduleApiDiff",
    )?;
    write(
        &Path::new(DIFF).join("golden-diff.json"),
        &json!({"status":"valid","moduleApiDiff":diff}),
    )?;
    renderer.lock(&format!("{FIXTURES}/lock"))?;

    for (module, filename) in [
        ("shared", "golden-bundle-shared.json"),
        ("tasks", "golden-bundle.json"),
    ] {
        renderer.source(
            "export",
            module,
            DEPENDENCIES,
            "modulePublicContract",
            &Path::new(DEPENDENCIES).join(filename),
        )?;
    }
    renderer.lock(DEPENDENCIES)?;
    renderer.context(
        DEPENDENCIES,
        "golden-context.json",
        "tasks.task_envelope",
        "4000",
    )?;

    copy_tree(
        Path::new(DEPENDENCIES),
        &Path::new(CORE).join("public-dependencies"),
    )?;
    for (folder, names) in [
        (
            "standalone",
            &[
                "golden-bundle.json",
                "golden-consumers.json",
                "golden-context.json",
                "golden-context-tiny.json",
            ][..],
        ),
        (
            "diff",
            &[
                "golden-bundle-before.json",
                "golden-bundle-after.json",
                "golden-consumers-before.json",
                "golden-consumers-after.json",
                "golden-diff.json",
            ][..],
        ),
    ] {
        let destination = Path::new(CORE).join(folder);
        let source = Path::new(FIXTURES).join(folder);
        fs::create_dir_all(&destination)?;
        for name in names {
            fs::copy(source.join(name), destination.join(name))?;
        }
    }
    Ok(json!({"ok":true,"regenerated":"module-api goldens"}))
}
