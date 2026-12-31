//! Author and verify the checked-in portability reports and refusal controls.
use lekalo_contract_gates::{read_json_at, sha256, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const FIXTURES: &str = "tests/fixtures/portability";
const TARGETS: &str = "planner/config/portability-targets.json";
const EVIDENCE: &str = "planner/reports/portability-evidence.json";
const RECEIPT: &str = "planner/reports/receipts/focus-flow.json";
const RAW_CONTROL: &str = "invalid/duplicate-keys.evidence.json";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Recipe {
    model_pin: String,
    ir_pin: String,
    receipt: Value,
    targets: Value,
    evidence: Value,
    controls: Vec<Control>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    path: String,
    base: Base,
    reason: String,
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Base {
    Targets,
    Evidence,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
enum Edit {
    Set { path: String, value: Value },
    Remove { path: String },
    Insert { path: String, value: Value },
    CopyInsert { path: String, from: String },
}

fn fail(reason: &str, detail: &str) -> Box<dyn std::error::Error> {
    serde_json::to_string_pretty(&json!({"ok":false,"reason":reason,"detail":detail}))
        .expect("serialize fixture diagnostic")
        .into()
}

fn render(value: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(value)? + "\n")
}

fn substitute(value: &mut Value, pins: &BTreeMap<&str, String>) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(|value| substitute(value, pins)),
        Value::Object(object) => object
            .values_mut()
            .for_each(|value| substitute(value, pins)),
        Value::String(text) => {
            if let Some(pin) = pins.get(text.as_str()) {
                text.clone_from(pin);
            }
        }
        _ => {}
    }
}

fn destination<'a>(document: &'a mut Value, path: &str) -> Result<(&'a mut Value, String)> {
    let (parent, key) = path.rsplit_once('/').ok_or("Missing fixture edit key")?;
    let location = document
        .pointer_mut(parent)
        .ok_or_else(|| format!("Missing fixture edit parent: {parent}"))?;
    Ok((location, key.replace("~1", "/").replace("~0", "~")))
}

fn insert(document: &mut Value, path: &str, value: Value) -> Result<()> {
    let (parent, key) = destination(document, path)?;
    let values = parent
        .as_array_mut()
        .ok_or("Fixture insertion target must be an array")?;
    let index = key.parse::<usize>()?;
    if index > values.len() {
        return Err(format!("Fixture insertion is out of bounds: {path}").into());
    }
    values.insert(index, value);
    Ok(())
}

impl Edit {
    fn apply(self, document: &mut Value, pins: &BTreeMap<&str, String>) -> Result<()> {
        match self {
            Self::Set { path, mut value } => {
                substitute(&mut value, pins);
                if let Some(existing) = document.pointer_mut(&path) {
                    *existing = value;
                } else {
                    let (parent, key) = destination(document, &path)?;
                    parent
                        .as_object_mut()
                        .ok_or("Fixture member must belong to an object")?
                        .insert(key, value);
                }
            }
            Self::Remove { path } => {
                let (parent, key) = destination(document, &path)?;
                let object = parent
                    .as_object_mut()
                    .ok_or("Fixture removal target must be an object")?;
                object
                    .shift_remove(&key)
                    .ok_or_else(|| format!("Missing fixture member: {path}"))?;
            }
            Self::Insert { path, mut value } => {
                substitute(&mut value, pins);
                insert(document, &path, value)?;
            }
            Self::CopyInsert { path, from } => {
                let value = document
                    .pointer(&from)
                    .ok_or_else(|| format!("Missing fixture copy source: {from}"))?
                    .clone();
                insert(document, &path, value)?;
            }
        }
        Ok(())
    }
}

fn emit(fixtures: &Path, path: &str, expected: &str, check: bool, drift: &str) -> Result<()> {
    let path_on_disk = fixtures.join(path);
    if check {
        let actual = match fs::read(&path_on_disk) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(fail("missing-fixture", path))
            }
            other => other?,
        };
        if actual != expected.as_bytes() {
            return Err(fail(drift, path));
        }
    } else {
        fs::create_dir_all(path_on_disk.parent().unwrap())?;
        fs::write(path_on_disk, expected)?;
    }
    Ok(())
}

fn check_profiles(fixtures: &Path, targets: &Value) -> Result<()> {
    for binding in targets["targets"]
        .as_array()
        .ok_or("Missing portability bindings")?
    {
        let id = binding["profileRef"]["id"]
            .as_str()
            .ok_or("Missing portability profile ID")?;
        let path = binding["profileDocumentRef"]
            .as_str()
            .ok_or("Missing portability profile path")?;
        let doc = read_json_at(&fixtures.join("planner"), path)?;
        let declared = doc["profiles"]
            .as_array()
            .and_then(|profiles| profiles.iter().find(|row| row["id"] == id))
            .ok_or_else(|| fail("profile-id", id))?;
        if declared["version"] != binding["profileRef"]["version"] {
            return Err(fail("profile-version", id));
        }
    }
    Ok(())
}

fn digest_spelling(pin: &str) -> bool {
    let Some(hex) = pin.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|digit| digit.is_ascii_digit() || matches!(digit, b'a'..=b'f'))
}

pub(super) fn generate(root: &Path, check: bool) -> Result<Value> {
    let Recipe {
        model_pin,
        ir_pin,
        mut receipt,
        targets,
        mut evidence,
        controls,
    } = serde_json::from_str(include_str!("portability_fixture_data.json"))?;
    let fixtures = root.join(FIXTURES);
    let mut pins = BTreeMap::from([
        ("$ir-pin", ir_pin.clone()),
        (
            "$recipe-digest",
            sha256(fs::read(
                root.join("contracts/portability-recipe.v0.8.0.json"),
            )?),
        ),
        (
            "$implementation-digest",
            sha256(fs::read(
                fixtures.join("planner/reports/implementation.json"),
            )?),
        ),
    ]);
    substitute(&mut receipt, &pins);
    let receipt_bytes = render(&receipt)?;
    pins.insert("$receipt-digest", sha256(&receipt_bytes));
    substitute(&mut evidence, &pins);
    let documents = [
        (TARGETS, render(&targets)?),
        (EVIDENCE, render(&evidence)?),
        (RECEIPT, receipt_bytes),
    ];
    let mut names = BTreeSet::from([RAW_CONTROL.to_owned()]);
    for (path, expected) in &documents {
        emit(&fixtures, path, expected, check, "fixture-drift")?;
    }
    for control in controls {
        let name = control
            .path
            .strip_prefix("invalid/")
            .ok_or("Invalid portability refusal path")?;
        if name.contains(['/', '\\'])
            || !name.ends_with(".json")
            || control.reason.is_empty()
            || control.edits.is_empty()
            || !names.insert(control.path.clone())
        {
            return Err(fail("control-recipe", &control.path));
        }
        let mut document = match control.base {
            Base::Targets => targets.clone(),
            Base::Evidence => evidence.clone(),
        };
        for edit in control.edits {
            edit.apply(&mut document, &pins)?;
        }
        emit(
            &fixtures,
            &control.path,
            &render(&document)?,
            check,
            "control-drift",
        )?;
    }
    if check {
        check_profiles(&fixtures, &targets)?;
        if !fixtures.join(RAW_CONTROL).exists() {
            return Err(fail("missing-fixture", RAW_CONTROL));
        }
        for pin in [&model_pin, &ir_pin] {
            if !digest_spelling(pin) {
                return Err(fail("pin-spelling", pin));
            }
        }
        Ok(
            json!({"ok":true,"mode":"check","fixtures":documents.len()+names.len(),"modelPin":model_pin,"irPin":ir_pin}),
        )
    } else {
        Ok(json!({"ok":true,"written":documents.len()+names.len()-1}))
    }
}
