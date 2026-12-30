//! The declared-versus-observed drift comparison (issue #69).
//!
//! [`compare`] emits the deterministic drift report of one derived
//! storage projection against one adapter-produced checked-mode
//! introspection evidence document: `missing`/`extra`/`divergent`
//! findings per table, column, foreign constraint, and index, plus
//! the explicit `unsupported` findings for every observed type or
//! extension outside the closed vocabulary and profile allow-list.
//! Findings are data — drift never invents a remediation, and the
//! verdict stays `ok` or `drifted` regardless of severity.

use crate::diagnostics::DiagnosticSet;
use crate::storage_projection::projection::{GeneratedKind, Index};
use crate::storage_projection::StorageProjectionAttachment;

use super::diagnostic::{self, DRIFT_INVALID};
use super::introspection::{ConstraintKind, IntrospectionEvidence, ObservedTable};
use super::{EnumPolicy, StorageEngineAttachment};

/// One typed drift finding.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Finding {
    pub(crate) kind: FindingKind,
    pub(crate) path: String,
    pub(crate) detail: String,
}

impl Finding {
    /// The closed finding kind.
    pub const fn kind(&self) -> FindingKind {
        self.kind
    }

    /// The canonical path of the finding.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The bounded fixed detail token.
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// The closed drift finding kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum FindingKind {
    /// The declaration has no observed counterpart.
    Missing,
    /// The observation has no declared counterpart.
    Extra,
    /// Both exist but disagree.
    Divergent,
    /// The observation is outside the closed vocabulary or the
    /// profile allow-list.
    Unsupported,
}

impl FindingKind {
    /// The exact wire key.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Extra => "extra",
            Self::Divergent => "divergent",
            Self::Unsupported => "unsupported",
        }
    }
}

/// The finished drift report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DriftReport {
    pub(crate) ok: bool,
    pub(crate) findings: Vec<Finding>,
}

impl DriftReport {
    /// Whether the observed schema matches the declaration exactly.
    pub const fn ok(&self) -> bool {
        self.ok
    }

    /// The findings, canonical (byte-sorted) order.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// The canonical report bytes (compact JSON, byte-sorted keys),
    /// or the typed over-bound refusal.
    pub fn canonical_bytes(&self) -> Result<String, DiagnosticSet> {
        use super::canonical::{array, flag, object, string};
        let findings: Vec<String> = self
            .findings
            .iter()
            .map(|finding| {
                object(vec![
                    ("kind", Some(string(finding.kind.key()))),
                    ("path", Some(string(&finding.path))),
                    ("detail", Some(string(&finding.detail))),
                ])
            })
            .collect();
        let bytes = object(vec![
            ("ok", Some(flag(self.ok))),
            ("findings", Some(array(&findings))),
        ]);
        if bytes.len() > super::version::MAX_CANONICAL_BYTES {
            return Err(diagnostic::export_limit_set(bytes.len()));
        }
        Ok(bytes)
    }
}

/// Compare one derived storage projection against one checked-mode
/// evidence document under one engine profile. The evidence binding
/// must name the attachment's canonical digest, the engine versions
/// must agree, and the projection must declare the postgres
/// namespace. Pure and read-only.
pub fn compare(
    profile: &StorageEngineAttachment,
    attachment: &StorageProjectionAttachment,
    evidence: &IntrospectionEvidence,
) -> Result<DriftReport, DiagnosticSet> {
    super::with_provider_session(|| compare_inner(profile, attachment, evidence))
}

struct PendingDefault {
    path: String,
    observed: Option<String>,
    expected: Option<String>,
}

fn compare_inner(
    profile: &StorageEngineAttachment,
    attachment: &StorageProjectionAttachment,
    evidence: &IntrospectionEvidence,
) -> Result<DriftReport, DiagnosticSet> {
    if evidence.projection_ref().as_str() != profile.projection_ref().as_str() {
        return Err(diagnostic::rule_invalid(
            DRIFT_INVALID,
            "projection-binding-mismatch",
            None,
        ));
    }
    let binding = attachment.canonical_bytes()?;
    let digest = crate::digest::sha256_hex(binding.as_bytes());
    if format!("sha256:{digest}") != profile.projection_ref().as_str() {
        return Err(diagnostic::rule_invalid(
            DRIFT_INVALID,
            "profile-binding-mismatch",
            None,
        ));
    }
    if evidence.engine_version() != profile.engine_version() {
        return Err(diagnostic::rule_invalid(
            DRIFT_INVALID,
            "engine-version-mismatch",
            None,
        ));
    }
    if evidence.project_id().as_str() != attachment.project_id().as_str() {
        return Err(diagnostic::rule_invalid(
            DRIFT_INVALID,
            "project-mismatch",
            None,
        ));
    }
    let projection = crate::storage_projection::project(
        attachment,
        crate::storage_projection::Namespace::Postgres,
    )?;
    prefetch_drift_metadata(profile, attachment, &projection, evidence)?;
    let mut findings: Vec<Finding> = Vec::new();
    let mut pending_defaults: Vec<PendingDefault> = Vec::new();
    // Extension allow-list first: an observed extension outside the
    // profile list is a reported finding, never a silent coercion.
    for extension in evidence.extensions() {
        if !profile
            .extensions()
            .iter()
            .any(|declared| declared.name().as_str() == extension)
        {
            findings.push(Finding {
                kind: FindingKind::Unsupported,
                path: format!("extensions/{extension}"),
                detail: "extension-unallowlisted".to_owned(),
            });
        }
    }
    // Tables: missing (declared, unobserved) and extra (observed,
    // undeclared), then per-table columns, primary keys, foreign
    // constraints, and indexes.
    for table in projection.tables() {
        let Some(observed) = evidence.table(table.table().as_str()) else {
            findings.push(Finding {
                kind: FindingKind::Missing,
                path: format!("tables/{}", table.table()),
                detail: "table-missing".to_owned(),
            });
            continue;
        };
        compare_columns(
            profile,
            attachment,
            table,
            observed,
            &mut findings,
            &mut pending_defaults,
        )?;
        compare_primary_key(table, observed, &mut findings);
        let keys = table
            .foreign_keys()
            .iter()
            .map(|key| (key.column().as_str(), key.references_table().as_str()));
        compare_foreign_keys(keys, observed, &mut findings);
        let primary = sorted_names(table.primary_key().iter().map(|name| name.as_str()));
        compare_indexes(table.indexes(), &primary, observed, &mut findings);
    }
    compare_defaults(&pending_defaults, &mut findings)?;
    // Resolve both join targets through the same mapping used by DDL.
    for join in projection.joins() {
        let Some(observed) = evidence.table(join.table().as_str()) else {
            findings.push(Finding {
                kind: FindingKind::Missing,
                path: format!("tables/{}", join.table()),
                detail: "table-missing".to_owned(),
            });
            continue;
        };
        compare_join_columns(join, observed, &mut findings);
        compare_join_primary_key(join, observed, &mut findings);
        let mut targets = Vec::with_capacity(2);
        for owner in [true, false] {
            let (target, _) =
                super::postgres::ddl::referenced_join_target(attachment, &projection, join, owner)
                    .ok_or_else(|| {
                        diagnostic::rule_invalid(
                            DRIFT_INVALID,
                            "join-target-missing",
                            Some(join.table().as_str()),
                        )
                    })?;
            targets.push(target);
        }
        let keys = join
            .columns()
            .iter()
            .zip(&targets)
            .map(|(column, target)| (column.name().as_str(), target.as_str()));
        compare_foreign_keys(keys, observed, &mut findings);
        let primary = if join.unique_pair() {
            sorted_names(join.columns().iter().map(|column| column.name().as_str()))
        } else {
            Vec::new()
        };
        compare_indexes(&[], &primary, observed, &mut findings);
    }
    // Declared and derived CHECK constraints: every expected check
    // (the declared tables' checks plus the enum member CHECKs under
    // the check policy) must be observed under its deterministic
    // name; observed checks outside the expectation are extra.
    compare_checks(profile, attachment, &projection, evidence, &mut findings)?;
    for observed in evidence.tables() {
        let declared = projection
            .tables()
            .iter()
            .any(|table| table.table().as_str() == observed.name())
            || projection
                .joins()
                .iter()
                .any(|join| join.table().as_str() == observed.name());
        if !declared {
            findings.push(Finding {
                kind: FindingKind::Extra,
                path: format!("tables/{}", observed.name()),
                detail: "table-extra".to_owned(),
            });
        }
    }
    // The explicit unsupported records surface verbatim.
    for record in evidence.unsupported() {
        let path = match (record.table(), record.column()) {
            (Some(table), Some(column)) => {
                format!("unsupported/{}/{}/{column}", record.kind.key(), table)
            }
            (Some(table), None) => format!("unsupported/{}/{}", record.kind.key(), table),
            _ => format!("unsupported/{}/{}", record.kind.key(), record.name()),
        };
        findings.push(Finding {
            kind: FindingKind::Unsupported,
            path,
            detail: format!("unsupported-{}", record.kind.key()),
        });
    }
    findings.sort();
    Ok(DriftReport {
        ok: findings.is_empty(),
        findings,
    })
}

fn prefetch_drift_metadata(
    profile: &StorageEngineAttachment,
    attachment: &StorageProjectionAttachment,
    projection: &crate::storage_projection::derivation::DerivedProjection,
    evidence: &IntrospectionEvidence,
) -> Result<(), DiagnosticSet> {
    let mut requests: Vec<(&str, serde_json::Value)> = Vec::new();
    for table in projection.tables() {
        if evidence.table(table.table().as_str()).is_none() {
            continue;
        }
        for column in table.columns() {
            if let Some(field) = (column.origin().key() == "field")
                .then(|| attachment.entity(table.entity()))
                .flatten()
                .and_then(|entity| {
                    entity
                        .fields()
                        .iter()
                        .find(|field| field.name().as_str() == column.name().as_str())
                })
            {
                requests.push((
                    "storage.type",
                    super::provider::type_request(field.field_type(), profile.policies()),
                ));
            }
            if column.generated_kind() == Some(GeneratedKind::Sequence) {
                requests.push((
                    "storage.sequence",
                    super::provider::sequence_request(
                        table.table().as_str(),
                        column.name().as_str(),
                    ),
                ));
            } else if let Some(default) = column.default() {
                requests.push((
                    "storage.default",
                    super::provider::default_request(default, table.table().as_str()),
                ));
            }
        }
    }
    super::provider::prefetch(requests)
}

/// Column-level drift: missing, extra, and divergent (type,
/// nullability, default spelling, or identity). The expected type is
/// the policy table's answer for field-origin columns — the profile's
/// `json`/`array` policies are observable here, exactly as the DDL
/// renderer and the migration planner render them.
fn compare_columns(
    profile: &StorageEngineAttachment,
    attachment: &StorageProjectionAttachment,
    declared: &crate::storage_projection::derivation::DerivedTable,
    observed: &super::introspection::ObservedTable,
    findings: &mut Vec<Finding>,
    pending_defaults: &mut Vec<PendingDefault>,
) -> Result<(), DiagnosticSet> {
    for column in declared.columns() {
        let expected_type =
            super::postgres::ddl::column_storage_type(profile, attachment, declared, column)?;
        let Some(observed_column) = observed
            .columns()
            .iter()
            .find(|observed| observed.name() == column.name().as_str())
        else {
            findings.push(Finding {
                kind: FindingKind::Missing,
                path: format!("tables/{}/columns/{}", declared.table(), column.name()),
                detail: "column-missing".to_owned(),
            });
            continue;
        };
        if observed_column.storage_type() != expected_type {
            findings.push(Finding {
                kind: FindingKind::Divergent,
                path: format!("tables/{}/columns/{}", declared.table(), column.name()),
                detail: "column-type".to_owned(),
            });
            continue;
        }
        if observed_column.nullable() != column.nullable() {
            findings.push(Finding {
                kind: FindingKind::Divergent,
                path: format!("tables/{}/columns/{}", declared.table(), column.name()),
                detail: "column-nullability".to_owned(),
            });
        }
        // Identity: a declared identity column must be observed as one.
        let declared_identity = column.generated_kind() == Some(GeneratedKind::Identity);
        if observed_column.identity() != declared_identity {
            findings.push(Finding {
                kind: FindingKind::Divergent,
                path: format!("tables/{}/columns/{}", declared.table(), column.name()),
                detail: "column-identity".to_owned(),
            });
        }
        // Default: the declared default's exact rendering (or the
        // generated sequence's nextval) must be the observed spelling;
        // the adapter-facing comparison strips the regclass cast the
        // server appends to sequence references.
        let expected = if column.generated_kind() == Some(GeneratedKind::Sequence) {
            Some(super::postgres::ddl::sequence_default(
                declared.table(),
                column.name(),
            )?)
        } else {
            column
                .default()
                .map(|default| super::postgres::ddl::render_default(default, declared.table()))
                .transpose()?
        };
        pending_defaults.push(PendingDefault {
            path: format!("tables/{}/columns/{}", declared.table(), column.name()),
            observed: observed_column.default().map(str::to_owned),
            expected,
        });
    }
    for observed_column in observed.columns() {
        if !declared
            .columns()
            .iter()
            .any(|column| column.name().as_str() == observed_column.name())
        {
            findings.push(Finding {
                kind: FindingKind::Extra,
                path: format!(
                    "tables/{}/columns/{}",
                    declared.table(),
                    observed_column.name()
                ),
                detail: "column-extra".to_owned(),
            });
        }
    }
    Ok(())
}

/// Normalize all collected default expressions in one provider batch call and
/// record a `column-default` finding wherever observed and expected disagree.
fn compare_defaults(
    pending: &[PendingDefault],
    findings: &mut Vec<Finding>,
) -> Result<(), DiagnosticSet> {
    let mut expressions = Vec::new();
    for entry in pending {
        if let Some(observed) = &entry.observed {
            expressions.push(observed.clone());
        }
        if let Some(expected) = &entry.expected {
            expressions.push(expected.clone());
        }
    }
    let mut normalized = super::provider::normalize_defaults(&expressions)?.into_iter();
    for entry in pending {
        let observed = entry.observed.as_ref().map(|_| normalized.next().unwrap());
        let expected = entry.expected.as_ref().map(|_| normalized.next().unwrap());
        if observed != expected {
            findings.push(Finding {
                kind: FindingKind::Divergent,
                path: entry.path.clone(),
                detail: "column-default".to_owned(),
            });
        }
    }
    Ok(())
}

/// Primary-key drift: the declared key must be observed as the one
/// primary constraint with the same column set.
fn compare_primary_key(
    declared: &crate::storage_projection::derivation::DerivedTable,
    observed: &super::introspection::ObservedTable,
    findings: &mut Vec<Finding>,
) {
    let path = format!("tables/{}/primary", declared.table());
    let observed_primary: Vec<&super::introspection::ObservedConstraint> = observed
        .constraints()
        .iter()
        .filter(|constraint| constraint.kind().key() == "primary")
        .collect();
    let Some(first) = observed_primary.first() else {
        findings.push(Finding {
            kind: FindingKind::Missing,
            path,
            detail: "primary-missing".to_owned(),
        });
        return;
    };
    let declared_columns = sorted_names(declared.primary_key().iter().map(|name| name.as_str()));
    if sorted_names(first.columns().iter().map(String::as_str)) != declared_columns {
        findings.push(Finding {
            kind: FindingKind::Divergent,
            path: path.clone(),
            detail: "primary-columns".to_owned(),
        });
    }
    for extra in observed_primary.iter().skip(1) {
        findings.push(Finding {
            kind: FindingKind::Extra,
            path: format!("{path}/{}", extra.columns().join("_")),
            detail: "primary-extra".to_owned(),
        });
    }
}

/// Join-table column drift: the declared join columns must be observed
/// with the same type and nullability, and nothing extra.
fn compare_join_columns(
    declared: &crate::storage_projection::derivation::DerivedJoin,
    observed: &super::introspection::ObservedTable,
    findings: &mut Vec<Finding>,
) {
    for column in declared.columns() {
        let Some(observed_column) = observed
            .columns()
            .iter()
            .find(|observed| observed.name() == column.name().as_str())
        else {
            findings.push(Finding {
                kind: FindingKind::Missing,
                path: format!("tables/{}/columns/{}", declared.table(), column.name()),
                detail: "column-missing".to_owned(),
            });
            continue;
        };
        if observed_column.storage_type() != column.storage_type()
            || observed_column.nullable() != column.nullable()
        {
            findings.push(Finding {
                kind: FindingKind::Divergent,
                path: format!("tables/{}/columns/{}", declared.table(), column.name()),
                detail: if observed_column.storage_type() != column.storage_type() {
                    "column-type"
                } else {
                    "column-nullability"
                }
                .to_owned(),
            });
        }
    }
    for observed_column in observed.columns() {
        if !declared
            .columns()
            .iter()
            .any(|column| column.name().as_str() == observed_column.name())
        {
            findings.push(Finding {
                kind: FindingKind::Extra,
                path: format!(
                    "tables/{}/columns/{}",
                    declared.table(),
                    observed_column.name()
                ),
                detail: "column-extra".to_owned(),
            });
        }
    }
}

/// Join-table primary-key drift: a unique-pair join declares the pair
/// as its primary key; any other observed primary fact is undeclared.
fn compare_join_primary_key(
    declared: &crate::storage_projection::derivation::DerivedJoin,
    observed: &super::introspection::ObservedTable,
    findings: &mut Vec<Finding>,
) {
    let path = format!("tables/{}/primary", declared.table());
    let observed_primary: Vec<&super::introspection::ObservedConstraint> = observed
        .constraints()
        .iter()
        .filter(|constraint| constraint.kind().key() == "primary")
        .collect();
    if declared.unique_pair() {
        let Some(first) = observed_primary.first() else {
            findings.push(Finding {
                kind: FindingKind::Missing,
                path,
                detail: "primary-missing".to_owned(),
            });
            return;
        };
        let expected = sorted_names(
            declared
                .columns()
                .iter()
                .map(|column| column.name().as_str()),
        );
        if sorted_names(first.columns().iter().map(String::as_str)) != expected {
            findings.push(Finding {
                kind: FindingKind::Divergent,
                path,
                detail: "primary-columns".to_owned(),
            });
        }
    } else if !observed_primary.is_empty() {
        findings.push(Finding {
            kind: FindingKind::Extra,
            path,
            detail: "primary-extra".to_owned(),
        });
    }
}

/// CHECK-constraint drift: the expected check set (declared table
/// checks plus the derived enum member CHECKs) must be observed under
/// its deterministic name with the same constrained columns; observed
/// checks outside the expectation are extra.
fn compare_checks(
    profile: &StorageEngineAttachment,
    attachment: &StorageProjectionAttachment,
    projection: &crate::storage_projection::derivation::DerivedProjection,
    evidence: &IntrospectionEvidence,
    findings: &mut Vec<Finding>,
) -> Result<(), DiagnosticSet> {
    let mut expected: Vec<(String, String, Vec<String>)> = Vec::new();
    if let Some(declared) = attachment
        .projections()
        .iter()
        .find(|declared| declared.namespace().key() == "postgres")
    {
        for table in declared.tables() {
            for check in table.checks() {
                let columns = sorted_names(
                    check
                        .predicates()
                        .iter()
                        .map(|predicate| predicate.column().as_str()),
                );
                expected.push((
                    table.table().as_str().to_owned(),
                    check.name().as_str().to_owned(),
                    columns,
                ));
            }
        }
    }
    if profile.policies().enum_policy() == EnumPolicy::Check {
        for table in projection.tables() {
            for column in super::postgres::ddl::declared_enum_members(attachment, table).keys() {
                expected.push((
                    table.table().as_str().to_owned(),
                    format!("chk_{}_{}", table.table(), column),
                    vec![column.clone()],
                ));
            }
        }
    }
    for (table_name, name, columns) in &expected {
        let Some(observed_table) = evidence.table(table_name) else {
            // The missing table is reported once as table-missing.
            continue;
        };
        let observed_check = observed_table.constraints().iter().find(|constraint| {
            constraint.kind().key() == "check" && constraint.name() == Some(name.as_str())
        });
        let path = format!("tables/{table_name}/checks/{name}");
        match observed_check {
            None => findings.push(Finding {
                kind: FindingKind::Missing,
                path,
                detail: "check-missing".to_owned(),
            }),
            Some(constraint) => {
                if sorted_names(constraint.columns().iter().map(String::as_str)) != *columns {
                    findings.push(Finding {
                        kind: FindingKind::Divergent,
                        path,
                        detail: "check-columns".to_owned(),
                    });
                }
            }
        }
    }
    for table in projection.tables() {
        let Some(observed_table) = evidence.table(table.table().as_str()) else {
            continue;
        };
        let expected_names: std::collections::BTreeSet<String> = expected
            .iter()
            .filter(|(table_name, _, _)| table_name == table.table().as_str())
            .map(|(_, name, _)| name.clone())
            .collect();
        for constraint in observed_table
            .constraints()
            .iter()
            .filter(|constraint| constraint.kind().key() == "check")
        {
            let Some(name) = constraint.name() else {
                continue;
            };
            if !expected_names.contains(name) {
                findings.push(Finding {
                    kind: FindingKind::Extra,
                    path: format!("tables/{}/checks/{name}", table.table()),
                    detail: "check-extra".to_owned(),
                });
            }
        }
    }
    Ok(())
}

/// One canonical, byte-sorted name set.
fn sorted_names<'a, I: Iterator<Item = &'a str>>(names: I) -> Vec<String> {
    let mut names: Vec<String> = names.map(|name| name.to_owned()).collect();
    names.sort();
    names
}

/// Consume each observation at most once. Prefer an exact target so a
/// second constraint on the same column cannot mask a correct match.
fn compare_foreign_keys<'a>(
    keys: impl Iterator<Item = (&'a str, &'a str)>,
    observed: &ObservedTable,
    findings: &mut Vec<Finding>,
) {
    let mut remaining: Vec<_> = observed
        .constraints()
        .iter()
        .filter(|c| c.kind() == ConstraintKind::Foreign)
        .collect();
    for (column, target) in keys {
        let matched = remaining
            .iter()
            .enumerate()
            .filter(|(_, c)| c.columns() == [column])
            .min_by_key(|(_, c)| c.target() != Some(target))
            .map(|(position, _)| position);
        let matched = matched.map(|position| remaining.remove(position));
        let (kind, detail) = match matched {
            Some(c) if c.target() == Some(target) => continue,
            Some(_) => (FindingKind::Divergent, "foreign-target"),
            None => (FindingKind::Missing, "foreign-missing"),
        };
        findings.push(Finding {
            kind,
            path: format!("tables/{}/foreign/{column}", observed.name()),
            detail: detail.to_owned(),
        });
    }
    for constraint in remaining {
        findings.push(Finding {
            kind: FindingKind::Extra,
            path: format!(
                "tables/{}/foreign/{}",
                observed.name(),
                constraint.columns().join("_")
            ),
            detail: "foreign-extra".to_owned(),
        });
    }
}

fn compare_indexes(
    declared: &[Index],
    primary: &[String],
    observed: &ObservedTable,
    findings: &mut Vec<Finding>,
) {
    // Match named indexes first. An unnamed index on the same columns
    // may otherwise consume the only candidate for a named declaration.
    let backing = constraint_indexes(declared, primary, observed, findings);
    let mut remaining: Vec<_> = observed.indexes().iter().enumerate().collect();
    // Prefer a backing index over an equivalent standalone index. Otherwise
    // naming alone decides whether the standalone index is reported.
    remaining.sort_by_key(|(id, _)| !backing.contains(id));
    let mut expected: Vec<_> = declared.iter().collect();
    expected.sort_by_key(|index| index.name().is_none());
    for index in expected {
        let columns: Vec<_> = index.columns().iter().map(|c| c.as_str()).collect();
        let name = index.name().map(|n| n.as_str());
        let matched = remaining
            .iter()
            .enumerate()
            .filter(|(_, (_, i))| i.columns() == columns && (name.is_none() || name == i.name()))
            .map(|(position, (_, i))| {
                (
                    position,
                    i.unique() != index.unique() || i.partial() != index.where_().is_some(),
                )
            })
            .min_by_key(|(_, divergent)| *divergent);
        let (kind, detail) = match matched {
            None => (FindingKind::Missing, "index-missing"),
            Some((position, divergent)) => {
                remaining.remove(position);
                if !divergent {
                    continue;
                }
                (FindingKind::Divergent, "index-shape")
            }
        };
        let key = name.map(str::to_owned).unwrap_or_else(|| columns.join("_"));
        findings.push(Finding {
            kind,
            path: format!("tables/{}/indexes/{key}", observed.name()),
            detail: detail.to_owned(),
        });
    }

    for (id, index) in remaining {
        if backing.contains(&id) {
            continue;
        }
        let key = index
            .name()
            .map(str::to_owned)
            .unwrap_or_else(|| index.columns().join("_"));
        findings.push(Finding {
            kind: FindingKind::Extra,
            path: format!("tables/{}/indexes/{key}", observed.name()),
            detail: "index-extra".to_owned(),
        });
    }
}

/// PostgreSQL may also expose the unique index backing a constraint.
/// Account for at most one such index per constraint, never a partial one.
fn constraint_indexes(
    declared: &[Index],
    primary: &[String],
    observed: &ObservedTable,
    findings: &mut Vec<Finding>,
) -> std::collections::BTreeSet<usize> {
    let mut backing = std::collections::BTreeSet::new();
    let unique: Vec<_> = declared
        .iter()
        .filter(|index| index.unique() && index.where_().is_none())
        .map(|index| sorted_names(index.columns().iter().map(|c| c.as_str())))
        .collect();
    for constraint in observed
        .constraints()
        .iter()
        .filter(|c| matches!(c.kind(), ConstraintKind::Primary | ConstraintKind::Unique))
    {
        let columns = sorted_names(constraint.columns().iter().map(String::as_str));
        if constraint.kind() == ConstraintKind::Unique
            && columns != primary
            && !unique.contains(&columns)
        {
            findings.push(Finding {
                kind: FindingKind::Extra,
                path: format!("tables/{}/unique/{}", observed.name(), columns.join("_")),
                detail: "unique-extra".to_owned(),
            });
        }
        if let Some((id, _)) = observed
            .indexes()
            .iter()
            .enumerate()
            .filter(|(id, i)| {
                !backing.contains(id)
                    && i.unique()
                    && !i.partial()
                    && i.columns() == constraint.columns()
                    && (constraint.name().is_none()
                        || i.name().is_none()
                        || i.name() == constraint.name())
            })
            .min_by_key(|(_, i)| i.name() != constraint.name())
        {
            backing.insert(id);
        }
    }
    backing
}
