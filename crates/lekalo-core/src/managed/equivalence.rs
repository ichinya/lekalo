//! Adjudication binds caller-attested execution to the exact committed
//! implementation and retained tests. A renderer owns its executable behavior.
use super::diagnostic;
use super::wire::{ArtifactRole, Equivalence, EquivalenceVerdict, ScenarioOutcome};
use super::{detail, DomainResult, EQUIVALENCE_FAILED, EQUIVALENCE_INCOMPLETE, INPUT_INVALID};
use std::path::Path;

/// The adjudication receipt.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquivalenceReceipt {
    pub module: String,
    pub target: String,
    pub verdict: String,
    /// The producer that supplied execution evidence.
    pub evidence_basis: &'static str,
    pub scenarios: usize,
    pub matched: usize,
    pub gaps: Vec<String>,
}

fn invalid(reason: &str) -> DomainResult {
    diagnostic::failure(INPUT_INVALID, &detail(reason))
}

/// Verify one execution-evidence document against the exact staged
/// generation it claims to have executed (r6 codex F4): for every rendered
/// requirement of the coverage, the document must pin the digest of that
/// requirement's **exact generated test bytes** (the resolver supplies the
/// staged inventory's digest — at apply time the rendered inventory, at
/// consume time the committed record's outputs) and carry an
/// caller-attested outcome whose digest equals the reviewed expectation.
/// This verifies pins and internal consistency only: it does not launch a
/// runtime, authenticate the producer, or prove that any test ran. A false
/// but consistent attestation can pass even for a throwing maintained hook.
/// Bound publication requires an explicit reviewed attestation, retained by
/// apply and consumed as `caller-attested` evidence by equivalence.
pub fn verify_execution_evidence(
    plan: &super::wire::GenerationPlan,
    coverage: &super::wire::Coverage,
    generated_root: &str,
    resolve_test_digest: &dyn Fn(&str) -> Option<String>,
    evidence: &Equivalence,
) -> Result<(), DomainResult> {
    let layout = super::canonical::layout(Path::new("."), &coverage.target)?;
    verify_execution(
        plan,
        coverage,
        &|id| {
            let requirement = coverage.requirements.iter().find(|row| row.id == id)?;
            let (_, path) = layout.output_paths(generated_root, &coverage.module, requirement)?;
            resolve_test_digest(&path)
        },
        evidence,
    )
}

/// Digest the staged implementation and test inventory in canonical plan order.
pub(crate) fn implementation_digest(plan: &super::wire::GenerationPlan) -> String {
    let inventory: Vec<_> = plan
        .outputs
        .iter()
        .filter(|output| {
            matches!(
                output.role,
                ArtifactRole::Implementation | ArtifactRole::Test
            )
        })
        .filter_map(|output| Some([output.path.as_str(), output.after_digest.value()?.as_str()]))
        .flatten()
        .collect();
    super::digest(inventory.join("\n").as_bytes())
}

pub(crate) fn verify_execution(
    plan: &super::wire::GenerationPlan,
    coverage: &super::wire::Coverage,
    test_digest: &dyn Fn(&str) -> Option<String>,
    evidence: &Equivalence,
) -> Result<(), DomainResult> {
    if evidence.implementation_digest != implementation_digest(plan) {
        return Err(invalid("execution-implementation"));
    }
    if evidence.module != plan.modules[0] || evidence.target != plan.targets[0] {
        return Err(invalid("execution-subject"));
    }
    if evidence.verdict != EquivalenceVerdict::Match || !evidence.gaps.is_empty() {
        return Err(invalid("execution-verdict"));
    }
    let mut rendered = 0usize;
    for requirement in &coverage.requirements {
        if !requirement.kind.renders() {
            continue;
        }
        let sample = requirement
            .sample
            .value()
            .ok_or_else(|| invalid("execution-corpus"))?;
        let Some(test_digest) = test_digest(&requirement.id) else {
            return Err(invalid("execution-corpus"));
        };
        let Some(row) = evidence
            .scenarios
            .iter()
            .find(|row| row.scenario == requirement.id)
        else {
            return Err(invalid("execution-corpus"));
        };
        if row.digest != test_digest || row.verdict != ScenarioOutcome::Match {
            return Err(invalid("execution-evidence"));
        }
        let Some(receipt) = evidence
            .execution
            .iter()
            .find(|row| row.scenario == requirement.id)
        else {
            return Err(invalid("execution-receipt"));
        };
        // The observed output must be the reviewed expectation — exactly
        // what the generated test asserts against the bound handler.
        if receipt.observed != super::digest(super::canonical_bytes(&sample.output).as_bytes()) {
            return Err(invalid("execution-observed"));
        }
        rendered += 1;
    }
    // The corpus is exact, never padded: every row binds a rendered
    // requirement of this exact generation.
    if evidence.scenarios.len() != rendered || evidence.execution.len() != rendered {
        return Err(invalid("execution-corpus"));
    }
    Ok(())
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SubjectProof {
    plan_digest: String,
    execution_digest: Option<String>,
}

type ProofIndex =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, SubjectProof>>;

fn proof_path(generation: &str) -> Result<String, DomainResult> {
    if !super::pin(generation) {
        return Err(invalid("execution-generation"));
    }
    Ok(super::history::custody_logical(&format!(
        "executions/{}",
        &generation[7..]
    )))
}

fn read_proofs(root: &Path, generation: &str) -> Result<ProofIndex, DomainResult> {
    match super::fs::read_file(root, &proof_path(generation)?)
        .map_err(|_| invalid("execution-index"))?
    {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| invalid("execution-index")),
        None => Ok(ProofIndex::default()),
    }
}

impl SubjectProof {
    fn evidence(&self, root: &Path) -> Option<Equivalence> {
        let bytes = super::history::object(root, self.execution_digest.as_deref()?).ok()?;
        super::parse_equivalence(&bytes).ok()
    }
}

/// Keep each scope's reviewed plan with its execution evidence. A scoped
/// apply preserves all other modules' outputs and their originating proofs.
/// A no-op can attach evidence without changing the generation identity.
pub(crate) fn retain_proofs(
    root: &Path,
    generation: &str,
    previous: Option<&super::wire::GenerationRecord>,
    plan: &super::wire::GenerationPlan,
    bytes: Option<&[u8]>,
) -> Result<(), DomainResult> {
    let mut proofs = match previous {
        Some(record) => read_proofs(root, &record.generation_digest)?,
        None => ProofIndex::default(),
    };
    let module = &plan.modules[0];
    let target = &plan.targets[0];
    let targets = proofs.entry(module.clone()).or_default();
    let execution_digest = match bytes {
        Some(bytes) => Some(super::history::write_object(root, bytes)?),
        None => targets.get(target).and_then(|prior| {
            let prior_plan = super::history::plan(root, &prior.plan_digest).ok()?;
            let prior_run = prior.evidence(root)?;
            (prior_plan.coverage_digest == plan.coverage_digest
                && prior_run.module == *module
                && prior_run.target == *target
                && prior_run.implementation_digest == implementation_digest(plan))
            .then(|| prior.execution_digest.clone())
            .flatten()
        }),
    };
    targets.insert(
        target.clone(),
        SubjectProof {
            plan_digest: plan.plan_digest.clone(),
            execution_digest,
        },
    );
    super::fs::write_staged(
        root,
        &proof_path(generation)?,
        &super::history::custody_logical("executions/pending"),
        &serde_json::to_vec(&proofs).expect("typed execution index"),
    )
}

fn subject_proof(
    root: &Path,
    generation: &str,
    module: &str,
    target: &str,
) -> Option<SubjectProof> {
    read_proofs(root, generation)
        .ok()?
        .get_mut(module)?
        .remove(target)
}

pub(crate) fn proof_names_plan(
    root: &Path,
    generation: &str,
    plan: &super::wire::GenerationPlan,
) -> bool {
    subject_proof(root, generation, &plan.modules[0], &plan.targets[0])
        .is_some_and(|proof| proof.plan_digest == plan.plan_digest)
}

/// Older unbound generations may have no index. A present execution pin
/// must resolve before recovery can publish an attested generation.
pub(crate) fn recovery_execution(
    root: &Path,
    generation: &str,
    plan: &super::wire::GenerationPlan,
) -> Result<Option<Equivalence>, DomainResult> {
    let proofs = read_proofs(root, generation)?;
    let Some(proof) = proofs
        .get(&plan.modules[0])
        .and_then(|targets| targets.get(&plan.targets[0]))
    else {
        return Ok(None);
    };
    if proof.plan_digest != plan.plan_digest {
        return Err(invalid("execution-plan"));
    }
    if proof.execution_digest.is_none() {
        return Ok(None);
    }
    proof
        .evidence(root)
        .map(Some)
        .ok_or_else(|| invalid("execution-object"))
}

/// The digest over the **live** implementation inventory of one module:
/// the ordered concatenation of the exact bytes of every implementation/
/// test output of the current generation for the evidence subject, read
/// from the live project at adjudication time. Drifted, missing, or
/// unreadable live bytes fail the gate instead of matching a stale pin
/// (finding 5): retained-record existence is not behavioral evidence.
#[cfg(test)]
fn live_implementation_digest(
    root: &std::path::Path,
    record: &super::wire::GenerationRecord,
    module: &str,
    target: &str,
) -> Option<String> {
    let mut live = Vec::new();
    for output in &record.outputs {
        if output.owner_module != module
            || output.owner_target != target
            || !matches!(
                output.role,
                ArtifactRole::Implementation | ArtifactRole::Test
            )
        {
            continue;
        }
        let bytes = super::fs::read_file(root, &output.path).ok()??;
        live.push(output.path.clone());
        live.push(super::digest(&bytes));
    }
    if live.is_empty() {
        return None;
    }
    Some(super::digest(live.join("\n").as_bytes()))
}

/// Test-visible re-export of the live inventory digest computation.
#[cfg(test)]
pub(crate) fn live_implementation_digest_for_test(
    root: &std::path::Path,
    record: &super::wire::GenerationRecord,
    module: &str,
    target: &str,
) -> Option<String> {
    live_implementation_digest(root, record, module, target)
}

/// Adjudicate one equivalence evidence document against the exact
/// committed generation and its retained execution evidence.
pub fn adjudicate_for(root: &std::path::Path, bytes: &[u8]) -> DomainResult {
    let evidence: Equivalence = match super::parse_equivalence(bytes) {
        Ok(evidence) => evidence,
        Err(error) => return error,
    };
    if let Err(error) = super::history::assert_reconciled(root) {
        return error;
    }
    let Some(current) = (match super::history::current(root) {
        Ok(Some(current)) => Some(current),
        Ok(None) => None,
        Err(error) => return error,
    }) else {
        return invalid("custody");
    };
    let record = match super::history::record(root, &current) {
        Ok(record) => record,
        Err(error) => return error,
    };
    // The evidence is only ever about the exact live implementation: the
    // caller-provided pin must equal the digest of the live generated
    // bytes (recomputed here, finding 5) — a retained-record pin that no
    // longer describes the tree fails instead of matching. Since r6
    // (codex F5) every live implementation/test byte of the subject must
    // additionally equal its **committed output digest**: a drifted live
    // handler whose evidence was re-pinned to the drifted bytes is a
    // behavioral contradiction the gate refuses, never a `match` — the
    // retained record, not the caller's pin, defines what the committed
    // generation's bytes are.
    let mut inventory: Vec<String> = Vec::new();
    for output in &record.outputs {
        if output.owner_module != evidence.module
            || output.owner_target != evidence.target
            || !matches!(
                output.role,
                ArtifactRole::Implementation | ArtifactRole::Test
            )
        {
            continue;
        }
        let live = super::fs::read_file(root, &output.path).ok().flatten();
        let Some(live) = live else {
            return invalid("custody");
        };
        if super::digest(&live) != output.digest {
            return diagnostic::failure(EQUIVALENCE_FAILED, &detail("live-drift"));
        }
        inventory.push(output.path.clone());
        inventory.push(super::digest(&live));
    }
    if inventory.is_empty() {
        return invalid("custody");
    }
    let live_digest = super::digest(inventory.join("\n").as_bytes());
    if live_digest != evidence.implementation_digest {
        return diagnostic::failure(EQUIVALENCE_FAILED, &detail("stale-evidence"));
    }
    // The required scenario corpus: every rendered requirement of the
    // committed record for the subject must appear as a scenario, and
    // every scenario's pinned digest must be the exact retained executable
    // scenario of that requirement (finding 5): the generated behavioral
    // test that invokes the pinned handler on the pinned sample. Any other
    // retained object — a source file, a foreign snapshot, a zero hash —
    // is not scenario evidence.
    let owners = match super::custody::recorded_owners(root, &record) {
        Ok(owners) => owners,
        Err(error) => return error,
    };
    let mut required = Vec::new();
    for output in record.outputs.iter().filter(|output| {
        output.owner_module == evidence.module
            && output.owner_target == evidence.target
            && output.role == ArtifactRole::Test
    }) {
        let Some(owner) = owners.get(&output.path) else {
            return invalid("custody");
        };
        required.push((owner.clone(), output.digest.clone()));
    }
    required.sort();
    if required.is_empty() {
        return invalid("custody");
    }
    for (scenario, scenario_digest) in &required {
        let Some(row) = evidence
            .scenarios
            .iter()
            .find(|row| &row.scenario == scenario)
        else {
            return diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("corpus"));
        };
        // The pin must be the scenario's own retained evidence: the exact
        // digest of the generated test bytes (whose custody object the
        // record verification already re-read and re-hashed).
        if row.digest != *scenario_digest {
            return diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("evidence"));
        }
    }
    // The corpus is exact, not a superset (r6, devin F7): a phantom
    // `match` row naming no rendered requirement binds nothing and only
    // pads the receipt — unknown scenario names are refused so
    // `scenarios`/`matched` report the real corpus.
    let required_names: std::collections::BTreeSet<&str> = required
        .iter()
        .map(|(scenario, _)| scenario.as_str())
        .collect();
    if evidence
        .scenarios
        .iter()
        .any(|row| !required_names.contains(row.scenario.as_str()))
    {
        return diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("corpus"));
    }
    // The reference bytes are independently produced evidence too: the
    // pinned reference digest must resolve to retained custody bytes
    // produced by the reference lane, never a caller-chosen label.
    if let Some(reference) = evidence.reference_digest.value() {
        if super::history::object(root, reference).is_err() {
            return diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("reference"));
        }
    }
    // A qualified contradiction or a declared coverage gap is actionable even
    // when an attestation for a successful run has never been submitted.
    let verdict = adjudicate_checked(evidence.clone(), "caller-attested");
    if verdict.status() != crate::result::Status::Valid {
        return verdict;
    }
    let missing = || diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("execution"));
    let Some(proof) = subject_proof(
        root,
        &record.generation_digest,
        &evidence.module,
        &evidence.target,
    ) else {
        return missing();
    };
    let Ok(plan) = super::history::plan(root, &proof.plan_digest) else {
        return missing();
    };
    let Ok(coverage) = super::history::coverage(root, &plan.coverage_digest) else {
        return missing();
    };
    // A producer claiming a successful scenario with a contradictory outcome
    // has reported a failure, even if an earlier run of the same bytes passed.
    if coverage
        .requirements
        .iter()
        .filter(|row| row.kind.renders())
        .any(|row| {
            let expected = row
                .sample
                .value()
                .map(|sample| super::digest(super::canonical_bytes(&sample.output).as_bytes()));
            evidence
                .execution
                .iter()
                .find(|receipt| receipt.scenario == row.id)
                .is_some_and(|receipt| Some(&receipt.observed) != expected.as_ref())
        })
    {
        return diagnostic::failure(EQUIVALENCE_FAILED, &detail("execution"));
    }
    let Some(retained) = proof.evidence(root) else {
        return missing();
    };
    if retained.implementation_digest != live_digest
        || retained.scenarios != evidence.scenarios
        || retained.execution != evidence.execution
    {
        return missing();
    }
    let resolve = |id: &str| {
        required
            .iter()
            .find(|(owner, _)| owner == id)
            .map(|(_, digest)| digest.clone())
    };
    if verify_execution(&plan, &coverage, &resolve, &retained).is_err() {
        return missing();
    }
    verdict
}

/// The pure adjudication over a pre-bound evidence document.
fn adjudicate_checked(evidence: Equivalence, evidence_basis: &'static str) -> DomainResult {
    let mismatched = evidence
        .scenarios
        .iter()
        .filter(|scenario| scenario.verdict == ScenarioOutcome::Mismatch)
        .count();
    let unsupported = evidence
        .scenarios
        .iter()
        .filter(|scenario| scenario.verdict == ScenarioOutcome::Unsupported)
        .count();
    let matched = evidence.scenarios.len() - mismatched - unsupported;
    // Any qualified mismatch fails on an independently checked assertion;
    // the prior generation and the evidence rows are retained by the caller.
    if mismatched > 0 || evidence.verdict == EquivalenceVerdict::Mismatch {
        return diagnostic::failure(EQUIVALENCE_FAILED, &detail("mismatch"));
    }
    // Unsupported or missing required coverage never lowers the denominator.
    if unsupported > 0
        || !evidence.gaps.is_empty()
        || evidence.verdict == EquivalenceVerdict::Incomplete
    {
        return diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("coverage"));
    }
    if evidence.reference_digest.value().is_none() {
        return invalid("reference");
    }
    if matched == 0 {
        return invalid("corpus");
    }
    super::render(&EquivalenceReceipt {
        module: evidence.module,
        target: evidence.target,
        verdict: "match".to_owned(),
        evidence_basis,
        scenarios: evidence.scenarios.len(),
        matched,
        gaps: evidence.gaps,
    })
}

/// Adjudicate one equivalence evidence document without project custody
/// (detached callers; the corpus binding stays structural).
pub fn adjudicate(bytes: &[u8]) -> DomainResult {
    let evidence: Equivalence = match super::parse_equivalence(bytes) {
        Ok(evidence) => evidence,
        Err(error) => return error,
    };
    adjudicate_checked(evidence, "caller-attested")
}
