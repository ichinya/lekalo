use crate::{
    harness::{definition, has_change, Project, Result},
    DECLARATIONS, ENTITIES,
};
use serde_json::{json, Value};

const COMMANDS: &str = "lekalo/modules/tasks/commands.yaml";
const EVENTS: &str = "lekalo/modules/tasks/events.yaml";
const SCHEMAS: &[&str] = &[
    "model",
    "ir",
    "graph",
    "inspect",
    "change-request",
    "change-plan",
    "change-receipt",
    "effect",
    "legacy-model",
];
const REVIEW: &[&str] = &["--allow-breaking", "--policy", "policy.json"];

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(SCHEMAS, true)?;
    project.write(COMMANDS, "schema_version: \"0.2.16\"\r\ndefinitions:\r\n  - id: tasks.complete\r\n    kind: command\r\n    version: 1 # keep command note")?;
    project.write(EVENTS, "schema_version: \"0.2.16\"\ndefinitions:\n  - id: tasks.completed\n    kind: event\n    version: 1\n")?;
    let add = [
        "change",
        "command-effect:add",
        "--command",
        "tasks.complete",
        "--emit",
        "tasks.completed",
    ];
    let legacy = project.read(COMMANDS)?;
    project.run(&add, 4)?;
    assert_eq!(project.read(COMMANDS)?, legacy);
    project.promote(&[DECLARATIONS, &[COMMANDS, EVENTS]].concat(), false)?;
    let before = project.read(COMMANDS)?;
    let untouched = project.read(ENTITIES)?;
    project.breaking_policy()?;
    let review_add = [add.as_slice(), REVIEW].concat();
    let plan = project.run(&review_add, 0)?;
    assert!(has_change(&plan, "signature.effects-changed"));
    assert_eq!(project.read(COMMANDS)?, before);
    assert!(
        !project.path(".lekalo").exists(),
        "preview cannot create runtime state"
    );
    let operation = json!({"operation": "command-effect:add", "command": "tasks.complete", "emit": "tasks.completed"});
    assert_eq!(
        project.request(json!([operation]), REVIEW, 0)?["planId"],
        plan["planId"]
    );
    let apply = [
        review_add.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "emission-add",
            "--expect-plan",
            plan["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    assert_eq!(project.read(ENTITIES)?, untouched);
    let source = project.read(COMMANDS)?;
    assert!(source.starts_with(&before));
    assert!(!source.ends_with('\n'));
    assert!(!source.replace("\r\n", "").contains('\n'));

    let ir = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &ir["ir"])?;
    let command = definition(&ir["ir"], "tasks.complete");
    assert_eq!(command["emits"], json!(["tasks.completed"]));
    assert!(
        command["effects"].as_array().is_none_or(Vec::is_empty),
        "pure emission creates no CRUD contract"
    );
    let graph = project.run(&["graph", "export"], 0)?;
    project.contracts.validate("graph", &graph["graph"])?;
    assert!(graph["graph"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|edge| {
            edge["from"].as_str().unwrap().ends_with(":tasks.complete")
                && edge["to"].as_str().unwrap().ends_with(":tasks.completed")
                && edge["relation"] == "emits"
                && edge["provenance"]["referenceRole"] == "command-emits"
        }));
    let inspection = project.run(&["inspect", "tasks.complete"], 0)?;
    project
        .contracts
        .validate("inspect", &inspection["inspect"])?;
    assert_eq!(
        inspection["inspect"]["contract"]["emits"],
        json!(["tasks.completed"])
    );
    let shown = project.run(&["effects", "show", "tasks.complete"], 0)?;
    let effects = &shown["effects"];
    assert_eq!(effects["identity"], "dev.lekalo.effects@0.8.0");
    assert_eq!(effects["edges"].as_array().unwrap().len(), 1);
    let edge = &effects["edges"][0];
    project.contracts.validate("effect", edge)?;
    assert_eq!(edge["kind"], "emit-event");
    assert_eq!(edge["provenance"]["role"], "command-emits");
    assert!(edge.get("action").is_some_and(Value::is_null));

    let remove = [
        &[
            "change",
            "command-effect:remove",
            "--command",
            "tasks.complete",
            "--emit",
            "tasks.completed",
        ][..],
        REVIEW,
        &["--apply", "--idempotency-key", "emission-remove"],
    ]
    .concat();
    assert_eq!(project.run(&remove, 0)?["state"], "committed");
    assert_eq!(project.run(&remove, 0)?["state"], "replayed");
    assert_eq!(
        project.read(COMMANDS)?,
        before,
        "last removal restores exact authored source"
    );
    project.run(&["validate"], 0)?;
    assert!(
        project.run(&["effects", "show", "tasks.complete"], 0)?["effects"]["edges"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let chained = json!([
        {"operation": "definition:add", "kind": "command", "module": "tasks", "definition": {"name": "notify"}},
        {"operation": "command-effect:add", "command": "tasks.notify", "emit": "tasks.completed"},
    ]);
    let apply_chained = [
        REVIEW,
        &["--apply", "--idempotency-key", "emission-declare-and-bind"],
    ]
    .concat();
    assert_eq!(
        project.request(chained, &apply_chained, 0)?["state"],
        "committed"
    );
    assert_eq!(
        project.run(&["effects", "show", "tasks.notify"], 0)?["effects"]["edges"][0]["kind"],
        "emit-event"
    );
    let mut authored = json!({
        "schema_version": "0.8.0",
        "definitions": [{"kind": "command", "id": "tasks.complete", "version": 1, "emits": ["tasks.completed"]}],
    });
    project.contracts.validate("model", &authored)?;
    authored["schema_version"] = json!("0.2.16");
    project.contracts.rejects("legacy-model", &authored);
    let mut open = operation;
    open["effect"] = json!("tasks.task");
    for invalid in [
        json!({"operation": "command-effect:add", "command": "tasks.complete"}),
        open,
    ] {
        project.contracts.rejects(
            "change-request",
            &json!({
                "schemaVersion": "lekalo/change-request/v0.8.0", "operations": [invalid]
            }),
        );
    }
    assert!(
        !project.path("apps").exists(),
        "emission declaration never executes an emitter"
    );
    Ok(json!({"ok": true, "gate": "change-emissions", "calls": project.calls, "schemas": 8}))
}
