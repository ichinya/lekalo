//! Inspect both successful and refused CLI responses for private fixture data.
use super::{Suite, Value, ATTACHMENT, EVIDENCE};
use lekalo_contract_gates::{read_json_at, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const CANARY: &str = "LEKALO-SYNTHETIC-TOKEN-CANARY-0F0F";
const HANDLE: &str = "handle-primary-1";
const BOUNDARY: &str = "providers/github-issues/runtime-boundary.json";
const MARKER: &str = "taskhub.evidence.synthetic_secret_52";

pub(super) fn fixtures(
    root: &Path,
    files: &BTreeMap<PathBuf, Vec<u8>>,
    docs: &BTreeMap<String, Value>,
) -> Result<()> {
    for (path, bytes) in files {
        let path = path.to_str().ok_or("invalid path")?.replace('\\', "/");
        let text = std::str::from_utf8(bytes)?;
        assert_eq!(
            text.contains(CANARY),
            path == BOUNDARY,
            "canary location: {path}"
        );
        assert!(
            !text.contains(HANDLE) || path.contains("runtime-boundary"),
            "handle leaked: {path}"
        );
        assert!(
            !text.to_ascii_lowercase().contains("taskhub"),
            "consumer identity: {path}"
        );
        assert!(
            !text.contains("https://") && !text.contains("http://"),
            "provider URL: {path}"
        );
        if path.starts_with("evidence/") && path.ends_with(".json") {
            assert!(
                matches!(
                    docs[&path]["origin"].as_str(),
                    Some("mock" | "reference" | "native")
                ),
                "{path}"
            );
        }
    }
    assert!(
        files.contains_key(Path::new(BOUNDARY)),
        "missing runtime boundary"
    );
    let provenance = read_json_at(root, "tests/fixtures/fixture-provenance.json")?;
    let family = provenance["families"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["family"] == "task-external-links")
        .ok_or("missing fixture provenance")?;
    assert_eq!(family["origin"], "synthetic");
    Ok(())
}

pub(super) fn channel(bytes: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(bytes)?;
    if text.contains(CANARY)
        || text.contains(HANDLE)
        || text.to_ascii_lowercase().contains("taskhub")
    {
        return Err("private Task Links data in CLI output".into());
    }
    Ok(())
}

pub(super) fn markers(suite: &Suite<'_>) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut marked = read_json_at(suite.root, EVIDENCE)?;
    marked["evidenceId"] = Value::from(MARKER);
    let probe = |doc: &Value, name: &str, status| -> Result<Value> {
        let path = tmp.path().join(name);
        fs::write(&path, serde_json::to_vec_pretty(doc)?)?;
        suite.inspect(
            status,
            ATTACHMENT,
            Some(path.to_str().ok_or("invalid evidence path")?),
        )
    };
    let admitted = probe(&marked, "marked-evidence.json", 0)?;
    assert!(admitted
        .to_string()
        .contains("tasklinks.evidence.admitted."));
    marked["scenarioId"] = Value::from("tasklinks.scenario.ghost_scenario");
    probe(&marked, "refused-evidence.json", 1)?;
    Ok(())
}
