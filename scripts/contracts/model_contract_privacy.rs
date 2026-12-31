use super::{array, Counts, ENTITIES};
use crate::model_contract_test::{
    emit, exact, read_json_at, result, same, Suite, CURRENT, MODULE, PROJECT,
};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Output;

const PAYLOAD: &str = "SECRET_SOURCE_PAYLOAD";
const UNKNOWN: &str = "model.field-unknown";
const FIELD: &str = "field:unknown";
const DOC: &str = "lekalo/modules/planner/entities.yaml[0]";

fn safe_output(
    output: &Output,
    suite: &Suite<'_>,
    project: &Path,
    forbidden: &[String],
) -> Result<()> {
    let streams = [&output.stdout[..], &output.stderr[..]].concat();
    let text = std::str::from_utf8(&streams)?;
    for path in [suite.repo, suite.scratch.path(), project] {
        let path = path.to_string_lossy();
        assert!(
            !text.contains(path.as_ref())
                && !text.contains(&path.replace('\\', "/"))
                && !text.contains(&path.replace('/', "\\")),
            "Model diagnostic exposed a physical fixture path"
        );
    }
    for value in forbidden {
        let encoded = serde_json::to_string(value)?;
        assert!(
            !text.contains(value) && !text.contains(encoded.trim_matches('"')),
            "Model diagnostic exposed unvalidated fixture data"
        );
    }
    assert!(
        !text.contains(PAYLOAD)
            && !text.contains("TypeError")
            && !text.contains("ReferenceError")
            && !text.contains("\n    at ")
    );
    Ok(())
}

pub(super) fn duplicates(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    const KIND: &str = "\"kind\":\"scalar\",\"version\"";
    let cases = [
        (
            "top-level-document",
            CURRENT,
            PROJECT,
            "\"schema_version\":\"0.2.16\",\"definitions\"",
            "\"schema_version\":\"0.2.16\",\"schema_version\":\"0.2.16\",\"definitions\"",
        ),
        (
            "definition-first-hostile-kind",
            CURRENT,
            ENTITIES,
            KIND,
            "\"kind\":\"constructor\",\"kind\":\"scalar\",\"version\"",
        ),
        (
            "definition-last-hostile-kind",
            CURRENT,
            ENTITIES,
            KIND,
            "\"kind\":\"scalar\",\"kind\":\"constructor\",\"version\"",
        ),
        (
            "escaped-duplicate-key",
            CURRENT,
            ENTITIES,
            KIND,
            "\"k\\u0069nd\":\"constructor\",\"kind\":\"scalar\",\"version\"",
        ),
        (
            "nested-field-object",
            CURRENT,
            ENTITIES,
            "{\"name\":\"from\",\"type\"",
            "{\"name\":\"from\",\"name\":\"from\",\"type\"",
        ),
        (
            "nested-type-object",
            CURRENT,
            ENTITIES,
            "{\"ref\":\"planner.due_date\"}",
            "{\"ref\":\"planner.due_date\",\"ref\":\"planner.due_date\"}",
        ),
        (
            "nested-enum-object",
            CURRENT,
            ENTITIES,
            "{\"value\":\"backlog\",\"description\"",
            "{\"value\":\"backlog\",\"value\":\"backlog\",\"description\"",
        ),
        (
            "registry-object",
            "tests/fixtures/model-v1/valid-rename-chain",
            PROJECT,
            "\"rename_history\": [",
            "\"rename_history\": [],\"rename_history\": [",
        ),
        (
            "rename-entry-object",
            "tests/fixtures/model-v1/valid-rename-chain",
            PROJECT,
            "\"from\": \"planner.legacy_text\",",
            "\"from\": \"planner.legacy_text\",\"from\": \"planner.legacy_text\",",
        ),
        (
            "tombstone-entry-object",
            "tests/fixtures/model-v1/valid-tombstones",
            PROJECT,
            "\"id\": \"planner.deleted_text\",",
            "\"id\": \"planner.deleted_text\",\"id\": \"planner.deleted_text\",",
        ),
        (
            "whitespace-crlf",
            CURRENT,
            ENTITIES,
            KIND,
            "\"kind\" : \"scalar\" ,\r\n\t\"kind\" : \"scalar\" ,\r\n\t\"version\"",
        ),
    ];
    for (name, source, logical, needle, replacement) in cases {
        let project = suite.fixture(source, name)?;
        let path = project.join(logical);
        let text = fs::read_to_string(&path)?;
        assert!(
            text.contains(needle),
            "no duplicate-member vector for {name}"
        );
        fs::write(path, text.replacen(needle, replacement, 1))?;
        let output = suite.check(&project)?;
        exact(&output, "invalid", &["model.document-parse", logical])?;
        safe_output(&output, suite, &project, &[])?;
        counts.duplicates += 1;
    }
    let positive = suite.fixture(CURRENT, "duplicate-positive-control")?;
    let mut document = read_json_at(&positive, PROJECT)?;
    document["definitions"][0]["description"] =
        json!("literal {\"kind\":\"constructor\",\"kind\":\"scalar\"} in a string");
    emit(&positive.join(PROJECT), &document)?;
    result(&suite.check(&positive)?, "valid", None)?;
    counts.duplicates += 1;
    Ok(())
}

fn hostile_inputs(unicode: &str) -> Vec<String> {
    let mut inputs: Vec<_> = [
        "/tmp/secret-source.txt",
        "/etc/passwd",
        "C:\\secret\\raw-source.txt",
        "\\\\server\\share\\secret.txt",
        "file:///etc/passwd",
        "..\\..\\secret-token",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    inputs.extend([
        "a".repeat(10_000),
        "control-\0-\u{1}-\u{1f}".to_owned(),
        unicode.to_owned(),
        "SOURCE_PAYLOAD_CANARY_TOKEN".to_owned(),
    ]);
    inputs
}

fn first_kind<'a>(document: &'a mut Value, kind: &str) -> &'a mut Value {
    array(&mut document["definitions"])
        .iter_mut()
        .find(|row| row["kind"] == kind)
        .expect("Model fixture kind")
}

pub(super) fn unknown_fields(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    for (index, hostile) in hostile_inputs("секрет🚫-unicode").into_iter().enumerate() {
        let project = suite.fixture(CURRENT, &format!("unknown-{index}"))?;
        let mut document = read_json_at(&project, ENTITIES)?;
        document["definitions"][0][&hostile] = json!(PAYLOAD);
        emit(&project.join(ENTITIES), &document)?;
        let output = suite.check(&project)?;
        exact(&output, "invalid", &[UNKNOWN, DOC, FIELD])?;
        safe_output(&output, suite, &project, &[hostile])?;
        counts.unknown += 1;
    }

    let inputs = hostile_inputs("unicode-Привет-🚨");
    for (kind, list, key, location) in [
        (
            "entity",
            "fields",
            "name",
            "lekalo/modules/planner/entities.yaml[13]/fields[0]",
        ),
        (
            "enum",
            "values",
            "value",
            "lekalo/modules/planner/entities.yaml[11]/values[0]",
        ),
    ] {
        for (index, hostile) in inputs.iter().enumerate() {
            let project = suite.fixture(CURRENT, &format!("nested-{kind}-{index}"))?;
            let mut document = read_json_at(&project, ENTITIES)?;
            let nested = &mut first_kind(&mut document, kind)[list][0];
            nested[key] = json!(hostile);
            nested[hostile] = json!(PAYLOAD);
            emit(&project.join(ENTITIES), &document)?;
            let output = suite.check(&project)?;
            exact(&output, "invalid", &[UNKNOWN, location, FIELD])?;
            safe_output(&output, suite, &project, &inputs)?;
            if index == 0 {
                same(output, suite.check(&project)?);
            }
            counts.unknown += 1;
        }
    }
    Ok(())
}

type Taint = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
    fn(&mut Value, &str),
);

pub(super) fn taint(suite: &mut Suite<'_>, counts: &mut Counts) -> Result<()> {
    let inputs = hostile_inputs("unicode-Привет-🚨");
    let cases: &[Taint] = &[
        (
            "unsupported-schema-version",
            CURRENT,
            PROJECT,
            &[
                "model.schema-version",
                "lekalo/project.yaml",
                "value:string",
            ],
            |doc, hostile| doc["schema_version"] = json!(hostile),
        ),
        (
            "unknown-definition-kind",
            CURRENT,
            ENTITIES,
            &["model.constraint", DOC, "kind:string"],
            |doc, hostile| doc["definitions"][0]["kind"] = json!(hostile),
        ),
        (
            "unknown-type-wrapper",
            CURRENT,
            ENTITIES,
            &[
                "model.type-expression",
                "lekalo/modules/planner/entities.yaml[13]/fields:task_id",
                "wrapper:unknown",
            ],
            |doc, hostile| {
                first_kind(doc, "entity")["fields"][0]["type"] =
                    json!({(hostile):{"ref":"planner.task_id"}});
            },
        ),
        (
            "enum-visibility",
            CURRENT,
            ENTITIES,
            &["model.constraint", DOC, "value:string"],
            |doc, hostile| doc["definitions"][0]["visibility"] = json!(hostile),
        ),
        (
            "enum-portability",
            CURRENT,
            ENTITIES,
            &["model.constraint", DOC, "value:string"],
            |doc, hostile| doc["definitions"][0]["portability"] = json!(hostile),
        ),
        (
            "enum-scalar-base",
            CURRENT,
            ENTITIES,
            &["model.constraint", DOC, "value:string"],
            |doc, hostile| doc["definitions"][0]["base"] = json!(hostile),
        ),
        (
            "enum-tombstone-reason",
            "tests/fixtures/model-v1/valid-tombstones",
            PROJECT,
            &[
                "model.constraint",
                "lekalo/project.yaml[0]/id_registry/tombstones[0]",
                "value:string",
            ],
            |doc, hostile| {
                doc["definitions"][0]["id_registry"]["tombstones"][0]["reason"] = json!(hostile);
            },
        ),
        (
            "enum-policy-decision",
            CURRENT,
            "lekalo/modules/planner/policies.yaml",
            &[
                "model.constraint",
                "lekalo/modules/planner/policies.yaml[0]",
                "value:string",
            ],
            |doc, hostile| doc["definitions"][0]["decision"] = json!(hostile),
        ),
        (
            "enum-effect-operation",
            CURRENT,
            "lekalo/modules/planner/commands.yaml",
            &[
                "model.constraint",
                "lekalo/modules/planner/commands.yaml[0]",
                "value:string",
            ],
            |doc, hostile| doc["definitions"][0]["operation"] = json!(hostile),
        ),
        (
            "enum-endpoint-method",
            CURRENT,
            "lekalo/modules/planner/bindings.yaml",
            &[
                "model.constraint",
                "lekalo/modules/planner/bindings.yaml[0]",
                "value:string",
            ],
            |doc, hostile| doc["definitions"][0]["method"] = json!(hostile),
        ),
    ];
    for (name, source, path, reasons, insert) in cases {
        for (index, hostile) in inputs.iter().enumerate() {
            let project = suite.fixture(source, &format!("{name}-{index}"))?;
            let mut document = read_json_at(&project, path)?;
            insert(&mut document, hostile);
            emit(&project.join(path), &document)?;
            let output = suite.check(&project)?;
            exact(&output, "invalid", reasons)?;
            safe_output(&output, suite, &project, &inputs)?;
            if index == 0 {
                same(output, suite.check(&project)?);
            }
            counts.mutations += 1;
        }
    }
    let project = suite.fixture(CURRENT, "diagnostic-positive-control")?;
    let mut document = read_json_at(&project, ENTITIES)?;
    first_kind(&mut document, "value-object")["fields"][0]["name"] = json!("source_file");
    first_kind(&mut document, "enum")["values"][0]["value"] = json!("source_value");
    first_kind(&mut document, "entity")["description"] = json!([0, 2, 4, 8, 9]
        .map(|index| inputs[index].as_str())
        .join("|"));
    emit(&project.join(MODULE).join("entities.yaml"), &document)?;
    let output = suite.check(&project)?;
    result(&output, "valid", None)?;
    safe_output(&output, suite, &project, &inputs)?;
    counts.mutations += 1;
    Ok(())
}
