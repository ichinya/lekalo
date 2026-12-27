use super::{emit, exact, read_json_at, result, same, Suite, BASE, CURRENT, MODULE, PROJECT};
use crate::structure_contract_test::link_dir;
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[path = "model_contract_privacy.rs"]
mod privacy;

const ENTITIES: &str = "lekalo/modules/planner/entities.yaml";
const QUERIES: &str = "lekalo/modules/planner/queries.yaml";
const COMMANDS: &str = "lekalo/modules/planner/commands.yaml";
const BINDINGS: &str = "lekalo/modules/planner/bindings.yaml";
const HOSTILE_KINDS: &[&str] = &["constructor", "toString", "__proto__"];
const KIND_DIAGNOSTIC: &[&str] = &[
    "model.constraint",
    "lekalo/modules/planner/entities.yaml[0]",
    "kind:string",
];

pub(super) struct Counts {
    pub mutations: usize,
    pub unicode: usize,
    pub hostile: usize,
    pub read_failures: usize,
    pub physical: usize,
    pub duplicates: usize,
    pub unknown: usize,
}

fn array(value: &mut Value) -> &mut Vec<Value> {
    value.as_array_mut().expect("Model fixture array")
}

fn duplicate(value: &mut Value) {
    let rows = array(value);
    rows.push(rows[0].clone());
}

fn remove(value: &mut Value, key: &str) {
    value
        .as_object_mut()
        .expect("Model fixture object")
        .remove(key);
}

fn definition<'a>(value: &'a mut Value, id: &str) -> &'a mut Value {
    array(&mut value["definitions"])
        .iter_mut()
        .find(|row| row["id"] == id)
        .expect("Model fixture definition")
}

fn fields<'a>(value: &'a mut Value, name: &str) -> &'a mut Value {
    array(&mut value["fields"])
        .iter_mut()
        .find(|row| row["name"] == name)
        .expect("Model fixture field")
}

fn depth(id: &str) -> Value {
    json!({"optional":{"list":{"optional":{"list":{"ref":id}}}}})
}

type Mutation = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    fn(&mut Value),
);

fn shape(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    let cases: &[Mutation] = &[
        (
            "unknown-definition-field",
            ENTITIES,
            "model.field-unknown",
            true,
            |doc| doc["definitions"][0]["unexpected"] = json!(true),
        ),
        ("missing-id", ENTITIES, "model.field-missing", true, |doc| {
            remove(&mut doc["definitions"][0], "id")
        }),
        (
            "missing-kind",
            ENTITIES,
            "model.field-missing",
            true,
            |doc| remove(&mut doc["definitions"][0], "kind"),
        ),
        (
            "missing-version",
            ENTITIES,
            "model.field-missing",
            true,
            |doc| remove(&mut doc["definitions"][0], "version"),
        ),
        ("invalid-base", ENTITIES, "model.constraint", true, |doc| {
            doc["definitions"][0]["base"] = json!("bytes")
        }),
        (
            "type-depth-five",
            ENTITIES,
            "model.type-expression",
            true,
            |doc| doc["definitions"][5]["fields"][0]["type"] = depth("planner.due_date"),
        ),
        (
            "duplicate-field",
            ENTITIES,
            "model.constraint",
            false,
            |doc| duplicate(&mut doc["definitions"][5]["fields"]),
        ),
        (
            "effect-emits-shape",
            COMMANDS,
            "model.constraint",
            true,
            |doc| doc["definitions"][0]["emits"] = json!("planner.task_created"),
        ),
        (
            "effect-emits-duplicate",
            COMMANDS,
            "model.constraint",
            true,
            |doc| duplicate(&mut doc["definitions"][0]["emits"]),
        ),
        ("project-empty", PROJECT, "model.shape", true, |doc| {
            doc["definitions"] = json!([])
        }),
        (
            "project-two-definitions",
            PROJECT,
            "model.shape",
            true,
            |doc| duplicate(&mut doc["definitions"]),
        ),
        (
            "document-field",
            QUERIES,
            "model.field-unknown",
            true,
            |doc| doc["extra"] = json!(true),
        ),
        (
            "target-required",
            BINDINGS,
            "model.field-missing",
            true,
            |doc| remove(&mut doc["definitions"][1], "target"),
        ),
        ("endpoint-path", BINDINGS, "model.constraint", true, |doc| {
            doc["definitions"][0]["path"] = json!("tasks/focus")
        }),
        (
            "query-reads-empty",
            QUERIES,
            "model.constraint",
            true,
            |doc| doc["definitions"][0]["reads"] = json!([]),
        ),
        (
            "type-two-wrappers",
            QUERIES,
            "model.type-expression",
            true,
            |doc| {
                doc["definitions"][0]["returns"] =
                    json!({"ref":"planner.task","list":{"ref":"planner.task"}})
            },
        ),
        (
            "type-recursion-self",
            ENTITIES,
            "model.type-recursion",
            false,
            |doc| {
                fields(definition(doc, "planner.task"), "due")["type"] =
                    json!({"ref":"planner.task"});
            },
        ),
        (
            "type-recursion-mutual",
            ENTITIES,
            "model.type-recursion",
            false,
            |doc| {
                fields(definition(doc, "planner.task"), "due")["type"] =
                    json!({"ref":"planner.due_window"});
                fields(definition(doc, "planner.due_window"), "from")["type"] =
                    json!({"ref":"planner.task"});
            },
        ),
        (
            "enum-value-duplicate-semantic",
            ENTITIES,
            "model.constraint",
            false,
            |doc| {
                let entries = array(&mut definition(doc, "planner.task_state")["values"]);
                let repeated = entries[0]["value"].clone();
                entries.push(json!({"value":repeated,"description":"Duplicate semantic value"}));
            },
        ),
    ];
    for (name, logical, reason, schema_invalid, edit) in cases {
        let project = suite.fixture(BASE, name)?;
        let mut document = read_json_at(&project, logical)?;
        edit(&mut document);
        emit(&project.join(logical), &document)?;
        result(&suite.check(&project)?, "invalid", Some(reason))?;
        suite.schema(logical, &document, !schema_invalid)?;
        counts.mutations += 1;
    }

    for source in [BASE, CURRENT] {
        for kind in HOSTILE_KINDS {
            let project = suite.fixture(
                source,
                &format!("hostile-{}-{kind}", source.replace('/', "-")),
            )?;
            let mut document = read_json_at(&project, ENTITIES)?;
            document["definitions"][0]["kind"] = json!(kind);
            emit(&project.join(ENTITIES), &document)?;
            let first = suite.check(&project)?;
            exact(&first, "invalid", KIND_DIAGNOSTIC)?;
            if source == BASE {
                same(first, suite.check(&project)?);
                suite.schema(ENTITIES, &document, false)?;
            }
            counts.hostile += 1;
            counts.mutations += 1;
        }
    }

    for (ordinal, (source, unit, length, accepted)) in [
        (BASE, "x", 2001, false),
        (BASE, "😀", 2001, false),
        (BASE, "x", 2000, true),
        (BASE, "😀", 2000, true),
        (CURRENT, "😀", 2000, true),
        (CURRENT, "😀", 2001, false),
    ]
    .into_iter()
    .enumerate()
    {
        let project = suite.fixture(source, &format!("unicode-{ordinal}"))?;
        let mut document = read_json_at(&project, PROJECT)?;
        document["definitions"][0]["description"] = json!(unit.repeat(length));
        emit(&project.join(PROJECT), &document)?;
        result(
            &suite.check(&project)?,
            if accepted { "valid" } else { "invalid" },
            (!accepted).then_some("model.constraint"),
        )?;
        suite.schema(PROJECT, &document, accepted)?;
        counts.unicode += 1;
        counts.mutations += usize::from(!accepted);
    }
    let project = suite.fixture(CURRENT, "type-depth-current")?;
    let mut document = read_json_at(&project, ENTITIES)?;
    definition(&mut document, "planner.task")["fields"][0]["type"] = depth("planner.text");
    emit(&project.join(ENTITIES), &document)?;
    result(
        &suite.check(&project)?,
        "invalid",
        Some("model.type-expression"),
    )?;
    suite.schema(ENTITIES, &document, false)?;
    counts.mutations += 1;
    Ok(())
}

fn precedence(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    let project = suite.fixture(CURRENT, "reason-precedence")?;
    let mut module = read_json_at(&project, &format!("{MODULE}/module.yaml"))?;
    module["schema_version"] = json!("0.2.15");
    emit(&project.join(MODULE).join("module.yaml"), &module)?;
    let mut entities = read_json_at(&project, ENTITIES)?;
    duplicate(&mut entities["definitions"]);
    emit(&project.join(ENTITIES), &entities)?;
    let first = suite.check(&project)?;
    result(&first, "invalid", Some("model.schema-version"))?;
    same(first, suite.check(&project)?);
    counts.mutations += 1;

    let path = "tests/fixtures/model-v1/invalid-alias-ambiguous";
    let reordered = suite.fixture(path, "registry-source-order")?;
    let mut document = read_json_at(&reordered, PROJECT)?;
    array(&mut document["definitions"][0]["id_registry"]["rename_history"]).reverse();
    emit(&reordered.join(PROJECT), &document)?;
    let first = suite.simple(&["--project", path])?;
    result(&first, "invalid", Some("semantic-id.alias-ambiguous"))?;
    same(first, suite.check(&reordered)?);
    Ok(())
}

fn reads(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    let optional = suite.fixture(BASE, "missing-optional")?;
    fs::remove_file(optional.join(QUERIES))?;
    result(&suite.check(&optional)?, "valid", None)?;
    let required = suite.fixture(BASE, "missing-required")?;
    let module = format!("{MODULE}/module.yaml");
    fs::remove_file(required.join(&module))?;
    exact(
        &suite.check(&required)?,
        "invalid",
        &[
            "model.structure-invalid",
            "structure.document-missing",
            &module,
        ],
    )?;
    let directory = suite.fixture(BASE, "present-directory")?;
    fs::remove_file(directory.join(QUERIES))?;
    fs::create_dir(directory.join(QUERIES))?;
    exact(
        &suite.check(&directory)?,
        "denied",
        &[
            "model.structure-denied",
            "structure.module-subdirectory",
            QUERIES,
        ],
    )?;
    counts.read_failures += 3;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let locked = suite.fixture(BASE, "locked-existing-file")?;
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(locked.join(QUERIES))?;
        result(&suite.check(&locked)?, "invalid", Some("model.scan-failed"))?;
        drop(holder);
        counts.read_failures += 1;
    }
    Ok(())
}

fn denial(
    suite: &mut Suite<'_>,
    project: &Path,
    reason: &str,
    path: &str,
    repeat: bool,
) -> Result<()> {
    let first = suite.check(project)?;
    exact(&first, "denied", &["model.structure-denied", reason, path])?;
    if repeat {
        same(first, suite.check(project)?);
    }
    Ok(())
}

fn physical(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    let outside = suite.fixture(BASE, "outside-root")?;
    let linked = suite.scratch.path().join("root-link");
    fs::create_dir(&linked)?;
    link_dir(&outside.join("lekalo"), &linked.join("lekalo"))?;
    denial(suite, &linked, "structure.path-link", "lekalo", true)?;

    let module = suite.fixture(BASE, "module-link")?;
    fs::remove_dir_all(module.join(MODULE))?;
    link_dir(&outside.join(MODULE), &module.join(MODULE))?;
    denial(suite, &module, "structure.path-link", MODULE, true)?;

    let target = suite.scratch.path().join("outside-marker");
    fs::create_dir(&target)?;
    for (label, logical) in [
        ("file-link", ENTITIES),
        ("target-link", "lekalo/targets/node-typescript.yaml"),
    ] {
        let linked = suite.fixture(BASE, label)?;
        let file = linked.join(logical);
        fs::remove_file(&file)?;
        link_dir(&target, &file)?;
        denial(suite, &linked, "structure.path-link", logical, true)?;
    }
    counts.physical += 4;

    #[cfg(unix)]
    {
        let project = suite.fixture(BASE, "special-entry")?;
        let cwd = std::env::current_dir()?;
        // A filesystem socket is an actual special entry. Bind to a short
        // filename so a long temporary base never truncates the socket path.
        std::env::set_current_dir(project.join(MODULE))?;
        let socket = std::os::unix::net::UnixListener::bind("special-entry");
        std::env::set_current_dir(cwd)?;
        let socket = socket?;
        denial(
            suite,
            &project,
            "structure.path-special",
            &format!("{MODULE}/special-entry"),
            true,
        )?;
        drop(socket);
        counts.physical += 1;
    }

    let outside = suite.fixture(CURRENT, "outside-current")?;
    let linked = suite.scratch.path().join("current-root-link");
    fs::create_dir(&linked)?;
    link_dir(&outside.join("lekalo"), &linked.join("lekalo"))?;
    denial(suite, &linked, "structure.path-link", "lekalo", false)?;
    counts.physical += 1;
    Ok(())
}

pub(super) fn verify(suite: &mut Suite<'_>) -> Result<Counts> {
    let mut counts = Counts {
        mutations: 0,
        unicode: 0,
        hostile: 0,
        read_failures: 0,
        physical: 0,
        duplicates: 0,
        unknown: 0,
    };
    shape(suite, &mut counts)?;
    precedence(suite, &mut counts)?;
    reads(suite, &mut counts)?;
    physical(suite, &mut counts)?;
    privacy::duplicates(suite, &mut counts)?;
    privacy::unknown_fields(suite, &mut counts)?;
    privacy::taint(suite, &mut counts)?;
    Ok(counts)
}
