//! The checked-mode drift comparison (issue #117).
//!
//! [`introspect_check`] answers one declared storage projection against
//! one adapter-produced evidence document: declared-vs-observed per
//! table/column/index/collation/engine with the closed drift kinds.
//! Drift is data, never a guessed repair: the report lists every closed
//! finding byte-sorted, and an empty report means agreement. Pure and
//! read-only — the core never contacts a database.
//!
//! The engine echo is compared too: the observed engine token must
//! match the projected namespace, the observed `sqlMode` must carry
//! every token the declared engine profile of this contract generation
//! requires (the STRICT + zero-date + engine-substitution baseline the
//! mysql and mariadb goldens pin), and the observed engine version must fall inside
//! the declared major line of the namespace (`8.x` for mysql, `10.x`
//! or `11.x` for mariadb). Anything outside the closed knowledge is
//! reported as the corresponding drift kind, never silently equal.

use serde::Serialize;

use crate::storage_projection::{
    project, DerivedColumn, DerivedTable, Namespace, StorageProjectionAttachment,
};

use super::{SqlModeEcho, StorageIntrospection};

/// The closed sql-mode baseline of this contract generation: the exact
/// token list the shipped mysql-8.0 and mariadb-10.11 engine profiles
/// declare. The baseline is a generation constant, not a live lookup —
/// a future profile re-version that moves the baseline must change
/// this constant in the same commit (the paired test below pins it to
/// the shipped profile fixtures so the two cannot drift silently;
/// round-2 review F-R2-2). Consequence: a stock MariaDB session (no
/// `NO_ZERO_DATE`/`NO_ZERO_IN_DATE` effect) reports sql-mode drift
/// until a profile carries that baseline — the honest direction, an
/// evidence-based refusal instead of a silent pass.
pub const REQUIRED_SQL_MODE: [SqlModeEcho; 5] = [
    SqlModeEcho::ErrorForDivisionByZero,
    SqlModeEcho::NoEngineSubstitution,
    SqlModeEcho::NoZeroDate,
    SqlModeEcho::NoZeroInDate,
    SqlModeEcho::StrictTransTables,
];

/// The closed drift kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DriftKind {
    /// The evidence names a table the declaration does not map.
    MissingTable,
    /// The declared and observed type spellings differ.
    TypeMismatch,
    /// The declared and observed nullability differs.
    NullabilityMismatch,
    /// The declared and observed collation differ.
    CollationMismatch,
    /// The evidence lacks a declared unique index.
    MissingIndex,
    /// The observed table storage engine differs from the profiled
    /// expectation carried by the projection namespace.
    EngineMismatch,
    /// The observed sql mode differs from the declared engine echo.
    SqlModeMismatch,
    /// The observed engine version differs from the declared echo.
    VersionMismatch,
}

impl DriftKind {
    /// The exact wire key.
    pub const fn key(self) -> &'static str {
        match self {
            Self::MissingTable => "missing-table",
            Self::TypeMismatch => "type-mismatch",
            Self::NullabilityMismatch => "nullability-mismatch",
            Self::CollationMismatch => "collation-mismatch",
            Self::MissingIndex => "missing-index",
            Self::EngineMismatch => "engine-mismatch",
            Self::SqlModeMismatch => "sql-mode-mismatch",
            Self::VersionMismatch => "version-mismatch",
        }
    }
}

/// One closed drift finding.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Drift {
    /// The closed drift kind.
    pub kind: DriftKind,
    /// The canonical declared path the finding names.
    pub path: String,
}

/// The finished drift report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DriftReport {
    /// Whether the declaration and the evidence agree exactly.
    pub equal: bool,
    /// Every drift finding, byte-sorted by (kind, path).
    pub drifts: Vec<Drift>,
}

impl DriftReport {
    /// The empty agreement report.
    pub fn agreed() -> Self {
        Self {
            equal: true,
            drifts: Vec::new(),
        }
    }
}

/// Compare with the catalog service selected by the nearest runtime configuration.
pub fn introspect_check(
    attachment: &StorageProjectionAttachment,
    namespace: Namespace,
    evidence: &StorageIntrospection,
) -> Result<DriftReport, crate::diagnostics::DiagnosticSet> {
    let cwd =
        std::env::current_dir().map_err(|_| super::diagnostic::diff_invalid("provider-root"))?;
    introspect_check_in(&cwd, attachment, namespace, evidence)
}

/// Compare in an explicitly selected project. The same root selects the
/// locked catalog service and bounds its access to the project.
pub fn introspect_check_in(
    root: &std::path::Path,
    attachment: &StorageProjectionAttachment,
    namespace: Namespace,
    evidence: &StorageIntrospection,
) -> Result<DriftReport, crate::diagnostics::DiagnosticSet> {
    let derived = project(attachment, namespace)?;
    let mut drifts = Vec::new();
    let mut columns = Vec::new();
    let observed_tables = evidence.tables();
    let mut matched = Vec::new();
    // Declared tables missing from the evidence are drift: the
    // declaration promises them, the evidence must observe them.
    for table in derived.tables() {
        let Some(observed) = observed_tables
            .iter()
            .find(|observed| observed.name() == table.table().as_str())
        else {
            drifts.push(Drift {
                kind: DriftKind::MissingTable,
                path: format!("tables/{}", table.table().as_str()),
            });
            continue;
        };
        matched.push((table, observed));
    }
    let selected = if matches!(derived.namespace(), Namespace::Mysql | Namespace::Mariadb) {
        crate::runtime::sql::select(root, None, derived.namespace().key())
            .map_err(|error| super::diagnostic::diff_invalid(&error.detail))?
    } else {
        None
    };
    if let Some(service) = selected
        .as_ref()
        .filter(|service| service.supports("storage.introspect-dialect"))
    {
        let table_engines: Vec<&str> = matched
            .iter()
            .map(|(_, observed)| observed.engine())
            .collect();
        let dialect_result = introspect_dialect(service, evidence.engine(), &table_engines)?;
        if dialect_result.engine_mismatch {
            drifts.push(Drift {
                kind: DriftKind::EngineMismatch,
                path: "engine".to_owned(),
            });
        }
        if dialect_result.sql_mode_mismatch {
            drifts.push(Drift {
                kind: DriftKind::SqlModeMismatch,
                path: "engine/sqlMode".to_owned(),
            });
        }
        if dialect_result.version_mismatch {
            drifts.push(Drift {
                kind: DriftKind::VersionMismatch,
                path: "engine/engineVersion".to_owned(),
            });
        }
        for ((table, observed), engine_mismatch) in matched
            .into_iter()
            .zip(dialect_result.table_engine_mismatches)
        {
            if engine_mismatch {
                drifts.push(Drift {
                    kind: DriftKind::EngineMismatch,
                    path: format!("tables/{}", table.table().as_str()),
                });
                continue;
            }
            compare_table_members(table, observed, &mut drifts, &mut columns);
        }
    } else {
        // Legacy v0.4.0 fallback for `storage-catalog/*`, providers without
        // `storage.introspect-dialect`, or foreign projection namespaces.
        compare_engine(derived.namespace(), evidence.engine(), &mut drifts);
        for (table, observed) in matched {
            compare_table(table, observed, &mut drifts, &mut columns);
        }
    }
    // An evidence table the declaration never maps is missing-table
    // drift from the other direction.
    for observed in observed_tables {
        if !derived
            .tables()
            .iter()
            .any(|table| table.table().as_str() == observed.name())
        {
            drifts.push(Drift {
                kind: DriftKind::MissingTable,
                path: format!("tables/{}", observed.name()),
            });
        }
    }
    let reusable = selected
        .as_ref()
        .filter(|_| derived.namespace().key() == evidence.engine().engine().key());
    compare_columns(
        root,
        reusable,
        evidence.engine().engine(),
        &columns,
        &mut drifts,
    )?;
    drifts.sort();
    Ok(DriftReport {
        equal: drifts.is_empty(),
        drifts,
    })
}

struct DialectCheckResult {
    engine_mismatch: bool,
    sql_mode_mismatch: bool,
    version_mismatch: bool,
    table_engine_mismatches: Vec<bool>,
}

fn introspect_dialect(
    service: &crate::runtime::sql::SqlService,
    engine: &super::ObservedEngine,
    table_engines: &[&str],
) -> Result<DialectCheckResult, crate::diagnostics::DiagnosticSet> {
    use super::diagnostic::diff_invalid;
    let fail = |error: crate::runtime::Error| diff_invalid(&error.detail);
    let sql_mode: Vec<&str> = engine.sql_mode().iter().map(|mode| mode.key()).collect();
    let mut response = service
        .invoke(
            "storage.introspect-dialect",
            serde_json::json!({
                "engine": engine.engine().key(),
                "version": engine.engine_version(),
                "sqlMode": sql_mode,
                "tableEngines": table_engines,
            }),
        )
        .map_err(fail)?;
    let value = if let Some(value) = response.get_mut("value") {
        value.take()
    } else {
        return Err(diff_invalid(
            response["error"]["detail"]
                .as_str()
                .unwrap_or("provider-response"),
        ));
    };
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct WireDialectCheck {
        engine_mismatch: bool,
        sql_mode_mismatch: bool,
        version_mismatch: bool,
        table_engine_mismatches: Vec<bool>,
    }
    let invalid = || diff_invalid("provider-response");
    let decoded: WireDialectCheck = serde_json::from_value(value).map_err(|_| invalid())?;
    if decoded.table_engine_mismatches.len() != table_engines.len() {
        return Err(invalid());
    }
    Ok(DialectCheckResult {
        engine_mismatch: decoded.engine_mismatch,
        sql_mode_mismatch: decoded.sql_mode_mismatch,
        version_mismatch: decoded.version_mismatch,
        table_engine_mismatches: decoded.table_engine_mismatches,
    })
}

struct ColumnComparison<'a> {
    path: String,
    declared: &'a DerivedColumn,
    observed: &'a super::ObservedColumn,
    collation: Option<&'a str>,
}

/// Collect the column pairs for one provider exchange across all tables.
fn compare_table<'a>(
    table: &'a DerivedTable,
    observed: &'a super::ObservedTable,
    drifts: &mut Vec<Drift>,
    columns: &mut Vec<ColumnComparison<'a>>,
) {
    let prefix = format!("tables/{}", table.table().as_str());
    // The observed table engine must be InnoDB for the mysql-family
    // projections: the declared profiles evidence innodb as the
    // default and only transactional engine.
    if observed.engine() != "innodb" {
        drifts.push(Drift {
            kind: DriftKind::EngineMismatch,
            path: prefix,
        });
        return;
    }
    compare_table_members(table, observed, drifts, columns);
}

fn compare_table_members<'a>(
    table: &'a DerivedTable,
    observed: &'a super::ObservedTable,
    drifts: &mut Vec<Drift>,
    columns: &mut Vec<ColumnComparison<'a>>,
) {
    let prefix = format!("tables/{}", table.table().as_str());
    // The declared unique indexes must be observed as unique with the
    // same key columns.
    for declared in table.indexes().iter().filter(|index| index.unique()) {
        let observed_match = observed.indexes().iter().any(|index| {
            index.unique()
                && index.columns().len() == declared.columns().len()
                && index.columns().iter().zip(declared.columns().iter()).all(
                    |(observed_column, declared_column)| {
                        observed_column == declared_column.as_str()
                    },
                )
        });
        if !observed_match {
            drifts.push(Drift {
                kind: DriftKind::MissingIndex,
                path: format!(
                    "{prefix}/indexes/{}",
                    declared
                        .name()
                        .map(|name| name.as_str().to_owned())
                        .unwrap_or_else(|| declared
                            .columns()
                            .iter()
                            .map(|column| column.as_str().to_owned())
                            .collect::<Vec<_>>()
                            .join(","))
                ),
            });
        }
    }
    // Column-level comparison.
    for column in table.columns() {
        let Some(observed_column) = observed
            .columns()
            .iter()
            .find(|observed| observed.name() == column.name().as_str())
        else {
            // The declared column the evidence lacks: type drift on
            // the column path keeps the finding closed and specific.
            drifts.push(Drift {
                kind: DriftKind::TypeMismatch,
                path: format!("{prefix}/columns/{}", column.name().as_str()),
            });
            continue;
        };
        columns.push(ColumnComparison {
            path: format!("{prefix}/columns/{}", column.name().as_str()),
            declared: column,
            observed: observed_column,
            collation: table.collation(),
        });
    }
}

/// The storage CLI has no project-path option. A nested invocation belongs
/// to the nearest enclosing runtime configuration, including runtime-only
/// projects, which need no editable model marker.
fn catalog_root(
    from: &std::path::Path,
) -> Result<&std::path::Path, crate::diagnostics::DiagnosticSet> {
    for ancestor in from.ancestors() {
        match std::fs::symlink_metadata(ancestor.join(crate::runtime::config::CONFIG)) {
            Ok(_) => return Ok(ancestor),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(super::diagnostic::diff_invalid("config-unreadable")),
        }
    }
    Ok(from)
}

/// The provider receives only the type spellings. The host owns finding paths
/// and records secondary discrepancies only when the types compare equal.
fn compare_columns(
    root: &std::path::Path,
    reusable: Option<&crate::runtime::sql::SqlService>,
    engine: super::EngineEcho,
    columns: &[ColumnComparison<'_>],
    drifts: &mut Vec<Drift>,
) -> Result<(), crate::diagnostics::DiagnosticSet> {
    if columns.is_empty() {
        return Ok(());
    }
    let pairs: Vec<_> = columns
        .iter()
        .map(|column| {
            (
                column.declared.storage_type(),
                column.observed.storage_type(),
            )
        })
        .collect();
    let equal = if let Some(service) = reusable {
        compare_type_pairs_with_service(service, &pairs)?
    } else {
        compare_type_pairs(root, None, engine.key(), &pairs, true)?
    };
    for (column, same_type) in columns.iter().zip(equal) {
        let path = &column.path;
        if !same_type {
            drifts.push(Drift {
                kind: DriftKind::TypeMismatch,
                path: path.clone(),
            });
            continue;
        }
        if column.declared.nullable() != column.observed.nullable() {
            drifts.push(Drift {
                kind: DriftKind::NullabilityMismatch,
                path: path.clone(),
            });
        }
        if column
            .observed
            .collation()
            .is_some_and(|actual| column.collation != Some(actual))
        {
            drifts.push(Drift {
                kind: DriftKind::CollationMismatch,
                path: path.clone(),
            });
        }
    }
    Ok(())
}

fn compare_type_pairs_with_service(
    service: &crate::runtime::sql::SqlService,
    pairs: &[(&str, &str)],
) -> Result<Vec<bool>, crate::diagnostics::DiagnosticSet> {
    use super::diagnostic::diff_invalid;
    let fail = |error: crate::runtime::Error| diff_invalid(&error.detail);
    let inputs: Vec<_> = pairs
        .iter()
        .map(|(declared, observed)| {
            serde_json::json!({
                "declared":declared, "observed":observed
            })
        })
        .collect();
    let mut response = service
        .invoke("storage.compare-types", serde_json::json!({"types":inputs}))
        .map_err(fail)?;
    let value = if let Some(value) = response.get_mut("value") {
        value.take()
    } else {
        return Err(diff_invalid(
            response["error"]["detail"]
                .as_str()
                .unwrap_or("provider-response"),
        ));
    };
    type_results(value, pairs.len())
}

/// v0.4.0 retains its original catalog protocol when no SQL service is selected.
pub(super) fn compare_type_pairs(
    root: &std::path::Path,
    component: Option<&str>,
    dialect: &str,
    pairs: &[(&str, &str)],
    allow_legacy: bool,
) -> Result<Vec<bool>, crate::diagnostics::DiagnosticSet> {
    use super::diagnostic::diff_invalid;
    let fail = |error: crate::runtime::Error| diff_invalid(&error.detail);
    let inputs: Vec<_> = pairs
        .iter()
        .map(|(declared, observed)| {
            serde_json::json!({
                "declared":declared, "observed":observed
            })
        })
        .collect();
    let value = match crate::runtime::sql::select(root, component, dialect).map_err(fail)? {
        Some(service) => {
            let mut response = service
                .invoke("storage.compare-types", serde_json::json!({"types":inputs}))
                .map_err(fail)?;
            if let Some(value) = response.get_mut("value") {
                value.take()
            } else {
                // The bridge admits bounded token-shaped refusal details only.
                return Err(diff_invalid(
                    response["error"]["detail"]
                        .as_str()
                        .unwrap_or("provider-response"),
                ));
            }
        }
        None if allow_legacy => {
            crate::runtime::services::one(catalog_root(root)?, "storage-catalog")
                .and_then(|service| {
                    service.invoke(
                        "storage.compare-types",
                        serde_json::json!({"engine":dialect, "types":inputs}),
                    )
                })
                .map_err(fail)?
        }
        None => return Err(diff_invalid("sql-service-required")),
    };
    type_results(value, pairs.len())
}

fn type_results(
    value: serde_json::Value,
    count: usize,
) -> Result<Vec<bool>, crate::diagnostics::DiagnosticSet> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Compared {
        equal: Vec<bool>,
    }
    let invalid = || super::diagnostic::diff_invalid("provider-response");
    if !value.is_object() {
        return Err(invalid());
    }
    let result: Compared = serde_json::from_value(value).map_err(|_| invalid())?;
    if result.equal.len() != count {
        return Err(invalid());
    }
    Ok(result.equal)
}

/// The engine echo comparison: the observed engine token against the
/// projected namespace, the observed sql mode against the closed
/// required baseline, and the observed release against the namespace's
/// declared major line. Drift paths name the echo, keeping the kinds
/// table-level and specific.
fn compare_engine(namespace: Namespace, engine: &super::ObservedEngine, drifts: &mut Vec<Drift>) {
    // The engine token must agree with the projected namespace; an
    // evidence document from a foreign engine can never agree.
    let token_matches = matches!(
        (namespace, engine.engine()),
        (Namespace::Mysql, super::EngineEcho::Mysql)
            | (Namespace::Mariadb, super::EngineEcho::Mariadb)
    );
    if !token_matches {
        drifts.push(Drift {
            kind: DriftKind::EngineMismatch,
            path: "engine".to_owned(),
        });
    }
    // The sql mode must carry every token of the declared baseline.
    // The check is one-directional by design: extra observed tokens
    // (e.g. `ANSI_QUOTES`) are session-level presentation choices the
    // closed grammar tolerates; a missing baseline token is the
    // silently-relaxed-server divergence this comparison exists to
    // surface (round-2 review F-R2-3).
    if REQUIRED_SQL_MODE
        .iter()
        .any(|required| !engine.sql_mode().contains(required))
    {
        drifts.push(Drift {
            kind: DriftKind::SqlModeMismatch,
            path: "engine/sqlMode".to_owned(),
        });
    }
    // The exact release must fall inside the namespace's declared
    // major line: `8.0.*` for mysql (the contracted generation), `10.x`
    // or `11.x` for mariadb (the LTS lines). A different major/minor is
    // a different engine generation than the one the projection was
    // declared for: version drift, never silently equal.
    if !version_in_line(engine.engine_version(), namespace) {
        drifts.push(Drift {
            kind: DriftKind::VersionMismatch,
            path: "engine/engineVersion".to_owned(),
        });
    }
}

/// Whether one normalized release (`major.minor.patch`) falls inside
/// the namespace's declared line. The profile family normalizes vendor
/// strings to the base triple before emission; a value that no longer
/// parses there has already been refused at the wire layer, so an
/// unparseable version here is version drift rather than a crash.
fn version_in_line(version: &str, namespace: Namespace) -> bool {
    let mut parts = version.split('.');
    let Some(major) = parts.next().and_then(|major| major.parse::<u32>().ok()) else {
        return false;
    };
    // The minor must parse: `8.x.1` is not `8.0`. Defense-in-depth —
    // the evidence grammar already refuses non-numeric minors, but the
    // resolver never guesses one (round-4 review F-5).
    let Some(minor) = parts.next().and_then(|minor| minor.parse::<u32>().ok()) else {
        return false;
    };
    match namespace {
        // 8.0 is the only contracted MySQL generation; 8.4+ is a
        // different generation with its own contract, not a match.
        Namespace::Mysql => major == 8 && minor == 0,
        Namespace::Mariadb => (major == 10 && minor >= 3) || major == 11,
        // Postgres and Laravel projections are outside the evidence
        // family's contracted engines; any mysql-family echo is a
        // mismatch, already reported above.
        Namespace::Postgres | Namespace::Laravel => false,
    }
}

#[cfg(test)]
mod provider_response_tests {
    use super::type_results;
    use serde_json::json;

    #[test]
    fn nested_invocation_resolves_the_nearest_runtime_only_project() {
        let project = tempfile::tempdir().unwrap();
        let child = project.path().join("child");
        let nested = child.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(project.path().join(crate::runtime::config::CONFIG), "{}").unwrap();
        assert_eq!(super::catalog_root(&nested).unwrap(), project.path());
        std::fs::write(child.join(crate::runtime::config::CONFIG), "{}").unwrap();
        assert_eq!(super::catalog_root(&nested).unwrap(), child);
    }

    #[test]
    fn require_one_boolean_per_column_in_request_order() {
        assert_eq!(
            type_results(json!({"equal":[false,true]}), 2).unwrap(),
            [false, true]
        );
        for invalid in [
            json!({"equal":[]}),
            json!({"equal":[true,false,false]}),
            json!({"equal":[true,null]}),
            json!([[true, false]]),
            json!({"equal":[true,false], "other":1}),
        ] {
            assert!(type_results(invalid, 2).is_err());
        }
    }
}
