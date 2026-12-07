//! Neutral behavioral-equivalence adjudication (issue #41).
//!
//! The evidence document is producer-owned and independently checked here
//! against the exact live generation: the implementation pin must be the
//! digest of the **live** generated implementation bytes of the committed
//! record (recomputed at adjudication, so any manual drift fails the gate —
//! finding 5), every live implementation/test byte must equal its
//! **committed output digest** (r6, codex F5: evidence re-pinned to drifted
//! bytes is a behavioral contradiction, never a `match`), every scenario
//! pin must be the exact retained executable scenario of the requirement
//! it names — the generated behavioral test that invokes the pinned
//! handler on the pinned sample and asserts the pinned outcome, retained
//! as a custody object — and the scenario corpus must cover **exactly**
//! every rendered requirement of the committed record (r6, devin F7:
//! phantom rows that bind nothing are refused instead of padding the
//! receipt). The verdict *labels* are caller-authored and are never
//! authority (r4 finding 2): every scenario must additionally carry an
//! outcome receipt. For unbound handlers the gate independently recomputes
//! the pinned projection from reviewed coverage. For bound handlers it can
//! only check the consistency of caller-supplied native-run attestations,
//! not observe execution of maintained hooks (r7 devin F5 / codex F3).
//! Retention binds that attestation to custody; it does not authenticate
//! the producer or turn its assertion into machine-observed execution.
//! Success receipts explicitly distinguish `projection-recomputed` from
//! `caller-attested`; missing bound attestations are `bound-execution`.
//! A fabricated but consistent attestation can conceal a throwing hook,
//! so callers must independently run and review the exact native tests.
//! Any qualified
//! mismatch is a failed gate. Unsupported or missing coverage is an
//! incomplete gate, and only a fully supported matching corpus passes.
//! Timing metrics and raw sources are never part of it.

use super::canonical::{layout, Layout};
use super::diagnostic;
use super::wire::{ArtifactRole, Equivalence, EquivalenceVerdict, ScenarioOutcome};
use super::{detail, DomainResult, EQUIVALENCE_FAILED, EQUIVALENCE_INCOMPLETE, INPUT_INVALID};

/// The adjudication receipt.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EquivalenceReceipt {
    pub module: String,
    pub target: String,
    pub verdict: String,
    /// What supports `match`: offline projection recomputation or a
    /// caller-supplied attestation, never an implicit native execution.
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
    verify_execution_for(
        std::path::Path::new("."),
        plan,
        coverage,
        generated_root,
        resolve_test_digest,
        evidence,
    )
}

pub(crate) fn verify_execution_for(
    project: &std::path::Path,
    plan: &super::wire::GenerationPlan,
    coverage: &super::wire::Coverage,
    generated_root: &str,
    resolve_test_digest: &dyn Fn(&str) -> Option<String>,
    evidence: &Equivalence,
) -> Result<(), DomainResult> {
    let layout = layout(project, &coverage.target)?;
    verify_execution_with_layout(
        &layout,
        plan,
        coverage,
        generated_root,
        resolve_test_digest,
        evidence,
    )
}

fn verify_execution_with_layout(
    layout: &Layout,
    plan: &super::wire::GenerationPlan,
    coverage: &super::wire::Coverage,
    generated_root: &str,
    resolve_test_digest: &dyn Fn(&str) -> Option<String>,
    evidence: &Equivalence,
) -> Result<(), DomainResult> {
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
        let Some((_, test_path)) =
            layout.output_paths(generated_root, &coverage.module, requirement)
        else {
            return Err(invalid("execution-corpus"));
        };
        let Some(test_digest) = resolve_test_digest(&test_path) else {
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

/// The retained execution evidence of one committed bound generation, if
/// the apply that committed it retained one (r6 codex F4): a custody
/// object that parses as an equivalence document and passes
/// [`verify_execution_evidence`] against the committed record's own
/// generated test digests. Retention happened inside the confirmed
/// transaction, so this binds the caller's native-run attestation to the
/// generated tests, not to an independently observed execution. The offline
/// gate consumes it with the explicit `caller-attested` evidence basis.
fn retained_execution_evidence(
    layout: &Layout,
    root: &std::path::Path,
    record: &super::wire::GenerationRecord,
    plan: &super::wire::GenerationPlan,
    coverage: &super::wire::Coverage,
    generated_root: &str,
) -> Option<Equivalence> {
    let resolve = |test_path: &str| {
        record
            .outputs
            .iter()
            .find(|output| output.path == test_path)
            .map(|output| output.digest.clone())
    };
    for candidate in super::history::objects_for_probe(root) {
        let Ok(bytes) = super::history::object(root, &candidate) else {
            continue;
        };
        let Ok(evidence) = super::parse_equivalence(&bytes) else {
            continue;
        };
        if verify_execution_with_layout(layout, plan, coverage, generated_root, &resolve, &evidence)
            .is_ok()
        {
            return Some(evidence);
        }
    }
    None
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
/// committed generation (read-only; `None` custody keeps the pure bytes
/// behavior for detached callers).
pub fn adjudicate_for(root: &std::path::Path, bytes: &[u8]) -> DomainResult {
    let evidence: Equivalence = match super::parse_equivalence(bytes) {
        Ok(evidence) => evidence,
        Err(error) => return error,
    };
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
    let layout = match layout(root, &evidence.target) {
        Ok(layout) => layout,
        Err(error) => return error,
    };
    let mut required = Vec::new();
    for output in record.outputs.iter().filter(|output| {
        output.owner_module == evidence.module
            && output.owner_target == evidence.target
            && output.role == ArtifactRole::Test
    }) {
        let Some((_, name)) = layout.test.coordinate(&output.path) else {
            return invalid("custody");
        };
        required.push((
            format!("{}.{}", evidence.module, name.replace('-', "_")),
            output.digest.clone(),
        ));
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
    // Executed-outcome receipts (r4 finding 2): the verdict labels are
    // never authority. Every rendered scenario must carry a receipt
    // pinning the digest of its observed output, and the gate recomputes
    // that output itself from the retained reviewed coverage — the
    // deterministic generated handler is exactly the pinned projection
    // applied to the pinned sample input — so a lying verdict over a
    // natively-failing artifact can never certify `match`.
    let evidence_basis = match verify_executed_outcomes(&layout, root, &record, &evidence) {
        Ok(basis) => basis,
        Err(error) => return error,
    };
    adjudicate_checked(evidence, evidence_basis)
}

/// The generated root the committed record rendered under, derived from
/// its own test outputs and the selected renderer's layout: the coordinate
/// [`verify_execution_evidence`] resolves test digests for.
fn generated_root_of(
    layout: &Layout,
    record: &super::wire::GenerationRecord,
    module: &str,
    target: &str,
) -> Option<String> {
    record
        .outputs
        .iter()
        .filter(|output| {
            output.owner_module == module
                && output.owner_target == target
                && output.role == ArtifactRole::Test
        })
        .find_map(|output| {
            layout
                .test
                .coordinate(&output.path)
                .map(|(root, _)| root.to_owned())
        })
}

/// Recompute every rendered scenario's executed output from the retained
/// reviewed coverage and verify the evidence's executed-outcome receipts
/// against it (r4 finding 2). The retained coverage is reached only
/// through transaction-owned evidence: the committed record's
/// authenticated plan pin, whose coverage pin resolves the retained
/// coverage object by its own canonical digest.
fn verify_executed_outcomes(
    layout: &Layout,
    root: &std::path::Path,
    record: &super::wire::GenerationRecord,
    evidence: &Equivalence,
) -> Result<&'static str, DomainResult> {
    let plan = super::history::plan(root, &record.plan_digest)
        .map_err(|_| diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("corpus")))?;
    let coverage = super::history::coverage(root, &plan.coverage_digest)
        .map_err(|_| diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("corpus")))?;
    // Honest scope of the recomputation (r6, codex F5 / devin F2): the
    // deterministic handler *is* the pinned projection only while no
    // custom binding participates. A bound coverage's handlers invoke the
    // maintained hook before returning — a hook that throws fails
    // natively while the projection recomputation still "matches" — so
    // for bound coverages the offline gate cannot certify executed
    // outcomes at all: the verdict is incomplete until independently
    // produced execution evidence exists for those scenarios. The gate
    // stops claiming executed-outcome equivalence it cannot recompute.
    if coverage.extensions.iter().any(|check| check.validated) {
        // A bound coverage's handlers invoke the maintained hook — a hook
        // that throws fails natively while the projection recomputation
        // still "matches" — so the offline gate cannot recompute executed
        // outcomes. Since r6-r7 (codex F4) the gate consumes the execution
        // evidence the confirmed apply retained when it committed this
        // generation: the document is verified against the record's own
        // generated test digests, and the submitted receipts must equal
        // the retained ones — a caller cannot upgrade a bound verdict with
        // receipts no committed transaction vouched for. Without retained
        // evidence the verdict stays incomplete.
        let Some(generated_root) =
            generated_root_of(layout, record, &evidence.module, &evidence.target)
        else {
            return Err(diagnostic::failure(
                EQUIVALENCE_INCOMPLETE,
                &detail("bound-execution"),
            ));
        };
        let Some(retained) =
            retained_execution_evidence(layout, root, record, &plan, &coverage, &generated_root)
        else {
            return Err(diagnostic::failure(
                EQUIVALENCE_INCOMPLETE,
                &detail("bound-execution"),
            ));
        };
        if retained.execution != evidence.execution || retained.scenarios != evidence.scenarios {
            return Err(diagnostic::failure(
                EQUIVALENCE_INCOMPLETE,
                &detail("bound-execution"),
            ));
        }
        return Ok("caller-attested");
    }
    for requirement in &coverage.requirements {
        if !requirement.kind.renders() {
            continue;
        }
        // The scenario identity of one rendered requirement.
        if !evidence
            .scenarios
            .iter()
            .any(|row| row.scenario == requirement.id)
        {
            continue; // corpus completeness is checked above
        }
        let sample = requirement
            .sample
            .value()
            .ok_or_else(|| diagnostic::failure(EQUIVALENCE_FAILED, &detail("scenario-input")))?;
        // The executed output of the generated handler: the pinned
        // projection applied to the pinned sample input. The handler is
        // deterministic and side-effect-free over its input (bindings
        // receive a structured clone), so this recomputation *is* the
        // executed behavior of the pinned implementation.
        let mut observed: std::collections::BTreeMap<String, super::wire::Scalar> =
            std::collections::BTreeMap::new();
        for projection in &requirement.projection {
            let value = sample
                .input
                .get(&projection.from)
                .ok_or_else(|| diagnostic::failure(EQUIVALENCE_FAILED, &detail("scenario-input")))?
                .clone();
            observed.insert(projection.to.clone(), value);
        }
        let recomputed = super::digest(super::canonical_bytes(&observed).as_bytes());
        let receipt = evidence
            .execution
            .iter()
            .find(|row| row.scenario == requirement.id)
            .ok_or_else(|| diagnostic::failure(EQUIVALENCE_INCOMPLETE, &detail("execution")))?;
        if receipt.observed != recomputed {
            // The receipt does not describe the executed behavior of the
            // pinned implementation: an unverifiable outcome pin.
            return Err(diagnostic::failure(
                EQUIVALENCE_FAILED,
                &detail("execution"),
            ));
        }
        // The pinned expectation must equal the recomputed executed
        // output — otherwise the retained scenario's own assertion fails
        // natively and no honest verdict can be `match` (r4 finding 2's
        // confirmed exploit: a lying sample over a failing artifact).
        if sample.output != observed {
            return Err(diagnostic::failure(
                EQUIVALENCE_FAILED,
                &detail("scenario-assertion"),
            ));
        }
    }
    Ok("projection-recomputed")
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
