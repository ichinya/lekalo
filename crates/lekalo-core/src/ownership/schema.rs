//! One lazy offline validator per closed family; parser and published schema
//! agree on required nullable fields and collection bounds, not just Rust
//! field types. Each family compiles its schema only when first validated.
use super::*;
use std::sync::OnceLock;

fn compile(bytes: &[u8]) -> jsonschema::Validator {
    let _span = crate::timings::span("schema.compile");
    let schema: serde_json::Value =
        serde_json::from_slice(bytes).expect("embedded ownership schema");
    jsonschema::validator_for(&schema).expect("offline ownership validator")
}

fn validator_for(family: &str) -> Option<&'static jsonschema::Validator> {
    static STATUS: OnceLock<jsonschema::Validator> = OnceLock::new();
    static TRACE: OnceLock<jsonschema::Validator> = OnceLock::new();
    static REQUEST: OnceLock<jsonschema::Validator> = OnceLock::new();
    static PLAN: OnceLock<jsonschema::Validator> = OnceLock::new();
    static VERIFICATION: OnceLock<jsonschema::Validator> = OnceLock::new();
    static RECEIPT: OnceLock<jsonschema::Validator> = OnceLock::new();
    static STATE: OnceLock<jsonschema::Validator> = OnceLock::new();
    static JOURNAL: OnceLock<jsonschema::Validator> = OnceLock::new();
    static ROLLBACK: OnceLock<jsonschema::Validator> = OnceLock::new();
    let (slot, bytes): (&OnceLock<jsonschema::Validator>, &'static [u8]) = match family {
        "ownership-status" => (
            &STATUS,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-status.schema.v1.0.0.json"
            )),
        ),
        "ownership-trace" => (
            &TRACE,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-trace.schema.v1.0.0.json"
            )),
        ),
        "ownership-transition-request" => (
            &REQUEST,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-transition-request.schema.v1.0.0.json"
            )),
        ),
        "ownership-transition-plan" => (
            &PLAN,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-transition-plan.schema.v1.0.0.json"
            )),
        ),
        "ownership-verification" => (
            &VERIFICATION,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-verification.schema.v1.0.0.json"
            )),
        ),
        "ownership-transition-receipt" => (
            &RECEIPT,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-transition-receipt.schema.v1.0.0.json"
            )),
        ),
        "ownership-state" => (
            &STATE,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-state.schema.v1.0.0.json"
            )),
        ),
        "ownership-journal" => (
            &JOURNAL,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-journal.schema.v1.0.0.json"
            )),
        ),
        "ownership-rollback-plan" => (
            &ROLLBACK,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/ownership-rollback-plan.schema.v1.0.0.json"
            )),
        ),
        _ => return None,
    };
    Some(slot.get_or_init(|| compile(bytes)))
}

pub(crate) fn validate(value: &serde_json::Value) -> Outcome<()> {
    if let Some(version) = value.get("schemaVersion") {
        let version = version
            .as_str()
            .ok_or_else(|| fail("ownership-contract-version"))?;
        let family = version
            .strip_prefix("lekalo/")
            .and_then(|rest| rest.strip_suffix(VERSION))
            .and_then(|rest| rest.strip_suffix("/v"))
            .ok_or_else(|| fail("ownership-contract-version"))?;
        let validator = validator_for(family).ok_or_else(|| fail("ownership-contract-version"))?;
        if !validator.is_valid(value) {
            return Err(fail("ownership-schema"));
        }
    }
    Ok(())
}
