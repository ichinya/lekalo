//! Adapter-driven scanning (issue #42).
//!
//! [`run`] executes `lekalo scan`: it discovers and selects one target
//! adapter through the accepted #27/#28 protocol (safe describe
//! handshake, deterministic selection, strict capability policy), runs
//! the read-only `scan` operation inside the confined sandbox, and
//! translates the returned inventory into a typed observed-scan document
//! that merges through the accepted #39 seam. The core never parses
//! source code: the adapter — the reference node-typescript scanner or
//! any future PHP/Go adapter speaking the same protocol — owns the
//! language-specific extraction, including its stable keys, fingerprints,
//! semantic-id proposals, and candidate sets.
//!
//! Determinism and refusal: the produced document is a pure function of
//! the scanned tree and the adapter response; the scan revision binds
//! the adapter identity and the exact response id. A scan never writes a
//! source file (the operation declares no writes) and never downgrades a
//! user-owned binding (the #39 merge rules).

use serde::Serialize;
use serde_json::Value as Json;

use crate::adapter_package::budget::SessionBudget;
use crate::diagnostics::DiagnosticSet;
use crate::result::{DomainResult, Status};
use crate::target_protocol::transport::AdapterCommand;
use crate::target_protocol::{
    discovery::Discovery, selection, wire, CallRequest, TargetClient, TargetFailure,
};

/// The capability every scanner must declare `full` (issue #28).
const REQUIRED_CAPABILITY: &str = "scan.symbols";

/// The manifest may opt into roots supplied by the caller on the launch argv.
/// A describe response cannot add a root or confer write authority.
struct ScanProfileReads {
    roots: Vec<String>,
    exclusions: Vec<String>,
}

fn scan_profile_read_roots(args: &[String]) -> Result<Option<ScanProfileReads>, DomainResult> {
    #[derive(serde::Deserialize)]
    struct Profile {
        #[serde(rename = "readRoots")]
        read_roots: Vec<Root>,
        #[serde(default)]
        exclusions: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Root {
        kind: String,
        path: String,
    }
    let mut markers = args
        .iter()
        .enumerate()
        .filter(|(_, arg)| *arg == "--lekalo-project-profile-json");
    let Some((index, _)) = markers.next() else {
        return Ok(None);
    };
    let invalid = || invalid_set("scan-profile-read-roots");
    let value = args
        .get(index + 1)
        .filter(|text| text.len() <= 64 * 1024)
        .ok_or_else(invalid)?;
    if markers.next().is_some() {
        return Err(invalid());
    }
    let document = crate::classification::parse_checked(value).map_err(|_| invalid())?;
    let profile: Profile = serde_json::from_value(document).map_err(|_| invalid())?;
    if profile.read_roots.is_empty()
        || profile.read_roots.len() > crate::target_protocol::version::MAX_SCOPES
    {
        return Err(invalid());
    }
    let mut scopes = Vec::new();
    for root in profile.read_roots {
        if !crate::target_protocol::scopes::is_read_path(&root.path) {
            return Err(invalid());
        }
        let scope = match root.kind.as_str() {
            "tree" => format!("{}/**", root.path),
            "file" => root.path,
            _ => return Err(invalid()),
        };
        scopes.push(scope);
    }
    scopes.sort();
    scopes.dedup();
    let mut exclusions = Vec::new();
    for entry in profile.exclusions {
        let path = entry.strip_suffix("/**").unwrap_or(&entry);
        if !crate::target_protocol::scopes::is_read_path(path) {
            return Err(invalid());
        }
        exclusions.push(path.to_owned());
    }
    exclusions.sort();
    exclusions.dedup();
    Ok(Some(ScanProfileReads {
        roots: scopes,
        exclusions,
    }))
}

/// One scan request: the target token (validated against the adapter's
/// declared targets), the optional profile, the adapter command, and the
/// transport limits.
pub struct ScanRequest<'a> {
    pub target: &'a str,
    pub profile: Option<&'a str>,
    pub command: AdapterCommand,
    pub limits: crate::target_protocol::transport::TransportLimits,
}

/// The receipt of one completed scan: the #39 merge receipt plus the
/// issue #42 scan facts (target, profile, native test bindings).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScanReceipt {
    pub status: &'static str,
    pub operation: &'static str,
    pub mode: &'static str,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub adapter: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_digest: Option<String>,
    pub symbols: usize,
    pub endpoints: usize,
    pub schemas: usize,
    pub test_bindings: usize,
    pub explicit: usize,
    pub confirmed: usize,
    pub inferred: usize,
    pub stale: usize,
    pub moved: Vec<String>,
    pub staled: Vec<String>,
    /// The deterministic confinement evidence of the scan exchange
    /// (issue #89): granted budget, described/effective scopes, and the
    /// honest per-dimension enforcement record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confinement: Option<crate::target_protocol::evidence::ConfinementEvidence>,
    /// The declared project class floor (issue #119; semantics per
    /// fix round 2, C-F5): the #120 label of the classification
    /// attachment's unclassified-payload default - the declared floor,
    /// not a per-artifact resolution. Absent means "no trustworthy
    /// claim" (missing or invalid attachment); an export attempt then
    /// re-derives and refuses fail-closed at class resolution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<Vec<String>>,
    /// The exact privacy policy identity governing the class.
    #[serde(skip_serializing_if = "Option::is_none", rename = "policyRef")]
    pub policy_ref: Option<String>,
}

/// Run one scan end to end. Loader and structure failures surface
/// through the observed context; protocol failures map onto their
/// registered `target.*` rules; the merged result uses the accepted
/// #39 merge rules unchanged.
/// The pure posture decision behind scan selection (extracted for
/// non-spawn unit coverage, fix round 4, cline F-NEW-4): exact-version
/// and `*` revocation rows mark the id revoked; inventory rows of the
/// discovered id mark quarantine and decide auto-selectability
/// (builtin/verified, plus local-development in its owning project —
/// round 2 cline F-3). Store and inventory failures degrade to empty
/// inputs upstream, so this function is total.
fn build_trust_postures(
    store: &crate::adapter_package::trust::RevocationStore,
    inventory_rows: Vec<crate::adapter_package::InventoryRow>,
    adapter_id: &str,
    adapter_version: &str,
) -> std::collections::BTreeMap<String, selection::TrustPosture> {
    let mut map = std::collections::BTreeMap::new();
    for row in store.records() {
        let entry = map
            .entry(row.id.clone())
            .or_insert(selection::TrustPosture {
                revoked: false,
                quarantined: false,
                auto_selectable: false,
            });
        if row.version == "*" || row.version == adapter_version {
            entry.revoked = true;
        }
    }
    for row in inventory_rows {
        if row.id != adapter_id {
            continue;
        }
        // The posture aggregates every installed version of the id:
        // quarantine marks when any copy sits in custody, and the id is
        // auto-selectable when any installed copy is (round 2, cline
        // F-3). Last-write-wins would let an older quarantined row
        // silently shadow a selectable pin.
        let entry = map
            .entry(row.id.clone())
            .or_insert(selection::TrustPosture {
                revoked: false,
                quarantined: false,
                auto_selectable: false,
            });
        if row.quarantined {
            entry.quarantined = true;
        }
        let level = crate::adapter_package::TrustLevel::parse(&row.trust)
            .unwrap_or(crate::adapter_package::TrustLevel::Community);
        if matches!(
            level,
            crate::adapter_package::TrustLevel::Builtin
                | crate::adapter_package::TrustLevel::Verified
                | crate::adapter_package::TrustLevel::LocalDevelopment
        ) && !row.quarantined
        {
            entry.auto_selectable = true;
        }
    }
    map
}

pub fn run(
    ctx: &super::ObservedContext,
    request: &ScanRequest<'_>,
) -> Result<ScanReceipt, DomainResult> {
    let project = ctx
        .model
        .project
        .as_ref()
        .map(|project| project.id.clone())
        .ok_or_else(|| invalid_set("project-missing"))?;
    if !crate::init::detect::valid_target_id(request.target) {
        return Err(DomainResult::usage_error());
    }

    let policy = super::evidence::Policy::load(&ctx.root, request.target, request.profile)
        .map_err(invalid_set)?;
    if request
        .command
        .args
        .iter()
        .any(|arg| arg == super::evidence::PINS_FLAG)
    {
        return Err(invalid_set("evidence-pins-host-owned"));
    }
    let mut command = request.command.clone();
    if let Some(policy) = &policy {
        command
            .args
            .extend([super::evidence::PINS_FLAG.to_owned(), policy.launch_pins()]);
    }
    let request = &ScanRequest {
        command,
        target: request.target,
        profile: request.profile,
        limits: request.limits,
    };
    // 0. The issue #32 resolution gate: the launched entry passes the
    // integrity/trust/revocation gates before any child process exists.
    // A real manifest beside the entry is preferred (the same manifested-
    // preference as the catalog seam's gate_supply) and, when present, its
    // claims are cross-checked against the describe outcome (fix round 2,
    // devin F-11: a revoked adapter can no longer complete the describe
    // handshake before the refusal, and manifested scans get the
    // consistency check the orchestration surfaces already run).
    let gate_manifest = {
        let _span = crate::timings::span("scan.policy_and_trust");
        let entry = request
            .command
            .args
            .first()
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file())
            .unwrap_or_else(|| request.command.program.clone());
        let entry_dir = entry
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let context = crate::adapter_package::ResolveContext {
            root: Some(ctx.root.clone()),
            offline: true,
        };
        let manifested = if entry_dir.join("adapter.manifest.json").is_file() {
            crate::adapter_package::discover(
                &crate::adapter_package::DiscoverySource::Path(entry_dir.clone()),
                Some(&ctx.root),
            )
            .map_err(|failure| crate::adapter_package::diagnostic::domain_result(&failure))?
            .into_iter()
            .next()
        } else {
            None
        };
        let candidate = match manifested {
            Some(candidate) => candidate,
            None => crate::adapter_package::implicit_local_development(&entry)
                .map_err(|failure| crate::adapter_package::diagnostic::domain_result(&failure))?,
        };
        let resolved = crate::adapter_package::resolve_candidate(candidate, &context)
            .map_err(|failure| crate::adapter_package::diagnostic::domain_result(&failure))?;
        let synthesized = resolved.candidate.package_root.is_none();
        (resolved.candidate.manifest, synthesized)
    };

    // 1. Safe discovery: the describe handshake only, no project IR. It
    // runs strictly after the gates above, so a revoked or quarantined
    // adapter never executes adapter code (fix round 2, devin F-11).
    // Issue #89: the resolved manifest also arms the session's
    // confinement budget before any child process exists; a
    // synthesized implicit descriptor arms the strict default.
    let (gate_manifest, synthesized) = gate_manifest;
    let mut client = TargetClient::new(request.limits);
    if let Some(policy) = &policy {
        client.set_launch_pin(policy.launcher.clone());
    }
    let mut budget = SessionBudget::budget_for((!synthesized).then_some(&gate_manifest))
        .map_err(|failure| crate::adapter_package::diagnostic::domain_result(&failure))?;
    let profile_roots = if !synthesized && gate_manifest.accepts_scan_profile_roots() {
        scan_profile_read_roots(&request.command.args)?
    } else {
        None
    };
    if let Some(profile) = &profile_roots {
        budget.bind_scan_reads(&profile.roots);
        client.set_scan_exclusions(profile.exclusions.clone());
    }
    client.set_budget(budget);
    let discovered = {
        let _span = crate::timings::span("scan.adapter_exchange");
        Discovery::run(&mut client, &request.command, &ctx.root)?
    };
    if let Some(policy) = &policy {
        policy
            .authorize(discovered.negotiated_version, &discovered.adapter)
            .map_err(invalid_set)?;
    }
    if !synthesized {
        crate::adapter_package::consistency::check_with_read_scopes(
            &gate_manifest,
            &discovered,
            &profile_roots
                .map(|profile| profile.roots)
                .unwrap_or_else(|| gate_manifest.read_scopes()),
        )
        .map_err(|mismatch| {
            crate::adapter_package::diagnostic::domain_result(
                &crate::adapter_package::PackageFailure::ManifestMismatch {
                    field: mismatch.as_str().to_owned(),
                },
            )
        })?;
    }

    // 2. Deterministic selection under the strict default policy: the
    // scanner must declare the scan capability `full` and the core IR
    // version (or run a legacy 0.2.16 session, whose IR compatibility the
    // upstream preflight owns). A selection that names no adapter is the
    // registered unsupported refusal, never a guess.
    // Issue #32 fix (cline F-8 / devin F-9): build the trust postures
    // from the local revocation store and the store inventory so the
    // selection filter finally sees revoked/quarantined installed
    // packages on the real ids — not just synthesized descriptors.
    let trust_postures = build_trust_postures(
        &crate::adapter_package::trust::RevocationStore::load(&ctx.root).unwrap_or_default(),
        crate::adapter_package::Inventory::load(&ctx.root)
            .map(|inventory| inventory.rows().to_vec())
            .unwrap_or_default(),
        &discovered.adapter.id,
        &discovered.adapter.version,
    );
    if let Some(posture) = trust_postures.get(&discovered.adapter.id) {
        if posture.revoked {
            // A revoked installed adapter is never selectable: deny
            // before the handshake result can be consumed further.
            return Err(crate::adapter_package::diagnostic::domain_result(
                &crate::adapter_package::PackageFailure::Revoked {
                    id: discovered.adapter.id.clone(),
                    version: discovered.adapter.version.clone(),
                },
            ));
        }
    }
    let required = [REQUIRED_CAPABILITY.to_owned()];

    let report = selection::select(
        std::slice::from_ref(&discovered),
        selection::SelectionRequest {
            required: &required,
            preferred_profile: request.profile,
            policy: selection::SelectionPolicy::default(),
            trust: Some(&trust_postures),
        },
        crate::ir::version::VERSION,
    );
    if report.selected.is_none() {
        let reason = report
            .excluded
            .first()
            .and_then(|excluded| excluded.reasons.first())
            .copied()
            .unwrap_or("capability-unsupported");
        return Err(unsupported_operation(reason));
    }
    if !discovered
        .targets
        .iter()
        .any(|offered| offered == request.target)
    {
        return Err(DomainResult::from(&TargetFailure::CapabilityUnsupported {
            detail: "target",
        }));
    }

    // 3. The read-only scan exchange inside the confined sandbox.
    let fs = crate::project_fs::Fs::open(&ctx.root).map_err(|_| {
        DomainResult::from(&TargetFailure::RequestInvalid {
            detail: "project-root",
        })
    })?;
    let outcome = {
        let _span = crate::timings::span("scan.adapter_exchange");
        client.call(
            &request.command,
            CallRequest {
                operation: wire::Operation::Scan,
                target: Some(request.target),
                profile: request.profile,
                profile_resolution: None,
                ir_path: None,
                dry_run: None,
                plan_id: None,
                native_request: None,

                lint_request: None,
            },
            &ctx.root,
            &fs,
            None,
        )?
    };

    // 4. Translate the inventory into the typed observed-scan document,
    // sharing one per-command fingerprint cache across scan validation and
    // index/evidence merge so every source path is hashed at most once.
    let _merge_span = crate::timings::span("scan.merge_and_persist");
    let entries = outcome
        .response
        .result
        .as_ref()
        .and_then(|result| result.entries.as_deref())
        .unwrap_or(&[]);
    let mut fingerprints = super::index::FingerprintCache::new(&fs);
    let (document, admitted) = build_document_with_cache(
        &mut fingerprints,
        &outcome.response,
        entries,
        &project,
        request,
        EvidenceAdmission::Standalone {
            model: &ctx.model,
            policy: policy.as_ref(),
            read_scopes: &outcome.confinement.effective.read_scopes,
        },
    )?;

    // 5. Merge the native scan and any live-admitted evidence atomically.
    // Raw observe updates have no authority to submit the latter.
    let bytes = serde_json::to_vec(&document).map_err(|_| invalid_set("document-shape"))?;
    let receipt = match admitted {
        Some(evidence) => {
            super::index::update_admitted_with_cache(ctx, &bytes, evidence, &mut fingerprints)
        }
        None => super::update_index(ctx, &bytes),
    }
    .map_err(DomainResult::invalid)?;
    let test_bindings = super::load_index(ctx)
        .map_err(DomainResult::invalid)?
        .map(|index| index.test_bindings.len())
        .unwrap_or(0);
    let propagated = crate::privacy::export::propagated_class(&ctx.root);
    Ok(ScanReceipt {
        status: "valid",
        operation: "scan",
        mode: super::version::MODE,
        project,
        target: Some(request.target.to_owned()),
        profile: request.profile.map(str::to_owned),
        adapter: receipt.adapter,
        revision: receipt.revision,
        profile_digest: outcome.response.evidence.scan_profile_digest.clone(),
        symbols: receipt.symbols,
        endpoints: receipt.endpoints,
        schemas: receipt.schemas,
        test_bindings,
        explicit: receipt.explicit,
        confirmed: receipt.confirmed,
        inferred: receipt.inferred,
        stale: receipt.stale,
        moved: receipt.moved,
        staled: receipt.staled,
        confinement: Some(outcome.confinement),
        class: propagated.as_ref().map(|(labels, _)| labels.clone()),
        policy_ref: propagated.map(|(_, policy)| policy),
    })
}

/// Pure watch seam: validate the inventory through the accepted observed
/// decoder, without loading/updating an index or publishing any receipt.
#[doc(hidden)]
pub fn validate_ephemeral(
    ctx: &super::ObservedContext,
    response: &wire::ResponseEnvelope,
    target: &str,
    profile: Option<&str>,
    command: &AdapterCommand,
) -> Result<(), DomainResult> {
    let project = ctx
        .model
        .project
        .as_ref()
        .ok_or_else(|| invalid_set("project-missing"))?;
    let entries = response
        .result
        .as_ref()
        .and_then(|result| result.entries.as_deref())
        .unwrap_or(&[]);
    let request = ScanRequest {
        target,
        profile,
        command: command.clone(),
        limits: crate::target_protocol::transport::TransportLimits::default(),
    };
    // Watch partitions have no standalone scan package or launch selection.
    let (document, _) = build_document(
        &ctx.root,
        response,
        entries,
        &project.id,
        &request,
        EvidenceAdmission::Ephemeral,
    )?;
    let bytes = serde_json::to_vec(&document).map_err(|_| invalid_set("document-shape"))?;
    super::wire::parse_scan(&bytes, ctx.model.model_version).map_err(DomainResult::invalid)?;
    Ok(())
}

/// Check the native inventory and evidence envelope from a live conformance exchange.
#[doc(hidden)]
pub fn validate_conformance_envelope(
    root: &std::path::Path,
    exchange: &crate::target_protocol::CallOutcome,
    project: &str,
    request: &ScanRequest<'_>,
) -> Result<bool, DomainResult> {
    let entries = exchange
        .response
        .result
        .as_ref()
        .and_then(|result| result.entries.as_deref())
        .unwrap_or_default();
    build_document(
        root,
        &exchange.response,
        entries,
        project,
        request,
        EvidenceAdmission::Conformance(&exchange.confinement.effective.read_scopes),
    )?;
    Ok(exchange
        .response
        .result
        .as_ref()
        .and_then(|result| result.evidence_groups.as_ref())
        .is_some_and(|groups| groups.iter().any(|group| !group.facts.is_empty())))
}

/// The registered invalid set for a refused document, owned by the
/// observed scan classification tags.
fn invalid_set(detail: &'static str) -> DomainResult {
    DomainResult::invalid(super::diagnostic::scan_invalid_set(detail, None))
}

/// The unsupported refusal when no adapter survives selection: the
/// registered `target.capability-unsupported` rule with the stable
/// exclusion reason, projected as the unsupported exit class.
fn unsupported_operation(reason: &'static str) -> DomainResult {
    use crate::diagnostics::types::{token_value, DataObject};
    let mut data = DataObject::new();
    data.insert("detail".to_owned(), token_value(reason));
    let set = match crate::diagnostics::normalize::build(
        "target.capability-unsupported",
        None,
        None,
        data,
    ) {
        Ok(item) => DiagnosticSet::try_from_unsorted(vec![item], Status::Unsupported)
            .unwrap_or_else(|_| crate::result::singleton_set("diagnostics.registry-invalid")),
        Err(_) => crate::result::singleton_set("diagnostics.registry-invalid"),
    };
    DomainResult::UnsupportedOperation { diagnostics: set }
}

/// The closed member set of one entry detail token (bounded compact
/// JSON): the proposed semantic id `s` (required), the native stable key
/// `n`, the 1-based declaration line `l`, the proposed confidence `q`,
/// and the native test binding `t` (`<test-path>#<name>`).
const DETAIL_KEYS: &[&str] = &["s", "n", "l", "q", "t"];

/// One parsed entry detail.
struct EntryDetail {
    semantic: String,
    native: String,
    line: Option<u64>,
    confidence: String,
    test: Option<String>,
}

/// Parse and validate one entry detail token against the closed shape.
fn parse_detail(entry: &wire::ScanEntry) -> Result<EntryDetail, DomainResult> {
    let Some(detail_text) = &entry.detail else {
        return Err(invalid_set("entry-detail-missing"));
    };
    let value: Json = serde_json::from_str(detail_text).map_err(|_| invalid_set("entry-detail"))?;
    let map = value
        .as_object()
        .ok_or_else(|| invalid_set("entry-detail"))?;
    if map.keys().any(|key| !DETAIL_KEYS.contains(&key.as_str())) {
        return Err(invalid_set("entry-detail"));
    }
    let semantic = string_member(map, "s")?;
    if !crate::trace::id::is_semantic_id(&semantic) {
        return Err(invalid_set("entry-detail"));
    }
    let native = string_member(map, "n")?;
    if native.is_empty() || native.len() > 256 || native.chars().any(|c| c.is_control()) {
        return Err(invalid_set("entry-detail"));
    }
    let line = match map.get("l") {
        None => None,
        Some(value) => {
            let line = value.as_u64().ok_or_else(|| invalid_set("entry-detail"))?;
            if line == 0 || line > 1_000_000 {
                return Err(invalid_set("entry-detail"));
            }
            Some(line)
        }
    };
    let confidence = match map.get("q") {
        None => "medium".to_owned(),
        Some(value) => {
            let confidence = value.as_str().ok_or_else(|| invalid_set("entry-detail"))?;
            if super::types::Confidence::parse(confidence).is_none() {
                return Err(invalid_set("entry-detail"));
            }
            confidence.to_owned()
        }
    };
    let test = match map.get("t") {
        None => None,
        Some(value) => {
            let test = value.as_str().ok_or_else(|| invalid_set("entry-detail"))?;
            if test.is_empty() || test.len() > 256 || test.chars().any(|c| c.is_control()) {
                return Err(invalid_set("entry-detail"));
            }
            Some(test.to_owned())
        }
    };
    Ok(EntryDetail {
        semantic,
        native,
        line,
        confidence,
        test,
    })
}

fn string_member(map: &serde_json::Map<String, Json>, key: &str) -> Result<String, DomainResult> {
    map.get(key)
        .and_then(Json::as_str)
        .map(str::to_owned)
        .ok_or_else(|| invalid_set("entry-detail"))
}

/**
 * Resolve one entry evidence reference target: when the adapter's
 * native-id proposal matches another scanned entry's native id, the
 * reference points at that entry's proposed semantic id (an internal
 * graph edge); otherwise the adapter's spelling is kept as the edge
 * target verbatim (an external or unresolved edge). Either way the
 * edge survives into the merged evidence.
 */
fn resolve_reference_target(
    target: &str,
    semantics: &std::collections::BTreeMap<String, String>,
) -> String {
    semantics
        .get(target)
        .cloned()
        .unwrap_or_else(|| target.to_owned())
}

enum EvidenceAdmission<'a> {
    Standalone {
        model: &'a crate::loader::NormalizedModel,
        policy: Option<&'a super::evidence::Policy>,
        read_scopes: &'a [String],
    },
    Ephemeral,
    Conformance(&'a [String]),
}

/// Assemble the observed-scan document from the adapter response. Every
/// entry contributes one candidate for its proposed semantic id; a
/// semantic id proposed by several entries produces ONE binding whose
/// candidate set holds all of them — the core never collapses the set to
/// a first match. Fingerprints are computed here, from the real tree.
fn build_document(
    root: &std::path::Path,
    response: &wire::ResponseEnvelope,
    entries: &[wire::ScanEntry],
    project: &str,
    request: &ScanRequest<'_>,
    admission: EvidenceAdmission<'_>,
) -> Result<(Json, Option<super::evidence::Admitted>), DomainResult> {
    let fs = crate::project_fs::Fs::open(root).map_err(|_| {
        DomainResult::from(&TargetFailure::RequestInvalid {
            detail: "project-root",
        })
    })?;
    let mut fingerprints = super::index::FingerprintCache::new(&fs);
    build_document_with_cache(
        &mut fingerprints,
        response,
        entries,
        project,
        request,
        admission,
    )
}

fn build_document_with_cache(
    fingerprints: &mut super::index::FingerprintCache<'_>,
    response: &wire::ResponseEnvelope,
    entries: &[wire::ScanEntry],
    project: &str,
    request: &ScanRequest<'_>,
    admission: EvidenceAdmission<'_>,
) -> Result<(Json, Option<super::evidence::Admitted>), DomainResult> {
    let native_inventory =
        crate::target_protocol::version::supports_native_scan(&response.protocol_version);
    if entries
        .iter()
        .all(|entry| crate::project_fs::source_path_violation(&entry.path).is_none())
    {
        let _span = crate::timings::span("observed.fingerprint");
        fingerprints.prefetch(entries.iter().map(|entry| entry.path.as_str()));
    }
    let mut parsed = Vec::with_capacity(entries.len());
    let mut native_symbols = Vec::new();
    for entry in entries {
        if crate::project_fs::source_path_violation(&entry.path).is_some() {
            return Err(invalid_set("entry-path"));
        }
        if let Some(expected) = entry
            .evidence
            .as_ref()
            .and_then(|e| e.source_digest.as_ref())
        {
            if file_fingerprint(fingerprints, &entry.path) != Some(expected.as_str()) {
                return Err(invalid_set("entry-custody"));
            }
        }
        if super::types::SymbolKind::parse(&entry.kind).is_none() {
            return Err(invalid_set("entry-kind"));
        }
        let detail = parse_detail(entry)?;
        if native_inventory {
            let evidence = entry
                .evidence
                .as_ref()
                .ok_or_else(|| invalid_set("native-inventory"))?;
            let nodes = evidence
                .native_symbols
                .as_ref()
                .ok_or_else(|| invalid_set("native-inventory"))?;
            if !crate::native_symbols::valid_entry(nodes, &detail.native, &entry.path)
                || nodes
                    .iter()
                    .find(|node| node.native == detail.native)
                    .map(|node| &node.signature)
                    != Some(&evidence.signature)
            {
                return Err(invalid_set("native-inventory"));
            }
            native_symbols.extend(nodes.iter().cloned());
        }
        parsed.push((entry, detail));
    }
    native_symbols.sort_by(|a, b| a.native.cmp(&b.native));
    if native_inventory && !crate::native_symbols::valid(&native_symbols) {
        return Err(invalid_set("native-inventory"));
    }
    let mut admitted = match &admission {
        EvidenceAdmission::Standalone {
            policy,
            read_scopes,
            ..
        } => super::evidence::admit(
            *policy,
            response,
            (project, request.target, request.profile),
            entries,
            &native_symbols,
            read_scopes,
        )
        .map_err(invalid_set)?,
        EvidenceAdmission::Ephemeral => None,
        EvidenceAdmission::Conformance(read_scopes) => {
            super::evidence::verify_envelope(response, entries, &native_symbols, read_scopes)
                .map_err(invalid_set)?;
            None
        }
    };
    if let (
        Some(evidence),
        EvidenceAdmission::Standalone {
            model,
            policy: Some(policy),
            ..
        },
    ) = (&mut admitted, &admission)
    {
        let roots = parsed
            .iter()
            .map(|(_, detail)| detail.native.as_str())
            .collect();
        evidence
            .resolve_bindings(policy, model, &roots)
            .map_err(invalid_set)?;
    }

    let mut grouped: std::collections::BTreeMap<
        String,
        Vec<(String, &wire::ScanEntry, EntryDetail)>,
    > = std::collections::BTreeMap::new();
    let mut semantics = std::collections::BTreeMap::new();
    let mut tests = Vec::new();
    for (entry, mut detail) in parsed {
        let kind = if let Some((symbol, kind)) =
            admitted.as_ref().and_then(|e| e.binding(&detail.native))
        {
            detail.semantic = symbol.to_owned();
            kind.key().to_owned()
        } else {
            entry.kind.clone()
        };
        semantics
            .entry(detail.native.clone())
            .or_insert_with(|| detail.semantic.clone());
        if let Some(test) = &detail.test {
            tests.push((detail.semantic.clone(), test.clone()));
        }
        let group = grouped.entry(detail.semantic.clone()).or_default();
        group.push((kind, entry, detail));
    }

    let legacy_http =
        response.protocol_version == crate::target_protocol::version::HTTP_SCAN_VERSION;
    let http_inventory = legacy_http
        || matches!(&admission, EvidenceAdmission::Standalone { policy: Some(policy), .. }
            if policy.http_projection.is_some());
    let ephemeral_generic = matches!(
        &admission,
        EvidenceAdmission::Ephemeral | EvidenceAdmission::Conformance(_)
    ) && response.protocol_version
        == crate::target_protocol::version::EVIDENCE_SCAN_VERSION;
    let native_uncertainty = response
        .evidence
        .native_uncertainty
        .as_deref()
        .unwrap_or_default();
    if !crate::native_symbols::valid_uncertainty_for(
        native_uncertainty,
        http_inventory || ephemeral_generic,
    ) {
        return Err(invalid_set("native-uncertainty"));
    }
    for uncertainty in native_uncertainty {
        if file_fingerprint(fingerprints, &uncertainty.path)
            != Some(uncertainty.source_digest.as_str())
        {
            return Err(invalid_set("native-uncertainty-custody"));
        }
    }
    let mut binding_evidence = Vec::new();
    let mut symbols = Vec::with_capacity(grouped.len());
    for (semantic, group) in &grouped {
        let kind = group[0].0.clone();
        if group.iter().any(|(other, _, _)| other != &kind)
            && admitted.as_ref().is_some_and(|e| {
                group
                    .iter()
                    .any(|(_, _, detail)| e.binding(&detail.native).is_some())
            })
        {
            return Err(invalid_set("evidence-binding-kind-conflict"));
        }
        let mut candidates = Vec::with_capacity(group.len());
        for (_, entry, detail) in group {
            candidates.push(serde_json::json!({
                "native": detail.native,
                "path": entry.path,
                "line": detail.line,
                "fingerprint": file_fingerprint(fingerprints, &entry.path),
                "confidence": detail.confidence,
            }));
        }
        candidates.sort_by(|left, right| {
            let key = |value: &Json| (value["native"].as_str().unwrap_or_default().to_owned(),);
            key(left).cmp(&key(right))
        });
        let unambiguous = group.len() == 1;
        let (_, entry, detail) = &group[0];
        let mut symbol = serde_json::Map::new();
        symbol.insert("id".to_owned(), Json::String(semantic.clone()));
        symbol.insert("kind".to_owned(), Json::String(kind));
        symbol.insert(
            "mappingConfidence".to_owned(),
            Json::String(detail.confidence.clone()),
        );
        if unambiguous {
            symbol.insert("stableKey".to_owned(), Json::String(detail.native.clone()));
            let mut location = serde_json::Map::new();
            location.insert("path".to_owned(), Json::String(entry.path.clone()));
            if let Some(line) = detail.line {
                location.insert("line".to_owned(), Json::Number(line.into()));
            }
            symbol.insert("location".to_owned(), Json::Object(location));
            symbol.insert(
                "fingerprint".to_owned(),
                serde_json::json!(file_fingerprint(fingerprints, &entry.path)),
            );
        }
        // Issue #44: the typed scan-entry evidence member flows into the
        // merged binding's observed evidence, so signature digests and
        // outbound references reach the dependency graph end to end. The
        // references' `target` spellings are native stable keys of other
        // scanned symbols where they can be resolved; unresolved targets
        // keep the adapter's proposal as an external edge.
        if let Some(evidence) = &entry.evidence {
            let mut evidence_map = serde_json::Map::new();
            if let Some(signature) = &evidence.signature {
                evidence_map.insert("signature".to_owned(), Json::String(signature.clone()));
            }
            if !evidence.references.is_empty() {
                let references: Vec<Json> = evidence
                    .references
                    .iter()
                    .map(|reference| {
                        serde_json::json!({
                            "target": resolve_reference_target(
                                &reference.target, &semantics,
                            ),
                            "role": reference.role,
                            "confidence": reference.confidence,
                        })
                    })
                    .collect();
                evidence_map.insert("references".to_owned(), Json::Array(references));
            }
            if !evidence_map.is_empty() {
                symbol.insert("evidence".to_owned(), Json::Object(evidence_map));
            }
        }
        if native_inventory {
            for (_, candidate_entry, candidate_detail) in group {
                let ev = candidate_entry
                    .evidence
                    .as_ref()
                    .ok_or_else(|| invalid_set("native-inventory"))?;
                let mut fresh = serde_json::Map::new();
                if let Some(signature) = &ev.signature {
                    fresh.insert("signature".to_owned(), serde_json::json!(signature));
                }
                if !ev.references.is_empty() {
                    fresh.insert("references".to_owned(), Json::Array(ev.references.iter().map(|r| serde_json::json!({
                        "target": resolve_reference_target(&r.target, &semantics), "role":r.role, "confidence":r.confidence
                    })).collect()));
                }
                binding_evidence.push(serde_json::json!({"symbol":semantic,"native":candidate_detail.native,"evidence":fresh}));
            }
            // Separate candidate evidence prevents a first-match signature
            // from being attributed to an ambiguous, unchosen binding.
            if !unambiguous {
                symbol.remove("evidence");
            }
        }
        symbol.insert("candidates".to_owned(), Json::Array(candidates));
        symbols.push(Json::Object(symbol));
    }

    // Native test bindings: `t` is `<test-path>#<name>`; the test file
    // is the part before the last `#`, fingerprinted from the real tree.
    let mut test_bindings = Vec::new();
    tests.sort();
    tests.dedup();
    for (symbol, binding) in tests {
        let (path, id) = match binding.rsplit_once('#') {
            Some((path, name)) => (path.to_owned(), format!("{path}#{name}")),
            None => (binding.clone(), binding.clone()),
        };
        if crate::project_fs::source_path_violation(&path).is_some() {
            return Err(invalid_set("test-binding-path"));
        }
        test_bindings.push(serde_json::json!({
            "id": id,
            "symbol": symbol,
            "path": path,
            "fingerprint": file_fingerprint(fingerprints, &path),
        }));
    }

    // The scan revision binds the adapter identity and the exact
    // response id: one exchange is one revision, deterministically.
    let adapter = &response.evidence.adapter;
    let revision_payload = (
        adapter.id.as_str(),
        adapter.version.as_str(),
        adapter.digest.as_str(),
        response.request_id.as_str(),
    );
    // Preserve predecessor revision bytes. The explicitly negotiated
    // successor also binds the exact normalized launch policy, including
    // exclusions and provenance, rather than merely the profile id.
    let revision_bytes = if let Some(runtime) = &response.evidence.compiler_runtime {
        serde_json::to_vec(&(
            revision_payload,
            &response.evidence.scan_profile_digest,
            runtime,
        ))
    } else if let Some(profile_digest) = &response.evidence.scan_profile_digest {
        serde_json::to_vec(&(revision_payload, profile_digest))
    } else {
        serde_json::to_vec(&revision_payload)
    }
    .map_err(|_| invalid_set("document-shape"))?;
    let revision = if let Some(ref evidence) = admitted {
        crate::runtime::digest(
            &serde_json::to_vec(&(revision_bytes, evidence.revision_digest()))
                .map_err(|_| invalid_set("document-shape"))?,
        )
    } else {
        crate::runtime::digest(&revision_bytes)
    };

    let mut document = serde_json::Map::new();
    document.insert(
        "schemaVersion".to_owned(),
        Json::String(
            if http_inventory {
                super::version::HTTP_SCAN_SCHEMA_VERSION
            } else if response.protocol_version
                == crate::target_protocol::version::SOURCE_PATH_VERSION
            {
                super::version::SOURCE_SCAN_SCHEMA_VERSION
            } else if native_inventory {
                super::version::NATIVE_SCAN_SCHEMA_VERSION
            } else {
                super::version::SCAN_SCHEMA_VERSION
            }
            .to_owned(),
        ),
    );
    document.insert(
        "adapter".to_owned(),
        serde_json::json!({
            "id": adapter.id,
            "version": adapter.version,
            "digest": adapter.digest,
        }),
    );
    document.insert("project".to_owned(), Json::String(project.to_owned()));
    document.insert("revision".to_owned(), Json::String(revision));
    document.insert("symbols".to_owned(), Json::Array(symbols));
    if native_inventory {
        document.insert(
            "nativeSymbols".to_owned(),
            serde_json::to_value(native_symbols).map_err(|_| invalid_set("native-inventory"))?,
        );
        binding_evidence.sort_by(|a, b| {
            (a["symbol"].as_str(), a["native"].as_str())
                .cmp(&(b["symbol"].as_str(), b["native"].as_str()))
        });
        document.insert("bindingEvidence".to_owned(), Json::Array(binding_evidence));
        let native_uncertainty: Vec<_> = native_uncertainty
            .iter()
            .filter(|row| !ephemeral_generic || row.kind != "framework-route")
            .collect();
        document.insert(
            "nativeUncertainty".to_owned(),
            serde_json::to_value(native_uncertainty)
                .map_err(|_| invalid_set("native-uncertainty"))?,
        );
    }
    if http_inventory {
        let mut projected = admitted
            .as_ref()
            .map(super::evidence::Admitted::http_routes)
            .transpose()
            .map_err(invalid_set)?
            .unwrap_or_default();
        // Pre-index entry digests and native symbols once so route validation
        // runs in O(routes * sources) instead of O(routes * sources * entries).
        let entry_digests: std::collections::HashSet<(&str, &str)> = entries
            .iter()
            .filter_map(|entry| {
                let digest = entry.evidence.as_ref()?.source_digest.as_deref()?;
                Some((entry.path.as_str(), digest))
            })
            .collect();
        let mut native_by_id: std::collections::HashMap<
            &str,
            &crate::native_symbols::NativeSymbol,
        > = std::collections::HashMap::new();
        for node in entries
            .iter()
            .filter_map(|entry| entry.evidence.as_ref())
            .filter_map(|evidence| evidence.native_symbols.as_ref())
            .flatten()
        {
            native_by_id.entry(node.native.as_str()).or_insert(node);
        }
        let mut authorized_policies: std::collections::HashMap<(String, String), bool> =
            std::collections::HashMap::new();
        let mut endpoints = Vec::new();
        for (kind, entry, detail) in grouped.values().flatten() {
            let routes = if legacy_http {
                entry.evidence.as_ref().and_then(|e| e.http_routes.clone())
            } else {
                projected.remove(&detail.native)
            };
            let Some(routes) = routes else {
                continue;
            };
            if kind != "endpoint" || routes.len() > 64 {
                return Err(invalid_set("http-projection-carrier"));
            }
            for route in routes {
                let policy_ok = *authorized_policies
                    .entry((route.provider.clone(), route.policy_digest.clone()))
                    .or_insert_with(|| {
                        crate::http_routes::authorized_policy(
                            &request.command.args,
                            &route.provider,
                            &route.policy_digest,
                        )
                    });
                if !policy_ok
                    || route.handler_native != detail.native
                    || route.sources.iter().any(|source| {
                        !entry_digests
                            .contains(&(source.path.as_str(), source.source_digest.as_str()))
                    })
                {
                    return Err(invalid_set("http-source-custody"));
                }
                for native in [&route.handler_native, &route.application_native] {
                    let Some(node) = native_by_id.get(native.as_str()).copied() else {
                        return Err(invalid_set("http-native-identity"));
                    };
                    if !route.sources.iter().any(|s| s.path == node.path) {
                        return Err(invalid_set("http-source-custody"));
                    }
                }
                let module = detail.semantic.split('.').next().unwrap_or_default();
                endpoints.push(serde_json::json!({"id":route.stable_id(module),"method":route.method,"path":route.path,"symbol":detail.semantic,"httpEvidence":route}));
                if endpoints.len() > super::version::MAX_ENDPOINTS {
                    return Err(invalid_set("http-route-bound"));
                }
            }
        }
        if !projected.is_empty() {
            return Err(invalid_set("http-projection-carrier"));
        }
        endpoints.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        document.insert("endpoints".to_owned(), Json::Array(endpoints));
    }
    document.insert("target".to_owned(), Json::String(request.target.to_owned()));
    if let Some(profile) = request.profile {
        document.insert("profile".to_owned(), Json::String(profile.to_owned()));
    }
    if !test_bindings.is_empty() {
        document.insert("testBindings".to_owned(), Json::Array(test_bindings));
    }
    Ok((Json::Object(document), admitted))
}

fn file_fingerprint<'a>(
    fingerprints: &'a mut super::index::FingerprintCache<'_>,
    relative: &str,
) -> Option<&'a str> {
    fingerprints.get(relative)
}

#[cfg(test)]
mod envelope_tests {
    use super::*;

    #[test]
    fn ephemeral_scan_validates_inventory_with_unselected_generic_evidence() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("tests/fixtures/observed/task-domain");
        let model = crate::loader::normalize_captured_root(&root).unwrap();
        let ctx = crate::observed::ObservedContext { root, model };
        let path = "src/tasks.ts";
        let digest = crate::runtime::digest(&std::fs::read(ctx.root.join(path)).unwrap());
        let detail = serde_json::json!({"s":"taskboard.task","n":"root","l":1}).to_string();
        let mut response: wire::ResponseEnvelope = serde_json::from_value(serde_json::json!({
            "protocol": crate::target_protocol::version::PROTOCOL_TOKEN,
            "protocol_version": crate::target_protocol::version::EVIDENCE_SCAN_VERSION,
            "request_id": digest, "operation": "scan", "status": "ok",
            "evidence": {
                "adapter": {"id": "example-scanner", "version": "1.0.0", "digest": digest},
                "scan_profile_digest": digest, "native_uncertainty": []
            },
            "result": {
                "entries": [{
                    "path": path, "kind": "entity", "detail": detail,
                    "evidence": {
                        "source_digest": digest, "signature": digest,
                        "native_symbols": [{
                            "native": "root", "qualified_name": "root", "family": "interface",
                            "path": path, "line": 1, "end_line": 1, "slot": "static",
                            "declaration_only": true, "signature": digest
                        }]
                    }
                }],
                "evidence_groups": [{
                    "family": "example", "coverage": "complete",
                    "package_digest": digest, "schema_digest": digest,
                    "facts": [{
                        "subject": "root", "key": "example", "references": {},
                        "sources": [{"path": path, "source_digest": digest}], "payload": 1
                    }]
                }]
            }
        }))
        .unwrap();
        let request = ScanRequest {
            target: "example",
            profile: None,
            command: AdapterCommand {
                program: "unused".into(),
                args: Vec::new(),
            },
            limits: Default::default(),
        };
        validate_ephemeral(&ctx, &response, request.target, None, &request.command).unwrap();

        let entries = response.result.as_ref().unwrap().entries.as_ref().unwrap();
        let refused = build_document(
            &ctx.root,
            &response,
            entries,
            "taskboard",
            &request,
            EvidenceAdmission::Standalone {
                model: &ctx.model,
                policy: None,
                read_scopes: &["src/**".into()],
            },
        );
        assert!(refused
            .err()
            .unwrap()
            .to_json_string()
            .contains("evidence-family-disabled"));

        response.evidence.native_uncertainty.as_mut().unwrap().push(
            crate::native_symbols::NativeUncertainty {
                path: path.into(),
                kind: "framework-route".into(),
                detail: "dynamic-registration".into(),
                line: Some(1),
                source_digest: digest,
            },
        );
        validate_ephemeral(&ctx, &response, request.target, None, &request.command).unwrap();

        response.result.as_mut().unwrap().entries.as_mut().unwrap()[0]
            .evidence
            .as_mut()
            .unwrap()
            .source_digest = Some(crate::runtime::digest(b"wrong"));
        let refused = validate_ephemeral(&ctx, &response, request.target, None, &request.command);
        assert!(refused
            .unwrap_err()
            .to_json_string()
            .contains("entry-custody"));
    }

    fn receipt(class: Option<Vec<&str>>) -> ScanReceipt {
        ScanReceipt {
            status: "valid",
            operation: "scan",
            mode: super::super::version::MODE,
            project: "p".to_owned(),
            target: None,
            profile: None,
            adapter: "a".to_owned(),
            revision: "r".to_owned(),
            profile_digest: None,
            symbols: 0,
            endpoints: 0,
            schemas: 0,
            test_bindings: 0,
            explicit: 0,
            confirmed: 0,
            inferred: 0,
            stale: 0,
            moved: Vec::new(),
            staled: Vec::new(),
            confinement: None,
            class: class
                .as_ref()
                .map(|labels| labels.iter().map(|label| (*label).to_owned()).collect()),
            policy_ref: class
                .is_some()
                .then(|| crate::privacy::refs::POLICY_IDENTITY.to_owned()),
        }
    }

    /// The #119 envelope members are additive: without them the wire is
    /// byte-identical to the historical receipt shape, and with them
    /// they serialize under the exact `class`/`policyRef` spellings.
    #[test]
    fn envelope_members_are_additive() {
        let plain = serde_json::to_value(receipt(None)).expect("plain receipt serializes");
        assert!(!plain.as_object().unwrap().contains_key("class"));
        assert!(!plain.as_object().unwrap().contains_key("policyRef"));

        let propagated = serde_json::to_value(receipt(Some(vec!["internal"])))
            .expect("propagated receipt serializes");
        assert_eq!(propagated["class"], serde_json::json!(["internal"]));
        assert_eq!(
            propagated["policyRef"],
            crate::privacy::refs::POLICY_IDENTITY
        );
    }

    fn build_synthetic_http_inventory(
        root: &std::path::Path,
        file_count: usize,
        symbol_count: usize,
        route_count: usize,
        sources_per_route: usize,
    ) -> (
        wire::ResponseEnvelope,
        ScanRequest<'static>,
        super::super::types::ObservedIndex,
    ) {
        assert!(file_count >= sources_per_route.max(2));
        assert!(route_count <= symbol_count);
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).expect("create synthetic src dir");
        let mut file_paths = Vec::with_capacity(file_count);
        let mut file_digests = Vec::with_capacity(file_count);
        for index in 0..file_count {
            let rel = format!("src/mod_{index:03}.ts");
            let content = format!("export const module_{index} = {index};\n");
            std::fs::write(root.join(&rel), content.as_bytes()).expect("write synthetic source");
            file_digests.push(crate::runtime::digest(content.as_bytes()));
            file_paths.push(rel);
        }
        let providers = serde_json::json!([{ "id": "express", "state": "enabled" }]);
        let policy_raw = serde_json::json!({
            "schema": "lekalo/framework-policy",
            "version": 1,
            "providers": providers
        })
        .to_string();
        let policy_digest = crate::runtime::digest(
            &serde_json::to_vec(&serde_json::json!({ "providers": providers }))
                .expect("serialize policy providers"),
        );
        let app_native = "native_00000".to_owned();
        let app_path = file_paths[0].clone();
        let app_digest = file_digests[0].clone();

        let mut entries = Vec::with_capacity(symbol_count);
        let mut index_symbols = Vec::with_capacity(symbol_count);
        let mut index_endpoints = Vec::with_capacity(route_count);
        let mut index_native_symbols = Vec::with_capacity(symbol_count);
        let mut index_binding_evidence = Vec::with_capacity(symbol_count);
        let mut index_tests = Vec::new();
        let mut uncertainties = Vec::new();
        let adapter_digest = crate::runtime::digest(b"synthetic-adapter");
        let revision = crate::runtime::digest(b"synthetic-revision");

        for i in 0..symbol_count {
            let file_idx = i % file_count;
            let path = &file_paths[file_idx];
            let digest = &file_digests[file_idx];
            let native = format!("native_{i:05}");
            let semantic = format!("taskboard.sym_{i:05}");
            let is_route = i > 0 && i <= route_count;
            let kind_str = if is_route { "endpoint" } else { "entity" };
            let kind = if is_route {
                super::super::types::SymbolKind::Endpoint
            } else {
                super::super::types::SymbolKind::Entity
            };
            let test_ref =
                (i < file_count * 2).then(|| format!("{}#case_{i}", file_paths[file_idx]));
            let detail = match &test_ref {
                Some(t) => serde_json::json!({"s": semantic, "n": native, "l": 1, "t": t}),
                None => serde_json::json!({"s": semantic, "n": native, "l": 1}),
            }
            .to_string();
            let node = crate::native_symbols::NativeSymbol {
                native: native.clone(),
                qualified_name: native.clone(),
                family: "function".to_owned(),
                path: path.clone(),
                line: 1,
                end_line: 1,
                member_of: None,
                slot: "static".to_owned(),
                declaration_only: false,
                signature: Some(digest.clone()),
            };
            let http_routes = if is_route {
                let mut route_sources = std::collections::BTreeMap::new();
                route_sources.insert(app_path.clone(), app_digest.clone());
                route_sources.insert(path.clone(), digest.clone());
                for offset in 0..sources_per_route {
                    let s_idx = (file_idx + offset) % file_count;
                    route_sources.insert(file_paths[s_idx].clone(), file_digests[s_idx].clone());
                    if route_sources.len() >= sources_per_route {
                        break;
                    }
                }
                let sources: Vec<crate::http_routes::RouteSource> = route_sources
                    .into_iter()
                    .map(|(p, d)| crate::http_routes::RouteSource {
                        path: p,
                        source_digest: d,
                    })
                    .collect();
                let route = crate::http_routes::HttpRouteEvidence {
                    provider: "express".to_owned(),
                    rules_revision: "1.0.0".to_owned(),
                    policy_digest: policy_digest.clone(),
                    method: "GET".to_owned(),
                    path: format!("/items/{i}"),
                    application_native: app_native.clone(),
                    handler_native: native.clone(),
                    operation_id: None,
                    registration_path: path.clone(),
                    registration_line: 1,
                    sources,
                    confidence: "high".to_owned(),
                };
                index_endpoints.push(super::super::types::EndpointRecord {
                    id: route.stable_id("taskboard"),
                    method: route.method.clone(),
                    path: route.path.clone(),
                    symbol: semantic.clone(),
                    http_evidence: Some(route.clone()),
                });
                Some(vec![route])
            } else {
                None
            };
            entries.push(wire::ScanEntry {
                path: path.clone(),
                kind: kind_str.to_owned(),
                detail: Some(detail),
                evidence: Some(wire::ScanEntryEvidence {
                    signature: Some(digest.clone()),
                    references: Vec::new(),
                    source_digest: Some(digest.clone()),
                    native_symbols: Some(vec![node.clone()]),
                    http_routes,
                }),
            });
            let ev = super::super::types::Evidence {
                signature: Some(digest.clone()),
                ..Default::default()
            };
            index_binding_evidence.push(super::super::types::BindingEvidence {
                symbol: semantic.clone(),
                native: native.clone(),
                evidence: ev.clone(),
            });
            index_native_symbols.push(node);
            index_symbols.push(super::super::types::SymbolRecord {
                id: semantic.clone(),
                kind,
                stable_key: Some(native.clone()),
                location: Some(super::super::types::SourceLocation {
                    path: path.clone(),
                    line: Some(1),
                }),
                fingerprint: Some(digest.clone()),
                status: super::super::types::BindingStatus::Inferred,
                state: super::super::types::BindingState::Current,
                promoted: false,
                promotion: None,
                evidence: ev,
                provenance: super::super::types::Provenance {
                    origin: super::super::types::Origin::Observed,
                    confidence: super::super::types::Confidence::Medium,
                    adapter: "synthetic-scanner".to_owned(),
                    revision: revision.clone(),
                },
                native_tests: Vec::new(),
                gates: Vec::new(),
                history: Vec::new(),
                candidates: vec![super::super::types::CandidateRecord {
                    native,
                    path: path.clone(),
                    line: Some(1),
                    fingerprint: Some(digest.clone()),
                    confidence: super::super::types::Confidence::Medium,
                }],
            });
            if let Some(t) = test_ref {
                index_tests.push(super::super::types::TestBindingRecord {
                    id: t,
                    symbol: semantic,
                    path: path.clone(),
                    fingerprint: Some(digest.clone()),
                    state: super::super::types::BindingState::Current,
                });
            }
        }
        for file_idx in 0..file_count.min(16) {
            uncertainties.push(crate::native_symbols::NativeUncertainty {
                path: file_paths[file_idx].clone(),
                kind: "any-surface".to_owned(),
                detail: "synthetic".to_owned(),
                line: Some(1),
                source_digest: file_digests[file_idx].clone(),
            });
        }
        uncertainties.sort();
        let response = wire::ResponseEnvelope {
            protocol: crate::target_protocol::version::PROTOCOL_TOKEN.to_owned(),
            protocol_version: crate::target_protocol::version::HTTP_SCAN_VERSION.to_owned(),
            request_id: revision.clone(),
            operation: wire::Operation::Scan,
            status: wire::ResponseStatus::Ok,
            evidence: wire::Evidence {
                adapter: wire::AdapterIdentity {
                    id: "synthetic-scanner".to_owned(),
                    version: "1.0.0".to_owned(),
                    digest: adapter_digest.clone(),
                },
                compiler_runtime: None,
                plan_id: None,
                watch_digest: None,
                scan_profile_digest: Some(policy_digest),
                native_uncertainty: Some(uncertainties.clone()),
            },
            capabilities: None,
            result: Some(wire::OperationResult {
                entries: Some(entries),
                ..Default::default()
            }),
            writes: None,
            progress: None,
            error: None,
        };
        let request = ScanRequest {
            target: "typescript",
            profile: Some("standalone"),
            command: AdapterCommand {
                program: "unused".into(),
                args: vec!["--lekalo-framework-policy-json".to_owned(), policy_raw],
            },
            limits: Default::default(),
        };
        index_symbols.sort_by(|a, b| a.id.cmp(&b.id));
        index_endpoints.sort_by(|a, b| a.id.cmp(&b.id));
        index_native_symbols.sort_by(|a, b| a.native.cmp(&b.native));
        index_binding_evidence.sort_by(|a, b| (&a.symbol, &a.native).cmp(&(&b.symbol, &b.native)));
        index_tests.sort_by(|a, b| (&a.id, &a.symbol).cmp(&(&b.id, &b.symbol)));
        let mut index = super::super::types::ObservedIndex::empty(
            "taskboard",
            super::super::types::AdapterIdentity {
                id: "synthetic-scanner".to_owned(),
                version: "1.0.0".to_owned(),
                digest: Some(adapter_digest),
            },
            &revision,
        );
        index.schema_version = super::super::version::HTTP_INDEX_SCHEMA_VERSION.to_owned();
        index.identity = super::super::version::HTTP_INDEX_IDENTITY.to_owned();
        index.target = Some("typescript".to_owned());
        index.profile = Some("standalone".to_owned());
        index.symbols = index_symbols;
        index.endpoints = index_endpoints;
        index.test_bindings = index_tests;
        index.native_symbols = index_native_symbols;
        index.binding_evidence = index_binding_evidence;
        index.native_uncertainty = uncertainties;
        (response, request, index)
    }

    #[test]
    fn source_files_are_read_at_most_once_per_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file_count = 5;
        let (response, request, index) =
            build_synthetic_http_inventory(dir.path(), file_count, 50, 20, 4);
        let fs = crate::project_fs::Fs::open(dir.path()).expect("open fs");
        let entries = response
            .result
            .as_ref()
            .unwrap()
            .entries
            .as_deref()
            .unwrap();

        let mut scan_cache = super::super::index::FingerprintCache::new(&fs);
        let (document, _) = build_document_with_cache(
            &mut scan_cache,
            &response,
            entries,
            "taskboard",
            &request,
            EvidenceAdmission::Ephemeral,
        )
        .expect("scan document builds");
        assert_eq!(scan_cache.read_count(), file_count);
        let bytes = serde_json::to_vec(&document).expect("serialize scan");
        let parsed = super::super::wire::parse_scan(&bytes, crate::loader::ModelVersion::Current)
            .expect("scan wire parses");
        assert_eq!(parsed.symbols.len(), 50);
        assert_eq!(parsed.endpoints.len(), 20);

        let canonical = super::super::index::canonical_bytes(&index).expect("canonical index");
        let reparsed =
            super::super::index::parse_index(canonical.as_bytes()).expect("index parses");
        assert_eq!(reparsed.endpoints.len(), 20);

        let mut staleness_cache = super::super::index::FingerprintCache::new(&fs);
        let staleness = super::super::index::staleness_with_cache(&index, &mut staleness_cache)
            .expect("staleness succeeds");
        assert_eq!(staleness.current, 50);
        assert_eq!(staleness_cache.read_count(), file_count);

        let mut audit_cache = super::super::index::FingerprintCache::new(&fs);
        let audit = super::super::bindings::audit_with_cache(&index, &mut audit_cache)
            .expect("audit succeeds");
        assert_eq!(audit.current, 50);
        assert_eq!(audit_cache.read_count(), file_count);
    }

    #[test]
    fn large_synthetic_inventory_completes_without_quadratic_blowup() {
        let measure = |symbols: usize, routes: usize| {
            let dir = tempfile::tempdir().expect("tempdir");
            let file_count = 64;
            let (response, request, index) =
                build_synthetic_http_inventory(dir.path(), file_count, symbols, routes, 8);
            let fs = crate::project_fs::Fs::open(dir.path()).expect("open fs");
            let entries = response
                .result
                .as_ref()
                .unwrap()
                .entries
                .as_deref()
                .unwrap();

            let start = std::time::Instant::now();
            let mut scan_cache = super::super::index::FingerprintCache::new(&fs);
            let (document, _) = build_document_with_cache(
                &mut scan_cache,
                &response,
                entries,
                "taskboard",
                &request,
                EvidenceAdmission::Ephemeral,
            )
            .expect("synthetic document builds");
            assert_eq!(document["symbols"].as_array().unwrap().len(), symbols);
            assert_eq!(document["endpoints"].as_array().unwrap().len(), routes);
            assert_eq!(scan_cache.read_count(), file_count);

            let proposals = super::super::bindings::proposals_of(&index);
            assert_eq!(proposals.len(), symbols);

            let mut staleness_cache = super::super::index::FingerprintCache::new(&fs);
            let staleness = super::super::index::staleness_with_cache(&index, &mut staleness_cache)
                .expect("synthetic staleness succeeds");
            assert_eq!(staleness.current, symbols);
            assert_eq!(staleness_cache.read_count(), file_count);

            let mut audit_cache = super::super::index::FingerprintCache::new(&fs);
            let audit = super::super::bindings::audit_with_cache(&index, &mut audit_cache)
                .expect("synthetic audit succeeds");
            assert_eq!(audit.current, symbols);
            assert_eq!(audit_cache.read_count(), file_count);

            let card = super::super::view::inspect_card(&index, "taskboard.sym_00001")
                .expect("inspect card builds");
            assert_eq!(card.endpoints.len(), 1);
            start.elapsed()
        };

        let small = measure(2_500, 500);
        let full = measure(
            super::super::version::MAX_SYMBOLS,
            super::super::version::MAX_ENDPOINTS,
        );
        // 4x increase in both symbols and routes would scale by ~16x+ under
        // the old O(routes * sources * entries) scans; linear/n-log-n scaling
        // stays far below that even under noisy CI runners.
        let small_ms = small.as_millis().max(1);
        let full_ms = full.as_millis();
        assert!(
            full_ms < small_ms * 12 + 500,
            "unexpected super-linear scaling: 2500/500 took {small_ms}ms, 10000/2000 took {full_ms}ms"
        );
    }
}

#[cfg(test)]
mod posture_tests {
    use super::*;
    use crate::adapter_package::trust::RevocationStore;

    fn row(
        id: &str,
        version: &str,
        trust: &str,
        quarantined: bool,
    ) -> crate::adapter_package::InventoryRow {
        crate::adapter_package::InventoryRow {
            id: id.to_owned(),
            version: version.to_owned(),
            digest: format!("sha256:{}", "11".repeat(32)),
            manifest_digest: format!("sha256:{}", "22".repeat(32)),
            trust: trust.to_owned(),
            source: "path:x".to_owned(),
            install_plan_id: None,
            selected: true,
            quarantined,
        }
    }

    fn store(records: &[(&str, &str)]) -> RevocationStore {
        let entries: Vec<String> = records
            .iter()
            .map(|(id, version)| {
                format!("{{\"id\":\"{id}\",\"version\":\"{version}\",\"reason\":\"test\"}}")
            })
            .collect();
        let bytes = format!(
            "{{\"schemaVersion\":\"lekalo/adapter-revocations/v0.3.2\",\"records\":[{}]}}",
            entries.join(",")
        );
        RevocationStore::from_bytes(bytes.as_bytes()).expect("store parses")
    }

    /// Regression (fix round 2 cline F-3 / devin F-6, pinned at unit
    /// level per fix round 4 cline F-NEW-4): the posture decision — an
    /// installed local-development row is selectable in its owning
    /// project, quarantined rows are marked, revocations (exact and `*`)
    /// mark revoked, and unrelated ids never appear.
    #[test]
    fn posture_selection_follows_trust_and_custody() {
        let rows = vec![
            row("scan-adapter", "1.0.0", "local-development", false),
            row("scan-adapter", "0.9.0", "community", true),
            row("other-adapter", "1.0.0", "local-development", false),
        ];
        let postures =
            build_trust_postures(&RevocationStore::default(), rows, "scan-adapter", "1.0.0");
        let posture = postures.get("scan-adapter").expect("posture built");
        // The posture aggregates both installed versions: the selectable
        // 1.0.0 pin keeps the id selectable, while the quarantined 0.9.0
        // copy still marks custody (the selection layer excludes it).
        assert!(
            posture.auto_selectable,
            "local-development is selectable in its owning project"
        );
        assert!(posture.quarantined, "the quarantined copy is marked");
        assert!(!posture.revoked);
        // Unrelated ids do not enter the map.
        assert!(!postures.contains_key("other-adapter"));
    }

    #[test]
    fn quarantined_and_revoked_rows_mark_the_posture() {
        let rows = vec![
            row("q", "1.0.0", "local-development", true),
            row("r", "1.0.0", "local-development", false),
        ];
        let store = store(&[("r", "1.0.0"), ("w", "*")]);
        let postures = build_trust_postures(&store, rows, "q", "1.0.0");
        let quarantined = postures.get("q").expect("q posture");
        assert!(quarantined.quarantined);
        assert!(!quarantined.revoked);

        let postures = build_trust_postures(
            &store,
            vec![row("r", "1.0.0", "local-development", false)],
            "r",
            "1.0.0",
        );
        let revoked = postures.get("r").expect("r posture");
        assert!(revoked.revoked, "an exact-version revocation marks revoked");
        assert!(
            revoked.auto_selectable,
            "revocation is decided independently of selectability"
        );

        // A whole-id `*` row marks any version revoked.
        let postures = build_trust_postures(&store, Vec::new(), "w", "9.9.9");
        assert!(postures.get("w").expect("w posture").revoked);
    }

    /// An empty store and empty inventory degrade to an empty posture
    /// map: nothing is marked, nothing is selectable.
    #[test]
    fn an_empty_store_yields_no_postures() {
        let postures =
            build_trust_postures(&RevocationStore::default(), Vec::new(), "any", "1.0.0");
        assert!(postures.is_empty());
    }

    #[test]
    fn scan_profile_read_roots_admits_scoped_npm_packages_and_exclusions() {
        let profile = serde_json::json!({
            "readRoots": [
                {"kind": "tree", "path": "src"},
                {"kind": "tree", "path": "node_modules/@scope/pkg"},
                {"kind": "file", "path": "node_modules/@types/node/index.d.ts"}
            ],
            "exclusions": [
                "node_modules/.bin",
                "node_modules/@workspace/linked/**"
            ]
        })
        .to_string();
        let args = vec!["--lekalo-project-profile-json".to_owned(), profile];
        let parsed = scan_profile_read_roots(&args)
            .expect("scoped npm readRoots parse")
            .expect("profile present");
        assert_eq!(
            parsed.roots,
            vec![
                "node_modules/@scope/pkg/**",
                "node_modules/@types/node/index.d.ts",
                "src/**"
            ]
        );
        assert_eq!(
            parsed.exclusions,
            vec!["node_modules/.bin", "node_modules/@workspace/linked"]
        );

        for invalid_root in [
            "node_modules/@/pkg",
            "node_modules/@../pkg",
            "node_modules/@@scope/pkg",
            "node_modules/@scope/../secret",
        ] {
            let bad = serde_json::json!({
                "readRoots": [{"kind": "tree", "path": invalid_root}]
            })
            .to_string();
            let err = scan_profile_read_roots(&["--lekalo-project-profile-json".to_owned(), bad])
                .err()
                .expect("malformed @ readRoot must fail");
            assert!(
                err.to_json_string().contains("scan-profile-read-roots"),
                "unexpected error for {invalid_root}: {}",
                err.to_json_string()
            );
        }
    }
}
