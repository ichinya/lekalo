//! The generation authority: the validated Model/IR/lock closure the
//! managed lane plans under (issue #41).
//!
//! A managed plan is never derived from caller-hashed optional bytes. The
//! required semantics come from the exact canonical Model compiled through
//! the accepted loader pipeline into typed IR, pinned by the exact lock
//! revision; the coverage evidence must name those pins and discharge
//! every obligation the ledger requires before any plan exists. The
//! renderer stays pure behind this validated boundary.

use super::{detail, DomainResult, INPUT_INVALID, PLAN_STALE};
use crate::ir::{DefinitionKind, TypeRef};
use crate::loader::{self, LoadSelection};
use crate::lockfile::plan::LockService;
use crate::lockfile::LockState;

/// The exact input pins of one generation: the canonical Model payload, the
/// canonical typed-IR payload, and the exact lock revision, plus the
/// renderable obligations the Model requires.
#[derive(Clone, Debug, PartialEq)]
pub struct Authority {
    /// `sha256:` pin over the canonical Model JSON bytes.
    pub model_digest: String,
    /// `sha256:` pin over the canonical typed-IR JSON bytes.
    pub ir_digest: String,
    /// `sha256:` pin over the exact lock file bytes.
    pub lock_digest: String,
    /// The discriminator of the bound lock schema.
    pub lock_schema: &'static str,
    /// The pinned target protocol of the lock, when published.
    pub lock_protocol: Option<String>,
    /// The compiled Model contract version (e.g. `0.2.16`).
    pub model_version: String,
    /// The compiled project id of the Model.
    pub project_id: String,
    /// The required renderable obligations of the module, sorted by
    /// semantic id: `(semantic id, kind)`.
    pub ledger: Vec<(String, DefinitionKind)>,
    /// The Model-derived obligation semantics: the exact input fields
    /// (name, type spelling) of every command and the reads/returns of
    /// every query in this module's ledger. The renderer derives its
    /// projections from these, never from caller evidence (finding 4).
    pub semantics: Vec<Obligation>,
    /// The locked adapter pins the generation binds (id, version, package
    /// digest, the launched-entry artifact digest). A managed generation
    /// requires a real locked adapter (finding 4).
    pub adapter: Option<LockedAdapter>,
    /// The locked generators of the bound adapter (r4 finding 6): the
    /// recipe provenance a coverage document may claim.
    pub generators: Vec<LockedGenerator>,
    /// The locked profile/generator components (r4 finding 6): the
    /// provenance ownership references may claim.
    pub components: Vec<LockedComponent>,
    /// The exact Model source documents the authority derived from, as
    /// `(logical path, byte digest)` pins (r4 finding 9): every mutable
    /// input of the derived authority is re-digestable under the mutation
    /// lock, so a racer that swaps a Model source between derivation and
    /// commit cannot win.
    pub sources: Vec<(String, String)>,
}

/// The exact Model semantics of one renderable obligation.
#[derive(Clone, Debug, PartialEq)]
pub struct Obligation {
    /// The exact semantic id (`planner.focus_task`).
    pub id: String,
    /// The closed definition kind.
    pub kind: DefinitionKind,
    /// The exact Model input fields of a command: `(name, type)`, where
    /// the type spelling is the **resolved base** of the Model's declared
    /// type (named scalar/enum refs resolve through the compiled project;
    /// `list<…>`/`optional<…>` keep their wrappers) — never the raw
    /// symbolic spelling the renderer cannot type (r6, codex F9).
    pub input: Vec<(String, String)>,
    /// The exact reads of a query.
    pub reads: Vec<String>,
    /// The exact return type spelling of a query, when declared.
    pub returns: Option<String>,
    /// The declared fields of the returned entity, when the query
    /// returns an entity: `(field name, resolved base type)` — the
    /// authority for the output surface, names AND scalar classes
    /// (r6, codex F9 / devin F5).
    pub return_fields: Vec<(String, String)>,
}

/// The locked adapter a managed generation binds.
#[derive(Clone, Debug, PartialEq)]
pub struct LockedAdapter {
    pub id: String,
    pub version: String,
    /// The locked package digest.
    pub digest: String,
    /// Project-relative coordinate when the lock pins a project-supplied entry.
    pub project_entry: Option<String>,
    /// The locked launched-entry artifact digest (platform `any`).
    pub entry_digest: String,
}

/// One locked generator: an independently versioned logical implementation
/// inside an adapter package, with the exact implementation-descriptor
/// digest the lock pins. Coverage recipe references must resolve against
/// these (r4 finding 6): provenance stamped into artifact headers and the
/// ownership manifest is verified lineage, never a caller-authored label.
#[derive(Clone, Debug, PartialEq)]
pub struct LockedGenerator {
    pub id: String,
    pub version: String,
    pub digest: String,
    pub adapter_id: String,
    pub adapter_version: String,
}

/// One locked profile/component pin: ownership `profileRef` and
/// `implementationRef` references must resolve against the locked
/// profile and generator components (r4 finding 6).
#[derive(Clone, Debug, PartialEq)]
pub struct LockedComponent {
    pub id: String,
    pub version: String,
    pub digest: String,
}

fn invalid(reason: &str) -> DomainResult {
    super::diagnostic::failure(INPUT_INVALID, &detail(reason))
}

fn stale(path: &str, reason: &str) -> DomainResult {
    super::diagnostic::failure(PLAN_STALE, &[("path", path), ("reason", reason)])
}

/// The live project's canonical lock revision, derived through the
/// accepted lock reader (read-only). `None` when the project's lock is
/// missing or unreadable — every consumer fails closed on divergence.
pub fn live_lock_digest(root: &std::path::Path) -> Option<String> {
    let lock = LockService::read_state_at(root).ok()?;
    match lock {
        crate::lockfile::LockState::Present(lock) => Some(
            crate::lockfile::canonical::lock_digest(&lock)
                .as_str()
                .to_owned(),
        ),
        crate::lockfile::LockState::Absent => None,
    }
}

/// Derive the generation authority of one project: load and compile the
/// canonical Model through the accepted pipeline, verify the exact lock
/// pins it, and collect the module's required renderable ledger.
///
/// The whole derivation consumes ONE filesystem snapshot (r6, codex F11
/// / devin F8): the Model envelope payload, the typed Model, the IR, the
/// semantics, and the source pins all come from the same
/// `load_with_snapshot` read, so no window exists where the authority's
/// Model digest describes one read while its sources and IR describe
/// another. There is deliberately no second `loader::run` call.
pub fn derive(selection: &LoadSelection, module: &str) -> Result<Authority, DomainResult> {
    // One read: the snapshot carries the exact source documents, the
    // normalized Model, and (through [`loader::model_envelope_payload`])
    // the exact payload bytes the load envelope renders — the same digest
    // the artifact-owner lane binds, so the governed manifest and the
    // managed authority always agree, now provably over one snapshot.
    let loaded = match loader::load_with_snapshot(selection) {
        Ok(loaded) => loaded,
        Err(error) => return Err(classify(error)),
    };
    derive_loaded(&loaded, module)
}

/// Reuse an already admitted snapshot, including a live Change transaction's
/// reader capability. No second Model load or cwd-based selection occurs.
pub(crate) fn derive_loaded(
    loaded: &crate::loader::ProjectLoad,
    module: &str,
) -> Result<Authority, DomainResult> {
    let root = &loaded.root;
    let model_json = loader::model_envelope_payload(&loaded.model);
    let model = &loaded.model;
    let sources = loaded
        .documents
        .iter()
        .map(|document| {
            (
                document.document.path.clone(),
                super::digest(&document.bytes),
            )
        })
        .collect::<Vec<_>>();
    let compilation = match crate::ir::compile(model) {
        Ok(compilation) => compilation,
        Err(failure) => return Err(classify(failure.into_result())),
    };
    // A compiled IR is not a semantic acceptance verdict. Managed authority
    // must reject invalid query reads, effects and other shared invariants
    // before any capability claim, generation plan or native output exists.
    let profile = crate::validator::ValidationProfile::embedded_default()
        .map_err(|_| invalid("validation-profile"))?;
    crate::validator::validate(&compilation, profile)
        .map_err(crate::result::DomainResult::invalid)?;
    if compilation.project.has_command_emissions() {
        return Err(invalid("command-emission-contract-unsupported"));
    }
    if compilation.project.has_command_results() {
        return Err(invalid("command-result-contract-unsupported"));
    }
    if compilation.project.has_query_inputs() {
        return Err(invalid("query-input-contract-unsupported"));
    }
    if compilation.project.has_enum_wire_values() {
        return Err(invalid("enum-wire-contract-unsupported"));
    }
    if compilation.project.has_field_defaults() {
        return Err(invalid("field-default-contract-unsupported"));
    }
    let ir_json = compilation.project.to_canonical_json();
    // The exact lock revision must exist and parse closed: it pins the
    // accepted contract families the pipeline compiled under, and its own
    // exact bytes ride the authority digest, so any lock mutation moves
    // the generation identity.
    let lock = match LockService::read_state_at(root) {
        Ok(LockState::Present(lock)) => lock,
        Ok(LockState::Absent) => return Err(stale("lekalo.lock", "missing")),
        Err(_) => return Err(stale("lekalo.lock", "unreadable")),
    };
    // The locked adapter the generation binds (finding 4): a managed
    // generation must run against a real locked adapter package whose
    // pinned target protocol is the negotiated managed successor. An
    // adapter-free lock cannot back a coverage document claiming protocol
    // support (`adapters:[]` while `lockProtocol` names a protocol is a
    // capability claim without an implementation).
    let protocol = lock
        .target_protocol()
        .map(|pin| pin.version().as_str().to_owned());
    let adapter = lock.adapters().first().map(|resolved| LockedAdapter {
        id: resolved.id().as_str().to_owned(),
        version: resolved.version().as_str().to_owned(),
        digest: resolved.digest().as_str().to_owned(),
        project_entry: (resolved.source().kind() == crate::lockfile::types::SourceKind::Project)
            .then(|| resolved.source().id().to_owned()),
        entry_digest: resolved
            .artifacts()
            .iter()
            .find(|artifact| artifact.platform().as_str() == "any")
            .or_else(|| resolved.artifacts().first())
            .map(|artifact| artifact.digest().as_str().to_owned())
            .unwrap_or_default(),
    });
    // The locked generator/profile provenance inventory (r4 finding 6):
    // recipe and ownership references resolve against exactly these
    // components, never against caller-authored pins alone.
    let generators = lock
        .generators()
        .iter()
        .map(|generator| LockedGenerator {
            id: generator.id().as_str().to_owned(),
            version: generator.version().as_str().to_owned(),
            digest: generator.digest().as_str().to_owned(),
            adapter_id: generator.adapter().id().as_str().to_owned(),
            adapter_version: generator.adapter().version().as_str().to_owned(),
        })
        .collect::<Vec<_>>();
    let mut components: Vec<LockedComponent> = lock
        .profiles()
        .iter()
        .map(|profile| LockedComponent {
            id: profile.id().as_str().to_owned(),
            version: profile.version().as_str().to_owned(),
            digest: profile.digest().as_str().to_owned(),
        })
        .collect();
    components.extend(generators.iter().map(|generator| LockedComponent {
        id: generator.id.clone(),
        version: generator.version.clone(),
        digest: generator.digest.clone(),
    }));
    if adapter.is_some() {
        // The locked generator/profile attachments must resolve inside the
        // lock's own component graph: a profile or generator naming a
        // missing adapter is a broken capability claim.
        for generator in lock.generators() {
            if !lock.adapters().iter().any(|candidate| {
                candidate.id().as_str() == generator.adapter().id().as_str()
                    && candidate.version() == generator.adapter().version()
            }) {
                return Err(stale("lekalo.lock", "generator-adapter"));
            }
        }
    }
    let _ = &protocol;
    // The ledger: every renderable obligation this module declares, with
    // the exact Model-derived semantics (finding 4). A coverage document
    // that omits one is refused before planning; a coverage projection
    // that disagrees with these semantics never renders.
    let prefix = format!("{module}.");
    let mut semantics = Vec::new();
    let ledger = compilation
        .project
        .definitions
        .iter()
        .filter(|definition| {
            matches!(
                definition.kind(),
                DefinitionKind::Command | DefinitionKind::Query
            ) && definition.id().as_str().starts_with(&prefix)
        })
        .filter_map(|definition| {
            let id = definition.id().as_str().to_owned();
            if !super::token(&id) {
                return None;
            }
            let obligation = match definition {
                crate::ir::Definition::Command(command) => Obligation {
                    id: id.clone(),
                    kind: DefinitionKind::Command,
                    input: command
                        .input
                        .iter()
                        .map(|field| {
                            (
                                field.name.as_str().to_owned(),
                                resolve_spelling(&compilation.project, &field.r#type),
                            )
                        })
                        .collect(),
                    reads: Vec::new(),
                    returns: None,
                    return_fields: Vec::new(),
                },
                crate::ir::Definition::Query(query) => Obligation {
                    id: id.clone(),
                    kind: DefinitionKind::Query,
                    input: Vec::new(),
                    reads: query
                        .reads
                        .iter()
                        .map(|read| read.as_str().to_owned())
                        .collect(),
                    returns: query
                        .returns
                        .as_ref()
                        .map(|returned: &TypeRef| type_spelling(returned)),
                    return_fields: query
                        .returns
                        .as_ref()
                        .and_then(|returned| return_entity_fields(&compilation.project, returned))
                        .unwrap_or_default(),
                },
                _ => return None,
            };
            semantics.push(obligation.clone());
            Some((id, definition.kind()))
        })
        .collect::<Vec<_>>();
    if ledger.iter().any(|(id, _)| !super::token(id)) {
        return Err(invalid("ledger"));
    }
    Ok(Authority {
        model_digest: super::digest(model_json.as_bytes()),
        ir_digest: super::digest(ir_json.as_bytes()),
        // The canonical lock digest (the same identity the artifact owner
        // and every source map bind), never the raw file bytes.
        lock_digest: crate::lockfile::canonical::lock_digest(&lock)
            .as_str()
            .to_owned(),
        lock_schema: lock.schema_version(),
        lock_protocol: lock
            .target_protocol()
            .map(|pin| pin.version().as_str().to_owned()),
        model_version: compilation.project.model_version.as_str().to_owned(),
        project_id: compilation
            .project
            .project
            .as_ref()
            .map(|project| project.id.as_str().to_owned())
            .unwrap_or_default(),
        ledger,
        semantics,
        adapter,
        generators,
        components,
        sources,
    })
}

/// Whether the coverage document's authority pins match the derived
/// authority exactly: the canonical Model, the canonical typed IR, and the
/// exact lock revision the evidence claims. The advertised adapter
/// protocol is qualified in [`super::coverage::admit`] against the
/// negotiated successor token.
///
/// The capability qualification (finding 4): the pinned lock protocol
/// must be the exact negotiated managed successor, and the coverage
/// document's semantics must agree with the Model-derived obligations —
/// a caller-edited projection/sample cannot rename the generated shape
/// while the canonical Model, IR, and lock stay pinned.
pub fn qualify(
    root: &std::path::Path,
    coverage: &super::wire::Coverage,
    authority: &Authority,
) -> Result<(), DomainResult> {
    let pins = coverage
        .authority
        .value()
        .ok_or_else(|| invalid("authority"))?;
    if pins.model != authority.model_digest
        || pins.ir != authority.ir_digest
        || pins.lock != authority.lock_digest
    {
        return Err(stale("authority", "inputs"));
    }
    // The negotiated successor is a locked protocol, not a claim (finding
    // 4): the coverage may advertise managed support only when the pinned
    // lock declares a real published target protocol — an adapter-free,
    // protocol-free lock cannot back a coverage document claiming protocol
    // capability (`adapters:[]` with a protocol claim is an unimplemented
    // capability claim). The exact managed successor token is enforced on
    // the coverage's adapter protocol by [`super::coverage::admit`]; the
    // published registry protocol family stays the versioning authority.
    //
    // Protocol-story note (auditable split, r3 finding 12): the coverage's
    // `adapter.protocol` is the *managed lane* protocol — the managed
    // wire/contract family version (0.8.0) — while the lock's
    // `targetProtocol` pin is the *resolver negotiation* protocol of the
    // lock schema itself (0.3.2). The two pins answer different questions
    // and are deliberately not equated; this comment is the documented
    // split, and both pins are independently validated (the lane protocol
    // by `coverage::admit`, the lock protocol by presence here and by the
    // closed lock reader).
    if authority.lock_protocol.is_none() {
        return Err(super::diagnostic::failure(
            super::VERSION_UNSUPPORTED,
            &detail("lock-protocol"),
        ));
    }
    // The generation binds a real locked adapter package (finding 4): a
    // managed apply without any locked adapter has no implementation to
    // qualify its recipe against.
    if authority.adapter.is_none() {
        return Err(super::diagnostic::failure(
            super::VERSION_UNSUPPORTED,
            &detail("adapter"),
        ));
    }
    // The coverage's adapter evidence must name the locked adapter
    // exactly (finding 4): the locked package is the generation's real
    // implementation; a caller-authored entry/package digest pointing
    // anywhere else is a forged capability pin. The lock's project
    // source id is the entry coordinate; the locked digest is the
    // package identity.
    if let Some(adapter) = &authority.adapter {
        if coverage.adapter.package_digest != adapter.digest {
            return Err(stale("adapter", "package-digest"));
        }
        if adapter
            .project_entry
            .as_ref()
            .is_some_and(|path| path != &coverage.adapter.entry)
        {
            return Err(stale("adapter", "entry-path"));
        }
        // The coverage entry must be the locked package's real project
        // bytes: the single-entry convention makes the locked package
        // digest the entry's own byte digest, so reading the entry under
        // the confined capability and comparing pins the implementation
        // exactly (finding 4). The entry coordinate is a project-relative
        // path (enforced by the closed grammar), read through the confined
        // capability — no raw join, no reparse alias, no outside read
        // (finding 10).
        let entry = match super::fs::read_inspection_source(root, &coverage.adapter.entry) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Err(stale("adapter", "entry")),
            Err(_) => return Err(stale("adapter", "entry")),
        };
        if super::digest(&entry) != adapter.entry_digest {
            return Err(stale("adapter", "entry-digest"));
        }
        let service = super::canonical::select(root, &coverage.target)?;
        let result = service
            .inspect_source(
                "managed.inspectAdapter",
                serde_json::json!({"path": coverage.adapter.entry}),
                &entry,
                &adapter.entry_digest,
            )
            .map_err(|error| {
                super::diagnostic::failure(super::CAPABILITY_GAP, &detail(&error.detail))
            })?;
        qualify_adapter_evidence(result)?;
    }
    // The recipe provenance resolves to a real locked generator bound to
    // the generation's adapter (r4 finding 6): id, version, and digest
    // must match a locked generator exactly — a caller-forged recipe pin
    // never stamps artifact headers or the ownership manifest.
    resolve_recipe_provenance(coverage, authority)?;
    semantics_match(coverage, authority)?;
    Ok(())
}

/// The canonical semver of a token-spelled version: `1` → `1.0.0`, `1.2`
/// → `1.2.0` (the same normalization the custody generator identity
/// applies).
fn canonical_version(version: &str) -> String {
    match version.split('.').count() {
        3 => version.to_owned(),
        1 => format!("{version}.0.0"),
        2 => format!("{version}.0"),
        _ => version.to_owned(),
    }
}

/// Whether the coverage's recipe reference names a real locked generator
/// of the bound adapter (r4 finding 6). Provenance that does not resolve
/// is refused before any plan exists.
pub fn resolve_recipe_provenance(
    coverage: &super::wire::Coverage,
    authority: &Authority,
) -> Result<(), DomainResult> {
    let recipe = &coverage.recipe;
    let resolved = authority.generators.iter().any(|generator| {
        generator.id == recipe.id
            && canonical_version(&generator.version) == canonical_version(&recipe.version)
            && generator.digest == recipe.digest
            && match &authority.adapter {
                // The recipe must bind to the generation's adapter when
                // one is locked.
                Some(adapter) => {
                    generator.adapter_id == adapter.id
                        && generator.adapter_version == adapter.version
                }
                None => true,
            }
    });
    if !resolved {
        return Err(stale("recipe", "provenance"));
    }
    Ok(())
}

/// Whether one ownership target's `profileRef` and `implementationRef`
/// resolve to real locked components (r4 finding 6): id, version, and
/// digest must match a locked profile or generator exactly. Forged
/// provenance never reaches a committed custody record.
pub fn resolve_target_provenance(
    target: &super::wire::TargetAssignment,
    authority: &Authority,
) -> Result<(), DomainResult> {
    for (label, reference) in [
        ("profileRef", &target.profile_ref),
        ("implementationRef", &target.implementation_ref),
    ] {
        let resolved = authority.components.iter().any(|component| {
            component.id == reference.id
                && canonical_version(&component.version) == canonical_version(&reference.version)
                && component.digest == reference.digest
        });
        if !resolved {
            return Err(stale(label, "provenance"));
        }
    }
    Ok(())
}

/// Whether the coverage discharges every required obligation of the
/// ledger: every renderable semantic the Model declares must be covered
/// with a matching requirement before any plan exists.
pub fn ledger_complete(
    coverage: &super::wire::Coverage,
    authority: &Authority,
) -> Result<(), DomainResult> {
    // The Model may not be dodged (forward direction) ...
    for (id, kind) in &authority.ledger {
        let requirement = match coverage.requirements.iter().find(|r| &r.id == id) {
            Some(requirement) => requirement,
            None => {
                return Err(super::diagnostic::failure(
                    super::CAPABILITY_GAP,
                    &[
                        ("requirement", id.as_str()),
                        ("reason", "omitted-obligation"),
                    ],
                ))
            }
        };
        let covered_kind = match kind {
            DefinitionKind::Command => super::wire::RequirementKind::Command,
            DefinitionKind::Query => super::wire::RequirementKind::Query,
            _ => continue,
        };
        if requirement.kind != covered_kind {
            return Err(super::diagnostic::failure(
                super::CAPABILITY_GAP,
                &[("requirement", id.as_str()), ("reason", "kind")],
            ));
        }
    }
    // ... and the coverage may not invent obligations the Model never
    // declared (finding 4, reverse direction): an unmodeled renderable
    // requirement would generate an application surface with no semantic
    // source of truth.
    for requirement in &coverage.requirements {
        if !requirement.kind.renders() {
            continue;
        }
        if !authority.ledger.iter().any(|(id, _)| *id == requirement.id) {
            return Err(super::diagnostic::failure(
                super::CAPABILITY_GAP,
                &[
                    ("requirement", requirement.id.as_str()),
                    ("reason", "unmodeled-obligation"),
                ],
            ));
        }
    }
    Ok(())
}

/// Check the lifecycle operations reported by the selected runtime for the
/// exact locked entry. Each runtime owns the interpretation of its bytes.
pub(super) fn qualify_adapter_evidence(value: serde_json::Value) -> Result<(), DomainResult> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Evidence {
        operations: Vec<String>,
        protocol_version: bool,
    }

    let evidence: Evidence =
        serde_json::from_value(value).map_err(|_| stale("adapter", "entry-evidence"))?;
    if evidence.operations.len() > 128
        || !evidence
            .operations
            .iter()
            .all(|op| crate::runtime::config::token(op))
    {
        return Err(stale("adapter", "entry-evidence"));
    }
    let declared: std::collections::BTreeSet<_> =
        evidence.operations.iter().map(String::as_str).collect();
    if declared.len() != evidence.operations.len() {
        return Err(stale("adapter", "entry-evidence"));
    }
    if !evidence.protocol_version
        || !["describe", "validate", "verify", "generate"]
            .iter()
            .all(|op| declared.contains(op))
    {
        return Err(stale("adapter", "entry-surface"));
    }
    Ok(())
}

fn classify(error: DomainResult) -> DomainResult {
    error
}

/// The declared fields of the entity one type reference resolves
/// to, when it names an entity of the compiled project (finding 4): the
/// authority for a query's generated output surface — names AND resolved
/// base types, so the renderer and the sample validator both type the
/// surface from the Model (r6, codex F9).
fn return_entity_fields(
    project: &crate::ir::CompiledProject,
    reference: &TypeRef,
) -> Option<Vec<(String, String)>> {
    let TypeRef::Ref(symbol) = reference else {
        return None;
    };
    let definition = project
        .definitions
        .iter()
        .find(|definition| definition.id() == symbol)?;
    let crate::ir::Definition::Entity(entity) = definition else {
        return None;
    };
    Some(
        entity
            .fields
            .iter()
            .map(|field| {
                (
                    field.name.as_str().to_owned(),
                    resolve_spelling(project, &field.r#type),
                )
            })
            .collect(),
    )
}

/// Resolve one Model type reference to the spelling the renderer and the
/// sample validator can type (r6, codex F9): named scalar refs resolve to
/// their declared base (`planner.boolean` → `boolean`), enum refs resolve
/// to `string` (their JSON scalar class), `list`/`optional` wrappers keep
/// their shape over the resolved inner type, and anything the renderer
/// cannot type as a scalar surface (an entity/value-object ref inside a
/// field) resolves to the empty spelling — which every consumer fails
/// closed on (`scalar_matches` refuses it, the renderer refuses to emit
/// an interface field it cannot type from the Model).
fn resolve_spelling(project: &crate::ir::CompiledProject, reference: &TypeRef) -> String {
    match reference {
        TypeRef::List(inner) => format!("list<{}>", resolve_spelling(project, inner)),
        TypeRef::Optional(inner) => {
            format!("optional<{}>", resolve_spelling(project, inner))
        }
        TypeRef::Ref(symbol) => match project
            .definitions
            .iter()
            .find(|definition| definition.id() == symbol)
        {
            Some(crate::ir::Definition::Scalar(scalar)) => scalar.base.as_str().to_owned(),
            Some(crate::ir::Definition::Enum(_)) => "string".to_owned(),
            _ => String::new(),
        },
    }
}

/// The closed type spelling of one IR type reference (finding 4): the
/// renderer derives field types from these, never from caller evidence.
fn type_spelling(reference: &TypeRef) -> String {
    match reference {
        TypeRef::Ref(symbol) => symbol.as_str().to_owned(),
        TypeRef::List(inner) => format!("list<{}>", type_spelling(inner)),
        TypeRef::Optional(inner) => format!("optional<{}>", type_spelling(inner)),
    }
}

/// Whether the coverage document's semantics agree with the Model-derived
/// obligations (finding 4): every renderable requirement's projection and
/// sample must witness the exact Model fields. The coverage evidence may
/// narrow the naming (`to` renames) but never invent input fields, drop
/// Model-declared fields, or relabel sample outputs the Model does not
/// declare.
pub fn semantics_match(
    coverage: &super::wire::Coverage,
    authority: &Authority,
) -> Result<(), DomainResult> {
    for obligation in &authority.semantics {
        let Some(name) =
            super::canonical::requirement_name(coverage.module.as_str(), obligation.id.as_str())
        else {
            continue;
        };
        let requirement = match coverage
            .requirements
            .iter()
            .find(|requirement| requirement.id == obligation.id)
        {
            Some(requirement) => requirement,
            None => continue, // ledger completeness is a separate refusal
        };
        if !requirement.kind.renders() {
            continue;
        }
        // The emitted naming is Model-derived (r4 finding 5): a
        // projection `to` names an emitted interface field, so under
        // unchanged Model/IR/lock the emitted bytes may never move — the
        // coverage may not rename the output surface. `to` must equal the
        // Model-side `from` name; commands declare no return fields of
        // their own, so an unbound `to` would be a coverage-owned rename
        // wearing Model-derived provenance.
        for projection in &requirement.projection {
            if projection.to != projection.from {
                return Err(super::diagnostic::failure(
                    super::CAPABILITY_GAP,
                    &[
                        ("requirement", obligation.id.as_str()),
                        ("reason", "projection-rename"),
                    ],
                ));
            }
        }
        // The input side of the projection must witness exactly the
        // Model's declared input fields for commands (finding 4): the
        // generated handler renders from the Model's fields, so caller
        // evidence cannot rename the input surface. Queries carry no
        // Model-declared input in this Model version; their input side
        // stays the reviewed projection.
        if obligation.kind == DefinitionKind::Command {
            let mut witnessed: Vec<String> = requirement
                .projection
                .iter()
                .map(|projection| projection.from.clone())
                .collect();
            witnessed.sort();
            witnessed.dedup();
            let mut expected: Vec<String> = obligation
                .input
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            expected.sort();
            expected.dedup();
            if witnessed != expected {
                return Err(super::diagnostic::failure(
                    super::CAPABILITY_GAP,
                    &[
                        ("requirement", obligation.id.as_str()),
                        ("reason", "projection-not-model"),
                    ],
                ));
            }
            // The sample input must witness the same Model fields with
            // the Model's declared type classes.
            if let Some(sample) = requirement.sample.value() {
                for (name, spelling) in &obligation.input {
                    let Some(value) = sample.input.get(name) else {
                        return Err(super::diagnostic::failure(
                            super::CAPABILITY_GAP,
                            &[
                                ("requirement", obligation.id.as_str()),
                                ("reason", "sample-not-model"),
                            ],
                        ));
                    };
                    if !scalar_matches(value, spelling) {
                        return Err(super::diagnostic::failure(
                            super::CAPABILITY_GAP,
                            &[
                                ("requirement", obligation.id.as_str()),
                                ("reason", "sample-type-not-model"),
                            ],
                        ));
                    }
                }
            }
        }
        // Query semantics (finding 4): the Model's `returns` type is the
        // authority for the generated output shape. A returned entity
        // binds the sample's output keys to its exact declared fields —
        // caller evidence cannot rename the output surface (the same
        // Model + lock always render the same names) — and, since r6
        // (codex F9), to their exact declared scalar classes: a sample
        // output value whose JSON scalar class disagrees with the Model's
        // resolved field type is refused, so coverage samples can never
        // change the rendered interface types under identical
        // Model/IR/lock. The input side of a query is bound too (finding
        // 7): every projected source name must be a declared field of the
        // returned entity and every sample input value must fit the
        // Model's declared field type, so the handler's input interface
        // is spelled and typed by the Model, never by caller evidence.
        if obligation.kind == DefinitionKind::Query && !obligation.return_fields.is_empty() {
            if let Some(sample) = requirement.sample.value() {
                let declared: Vec<String> = obligation
                    .return_fields
                    .iter()
                    .map(|(field, _)| field.clone())
                    .collect();
                let mut witnessed: Vec<String> = sample.output.keys().cloned().collect();
                witnessed.sort();
                if declared != witnessed {
                    return Err(super::diagnostic::failure(
                        super::CAPABILITY_GAP,
                        &[
                            ("requirement", obligation.id.as_str()),
                            ("reason", "returns-not-model"),
                        ],
                    ));
                }
                for (field, spelling) in &obligation.return_fields {
                    let Some(value) = sample.output.get(field) else {
                        continue;
                    };
                    if !scalar_matches(value, spelling) {
                        return Err(super::diagnostic::failure(
                            super::CAPABILITY_GAP,
                            &[
                                ("requirement", obligation.id.as_str()),
                                ("reason", "sample-type-not-model"),
                            ],
                        ));
                    }
                    let Some(input) = sample.input.get(field) else {
                        continue;
                    };
                    if !scalar_matches(input, spelling) {
                        return Err(super::diagnostic::failure(
                            super::CAPABILITY_GAP,
                            &[
                                ("requirement", obligation.id.as_str()),
                                ("reason", "sample-type-not-model"),
                            ],
                        ));
                    }
                }
            }
            for projection in &requirement.projection {
                if !obligation
                    .return_fields
                    .iter()
                    .any(|(field, _)| field == &projection.from)
                {
                    return Err(super::diagnostic::failure(
                        super::CAPABILITY_GAP,
                        &[
                            ("requirement", obligation.id.as_str()),
                            ("reason", "query-input-not-model"),
                        ],
                    ));
                }
            }
        }
        let _ = name;
    }
    Ok(())
}

/// Whether the scalar sample value fits the Model's declared type
/// spelling: the closed scalar bases map to the JSON scalar classes, and
/// an unresolved spelling (empty — a type the Model declares but the
/// renderer cannot type as a scalar surface) never matches (r6,
/// codex F9: the prior `_ => true` default let named refs through).
fn scalar_matches(value: &super::wire::Scalar, spelling: &str) -> bool {
    if spelling.is_empty() {
        return false;
    }
    let base = spelling.strip_prefix("optional<").unwrap_or(spelling);
    let base = base.strip_prefix("list<").unwrap_or(base);
    let base = base.strip_suffix('>').unwrap_or(base);
    match base {
        "string" | "date" | "datetime" | "uuid" | "uri" => {
            matches!(value, super::wire::Scalar::Text(_))
        }
        "number" => matches!(value, super::wire::Scalar::Count(_)),
        // The wire represents counts as f64. Reject fractional samples and
        // integers outside the range that can round-trip without ambiguity.
        "integer" => matches!(value, super::wire::Scalar::Count(n)
            if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0),
        "boolean" => matches!(value, super::wire::Scalar::Flag(_)),
        _ => false,
    }
}

#[cfg(test)]
#[test]
fn integer_samples_must_round_trip_through_the_wire() {
    use super::wire::Scalar::Count;
    for n in [0.0, -42.0, 9_007_199_254_740_991.0] {
        assert!(scalar_matches(&Count(n), "integer"));
    }
    for n in [-0.5, 9_007_199_254_740_992.0, -9_007_199_254_740_992.0] {
        assert!(!scalar_matches(&Count(n), "integer"));
        assert!(scalar_matches(&Count(n), "number"));
    }
}
