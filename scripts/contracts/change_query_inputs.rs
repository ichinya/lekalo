use crate::{
    harness::{definition, has_change, Project, Result},
    DECLARATIONS, ENTITIES,
};
use serde_json::{json, Value};

const QUERIES: &str = "lekalo/modules/tasks/queries.yaml";
const SCHEMAS: &[&str] = &[
    "model",
    "ir",
    "graph",
    "inspect",
    "change-request",
    "change-plan",
    "change-receipt",
];

fn operation(input: &Value) -> Value {
    json!({"operation": "operation-input:set", "operationTarget": "tasks.list", "definition": {"input": input}})
}

fn sugar(input: &str) -> [&str; 6] {
    [
        "change",
        "operation-input:set",
        "--operation",
        "tasks.list",
        "--input-json",
        input,
    ]
}

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(SCHEMAS, true)?;
    project.write(QUERIES, "schema_version: \"0.2.16\"\r\ndefinitions:\r\n  - id: tasks.list\r\n    kind: query\r\n    version: 1\r\n    reads:\r\n      - tasks.task\r\n    returns: tasks.task # keep output note")?;
    let input = json!([{"name": "search", "type": {"ref": "tasks.text"}, "default": "tasks.text"}]);
    let input_wire = input.to_string();
    let args = sugar(&input_wire);
    let legacy = project.read(QUERIES)?;
    project.run(&args, 4)?;
    let declaration = json!({
        "operation": "definition:add", "kind": "query", "module": "tasks",
        "definition": {"name": "find", "input": input, "reads": ["tasks.task"], "returns": {"ref": "tasks.task"}}
    });
    project.request(json!([declaration]), &[], 4)?;
    assert_eq!(project.read(QUERIES)?, legacy);
    project.promote_with_crlf(&[DECLARATIONS, &[QUERIES]].concat())?;
    let before = project.read(QUERIES)?;
    let untouched = project.read(ENTITIES)?;
    let plan = project.run(&args, 0)?;
    assert!(has_change(&plan, "signature.input-added"));
    assert_eq!(project.read(QUERIES)?, before);
    assert!(
        !project.path(".lekalo").exists(),
        "preview cannot create runtime state"
    );
    assert_eq!(
        project.request(json!([operation(&input)]), &[], 0)?["planId"],
        plan["planId"]
    );
    let apply = [
        args.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "query-input-first",
            "--expect-plan",
            plan["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    assert_eq!(project.read(ENTITIES)?, untouched);
    let source = project.read(QUERIES)?;
    assert!(source.contains("returns: tasks.task # keep output note\r\n"));
    assert!(!source.ends_with('\n'));
    assert!(!source.replace("\r\n", "").contains('\n'));

    let ir = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &ir["ir"])?;
    assert_eq!(definition(&ir["ir"], "tasks.list")["input"], input);
    let graph = project.run(&["graph", "export"], 0)?;
    project.contracts.validate("graph", &graph["graph"])?;
    assert!(graph["graph"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|edge| {
            edge["from"].as_str().unwrap().ends_with(":tasks.list")
                && edge["to"].as_str().unwrap().ends_with(":tasks.text")
                && edge["relation"] == "accepts"
                && edge["provenance"]["referenceRole"] == "query-input"
        }));
    let inspection = project.run(&["inspect", "tasks.list"], 0)?;
    project
        .contracts
        .validate("inspect", &inspection["inspect"])?;
    assert!(inspection["inspect"]["contract"]["input"]
        .as_array()
        .unwrap()
        .iter()
        .any(|field| field["name"] == "search"));
    assert!(project.run(&args, 0)?["fileEdits"]
        .as_array()
        .unwrap()
        .is_empty());
    let invalid = json!([{"name": "bad", "type": {"ref": "tasks.text"}, "default": true}]);
    project.run(&sugar(&invalid.to_string()), 1)?;
    assert_eq!(project.read(QUERIES)?, source);
    let mut changed = input.clone();
    changed[0]["default"] = json!("changed");
    let changed_plan = project.request(json!([operation(&changed)]), &[], 0)?;
    assert!(has_change(&changed_plan, "field.default-changed"));
    project.request(
        json!([declaration]),
        &["--apply", "--idempotency-key", "query-input-declare"],
        0,
    )?;
    project.run(&["validate"], 0)?;

    let annotated = project.read(QUERIES)?
        .replacen("        type: \"tasks.text\"", "        type: \"tasks.text\" # keep type note", 1)
        .replacen("        default: \"tasks.text\"", "        default: \"tasks.text\"\r\n        description: 'old description' # keep description note", 1);
    project.write(QUERIES, annotated)?;
    let mut metadata_input = input.clone();
    metadata_input[0]["description"] = json!("can't");
    let metadata_wire = metadata_input.to_string();
    let metadata_args = sugar(&metadata_wire);
    let metadata = project.run(&metadata_args, 0)?;
    assert_eq!(metadata["semanticDiff"]["equal"], true);
    let apply_metadata = [
        metadata_args.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "query-input-description",
            "--expect-plan",
            metadata["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    assert_eq!(project.run(&apply_metadata, 0)?["state"], "committed");
    let source = project.read(QUERIES)?;
    assert!(source.contains("description: 'can''t' # keep description note\r\n"));
    assert!(source.contains("type: \"tasks.text\" # keep type note\r\n"));

    let clear = [
        "change",
        "operation-input:set",
        "--operation",
        "tasks.find",
        "--input-json",
        "[]",
        "--apply",
        "--idempotency-key",
        "query-input-clear",
    ];
    let stable = project.read(QUERIES)?;
    project.run(&clear, 3)?;
    assert_eq!(project.read(QUERIES)?, stable);
    let allow = [clear.as_slice(), &["--allow-breaking"]].concat();
    project.run(&allow, 3)?;
    assert_eq!(project.read(QUERIES)?, stable);
    project.breaking_policy()?;
    assert_eq!(
        project.run(
            &[allow.as_slice(), &["--policy", "policy.json"]].concat(),
            0
        )?["state"],
        "committed"
    );
    let cleared = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &cleared["ir"])?;
    assert!(definition(&cleared["ir"], "tasks.find")
        .get("input")
        .is_none());
    assert_eq!(
        definition(&cleared["ir"], "tasks.list")["input"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    project.contracts.validate("model", &json!({
        "schema_version": "0.8.0", "definitions": [{"kind": "query", "id": "tasks.list", "version": 1, "reads": ["tasks.task"], "input": input}]
    }))?;
    assert!(
        !project.path("apps").exists(),
        "signature changes do not execute generation"
    );
    Ok(
        json!({"ok": true, "gate": "change-query-inputs", "calls": project.calls, "schemas": SCHEMAS.len()}),
    )
}
