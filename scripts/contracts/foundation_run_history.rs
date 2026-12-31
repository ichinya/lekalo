use crate::{canonical, fixtures_at, schema_names_at};
use lekalo_contract_gates::{read_json_at, unique_json, Result};
use serde_json::{json, Value};
use std::error::Error;
use std::fs;
use std::path::Path;

const FIXTURES: &str = "tests/fixtures/run-history";
pub(super) const RECORD: (&str, &str) =
    ("lekalo/run-record/v0.4.0", "run-record.schema.v0.4.0.json");
const SCHEMAS: &[(&str, &str)] = &[
    RECORD,
    (
        "lekalo/run-assertions/v0.4.0",
        "run-assertions.schema.v0.4.0.json",
    ),
    (
        "lekalo/run-history-store/v0.4.0",
        "run-history-store.schema.v0.4.0.json",
    ),
    (
        "lekalo/run-observation/v0.4.0",
        "run-observation.schema.v0.4.0.json",
    ),
];

fn checked_schema<'a>(case: &str, value: &'a Value) -> Result<&'a str> {
    let discriminator = &value["schema_version"];
    match discriminator.as_str() {
        Some(name) if SCHEMAS.iter().any(|(schema, _)| *schema == name) => Ok(name),
        _ => Err(failure(
            case,
            &format!("unknown schema_version {discriminator}"),
        )),
    }
}

fn failure(case: &str, detail: &str) -> Box<dyn Error> {
    json!({"ok": false, "case": case, "detail": detail})
        .to_string()
        .into()
}

fn require(condition: bool, case: &str, detail: &str) -> Result<()> {
    if !condition {
        return Err(failure(case, detail));
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let schemas = schema_names_at(root, SCHEMAS)?;
    let valid = fixtures_at(root, &format!("{FIXTURES}/valid"))?;
    let invalid = fixtures_at(root, &format!("{FIXTURES}/invalid"))?;

    for name in &valid {
        let case = format!("valid:{name}");
        let bytes = fs::read_to_string(root.join(format!("{FIXTURES}/valid/{name}")))?;
        let value =
            unique_json::parse(&bytes).map_err(|error| failure(&case, &error.to_string()))?;
        require(
            bytes.ends_with('\n') && !bytes.ends_with("\n\n"),
            &case,
            "exactly one trailing LF expected",
        )?;
        require(
            canonical(&value) + "\n" == bytes,
            &case,
            "bytes are not the canonical form",
        )?;
        schemas
            .validate(checked_schema(&case, &value)?, &value)
            .map_err(|error| failure(&case, &error.to_string()))?;
    }

    for name in &invalid {
        let case = format!("invalid:{name}");
        let bytes = fs::read_to_string(root.join(format!("{FIXTURES}/invalid/{name}")))?;
        let value: Value = serde_json::from_str(&bytes)?;
        if name == "duplicate-key.json" {
            require(
                unique_json::parse(&bytes)
                    .is_err_and(|error| error.to_string().contains("duplicate object key")),
                &case,
                "the duplicate key was not detected",
            )?;
            continue;
        }
        require(
            schemas
                .validate(checked_schema(&case, &value)?, &value)
                .is_err(),
            &case,
            "the vector must fail its schema",
        )?;
    }

    for name in ["greenfield.json", "brownfield.json"] {
        let record = read_json_at(root, &format!("{FIXTURES}/valid/{name}"))?;
        let privacy = &record["privacy"];
        let case = format!("custody:{name}");
        require(
            privacy["exportDisposition"] == "local-private",
            &case,
            "exportDisposition must be local-private",
        )?;
        require(
            privacy["exportEligibility"] == "ineligible",
            &case,
            "exportEligibility must be ineligible",
        )?;
        require(
            privacy["policyRef"]["version"] == "0.3.2",
            &case,
            "records must reference the accepted #120 policy version",
        )?;
    }

    Ok(
        json!({"ok": true, "schemas": SCHEMAS.len(), "valid": valid.len(), "invalid": invalid.len()}),
    )
}
