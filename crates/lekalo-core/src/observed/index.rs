//! The observed index service (issue #39): merging adapter scans,
//! explicit bindings, confirmation, attachments, staleness, and the
//! confined canonical store.
//!
//! Determinism contract: one (index, scan, tree) state produces one
//! receipt and one set of canonical bytes. The index lives at
//! `.lekalo/import/observed/index.json` inside the accepted
//! `lekalo.observed-model-draft` authority home; every mutation rewrites
//! it atomically from a fully recomputed state, and every read verifies
//! the exact canonical re-rendering before the index is used.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::diagnostics::DiagnosticSet;

use crate::project_fs::Fs;

use super::diagnostic;
use super::types::{
    AdapterIdentity, BindingState, BindingStatus, Confidence, EndpointRecord, HistoryEntry,
    HistoryEvent, ObservedIndex, PromotionReceipt, Provenance, SchemaRecord, SourceLocation,
    SymbolRecord, TestBindingRecord,
};
use super::version;
use super::wire;

/// The maximum source file accepted for fingerprinting; larger sources
/// record `unknown` evidence instead of a truncated digest.
const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Receipts
// ---------------------------------------------------------------------------

/// The receipt of `observe update` (a merged adapter scan).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UpdateReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub mode: &'static str,
    pub project: String,
    pub revision: String,
    pub adapter: String,
    pub symbols: usize,
    pub endpoints: usize,
    pub schemas: usize,
    pub explicit: usize,
    pub confirmed: usize,
    pub inferred: usize,
    pub stale: usize,
    pub promoted: usize,
    pub moved: Vec<String>,
    pub staled: Vec<String>,
}

/// The receipt of `observe bind`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BindReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub mode: &'static str,
    pub symbol: String,
    pub binding: BindingStatus,
    pub state: BindingState,
}

/// The receipt of `observe confirm`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConfirmReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub mode: &'static str,
    pub symbol: String,
    pub binding: BindingStatus,
}

/// The receipt of `observe attach`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AttachReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub mode: &'static str,
    pub symbol: String,
    pub native_tests: Vec<String>,
    pub gates: Vec<String>,
}

/// The receipt of a current `observe check` (no stale binding).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StalenessReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub mode: &'static str,
    pub symbols: usize,
    pub current: usize,
    pub unknown: usize,
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

/// Read the persisted index, if any; a present index must be the exact
/// canonical rendering.
pub fn load_index(ctx: &super::ObservedContext) -> Result<Option<ObservedIndex>, DiagnosticSet> {
    let fs = Fs::open(&ctx.root).map_err(|_| diagnostic::index_io_set("root-unreadable"))?;
    let bytes = match fs.read_file_opt(
        ".lekalo/import/observed",
        "index.json",
        version::MAX_INDEX_BYTES,
    ) {
        Ok(Some(bytes)) => bytes,
        Ok(None) | Err(crate::project_fs::FsErrorKind::NotFound) => return Ok(None),
        Err(_) => return Err(diagnostic::index_io_set("index-unreadable")),
    };
    let index = parse_index(&bytes)?;
    if index.project != model_project(ctx) {
        return Err(diagnostic::index_io_set("project-mismatch"));
    }
    Ok(Some(index))
}

/// Parse and fully validate index bytes: closed wire, canonical
/// re-rendering equality, and bounds.
pub fn parse_index(bytes: &[u8]) -> Result<ObservedIndex, DiagnosticSet> {
    if bytes.len() > version::MAX_INDEX_BYTES {
        return Err(diagnostic::scan_limit_set("index-bytes", bytes.len()));
    }
    let index: ObservedIndex =
        serde_json::from_slice(bytes).map_err(|_| diagnostic::index_io_set("index-malformed"))?;
    let legacy_http = index.schema_version == version::HTTP_INDEX_SCHEMA_VERSION
        && index.identity == version::HTTP_INDEX_IDENTITY;
    let generic_inventory = index.schema_version == version::EVIDENCE_INDEX_SCHEMA_VERSION
        && index.identity == version::EVIDENCE_INDEX_IDENTITY;
    let http_inventory = legacy_http || (generic_inventory && index.http_projection.is_some());
    let native_inventory = (index.schema_version == version::SOURCE_INDEX_SCHEMA_VERSION
        && index.identity == version::SOURCE_INDEX_IDENTITY)
        || http_inventory
        || generic_inventory
        || (index.schema_version == version::NATIVE_INDEX_SCHEMA_VERSION
            && index.identity == version::NATIVE_INDEX_IDENTITY);
    let predecessor = index.schema_version == version::SCHEMA_VERSION
        && index.identity == version::INDEX_IDENTITY;
    let native_checks_ok = if native_inventory {
        let symbol_ids: HashSet<&str> = index.symbols.iter().map(|s| s.id.as_str()).collect();
        super::types::native_evidence_valid(&index.native_symbols, &index.binding_evidence)
            && !index
                .binding_evidence
                .iter()
                .any(|e| !symbol_ids.contains(e.symbol.as_str()))
            && crate::native_symbols::valid_uncertainty_for(
                &index.native_uncertainty,
                http_inventory,
            )
    } else {
        true
    };
    let endpoints_ok = if index.endpoints.iter().any(|e| e.http_evidence.is_some()) {
        let native_paths: HashMap<&str, &str> = index
            .native_symbols
            .iter()
            .map(|n| (n.native.as_str(), n.path.as_str()))
            .collect();
        let binding_pairs: HashSet<(&str, &str)> = index
            .binding_evidence
            .iter()
            .map(|b| (b.symbol.as_str(), b.native.as_str()))
            .collect();
        !index.endpoints.iter().any(|endpoint| {
            endpoint.http_evidence.as_ref().is_some_and(|e| {
                !http_inventory
                    || !e.valid()
                    || e.method != endpoint.method
                    || e.path != endpoint.path
                    || !binding_pairs
                        .contains(&(endpoint.symbol.as_str(), e.handler_native.as_str()))
                    || [&e.handler_native, &e.application_native].iter().any(|id| {
                        native_paths
                            .get(id.as_str())
                            .is_none_or(|path| !e.sources.iter().any(|s| s.path == *path))
                    })
            })
        })
    } else {
        true
    };
    if (!native_inventory && !predecessor)
        || index.mode != version::MODE
        || (generic_inventory && !super::evidence::valid_index(&index))
        || (!generic_inventory
            && (index.evidence_groups.is_some() || index.http_projection.is_some()))
        || (predecessor
            && (!index.native_symbols.is_empty()
                || !index.binding_evidence.is_empty()
                || !index.native_uncertainty.is_empty()))
        || !native_checks_ok
        || !endpoints_ok
    {
        return Err(diagnostic::index_io_set("index-identity"));
    }
    let canonical = canonical_bytes(&index)?;
    if canonical.as_bytes() != bytes {
        return Err(diagnostic::index_io_set("index-noncanonical"));
    }
    Ok(index)
}

/// The canonical JSON bytes of one index (compact, fixed key order,
/// sorted records).
pub fn canonical_bytes(index: &ObservedIndex) -> Result<String, DiagnosticSet> {
    let bytes = serde_json::to_string(index)
        .map_err(|_| diagnostic::index_io_set("index-unserializable"))?;
    if bytes.len() > version::MAX_INDEX_BYTES {
        return Err(diagnostic::scan_limit_set("index-bytes", bytes.len()));
    }
    Ok(bytes)
}

/// The `sha256:<hex>` digest of the exact index bytes.
pub fn index_digest(index: &ObservedIndex) -> Result<String, DiagnosticSet> {
    Ok(sha256_hex(canonical_bytes(index)?.as_bytes()))
}

/// Persist the index canonically and atomically.
pub(crate) fn save_index(
    ctx: &super::ObservedContext,
    index: &ObservedIndex,
) -> Result<(), DiagnosticSet> {
    let bytes = canonical_bytes(index)?;
    super::store::write_confined(
        &ctx.root,
        ".lekalo/import/observed",
        "index.json",
        bytes.as_bytes(),
    )
}

/// The one-segment project id of the loaded model.
fn model_project(ctx: &super::ObservedContext) -> String {
    ctx.model
        .project
        .as_ref()
        .map(|project| project.id.clone())
        .unwrap_or_default()
}

/// The declared module ids of the loaded model.
fn model_modules(ctx: &super::ObservedContext) -> HashSet<&str> {
    ctx.model
        .modules
        .iter()
        .map(|module| module.id.as_str())
        .collect()
}
// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

/// Merge one adapter scan into the observed index (or create the index).
///
/// Merge rules, in order: scanned symbols refresh or create their
/// records; a scanned symbol recorded under a stable key survives a
/// source move (the path change is history, never a break); explicit and
/// confirmed statuses survive every scan (a scan never downgrades a
/// user-owned fact); recorded symbols the scan no longer reports become
/// stale; endpoints and schemas are replaced wholesale from the scan.
pub fn update_index(
    ctx: &super::ObservedContext,
    scan_bytes: &[u8],
) -> Result<UpdateReceipt, DiagnosticSet> {
    let scan = wire::parse_scan(scan_bytes, ctx.model.model_version)?;
    merge_index(ctx, scan, None, None)
}

pub(super) fn update_admitted_with_cache(
    ctx: &super::ObservedContext,
    scan_bytes: &[u8],
    evidence: super::evidence::Admitted,
    fingerprints: &mut FingerprintCache<'_>,
) -> Result<UpdateReceipt, DiagnosticSet> {
    let scan = wire::parse_scan(scan_bytes, ctx.model.model_version)?;
    merge_index(ctx, scan, Some(evidence), Some(fingerprints))
}

pub(super) fn lock_index(
    ctx: &super::ObservedContext,
) -> Result<crate::project_writer::WriterLock, DiagnosticSet> {
    crate::project_writer::WriterLock::acquire(&ctx.root)
        .map_err(|_| diagnostic::index_io_set("writer-lock-held"))
}

fn merge_index(
    ctx: &super::ObservedContext,
    scan: super::types::ScanDocument,
    evidence: Option<super::evidence::Admitted>,
    fingerprints: Option<&mut FingerprintCache<'_>>,
) -> Result<UpdateReceipt, DiagnosticSet> {
    let modules = model_modules(ctx);
    for symbol in &scan.symbols {
        let module = ObservedModule::of(&symbol.id);
        if !modules.contains(&module.as_str()) {
            return Err(diagnostic::unknown_module_set(&module));
        }
    }
    let _guard = lock_index(ctx)?;
    let previous = load_index(ctx)?;
    if let Some(existing) = &previous {
        if existing.evidence_groups.is_some() {
            if evidence.is_none() {
                return Err(diagnostic::scan_invalid_set(
                    "evidence-inventory-downgrade",
                    None,
                ));
            }
            if existing.target != scan.target || existing.profile != scan.profile {
                return Err(diagnostic::scan_invalid_set(
                    "evidence-scope-mismatch",
                    None,
                ));
            }
        }
        if let Some(evidence) = &evidence {
            if existing.schema_version == version::HTTP_INDEX_SCHEMA_VERSION
                && (evidence.http_coverage()
                    != Some(crate::target_protocol::scan_evidence::Coverage::Complete)
                    || existing.target != scan.target
                    || existing.profile != scan.profile)
            {
                return Err(diagnostic::scan_invalid_set(
                    "evidence-http-migration-required",
                    None,
                ));
            }
            if existing.http_projection.is_some()
                && existing.http_projection != evidence.http_projection
            {
                return Err(diagnostic::scan_invalid_set(
                    "http-projection-downgrade",
                    None,
                ));
            }
        }
        if existing.project != scan.project {
            return Err(diagnostic::scan_invalid_set("project-mismatch", None));
        }
        // The declared target (issue #42) is set once: a later scan
        // naming a different target refuses instead of silently mixing
        // bindings from two targets in one registry.
        if let Some(target) = &scan.target {
            if let Some(existing_target) = &existing.target {
                if existing_target != target {
                    return Err(diagnostic::scan_invalid_set("target-mismatch", None));
                }
            }
        }
    }
    if scan.profile.is_some() && scan.target.is_none() {
        return Err(diagnostic::scan_invalid_set("profile-without-target", None));
    }

    let mut index = ObservedIndex::empty(
        &scan.project,
        AdapterIdentity {
            id: scan.adapter.id.clone(),
            version: scan.adapter.version.clone(),
            digest: scan.adapter.digest.clone(),
        },
        &scan.revision,
    );
    // Upgrading requires a successful explicitly versioned scan. Never
    // downgrade a native inventory through a predecessor response.
    if !scan.native_inventory
        && previous
            .as_ref()
            .is_some_and(|p| version::native_index(&p.schema_version))
    {
        return Err(diagnostic::scan_invalid_set(
            "native-inventory-downgrade",
            None,
        ));
    }
    let keep_source_format = previous
        .as_ref()
        .is_some_and(|p| p.schema_version == version::SOURCE_INDEX_SCHEMA_VERSION);
    let source_format = scan.case_preserving_paths || keep_source_format;
    if scan.native_inventory {
        index.schema_version = if scan.http_inventory {
            version::HTTP_INDEX_SCHEMA_VERSION
        } else if source_format {
            version::SOURCE_INDEX_SCHEMA_VERSION
        } else {
            version::NATIVE_INDEX_SCHEMA_VERSION
        }
        .to_owned();
        index.identity = if scan.http_inventory {
            version::HTTP_INDEX_IDENTITY
        } else if source_format {
            version::SOURCE_INDEX_IDENTITY
        } else {
            version::NATIVE_INDEX_IDENTITY
        }
        .to_owned();
        index.native_symbols = scan.native_symbols.clone();
        index.binding_evidence = scan.binding_evidence.clone();
        index.native_uncertainty = scan.native_uncertainty.clone();
    }
    if !scan.http_inventory
        && previous
            .as_ref()
            .is_some_and(|p| p.schema_version == version::HTTP_INDEX_SCHEMA_VERSION)
    {
        return Err(diagnostic::scan_invalid_set(
            "http-inventory-downgrade",
            None,
        ));
    }

    let mut moved: Vec<String> = Vec::new();
    let mut staled: Vec<String> = Vec::new();
    let mut scanned_keys: HashMap<&str, &super::types::ScanSymbol> = HashMap::new();

    for symbol in &scan.symbols {
        scanned_keys.insert(symbol.id.as_str(), symbol);
    }
    // Records the scan no longer reports become stale, never silent.
    if let Some(existing) = &previous {
        for record in &existing.symbols {
            if !scanned_keys.contains_key(record.id.as_str()) {
                let mut stale_record = record.clone();
                stale_record.state = BindingState::Stale;
                stale_record.history.push(HistoryEntry {
                    event: HistoryEvent::Staled,
                    revision: scan.revision.clone(),
                    from: stale_record.location.as_ref().map(|l| l.path.clone()),
                    to: None,
                });
                trim_history(&mut stale_record);
                index.symbols.push(stale_record);
                staled.push(record.id.clone());
            }
        }
    }
    let previous_by_id: HashMap<&str, &SymbolRecord> = previous
        .as_ref()
        .map(|existing| {
            existing
                .symbols
                .iter()
                .map(|record| (record.id.as_str(), record))
                .collect()
        })
        .unwrap_or_default();
    let rule_fact_indexes = match (&evidence, &previous) {
        (Some(ev), Some(prev)) => {
            let prior_native_paths: std::collections::BTreeMap<&str, &str> = prev
                .native_symbols
                .iter()
                .map(|node| (node.native.as_str(), node.path.as_str()))
                .collect();
            let current_native_paths: std::collections::BTreeMap<&str, &str> = scan
                .native_symbols
                .iter()
                .map(|node| (node.native.as_str(), node.path.as_str()))
                .collect();
            Some((
                super::evidence::RuleFactIndex::new(
                    prev.evidence_groups.as_deref().unwrap_or_default(),
                ),
                prior_native_paths,
                ev.rule_fact_index(),
                current_native_paths,
            ))
        }
        _ => None,
    };
    for symbol in &scan.symbols {
        let previous_record = previous_by_id.get(symbol.id.as_str()).copied();
        if let (
            Some(evidence),
            Some((prior_rules, prior_native_paths, current_rules, current_native_paths)),
            Some(old),
        ) = (&evidence, &rule_fact_indexes, previous_record)
        {
            if old.status != BindingStatus::Inferred || old.promoted {
                if let Some(unchanged) = evidence.owned_binding_current_indexed(
                    prior_rules,
                    prior_native_paths,
                    current_rules,
                    current_native_paths,
                    old,
                    symbol,
                    &scan.binding_evidence,
                ) {
                    let mut retained = old.clone();
                    if old.status == BindingStatus::Confirmed && !old.promoted && !unchanged {
                        retained.state = BindingState::Stale;
                        retained.candidates = symbol.candidates.clone();
                        if old.state != BindingState::Stale {
                            retained.history.push(HistoryEntry {
                                event: HistoryEvent::Staled,
                                revision: scan.revision.clone(),
                                from: old.location.as_ref().map(|location| location.path.clone()),
                                to: None,
                            });
                            trim_history(&mut retained);
                        }
                        staled.push(old.id.clone());
                    }
                    index.symbols.push(retained);
                    continue;
                }
            }
        }
        if scan.http_inventory {
            if let Some(old) = previous_record
                .filter(|old| old.status != BindingStatus::Inferred && old.kind != symbol.kind)
            {
                let mut stale = old.clone();
                stale.state = BindingState::Stale;
                stale.candidates.clear();
                staled.push(stale.id.clone());
                index.symbols.push(stale);
                continue;
            }
        }
        let record = merge_symbol(
            symbol,
            previous_record,
            &scan.adapter,
            &scan.revision,
            &mut moved,
            &mut staled,
        );
        index.symbols.push(record);
    }
    index.symbols.sort_by(|left, right| left.id.cmp(&right.id));

    index.target = scan.target.clone();
    index.profile = scan.profile.clone();
    index.endpoints = scan
        .endpoints
        .iter()
        .map(|endpoint| EndpointRecord {
            id: endpoint.id.clone(),
            method: endpoint.method.clone(),
            path: endpoint.path.clone(),
            symbol: endpoint.symbol.clone(),
            http_evidence: endpoint.http_evidence.clone(),
        })
        .collect();
    index
        .endpoints
        .sort_by(|left, right| left.id.cmp(&right.id));
    index.schemas = scan
        .schemas
        .iter()
        .map(|schema| SchemaRecord {
            id: schema.id.clone(),
            kind: schema.kind,
            symbol: schema.symbol.clone(),
            digest: schema.digest.clone(),
        })
        .collect();
    index.schemas.sort_by(|left, right| left.id.cmp(&right.id));
    // Native test bindings (issue #42) are replaced wholesale from the
    // scan; every binding starts current when it carries a fingerprint
    // and unknown when it carries none (missing evidence is unknown,
    // never absence).
    index.test_bindings = scan
        .test_bindings
        .iter()
        .map(|binding| TestBindingRecord {
            id: binding.id.clone(),
            symbol: binding.symbol.clone(),
            path: binding.path.clone(),
            fingerprint: binding.fingerprint.clone(),
            state: if binding.fingerprint.is_some() {
                BindingState::Current
            } else {
                BindingState::Unknown
            },
        })
        .collect();
    index
        .test_bindings
        .sort_by(|left, right| (&left.id, &left.symbol).cmp(&(&right.id, &right.symbol)));

    if let Some(evidence) = evidence {
        index.schema_version = version::EVIDENCE_INDEX_SCHEMA_VERSION.to_owned();
        index.identity = version::EVIDENCE_INDEX_IDENTITY.to_owned();
        index.http_projection = evidence.http_projection.clone();
        let previous_groups = previous
            .as_ref()
            .and_then(|i| i.evidence_groups.as_deref())
            .unwrap_or_default();
        let merged = match fingerprints {
            Some(cache) => evidence.merge_with_cache(cache, previous_groups),
            None => evidence.merge(&ctx.root, previous_groups),
        }
        .map_err(|detail| diagnostic::scan_invalid_set(detail, None))?;
        index.evidence_groups = Some(merged);
        if !super::evidence::valid_index(&index) {
            return Err(diagnostic::scan_invalid_set("evidence-index-invalid", None));
        }
    }
    // HTTP and generic evidence have separate versioned path contracts. A
    // retained location or history row must still fit the destination format.
    if keep_source_format && index.schema_version != version::SOURCE_INDEX_SCHEMA_VERSION {
        for record in &index.symbols {
            let mut paths = record
                .location
                .iter()
                .map(|l| &l.path)
                .chain(record.candidates.iter().map(|c| &c.path))
                .chain(
                    record
                        .history
                        .iter()
                        .flat_map(|h| h.from.iter().chain(&h.to)),
                );
            if paths.any(|path| crate::project_fs::path_violation(path).is_some()) {
                return Err(diagnostic::scan_invalid_set(
                    "source-path-downgrade",
                    Some(&record.id),
                ));
            }
        }
    }
    save_index(ctx, &index)?;
    Ok(receipt_of(
        &index,
        &scan.revision,
        &scan.adapter.id,
        moved,
        staled,
    ))
}

/// Merge one scanned symbol with its previous record. `staled` collects
/// the ids whose structural signature drifted on a user-owned binding
/// (issue #44 AC4): those records go stale pending reconfirmation.
fn merge_symbol(
    symbol: &super::types::ScanSymbol,
    previous: Option<&SymbolRecord>,
    adapter: &AdapterIdentity,
    revision: &str,
    moved: &mut Vec<String>,
    staled: &mut Vec<String>,
) -> SymbolRecord {
    let provenance = Provenance {
        origin: super::types::Origin::Observed,
        confidence: symbol.mapping,
        adapter: adapter.id.clone(),
        revision: revision.to_owned(),
    };
    let evidence = symbol.evidence.clone();
    let Some(record) = previous else {
        return SymbolRecord {
            id: symbol.id.clone(),
            kind: symbol.kind,
            stable_key: symbol.stable_key.clone(),
            location: symbol.location.clone(),
            fingerprint: symbol.fingerprint.clone(),
            status: BindingStatus::Inferred,
            // An evidence-free record (an ambiguous adapter mapping
            // with candidates only) has nothing to compare: unknown,
            // never current.
            state: if symbol.location.is_none() && symbol.fingerprint.is_none() {
                BindingState::Unknown
            } else {
                BindingState::Current
            },
            promoted: false,
            promotion: None,
            evidence,
            provenance,
            native_tests: Vec::new(),
            gates: Vec::new(),
            history: vec![HistoryEntry {
                event: HistoryEvent::Recorded,
                revision: revision.to_owned(),
                from: None,
                to: symbol.location.as_ref().map(|l| l.path.clone()),
            }],
            candidates: symbol.candidates.clone(),
        };
    };
    let mut next = record.clone();
    let previous_path = next.location.as_ref().map(|l| l.path.clone());
    let next_path = symbol.location.as_ref().map(|l| l.path.clone());
    let path_changed = previous_path != next_path && next_path.is_some();
    // Adapter resolution: the same stable key at a new path survives as a
    // move; without a stable key a path change is a stale break.
    let survived_move = path_changed
        && next.stable_key.is_some()
        && symbol.stable_key.as_deref() == next.stable_key.as_deref();
    if survived_move {
        moved.push(next.id.clone());
        next.history.push(HistoryEntry {
            event: HistoryEvent::Moved,
            revision: revision.to_owned(),
            from: previous_path.clone(),
            to: next_path.clone(),
        });
    }
    next.kind = symbol.kind;
    // Issue #44 AC4: for explicit/confirmed (user-owned) bindings, a
    // CHANGED structural signature is semantic-shape drift — the binding
    // must go stale pending reconfirmation. The recorded location and
    // file fingerprint are NOT silently refreshed to the scanned values:
    // the old facts stay on the record (the audit's file-truth gate keeps
    // reporting the drift), the new evidence is held in the candidate set
    // only, and the scan revision is recorded in history. Inferred
    // bindings keep the old behavior (they follow the scan).
    let signature_drift = next.status != BindingStatus::Inferred
        && next.evidence.signature.is_some()
        && symbol.evidence.signature.is_some()
        && next.evidence.signature != symbol.evidence.signature;
    if signature_drift {
        next.state = BindingState::Stale;
        next.history.push(HistoryEntry {
            event: HistoryEvent::Staled,
            revision: revision.to_owned(),
            from: previous_path.clone(),
            to: next_path,
        });
        staled.push(next.id.clone());
        // Keep the user-owned record's location/fingerprint/evidence
        // verbatim (never silently refreshed); expose the fresh scan as
        // candidate material for reconfirmation.
        next.candidates = symbol.candidates.clone();
        return next;
    }
    next.evidence = evidence;
    // A scan never downgrades a user-owned binding status, never erases
    // a user-owned fact's recorded location (an ambiguous scan carries
    // no single mapping at all), and never lets a user-owned fact gather
    // candidate sets (issue #42): the adapter's ambiguity material is
    // proposal material only.
    if next.status == BindingStatus::Inferred {
        if symbol.stable_key.is_some() {
            next.stable_key = symbol.stable_key.clone();
        }
        next.location = symbol.location.clone();
        next.fingerprint = symbol.fingerprint.clone();
        next.state = if next.location.is_none() && next.fingerprint.is_none() {
            BindingState::Unknown
        } else {
            BindingState::Current
        };
        next.provenance = provenance;
        next.candidates = symbol.candidates.clone();
    } else {
        // Explicit and confirmed facts refresh only from a concrete
        // mapping (the #39 stable-key move resolution); an ambiguous
        // scan leaves the recorded evidence untouched for the audit to
        // judge.
        if symbol.location.is_some() {
            if symbol.stable_key.is_some() {
                next.stable_key = symbol.stable_key.clone();
            }
            next.location = symbol.location.clone();
            next.fingerprint = symbol.fingerprint.clone();
        }
        next.state = if next.location.is_some() && next.fingerprint.is_some() {
            BindingState::Current
        } else if next.location.is_none() && next.fingerprint.is_none() {
            BindingState::Unknown
        } else {
            next.state
        };
        next.candidates = Vec::new();
    }
    next
}

/// Create or refresh an explicit binding (a user-owned fact).
pub fn bind_explicit(
    ctx: &super::ObservedContext,
    symbol_id: &str,
    stable_key: Option<&str>,
    path: &str,
    line: Option<u64>,
) -> Result<BindReceipt, DiagnosticSet> {
    let _guard = lock_index(ctx)?;
    let mut index = require_index(ctx)?;
    let position = index
        .symbols
        .iter()
        .position(|record| record.id == symbol_id)
        .ok_or_else(|| diagnostic::unknown_symbol_set(symbol_id))?;
    if let Some(key) = stable_key {
        if key.is_empty() || key.len() > 256 || key.chars().any(|c| c.is_control()) {
            return Err(diagnostic::scan_invalid_set("stable-key", Some(symbol_id)));
        }
    }
    let check_path = if index.schema_version == version::SOURCE_INDEX_SCHEMA_VERSION {
        crate::project_fs::source_path_violation
    } else {
        crate::project_fs::path_violation
    };
    if check_path(path).is_some() {
        return Err(diagnostic::scan_invalid_set(
            "location-path",
            Some(symbol_id),
        ));
    }
    let fs = Fs::open(&ctx.root).map_err(|_| diagnostic::index_io_set("root-unreadable"))?;
    let mut fingerprints = FingerprintCache::new(&fs);
    let mut route_index = RouteSourceIndex::new(&index);
    let native_paths: HashMap<&str, &str> = index
        .native_symbols
        .iter()
        .map(|n| (n.native.as_str(), n.path.as_str()))
        .collect();
    for route in index
        .endpoints
        .iter()
        .filter(|e| e.symbol == symbol_id)
        .filter_map(|e| e.http_evidence.as_ref())
    {
        if stable_key.unwrap_or(&route.handler_native) != route.handler_native
            || !route_index.is_current(&route.handler_native, &mut fingerprints)
            || native_paths.get(route.handler_native.as_str()) != Some(&path)
        {
            return Err(diagnostic::plan_mismatch_set("http-handler-source-drift"));
        }
    }
    let fingerprint = fingerprints.get_owned(path);
    let state = if fingerprint.is_some() {
        BindingState::Current
    } else {
        BindingState::Stale
    };
    let adapter_id = index.adapter.id.clone();
    let revision = index.revision.clone();
    let record = &mut index.symbols[position];
    let previous_path = record.location.as_ref().map(|l| l.path.clone());
    record.status = BindingStatus::Explicit;
    record.state = state;
    if let Some(key) = stable_key {
        record.stable_key = Some(key.to_owned());
    }
    record.location = Some(SourceLocation {
        path: path.to_owned(),
        line,
    });
    record.fingerprint = fingerprint.clone();
    // Review round 2, R-1: the file fingerprint lives in its proper
    // `fingerprint` field only. `evidence.signature` is structural-shape
    // truth carried by the 0.3.1 wire; writing a file hash here would
    // poison the F-1 drift comparison (file-hash vs structural-hash are
    // different domains and would always differ, falsely staling every
    // explicit binding on the next signature-carrying scan). The
    // structural signature, if the record carries one from a scan, is
    // preserved verbatim — the user's bind does not invent shape truth.
    record.evidence.signature = None;
    record.provenance = Provenance {
        origin: super::types::Origin::Declared,
        confidence: Confidence::Exact,
        adapter: adapter_id,
        revision: revision.clone(),
    };
    record.history.push(HistoryEntry {
        event: HistoryEvent::Bound,
        revision,
        from: previous_path,
        to: Some(path.to_owned()),
    });
    trim_history(record);
    let binding = record.status;
    let bound_state = record.state;
    save_index(ctx, &index)?;
    Ok(BindReceipt {
        status: "valid",
        operation: "bind",
        mode: version::MODE,
        symbol: symbol_id.to_owned(),
        binding,
        state: bound_state,
    })
}

/// Confirm an inferred binding; only inferred bindings confirm.
pub fn confirm_binding(
    ctx: &super::ObservedContext,
    symbol_id: &str,
) -> Result<ConfirmReceipt, DiagnosticSet> {
    let _guard = lock_index(ctx)?;
    let mut index = require_index(ctx)?;
    let position = index
        .symbols
        .iter()
        .position(|record| record.id == symbol_id)
        .ok_or_else(|| diagnostic::unknown_symbol_set(symbol_id))?;
    let fs = Fs::open(&ctx.root).map_err(|_| diagnostic::index_io_set("root-unreadable"))?;
    let mut fingerprints = FingerprintCache::new(&fs);
    let mut route_index = RouteSourceIndex::new(&index);
    if index
        .endpoints
        .iter()
        .filter(|e| e.symbol == symbol_id)
        .filter_map(|e| e.http_evidence.as_ref())
        .any(|route| !route_index.is_current(&route.handler_native, &mut fingerprints))
    {
        return Err(diagnostic::plan_mismatch_set("http-handler-source-drift"));
    }
    if index.evidence_groups.is_some() && index.symbols[position].candidates.len() > 1 {
        return Err(diagnostic::ambiguous_set(symbol_id, "ambiguous-candidates"));
    }
    let policy = super::evidence::Policy::load_for_index(&ctx.root, &index);
    if index.symbols[position]
        .stable_key
        .as_deref()
        .is_some_and(|native| {
            !super::evidence::candidate_sources_current_cached(
                &index,
                &mut fingerprints,
                native,
                policy.as_ref(),
            )
        })
    {
        return Err(diagnostic::plan_mismatch_set("candidate-source-drift"));
    }
    let revision = index.revision.clone();
    let record = &mut index.symbols[position];
    if record.status != BindingStatus::Inferred {
        return Err(diagnostic::confirm_refused_set(
            symbol_id,
            record.status.key(),
        ));
    }
    record.status = BindingStatus::Confirmed;
    record.provenance.origin = super::types::Origin::Observed;
    record.history.push(HistoryEntry {
        event: HistoryEvent::Confirmed,
        revision,
        from: None,
        to: None,
    });
    trim_history(record);
    let binding = record.status;
    save_index(ctx, &index)?;
    Ok(ConfirmReceipt {
        status: "valid",
        operation: "confirm",
        mode: version::MODE,
        symbol: symbol_id.to_owned(),
        binding,
    })
}

/// Attach native tests and gates to one observed symbol.
pub fn attach(
    ctx: &super::ObservedContext,
    symbol_id: &str,
    native_tests: &[String],
    gates: &[String],
) -> Result<AttachReceipt, DiagnosticSet> {
    let _guard = lock_index(ctx)?;
    let mut index = require_index(ctx)?;
    let position = index
        .symbols
        .iter()
        .position(|record| record.id == symbol_id)
        .ok_or_else(|| diagnostic::unknown_symbol_set(symbol_id))?;
    for id in native_tests.iter().chain(gates.iter()) {
        if !version::is_external_id(id) {
            return Err(diagnostic::scan_invalid_set("attachment-id", Some(id)));
        }
    }
    let record = &mut index.symbols[position];
    let mut tests = record.native_tests.clone();
    for test in native_tests {
        if !tests.contains(test) {
            tests.push(test.clone());
        }
    }
    tests.sort();
    if tests.len() > version::MAX_ATTACHMENTS {
        return Err(diagnostic::scan_limit_set("native-tests", tests.len()));
    }
    let mut attached_gates = record.gates.clone();
    for gate in gates {
        if !attached_gates.contains(gate) {
            attached_gates.push(gate.clone());
        }
    }
    attached_gates.sort();
    if attached_gates.len() > version::MAX_ATTACHMENTS {
        return Err(diagnostic::scan_limit_set("gates", attached_gates.len()));
    }
    if tests != record.native_tests || attached_gates != record.gates {
        record.native_tests = tests.clone();
        record.gates = attached_gates.clone();
        record.history.push(HistoryEntry {
            event: HistoryEvent::Attached,
            revision: index.revision.clone(),
            from: None,
            to: None,
        });
        trim_history(record);
        save_index(ctx, &index)?;
    }
    Ok(AttachReceipt {
        status: "valid",
        operation: "attach",
        mode: version::MODE,
        symbol: symbol_id.to_owned(),
        native_tests: tests,
        gates: attached_gates,
    })
}

/// The staleness gate: re-fingerprint every current binding against the
/// tree. Any stale binding is a fatal registered diagnostic set; a clean
/// index returns the receipt. Bindings without fingerprints are unknown,
/// never stale.
pub fn staleness(ctx: &super::ObservedContext) -> Result<StalenessReceipt, DiagnosticSet> {
    let index = require_index(ctx)?;
    let fs = Fs::open(&ctx.root).map_err(|_| diagnostic::index_io_set("root-unreadable"))?;
    let mut fingerprints = FingerprintCache::new(&fs);
    staleness_with_cache(&index, &mut fingerprints)
}

pub(super) fn staleness_with_cache(
    index: &ObservedIndex,
    fingerprints: &mut FingerprintCache<'_>,
) -> Result<StalenessReceipt, DiagnosticSet> {
    if !super::evidence::check_sources_cached(index, fingerprints) {
        return Err(diagnostic::scan_invalid_set("evidence-source-stale", None));
    }
    {
        let _span = crate::timings::span("observed.fingerprint");
        let mut paths: Vec<&str> = Vec::new();
        for endpoint in &index.endpoints {
            if let Some(route) = endpoint.http_evidence.as_ref() {
                for source in &route.sources {
                    paths.push(source.path.as_str());
                }
            }
        }
        for record in &index.symbols {
            if record.promoted {
                continue;
            }
            if index.evidence_groups.is_some()
                && record.status == BindingStatus::Confirmed
                && record.state == BindingState::Stale
            {
                continue;
            }
            if let (Some(_), Some(location)) = (&record.fingerprint, &record.location) {
                paths.push(location.path.as_str());
            }
        }
        fingerprints.prefetch(paths);
    }
    let mut endpoints_by_symbol: HashMap<&str, Vec<&str>> = HashMap::new();
    for endpoint in &index.endpoints {
        if let Some(route) = endpoint.http_evidence.as_ref() {
            endpoints_by_symbol
                .entry(endpoint.symbol.as_str())
                .or_default()
                .push(route.handler_native.as_str());
        }
    }
    let mut route_index = RouteSourceIndex::new(index);
    let mut current = 0usize;
    let mut unknown = 0usize;
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    for record in &index.symbols {
        if record.promoted {
            // Promoted symbols are canonical-owned; their observed
            // binding drift is history, not a gate failure.
            continue;
        }
        if index.evidence_groups.is_some()
            && record.status == BindingStatus::Confirmed
            && record.state == BindingState::Stale
        {
            failures.push((record.id.clone(), "state-stale"));
            continue;
        }
        if endpoints_by_symbol
            .get(record.id.as_str())
            .is_some_and(|handlers| {
                handlers
                    .iter()
                    .any(|handler| !route_index.is_current(handler, fingerprints))
            })
        {
            failures.push((record.id.clone(), "fingerprint-mismatch"));
            continue;
        }
        match (&record.fingerprint, &record.location) {
            (Some(digest), Some(location)) => match fingerprints.get(&location.path) {
                Some(actual) if actual == digest.as_str() => current += 1,
                Some(_) => failures.push((record.id.clone(), "fingerprint-mismatch")),
                None => failures.push((record.id.clone(), "source-missing")),
            },
            _ => unknown += 1,
        }
    }
    if !failures.is_empty() {
        let mut items = Vec::new();
        for (symbol, detail) in failures
            .iter()
            .take(crate::diagnostics::types::limits::DIAGNOSTICS_PER_RESULT)
        {
            match diagnostic::try_stale_binding_item(symbol, detail) {
                Some(item) => items.push(item),
                None => return Err(crate::result::singleton_set("diagnostics.registry-invalid")),
            }
        }
        return Err(crate::diagnostics::DiagnosticSet::try_from_unsorted(
            items,
            crate::result::Status::Invalid,
        )
        .unwrap_or_else(|_| crate::result::singleton_set("diagnostics.registry-invalid")));
    }
    Ok(StalenessReceipt {
        status: "valid",
        operation: "check",
        mode: version::MODE,
        symbols: index.symbols.len(),
        current,
        unknown,
    })
}

/// The recorded index; every operation except `update` requires one.
fn require_index(ctx: &super::ObservedContext) -> Result<ObservedIndex, DiagnosticSet> {
    load_index(ctx)?.ok_or_else(|| diagnostic::index_missing_set("observed"))
}

/// Per-command fingerprint cache: reads and SHA-256 hashes each logical
/// project-relative source path at most once within one command.
pub(super) struct FingerprintCache<'a> {
    fs: &'a Fs,
    entries: HashMap<String, Option<String>>,
    #[cfg(test)]
    reads: usize,
}

impl<'a> FingerprintCache<'a> {
    pub(super) fn new(fs: &'a Fs) -> Self {
        Self {
            fs,
            entries: HashMap::new(),
            #[cfg(test)]
            reads: 0,
        }
    }

    /// Pre-read and SHA-256 hash unique uncached paths in parallel (issue #208).
    pub(super) fn prefetch<'s>(&mut self, paths: impl IntoIterator<Item = &'s str>) {
        let mut pending: Vec<&'s str> = paths
            .into_iter()
            .filter(|path| !self.entries.contains_key(*path))
            .collect();
        if pending.len() < 16 {
            return;
        }
        pending.sort_unstable();
        pending.dedup();
        if pending.len() < 16 {
            return;
        }
        let fs = self.fs;
        let digests =
            crate::parallel::map_ordered(&pending, 16, |path| read_fingerprint_uncached(fs, path));
        #[cfg(test)]
        {
            self.reads += pending.len();
        }
        for (path, digest) in pending.into_iter().zip(digests) {
            self.entries.insert(path.to_owned(), digest);
        }
    }

    pub(super) fn get(&mut self, path: &str) -> Option<&str> {
        if !self.entries.contains_key(path) {
            #[cfg(test)]
            {
                self.reads += 1;
            }
            let digest = read_fingerprint_uncached(self.fs, path);
            self.entries.insert(path.to_owned(), digest);
        }
        self.entries.get(path).and_then(Option::as_deref)
    }

    pub(super) fn get_owned(&mut self, path: &str) -> Option<String> {
        self.get(path).map(str::to_owned)
    }

    #[cfg(test)]
    pub(super) fn read_count(&self) -> usize {
        self.reads
    }
}

enum HandlerSources<'a> {
    Sources(Vec<(&'a str, &'a str)>),
    Conflict,
}

/// Pre-indexed route sources by `handler_native`: replaces repeated
/// O(endpoints) scans and shares per-command file fingerprints.
pub(super) struct RouteSourceIndex<'a> {
    by_handler: HashMap<&'a str, HandlerSources<'a>>,
    verdicts: HashMap<&'a str, bool>,
}

impl<'a> RouteSourceIndex<'a> {
    pub(super) fn new(index: &'a ObservedIndex) -> Self {
        let mut grouped: HashMap<&'a str, Option<HashMap<&'a str, &'a str>>> = HashMap::new();
        for route in index
            .endpoints
            .iter()
            .filter_map(|e| e.http_evidence.as_ref())
        {
            let entry = grouped
                .entry(route.handler_native.as_str())
                .or_insert_with(|| Some(HashMap::new()));
            let Some(sources) = entry else {
                continue;
            };
            for source in &route.sources {
                if sources
                    .insert(source.path.as_str(), source.source_digest.as_str())
                    .is_some_and(|old| old != source.source_digest.as_str())
                {
                    *entry = None;
                    break;
                }
            }
        }
        let by_handler = grouped
            .into_iter()
            .map(|(handler, sources)| {
                let value = match sources {
                    Some(map) => HandlerSources::Sources(map.into_iter().collect()),
                    None => HandlerSources::Conflict,
                };
                (handler, value)
            })
            .collect();
        Self {
            by_handler,
            verdicts: HashMap::new(),
        }
    }

    pub(super) fn is_current(
        &mut self,
        native: &str,
        fingerprints: &mut FingerprintCache<'_>,
    ) -> bool {
        if let Some(&verdict) = self.verdicts.get(native) {
            return verdict;
        }
        let Some((&key, sources)) = self.by_handler.get_key_value(native) else {
            return true;
        };
        let verdict = match sources {
            HandlerSources::Conflict => false,
            HandlerSources::Sources(sources) => sources
                .iter()
                .all(|(path, expected)| fingerprints.get(path) == Some(*expected)),
        };
        self.verdicts.insert(key, verdict);
        verdict
    }
}

fn read_fingerprint_uncached(fs: &Fs, path: &str) -> Option<String> {
    let (dir, name) = split_logical(path);
    match fs.read_file_opt(dir, name, MAX_SOURCE_BYTES) {
        Ok(Some(bytes)) => Some(sha256_hex(&bytes)),
        Ok(None) | Err(_) => None,
    }
}

/// Split `a/b/c.ts` into (`a/b`, `c.ts`); a bare name reads from the
/// project root.
fn split_logical(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(at) => (&path[..at], &path[at + 1..]),
        None => (".", path),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("sha256:{}", crate::digest::sha256_hex(bytes))
}

/// Keep the bounded history tail (the oldest entries fall off).
pub(crate) fn trim_history(record: &mut SymbolRecord) {
    if record.history.len() > version::MAX_HISTORY {
        let excess = record.history.len() - version::MAX_HISTORY;
        record.history.drain(..excess);
    }
}

fn receipt_of(
    index: &ObservedIndex,
    revision: &str,
    adapter: &str,
    mut moved: Vec<String>,
    mut staled: Vec<String>,
) -> UpdateReceipt {
    moved.sort();
    moved.dedup();
    staled.sort();
    staled.dedup();
    let count = |status: BindingStatus| {
        index
            .symbols
            .iter()
            .filter(|record| record.status == status)
            .count()
    };
    UpdateReceipt {
        status: "valid",
        operation: "update",
        mode: version::MODE,
        project: index.project.clone(),
        revision: revision.to_owned(),
        adapter: adapter.to_owned(),
        symbols: index.symbols.len(),
        endpoints: index.endpoints.len(),
        schemas: index.schemas.len(),
        explicit: count(BindingStatus::Explicit),
        confirmed: count(BindingStatus::Confirmed),
        inferred: count(BindingStatus::Inferred),
        stale: index
            .symbols
            .iter()
            .filter(|record| record.state == BindingState::Stale)
            .count(),
        promoted: index
            .symbols
            .iter()
            .filter(|record| record.promoted)
            .count(),
        moved,
        staled,
    }
}

/// The module segment of a semantic id.
struct ObservedModule;

impl ObservedModule {
    fn of(id: &str) -> String {
        id.split('.')
            .next()
            .filter(|segment| !segment.is_empty())
            .unwrap_or_default()
            .to_owned()
    }
}

/// Promotion receipts are constructed by the promotion workflow only.
impl SymbolRecord {
    /// Mark this record promoted with its adoption receipt.
    pub(crate) fn mark_promoted(&mut self, receipt: PromotionReceipt) {
        self.promoted = true;
        self.promotion = Some(receipt);
        self.status = BindingStatus::Confirmed;
    }
}
