use crate::harness::{definition, Project, Result};
use crate::{DECLARATIONS, ENTITIES, MODEL_WIRE};
use serde_json::{json, Value};

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(MODEL_WIRE, false)?;
    let args = [
        "change",
        "entity-field:add",
        "--entity",
        "tasks.task",
        "--name",
        "priority",
        "--type",
        "tasks.priority",
        "--default",
        "normal",
    ];
    let legacy = project.read(ENTITIES)?;
    project.run(&args, 4)?;
    assert_eq!(project.read(ENTITIES)?, legacy);

    project.promote_with_crlf(DECLARATIONS)?;
    let before = project.read(ENTITIES)?;
    let plan = project.run(&args, 0)?;
    assert_eq!(project.read(ENTITIES)?, before);
    assert!(!project.path("lekalo/change-history.json").exists());
    let apply = [
        &args[..],
        &[
            "--apply",
            "--idempotency-key",
            "default-field",
            "--expect-plan",
            plan["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    let source = project.read(ENTITIES)?;
    assert!(source.contains("default: \"normal\""));
    assert!(
        !source.replace("\r\n", "").contains('\n'),
        "default insertion retains CRLF"
    );
    let ir = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &ir["ir"])?;
    let fields = definition(&ir["ir"], "tasks.task")["fields"]
        .as_array()
        .unwrap();
    assert_eq!(
        fields
            .iter()
            .find(|field| field["name"] == "priority")
            .unwrap()["default"],
        "normal"
    );

    project.request(json!([{"operation":"definition:add","kind":"command","module":"tasks",
        "definition":{"name":"save","input":[{"name":"title","type":{"ref":"tasks.text"},"default":"before"}]}}]),
        &["--apply", "--idempotency-key", "default-command"], 0)?;
    let signature = |value: &str| {
        json!([{"operation":"operation-input:set","operationTarget":"tasks.save",
        "definition":{"input":[{"name":"title","type":{"ref":"tasks.text"},"default":value}]}}])
    };
    // Even a long default must survive the bounded semantic diff projection.
    let changed = project.request(signature(&"x".repeat(8192)), &[], 0)?;
    let delta = changed["semanticDiff"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|change| change["kind"] == "field.default-changed")
        .expect("default-only change");
    let digest = delta["changeId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    assert!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
    let committed = project.request(
        signature("after"),
        &["--apply", "--idempotency-key", "default-signature"],
        0,
    )?;
    assert_eq!(committed["state"], "committed");
    assert_eq!(project.request(signature("after"), &[], 0)?["equal"], true);
    project.run(&["validate"], 0)?;
    let final_bytes = project.read(ENTITIES)?;
    project.request(
        json!([{"operation":"entity-field:add","entity":"tasks.task",
        "field":{"name":"invalid","type":{"ref":"tasks.priority"},"default":"unknown"}}]),
        &[],
        1,
    )?;
    assert_eq!(project.read(ENTITIES)?, final_bytes);

    let mut model = json!({"schema_version":"0.8.0","definitions":[{"id":"tasks.saved","kind":"event","version":1,
        "payload":[{"name":"title","type":{"optional":{"ref":"tasks.text"}},"default":null}]}]});
    project.contracts.validate("model", &model)?;
    for invalid in [
        json!(1.5),
        json!([[[[1]]]]),
        json!("x".repeat(8193)),
        json!(vec![0; 65]),
    ] {
        model["definitions"][0]["payload"][0]["default"] = invalid;
        project.contracts.rejects("model", &model);
    }
    Ok(json!({"ok":true,"gate":"change-defaults","calls":project.calls,"schemas":MODEL_WIRE.len()}))
}
