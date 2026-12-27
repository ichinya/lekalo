use crate::golden_run::{binary, copy};
use crate::{files, logical, Gate, SUITE};
use lekalo_contract_gates::{capture_for, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;
use unicode_normalization::is_nfc;

const SOURCES: &[&str] = &[
    "scripts/contracts/golden_catalog_gate.rs",
    "scripts/contracts/golden_determinism.rs",
    "scripts/contracts/golden_run.rs",
    "scripts/contracts/golden_catalog.rs",
    "scripts/lib/fixture-catalog.mjs",
];

fn loader(binary: &Path, work: &Path, selector: &str) -> Result<Output> {
    capture_for(
        Command::new(binary)
            .args(["--no-cache", "load", "--json", "--project", selector])
            .current_dir(work),
        16 * 1024 * 1024,
        Duration::from_secs(60),
    )
}

fn failed(output: &Output) -> bool {
    !output.status.success() || !output.stderr.is_empty()
}

fn run_vectors(root: &Path, binary: &Path, gate: &mut Gate) -> Result<()> {
    let sandbox = tempfile::Builder::new().prefix("lekalo-norm-").tempdir()?;
    let work = fs::canonicalize(sandbox.path())?;
    let source = work.join("lf-project");
    copy(&root.join(SUITE).join("v1/minimal/project"), &source)?;
    let lf = loader(binary, &work, "lf-project")?;
    if failed(&lf) {
        let diagnostic: String = String::from_utf8_lossy(&lf.stderr)
            .chars()
            .take(120)
            .collect();
        gate.errors
            .push(format!("newline-vector: LF input failed: {diagnostic}"));
        return Ok(());
    }

    let target = work.join("crlf-project");
    copy(&source, &target)?;
    for file in files(&target)? {
        if matches!(
            file.extension().and_then(|ext| ext.to_str()),
            Some("yaml" | "yml")
        ) {
            let text = fs::read_to_string(&file)?;
            fs::write(file, text.replace("\r\n", "\n").replace('\n', "\r\n"))?;
        }
    }
    let crlf = loader(binary, &work, "crlf-project")?;
    if failed(&crlf) {
        let diagnostic: String = String::from_utf8_lossy(&crlf.stderr)
            .chars()
            .take(120)
            .collect();
        gate.errors
            .push(format!("newline-vector: CRLF input refused: {diagnostic}"));
    } else if crlf.stdout != lf.stdout {
        gate.errors
            .push("newline-vector: CRLF and LF inputs produced different loader bytes".into());
    }
    copy(&source, &work.join("nested/deep/project"))?;
    let nested = loader(binary, &work, "nested/deep/project")?;
    if !nested.status.success() || nested.stdout != lf.stdout {
        gate.errors
            .push("separator-vector: forward-slash relative selector changed the output".into());
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let mut gate = Gate::new("golden-normalization");
    let mut tracked = files(&root.join(SUITE).join("v1"))?;
    tracked.extend(files(&root.join(SUITE).join("schema"))?);
    let logical_paths = tracked
        .iter()
        .map(|file| logical(root, file))
        .collect::<Result<Vec<_>>>()?;
    for (file, path) in tracked.iter().zip(&logical_paths) {
        let bytes = fs::read(file)?;
        if bytes.windows(2).any(|window| window == b"\r\n") {
            gate.errors.push(format!("crlf-bytes: {path}"));
        }
        if matches!(
            file.extension().and_then(|ext| ext.to_str()),
            Some("json" | "md" | "yaml")
        ) && bytes.contains(&b'\r')
        {
            gate.errors.push(format!("stray-cr: {path}"));
        }
    }

    let divergent: Vec<_> = ['a', 'z', 'A', 'Z', '0', '9', 'é', '中', '€', '_', '~']
        .into_iter()
        .filter(|&key| u32::from(key.encode_utf8(&mut [0; 4]).as_bytes()[0]) != u32::from(key))
        .collect();
    if divergent.is_empty() {
        gate.errors.push("utf8-order-control: expected divergence between UTF-8 byte order and code-point order; control data is stale".into());
    }
    for source in SOURCES {
        if fs::read_to_string(root.join(source))?.contains("localeCompare") {
            gate.errors.push(format!("locale-sensitive-sort: {source}"));
        }
    }

    for path in &logical_paths {
        let bytes = path.as_bytes();
        if path.contains('\\') {
            gate.errors.push(format!("backslash-path: {path}"));
        }
        if (bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
            || path.starts_with("//")
        {
            gate.errors.push(format!("host-path: {path}"));
        }
        if path.split('/').any(|part| matches!(part, "." | "..")) {
            gate.errors.push(format!("escape-path: {path}"));
        }
        if !is_nfc(path) {
            gate.errors.push(format!("non-nfc-path: {path}"));
        }
    }

    let helper = "scripts/lib/fixture-catalog.mjs";
    let reserialization = Regex::new(r"(?i)JSON\.stringify\([^)]*\)\s*===\s*[^\n]*golden")?;
    if reserialization.is_match(&fs::read_to_string(root.join(helper))?) {
        gate.errors
            .push("golden-reserialization: lib/fixture-catalog.mjs".into());
    }
    let integer = r#"{"v":9007199254740993}"#;
    let decoded: Value = serde_json::from_str(integer)?;
    if serde_json::to_string(&decoded)? != integer {
        gate.errors
            .push("integer-precision-control: 2^53+1 was rounded".into());
    }

    let mut directories = BTreeMap::<_, Vec<_>>::new();
    for path in &logical_paths {
        let (directory, name) = path.rsplit_once('/').ok_or("missing suite directory")?;
        directories.entry(directory).or_default().push(name);
    }
    let reserved = Regex::new(r"(?i)^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\.|$)")?;
    for (directory, names) in directories {
        let lower: BTreeSet<_> = names.iter().map(|name| name.to_lowercase()).collect();
        if lower.len() != names.len() {
            gate.errors
                .push(format!("case-fold-collision: {directory}"));
        }
        for name in names {
            if reserved.is_match(name) {
                gate.errors
                    .push(format!("reserved-name: {directory}/{name}"));
            }
        }
    }

    let binary = binary(root)?;
    if !binary.is_file() {
        gate.errors.push(
            "normalization-producer-missing: cargo build -p lekalo-cli --locked first".into(),
        );
    } else {
        run_vectors(root, &binary, &mut gate)?;
    }
    Ok(gate.report(json!({
        "files": tracked.len(), "utf8DivergentKeys": divergent,
        "producerVectors": ["newline-crlf-equal-output", "separator-forward-slash-equal-output"],
    })))
}
