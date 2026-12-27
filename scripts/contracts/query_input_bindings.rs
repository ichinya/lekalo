use crate::{
    harness::{sha256, Project, Result},
    DECLARATIONS,
};
use serde_json::{json, Value};
use std::fmt::Write as _;

const QUERIES: &str = "lekalo/modules/tasks/queries.yaml";
const SCHEMA: &str = "query-model";
const HEADER: &str = "schema_version: \"0.8.0\"\ndefinitions:\n  - id: tasks.find\n    kind: query\n    version: 1\n    input:\n";
const OUTPUT: &str = "    reads:\n      - tasks.task\n    returns: tasks.task\n";

fn validate(project: &mut Project, document: &Value, expected: i32, detail: &str) -> Result<Value> {
    project.write_json("queries.json", document)?;
    let (wire, response) =
        project.run_wire("", &["query-model", "validate", "queries.json"], expected)?;
    assert!(wire.contains(detail), "{wire}");
    Ok(response)
}

fn load_digests(project: &mut Project) -> Result<(Value, String, String)> {
    let (model_wire, model) = project.run_wire("", &["load"], 0)?;
    let (ir_wire, ir) = project.run_wire("", &["load", "--ir"], 0)?;
    // Hash only after the fixture's canonical JSON round-trips exactly.
    assert_eq!(model_wire.trim_end(), model.to_string());
    assert_eq!(ir_wire.trim_end(), ir.to_string());
    let ir_digest = sha256(ir["ir"].to_string());
    Ok((ir, sha256(model_wire.trim_end()), ir_digest))
}

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(&[SCHEMA], true)?;
    project.promote(DECLARATIONS, false)?;
    let before = format!("{HEADER}      - name: title\n        type: tasks.text\n        required: true\n        default: sample\n      - name: tag\n        type: tasks.text?\n        default: null\n{OUTPUT}");
    project.write(QUERIES, &before)?;
    let (ir, model_digest, ir_digest) = load_digests(&mut project)?;
    let attachment = json!({
        "schemaVersion": "lekalo/query-model/v0.8.0",
        "identity": "dev.lekalo.query-model@0.8.0",
        "attachmentRevision": "1.0.0",
        "projectId": ir["ir"]["project"]["id"],
        "modelRef": {"modelVersion": "0.8.0", "digest": model_digest},
        "irRef": {"identity": "dev.lekalo.ir@0.8.0", "digest": ir_digest},
        "tenancy": [],
        "queries": [{
            "query": "tasks.find", "source": "tasks.task", "cardinality": "one",
            "consistency": "strong",
            "parameters": [
                {"name": "title", "type": "tasks.text", "required": true, "default": "sample"},
                {"name": "tag", "type": "tasks.text?", "required": false, "default": null},
            ],
        }],
    });
    project.contracts.validate(SCHEMA, &attachment)?;
    assert_eq!(
        validate(&mut project, &attachment, 0, "")?["queryModel"]["queryCount"],
        1
    );
    for (field, value, detail) in [
        ("name", json!("other"), "query-input-members"),
        ("type", json!("tasks.bool"), "query-input-type"),
        ("required", json!(false), "query-input-required"),
        ("default", json!("different"), "query-input-default"),
    ] {
        let mut invalid = attachment.clone();
        invalid["queries"][0]["parameters"][0][field] = value;
        project.contracts.validate(SCHEMA, &invalid)?;
        validate(&mut project, &invalid, 1, detail)?;
    }
    let mut absent = attachment.clone();
    absent["queries"][0]["parameters"][1]
        .as_object_mut()
        .unwrap()
        .remove("default");
    project.contracts.validate(SCHEMA, &absent)?;
    validate(&mut project, &absent, 1, "query-input-default")?;
    let mut missing = attachment.clone();
    missing["queries"][0]["parameters"][0]
        .as_object_mut()
        .unwrap()
        .remove("required");
    project.contracts.rejects(SCHEMA, &missing);
    validate(&mut project, &missing, 1, "parameter-required")?;
    let mut mixed = attachment.clone();
    mixed["modelRef"]["modelVersion"] = json!("0.2.16");
    project.contracts.rejects(SCHEMA, &mixed);
    validate(&mut project, &mixed, 1, "model-version")?;
    let mut stale = attachment.clone();
    stale["irRef"]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    project.contracts.validate(SCHEMA, &stale)?;
    validate(&mut project, &stale, 1, "ir-digest")?;
    let mut duplicate = attachment.clone();
    let parameters = duplicate["queries"][0]["parameters"]
        .as_array_mut()
        .unwrap();
    parameters.push(parameters[0].clone());
    validate(&mut project, &duplicate, 1, "parameter-duplicate")?;
    let mut oversized = attachment.clone();
    oversized["queries"][0]["parameters"][0]["default"] = json!("x".repeat(8193));
    project.contracts.rejects(SCHEMA, &oversized);
    validate(&mut project, &oversized, 1, "parameter-default")?;
    assert_eq!(project.read(QUERIES)?, before);
    assert!(
        !project.path(".lekalo").exists(),
        "read-only resolution cannot create runtime state"
    );
    assert!(
        !project.path("apps").exists(),
        "signature resolution cannot execute generation"
    );

    let mut source = HEADER.to_owned();
    let mut fields = Vec::new();
    for index in 0..256 {
        let name = format!("p{index}");
        writeln!(source, "      - name: {name}\n        type: tasks.text")?;
        fields.push(json!({"name": name, "type": "tasks.text", "required": false}));
    }
    source.push_str(OUTPUT);
    project.write(QUERIES, source)?;
    let (_, model_digest, ir_digest) = load_digests(&mut project)?;
    let mut wide = attachment;
    wide["modelRef"]["digest"] = json!(model_digest);
    wide["irRef"]["digest"] = json!(ir_digest);
    wide["queries"][0]["parameters"] = json!(fields);
    project.contracts.validate(SCHEMA, &wide)?;
    assert_eq!(
        validate(&mut project, &wide, 0, "")?["queryModel"]["queryCount"],
        1
    );
    wide["queries"][0]["parameters"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "overflow", "type": "tasks.text", "required": false}));
    project.contracts.rejects(SCHEMA, &wide);
    validate(&mut project, &wide, 1, "parameter-bound")?;
    Ok(
        json!({"ok": true, "gate": "query-input-bindings", "calls": project.calls, "schemas": 1, "exactJoin": ["name", "type", "required", "default"]}),
    )
}
