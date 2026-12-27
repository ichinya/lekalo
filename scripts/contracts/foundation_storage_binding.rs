use lekalo_contract_gates::{read_json_at, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const SCHEMA: &str = "tests/fixtures/storage-mysql/drizzle/schema.ts";
const BINDING: &str = "tests/fixtures/storage-mysql/drizzle/binding.expect.json";
const DERIVED: &str = "tests/fixtures/storage-projection/derived/mysql.json";
const PROJECTION: &str = "tests/fixtures/storage-projection/valid/planner-storage.json";

fn refuse(reason: &str, detail: impl Into<Value>) -> Result<Value> {
    Err(serde_json::to_string_pretty(
        &json!({"ok": false, "reason": reason, "detail": detail.into()}),
    )?
    .into())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    for relative in [SCHEMA, BINDING, DERIVED, PROJECTION] {
        if !root.join(relative).exists() {
            return refuse("fixture-missing", relative);
        }
    }

    let schema = fs::read_to_string(root.join(SCHEMA))?;
    if !schema.contains("drizzle-orm/mysql-core") {
        return refuse("fixture-import", "mysql-core");
    }
    for table in ["task", "tag", "task_tag", "focus_session", "comment"] {
        if !schema.contains(&format!("\"{table}\"")) {
            return refuse("fixture-table", table);
        }
    }

    let binding = read_json_at(root, BINDING)?;
    if binding["binding"]["namespace"] != "mysql" {
        return refuse("binding-namespace", binding["binding"]["namespace"].clone());
    }
    if binding["binding"]["adapter"] != "drizzle" {
        return refuse("binding-adapter", binding["binding"]["adapter"].clone());
    }

    let derived = read_json_at(root, DERIVED)?;
    let derived_tables = derived["tables"]
        .as_array()
        .ok_or("missing derived tables")?;
    let joins = derived["joins"].as_array().ok_or("missing derived joins")?;
    let tables = binding["expectations"]["tables"]
        .as_object()
        .ok_or("missing table expectations")?;
    if tables.is_empty() {
        return refuse("binding-empty", "no table expectations");
    }
    for (name, expectation) in tables {
        let table = derived_tables
            .iter()
            .rev()
            .find(|table| table["table"] == name.as_str());
        let join = joins
            .iter()
            .rev()
            .find(|join| join["table"] == name.as_str());
        let Some(relation) = table.or(join) else {
            return refuse("binding-table-unknown", name.as_str());
        };
        let columns = relation["columns"]
            .as_array()
            .ok_or("missing derived columns")?;
        for (column_name, expected) in expectation["columns"]
            .as_object()
            .ok_or("missing column expectations")?
        {
            let Some(column) = columns
                .iter()
                .find(|entry| entry["name"] == column_name.as_str())
            else {
                return refuse("binding-column-unknown", format!("{name}.{column_name}"));
            };
            if column["type"] != expected["storageType"] {
                return refuse(
                    "binding-type-mismatch",
                    json!({
                        "column": format!("{name}.{column_name}"), "derived": column["type"], "expected": expected["storageType"],
                    }),
                );
            }
            let nullable = expected
                .get("nullable")
                .filter(|value| !value.is_null())
                .unwrap_or(&Value::Bool(true));
            if &column["nullable"] != nullable {
                return refuse(
                    "binding-nullability-mismatch",
                    format!("{name}.{column_name}"),
                );
            }
        }
        if let (Some(indexes), Some(table)) = (expectation["indexes"].as_array(), table) {
            let actual = table["indexes"]
                .as_array()
                .ok_or("missing derived indexes")?;
            for expected in indexes {
                if !actual.iter().any(|index| {
                    index["name"] == expected["name"] && index["columns"] == expected["columns"]
                }) {
                    let name_index = expected["name"].as_str().unwrap_or("undefined");
                    return refuse("binding-index-mismatch", format!("{name}:{name_index}"));
                }
            }
        }
    }

    let divergences = &binding["expectations"]["dialectDivergences"];
    for field in ["serial", "json", "uuid"] {
        if divergences[field]
            .as_str()
            .is_none_or(|value| value.encode_utf16().count() < 8)
        {
            return refuse("divergence-missing", field);
        }
    }
    let valid = read_json_at(root, PROJECTION)?;
    let Some(projection) = valid["projections"]
        .as_array()
        .ok_or("missing projections")?
        .iter()
        .find(|projection| projection["namespace"] == "mysql")
    else {
        return refuse("projection-missing", "mysql");
    };
    for table in projection["tables"]
        .as_array()
        .ok_or("missing projection tables")?
    {
        let columns = ["technicalColumns", "generatedColumns"]
            .into_iter()
            .flat_map(|key| table[key].as_array().into_iter().flatten());
        if columns
            .chain(std::iter::once(&table["tenantKey"]))
            .any(|column| column["type"] == "uuid")
        {
            return refuse("mysql-uuid-leak", "uuid must stay mariadb-only");
        }
    }
    Ok(json!({
        "bindingTables": tables.len(),
        "divergences": divergences.as_object().unwrap().len(),
        "ok": true,
    }))
}
