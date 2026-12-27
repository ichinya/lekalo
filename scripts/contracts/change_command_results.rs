use crate::harness::{definition, has_change, Project, Result};
use crate::{DECLARATIONS, ENTITIES};
use serde_json::{json, Value};

const SCHEMAS: &[&str] = &[
    "model",
    "ir",
    "graph",
    "inspect",
    "change-request",
    "change-plan",
    "change-receipt",
    "legacy-model",
];
const COMMANDS: &str = "lekalo/modules/tasks/commands.yaml";

pub fn run() -> Result<Value> {
    let mut project = Project::field_vertical(SCHEMAS, true)?;
    project.write(COMMANDS, "schema_version: \"0.2.16\"\r\ndefinitions:\r\n  - id: tasks.complete\r\n    kind: command\r\n    version: 1 # keep command note")?;
    let args = [
        "change",
        "operation-output:set",
        "--operation",
        "tasks.complete",
        "--type",
        "tasks.text?",
    ];
    let declaration = json!({"operation":"definition:add","kind":"command","module":"tasks",
        "definition":{"name":"create","returns":{"ref":"tasks.task"}}});
    let legacy = project.read(COMMANDS)?;
    project.run(&args, 4)?;
    project.request(json!([declaration]), &[], 4)?;
    assert_eq!(project.read(COMMANDS)?, legacy);

    project.promote_with_crlf(&[DECLARATIONS, &[COMMANDS]].concat())?;
    let before = project.read(COMMANDS)?;
    let untouched = project.read(ENTITIES)?;
    project.breaking_policy()?;
    let review = ["--allow-breaking", "--policy", "policy.json"];
    let approved = [&args[..], &review].concat();
    let plan = project.run(&approved, 0)?;
    assert!(has_change(&plan, "signature.output-changed"));
    assert_eq!(project.read(COMMANDS)?, before);
    assert!(
        !project.path(".lekalo").exists(),
        "preview cannot create runtime state"
    );
    let explicit = project.request(
        json!([{"operation":"operation-output:set","operationTarget":"tasks.complete",
        "type":{"optional":{"ref":"tasks.text"}}}]),
        &review,
        0,
    )?;
    assert_eq!(explicit["planId"], plan["planId"]);
    let apply = [
        &approved[..],
        &[
            "--apply",
            "--idempotency-key",
            "command-result-first",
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
    assert!(source.contains("# keep command note\r\n    returns:"));
    assert!(!source.ends_with('\n'));
    assert!(!source.replace("\r\n", "").contains('\n'));

    let ir = project.run(&["load", "--ir"], 0)?;
    project.contracts.validate("ir", &ir["ir"])?;
    assert_eq!(
        definition(&ir["ir"], "tasks.complete")["returns"],
        json!({"optional":{"ref":"tasks.text"}})
    );
    let graph = project.run(&["graph", "export"], 0)?;
    project.contracts.validate("graph", &graph["graph"])?;
    assert!(graph["graph"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|edge| {
            edge["from"].as_str().unwrap().ends_with(":tasks.complete")
                && edge["to"].as_str().unwrap().ends_with(":tasks.text")
                && edge["relation"] == "returns"
                && edge["provenance"]["referenceRole"] == "command-returns"
        }));
    let inspect = project.run(&["inspect", "tasks.complete"], 0)?;
    project.contracts.validate("inspect", &inspect["inspect"])?;
    assert!(inspect["inspect"]["contract"]["output"]
        .to_string()
        .contains("tasks.text"));
    assert!(project.run(&approved, 0)?["fileEdits"]
        .as_array()
        .unwrap()
        .is_empty());
    project.run(
        &[
            "change",
            "operation-output:set",
            "--operation",
            "tasks.complete",
            "--type",
            "tasks.missing",
        ],
        1,
    )?;
    assert_eq!(project.read(COMMANDS)?, source);
    project.request(
        json!([declaration]),
        &["--apply", "--idempotency-key", "command-result-declare"],
        0,
    )?;
    project.run(&["validate"], 0)?;

    let mut authored = json!({"schema_version":"0.8.0","definitions":[{"kind":"command","id":"tasks.complete",
        "version":1,"returns":{"optional":{"ref":"tasks.text"}}}]});
    project.contracts.validate("model", &authored)?;
    authored["schema_version"] = json!("0.2.16");
    project.contracts.rejects("legacy-model", &authored);
    assert!(
        !project.path("apps").exists(),
        "signature changes do not execute generation"
    );
    Ok(
        json!({"ok":true,"gate":"change-command-results","calls":project.calls,"schemas":SCHEMAS.len()-1}),
    )
}
