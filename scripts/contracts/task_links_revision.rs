//! The closed set of attachment members used when repinning a Task Links fixture.
use crate::sha256;
use serde_json::{Map, Value};

const REVISION_MEMBERS: &[&str] = &[
    "schemaVersion",
    "identity",
    "projectId",
    "modelRef",
    "irRef",
    "ownerContractPins",
    "entities",
    "relations",
    "uniqueConstraints",
    "providerContracts",
    "linkCapabilityRequirements",
    "fieldPolicies",
    "actionPolicies",
    "operationBindings",
    "deliveryRules",
    "contributions",
];

pub fn revision(document: &Value) -> Option<String> {
    let owned = REVISION_MEMBERS
        .iter()
        .map(|&member| Some((member.to_owned(), document.get(member)?.clone())))
        .collect::<Option<Map<String, Value>>>()?;
    let mut revision = Value::Object(owned);
    revision.sort_all_objects();
    Some(sha256(revision.to_string()))
}
