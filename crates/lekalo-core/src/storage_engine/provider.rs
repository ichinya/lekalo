//! Data-only bridge to the independently installed storage provider.
//! All SQL and capability answers come from the provider process.
use super::{diagnostic, Policies, StorageEngineAttachment};
use crate::diagnostics::DiagnosticSet;
use crate::storage_projection::derivation::{
    DerivedColumn, DerivedJoin, DerivedProjection, DerivedTable,
};
use crate::storage_projection::entity::{DomainType, FieldDefault, Literal};
use crate::storage_projection::projection::ColumnPredicate;
use crate::storage_projection::{Index, StorageProjectionAttachment};
use serde_json::{json, Value};
use std::cell::{OnceCell, RefCell};

enum Provider {
    Sql(Box<crate::runtime::sql::SqlService>),
    Legacy(Box<crate::runtime::Session>),
}

fn provider_error(detail: &str) -> DiagnosticSet {
    diagnostic::rule_invalid(diagnostic::MAPPING_INVALID, detail, None)
}

impl Provider {
    fn select() -> Result<Self, DiagnosticSet> {
        let start = std::env::current_dir().map_err(|_| provider_error("provider-root"))?;
        let map_error =
            |error: crate::runtime::Error| provider_error(&format!("provider-{}", error.detail));
        // The published v0.4.0 attachment family selects PostgreSQL.
        if let Some(service) =
            crate::runtime::sql::select(&start, None, "postgres").map_err(map_error)?
        {
            return Ok(Self::Sql(Box::new(service)));
        }
        let source = match std::env::var("LEKALO_STORAGE_PROVIDER") {
            Ok(value) => {
                serde_json::from_str(&value).map_err(|_| provider_error("provider-config"))?
            }
            Err(_) => {
                crate::runtime::config::Source::Executable(crate::runtime::config::Executable {
                    command: vec!["lekalo-sql".to_owned()],
                })
            }
        };
        crate::runtime::Session::new(&start, &source)
            .map(|session| Self::Legacy(Box::new(session)))
            .map_err(map_error)
    }

    fn invoke(&self, operation: &str, input: Value) -> Result<Value, DiagnosticSet> {
        match self {
            Self::Sql(service) => service.invoke(operation, input),
            Self::Legacy(session) => session.invoke(operation, input),
        }
        .map_err(|error| provider_error(&format!("provider-{}", error.detail)))
    }
}

type Selection = OnceCell<Result<Provider, DiagnosticSet>>;

// One command or library migration uses one admission for every fragment.
// A subsequent operation on the same thread checks the current project lock.
thread_local! {
    static SELECTION: RefCell<Option<Selection>> = const { RefCell::new(None) };
}

/// Use one lazily selected, digest-verified provider for a storage operation.
pub fn with_provider_session<T>(run: impl FnOnce() -> T) -> T {
    if SELECTION.with(|slot| slot.borrow().is_some()) {
        return run();
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SELECTION.set(None);
        }
    }
    SELECTION.set(Some(OnceCell::new()));
    let _reset = Reset;
    run()
}

pub(crate) fn call(operation: &str, input: Value) -> Result<Value, DiagnosticSet> {
    let response = with_provider_session(|| {
        SELECTION.with(|slot| {
            let scope = slot.borrow();
            let selection = scope.as_ref().expect("storage provider session is active");
            let provider = selection
                .get_or_init(Provider::select)
                .as_ref()
                .map_err(Clone::clone)?;
            provider.invoke(operation, input)
        })
    })?;
    if let Some(error) = response.get("error") {
        let rule = if error["kind"] == "render" {
            diagnostic::RENDER_UNSUPPORTED
        } else {
            diagnostic::MAPPING_INVALID
        };
        return Err(diagnostic::rule_invalid(
            rule,
            error["detail"].as_str().unwrap_or("provider-refused"),
            None,
        ));
    }
    response
        .get("value")
        .cloned()
        .ok_or_else(|| provider_error("provider-response"))
}
pub(crate) fn render_statements(
    statements: &[Value],
) -> Result<Vec<(String, Option<String>)>, DiagnosticSet> {
    if statements.is_empty() {
        return Ok(Vec::new());
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RenderedStatement {
        forward: String,
        inverse: Option<String>,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RenderedBatch {
        statements: Vec<RenderedStatement>,
    }
    let value = call(
        "storage.render-statements",
        json!({"statements": statements}),
    )?;
    let batch: RenderedBatch = serde_json::from_value(value).map_err(|_| {
        diagnostic::rule_invalid(diagnostic::MAPPING_INVALID, "provider-response", None)
    })?;
    if batch.statements.len() != statements.len()
        || batch.statements.iter().any(|s| s.forward.is_empty())
    {
        return Err(diagnostic::rule_invalid(
            diagnostic::MAPPING_INVALID,
            "provider-response",
            None,
        ));
    }
    Ok(batch
        .statements
        .into_iter()
        .map(|s| (s.forward, s.inverse))
        .collect())
}
pub(crate) fn normalize_defaults(expressions: &[String]) -> Result<Vec<String>, DiagnosticSet> {
    if expressions.is_empty() {
        return Ok(Vec::new());
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NormalizedBatch {
        expressions: Vec<String>,
    }
    let value = call(
        "storage.normalize-default",
        json!({"expressions": expressions}),
    )?;
    let batch: NormalizedBatch = serde_json::from_value(value).map_err(|_| {
        diagnostic::rule_invalid(diagnostic::MAPPING_INVALID, "provider-response", None)
    })?;
    if batch.expressions.len() != expressions.len() {
        return Err(diagnostic::rule_invalid(
            diagnostic::MAPPING_INVALID,
            "provider-response",
            None,
        ));
    }
    Ok(batch.expressions)
}
pub(crate) fn text(operation: &str, input: Value) -> Result<String, DiagnosticSet> {
    call(operation, input)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| {
            diagnostic::rule_invalid(diagnostic::MAPPING_INVALID, "provider-response", None)
        })
}
pub(crate) fn policies(value: &Policies) -> Value {
    json!({"json":value.json().key(),"enum":value.enum_policy().key(),"array":value.array().key()})
}
pub(crate) fn domain_type(value: &DomainType) -> Value {
    match value {
        DomainType::Boolean => json!({"name":"boolean"}),
        DomainType::Integer => json!({"name":"integer"}),
        DomainType::Text => json!({"name":"text"}),
        DomainType::Uuid => json!({"name":"uuid"}),
        DomainType::Date => json!({"name":"date"}),
        DomainType::Timestamp => json!({"name":"timestamp"}),
        DomainType::Binary => json!({"name":"binary"}),
        DomainType::Json => json!({"name":"json"}),
        DomainType::Decimal { precision, scale } => {
            json!({"name":"decimal","precision":precision,"scale":scale})
        }
        DomainType::String { length } => json!({"name":"string","length":length}),
        DomainType::Enum { members } => json!({"name":"enum","members":members}),
        DomainType::Array { element, .. } => json!({"name":"array","element":domain_type(element)}),
    }
}
fn literal(value: &Literal) -> Value {
    match value {
        Literal::Boolean(v) => json!({"kind":"boolean","value":v}),
        Literal::Integer(v) => json!({"kind":"integer","value":v.to_string()}),
        Literal::Decimal(v) => json!({"kind":"decimal","value":v}),
        Literal::Text(v) => json!({"kind":"text","value":v}),
    }
}
pub(crate) fn default(value: &FieldDefault) -> Value {
    match value {
        FieldDefault::Literal(v) => json!({"kind":"literal","value":literal(v)}),
        FieldDefault::Now => json!({"kind":"now"}),
        FieldDefault::UuidGenerate => json!({"kind":"uuid_generate"}),
        FieldDefault::Sequence { column } => json!({"kind":"sequence","ref":column.as_str()}),
    }
}
pub(crate) fn predicates(rows: &[ColumnPredicate]) -> Value {
    json!(rows.iter().map(|p|json!({"column":p.column().as_str(),"op":p.op().key(),"value":p.value().map(literal)})).collect::<Vec<_>>())
}
pub(crate) fn index(value: &Index) -> Value {
    json!({"name":value.name().map(|n|n.as_str()),"columns":value.columns().iter().map(|n|n.as_str()).collect::<Vec<_>>(),"unique":value.unique(),"where":value.where_().map(|rows|predicates(rows))})
}
pub(crate) fn column(value: &DerivedColumn) -> Value {
    json!({"name":value.name().as_str(),"type":value.storage_type(),"nullable":value.nullable(),"origin":value.origin().key(),"generated":value.generated_kind().map(|k|k.key()),"default":value.default().map(default)})
}
pub(crate) fn profile(value: &StorageEngineAttachment) -> Result<Value, DiagnosticSet> {
    serde_json::from_str(&value.canonical_bytes()?).map_err(|_| {
        diagnostic::rule_invalid(diagnostic::MAPPING_INVALID, "profile-undecodable", None)
    })
}
pub(crate) fn table(attachment: &StorageProjectionAttachment, table: &DerivedTable) -> Value {
    let columns = table
        .columns()
        .iter()
        .map(|c| {
            let mut value = column(c);
            if c.origin().key() == "field" {
                if let Some(field) = attachment.entity(table.entity()).and_then(|e| {
                    e.fields()
                        .iter()
                        .find(|f| f.name().as_str() == c.name().as_str())
                }) {
                    value["sourceType"] = domain_type(field.field_type());
                }
            }
            value
        })
        .collect::<Vec<_>>();
    let checks = attachment
        .projections()
        .iter()
        .find(|p| p.namespace().key() == "postgres")
        .and_then(|p| p.tables().iter().find(|t| t.entity() == table.entity()))
        .map(|t| {
            t.checks()
                .iter()
                .map(|c| json!({"name":c.name().as_str(),"predicates":predicates(c.predicates())}))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({"table":table.table().as_str(),"entity":table.entity().as_str(),"columns":columns,"primaryKey":table.primary_key().iter().map(|n|n.as_str()).collect::<Vec<_>>(),"checks":checks,"enumMembers":super::postgres::ddl::declared_enum_members(attachment,table),"indexes":table.indexes().iter().map(index).collect::<Vec<_>>(),"foreignKeys":table.foreign_keys().iter().map(|f|json!({"column":f.column().as_str(),"referencesTable":f.references_table().as_str(),"onDelete":f.on_delete().key()})).collect::<Vec<_>>()})
}
pub(crate) fn join(value: &DerivedJoin) -> Value {
    json!({"table":value.table().as_str(),"columns":value.columns().iter().map(column).collect::<Vec<_>>(),"uniquePair":value.unique_pair(),"onOwnerDelete":value.on_owner_delete().key(),"onTargetDelete":value.on_target_delete().key()})
}
pub(crate) fn projection(
    attachment: &StorageProjectionAttachment,
    projection: &DerivedProjection,
) -> Value {
    let joins = projection
        .joins()
        .iter()
        .map(|j| {
            let mut value = join(j);
            value["references"] = json!([true, false]
                .iter()
                .map(|owner| super::postgres::ddl::referenced_join_target(
                    attachment, projection, j, *owner
                )
                .map(|(t, k)| json!({"table":t.as_str(),"column":k.as_str()})))
                .collect::<Vec<_>>());
            value
        })
        .collect::<Vec<_>>();
    json!({"tables":projection.tables().iter().map(|t|table(attachment,t)).collect::<Vec<_>>(),"joins":joins})
}
