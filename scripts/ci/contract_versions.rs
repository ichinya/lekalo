mod version_registry;

use lekalo_ci::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

#[derive(Deserialize)]
struct Manifest {
    workspace: Workspace,
}

#[derive(Deserialize)]
struct Workspace {
    package: Package,
}

#[derive(Deserialize)]
struct Package {
    version: String,
}

fn git(root: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new("git")
        .arg("--literal-pathspecs")
        .args(args)
        .current_dir(root)
        .output()?)
}

fn git_success(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = git(root, args)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

fn root() -> Result<PathBuf> {
    let bytes = git_success(&env::current_dir()?, &["rev-parse", "--show-toplevel"])?;
    let path = std::str::from_utf8(&bytes)?.trim_end_matches(['\n', '\r']);
    Ok(PathBuf::from(path))
}

fn artifact(name: &str) -> Option<(&str, &str, &str)> {
    for (offset, _) in name.rmatch_indices(".v") {
        let version_tail = &name[offset + 2..];
        let mut parts = version_tail.splitn(4, '.');
        let (Some(major), Some(minor), Some(patch), Some(_suffix)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if [major, minor, patch]
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
        {
            continue;
        }
        let suffix_at = major.len() + minor.len() + patch.len() + 2;
        return Some((
            &name[..offset],
            &version_tail[..suffix_at],
            &version_tail[suffix_at..],
        ));
    }
    None
}

fn paths(output: &[u8]) -> Result<impl Iterator<Item = &str>> {
    Ok(std::str::from_utf8(output)?
        .split('\0')
        .filter(|path| !path.is_empty()))
}

fn frozen_restore(root: &Path, name: &str) -> Result<bool> {
    let bytes = fs::read(root.join(name))?;
    let commits = git_success(root, &["log", "--format=%H", "--", name])?;
    for commit in std::str::from_utf8(&commits)?.lines() {
        let entry = format!("{commit}:{name}");
        let snapshot = git(root, &["show", &entry])?;
        if snapshot.status.success() && snapshot.stdout == bytes {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check(root: &Path, base: &str) -> Result<Value> {
    let source = fs::read_to_string(root.join("Cargo.toml"))?;
    let manifest: Manifest = toml::from_str(&source)?;
    let product = manifest.workspace.package.version;
    // Resolve the revision before passing it to diff so an operand cannot
    // become a diff option.
    let revision = format!("{base}^{{tree}}");
    let tree = git_success(
        root,
        &["rev-parse", "--verify", "--end-of-options", &revision],
    )?;
    let tree = std::str::from_utf8(&tree)?.trim();
    let diff = git_success(
        root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--diff-filter=ACMRT",
            tree,
            "--",
            "contracts",
        ],
    )?;
    let untracked = git_success(
        root,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            "contracts",
        ],
    )?;
    let changed: BTreeSet<_> = paths(&diff)?.chain(paths(&untracked)?).collect();
    let mut families = BTreeSet::new();
    let mut problems = Vec::new();
    for entry in fs::read_dir(root.join("contracts"))? {
        let name = entry?.file_name();
        let name = name.to_str().ok_or("Contract file name must be UTF-8")?;
        let Some((family, version, suffix)) = artifact(name) else {
            continue;
        };
        families.insert(format!("{family}{suffix}"));
        let path = format!("contracts/{name}");
        if version != product && changed.contains(path.as_str()) && !frozen_restore(root, &path)? {
            problems.push(format!(
                "{name}: changed contract must use product {product}"
            ));
        }
    }
    if !problems.is_empty() {
        problems.sort_unstable();
        return Err(problems.join("\n").into());
    }
    Ok(json!({"ok": true, "product": product, "contractArtifacts": families.len(), "base": base}))
}

fn run() -> Result<Vec<Value>> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => Ok(vec![check(&root()?, "HEAD")?]),
        [flag, base] if flag == "--base" && !base.is_empty() => Ok(vec![check(&root()?, base)?]),
        [flag] if flag == "--registry" => version_registry::verify(&root()?),
        _ => Err("Usage: ci-contract-versions [--base REF | --registry]".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(reports) => {
            for report in reports {
                println!("{report}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
