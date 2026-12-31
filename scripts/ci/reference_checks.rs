//! Exercise the public exporter and CLI without starting either HTTP application.
use super::{
    digest, git, physical, plain, record_tree, verify_files, write_json, Lock, ADAPTERS, LOCK,
    SHARED,
};
use lekalo_ci::{fixture_process, require, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Deserialize)]
struct Corpus {
    revision: String,
    cases: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    revision: String,
    implemented_http_operations: Vec<String>,
    native_coverage: BTreeMap<String, String>,
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&plain(path)?)?)
}

fn definitions(shared: &Path, names: &[&str]) -> Result<Vec<Value>> {
    #[derive(Deserialize)]
    struct Module {
        definitions: Vec<Value>,
    }
    let mut result = Vec::new();
    for name in names {
        let path = shared.join(format!("lekalo/modules/planner/{name}.yaml"));
        result.extend(read::<Module>(&path)?.definitions);
    }
    Ok(result)
}

fn operations(defs: &[Value]) -> impl Iterator<Item = &Value> {
    defs.iter()
        .filter(|d| d["kind"] == "command" || d["kind"] == "query")
}

fn run(command: &mut Command, expected: i32) -> Result<Vec<u8>> {
    let output = fixture_process::run(command, Duration::from_secs(60))?;
    if output.status.code() != Some(expected) {
        return Err(format!(
            "{command:?} returned {} (expected {expected})\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(if output.stdout.is_empty() {
        output.stderr
    } else {
        output.stdout
    })
}

fn export(home: &Path, target: &str, check_overwrite: bool) -> Result<PathBuf> {
    let output = physical(home)?.join(target);
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(target).arg(&output);
    let receipt: Value = serde_json::from_slice(&run(&mut command, 0)?)?;
    require(
        receipt["ok"] == true && receipt["target"] == target,
        "Invalid export receipt",
    )?;
    if check_overwrite {
        run(&mut command, 1)?;
    }
    Ok(output)
}

fn check_profile(corpus: &Corpus, profile: &Profile, defs: &[Value]) -> Result<()> {
    let cases: BTreeSet<_> = corpus.cases.iter().collect();
    require(
        cases.len() == corpus.cases.len(),
        "Duplicate reference scenario",
    )?;
    require(
        profile
            .native_coverage
            .values()
            .all(|case| cases.contains(case)),
        "Unknown native test",
    )?;
    let mut expected: Vec<_> = profile
        .implemented_http_operations
        .iter()
        .map(|name| format!("planner.{name}"))
        .collect();
    expected.sort();
    let mut actual = operations(defs)
        .map(|d| d["id"].as_str().ok_or("Missing operation id"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    actual.sort_unstable();
    require(
        !expected.is_empty()
            && actual == expected
            && profile.native_coverage.keys().eq(expected.iter()),
        "Model, HTTP profile and native coverage must name the same operations",
    )
}

pub(super) fn source(root: &Path) -> Result<()> {
    let lock: Lock = read(&root.join(LOCK))?;
    verify_files(root, &lock)?;
    require(
        lock.adapters.len() == ADAPTERS.len()
            && ADAPTERS
                .iter()
                .all(|path| lock.adapters.contains_key(*path) && root.join(path).is_file()),
        "Missing reference adapter",
    )?;
    let shared = root.join(SHARED);
    let corpus: Corpus = read(&shared.join("scenarios.json"))?;
    let profile: Profile = read(&shared.join("reference-matrix.json"))?;
    require(
        lock.revision == corpus.revision && lock.revision == profile.revision,
        "Reference revision drift",
    )?;
    let defs = definitions(
        &shared,
        &["module", "entities", "commands", "queries", "bindings"],
    )?;
    check_profile(&corpus, &profile, &defs)?;
    let mut files = BTreeMap::new();
    record_tree(root, SHARED, &mut files)?;
    for path in files.keys() {
        require(
            lock.files.contains_key(path),
            format!("Unlocked reference file {path}"),
        )?;
    }

    let receipt: Value = read(&root.join("examples/planner-laravel/reference-revision.json"))?;
    let candidate = root.join("tests/external/lekalo-php-laravel");
    let commit = String::from_utf8(git(&candidate, &["rev-parse", "HEAD"])?)?;
    require(
        receipt["sourcePackage"] == json!({"id":"lekalo-php-laravel","commit":commit.trim()}),
        "Wrong Laravel source package",
    )?;
    // Compare the Compose input against a fresh export, including composer.lock.
    let scratch = tempfile::tempdir()?;
    let clean = export(scratch.path(), "laravel", false)?;
    let mut expected = BTreeMap::new();
    let mut actual = BTreeMap::new();
    record_tree(&clean, ".", &mut expected)?;
    record_tree(&root.join("examples/planner-laravel"), ".", &mut actual)?;
    require(
        expected == actual,
        "Laravel export inventory or file digest drift",
    )?;
    println!(
        "{}",
        json!({"ok":true,"gate":"reference-projects-static","files":lock.files.len(),"cases":corpus.cases.len()})
    );
    Ok(())
}

fn type_name(value: &Value) -> Result<String> {
    if let Some(name) = value.as_str().or_else(|| value["ref"].as_str()) {
        return Ok(name.into());
    }
    let (outer, inner) = value
        .as_object()
        .filter(|v| v.len() == 1)
        .and_then(|v| v.iter().next())
        .ok_or("Invalid reference type")?;
    Ok(format!("{outer}({})", type_name(inner)?))
}

fn symbol(operation: &Value, defs: &[Value], source: &str, fingerprint: &str) -> Result<Value> {
    let mut inputs = Vec::new();
    for field in operation["input"].as_array().into_iter().flatten() {
        inputs.push(
            json!({"name":field["name"],"type":type_name(&field["type"])?,
            "required":field["required"].as_bool().unwrap_or(true)}),
        );
    }
    let mut effects = Vec::new();
    for id in operation["effects"].as_array().into_iter().flatten() {
        let effect = defs
            .iter()
            .find(|d| d["id"] == *id)
            .ok_or("Missing reference effect")?;
        effects.push(json!({"kind":effect["operation"],"subject":effect["entity"]}));
    }
    let output = (operation["kind"] == "query")
        .then(|| type_name(&operation["returns"]))
        .transpose()?;
    Ok(json!({
        "id":operation["id"], "kind":operation["kind"], "source":{"path":source,"line":1},
        "fingerprint":fingerprint,
        "signature":{"inputs":inputs,"output":output,"reads":operation["reads"].as_array().cloned().unwrap_or_default()},
        "effects":effects
    }))
}

struct Cli(PathBuf);

impl Cli {
    fn call(&self, project: &Path, args: &[&str], status: i32) -> Result<Value> {
        let bytes = run(
            Command::new(&self.0).current_dir(project).args(args),
            status,
        )?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn check(&self, project: &Path, status: i32) -> Result<Value> {
        self.call(
            project,
            &[
                "--no-cache",
                "--json",
                "contract",
                "check",
                "--module",
                "planner",
            ],
            status,
        )
    }

    fn check_models(&self) -> Result<()> {
        let home = tempfile::tempdir()?;
        let mut models = Vec::new();
        for target in ["node", "laravel", "brownfield"] {
            let path = export(home.path(), target, true)?;
            if target == "brownfield" {
                require(
                    path.join("migrations/0000_tasks.sql").is_file()
                        && !path.join("schema.sql").exists(),
                    "MySQL export must contain its migration and exclude the PostgreSQL schema",
                )?;
                continue;
            }
            let validation = self.call(
                &path,
                &["--no-cache", "--json", "validate", "--project", "."],
                0,
            )?;
            require(validation["status"] == "valid", "Invalid exported project")?;
            models.push(run(
                Command::new(&self.0).current_dir(path).args([
                    "--no-cache",
                    "--json",
                    "load",
                    "--ir",
                    "--project",
                    ".",
                ]),
                0,
            )?);
        }
        require(
            !models[0].is_empty() && models[0] == models[1],
            "Different canonical planner models",
        )?;
        println!(
            "{}",
            json!({"ok":true,"gate":"reference-model-export","exports":3,"identicalModel":true,"overwriteRefusals":3})
        );
        Ok(())
    }
}

fn refusals(result: &Value, count: usize, code: &str, detail: Option<&str>) -> Result<()> {
    let rows = result["diagnostics"]
        .as_array()
        .ok_or("Missing diagnostics")?;
    require(
        count > 0
            && rows.len() == count
            && rows.iter().all(|d| {
                d["id"] == code && detail.is_none_or(|value| d["data"]["detail"] == value)
            }),
        format!("Expected {count} {code} findings, got {rows:?}"),
    )
}

pub(super) fn models(root: &Path) -> Result<()> {
    let cli = std::env::var_os("LEKALO_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.join("target/debug")
                .join(format!("lekalo{}", std::env::consts::EXE_SUFFIX))
        });
    let cli = Cli(physical(&cli)?);
    cli.check_models()?;
    let shared = root.join(SHARED);
    let defs = definitions(&shared, &["commands", "queries"])?;
    let profile: Profile = read(&shared.join("reference-matrix.json"))?;
    let home = tempfile::tempdir()?;
    let count = operations(&defs).count();
    for ((target, source), manifest_path) in
        [("node", "src/server.mjs"), ("laravel", "src/planner.php")]
            .into_iter()
            .zip(ADAPTERS)
    {
        let output = export(home.path(), target, false)?;
        let path = output.join(source);
        let mut bytes = fs::read(&path)?;
        let fingerprint = digest(&bytes);
        let manifest: Value = read(&root.join(manifest_path))?;
        let symbols = operations(&defs)
            .map(|d| symbol(d, &defs, source, &fingerprint))
            .collect::<Result<Vec<_>>>()?;
        let declaration = json!({
            "schemaVersion":"lekalo/contracted-declaration/v0.4.0",
            "adapter":{"id":manifest["adapter"]["id"],"version":manifest["adapter"]["version"],"digest":null},
            "project":"planner","revision":digest(&fs::read(output.join("reference-revision.json"))?),
            "symbols":symbols, "artifacts":[]
        });
        write_json(&output.join("reference-declaration.json"), &declaration)?;
        cli.call(
            &output,
            &[
                "--json",
                "contract",
                "update",
                "--declaration",
                "reference-declaration.json",
            ],
            0,
        )?;
        refusals(
            &cli.check(&output, 1)?,
            count,
            "contracted.coverage-missing",
            None,
        )?;
        for operation in operations(&defs) {
            let id = operation["id"].as_str().ok_or("Missing operation id")?;
            let case = profile
                .native_coverage
                .get(id)
                .ok_or("Missing native coverage")?;
            cli.call(
                &output,
                &[
                    "--json",
                    "contract",
                    "attach",
                    id,
                    "--native-test",
                    &format!("reference.{target}.{case}"),
                ],
                0,
            )?;
        }
        cli.check(&output, 0)?;
        require(
            fs::read(&path)? == bytes,
            "Contracting modified a maintained source",
        )?;
        bytes.extend_from_slice(b"\n// deliberate source drift\n");
        fs::write(&path, bytes)?;
        refusals(
            &cli.check(&output, 1)?,
            count,
            "contracted.binding-drift",
            Some("fingerprint-mismatch"),
        )?;
        println!("ok - {target}: {count} actual reference bindings, missing coverage refused, attached conformance and source drift refusal");
    }
    println!(
        "{}",
        json!({"ok":true,"gate":"reference-contracted","targets":2,"bindings":count*2,"runtimeQualification":"separate-http-postgres-gate"})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_requires_unique_scenarios_and_complete_operation_names() {
        let mut corpus = Corpus {
            revision: "v1".into(),
            cases: vec!["plan".into()],
        };
        let mut profile = Profile {
            revision: "v1".into(),
            implemented_http_operations: vec!["plan".into()],
            native_coverage: BTreeMap::from([("planner.plan".into(), "plan".into())]),
        };
        let defs = [json!({"kind":"command","id":"planner.plan"})];
        check_profile(&corpus, &profile, &defs).unwrap();
        assert!(check_profile(&corpus, &profile, &[]).is_err());
        corpus.cases.push("plan".into());
        assert!(check_profile(&corpus, &profile, &defs).is_err());
        corpus.cases = vec!["other".into()];
        assert!(check_profile(&corpus, &profile, &defs).is_err());
        profile.native_coverage.clear();
        assert!(check_profile(&corpus, &profile, &defs).is_err());
    }

    #[test]
    fn declarations_preserve_nested_types_optional_fields_and_effects() {
        let defs = [json!({"id":"create","operation":"create","entity":"planner.task"})];
        let op = json!({
            "kind":"command","id":"planner.plan","effects":["create"],
            "input":[{"name":"items", "type":{"list":{"ref":"planner.item"}}, "required":false}]
        });
        let result = symbol(&op, &defs, "src/app", "hash").unwrap();
        assert_eq!(
            result["signature"]["inputs"][0],
            json!({
                "name":"items", "type":"list(planner.item)", "required":false
            })
        );
        assert_eq!(
            result["effects"],
            json!([{"kind":"create","subject":"planner.task"}])
        );
        assert!(symbol(&op, &[], "src/app", "hash").is_err());
    }

    #[test]
    fn every_refusal_must_match_the_expected_count_code_and_detail() {
        let result =
            json!({"diagnostics":[{"id":"drift","data":{"detail":"fingerprint-mismatch"}}]});
        refusals(&result, 1, "drift", Some("fingerprint-mismatch")).unwrap();
        assert!(refusals(&result, 2, "drift", None).is_err());
        assert!(refusals(&result, 1, "other", None).is_err());
        assert!(refusals(&result, 1, "drift", Some("other")).is_err());
        assert!(refusals(&json!({"diagnostics":[]}), 0, "drift", None).is_err());
    }
}
