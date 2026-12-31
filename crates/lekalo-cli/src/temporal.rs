//! CLI surface for temporal business decisions (issues #213–#216, ADR-0052).
//!
//! All evaluation, validation, snapshotting, replay, and differential comparison
//! logic lives in `lekalo_core::temporal_decisions`; this module only parses CLI
//! flags, reads/writes JSON documents, renders JSON or human summaries, and maps
//! exit codes.

use clap::Subcommand;
use lekalo_core::temporal_decisions::{
    self, DecisionSet, DecisionSnapshot, DiffVerdict, EvaluationInput, ReplayCompleteness,
    ReplayStatus, ResolutionStatus, ScenarioCorpus, SnapshotOptions, ValidationStatus,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

/// Temporal business decision commands (issues #213–#216, ADR-0052).
#[derive(Debug, Subcommand)]
pub(crate) enum TemporalCommands {
    /// Statically validate a temporal business decision set (IDs, half-open
    /// intervals, outcome types, bounds, equal-priority overlaps, coverage).
    Validate {
        /// Path to the temporal decision set JSON document.
        set: PathBuf,
    },
    /// Evaluate a temporal business decision set under explicit inputs and
    /// timestamps in the deterministic reference profile.
    Evaluate {
        /// Path to the temporal decision set JSON document.
        set: PathBuf,
        /// Path to the evaluation input JSON document (effectiveAt, executedAt, subject, context).
        #[arg(long, value_name = "FILE")]
        input: PathBuf,
        /// Override effectiveAt (business timestamp, RFC 3339 with offset).
        #[arg(long, value_name = "RFC3339")]
        effective_at: Option<String>,
        /// Override executedAt (actual execution timestamp, RFC 3339 with offset).
        #[arg(long, value_name = "RFC3339")]
        executed_at: Option<String>,
    },
    /// Create a portable immutable decision snapshot separated from pure
    /// evaluation, with explicit allowlist input projection and optional replay
    /// material.
    Snapshot {
        /// Path to the temporal decision set JSON document.
        set: PathBuf,
        /// Path to the evaluation input JSON document.
        #[arg(long, value_name = "FILE")]
        input: PathBuf,
        /// Business record kind (e.g. invoice, quote, subscription).
        #[arg(long, value_name = "KIND")]
        record_kind: String,
        /// Business record identifier (e.g. INV-2026-001).
        #[arg(long, value_name = "ID")]
        record_id: String,
        /// Association label between decision and business record.
        #[arg(long, value_name = "LABEL", default_value = "decision")]
        association: String,
        /// Mark persistence boundary as not requiring atomic persistence.
        #[arg(long)]
        no_atomicity: bool,
        /// Freeze only replay-allowlisted non-PII/non-restricted input facts.
        #[arg(long)]
        include_replay_material: bool,
        /// Also freeze replay-allowlisted PII/restricted facts for private retention.
        /// Requires an explicit retention policy and output file; incompatible with --json.
        #[arg(long, requires_all = ["include_replay_material", "output"])]
        include_private_replay_material: bool,
        /// Mark replayMaterial as partial (requires --include-replay-material).
        #[arg(long, requires = "include_replay_material")]
        partial_replay_material: bool,
        /// Retention policy label recorded in inputFactProjection.
        #[arg(
            long,
            value_name = "POLICY",
            default_value = "application-defined-explicit-projection"
        )]
        retention_policy: String,
        /// Write the canonical snapshot JSON to a file path.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Verify a portable decision snapshot's canonical integrityDigest,
    /// snapshotId, and portability limits.
    SnapshotVerify {
        /// Path to the decision snapshot JSON document.
        snapshot: PathBuf,
    },
    /// Replay a decision snapshot against a supplied decision set using its
    /// explicit frozen replayMaterial; fails closed when replay material is
    /// missing or incompatible.
    Replay {
        /// Path to the temporal decision set JSON document.
        set: PathBuf,
        /// Path to the decision snapshot JSON document.
        #[arg(long, value_name = "FILE")]
        snapshot: PathBuf,
    },
    /// Compare structural and observed behavioral differences between two pinned
    /// decision set revisions on a single frozen scenario corpus.
    Diff {
        /// Path to the base temporal decision set JSON document.
        base: PathBuf,
        /// Path to the candidate temporal decision set JSON document.
        candidate: PathBuf,
        /// Path to the frozen scenario corpus JSON document.
        #[arg(long, value_name = "FILE")]
        corpus: PathBuf,
    },
}

pub(crate) fn run(command: TemporalCommands, json: bool) -> u8 {
    match command {
        TemporalCommands::Validate { set } => cmd_validate(&set, json),
        TemporalCommands::Evaluate {
            set,
            input,
            effective_at,
            executed_at,
        } => cmd_evaluate(&set, &input, effective_at, executed_at, json),
        TemporalCommands::Snapshot {
            set,
            input,
            record_kind,
            record_id,
            association,
            no_atomicity,
            include_replay_material,
            include_private_replay_material,
            partial_replay_material,
            retention_policy,
            output,
        } => cmd_snapshot(
            &set,
            &input,
            record_kind,
            record_id,
            association,
            !no_atomicity,
            include_replay_material,
            include_private_replay_material,
            partial_replay_material,
            retention_policy,
            output,
            json,
        ),
        TemporalCommands::SnapshotVerify { snapshot } => cmd_snapshot_verify(&snapshot, json),
        TemporalCommands::Replay { set, snapshot } => cmd_replay(&set, &snapshot, json),
        TemporalCommands::Diff {
            base,
            candidate,
            corpus,
        } => cmd_diff(&base, &candidate, &corpus, json),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &PathBuf, label: &str) -> Result<T, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("failed to read {label} '{}': {e}", path.display()))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("failed to parse {label} '{}': {e}", path.display()))
}

fn emit_error(msg: &str, json: bool) -> u8 {
    if json {
        let payload = serde_json::json!({ "status": "error", "error": msg });
        let _ = writeln!(std::io::stderr().lock(), "{payload}");
    } else {
        let _ = writeln!(std::io::stderr().lock(), "temporal error: {msg}");
    }
    1
}

fn emit_result<T: Serialize>(value: &T, human: &str, json: bool, exit_code: u8) -> u8 {
    let rendered = if json {
        match serde_json::to_string_pretty(value) {
            Ok(s) => s,
            Err(e) => return emit_error(&format!("serialize error: {e}"), json),
        }
    } else {
        human.to_owned()
    };
    if writeln!(std::io::stdout().lock(), "{rendered}").is_err() {
        return 1;
    }
    exit_code
}

fn cmd_validate(set_path: &PathBuf, json: bool) -> u8 {
    let set: DecisionSet = match read_json(set_path, "decision set") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let report = match temporal_decisions::validate_decision_set(&set) {
        Ok(r) => r,
        Err(e) => return emit_error(&e, json),
    };
    let human = format!(
        "temporal validate {}: {:?} ({} rules, {} diagnostics, {} overlaps)",
        set.id,
        report.status,
        report.rule_count,
        report.diagnostics.len(),
        report.overlaps.len()
    );
    let code = match report.status {
        ValidationStatus::Valid => 0,
        ValidationStatus::Invalid => 1,
        ValidationStatus::Unsupported => 4,
    };
    emit_result(&report, &human, json, code)
}

fn cmd_evaluate(
    set_path: &PathBuf,
    input_path: &PathBuf,
    effective_at: Option<String>,
    executed_at: Option<String>,
    json: bool,
) -> u8 {
    let set: DecisionSet = match read_json(set_path, "decision set") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let mut input: EvaluationInput = match read_json(input_path, "evaluation input") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    if let Some(eff) = effective_at {
        input.effective_at = eff;
    }
    if let Some(exec) = executed_at {
        input.executed_at = exec;
    }
    let report = match temporal_decisions::evaluate_decision_set(&set, &input) {
        Ok(r) => r,
        Err(e) => return emit_error(&e, json),
    };
    let human = format!(
        "temporal evaluate {} at {}: {:?} (winner: {}, {} candidates)",
        set.id,
        report.timing.effective_at,
        report.resolution.status,
        report.resolution.winner_rule_id.as_deref().unwrap_or("-"),
        report.candidates.len()
    );
    let code = match report.resolution.status {
        ResolutionStatus::Winner | ResolutionStatus::NoMatch | ResolutionStatus::Conflict => 0,
        ResolutionStatus::OperationalError => 1,
        ResolutionStatus::Unsupported => 4,
    };
    emit_result(&report, &human, json, code)
}

#[allow(clippy::too_many_arguments)]
fn cmd_snapshot(
    set_path: &PathBuf,
    input_path: &PathBuf,
    record_kind: String,
    record_id: String,
    association: String,
    atomicity_required: bool,
    include_replay_material: bool,
    include_private_replay_material: bool,
    partial_replay_material: bool,
    retention_policy: String,
    output: Option<PathBuf>,
    json: bool,
) -> u8 {
    if include_private_replay_material && json {
        return emit_error(
            "private replay material must be written to --output without --json",
            json,
        );
    }

    let set: DecisionSet = match read_json(set_path, "decision set") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let input: EvaluationInput = match read_json(input_path, "evaluation input") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let eval = match temporal_decisions::evaluate_decision_set(&set, &input) {
        Ok(r) => r,
        Err(e) => return emit_error(&e, json),
    };
    let mut opts = SnapshotOptions::for_business_record(record_kind, record_id, association);
    opts.atomicity_required = atomicity_required;
    opts.retention_policy = retention_policy;
    opts.include_replay_material = include_replay_material;
    opts.include_private_replay_material = include_private_replay_material;
    opts.replay_completeness = if partial_replay_material {
        ReplayCompleteness::Partial
    } else {
        ReplayCompleteness::Complete
    };
    opts.dependency_versions = BTreeMap::new();

    let snapshot = match temporal_decisions::create_snapshot(&set, &eval, &input, &opts) {
        Ok(s) => s,
        Err(e) => return emit_error(&e, json),
    };

    if let Some(out_path) = output {
        let bytes = match serde_json::to_vec_pretty(&snapshot) {
            Ok(b) => b,
            Err(e) => return emit_error(&format!("serialize snapshot error: {e}"), json),
        };
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return emit_error(&format!("failed to create output dir: {e}"), json);
            }
        }
        let write_result = if include_private_replay_material {
            // A new private output cannot overwrite an existing file or follow a
            // pre-existing symlink; Unix files are readable only by the owner.
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(&out_path)
                .and_then(|mut file| file.write_all(&bytes))
        } else {
            std::fs::write(&out_path, bytes)
        };
        if let Err(e) = write_result {
            return emit_error(
                &format!("failed to write snapshot '{}': {e}", out_path.display()),
                json,
            );
        }
    }

    let human = format!(
        "temporal snapshot {} ({}:{}) -> {:?} ({})",
        snapshot.snapshot_id,
        snapshot.business_record_ref.kind,
        snapshot.business_record_ref.id,
        snapshot.decision_evidence.resolution.status,
        snapshot.integrity_digest
    );
    emit_result(&snapshot, &human, json, 0)
}

fn cmd_snapshot_verify(snapshot_path: &PathBuf, json: bool) -> u8 {
    let snapshot: DecisionSnapshot = match read_json(snapshot_path, "decision snapshot") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let report = match temporal_decisions::verify_snapshot(&snapshot) {
        Ok(r) => r,
        Err(e) => return emit_error(&e, json),
    };
    let human = format!(
        "temporal snapshot-verify {}: {} (replayMaterial: {})",
        report.snapshot_id,
        if report.valid { "valid" } else { "invalid" },
        if report.has_complete_replay_material {
            "complete"
        } else {
            "absent-or-partial"
        }
    );
    emit_result(&report, &human, json, if report.valid { 0 } else { 1 })
}

fn cmd_replay(set_path: &PathBuf, snapshot_path: &PathBuf, json: bool) -> u8 {
    let set: DecisionSet = match read_json(set_path, "decision set") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let snapshot: DecisionSnapshot = match read_json(snapshot_path, "decision snapshot") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let report = match temporal_decisions::replay_snapshot(&set, &snapshot) {
        Ok(r) => r,
        Err(e) => return emit_error(&e, json),
    };
    let human = format!(
        "temporal replay {}: {:?} ({})",
        report.snapshot_id, report.status, report.reason
    );
    let code = match report.status {
        ReplayStatus::Reproduced => 0,
        ReplayStatus::Unsupported => 4,
        ReplayStatus::Diverged
        | ReplayStatus::ReplayMaterialMissing
        | ReplayStatus::InvalidSnapshot => 1,
    };
    emit_result(&report, &human, json, code)
}

fn cmd_diff(
    base_path: &PathBuf,
    candidate_path: &PathBuf,
    corpus_path: &PathBuf,
    json: bool,
) -> u8 {
    let base: DecisionSet = match read_json(base_path, "base decision set") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let candidate: DecisionSet = match read_json(candidate_path, "candidate decision set") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let corpus: ScenarioCorpus = match read_json(corpus_path, "scenario corpus") {
        Ok(v) => v,
        Err(e) => return emit_error(&e, json),
    };
    let report = match temporal_decisions::diff_decision_sets(&base, &candidate, &corpus) {
        Ok(r) => r,
        Err(e) => return emit_error(&e, json),
    };
    let human = format!(
        "temporal diff {} ({} -> {}): {:?} ({}/{} unchanged, {} outcome-changed, {} winner-same-outcome, {} reason-only, {} transitions, {} error/unsupported)",
        report.provenance.corpus.id,
        report.provenance.base.policy_version,
        report.provenance.candidate.policy_version,
        report.behavioral_diff.verdict,
        report.behavioral_diff.summary.unchanged,
        report.behavioral_diff.summary.total_cases,
        report.behavioral_diff.summary.outcome_changed,
        report.behavioral_diff.summary.winner_changed_same_outcome,
        report.behavioral_diff.summary.reason_changed_same_winner,
        report.behavioral_diff.summary.resolution_transition,
        report.behavioral_diff.summary.error_or_unsupported,
    );
    let code = match report.behavioral_diff.verdict {
        DiffVerdict::EquivalentOnTestedCorpus | DiffVerdict::BehaviorChanged => 0,
        DiffVerdict::Inconclusive => 4,
    };
    emit_result(&report, &human, json, code)
}
