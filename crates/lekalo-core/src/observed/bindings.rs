//! The binding registry surface (issue #42).
//!
//! The observed index is the binding registry: every symbol record binds
//! one semantic id to native evidence, every endpoint record is the
//! `exposes` relation, and every native test binding is the `verifies`
//! relation. This module owns the registry workflow on top of that store:
//!
//! - [`propose`] derives one deterministic proposal per inferred binding
//!   with the full ranked candidate set. An ambiguous adapter mapping
//!   (equal top confidence or competing rule-backed candidates) is never resolved by
//!   picking the first match: the proposal lists every candidate and
//!   refuses confirmation until the user names exactly one.
//! - [`confirm`] and [`confirm_batch`] turn inferred bindings into
//!   user-confirmed facts. Provenance is preserved (origin, adapter, and
//!   the exact scan revision stay on the record); only the status and
//!   the resolved native identity change. An inferred binding never
//!   becomes confirmed by anything except an explicit confirmation.
//! - [`audit`] re-fingerprints every binding — symbol and native test —
//!   after source changes: a changed signature or path is `stale`
//!   (gate failure) or correctly re-resolved by the adapter's stable
//!   keys, never silent.
//! - [`list`] projects the whole registry with the issue's binding data:
//!   semantic id, target/profile, native symbol identity, relative
//!   path/line, signature evidence, relation, source, confidence,
//!   adapter/version/fingerprint, and freshness state.

use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

use crate::diagnostics::DiagnosticSet;
use crate::project_fs::Fs;

use super::diagnostic;
use super::index;
use super::types::{BindingState, BindingStatus, CandidateRecord, ObservedIndex, SymbolRecord};
use super::version;

/// The closed relation of every registry row: symbol bindings implement,
/// endpoint bindings expose, native test bindings verify.
pub const RELATION_IMPLEMENTS: &str = "implements";
pub const RELATION_EXPOSES: &str = "exposes";
pub const RELATION_VERIFIES: &str = "verifies";

/// The issue #42 `source` projection of a binding: `explicit` is
/// user-declared, `user-confirmed` is a confirmed adapter mapping,
/// `detected` is an adapter mapping at a recorded location, and
/// `inferred` is an adapter mapping without one.
fn source_of(record: &SymbolRecord) -> &'static str {
    match record.status {
        BindingStatus::Explicit => "explicit",
        BindingStatus::Confirmed => "user-confirmed",
        BindingStatus::Inferred => {
            if record.location.is_some() {
                "detected"
            } else {
                "inferred"
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Proposals
// ---------------------------------------------------------------------------

/// One ranked native candidate of a proposal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ProposalCandidate {
    pub native: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub confidence: String,
}

/// One binding proposal: the deterministic, re-derivable offer to
/// confirm one inferred binding at one native identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Proposal {
    pub proposal: String,
    pub symbol: String,
    pub kind: &'static str,
    pub relation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub source: &'static str,
    /// The confidence of the top-ranked candidate.
    pub confidence: String,
    /// Whether confirmation requires naming a candidate.
    pub ambiguous: bool,
    /// The full ranked candidate set (best first, name-ascending inside
    /// one confidence tier).
    pub candidates: Vec<ProposalCandidate>,
}

/// The receipt of `bindings propose`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProposeReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub action: &'static str,
    pub mode: &'static str,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub adapter: String,
    pub revision: String,
    pub proposals: Vec<Proposal>,
    pub ambiguous: usize,
}

/// The receipt of one `bindings confirm`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConfirmReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub action: &'static str,
    pub mode: &'static str,
    pub proposal: String,
    pub symbol: String,
    pub binding: &'static str,
    pub native: String,
    pub path: String,
    pub state: String,
}

/// One planned batch confirmation row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct BatchEntry {
    pub proposal: String,
    pub symbol: String,
    pub native: String,
    pub path: String,
    pub confidence: String,
}

/// The receipt of the batch preview or apply.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BatchReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub action: &'static str,
    pub phase: &'static str,
    pub mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub entries: Vec<BatchEntry>,
    pub confirmed: Vec<String>,
}

/// The candidate set of one inferred record: the recorded mapping (when
/// it has a native identity) plus every scanned candidate, deduplicated
/// by native identity and ranked by (confidence descending, native
/// ascending). The top of the ranking is the only candidate an
/// unambiguous confirmation may resolve to.
pub(crate) fn ranked_candidates(record: &SymbolRecord) -> Vec<CandidateRecord> {
    let mut candidates: Vec<CandidateRecord> = Vec::new();
    // A stale confirmed location is the old fact, not a fresh candidate.
    // Otherwise its old fingerprint wins deduplication over the new scan.
    let reconfirming =
        record.status == BindingStatus::Confirmed && record.state == BindingState::Stale;
    if let Some(location) = record.location.as_ref().filter(|_| !reconfirming) {
        let native = record
            .stable_key
            .clone()
            .unwrap_or_else(|| location.path.clone());
        if !candidates.iter().any(|c| c.native == native) {
            candidates.push(CandidateRecord {
                native,
                path: location.path.clone(),
                line: location.line,
                fingerprint: record.fingerprint.clone(),
                confidence: record.provenance.confidence,
            });
        }
    }
    for candidate in &record.candidates {
        if !candidates.iter().any(|c| c.native == candidate.native) {
            candidates.push(candidate.clone());
        }
    }
    // `Confidence` orders exact < ... < unknown, so ascending order is
    // descending confidence; the native name breaks ties deterministically.
    candidates.sort_by(|left, right| {
        (&left.confidence, &left.native).cmp(&(&right.confidence, &right.native))
    });
    candidates
}

/// Whether the ranked candidate set ties at the top: two or more
/// candidates share the best confidence, so nothing may be picked
/// without the user naming one.
fn ambiguous(candidates: &[CandidateRecord]) -> bool {
    match (candidates.first(), candidates.get(1)) {
        (Some(first), Some(second)) => first.confidence == second.confidence,
        _ => false,
    }
}

/// The deterministic proposal identifier: `prop-` plus the SHA-256 over
/// the canonical payload of everything the proposal claims (project,
/// symbol, kind, relation, target, profile, adapter, revision, and the
/// full ranked candidate set). Any index change re-derives different
/// identifiers, so a stale id is refused instead of misapplied.
fn proposal_id(
    index: &ObservedIndex,
    symbol: &str,
    candidates: &[CandidateRecord],
    binding_evidence: Option<&[&super::types::BindingEvidence]>,
) -> String {
    let wire_candidates: Vec<serde_json::Value> = candidates
        .iter()
        .map(|candidate| {
            serde_json::json!({
                "native": candidate.native,
                "path": candidate.path,
                "line": candidate.line,
                "fingerprint": candidate.fingerprint,
                "confidence": candidate.confidence.key(),
            })
        })
        .collect();
    let mut payload = serde_json::json!({
        "project": index.project,
        "symbol": symbol,
        "adapter": index.adapter.id,
        "revision": index.revision,
        "target": index.target,
        "profile": index.profile,
        "candidates": wire_candidates,
    });
    if let Some(evidence) = binding_evidence {
        payload["binding_evidence"] = serde_json::to_value(evidence).unwrap_or_default();
    }
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    format!(
        "{}{}",
        version::PROPOSAL_ID_PREFIX,
        crate::digest::sha256_hex(&bytes)
    )
}

/// Project one proposal from one inferred record; `None` for records
/// with no native identity at all (a placeholder no confirmation could
/// resolve).
fn proposal_of_candidates(
    index: &ObservedIndex,
    record: &SymbolRecord,
    candidates: Vec<CandidateRecord>,
    rule_subjects: &BTreeSet<&str>,
    binding_evidence: Option<&[&super::types::BindingEvidence]>,
) -> Option<Proposal> {
    let first = candidates.first()?;
    let id = proposal_id(index, &record.id, &candidates, binding_evidence);
    Some(Proposal {
        proposal: id,
        symbol: record.id.clone(),
        kind: record.kind.key(),
        relation: RELATION_IMPLEMENTS,
        target: index.target.clone(),
        profile: index.profile.clone(),
        source: if record.status == BindingStatus::Confirmed {
            "user-confirmed"
        } else {
            "inferred"
        },
        confidence: first.confidence.key().to_owned(),
        ambiguous: ambiguous(&candidates)
            || (candidates.len() > 1
                && candidates
                    .iter()
                    .any(|candidate| rule_subjects.contains(candidate.native.as_str()))),
        candidates: candidates
            .iter()
            .map(|candidate| ProposalCandidate {
                native: candidate.native.clone(),
                path: candidate.path.clone(),
                line: candidate.line,
                fingerprint: candidate.fingerprint.clone(),
                confidence: candidate.confidence.key().to_owned(),
            })
            .collect(),
    })
}

/// Derive every current proposal from the recorded index. Pure: the same
/// index always produces the same proposals with the same identifiers.
pub(crate) fn proposals_of(index: &ObservedIndex) -> Vec<Proposal> {
    let rule_subjects = super::evidence::rule_subjects(index);
    let native = version::native_index(&index.schema_version);
    let mut binding_evidence_by_symbol: HashMap<&str, Vec<&super::types::BindingEvidence>> =
        HashMap::new();
    if native {
        for evidence in &index.binding_evidence {
            binding_evidence_by_symbol
                .entry(evidence.symbol.as_str())
                .or_default()
                .push(evidence);
        }
    }
    let mut proposals: Vec<Proposal> = Vec::new();
    for record in &index.symbols {
        let reconfirming = native
            && record.status == BindingStatus::Confirmed
            && record.state == BindingState::Stale;
        if (record.status != BindingStatus::Inferred && !reconfirming) || record.promoted {
            // User-owned facts never gather proposals: explicit bindings
            // have priority, and a confirmed binding is already owned.
            continue;
        }
        let candidates = ranked_candidates(record);
        let symbol_evidence = if native {
            let slice = binding_evidence_by_symbol
                .get(record.id.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if !candidates
                .iter()
                .any(|c| slice.iter().any(|e| e.native == c.native))
            {
                continue;
            }
            Some(slice)
        } else {
            None
        };
        if let Some(proposal) =
            proposal_of_candidates(index, record, candidates, &rule_subjects, symbol_evidence)
        {
            proposals.push(proposal);
        }
    }
    proposals.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    proposals
}

/// `bindings propose`: the full proposal set over the recorded registry.
pub fn propose(ctx: &super::ObservedContext) -> Result<ProposeReceipt, DiagnosticSet> {
    let index = index::load_index(ctx)?.ok_or_else(diagnostic::missing_index_set)?;
    let proposals = proposals_of(&index);
    let ambiguous = proposals.iter().filter(|p| p.ambiguous).count();
    Ok(ProposeReceipt {
        status: "valid",
        operation: "bindings",
        action: "propose",
        mode: version::MODE,
        project: index.project.clone(),
        target: index.target.clone(),
        profile: index.profile.clone(),
        adapter: index.adapter.id.clone(),
        revision: index.revision.clone(),
        ambiguous,
        proposals,
    })
}

/// Resolve the candidate a confirmation names: `None` picks the top
/// candidate of an unambiguous set; `Some(native)` must name one member
/// of the set.
fn resolve_candidate<'a>(
    proposal: &'a Proposal,
    candidates: &'a [CandidateRecord],
    native: Option<&str>,
) -> Result<&'a CandidateRecord, DiagnosticSet> {
    match native {
        None => {
            if proposal.ambiguous {
                return Err(diagnostic::ambiguous_set(
                    &proposal.symbol,
                    "ambiguous-candidates",
                ));
            }
            Ok(&candidates[0])
        }
        Some(named) => candidates
            .iter()
            .find(|candidate| candidate.native == named)
            .ok_or_else(|| diagnostic::ambiguous_set(&proposal.symbol, "unknown-candidate")),
    }
}

/// Apply one confirmation to the recorded index: the binding becomes
/// user-confirmed at the chosen native identity, provenance preserved.
fn check_candidate_source(
    ctx: &super::ObservedContext,
    index: &ObservedIndex,
    candidate: &CandidateRecord,
) -> Result<(), DiagnosticSet> {
    let fs = crate::project_fs::Fs::open(&ctx.root).map_err(|_| diagnostic::missing_index_set())?;
    let mut fingerprints = index::FingerprintCache::new(&fs);
    let mut route_index = index::RouteSourceIndex::new(index);
    let policy = super::evidence::Policy::load_for_index(&ctx.root, index);
    if !route_index.is_current(&candidate.native, &mut fingerprints)
        || !super::evidence::candidate_sources_current_cached(
            index,
            &mut fingerprints,
            &candidate.native,
            policy.as_ref(),
        )
    {
        return Err(diagnostic::plan_mismatch_set("candidate-source-drift"));
    }
    if candidate.fingerprint.is_some()
        && fingerprints.get(&candidate.path) != candidate.fingerprint.as_deref()
    {
        return Err(diagnostic::plan_mismatch_set("candidate-source-drift"));
    }
    Ok(())
}

fn apply_confirmation_at(
    index: &mut ObservedIndex,
    symbol_pos: usize,
    evidence_pos: Option<usize>,
    chosen: &CandidateRecord,
) -> Option<String> {
    let fresh = evidence_pos.map(|pos| index.binding_evidence[pos].evidence.clone());
    if version::native_index(&index.schema_version) && fresh.is_none() {
        return None;
    }
    let fresh_provenance = super::types::Provenance {
        origin: super::types::Origin::Observed,
        confidence: chosen.confidence,
        adapter: index.adapter.id.clone(),
        revision: index.revision.clone(),
    };
    let revision = index.revision.clone();
    let record = index.symbols.get_mut(symbol_pos)?;
    let previous_path = record.location.as_ref().map(|l| l.path.clone());
    record.status = BindingStatus::Confirmed;
    record.state = BindingState::Current;
    record.stable_key = Some(chosen.native.clone());
    record.location = Some(super::types::SourceLocation {
        path: chosen.path.clone(),
        line: chosen.line,
    });
    record.fingerprint = chosen.fingerprint.clone();
    if let Some(evidence) = fresh {
        record.evidence = evidence;
        record.provenance = fresh_provenance;
        record.candidates.clear();
    }
    // A successor reconfirmation adopts the reviewed scan's provenance;
    // predecessor confirmations retain the originally recorded provenance.
    record.history.push(super::types::HistoryEntry {
        event: super::types::HistoryEvent::Confirmed,
        revision,
        from: previous_path,
        to: Some(chosen.path.clone()),
    });
    index::trim_history(record);
    Some(record.id.clone())
}

pub(crate) fn apply_confirmation(
    index: &mut ObservedIndex,
    proposal: &Proposal,
    chosen: &CandidateRecord,
) -> Option<String> {
    let evidence_pos = index
        .binding_evidence
        .iter()
        .position(|e| e.symbol == proposal.symbol && e.native == chosen.native);
    let symbol_pos = index.symbols.iter().position(|r| r.id == proposal.symbol)?;
    apply_confirmation_at(index, symbol_pos, evidence_pos, chosen)
}

/// `bindings confirm PROPOSAL [--candidate NATIVE]`: confirm one
/// inferred binding. An ambiguous proposal refuses until exactly one
/// candidate is named; the named candidate must be a member of the
/// proposal's set (never a free-form location).
pub fn confirm(
    ctx: &super::ObservedContext,
    proposal_id: &str,
    candidate: Option<&str>,
) -> Result<ConfirmReceipt, DiagnosticSet> {
    let _guard = index::lock_index(ctx)?;
    let index = index::load_index(ctx)?.ok_or_else(diagnostic::missing_index_set)?;
    let proposals = proposals_of(&index);
    let proposal = proposals
        .iter()
        .find(|p| p.proposal == proposal_id)
        .ok_or_else(|| diagnostic::proposal_unknown_set(proposal_id))?
        .clone();
    let candidates = ranked_candidates(
        index
            .symbols
            .iter()
            .find(|r| r.id == proposal.symbol)
            .expect("proposal source exists"),
    );
    let chosen = resolve_candidate(&proposal, &candidates, candidate)?.clone();
    check_candidate_source(ctx, &index, &chosen)?;
    let mut owned = index;
    let confirmed = apply_confirmation(&mut owned, &proposal, &chosen)
        .ok_or_else(|| diagnostic::proposal_unknown_set(proposal_id))?;
    index::save_index(ctx, &owned)?;
    Ok(ConfirmReceipt {
        status: "valid",
        operation: "bindings",
        action: "confirm",
        mode: version::MODE,
        proposal: proposal.proposal,
        symbol: confirmed,
        binding: "confirmed",
        native: chosen.native,
        path: chosen.path,
        state: BindingState::Current.key().to_owned(),
    })
}

/// The confirmable subset of the proposals: unambiguous sets only. A
/// batch never silently resolves an ambiguous mapping.
fn confirmable(proposals: &[Proposal], index: &ObservedIndex) -> Vec<BatchEntry> {
    let symbols_by_id: HashMap<&str, &SymbolRecord> = index
        .symbols
        .iter()
        .map(|record| (record.id.as_str(), record))
        .collect();
    let mut entries: Vec<BatchEntry> = Vec::new();
    for proposal in proposals {
        if proposal.ambiguous {
            continue;
        }
        let Some(record) = symbols_by_id.get(proposal.symbol.as_str()).copied() else {
            continue;
        };
        let candidates = ranked_candidates(record);
        let Some(chosen) = candidates.first() else {
            continue;
        };
        entries.push(BatchEntry {
            proposal: proposal.proposal.clone(),
            symbol: proposal.symbol.clone(),
            native: chosen.native.clone(),
            path: chosen.path.clone(),
            confidence: chosen.confidence.key().to_owned(),
        });
    }
    entries.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    entries
}

/// The deterministic batch plan identifier: the SHA-256 over the index
/// digest and the sorted proposal identifiers, in the accepted
/// `sha256:<64 lowercase hex>` plan form.
fn batch_plan_id(index: &ObservedIndex, entries: &[BatchEntry]) -> String {
    let mut payload = index::index_digest(index).unwrap_or_default();
    payload.push('\n');
    for entry in entries {
        payload.push_str(&entry.proposal);
        payload.push('\n');
    }
    format!("sha256:{}", crate::digest::sha256_hex(payload.as_bytes()))
}

/// `bindings confirm --batch`: plan the batch (preview) with `None`, or
/// apply exactly a previously previewed plan with `Some(plan_id)`. The
/// apply recomputes the plan and refuses on any drift, so a batch can
/// never confirm anything its preview did not name.
pub fn confirm_batch(
    ctx: &super::ObservedContext,
    plan_id: Option<&str>,
) -> Result<BatchReceipt, DiagnosticSet> {
    let _guard = plan_id.map(|_| index::lock_index(ctx)).transpose()?;
    let mut index = index::load_index(ctx)?.ok_or_else(diagnostic::missing_index_set)?;
    let proposals = proposals_of(&index);
    let entries = confirmable(&proposals, &index);
    let Some(expected) = plan_id else {
        return Ok(BatchReceipt {
            status: "valid",
            operation: "bindings",
            action: "confirm",
            phase: "plan",
            mode: version::MODE,
            plan: Some(batch_plan_id(&index, &entries)),
            confirmed: Vec::new(),
            entries,
        });
    };
    if batch_plan_id(&index, &entries) != expected {
        return Err(diagnostic::plan_mismatch_set("plan-id"));
    }
    let resolved: Vec<(usize, Option<usize>, CandidateRecord)> = if entries.is_empty() {
        Vec::new()
    } else {
        let fs =
            crate::project_fs::Fs::open(&ctx.root).map_err(|_| diagnostic::missing_index_set())?;
        let mut fingerprints = index::FingerprintCache::new(&fs);
        let mut route_index = index::RouteSourceIndex::new(&index);
        let policy = super::evidence::Policy::load_for_index(&ctx.root, &index);
        let facts_by_subject = super::evidence::FactsBySubject::new(&index, policy.as_ref());
        let proposal_by_id: HashMap<&str, &Proposal> =
            proposals.iter().map(|p| (p.proposal.as_str(), p)).collect();
        let symbol_pos: HashMap<&str, usize> = index
            .symbols
            .iter()
            .enumerate()
            .map(|(pos, record)| (record.id.as_str(), pos))
            .collect();
        let evidence_pos: HashMap<(&str, &str), usize> = index
            .binding_evidence
            .iter()
            .enumerate()
            .map(|(pos, e)| ((e.symbol.as_str(), e.native.as_str()), pos))
            .collect();
        let mut planned = Vec::with_capacity(entries.len());
        for entry in &entries {
            let proposal = proposal_by_id
                .get(entry.proposal.as_str())
                .copied()
                .expect("planned proposal exists");
            let pos = *symbol_pos
                .get(proposal.symbol.as_str())
                .expect("proposal source exists");
            let candidates = ranked_candidates(&index.symbols[pos]);
            let chosen = resolve_candidate(proposal, &candidates, None)?.clone();
            if !route_index.is_current(&chosen.native, &mut fingerprints)
                || !facts_by_subject.candidate_current(&chosen.native, &mut fingerprints)
                || (chosen.fingerprint.is_some()
                    && fingerprints.get(&chosen.path) != chosen.fingerprint.as_deref())
            {
                return Err(diagnostic::plan_mismatch_set("candidate-source-drift"));
            }
            let ev_pos = evidence_pos
                .get(&(proposal.symbol.as_str(), chosen.native.as_str()))
                .copied();
            planned.push((pos, ev_pos, chosen));
        }
        planned
    };
    let mut confirmed: Vec<String> = Vec::with_capacity(resolved.len());
    for (symbol_pos, ev_pos, chosen) in resolved {
        if let Some(symbol) = apply_confirmation_at(&mut index, symbol_pos, ev_pos, &chosen) {
            confirmed.push(symbol);
        }
    }
    confirmed.sort();
    index::save_index(ctx, &index)?;
    Ok(BatchReceipt {
        status: "valid",
        operation: "bindings",
        action: "confirm",
        phase: "apply",
        mode: version::MODE,
        plan: Some(expected.to_owned()),
        confirmed,
        entries,
    })
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

/// The receipt of a clean `bindings audit`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AuditReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub action: &'static str,
    pub mode: &'static str,
    pub symbols: usize,
    pub current: usize,
    pub unknown: usize,
    pub test_bindings: usize,
    pub tests_current: usize,
    pub tests_unknown: usize,
}

/// `bindings audit`: the staleness gate over the whole registry after
/// source changes. Every symbol binding (except promoted, canonical-owned
/// ones) and every native test binding is re-fingerprinted; a mismatch or
/// a missing source fails the gate with the registered
/// `observed.stale-binding` diagnostics, and evidence-free bindings are
/// `unknown`, never stale.
pub fn audit(ctx: &super::ObservedContext) -> Result<AuditReceipt, DiagnosticSet> {
    let index = index::load_index(ctx)?.ok_or_else(diagnostic::missing_index_set)?;
    let fs = Fs::open(&ctx.root).map_err(|_| diagnostic::index_io_set("root-unreadable"))?;
    let mut fingerprints = index::FingerprintCache::new(&fs);
    let policy = super::evidence::Policy::load_for_index(&ctx.root, &index);
    audit_with_policy(&index, &mut fingerprints, policy.as_ref())
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn audit_with_cache(
    index: &ObservedIndex,
    fingerprints: &mut index::FingerprintCache<'_>,
) -> Result<AuditReceipt, DiagnosticSet> {
    audit_with_policy(index, fingerprints, None)
}

fn audit_with_policy(
    index: &ObservedIndex,
    fingerprints: &mut index::FingerprintCache<'_>,
    policy: Option<&super::evidence::Policy>,
) -> Result<AuditReceipt, DiagnosticSet> {
    let mut current = 0usize;
    let mut unknown = 0usize;
    let mut tests_current = 0usize;
    let mut tests_unknown = 0usize;
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    let stale_subjects = super::evidence::stale_subjects_cached(index, fingerprints, policy);
    {
        let _span = crate::timings::span("observed.fingerprint");
        let mut paths: Vec<&str> = Vec::new();
        for record in &index.symbols {
            if record.promoted {
                continue;
            }
            if record
                .stable_key
                .as_deref()
                .is_some_and(|native| stale_subjects.contains(native))
            {
                continue;
            }
            if (index.schema_version == version::HTTP_INDEX_SCHEMA_VERSION
                || index.evidence_groups.is_some())
                && record.state == BindingState::Stale
            {
                continue;
            }
            if let (Some(_), Some(location)) = (&record.fingerprint, &record.location) {
                paths.push(location.path.as_str());
            }
        }
        for binding in &index.test_bindings {
            if binding.fingerprint.is_some() {
                paths.push(binding.path.as_str());
            }
        }
        for endpoint in &index.endpoints {
            if let Some(route) = endpoint.http_evidence.as_ref() {
                for source in &route.sources {
                    paths.push(source.path.as_str());
                }
            }
        }
        fingerprints.prefetch(paths);
    }
    for record in &index.symbols {
        if record.promoted {
            continue;
        }
        if record
            .stable_key
            .as_deref()
            .is_some_and(|native| stale_subjects.contains(native))
        {
            failures.push((record.id.clone(), "fingerprint-mismatch"));
            continue;
        }
        // HTTP registration can disappear in another file while the handler
        // bytes remain unchanged. Preserve the recorded semantic staleness.
        if (index.schema_version == version::HTTP_INDEX_SCHEMA_VERSION
            || index.evidence_groups.is_some())
            && record.state == BindingState::Stale
        {
            failures.push((record.id.clone(), "state-stale"));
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
    for binding in &index.test_bindings {
        match &binding.fingerprint {
            Some(digest) => match fingerprints.get(&binding.path) {
                Some(actual) if actual == digest.as_str() => tests_current += 1,
                Some(_) => failures.push((binding.id.clone(), "fingerprint-mismatch")),
                None => failures.push((binding.id.clone(), "source-missing")),
            },
            None => tests_unknown += 1,
        }
    }
    let mut route_index = index::RouteSourceIndex::new(index);
    for endpoint in &index.endpoints {
        if endpoint
            .http_evidence
            .as_ref()
            .is_some_and(|route| !route_index.is_current(&route.handler_native, fingerprints))
        {
            failures.push((endpoint.symbol.clone(), "fingerprint-mismatch"));
        }
    }
    failures.sort();
    failures.dedup();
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
    Ok(AuditReceipt {
        status: "valid",
        operation: "bindings",
        action: "audit",
        mode: version::MODE,
        symbols: index.symbols.len(),
        current,
        unknown,
        test_bindings: index.test_bindings.len(),
        tests_current,
        tests_unknown,
    })
}

// ---------------------------------------------------------------------------
// List
// ---------------------------------------------------------------------------

/// One projected binding row of `bindings list`: the full issue #42 data
/// model for one relation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct BindingRow {
    pub semantic: String,
    pub kind: String,
    pub relation: &'static str,
    pub native: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub source: &'static str,
    pub confidence: String,
    pub state: String,
    pub adapter: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<CandidateRecord>,
}

/// The registry counts of one list projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ListCounts {
    pub bindings: usize,
    pub endpoints: usize,
    pub tests: usize,
    pub explicit: usize,
    pub confirmed: usize,
    pub inferred: usize,
    pub current: usize,
    pub stale: usize,
    pub unknown: usize,
}

/// The receipt of `bindings list`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ListReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub action: &'static str,
    pub mode: &'static str,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub adapter: String,
    pub revision: String,
    pub counts: ListCounts,
    pub bindings: Vec<BindingRow>,
    pub endpoints: Vec<BindingRow>,
    pub tests: Vec<BindingRow>,
}

fn symbol_row(
    record: &SymbolRecord,
    stale_subjects: &std::collections::BTreeSet<&str>,
) -> BindingRow {
    let state = if !record.promoted
        && record
            .stable_key
            .as_deref()
            .is_some_and(|native| stale_subjects.contains(native))
    {
        BindingState::Stale
    } else {
        record.state
    };
    BindingRow {
        semantic: record.id.clone(),
        kind: record.kind.key().to_owned(),
        relation: RELATION_IMPLEMENTS,
        native: record.stable_key.clone(),
        path: record.location.as_ref().map(|l| l.path.clone()),
        line: record.location.as_ref().and_then(|l| l.line),
        fingerprint: record.fingerprint.clone(),
        source: source_of(record),
        confidence: record.provenance.confidence.key().to_owned(),
        state: state.key().to_owned(),
        adapter: record.provenance.adapter.clone(),
        revision: record.provenance.revision.clone(),
        candidates: record.candidates.clone(),
    }
}

/// `bindings list`: the whole registry, projected. Symbol bindings
/// implement, endpoint bindings expose, and native test bindings verify;
/// reports live drift in the sources of admitted provider facts, without
/// changing the recorded index.
pub fn list(ctx: &super::ObservedContext) -> Result<ListReceipt, DiagnosticSet> {
    let index = index::load_index(ctx)?.ok_or_else(diagnostic::missing_index_set)?;
    let stale_subjects = if index.evidence_groups.is_some() {
        let fs = Fs::open(&ctx.root).map_err(|_| diagnostic::index_io_set("root-unreadable"))?;
        let mut fingerprints = index::FingerprintCache::new(&fs);
        let policy = super::evidence::Policy::load_for_index(&ctx.root, &index);
        super::evidence::stale_subjects_cached(&index, &mut fingerprints, policy.as_ref())
    } else {
        Default::default()
    };
    let bindings: Vec<BindingRow> = index
        .symbols
        .iter()
        .map(|record| symbol_row(record, &stale_subjects))
        .collect();
    let endpoints: Vec<BindingRow> = index
        .endpoints
        .iter()
        .map(|endpoint| BindingRow {
            semantic: endpoint.symbol.clone(),
            kind: "endpoint".to_owned(),
            relation: RELATION_EXPOSES,
            native: Some(format!("{} {}", endpoint.method, endpoint.path)),
            path: None,
            line: None,
            fingerprint: None,
            source: "detected",
            confidence: "high".to_owned(),
            state: BindingState::Current.key().to_owned(),
            adapter: index.adapter.id.clone(),
            revision: index.revision.clone(),
            candidates: Vec::new(),
        })
        .collect();
    let tests: Vec<BindingRow> = index
        .test_bindings
        .iter()
        .map(|binding| BindingRow {
            semantic: binding.symbol.clone(),
            kind: "native-test".to_owned(),
            relation: RELATION_VERIFIES,
            native: Some(binding.id.clone()),
            path: Some(binding.path.clone()),
            line: None,
            fingerprint: binding.fingerprint.clone(),
            source: "detected",
            confidence: "high".to_owned(),
            state: binding.state.key().to_owned(),
            adapter: index.adapter.id.clone(),
            revision: index.revision.clone(),
            candidates: Vec::new(),
        })
        .collect();
    let counts = ListCounts {
        bindings: bindings.len(),
        endpoints: endpoints.len(),
        tests: tests.len(),
        explicit: index
            .symbols
            .iter()
            .filter(|r| r.status == BindingStatus::Explicit)
            .count(),
        confirmed: index
            .symbols
            .iter()
            .filter(|r| r.status == BindingStatus::Confirmed)
            .count(),
        inferred: index
            .symbols
            .iter()
            .filter(|r| r.status == BindingStatus::Inferred)
            .count(),
        current: bindings
            .iter()
            .filter(|row| row.state == BindingState::Current.key())
            .count(),
        stale: bindings
            .iter()
            .filter(|row| row.state == BindingState::Stale.key())
            .count(),
        unknown: bindings
            .iter()
            .filter(|row| row.state == BindingState::Unknown.key())
            .count(),
    };
    Ok(ListReceipt {
        status: "valid",
        operation: "bindings",
        action: "list",
        mode: version::MODE,
        project: index.project.clone(),
        target: index.target.clone(),
        profile: index.profile.clone(),
        adapter: index.adapter.id.clone(),
        revision: index.revision.clone(),
        counts,
        bindings,
        endpoints,
        tests,
    })
}
