mod docs_inventory;
mod docs_owner_data;
mod docs_replay;
mod docs_replay_registry;
#[path = "../ci/fixture_process.rs"]
mod fixture_process;

use crate::docs_inventory::{
    commands, contracts, files_under, globals, product_version, protocols, safe_path,
    source_digest, text, validate_pages, validate_records, METADATA, P0,
};
use lekalo_contract_gates::{read_json, repository, Result};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

const INDEX: &str = "\n<!-- issue-105-command-index -->";

fn table_index(commands: &[Value], product: &str) -> Result<String> {
    let source = text("docs/cli.md")?;
    let beginning = source
        .split_once(INDEX)
        .map_or(source.as_str(), |(text, _)| text);
    let mut document = beginning.trim_end().to_owned();
    writeln!(document, "\n{INDEX}\n## Command index\n")?;
    writeln!(
        document,
        "Status: **Implemented** command handlers for product {product}. Handler existence does not imply every target capability, migration or native execution is available. Each row comes from recursive CLI help and has one owner in [the checked ownership inventory](documentation-owners.json). `init --adopt` is described in [adopt](adopt.md); native execution requires an approved plan and the supported [Windows profile](native-gates.md).\n"
    )?;
    writeln!(
        document,
        "| Command | Synopsis from this binary | Reference owner |"
    )?;
    writeln!(document, "| --- | --- | --- |")?;
    for command in commands {
        let name = command["command"].as_str().ok_or("missing command name")?;
        let usage = command["usage"]
            .as_str()
            .ok_or("missing command usage")?
            .replace('|', "\\|");
        let owner = command["owner"].as_str().ok_or("missing command owner")?;
        let link = owner.strip_prefix("docs/").unwrap_or(owner);
        writeln!(
            document,
            "| `lekalo {name}` | `{usage}` | [reference]({link}) |"
        )?;
    }
    Ok(document)
}

fn refresh() -> Result<Value> {
    let previous = read_json(METADATA)?;
    let pages = &previous["p0Pages"];
    validate_pages(pages)?;
    let commands = commands()?;
    let globals = globals();
    let contracts = contracts()?;
    let protocols = protocols()?;
    let records: Vec<_> = [&commands, &globals, &contracts, &protocols]
        .into_iter()
        .flatten()
        .collect();
    let product = product_version()?;
    let index = table_index(&commands, &product)?;
    let inventory = json!({
        "formatVersion": 1, "productVersion": product, "cliSourceDigest": source_digest()?,
        "p0Pages": pages, "records": records,
    });
    validate_records(inventory["records"].as_array().unwrap())?;
    fs::write(
        safe_path(METADATA)?,
        serde_json::to_string_pretty(&inventory)? + "\n",
    )?;
    fs::write(safe_path("docs/cli.md")?, index)?;
    Ok(json!({
        "ok": true, "commands": commands.len(), "contracts": contracts.len(), "protocols": protocols.len(),
        "globals": globals.len(), "p0Owners": pages.as_array().unwrap().len(),
    }))
}

struct PublicText {
    private: Regex,
    credentials: Regex,
}

impl PublicText {
    fn new() -> Result<Self> {
        Ok(Self {
            private: Regex::new(
                r"(?i)https?://(?:private|internal|corp)[.-]|consumer-private-canary|credential-canary-105|tenant-private-canary",
            )?,
            credentials: Regex::new(r"(?i)\b(?:postgres|mysql)://[^\s]+:[^\s]+@")?,
        })
    }

    fn validate(&self, content: &str) -> Result<()> {
        if self.private.is_match(content) {
            return Err("private-content-canary".into());
        }
        if self.credentials.is_match(content) {
            return Err("connection-URL-in-public-docs".into());
        }
        Ok(())
    }
}

fn local_link(
    page: &str,
    parent: &Path,
    target: &str,
    headings: &Regex,
    symbols: &Regex,
) -> Result<()> {
    let mut pieces = target.split('#');
    let relative = pieces.next().unwrap();
    let relative = percent_decode_str(relative).decode_utf8()?;
    let file = if relative.is_empty() {
        safe_path(page)?
    } else {
        parent.join(relative.as_ref())
    };
    if !file.exists() {
        return Err(format!("broken local link {page}: {target}").into());
    }
    if let Some(anchor) = pieces.next().filter(|anchor| !anchor.is_empty()) {
        if file.extension().is_some_and(|extension| extension == "md") {
            let headings_source = fs::read_to_string(file)?;
            let found = headings.captures_iter(&headings_source).any(|heading| {
                let text = heading[1].to_lowercase();
                let text = symbols.replace_all(&text, "");
                text.split_whitespace().collect::<Vec<_>>().join("-") == anchor
            });
            if !found {
                return Err(format!("broken anchor {page}: {target}").into());
            }
        }
    }
    Ok(())
}

fn prose() -> Result<()> {
    let headings = Regex::new(r"(?m)^#{1,6} (.+)$")?;
    let symbols = Regex::new(r"[^\p{L}\p{N}\s-]")?;
    let links = Regex::new(r"\]\(([^)]+)\)")?;
    for page in P0 {
        let document = text(page)?;
        if !document.contains("Status:") && !document.contains("**Implemented**") {
            return Err(format!("missing status: {page}").into());
        }
        let path = safe_path(page)?;
        for link in links.captures_iter(&document) {
            let target = &link[1];
            if !target.starts_with("https://") {
                local_link(page, path.parent().unwrap(), target, &headings, &symbols)?;
            }
        }
    }
    if !text("docs/model.md")?
        .lines()
        .any(|line| line == "## Glossary")
    {
        return Err("missing Model glossary".into());
    }
    let public = PublicText::new()?;
    let files = files_under(&repository().join("docs"))?;
    for path in std::iter::once(repository().join("README.md")).chain(files) {
        if path.extension().is_some_and(|extension| extension == "md") {
            public
                .validate(&fs::read_to_string(&path)?)
                .map_err(|error| {
                    format!(
                        "{}: {error}",
                        path.strip_prefix(repository()).unwrap_or(&path).display()
                    )
                })?;
        }
    }
    for canary in [
        "https://private.example/consumer",
        "consumer-private-canary",
        "credential-canary-105",
        "tenant-private-canary",
        "mysql://user:password@private.example/db",
    ] {
        assert!(public.validate(canary).is_err());
    }
    Ok(())
}

fn refused(value: &Value, message: &str) {
    assert!(validate_pages(value)
        .unwrap_err()
        .to_string()
        .contains(message));
}

fn ownership_controls(pages: &Value, records: &[Value]) -> usize {
    assert!(safe_path("../escape").is_err());
    assert!(validate_records(&[records[0].clone(), records[0].clone()]).is_err());
    let pages = pages.as_array().unwrap();
    let mut controls = 0;
    for page in P0 {
        let mut missing = pages.clone();
        let index = missing.iter().position(|row| row["page"] == page).unwrap();
        let duplicate = missing.remove(index);
        refused(&json!(missing), "missing P0 page owner");
        let mut copies = pages.clone();
        copies.push(duplicate);
        refused(&json!(copies), "duplicate P0 page owner");
        controls += 2;
    }
    refused(&Value::Null, "P0 page owners must be an array");
    refused(&json!([]), "missing P0 page owner");
    controls += 2;
    for (field, value, reason) in [
        ("page", json!("docs/unknown.md"), "unknown P0 page"),
        ("owner", json!(""), "invalid P0 subsystem owner"),
        ("owner", json!(["one", "two"]), "invalid P0 subsystem owner"),
        ("extra", json!(true), "unknown/missing P0 page owner field"),
        (
            "owner",
            json!("unassigned maintainers"),
            "P0 prose owner drift",
        ),
    ] {
        let mut updated = pages.clone();
        updated[0][field] = value;
        refused(&json!(updated), reason);
        controls += 1;
    }
    controls
}

fn verify(static_only: bool) -> Result<Value> {
    let metadata = read_json(METADATA)?;
    let fields = metadata
        .as_object()
        .ok_or("invalid documentation inventory")?;
    let keys = [
        "cliSourceDigest",
        "formatVersion",
        "p0Pages",
        "productVersion",
        "records",
    ];
    assert_eq!(fields.len(), keys.len());
    assert!(keys.iter().all(|key| fields.contains_key(*key)));
    assert_eq!(metadata["formatVersion"], 1);
    assert_eq!(
        metadata["cliSourceDigest"],
        source_digest()?,
        "CLI changed without owner refresh"
    );
    assert_eq!(metadata["productVersion"], product_version()?);
    let pages = &metadata["p0Pages"];
    validate_pages(pages)?;
    let records = metadata["records"]
        .as_array()
        .ok_or("ownership records must be an array")?;
    validate_records(records)?;
    for (kind, expected) in [
        ("global", globals()),
        ("contract", contracts()?),
        ("protocol", protocols()?),
    ] {
        assert!(
            records
                .iter()
                .filter(|row| row["kind"] == kind)
                .eq(expected.iter()),
            "{kind} ownership inventory drift"
        );
    }
    if !static_only {
        assert!(
            records
                .iter()
                .filter(|row| row["kind"] == "command")
                .eq(commands()?.iter()),
            "real CLI help ownership drift"
        );
    }
    prose()?;
    let controls = ownership_controls(pages, records);
    Ok(json!({
        "ok": true, "gate": "docs-ownership", "mode": if static_only { "static" } else { "live-help" },
        "surfaces": records.len(), "requiredDocs": P0.len(), "p0Owners": pages.as_array().unwrap().len(),
        "pageOwnerControls": controls,
    }))
}

fn run() -> Result<Value> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => verify(false),
        [command] if command == "examples" => docs_replay::verify(Some("portable")),
        [command, flag] if command == "examples" && flag == "--static" => docs_replay::verify(None),
        [command, flag, lane]
            if command == "examples" && flag == "--lane" && lane == "portable" =>
        {
            docs_replay::verify(Some(lane))
        }
        [flag] if flag == "--static" => verify(true),
        [flag] if flag == "--write" => refresh(),
        _ => Err(
            "Usage: docs-maintenance [--static|--write|examples [--static|--lane portable]]".into(),
        ),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
