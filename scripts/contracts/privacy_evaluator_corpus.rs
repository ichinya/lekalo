use crate::foundation_privacy_runtime::{binary, find_binary};
use lekalo_contract_gates::{
    capture_for, check_status, physical_project_path, read_json_at, Result,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Oracle {
    format_version: u32,
    base_input: Value,
    effective_refs: BTreeMap<String, Map<String, Value>>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    family: String,
    id: String,
    input_changes: Vec<Change>,
    exit: i32,
    expected: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub(super) enum Change {
    Add { path: String, value: Value },
    Replace { path: String, value: Value },
    Remove { path: String },
}

impl Change {
    pub(super) fn apply(self, target: &mut Value) -> Result<()> {
        let (path, value, existing) = match self {
            Self::Add { path, value } => (path, Some(value), false),
            Self::Replace { path, value } => (path, Some(value), true),
            Self::Remove { path } => (path, None, true),
        };
        let (parent, member) = path.rsplit_once('/').ok_or("Missing JSON Patch member")?;
        let key = member.replace("~1", "/").replace("~0", "~");
        let object = target
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| format!("Unsupported patch for {path}: expected an object parent"))?;
        if object.contains_key(&key) != existing {
            return Err(format!("Unexpected source field for {path}").into());
        }
        if let Some(value) = value {
            object.insert(key, value);
        } else {
            object.shift_remove(&key);
        }
        Ok(())
    }
}

pub fn verify(root: &Path) -> Result<Value> {
    let oracle: Oracle = serde_json::from_value(read_json_at(
        root,
        "tests/fixtures/privacy/evaluator-parity.json",
    )?)?;
    assert_eq!(
        oracle.format_version, 1,
        "Unsupported privacy corpus format"
    );
    assert_eq!(oracle.cases.len(), 120, "Missing reference evaluator cases");
    let required = std::env::var("LEKALO_CI_RUNTIME").as_deref() == Ok("required");
    let cli = if required || std::env::var_os("LEKALO_BIN").is_some() {
        binary(root)?
    } else {
        find_binary(root, false).map_or_else(|| binary(root), Ok)?
    };

    let scratch = tempfile::Builder::new()
        .prefix("lekalo-privacy-parity-")
        .tempdir()?;
    let stage = physical_project_path(scratch.path())?;
    let mut identities = BTreeSet::new();
    for (index, case) in oracle.cases.into_iter().enumerate() {
        let name = format!("{}/{}", case.family, case.id);
        assert!(
            identities.insert(name.clone()),
            "Duplicate privacy vector {name}"
        );
        let mut input = oracle.base_input.clone();
        for change in case.input_changes {
            change
                .apply(&mut input)
                .map_err(|error| format!("{name}: {error}"))?;
        }
        let path = stage.join(format!("vector-{index}.json"));
        fs::write(&path, serde_json::to_vec(&input)?)?;
        let output = capture_for(
            Command::new(&cli)
                .current_dir(root)
                .args(["privacy", "evaluate", "--decision"])
                .arg(path),
            16 * 1024 * 1024,
            Duration::from_secs(30),
        )?;
        check_status(&output, &["privacy", "evaluate", "--decision"], case.exit)
            .map_err(|error| format!("{name}: {error}"))?;
        let actual: Value = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("{name}: missing or malformed decision envelope: {error}"))?;
        for member in [
            "decision",
            "reasonCodes",
            "requiredTransforms",
            "derivedArtifactRequirements",
            "sourceTransferAllowed",
        ] {
            assert_eq!(
                actual.get(member),
                case.expected.get(member),
                "{name}: {member}"
            );
        }
        for (reference, expected) in &oracle.effective_refs {
            for (field, value) in expected {
                assert_eq!(
                    actual["effectiveRefs"][reference].get(field),
                    Some(value),
                    "{name}: effectiveRefs.{reference}.{field}"
                );
            }
        }
    }
    Ok(json!({
        "ok":true,"compared":identities.len(),"binary":format!("target/[debug|release]/lekalo{}",std::env::consts::EXE_SUFFIX),
    }))
}
