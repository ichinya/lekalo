use crate::docs_owner_data::{COMMAND_OWNERS, CONTRACT_OWNERS};
use lekalo_contract_gates::{capture_for, checkout_binary, repository, sha256, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const P0: [&str; 13] = [
    "README.md",
    "docs/architecture.md",
    "docs/authority.md",
    "docs/model.md",
    "docs/project-layout.md",
    "docs/target-protocol.md",
    "docs/diagnostics.md",
    "docs/adoption.md",
    "docs/security.md",
    "docs/integrations.md",
    "docs/tutorial-greenfield-planner.md",
    "docs/tutorial-brownfield-typescript.md",
    "docs/roadmap.md",
];
pub const OWNER_SOURCE: &str = "scripts/contracts/docs_maintenance.rs";
pub const METADATA: &str = "docs/documentation-owners.json";
const CLI_SOURCE: &str = "crates/lekalo-cli/src/main.rs";

pub fn safe_path(path: &str) -> Result<PathBuf> {
    let candidate = Path::new(path);
    if path.contains('\\')
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        || candidate
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("unsafe documentation path: {path}").into());
    }
    Ok(repository().join(candidate))
}

pub fn text(path: &str) -> Result<String> {
    Ok(fs::read_to_string(safe_path(path)?)?)
}

pub fn files_under(path: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in path.read_dir()? {
        let path = entry?.path();
        if path.is_dir() {
            files.extend(files_under(&path)?);
        } else {
            files.push(path);
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub fn source_digest() -> Result<String> {
    Ok(sha256(text(CLI_SOURCE)?.replace("\r\n", "\n")))
}

pub fn product_version() -> Result<String> {
    let product = text("Cargo.toml")?;
    let version = Regex::new(r#"(?s)\[workspace\.package\].*?version = "([^"]+)""#)?;
    let fields = version
        .captures(&product)
        .ok_or("missing workspace product version")?;
    Ok(fields[1].to_owned())
}

fn owner<'a>(table: &'a [(&str, &str)], name: &str) -> Option<&'a str> {
    table
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, owner)| *owner)
}

fn command_owner(command: &str) -> Result<String> {
    let mut words = command.split(' ');
    let top = words.next().unwrap();
    let sub = words.next().unwrap_or_default();
    let owner = match (top, sub) {
        ("adapter", "test") => "adapter-conformance",
        ("transport", "mcp") => "transport-mcp",
        ("storage", "laravel-plan") => "laravel-migrations",
        ("storage", "introspect-check" | "catalog-check") => "storage-introspection",
        ("storage", "validate" | "project" | "diff" | "plan") => "storage-projection",
        ("storage", _) => "storage-engine",
        _ => owner(COMMAND_OWNERS, top).ok_or_else(|| format!("unowned command: {command}"))?,
    };
    Ok(format!("docs/{owner}.md"))
}

pub fn commands() -> Result<Vec<Value>> {
    fn visit(binary: &Path, args: &[&str], children: &Regex, rows: &mut Vec<Value>) -> Result<()> {
        let command = args.join(" ");
        if args.len() >= 5 {
            return Err("unexpected help recursion".into());
        }
        let output = capture_for(
            Command::new(binary)
                .current_dir(repository())
                .args(args)
                .arg("--help"),
            1024 * 1024,
            Duration::from_secs(10),
        )?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err(format!("help failed: {command}").into());
        }

        let help = std::str::from_utf8(&output.stdout)?.replace("lekalo.exe", "lekalo");
        let block = help
            .split_once("Commands:\n")
            .map_or("", |(_, tail)| tail.split("\n\n").next().unwrap());
        let next: Vec<_> = children
            .captures_iter(block)
            .map(|row| row.get(1).unwrap().as_str())
            .collect();
        if !args.is_empty() {
            let usage = help.lines().find_map(|line| line.strip_prefix("Usage: "));
            let mut row =
                json!({"id": format!("cli:{command}"), "kind": "command", "command": command});
            if let Some(usage) = usage {
                row["usage"] = json!(usage);
            }
            row["helpDigest"] = json!(sha256(&help));
            row["summary"] = json!(help.split('\n').next().unwrap());
            row["leaf"] = json!(next.is_empty());
            row["owner"] = json!(command_owner(&command)?);
            row["status"] = json!("implemented");
            rows.push(row);
        }
        for child in next {
            let mut args = args.to_vec();
            args.push(child);
            visit(binary, &args, children, rows)?;
        }
        Ok(())
    }

    let binary = checkout_binary()?;
    if !binary.is_file() {
        return Err("binary-missing: cargo build -p lekalo-cli --locked".into());
    }
    let pattern = Regex::new(r"(?m)^  ([a-z][a-z0-9:-]*)\s{2,}")?;
    let mut rows = Vec::new();
    visit(&binary, &[], &pattern, &mut rows)?;
    rows.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    Ok(rows)
}

pub fn globals() -> Vec<Value> {
    ["--help", "--version", "--json", "--no-cache"].into_iter()
        .map(|flag| json!({"id": format!("cli:{flag}"), "kind": "global", "owner": "docs/cli.md", "status": "implemented"}))
        .collect()
}

fn json_names(path: &str) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in safe_path(path)?.read_dir()? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| "non-UTF-8 documentation fixture filename")?;
        if name.ends_with(".json") {
            files.push(name);
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub fn contracts() -> Result<Vec<Value>> {
    let version = Regex::new(r"(?:\.schema)?\.v\d.*$")?;
    json_names("contracts")?.into_iter().map(|name| {
        let family = version.replace(&name, "");
        let family = family.strip_suffix(".manifest.json").unwrap_or(&family);
        let mut slug = owner(CONTRACT_OWNERS, family)
            .ok_or_else(|| format!("unowned contract: {name} ({family})"))?;
        if family == "privacy-export" && name.contains(".output.") {
            slug = "privacy-runtime";
        }
        let source = format!("contracts/{name}");
        Ok(json!({
            "id": format!("contract:{source}"), "kind": "contract", "source": source, "sourceDigest": sha256(text(&source)?),
            "owner": format!("docs/{slug}.md"), "status": "implemented",
            "selection": "exact producer or accepted manifest reference; file presence is not current-version admission",
        }))
    }).collect()
}

fn protocol_record(id: &str, source: &str, owner: &str) -> Value {
    json!({"id": format!("protocol:{id}"), "kind": "protocol", "source": source, "owner": owner, "status": "implemented"})
}

pub fn protocols() -> Result<Vec<Value>> {
    let mut rows = vec![protocol_record(
        "compiled-ir",
        "crates/lekalo-core/src/ir/version.rs",
        "docs/ir.md",
    )];
    for name in json_names("tests/fixtures/suite/schema")? {
        let source = format!("tests/fixtures/suite/schema/{name}");
        rows.push(json!({
            "id": format!("protocol:suite:{name}"), "kind": "protocol", "source": source,
            "sourceDigest": sha256(text(&source)?), "owner": "docs/architecture.md", "status": "implemented",
        }));
    }
    for (name, source) in [
        ("owners", OWNER_SOURCE),
        ("examples", "scripts/contracts/docs_replay.rs"),
    ] {
        rows.push(protocol_record(
            &format!("docs:{name}"),
            source,
            "docs/architecture.md",
        ));
    }
    for operation in [
        "describe",
        "scan",
        "bind",
        "validate",
        "generate",
        "verify",
        "plan-clean",
        "clean",
        "plan-native",
    ] {
        rows.push(protocol_record(
            &format!("target:{operation}"),
            "contracts/target-protocol.schema.v0.3.2.json",
            "docs/target-protocol.md",
        ));
    }
    let pattern = Regex::new(r#"["'](lekalo/[a-z0-9-]+/v[0-9.]+)["']"#)?;
    let mut identities = BTreeSet::new();
    for source in ["lekalo-php", "lekalo-php-laravel"] {
        let path = repository().join("tests/external").join(source).join("src");
        for file in files_under(&path)? {
            let content = fs::read_to_string(file)?;
            identities.extend(pattern.captures_iter(&content).map(|row| row[1].to_owned()));
        }
    }
    for identity in identities {
        rows.push(protocol_record(
            &format!("php-laravel:{identity}"),
            "external-tools.lock.json",
            "adapters/php-laravel/README.md",
        ));
    }
    rows.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    Ok(rows)
}

pub fn validate_records(records: &[Value]) -> Result<()> {
    const FIELDS: [&str; 12] = [
        "id",
        "kind",
        "command",
        "usage",
        "helpDigest",
        "summary",
        "leaf",
        "source",
        "sourceDigest",
        "owner",
        "status",
        "selection",
    ];
    let mut ids = BTreeSet::new();
    for row in records {
        let fields = row.as_object().ok_or("invalid ownership record")?;
        if !ids.insert(row["id"].as_str()) {
            return Err("duplicate surface owner".into());
        }
        if fields.keys().any(|field| !FIELDS.contains(&field.as_str())) {
            return Err("unknown ownership field".into());
        }
        if !matches!(
            row["kind"].as_str(),
            Some("command" | "global" | "contract" | "protocol")
        ) {
            return Err("unknown surface kind".into());
        }
        if !matches!(
            row["status"].as_str(),
            Some("implemented" | "planned" | "experimental")
        ) {
            return Err("unknown feature status".into());
        }
        let owner = row["owner"].as_str().ok_or("missing documentation owner")?;
        if !safe_path(owner)?.exists() {
            return Err(format!("missing owner {owner}").into());
        }
        if text(owner)?.trim().encode_utf16().count() <= 50 {
            return Err("empty documentation owner".into());
        }
    }
    Ok(())
}

pub fn validate_pages(pages: &Value) -> Result<()> {
    let pattern = Regex::new(r"\bOwner: ([^.;\r\n]+)[.;]")?;
    let mut seen = BTreeSet::new();
    for row in pages.as_array().ok_or("P0 page owners must be an array")? {
        let fields = row.as_object().ok_or("invalid P0 page owner record")?;
        if fields.len() != 2 || !fields.contains_key("page") || !fields.contains_key("owner") {
            return Err("unknown/missing P0 page owner field".into());
        }
        let Some(page) = row["page"].as_str().filter(|page| P0.contains(page)) else {
            return Err(format!("unknown P0 page: {}", row["page"]).into());
        };
        if !seen.insert(page) {
            return Err(format!("duplicate P0 page owner: {page}").into());
        }
        let owner = row["owner"]
            .as_str()
            .filter(|owner| !owner.is_empty() && *owner == owner.trim())
            .ok_or("invalid P0 subsystem owner")?;
        let source = text(page)?;
        if pattern
            .captures(&source)
            .and_then(|row| row.get(1))
            .map(|owner| owner.as_str())
            != Some(owner)
        {
            return Err(format!("P0 prose owner drift: {page}").into());
        }
    }
    if seen.len() != P0.len() {
        return Err("missing P0 page owner".into());
    }
    Ok(())
}
