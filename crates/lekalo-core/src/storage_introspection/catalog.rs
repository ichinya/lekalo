//! Normalized catalog snapshots and comparisons for any runtime-selected SQL dialect.
use super::check::compare_type_pairs;
use super::diagnostic::{diff_invalid, input_invalid};
use crate::diagnostics::DiagnosticSet;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// Maximum JSON input size of each snapshot.
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;

// Serde's default struct visitor also accepts positional arrays. Public
// catalog documents require named JSON objects at every level.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a catalog object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Object<T>, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        deserializer.deserialize_map(Visitor(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(rename = "schemaVersion")]
    version: String,
    dialect: String,
    tables: Vec<Object<Table>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(default, deserialize_with = "present_namespace")]
    namespace: Option<String>,
    name: String,
    columns: Vec<Object<Column>>,
}

// A namespace can be omitted. An explicit JSON null is outside the schema.
fn present_namespace<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Column {
    name: String,
    #[serde(rename = "type")]
    storage_type: String,
    nullable: bool,
}

/// A table name and its optional namespace are independent opaque identifiers.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TableName {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub name: String,
}

/// An admitted snapshot. Identifiers are compared exactly as normalized by
/// the producer. Type spellings remain opaque until the SQL service sees them.
pub struct Catalog {
    dialect: String,
    tables: BTreeMap<TableName, BTreeMap<String, Column>>,
}

/// Read one JSON snapshot, enforcing the document limit before allocating more.
pub fn read(path: &Path) -> Result<Catalog, DiagnosticSet> {
    let file = std::fs::File::open(path).map_err(|_| input_invalid("catalog-unreadable"))?;
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| input_invalid("catalog-unreadable"))?;
    parse(&bytes)
}

/// Decode one closed document, checking limits and uniqueness before indexing.
pub fn parse(bytes: &[u8]) -> Result<Catalog, DiagnosticSet> {
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(input_invalid("catalog-size"));
    }
    let Object(raw): Object<Document> =
        serde_json::from_slice(bytes).map_err(|_| input_invalid("catalog-shape"))?;
    if raw.version != "lekalo/storage-catalog/v1.0.0" {
        return Err(input_invalid("catalog-version"));
    }
    if !crate::runtime::sql::valid_dialect(&raw.dialect) {
        return Err(input_invalid("catalog-dialect"));
    }
    if raw.tables.len() > super::version::MAX_TABLES {
        return Err(input_invalid("catalog-tables"));
    }
    fn identifier(id: &str) -> bool {
        !id.is_empty() && id.chars().count() <= 256
    }
    let mut tables = BTreeMap::new();
    for Object(table) in raw.tables {
        if !identifier(&table.name) || table.namespace.as_deref().is_some_and(|ns| !identifier(ns))
        {
            return Err(input_invalid("catalog-name"));
        }
        if table.columns.len() > super::version::MAX_COLUMNS {
            return Err(input_invalid("catalog-columns"));
        }
        let mut columns = BTreeMap::new();
        for Object(column) in table.columns {
            if !identifier(&column.name) || column.storage_type.chars().count() > 256 {
                return Err(input_invalid("catalog-column"));
            }
            if columns.insert(column.name.clone(), column).is_some() {
                return Err(input_invalid("catalog-duplicate-column"));
            }
        }
        let key = TableName {
            namespace: table.namespace,
            name: table.name,
        };
        if tables.insert(key, columns).is_some() {
            return Err(input_invalid("catalog-duplicate-table"));
        }
    }
    Ok(Catalog {
        dialect: raw.dialect,
        tables,
    })
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    MissingTable,
    ExtraTable,
    MissingColumn,
    ExtraColumn,
    TypeMismatch,
    NullabilityMismatch,
}

/// Structured coordinates preserve literal dots, slashes, quotes and other
/// characters in SQL identifiers without making the host parse a path.
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Finding {
    pub table: TableName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    pub kind: FindingKind,
}

impl Finding {
    fn new(table: &TableName, column: Option<&str>, kind: FindingKind) -> Self {
        Self {
            table: table.clone(),
            column: column.map(str::to_owned),
            kind,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub equal: bool,
    pub drifts: Vec<Finding>,
}

/// Compare normalized snapshots in one project. The selected component or
/// project SQL service owns type equivalence and receives one ordered batch.
pub fn compare(
    root: &Path,
    component: Option<&str>,
    declared: &Catalog,
    observed: &Catalog,
) -> Result<Report, DiagnosticSet> {
    use FindingKind::*;
    if declared.dialect != observed.dialect {
        return Err(diff_invalid("catalog-dialect-mismatch"));
    }
    if !root.is_dir() {
        return Err(diff_invalid("project-unreadable"));
    }
    let mut drifts = Vec::new();
    let mut coords = Vec::new();
    let mut types = Vec::new();
    for (table, columns) in &declared.tables {
        let Some(actual) = observed.tables.get(table) else {
            drifts.push(Finding::new(table, None, MissingTable));
            continue;
        };
        for (name, column) in columns {
            let Some(other) = actual.get(name) else {
                drifts.push(Finding::new(table, Some(name), MissingColumn));
                continue;
            };
            coords.push((table, name));
            types.push((column.storage_type.as_str(), other.storage_type.as_str()));
            if column.nullable != other.nullable {
                drifts.push(Finding::new(table, Some(name), NullabilityMismatch));
            }
        }
        for name in actual.keys().filter(|name| !columns.contains_key(*name)) {
            drifts.push(Finding::new(table, Some(name), ExtraColumn));
        }
    }
    for table in observed
        .tables
        .keys()
        .filter(|table| !declared.tables.contains_key(*table))
    {
        drifts.push(Finding::new(table, None, ExtraTable));
    }
    let equal = compare_type_pairs(root, component, &declared.dialect, &types, false)?;
    for ((table, name), same_type) in coords.into_iter().zip(equal) {
        if !same_type {
            drifts.push(Finding::new(table, Some(name), TypeMismatch));
        }
    }
    drifts.sort_unstable();
    Ok(Report {
        equal: drifts.is_empty(),
        drifts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_tables(tables: serde_json::Value) -> Result<Catalog, DiagnosticSet> {
        let doc = json!({"schemaVersion":"lekalo/storage-catalog/v1.0.0","dialect":"vendor-x.3","tables":tables});
        parse(&serde_json::to_vec(&doc).unwrap())
    }

    #[test]
    fn qualified_coordinates_and_type_spellings_are_opaque() {
        let col = json!({"name":"a/b","type":"🔷".repeat(256),"nullable":true});
        let a = json!({"namespace":"a.b","name":"C","columns":[col]});
        let b = json!({"namespace":"a","name":"b.C","columns":[{"name":"a/b","type":"","nullable":false}]});
        let c = json!({"name":"a.b.C","columns":[]});
        assert_eq!(parse_tables(json!([a, b, c])).unwrap().tables.len(), 3);
    }

    #[test]
    fn malformed_or_ambiguous_documents_are_rejected() {
        let col = json!({"name":"x","type":"", "nullable":true});
        let table = json!({"name":"t","columns":[col]});
        assert!(parse_tables(json!([table, table])).is_err());
        assert!(parse_tables(json!([{"name":"t","columns":[col,col]}])).is_err());
        assert!(parse_tables(json!([{"name":"t","namespace":null,"columns":[]}])).is_err());
        assert!(parse_tables(
            json!([{"name":"t","columns":[{"name":"x","type":"é".repeat(257),"nullable":true}]}])
        )
        .is_err());
        assert!(parse(br#"{"schemaVersion":"lekalo/storage-catalog/v1.0.0","dialect":"a","dialect":"b","tables":[]}"#).is_err());
        assert!(parse(br#"["lekalo/storage-catalog/v1.0.0","a",[]]"#).is_err());
        assert!(parse_tables(json!([{"name":"t","columns":[["x","",true]]}])).is_err());
        assert!(parse(&vec![b' '; MAX_DOCUMENT_BYTES + 1]).is_err());
    }
}
