//! Public model and fixture checks on a host staged with the pilot package.
use lekalo_contract_gates::{diagnostic_registry::Registry, sha256, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

const AUDIT: &str = "tests/fixtures/php-laravel/routes/evidence/model-neutrality.audit.json";
const WORKLOG: &str = "tests/fixtures/pilot/worklog-changelog";
const FORBIDDEN: &[&str] = &[
    "laravel",
    "eloquent",
    "illuminate",
    "artisan",
    "blade",
    "inertia",
    "livewire",
    "fortify",
    "sanctum",
    "vue",
    "vuex",
    "vite",
    "nuxt",
    "pinia",
    "typescript",
    "javascript",
    "node",
    "deno",
    "bun",
    "npm",
    "pnpm",
    "yarn",
    "php",
    "composer",
    "psr",
    "symfony",
    "doctrine",
    "testo",
    "laratesto",
    "mago",
    "postgres",
    "mysql",
    "sqlite",
    "redis",
    "mongodb",
    "react",
    "angular",
    "svelte",
    "django",
    "rails",
    "activerecord",
    "hibernate",
];
const KINDS: &[&str] = &[
    "project",
    "module",
    "scalar",
    "enum",
    "value-object",
    "entity",
    "command",
    "query",
    "policy",
    "event",
    "effect",
    "endpoint",
    "scenario",
    "target-binding",
];
const COMPOUNDS: &[&str] = &[
    "SchemaVersion",
    "SnapshotSchema",
    "PayloadVersion",
    "ContentDigest",
    "EntryId",
    "PublishedAt",
    "TaskWorklog",
    "ProviderAction",
    "ChangelogEntry",
    "TaskId",
    "TenantId",
    "WorkspaceId",
    "AuthorId",
    "ActionId",
    "ApprovalId",
    "AuditId",
    "CorrelationKey",
    "PayloadDigest",
    "DeliveryState",
    "RecordRevision",
    "PreviewRevision",
    "PreviewDigest",
    "PublishingAuthority",
    "PolicyRevision",
    "SourceWorklog",
    "WorklogId",
    "WrittenAt",
    "RecordedAt",
    "DraftBody",
    "JsonSchema",
    "TypeRef",
    "Draft",
    "RuntimeException",
];
const WORKLOG_FILES: &[&str] = &[
    "scripts/contracts/foundation_worklog.rs",
    "scripts/contracts/foundation_worklog/contracts.rs",
    "scripts/contracts/foundation_worklog/pilot.rs",
    "scripts/contracts/foundation_worklog/observations.rs",
    "scripts/contracts/foundation_worklog/impact.rs",
    "scripts/contracts/foundation_worklog/admission.rs",
    "tests/pilot/worklog-changelog-journal.php",
    "tests/pilot/worklog-changelog-printer.php",
    "contracts/worklog-changelog-pilot.schema.v0.8.0.json",
    "contracts/worklog-changelog-evidence.schema.v0.8.0.json",
    "contracts/diagnostic-registry.schema.v0.8.0.json",
];
const NOTE: &str = "Evidence for the issue #114 acceptance criterion: the planner Model surfaces (the routes-corpus model home and the contracted planner-slice model home) carry no Laravel, Eloquent, Vue, TypeScript, or other target-specific concepts. The one sanctioned exception is a target-binding definition's target field; the derived .lekalo cache and the opaque lekalo/targets/ config are not model surfaces. Every hit of the closed forbidden vocabulary is a neutrality failure.";

fn inventory(root: &Path, path: &str, planner: bool, files: &mut Vec<String>) -> Result<()> {
    let full = root.join(path);
    let kind = full.symlink_metadata()?.file_type();
    if kind.is_dir() {
        for entry in full.read_dir()? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| "invalid fixture path")?;
            if name == ".lekalo"
                && (path == format!("{WORKLOG}/model")
                    || path.starts_with("tests/fixtures/php-laravel/routes/model/lekalo"))
            {
                continue;
            }
            inventory(root, &format!("{path}/{name}"), planner, files)?;
        }
    } else if kind.is_file() {
        let ext = full
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        if matches!(ext, "yaml" | "yml" | "md" | "json") || (!planner && ext == "php") {
            files.push(path.to_owned());
        } else if !planner {
            return Err(format!("unscannable-inventory: {path}").into());
        }
    } else {
        return Err(format!("unexpected file type: {path}").into());
    }
    Ok(())
}

// The compact JSON definitions in these fixtures can share a line. Limit
// the exception to the target of the same binding, even on a single line.
fn scrub(text: &str) -> std::borrow::Cow<'_, str> {
    static BINDING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("kind"\s*:\s*"target-binding"[^{}]*?"target"\s*:\s*)"[a-z0-9-]+""#).unwrap()
    });
    BINDING.replace_all(text, r#"$1"stripped""#)
}

fn vocabulary(planner: bool) -> Regex {
    let words: Vec<_> = FORBIDDEN
        .iter()
        .copied()
        .filter(|s| planner || !matches!(*s, "node" | "php" | "composer"))
        .collect();
    Regex::new(&format!(r"(?i)(?-u:\b)({})(?-u:\b)", words.join("|"))).unwrap()
}

fn check_kind(path: &str, text: &str) -> Result<()> {
    // Scenario steps and nested YAML expressions have their own vocabularies.
    if path.contains("lekalo/scenarios/") {
        return Ok(());
    }
    static KIND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?m)(?:"kind"\s*:\s*"([^"]+)"|^(?:    |  - )?kind:[ \t]*["']?([a-zA-Z0-9_-]+))"#,
        )
        .unwrap()
    });
    for (_, [kind]) in KIND.captures_iter(text).map(|c| c.extract::<1>()) {
        if !KINDS.contains(&kind) {
            return Err(format!("unknown-kind: {path}: {kind}").into());
        }
    }
    Ok(())
}

pub fn planner(root: &Path, write: bool) -> Result<Value> {
    let digest = sha256(serde_json::to_vec(FORBIDDEN)?);
    let unique: BTreeSet<_> = FORBIDDEN.iter().collect();
    if unique.len() < 40 || unique.len() != FORBIDDEN.len() {
        return Err("planner vocabulary is incomplete or duplicated".into());
    }
    println!("    vocabulary digest: {digest}");
    println!("ok - the forbidden vocabulary is closed and stable");
    let mut files = vec![];
    for path in [
        "tests/fixtures/php-laravel/routes/model/lekalo",
        "tests/fixtures/php-laravel/routes/model/openspec",
        "tests/fixtures/contracted/planner-slice/lekalo/modules",
        "tests/fixtures/contracted/planner-slice/lekalo/project.yaml",
    ] {
        inventory(root, path, true, &mut files)?;
    }
    files.sort();
    let forbidden = vocabulary(true);
    let mut scanned = Vec::new();
    let mut hits = vec![];
    for path in &files {
        let text = fs::read_to_string(root.join(path))?;
        check_kind(path, &text)?;
        for (index, line) in scrub(&text).lines().enumerate() {
            for hit in forbidden.find_iter(line) {
                hits.push(format!("{path}:{}: {}", index + 1, hit.as_str()));
            }
        }
        scanned.push(json!({"path":path,"digest":sha256(text)}));
    }
    println!("ok - every scanned definition kind is in the closed Model IR vocabulary");
    if !hits.is_empty() {
        return Err(format!("forbidden hits: {}", hits.join(", ")).into());
    }
    println!("ok - the planner model surfaces carry zero target-specific concepts");
    let audit = json!({
        "schema_version": "lekalo/model-neutrality-audit/v0.1.0",
        "identity": "dev.lekalo.model-neutrality-audit@0.1.0",
        "role": "neutrality-audit", "note": NOTE,
        "forbidden_vocabulary": FORBIDDEN, "forbidden_vocabulary_digest": digest,
        "closed_kinds": KINDS, "scanned_file_count": scanned.len(), "scanned_files": scanned,
        "hits": [], "result": "neutral"
    });
    let bytes = serde_json::to_string_pretty(&audit)? + "\n";
    let path = root.join(AUDIT);
    if write {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, bytes)?;
        println!("    audit re-emitted: {AUDIT}");
    } else if fs::read_to_string(&path)? != bytes {
        return Err(format!("stale audit: {AUDIT} (regenerate with --write)").into());
    }
    println!("ok - the committed audit artifact is fresh (or --write re-emits it)");
    Ok(json!({"ok":true,"gate":"planner-model-neutrality","files":files.len()}))
}

fn check_worklog(path: &str, text: &str, namespaces: &mut BTreeSet<String>) -> Result<()> {
    static FORBIDDEN_WORD: LazyLock<Regex> = LazyLock::new(|| vocabulary(false));
    static PROJECT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""projectId"\s*:\s*"([^"]*)""#).unwrap());
    static PACKAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u:\b)dev\.([a-z][a-z-]*)").unwrap());
    static BRAND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u:\b[A-Z][a-z]+[A-Z][A-Za-z]*\b)").unwrap());
    static HOST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Z]:\\|/home/|/Users/|runner\.temp").unwrap());
    static CLOCK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"20[0-9]{2}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}").unwrap());
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(password|secret|api[_-]?key|bearer)\s*["'=]"#).unwrap()
    });
    static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s"')]+"#).unwrap());

    let source = if path.ends_with("bindings.yaml") {
        scrub(text)
    } else {
        text.into()
    };
    if let Some(hit) = FORBIDDEN_WORD.find(&source) {
        return Err(format!("framework-vocabulary: {path}: {}", hit.as_str()).into());
    }
    if PROJECT.captures_iter(&source).any(|c| &c[1] != "taskhub") {
        return Err(format!("project-identity: {path}").into());
    }
    for (_, [name]) in PACKAGE.captures_iter(&source).map(|c| c.extract()) {
        if !matches!(name, "lekalo" | "taskhub") {
            return Err(format!("package-identity: {path}: dev.{name}").into());
        }
        namespaces.insert(name.to_owned());
    }
    for name in BRAND.find_iter(&source).map(|m| m.as_str()) {
        let rust_type = path.ends_with(".rs")
            && matches!(
                name,
                "ExitCode" | "PartialEq" | "PathBuf" | "SchemaResource"
            );
        if !rust_type && !COMPOUNDS.contains(&name) {
            return Err(format!("compound-identity: {path}: {name}").into());
        }
    }
    if HOST.is_match(text) {
        return Err(format!("host-path: {path}").into());
    }
    if CLOCK.is_match(text) && !path.contains("/scenarios/") {
        return Err(format!("wall-clock: {path}").into());
    }
    if CREDENTIAL.is_match(text) {
        return Err(format!("credential-shape: {path}").into());
    }
    for url in URL.find_iter(text).map(|m| m.as_str()) {
        if url != "https://json-schema.org"
            && ![
                "https://json-schema.org/",
                "https://taskhub.synthetic/",
                "https://dev.lekalo/",
            ]
            .iter()
            .any(|base| url.starts_with(base))
        {
            return Err(format!("non-synthetic-url: {path}").into());
        }
    }
    Ok(())
}

pub fn worklog(root: &Path) -> Result<Value> {
    let mut files = vec![];
    inventory(root, WORKLOG, false, &mut files)?;
    files.sort();
    files.extend(WORKLOG_FILES.iter().map(|s| s.to_string()));
    let mut namespaces = BTreeSet::new();
    for path in &files {
        check_worklog(path, &fs::read_to_string(root.join(path))?, &mut namespaces)?;
    }
    // The registry is shared. Only this pilot's diagnostics belong to its vocabulary.
    let registry = Registry::load_at(root)?;
    registry.assert_admitted_family("worklog-changelog.", 7)?;
    check_worklog(
        "contracts/diagnostic-registry.v0.8.0.json",
        &serde_json::to_string(&registry.family("worklog-changelog."))?,
        &mut namespaces,
    )?;
    let scanned = files.len() + 1;
    Ok(
        json!({"ok":true,"gate":"test-worklog-changelog-neutrality","scanned":scanned,
        "inventory":scanned,"namespaces":namespaces}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worklog_checks_current_contracts_without_external_generators() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let source = lekalo_contract_gates::repository();
        fs::create_dir_all(root.join(WORKLOG))?;
        for path in WORKLOG_FILES.iter().copied().chain([
            "contracts/diagnostic-registry.v0.6.5.json",
            "contracts/diagnostic-registry.v0.8.0.json",
        ]) {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            // Only the two PHP tests come from the staged Laravel package.
            if path.starts_with("tests/pilot/") && path.ends_with(".php") {
                fs::write(file, "")?;
            } else {
                fs::copy(source.join(path), file)?;
            }
        }
        let report = worklog(root)?;
        assert_eq!(report["scanned"], WORKLOG_FILES.len() + 1);
        for path in WORKLOG_FILES.iter().filter(|p| p.starts_with("contracts/")) {
            let file = root.join(path);
            fs::write(&file, r#"{"description":"React"}"#)?;
            let error = worklog(root).unwrap_err().to_string();
            assert!(error.contains("framework-vocabulary") && error.contains(path));
            fs::copy(source.join(path), file)?;
        }
        let path = root.join("contracts/diagnostic-registry.v0.8.0.json");
        let mut registry: Value = serde_json::from_slice(&fs::read(&path)?)?;
        let entry = registry["entries"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|e| e["id"] == "worklog-changelog.snapshot-mutable")
            .unwrap();
        entry["default_message"] = json!("React");
        fs::write(path, serde_json::to_vec(&registry)?)?;
        assert!(worklog(root)
            .unwrap_err()
            .to_string()
            .contains("framework-vocabulary"));
        Ok(())
    }

    #[test]
    fn only_a_binding_target_can_name_a_framework() {
        let text =
            r#"{"kind":"target-binding","target":"php-laravel"},{"kind":"entity","target":"vue"}"#;
        assert_eq!(vocabulary(true).find(&scrub(text)).unwrap().as_str(), "vue");
        assert!(check_kind("module.yaml", "    kind: surprise").is_err());
        assert!(check_kind("lekalo/scenarios/demo.yaml", "    kind: step").is_ok());
    }
    #[test]
    fn worklog_checks_identity_and_credential_boundaries() {
        for bad in [
            "React",
            "BrandName",
            r#""projectId":"another""#,
            "dev.outside",
            "/home/example",
            "2026-03-04T11:23",
            "api_key =",
            "https://json-schema.org.example.org/",
        ] {
            assert!(
                check_worklog("model.yaml", bad, &mut BTreeSet::new()).is_err(),
                "{bad}"
            );
        }
        assert!(check_worklog(
            "pilot/scenarios/a.json",
            "2026-03-04T11:23",
            &mut BTreeSet::new()
        )
        .is_ok());
    }
}
