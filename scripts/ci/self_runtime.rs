//! Exercise the real protocol rules with only the native checker on PATH.
use lekalo_ci::{require, Result};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::{env, fs};

const COMPONENT: &str = "crates/lekalo-core/src/runtime";
const RULES: &str = "lekalo/rules/runtime-protocol";

fn copy_sources(src: &Path, dst: &Path, rules: bool) -> Result<()> {
    fs::create_dir_all(dst)?;
    for item in fs::read_dir(src)? {
        let item = item?;
        let path = item.path();
        let target = dst.join(item.file_name());
        if item.file_type()?.is_dir() && !rules {
            copy_sources(&path, &target, false)?;
        } else if !rules || path.extension().is_some_and(|ext| ext == "json") {
            require(
                item.file_type()?.is_file(),
                format!("Expected file: {}", path.display()),
            )?;
            fs::copy(path, target)?;
        }
    }
    Ok(())
}

fn mutate(source: &str, name: &str) -> Result<String> {
    let mut lines: Vec<_> = source.lines().collect();
    let mut matches = lines.windows(2).enumerate().filter(|(_, pair)| {
        pair[0].trim() == "#[serde(deny_unknown_fields)]"
            && pair[1]
                .trim()
                .strip_prefix("struct ")
                .and_then(|s| s.strip_prefix(name))
                .is_some_and(|tail| tail.trim_start().starts_with('{'))
    });
    let (index, _) = matches
        .next()
        .ok_or_else(|| format!("Missing strict declaration: {name}"))?;
    require(
        matches.next().is_none(),
        format!("Ambiguous declaration: {name}"),
    )?;
    lines.remove(index);
    // A strict same-named decoy outside the protocol boundary must not repair it.
    Ok(format!(
        "{}\n\n#[cfg(test)] mod decoy {{ #[serde(deny_unknown_fields)] struct {name} {{}} }}\n",
        lines.join("\n")
    ))
}

fn main() -> Result<()> {
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-self-runtime-")
        .tempdir_in(
            env::var_os("BB_THREAD_STORAGE")
                .filter(|p| !p.is_empty())
                .map_or_else(env::temp_dir, Into::into),
        )?;
    let bin = scratch.path().join("bin");
    let project = scratch.path().join("project");
    fs::create_dir(&bin)?;
    let checker = format!("lekalo-rust-check{}", env::consts::EXE_SUFFIX);
    let source = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&checker))
        .find(|p| p.is_file())
        .ok_or("Missing lekalo-rust-check on PATH")?;
    fs::copy(source, bin.join(checker))?;
    copy_sources(Path::new(COMPONENT), &project.join(COMPONENT), false)?;
    copy_sources(Path::new(RULES), &project.join(RULES), true)?;
    fs::copy("lekalo.yaml", project.join("lekalo.yaml"))?;
    let cli = env::var_os("LEKALO_BIN")
        .unwrap_or_else(|| format!("target/debug/lekalo{}", env::consts::EXE_SUFFIX).into());
    let run = |args: &[&str], code: i32| -> Result<Value> {
        let result = Command::new(&cli)
            .env("PATH", &bin)
            .env("LEKALO_PACKAGE_HOME", scratch.path().join("package-cache"))
            .arg("--json")
            .args(args)
            .arg("--project")
            .arg(&project)
            .output()?;
        require(
            result.status.code() == Some(code),
            format!("{args:?}: {result:?}"),
        )?;
        Ok(serde_json::from_slice(if code == 0 {
            &result.stdout
        } else {
            &result.stderr
        })?)
    };
    let lock = run(&["runtime", "lock"], 0)?;
    require(
        lock["lock"]["components"]["runtime-protocol"]["runtime"]["description"]["id"]
            == "lekalo-rust",
        "Unexpected native runtime",
    )?;
    run(&["runtime", "lock", "--offline"], 0)?;
    let check = ["validate", "--strict"];
    let valid = run(&check, 0)?;
    require(
        valid["status"] == "valid" && valid["components"][0]["component"] == "runtime-protocol",
        "Expected valid runtime-protocol",
    )?;
    let module = Path::new(COMPONENT).join("mod.rs");
    let original = fs::read_to_string(&module)?;
    for name in ["Response", "ResultRecord"] {
        fs::write(project.join(&module), mutate(&original, name)?)?;
        let refused = run(&check, 1)?;
        require(
            refused["diagnostics"].as_array().is_some_and(|list| {
                list.iter().any(|d| {
                    d["id"] == "runtime.rule-failed"
                        && d["data"]["component"] == "runtime-protocol"
                        && d["data"]["rule"] == "strict-runtime-response"
                })
            }),
            format!("{name}: unexpected rejection {refused}"),
        )?;
    }
    Ok(())
}

#[test]
fn mutation_requires_one_exact_declaration() {
    let source = "#[serde(deny_unknown_fields)]\nstruct Response {\n}\n";
    assert!(mutate(source, "ResultRecord").is_err());
    assert!(mutate(&source.repeat(2), "Response").is_err());
    let changed = mutate(source, "Response").unwrap();
    assert!(changed.starts_with("struct Response {\n}\n"));
    assert!(changed.contains("mod decoy { #[serde(deny_unknown_fields)] struct Response {}"));
}
