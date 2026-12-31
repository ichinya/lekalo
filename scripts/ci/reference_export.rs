//! Export the pinned public reference projects and author their source lock.
mod reference_checks;

use lekalo_ci::external_cache::{physical, Cache};
use lekalo_ci::{plain, require, sha256, write_new, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};

const LOCK: &str = "examples/reference-projects.lock.json";
const SHARED: &str = "examples/planner-shared";
const BROWNFIELD: &str = "tests/fixtures/pilot/brownfield-mysql";
const ADAPTERS: &[&str] = &[
    "tests/external/lekalo-typescript/adapters/node-typescript/adapter.manifest.json",
    "adapters/php-laravel/adapter.manifest.json",
];
const SOURCE_DESCRIPTION: &str = "Synthetic public reference projects; model derived from the public issue-60 routes corpus. Historical test fixtures remain independent regression inputs.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lock {
    format_version: u32,
    revision: String,
    source: String,
    files: Map<String, Value>,
    postgresql: BTreeMap<String, String>,
    adapters: Map<String, Value>,
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256(bytes))
}

fn safe_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\t', '\r', '\n', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn verify_files(root: &Path, lock: &Lock) -> Result<()> {
    require(
        lock.format_version == 1,
        "Unsupported reference lock version",
    )?;
    for (path, expected) in &lock.files {
        require(safe_path(path), format!("Invalid reference path: {path}"))?;
        require(
            *expected == digest(&fs::read(root.join(path))?),
            format!("source drift: {path}"),
        )?;
    }
    for (path, expected) in &lock.adapters {
        require(safe_path(path), format!("Invalid reference path: {path}"))?;
        let full = root.join(path);
        if full.exists() {
            require(
                *expected == digest(&fs::read(full)?),
                format!("source drift: {path}"),
            )?;
        }
    }
    Ok(())
}

fn rooted(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn destination(path: &Path) -> Result<PathBuf> {
    let path = rooted(path)?;
    match fs::symlink_metadata(&path) {
        Ok(_) => return Err("destination must not exist".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = path
        .parent()
        .ok_or("destination needs a parent directory")?;
    require(
        fs::symlink_metadata(parent)?.is_dir(),
        "parent must be an existing directory",
    )?;
    let canonical = physical(parent)?;
    let same = if cfg!(windows) {
        canonical.to_string_lossy().to_lowercase() == parent.to_string_lossy().to_lowercase()
    } else {
        canonical == parent
    };
    require(same, "parent must not alias another directory")?;
    Ok(path)
}

fn git(package: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(package)
        .output()?;
    require(
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )?;
    Ok(output.stdout)
}

struct ReferenceFile {
    path: String,
    bytes: Vec<u8>,
    executable: bool,
}

fn read_tree(package: &Path, tree: &str) -> Result<Vec<ReferenceFile>> {
    let entries = String::from_utf8(git(package, &["ls-tree", "-rz", tree])?)?;
    require(!entries.is_empty(), "empty package reference tree")?;
    entries
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (metadata, path) = entry
                .split_once('\t')
                .ok_or("expected a regular reference file")?;
            let fields: Vec<_> = metadata.split(' ').collect();
            require(
                fields.len() == 3
                    && matches!(fields[0], "100644" | "100755")
                    && fields[1] == "blob"
                    && lekalo_ci::lower_hex(fields[2], 40),
                "expected a regular reference file",
            )?;
            require(safe_path(path), format!("invalid reference path: {path}"))?;
            Ok(ReferenceFile {
                path: path.into(),
                bytes: git(package, &["cat-file", "blob", fields[2]])?,
                executable: fields[0] == "100755",
            })
        })
        .collect()
}

// Resolve both blobs from one immutable tree, even when testing a local package.
fn postgres_files(cache: &Cache) -> Result<BTreeMap<String, Vec<u8>>> {
    let source = cache.source("lekalo-sql")?;
    let files = read_tree(&source, &format!("HEAD:{SHARED}"))?;
    require(
        files.len() == 2
            && files
                .iter()
                .all(|f| !f.executable && matches!(f.path.as_str(), "schema.sql" | "seed.sql")),
        "Expected the planner PostgreSQL schema and seed",
    )?;
    Ok(files.into_iter().map(|f| (f.path, f.bytes)).collect())
}

fn postgres_digests(files: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(name, data)| (name.clone(), digest(data)))
        .collect()
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    if metadata.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        require(
            metadata.is_file(),
            format!("Expected a regular reference file: {}", from.display()),
        )?;
        fs::copy(from, to)?;
    }
    Ok(())
}

fn shared_readme(target: &str, revision: &str) -> String {
    let startup = if target == "node" {
        "Run npm ci --ignore-scripts --no-audit --no-fund. Set DATABASE_URL, REFERENCE_NOW=2026-01-02T00:30:00Z and optionally PORT, then npm start (loopback by default)."
    } else {
        "Run composer install --no-interaction --prefer-dist --no-scripts. PHP >=8.3 with pdo_pgsql and mbstring is required. Set DB_HOST, DB_PORT and REFERENCE_NOW=2026-01-02T00:30:00Z, then php -S 127.0.0.1:8080 router.php. A single PHP worker does not qualify concurrent execution."
    };
    format!("# Standalone {target} planner reference\n\nRevision: {revision}. Model: lekalo/. Profile: reference-profile.json. Exact origin pins: reference-revision.json.\n\nUse an isolated PostgreSQL 16 database named lekalo_reference. Apply schema.sql then seed.sql. All identities/data are fictional. The supplied trust-authenticated database recipe is for loopback-only development. X-Actor and X-Tenant are synthetic authentication headers. Every mutation requires Idempotency-Key.\n\n{startup}\n\nWith the matching Lekalo executable provisioned, run lekalo --no-cache --json validate --project . and lekalo --no-cache --json load --ir --project . from this directory. No adapter is installed by exporting or validating the model. OpenSpec requirements are under openspec/; ai-factory-extension.json is an optional read-only MCP descriptor, not an installed extension or a gate result. Whole-application managed generation is not claimed.\n")
}

fn write_json(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut raw = serde_json::to_vec_pretty(data)?;
    raw.push(b'\n');
    fs::write(path, raw)?;
    Ok(())
}

fn materialize(root: &Path, target: &str, output: &Path) -> Result<()> {
    let (owner, source, package_path) = match target {
        "node" => (
            "lekalo-typescript",
            "examples/planner-node",
            "examples/planner-node",
        ),
        "laravel" => (
            "lekalo-php-laravel",
            "examples/planner-laravel",
            "examples/planner-laravel",
        ),
        "brownfield" => (
            "lekalo-typescript",
            BROWNFIELD,
            "host-tests/tests/fixtures/pilot/brownfield-mysql",
        ),
        _ => {
            return Err(
                "Usage: materialize-reference-project node|laravel|brownfield <new-directory>"
                    .into(),
            )
        }
    };
    let output = destination(output)?;
    let lock: Lock = serde_json::from_slice(&plain(&root.join(LOCK))?)?;
    verify_files(root, &lock)?;
    let cache = Cache::from_env(root)?;
    let package = cache.source(owner)?;
    let sql = if target == "brownfield" {
        BTreeMap::new()
    } else {
        let sql = postgres_files(&cache)?;
        require(
            postgres_digests(&sql) == lock.postgresql,
            "PostgreSQL reference source drift",
        )?;
        sql
    };
    let commit = String::from_utf8(git(&package, &["rev-parse", "HEAD"])?)?
        .trim()
        .to_owned();
    require(
        lekalo_ci::lower_hex(&commit, 40),
        "Expected a full reference source commit",
    )?;
    let files = read_tree(&package, &format!("{commit}:{package_path}"))?;

    fs::create_dir(&output)?;
    let mut inputs = lock.files;
    for (name, data) in sql {
        inputs.insert(format!("{SHARED}/{name}"), json!(digest(&data)));
        write_new(&output.join(name), &data, 0o666)?;
    }
    for file in files {
        inputs.insert(
            format!("{source}/{}", file.path),
            json!(digest(&file.bytes)),
        );
        let path = output.join(file.path);
        fs::create_dir_all(path.parent().unwrap())?;
        let written = write_new(&path, &file.bytes, 0o666)?;
        if file.executable {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                written.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
        drop(written);
    }
    if target != "brownfield" {
        let shared = root.join(SHARED);
        for (from, to) in [
            ("lekalo", "lekalo"),
            ("openspec", "openspec"),
            ("ai-factory-extension.json", "ai-factory-extension.json"),
            ("reference-matrix.json", "reference-profile.json"),
        ] {
            copy_tree(&shared.join(from), &output.join(to))?;
        }
        fs::write(
            output.join("README.md"),
            shared_readme(target, &lock.revision),
        )?;
    }
    write_json(
        &output.join("reference-revision.json"),
        &json!({
            "revision": lock.revision, "target": target, "source": source,
            "sourcePackage": {"id": owner, "commit": commit}, "inputs": inputs, "adapters": lock.adapters
        }),
    )?;
    fs::write(
        output.join(".gitignore"),
        "node_modules/\nvendor/\n.env\n.lekalo/\n",
    )?;
    println!(
        "{}",
        json!({"ok":true,"target":target,"directory":output,"revision":lock.revision})
    );
    Ok(())
}

fn record_tree(root: &Path, home: &str, inputs: &mut BTreeMap<String, Value>) -> Result<()> {
    for entry in fs::read_dir(root.join(home))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Non-UTF-8 reference file name")?;
        if matches!(name.as_str(), "node_modules" | "vendor" | ".gitignore") {
            continue;
        }
        let path = format!("{home}/{name}");
        if entry.file_type()?.is_dir() {
            record_tree(root, &path, inputs)?;
        } else {
            inputs.insert(path.clone(), json!(digest(&fs::read(root.join(path))?)));
        }
    }
    Ok(())
}

fn update_lock(root: &Path) -> Result<()> {
    let scenarios: Value =
        serde_json::from_slice(&plain(&root.join(SHARED).join("scenarios.json"))?)?;
    let revision = scenarios["revision"]
        .as_str()
        .ok_or("Missing scenario revision")?;
    let mut files = BTreeMap::new();
    for tree in [SHARED, "examples/brownfield-hono-drizzle-mysql"] {
        record_tree(root, tree, &mut files)?;
    }
    for path in [
        "examples/compose.yaml",
        "examples/extraction.compose.yaml",
        "scripts/ci/reference_export.rs",
    ] {
        files.insert(path.into(), json!(digest(&fs::read(root.join(path))?)));
    }
    let adapters = ADAPTERS
        .iter()
        .map(|path| Ok(((*path).into(), json!(digest(&fs::read(root.join(path))?)))))
        .collect::<Result<_>>()?;
    let lock = Lock {
        format_version: 1,
        revision: revision.into(),
        source: SOURCE_DESCRIPTION.into(),
        files: files.into_iter().collect(),
        postgresql: postgres_digests(&postgres_files(&Cache::from_env(root)?)?),
        adapters,
    };
    write_json(&root.join(LOCK), &lock)?;
    println!(
        "Updated reference lock: {} files, {} exact adapter manifests",
        lock.files.len(),
        lock.adapters.len()
    );
    Ok(())
}

fn run() -> Result<()> {
    let root = physical(&env::current_dir()?)?;
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [arg] if arg == "--check-source" => reference_checks::source(&root),
        [arg] if arg == "--check-models" => reference_checks::models(&root),
        [arg] if arg == "--update-lock" => update_lock(&root),
        [target, output] => materialize(&root, target.to_str().ok_or("Invalid reference target")?, Path::new(output)),
        _ => Err("Usage: materialize-reference-project node|laravel|brownfield <new-directory> | --check-source | --check-models | --update-lock".into()),
    }
}

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
