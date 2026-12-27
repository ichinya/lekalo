use crate::{
    harness::{definition, Project, Result, FIELD_VERTICAL},
    CHANGE_WIRE, DECLARATIONS, ENTITIES, HISTORY,
};
use serde_json::{json, Value};
use std::fs;

fn sugar<'a>(symbol: &'a str, module: &'a str, name: Option<&'a str>) -> Vec<&'a str> {
    let mut args = vec![
        "change",
        "symbol:move",
        "--symbol",
        symbol,
        "--to-module",
        module,
    ];
    if let Some(name) = name {
        args.extend(["--to-name", name]);
    }
    args.push("--allow-breaking");
    args
}

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(CHANGE_WIRE, false)?;
    let source = project
        .read(ENTITIES)?
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .replacen("base: string\r\n", "base: string   \r\n", 1)
        .replacen("- title\r\n", "- title   \r\n", 1);
    project.write(ENTITIES, &source)?;
    let operation = json!({"operation": "symbol:move", "symbol": "tasks.text", "toModule": "tasks", "toName": "label"});
    let args = sugar("tasks.text", "tasks", Some("label"));
    let preview = project.run(&args, 0)?;
    assert_eq!(project.read(ENTITIES)?, source);
    assert!(!project.path(HISTORY).exists());
    let allow = ["--allow-breaking"];
    assert_eq!(
        project.request(json!([operation]), &allow, 0)?["planId"],
        preview["planId"]
    );
    for (field, invalid) in [
        ("toName", Value::Null),
        ("toModule", json!("tasks.other")),
        ("file", json!("elsewhere.yaml")),
    ] {
        let mut candidate = operation.clone();
        candidate[field] = invalid;
        project.send_request(
            &json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": [candidate]}),
            &[],
            1,
        )?;
    }
    project.send_request(
        &json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": [operation, operation]}),
        &allow,
        4,
    )?;
    project.write("module-api.json", "")?;
    project.run(&args, 4)?;
    fs::remove_file(project.path("module-api.json"))?;
    let first = [
        args.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "symbol-first",
            "--expect-plan",
            preview["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    let committed = project.run(&first, 0)?;
    assert_eq!(committed["state"], "committed");
    let paths: Vec<_> = committed["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| &file["path"])
        .collect();
    assert_eq!(json!(paths), json!([ENTITIES, "lekalo/project.yaml"]));
    let source = project.read(ENTITIES)?;
    assert!(source.contains("type: \"tasks.label\""));
    assert!(
        source.contains("base: string   \r\n    renamed_from:"),
        "member insertion preserves trailing spaces"
    );
    assert!(
        !source.replace("\r\n", "").contains('\n'),
        "declaration insertion preserves CRLF"
    );
    let second = [
        sugar("tasks.label", "tasks", Some("title_text")).as_slice(),
        &["--apply", "--idempotency-key", "symbol-second"],
    ]
    .concat();
    project.run(&second, 0)?;
    assert_eq!(project.run(&first, 0)?["state"], "replayed");
    project.run(&sugar("tasks.title_text", "tasks", Some("text")), 1)?;

    const DESTINATION: &str = "lekalo/modules/physical-other";
    const RETIRING: &str = "lekalo/modules/physical-other/entities.yaml";
    fs::create_dir(project.path(DESTINATION))?;
    project.write("lekalo/modules/physical-other/module.yaml", "schema_version: \"0.2.16\"\ndefinitions:\n  - id: other\n    kind: module\n    version: 1\n")?;
    let cross = [
        sugar("tasks.task", "other", Some("item")).as_slice(),
        &["--apply", "--idempotency-key", "symbol-cross"],
    ]
    .concat();
    project.run(&cross, 0)?;
    let moved = project.read(RETIRING)?;
    assert!(moved.contains("id: other.item"));
    assert!(moved.contains("type: \"tasks.title_text\""));
    assert!(
        moved.contains("- title   \r\n"),
        "relocation keeps internal trailing spaces"
    );
    assert!(!project.read(ENTITIES)?.contains("id: tasks.task"));
    project.run(&["validate"], 0)?;
    let return_args = sugar("other.item", "tasks", None);
    project.write(RETIRING, format!("# keep document note\n{moved}"))?;
    project.run(&return_args, 3)?;
    assert!(project.read(RETIRING)?.contains("# keep document note"));
    project.write(RETIRING, moved)?;
    let returning = project.run(&return_args, 0)?;
    let retirement = returning["fileEdits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edit| edit["operation"] == "delete")
        .expect("planned retirement");
    assert_eq!(retirement["path"], RETIRING);
    assert!(
        project.path(RETIRING).exists(),
        "preview leaves the source home intact"
    );
    let return_apply = [
        return_args.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "symbol-last-home",
            "--expect-plan",
            returning["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&return_apply, 0)?["state"], "committed");
    assert!(
        !project.path(RETIRING).exists(),
        "last definition retires its canonical kind home"
    );
    assert!(project.read(ENTITIES)?.contains("id: tasks.item"));
    assert_eq!(project.run(&return_apply, 0)?["state"], "replayed");
    project.run(&["validate"], 0)?;
    // An empty file and an absent retired home share the ordinary byte digest.
    project.write(RETIRING, "")?;
    project.run(&return_apply, 1)?;
    fs::remove_file(project.path(RETIRING))?;
    assert_eq!(project.run(&return_apply, 0)?["state"], "replayed");

    const NESTED: &str = "nested-members";
    project.copy_fixture(FIELD_VERTICAL, NESTED)?;
    let paths: Vec<_> = DECLARATIONS
        .iter()
        .map(|path| format!("{NESTED}/{path}"))
        .collect();
    project.promote(&paths.iter().map(String::as_str).collect::<Vec<_>>(), false)?;
    let nested_source = format!("{NESTED}/{ENTITIES}");
    let declarations = r#"    relations:
      - id: tasks.rel.task.parent
        target: tasks.task
        localFields:
          - title
        targetFields:
          - title
        min: 0
        max: null
        ownership: local
        onDetach: retain-history
        onDelete: restrict
    uniqueConstraints:
      - id: tasks.unique.task.title
        fields:
          - title
        comparison: declared-normalization
        normalizationRef: tasks.text
        scope: global
"#;
    project.write(&nested_source, project.read(&nested_source)? + declarations)?;
    fs::create_dir(project.path("nested-members/lekalo/modules/other"))?;
    project.write(
        "nested-members/lekalo/modules/other/module.yaml",
        "schema_version: '0.8.0'\ndefinitions:\n  - id: other\n    kind: module\n    version: 1\n",
    )?;
    let nested_apply = [
        sugar("tasks.task", "other", Some("item")).as_slice(),
        &["--apply", "--idempotency-key", "nested-member-owner"],
    ]
    .concat();
    assert_eq!(
        project.run_at(NESTED, &nested_apply, 0)?["state"],
        "committed"
    );
    let nested_ir = project.run_at(NESTED, &["load", "--ir"], 0)?;
    let entity = definition(&nested_ir["ir"], "other.item");
    assert_eq!(entity["relations"][0]["id"], "tasks.rel.task.parent");
    assert_eq!(entity["relations"][0]["target"], "other.item");
    assert_eq!(
        entity["uniqueConstraints"][0]["id"],
        "tasks.unique.task.title"
    );
    assert_eq!(
        entity["uniqueConstraints"][0]["normalizationRef"],
        "tasks.text"
    );
    let registry: Vec<_> = nested_ir["ir"]["project"]["id_registry"]["rename_history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| json!([edge["from"], edge["to"]]))
        .collect();
    assert_eq!(
        json!(registry),
        json!([["tasks.task", "other.item"]]),
        "only definitions enter rename history"
    );
    project.run_at(NESTED, &["validate"], 0)?;
    assert_eq!(
        project.run_at(NESTED, &nested_apply, 0)?["state"],
        "replayed"
    );

    Ok(
        json!({"ok": true, "calls": project.calls, "commits": 5, "replay": true, "schemas": CHANGE_WIRE.len(), "retiredHome": true, "stableNestedMembers": true}),
    )
}
