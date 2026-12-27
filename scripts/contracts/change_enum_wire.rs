use crate::harness::{definition, has_change, Project, Result};
use crate::{DECLARATIONS, ENTITIES, MODEL_WIRE};
use serde_json::{json, Value};

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(MODEL_WIRE, false)?;
    let args = [
        "change",
        "enum-case:add",
        "--enum",
        "tasks.priority",
        "--name",
        "urgent",
        "--value-json",
        "\"URGENT\"",
    ];
    let legacy = project.read(ENTITIES)?;
    project.run(&args, 4)?;
    project.run(
        &[
            "change",
            "enum-case:change",
            "--enum",
            "tasks.priority",
            "--name",
            "normal",
            "--value-json",
            "null",
        ],
        4,
    )?;
    assert_eq!(project.read(ENTITIES)?, legacy);
    project.promote_with_crlf(DECLARATIONS)?;
    let before = project.read(ENTITIES)?;
    let plan = project.run(&args, 0)?;
    assert_eq!(project.read(ENTITIES)?, before);
    assert!(
        !project.path(".lekalo").exists(),
        "a wire preview never creates runtime state"
    );
    let explicit = project.request(
        json!([{"operation":"enum-case:add","enum":"tasks.priority",
        "case":{"name":"urgent","value":"URGENT"}}]),
        &[],
        0,
    )?;
    assert_eq!(explicit["planId"], plan["planId"]);
    let apply = [
        &args[..],
        &[
            "--apply",
            "--idempotency-key",
            "wire-first",
            "--expect-plan",
            plan["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    project.write(
        ENTITIES,
        project.read(ENTITIES)?.replace(
            "wire_value: \"URGENT\"",
            "wire_value: \"URGENT\" # keep wire note",
        ),
    )?;
    let change = [
        "change",
        "enum-case:change",
        "--enum",
        "tasks.priority",
        "--name",
        "urgent",
        "--value-json",
        "\"NEXT\"",
        "--description",
        "Explicit encoding",
    ];
    let before_denied = project.read(ENTITIES)?;
    project.run(
        &[
            &change[..],
            &[
                "--apply",
                "--idempotency-key",
                "wire-denied",
                "--allow-breaking",
            ],
        ]
        .concat(),
        3,
    )?;
    assert_eq!(project.read(ENTITIES)?, before_denied);
    project.breaking_policy()?;
    let approved = [
        &change[..],
        &["--policy", "policy.json", "--allow-breaking"],
    ]
    .concat();
    let preview = project.run(&approved, 0)?;
    assert!(has_change(&preview, "type.member-wire-changed"));
    let apply = [
        &approved[..],
        &[
            "--apply",
            "--idempotency-key",
            "wire-approved",
            "--expect-plan",
            preview["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    assert!(project
        .read(ENTITIES)?
        .contains("wire_value: \"NEXT\" # keep wire note\r\n"));
    assert_eq!(project.run(&change, 0)?["equal"], true);

    let structured = json!({"ref":"tasks.text","items":[1,true,null]});
    project.request(json!([
        {"operation":"enum-case:add","enum":"tasks.priority","case":{"name":"object_wire","value":structured}},
        {"operation":"enum-case:add","enum":"tasks.priority","case":{"name":"numeric_wire","value":17}},
        {"operation":"enum-case:add","enum":"tasks.priority","case":{"name":"null_wire","value":null}}
    ]), &["--apply","--idempotency-key","wire-kinds"], 0)?;
    let ir = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &ir["ir"])?;
    let values = definition(&ir["ir"], "tasks.priority")["values"]
        .as_array()
        .unwrap();
    let value = |name| values.iter().find(|value| value["value"] == name).unwrap();
    assert_eq!(value("urgent")["wireValue"], "NEXT");
    assert_eq!(value("object_wire")["wireValue"], structured);
    assert_eq!(value("numeric_wire")["wireValue"], 17);
    assert_eq!(value("null_wire").get("wireValue"), Some(&Value::Null));

    project.run(
        &[
            "change",
            "symbol:move",
            "--symbol",
            "tasks.text",
            "--to-module",
            "tasks",
            "--to-name",
            "label",
            "--allow-breaking",
            "--apply",
            "--idempotency-key",
            "wire-data-rename",
        ],
        0,
    )?;
    let moved = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &moved["ir"])?;
    let values = definition(&moved["ir"], "tasks.priority")["values"]
        .as_array()
        .unwrap();
    assert_eq!(
        values
            .iter()
            .find(|value| value["value"] == "object_wire")
            .unwrap()["wireValue"],
        structured,
        "symbol renames cannot rewrite opaque wire data"
    );
    project.run(&["validate"], 0)?;
    let stable = project.read(ENTITIES)?;
    project.request(
        json!([{"operation":"enum-case:add","enum":"tasks.priority",
        "case":{"name":"duplicate","value":"NEXT"}}]),
        &[],
        1,
    )?;
    project.run(
        &[
            "change",
            "enum-case:add",
            "--enum",
            "tasks.priority",
            "--name",
            "invalid_float",
            "--value-json",
            "1.5",
        ],
        1,
    )?;
    assert_eq!(project.read(ENTITIES)?, stable);
    assert!(
        !project.path("apps").exists(),
        "enum changes do not generate target implementations"
    );
    project.contracts.validate("model", &json!({"schema_version":"0.8.0","definitions":[
        {"kind":"enum","id":"tasks.priority","version":1,"values":[{"value":"object_wire","wire_value":structured},
        {"value":"null_wire","wire_value":null}]}]}))?;
    Ok(
        json!({"ok":true,"gate":"change-enum-wire","calls":project.calls,"schemas":MODEL_WIRE.len()}),
    )
}
