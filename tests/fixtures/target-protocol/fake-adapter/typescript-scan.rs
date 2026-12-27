//! Test adapter for the exports used in the binding and adoption fixtures.
use lekalo_fake_adapter::request_bytes;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

const PROTOCOL: &str = "lekalo.target/v1";
const VERSION: &str = "0.3.2";
const READ_SCOPES: &[&str] = &["package.json", "src/**"];
// Dot-prefixed paths, including .env, are skipped before matching this list.
const SKIP_DIRECTORIES: &[&str] = &[
    "node_modules",
    "dist",
    "build",
    "coverage",
    ".git",
    ".lekalo",
];
const MAX_ENTRIES: usize = 10_000;
const MAX_FILE_BYTES: u64 = 1_000_000;
const MAX_LINE_UNITS: usize = 512;

#[derive(Serialize)]
struct Detail {
    #[serde(rename = "s")]
    semantic: String,
    #[serde(rename = "n")]
    native: String,
    #[serde(rename = "l")]
    line: usize,
    #[serde(rename = "q")]
    confidence: &'static str,
    #[serde(rename = "t", skip_serializing_if = "Option::is_none")]
    test: Option<String>,
}

fn read_source(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(io::Error::other("not a bounded source file"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::other("source exceeds byte limit"));
    }
    Ok(bytes)
}

fn source_paths(directory: &Path, relative: &str, suffix: &str, paths: &mut Vec<String>) {
    if !fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut entries: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry)))
        .collect();
    entries.sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
    for (name, entry) in entries {
        if paths.len() >= MAX_ENTRIES {
            break;
        }
        if name.starts_with('.') || SKIP_DIRECTORIES.contains(&name.as_str()) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = format!("{relative}/{name}");
        if kind.is_dir() {
            source_paths(&entry.path(), &path, suffix, paths);
        } else if kind.is_file() && name.ends_with(suffix) {
            paths.push(path);
        }
    }
}

fn scan(suffix: &str) -> Result<Value, &'static str> {
    let package = read_source(Path::new("package.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let package_pattern = Regex::new(r"^[a-z][a-z0-9_]{0,62}$").unwrap();
    let package = package
        .as_ref()
        .and_then(|doc| doc["name"].as_str())
        .filter(|name| package_pattern.is_match(name))
        .ok_or("package.json name is missing or not a module id")?;

    let mut files = Vec::new();
    source_paths(Path::new("src"), "src", suffix, &mut files);
    let bytes: BTreeMap<_, _> = files
        .iter()
        .filter_map(|path| {
            read_source(Path::new(path))
                .ok()
                .map(|bytes| (path.as_str(), bytes))
        })
        .collect();
    let patterns = [
        (r"^export\s+class\s+([A-Za-z0-9_$]+)", "entity"),
        (r"^export\s+function\s*\*?\s*([A-Za-z0-9_$]+)", "command"),
        (r"^export\s+interface\s+([A-Za-z0-9_$]+)", "value-object"),
        (r"^export\s+enum\s+([A-Za-z0-9_$]+)", "enum"),
        (r"^export\s+type\s+([A-Za-z0-9_$]+)", "scalar"),
        (r"^export\s+const\s+([A-Za-z0-9_$]+)", "scalar"),
    ]
    .map(|(pattern, kind)| (Regex::new(pattern).unwrap(), kind));
    let case_boundary = Regex::new(r"([a-z0-9])([A-Z])").unwrap();
    let underscores = Regex::new(r"_+").unwrap();
    let mut entries = Vec::new();
    for path in &files {
        let Some(source) = bytes.get(path.as_str()) else {
            continue;
        };
        let test_path = format!("{}.test{suffix}", path.strip_suffix(suffix).unwrap());
        let test_text = bytes
            .get(test_path.as_str())
            .map(|file| String::from_utf8_lossy(file));
        for (index, line) in String::from_utf8_lossy(source).split('\n').enumerate() {
            if line.encode_utf16().count() > MAX_LINE_UNITS {
                continue;
            }
            let exported = patterns.iter().find_map(|(pattern, kind)| {
                let name = pattern.captures(line.trim_end())?.get(1)?.as_str();
                Some((name, kind))
            });
            let Some((name, kind)) = exported else {
                continue;
            };
            let separated = case_boundary.replace_all(name, "${1}_${2}");
            let normalized = underscores
                .replace_all(&separated, "_")
                .to_ascii_lowercase();
            // The core binds each candidate and computes fingerprints from file bytes.
            let detail = Detail {
                semantic: format!("{package}.{normalized}"),
                native: format!("{path}#{name}"),
                line: index + 1,
                confidence: "medium",
                test: test_text
                    .as_ref()
                    .filter(|text| text.contains(name))
                    .map(|_| format!("{test_path}#{name}")),
            };
            entries.push(json!({"path": path, "kind": kind, "detail": serde_json::to_string(&detail).unwrap()}));
        }
    }
    Ok(json!({"entries": entries, "truncated": false}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request: Value = serde_json::from_slice(&request_bytes()?)?;
    let suffix = if std::env::args_os().skip(1).any(|arg| arg == "--scan-mjs") {
        ".mjs"
    } else {
        ".ts"
    };
    let adapter = json!({
        "id": "lekalo-target-node-typescript",
        "version": VERSION,
        "digest": format!("sha256:{}", "0".repeat(64)),
    });
    let mut reply = json!({"protocol": PROTOCOL, "status": "ok", "evidence": {"adapter": adapter}});
    for field in ["protocol_version", "operation", "request_id"] {
        if let Some(value) = request.get(field) {
            reply[field] = value.clone();
        }
    }
    let result = if request["protocol"] != PROTOCOL {
        Err(("protocol-token", "unknown protocol token"))
    } else if request["protocol_version"] != VERSION {
        Err(("protocol-version", "unsupported protocol version"))
    } else {
        match request["operation"].as_str() {
            Some("describe") => {
                reply["capabilities"] = json!({
                    "adapter": adapter, "protocol_versions": [VERSION], "ir_versions": ["0.2.16"],
                    "operations": ["describe", "scan"], "transports": ["stdin", "file"], "progress": false,
                    "targets": ["node-typescript"], "profiles": ["default"],
                    "read_scopes": READ_SCOPES, "write_scopes": [],
                    "capabilities": {"scan.symbols": "full"}, "constraints": {"max_entries": MAX_ENTRIES},
                });
                Ok(())
            }
            Some("scan") => scan(suffix)
                .map(|result| reply["result"] = result)
                .map_err(|message| ("scan-project-id", message)),
            _ => Err(("operation", "unsupported operation")),
        }
    };
    if let Err((code, message)) = result {
        reply["status"] = json!("error");
        reply["error"] = json!({"class":"invalid","code":code,"message":message,"partial":false});
    }
    reply.sort_all_objects();
    serde_json::to_writer(io::stdout().lock(), &reply)?;
    Ok(())
}
