//! Internal interface for the kernel and the services that emit diagnostics.
//! The public facade exposes the result types, but not these constructors.

use crate::diagnostics::{
    self,
    types::{clean_token, limits},
    DataValue, Diagnostic, DiagnosticId, DiagnosticRegistry, DiagnosticSchemaVersion,
    DiagnosticSet, MessageId, SourceLocation,
};
use crate::result::{from_ids, Status};

/// Why one diagnostic could not be built from its registry entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BuildError {
    /// The embedded registry itself failed validation.
    Registry,
    /// The rule id is not registered.
    UnknownRule(String),
    /// The rule exists but is not currently emitted.
    Inactive(String),
}

/// Resolve the registry entry and construct one fully validated diagnostic.
///
/// `message`, `code`, `severity`, and `category` always come from the
/// registry; callers never supply rendered text.
pub fn build(
    id: &str,
    symbol: Option<String>,
    source: Option<SourceLocation>,
    data: diagnostics::DataObject,
) -> Result<Diagnostic, BuildError> {
    let predecessor = DiagnosticRegistry::embedded().map_err(|_| BuildError::Registry)?;
    let registry = if predecessor.entry(id).is_some() {
        predecessor
    } else {
        let successor = DiagnosticRegistry::successor().map_err(|_| BuildError::Registry)?;
        if successor.entry(id).is_some() {
            successor
        } else {
            // The merged 0.8.0 union registry covers the format, adoption,
            // portability, worklog-changelog, managed, module-api,
            // tasklink, search, change, and mcp families; every family
            // accessor parses the same bytes.
            DiagnosticRegistry::mcp_successor().map_err(|_| BuildError::Registry)?
        }
    };
    let entry = registry
        .entry(id)
        .ok_or_else(|| BuildError::UnknownRule(id.to_owned()))?;
    if entry.lifecycle() != diagnostics::registry::Lifecycle::Active {
        return Err(BuildError::Inactive(id.to_owned()));
    }
    Ok(Diagnostic {
        schema_version: DiagnosticSchemaVersion::Current,
        registry_version: registry.registry_version().to_owned(),
        id: DiagnosticId::new(id).ok_or(BuildError::Registry)?,
        code: diagnostics::id::DiagnosticCode::new(entry.code().to_owned())
            .ok_or(BuildError::Registry)?,
        severity: entry.default_severity(),
        category: entry.category(),
        message_id: MessageId::new(entry.id().to_owned()).ok_or(BuildError::Registry)?,
        message: entry.default_message().to_owned(),
        symbol,
        source,
        data,
        related_locations: Vec::new(),
        causes: Vec::new(),
        fixes: Vec::new(),
        metadata: diagnostics::ProviderMetadata::new(),
    })
}

/// Construct one source location from optional path and range parts.
pub fn source_location(
    path: Option<String>,
    range: Option<diagnostics::Range>,
) -> Option<SourceLocation> {
    if path.is_none() && range.is_none() {
        return None;
    }
    Some(SourceLocation { path, range })
}

/// Bound a token to [`limits::TOKEN_BYTES`] bytes on a char boundary after
/// cleaning; hostile input never scales the diagnostic envelope.
pub fn bound_token(text: &str) -> String {
    let cleaned = clean_token(text);
    if cleaned.len() <= limits::TOKEN_BYTES {
        return cleaned;
    }
    let mut bound = limits::TOKEN_BYTES;
    while !cleaned.is_char_boundary(bound) {
        bound -= 1;
    }
    cleaned[..bound].to_owned()
}

/// One `DataValue::Token` that honors the bounded-token invariant: `text`
/// is cleaned and capped to [`limits::TOKEN_BYTES`] bytes before it may
/// enter a wire item, whatever its (possibly attacker-controlled) origin.
pub fn token_value(text: &str) -> DataValue {
    DataValue::Token(bound_token(text))
}

/// Build one registered singleton set; a registry failure collapses to an
/// empty set rather than panicking (double developer fault).
pub fn singleton_set(id: &str) -> DiagnosticSet {
    from_ids(&[id], Status::Invalid).unwrap_or_else(|_| DiagnosticSet::empty())
}
