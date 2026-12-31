use crate::{files, logical, Gate, SUITE};
use lekalo_contract_gates::Result;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::{env, fs};

const SELF: &str = "scripts/contracts/golden_hygiene.rs";
const SELF_SCAN_END: &str = concat!("// ==== hygiene ", "control vectors ====");

const PATTERNS: &[(&str, &str)] = &[
    (
        "secret-assignment",
        r#"(?i)(?:password|passwd|api[-_]?key|secret|token|bearer)\s*[:=]\s*["']?[A-Za-z0-9+/_-]{16,}"#,
    ),
    (
        "jwt",
        r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    ),
    ("aws-access-key", r"AKIA[0-9A-Z]{16}"),
    ("private-key-block", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ("github-token", r"(?i)gh[pousr]_[A-Za-z0-9]{20,}"),
    (
        "slug-url-credential",
        r"https?://[^\s/:@]+:[^\s/@]+@[^\s/]+",
    ),
    ("file-uri", r"file://"),
    ("unc-path", r"\\{4}[A-Za-z0-9._-]+\\{2}"),
    (
        "drive-letter-path",
        r#"(?:^|["'\s,(])[A-Za-z]:[\\/](?:Users|Windows|Program|temp|Temp)"#,
    ),
];

fn sources(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    for (directory, suffix, prefixes) in [
        (
            "scripts",
            "mjs",
            [
                "test-golden-",
                "update-golden-",
                "gen-suite-",
                "run-golden.",
            ]
            .as_slice(),
        ),
        ("scripts/contracts", "rs", ["golden_"].as_slice()),
    ] {
        for entry in fs::read_dir(root.join(directory))? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == suffix)
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| prefixes.iter().any(|prefix| name.starts_with(prefix)))
            {
                paths.insert(path);
            }
        }
    }
    for file in ["golden_coverage_evidence.json", "golden_pair_recipes.json"] {
        paths.insert(root.join("scripts/contracts").join(file));
    }
    Ok(paths)
}

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let mut gate = Gate::new("golden-hygiene");
    let fixtures = files(&root.join(SUITE))?;
    let tooling = sources(root)?;
    let checked = fixtures.len() + tooling.len();
    let roots: Vec<_> = [
        Some(root.to_path_buf()),
        Some(env::temp_dir()),
        env::home_dir(),
    ]
    .into_iter()
    .flatten()
    .map(|dir| dir.to_string_lossy().replace('\\', "/"))
    .filter(|dir| !dir.is_empty())
    .collect();
    let patterns = PATTERNS
        .iter()
        .map(|(name, source)| Ok((*name, Regex::new(source)?)))
        .collect::<Result<Vec<_>>>()?;
    let root_hit = |text: &str| {
        roots
            .iter()
            .any(|root| root.encode_utf16().count() >= 8 && text.contains(root))
    };
    for (is_fixture, path) in fixtures
        .iter()
        .map(|path| (true, path))
        .chain(tooling.iter().map(|path| (false, path)))
    {
        let relative = logical(root, path)?;
        let bytes = fs::read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        let source = if relative == SELF {
            text.split_once(SELF_SCAN_END)
                .ok_or("missing hygiene self-scan boundary")?
                .0
        } else {
            &text
        };
        for (name, pattern) in &patterns {
            if (*name != "file-uri" || is_fixture) && pattern.is_match(source) {
                gate.errors.push(format!("{name}: {relative}"));
            }
        }
        if root_hit(source) {
            gate.errors.push(format!("host-root-path: {relative}"));
        }
    }

    let detect =
        |text: &str| patterns.iter().any(|(_, pattern)| pattern.is_match(text)) || root_hit(text);
    for (name, hostile) in HOSTILE {
        if !detect(hostile) {
            gate.errors
                .push(format!("scanner-blind: {name} was not caught"));
        }
    }
    for clean in [
        "planner.task",
        "lekalo/modules/planner/entities.yaml",
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    ] {
        if detect(clean) {
            gate.errors
                .push(format!("scanner-false-positive: {clean:?}"));
        }
    }
    Ok(gate.report(
        json!({"files": checked, "controls": HOSTILE.len(), "hostRootsChecked": roots.len()}),
    ))
}

// ==== hygiene control vectors ====
const HOSTILE: &[(&str, &str)] = &[
    ("control-secret-assignment", r#"password: "hunter2hunter2hunter2""#),
    ("control-jwt", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJVadQssw5c"),
    ("control-aws", "AKIAIOSFODNN7EXAMPLE"),
    ("control-private-key", "-----BEGIN RSA PRIVATE KEY-----"),
    ("control-file-uri", "file:///C:/Users/host/proj"),
    ("control-drive", r"C:\Users\host\proj"),
];
