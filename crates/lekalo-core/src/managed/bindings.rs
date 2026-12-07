//! Extension binding resolution: the real pinned implementation behind a
//! custom/foreign extension selection (issue #41).
//!
//! `validated: true` on a coverage row is evidence, not authority. The
//! selection resolves only when the pinned binding names a real project
//! file whose exact bytes carry the pinned `contractDigest` **and**
//! actually export the declared symbol with a callable value (finding
//! 6): a hash-correct file without the export is unresolved. The bound
//! implementation stays maintained source: the managed lane renders its
//! explicit invocation in the generated implementation and test, but
//! never owns, regenerates, or cleans those bytes.

use super::fs;
use super::wire::{Coverage, TargetAssignment};
use super::{DomainResult, EXTENSION_UNRESOLVED};

fn unresolved(symbol: &str, reason: &str) -> DomainResult {
    super::diagnostic::failure(
        EXTENSION_UNRESOLVED,
        &[("requirement", symbol), ("reason", reason)],
    )
}

/// The project-relative file of one binding spelling: the binding is a
/// project-relative path, optionally followed by `#symbol`. The file part
/// must be a safe project-relative coordinate.
pub fn binding_file(binding: &str) -> Option<&str> {
    let file = binding.split('#').next()?;
    if !super::rel_path(file) {
        return None;
    }
    Some(file)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingInspection {
    callable: bool,
}

/// Resolve validated selections against their exact project bytes. The target's
/// selected runtime owns native naming and recognition of callable exports.
pub fn resolve(
    root: &std::path::Path,
    target: &TargetAssignment,
    coverage: &Coverage,
) -> Result<(), DomainResult> {
    let mut inspector = None;
    for check in coverage.extensions.iter().filter(|check| check.validated) {
        let file =
            binding_file(&check.binding).ok_or_else(|| unresolved(&check.symbol, "binding"))?;
        let export = check.binding.split_once('#').map(|(_, export)| export);
        if export == Some("") {
            return Err(unresolved(&check.symbol, "symbol"));
        }
        let bytes = fs::read_inspection_source(root, file)
            .map_err(|_| unresolved(&check.symbol, "unresolved"))?
            .ok_or_else(|| unresolved(&check.symbol, "missing"))?;
        if super::digest(&bytes) != check.contract_digest {
            return Err(unresolved(&check.symbol, "stale"));
        }
        let service = match &inspector {
            Some(service) => service,
            None => inspector.insert(super::canonical::select(root, &target.target)?),
        };
        let request = serde_json::json!({
            "path": file, "symbol": check.symbol, "exportName": export,
        });
        let result = service
            .inspect_source(
                "managed.inspectBinding",
                request,
                &bytes,
                &check.contract_digest,
            )
            .map_err(|_| unresolved(&check.symbol, "binding-inspection"))?;
        let inspection: BindingInspection = serde_json::from_value(result)
            .map_err(|_| unresolved(&check.symbol, "binding-inspection"))?;
        if !inspection.callable {
            return Err(unresolved(&check.symbol, "export"));
        }
    }
    Ok(())
}
