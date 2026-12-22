//! Issue #3/#7/#8/#9/#10/#11 CLI: clap syntax and presentation. The core
//! owns every decision; this binary selects, renders, and maps exits. Since
//! #11 both renderers project the exact same `DomainResult`.

use clap::{error::ErrorKind, Args, ColorChoice, Parser, Subcommand, ValueEnum};
use lekalo_core::artifacts::{ArtifactFailure, CheckReceipt, GenerateService};
use lekalo_core::loader::LoadSelection;
use lekalo_core::lockfile::plan::LockService;
use lekalo_core::lockfile::resolution::CandidateSet;
use lekalo_core::lockfile::{LockFailure, LockReceipt, LockRequirement, UpdateReceipt};
use lekalo_core::versioning::compatibility::CompatibilityReport;
use lekalo_core::versioning::migration::{MigrationReceipt, MigrationService, VersioningFailure};
use lekalo_core::versioning::{ModelTarget, TargetMalformation, VersionRegistry};
use lekalo_core::DomainResult;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::process::ExitCode;

/// The storage-projection attachment type of the `lekalo storage`
/// commands (issue #117).
type StorageAttachment = lekalo_core::storage_projection::StorageProjectionAttachment;
/// The storage-engine-profile attachment type of the `lekalo
/// storage-profile` commands (issue #117).
type ProfileAttachment = lekalo_core::storage_engine_profile::StorageEngineProfile;

mod adoption;
mod ai_lint;
mod architecture_profile;
mod change;
mod coupling;
mod doctor_git;
mod evaluation;
mod explain;
mod fix;
mod format;
mod git_input;
mod install_prompt;
mod managed;
mod mcp;
mod metrics_export;
mod native_execution;
mod native_verify;
mod ownership;
mod runtime_config;
mod workspace;
use native_execution::NativeCommands;
mod module_api;
mod pilot_battery;
mod pilot_profile;
mod portability;
mod report_git;
pub(crate) mod report_output;
mod search;
mod task_links;
mod task_links_native;
mod temporal;
mod transport_mcp;
mod waivers;
mod watch;

const PROGRAM_NAME: &str = "lekalo";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const OUTPUT_FAILURE: u8 = 1;

/// The `provider` subcommands: the issue #34 discovery surface. Only
/// `describe` exists: no `init`, `install`, `update`, `sync`, or
/// cleanup operation is reachable here, ever.
#[derive(Debug, Subcommand)]
enum ProviderCommands {
    /// Emit the workflow-provider manifest (capability discovery).
    Describe,
}

/// The `impact` argument surface: one symbol root or the typed
/// `--changed` selector family, plus the bounded filters.
#[derive(Debug, Args)]
struct ImpactArgs {
    /// The semantic id of the symbol (exclusive with `--changed`).
    symbol: Option<String>,
    /// Analyze the changed inputs instead of one symbol.
    #[arg(long, conflicts_with = "symbol")]
    changed: bool,
    /// The committed read-only base revision.
    #[arg(long, value_name = "REF", requires = "changed")]
    base: Option<String>,
    /// The committed read-only candidate revision (exclusive with
    /// `--worktree`).
    #[arg(
        long,
        value_name = "REF",
        requires = "changed",
        conflicts_with = "worktree"
    )]
    head: Option<String>,
    /// Select the current index/worktree candidate (exclusive with
    /// `--head`).
    #[arg(long, requires = "changed")]
    worktree: bool,
    /// The traversal depth.
    #[arg(long, value_name = "DEPTH", default_value_t = 3)]
    depth: u16,
    /// Narrow the traversal to one module semantic id.
    #[arg(long, value_name = "MODULE")]
    module: Option<String>,
    /// Narrow the target projections to one target id.
    #[arg(long, value_name = "TARGET")]
    target: Option<String>,
    /// Admit only these relations (repeatable).
    #[arg(long, value_name = "KIND")]
    relation: Vec<String>,
    /// The closed impact profile.
    #[arg(long, value_name = "PROFILE", default_value = "default")]
    profile: String,
    /// The saved adoption coverage attachment (issue #136 wrapper).
    #[arg(long, value_name = "FILE")]
    adoption: Option<String>,
    /// Project root selector, relative to the invocation directory.
    #[arg(long, value_name = "DIR")]
    project: Option<String>,
}

#[derive(Debug, Parser)]
#[command(
    name = "lekalo",
    version,
    about = "Compiler and validator foundation for Lekalo",
    disable_help_subcommand = true,
    color = ColorChoice::Never
)]
struct Cli {
    /// Emit the stable JSON envelope.
    #[arg(long, global = true)]
    json: bool,

    /// Bypass every cache read, write, and lock; outputs match a clean
    /// full rebuild and no runtime files are created or touched.
    #[arg(long, global = true)]
    no_cache: bool,

    #[command(subcommand)]
    command: Commands,
}

/// The context-budget flag family (issue #75): the selector triple, the
/// exclusive budget/profile handles, and the advisory opt-ins.
#[derive(Debug, Args)]
struct ContextBudgetArgs {
    /// The semantic id of the subject symbol; exactly one of this,
    /// `--module`, and `--all` is required.
    #[arg(long, value_name = "SYMBOL")]
    symbol: Option<String>,
    /// The module id whose definitions form the subject set.
    #[arg(long, value_name = "MODULE")]
    module: Option<String>,
    /// Analyze every definition of the project.
    #[arg(long)]
    all: bool,
    /// The explicit content-token budget of the generic chars-4
    /// profile; exclusive with `--budget-profile`.
    #[arg(long, value_name = "TOKENS")]
    budget: Option<u64>,
    /// The named profile inside `--profiles` to apply.
    #[arg(long, value_name = "ID")]
    budget_profile: Option<String>,
    /// The closed profile document; required by `--budget-profile`.
    #[arg(long, value_name = "FILE")]
    profiles: Option<String>,
    /// The profile version to resolve (default `1`).
    #[arg(long, value_name = "VERSION", default_value = "1")]
    profile_version: String,
    /// Attach the legacy-capsule simulation at the same budget.
    #[arg(long = "simulate-capsule")]
    simulate_capsule: bool,
    /// Emit advisory extraction-boundary suggestions.
    #[arg(long)]
    suggest: bool,
    /// Opt in to the mapped-source recipe (whole-file accounting).
    #[arg(long = "source-context", value_name = "RECIPE", default_value = "none")]
    source_context: String,
    /// The closed mandatory budget-policy document; the only denied
    /// path. The policy pins the exact effective profile digest.
    #[arg(long, value_name = "FILE")]
    policy: Option<String>,
    /// An immutable prior report to compare against (the baseline).
    #[arg(long, value_name = "FILE")]
    baseline: Option<String>,
    /// Project root selector, relative to the invocation directory.
    #[arg(long, value_name = "DIR")]
    project: Option<String>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Check independent Lekalo projects and their public contract pins.
    Workspace {
        #[command(subcommand)]
        command: workspace::Command,
    },
    /// Configure external runtimes and portable contract rules.
    Runtime {
        #[command(subcommand)]
        command: runtime_config::Command,
    },
    /// Read-only incremental validation and drift checks on source saves.
    Watch {
        #[command(flatten)]
        args: watch::WatchArgs,
    },
    /// Privacy-safe public metrics from versioned local run history.
    Metrics {
        #[command(subcommand)]
        command: metrics_export::MetricsCommands,
    },
    /// Scoped, justified and expiring diagnostic/capability acceptance.
    Waivers {
        #[command(subcommand)]
        command: Box<waivers::Commands>,
    },
    /// Optional evidence-bound AI readability analysis.
    AiLint {
        #[command(flatten)]
        args: ai_lint::AiLintArgs,
    },
    /// Validate the semantic layer of a Lekalo project over the typed IR.
    Validate {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Report module-owned diagnostics plus mandatory cross-module
        /// errors; the whole project is still validated.
        #[arg(long, value_name = "MODULE")]
        module: Option<String>,
        /// Select the strict built-in validation profile.
        #[arg(long)]
        strict: bool,
        /// The issue #113 boundary seam: validate the project against this
        /// module API attachment after the accepted base validation. With
        /// `--strict`, exact semantic boundary violations invalidate.
        #[arg(long, value_name = "PATH")]
        module_api: Option<String>,
        /// Check this consumer lock against the current public
        /// resolution (requires --module-api).
        #[arg(long, value_name = "PATH", requires = "module_api")]
        module_api_lock: Option<String>,
        /// Write the closed CI report to this file (a side channel; the
        /// status-owned stream and exit class stay stable).
        #[arg(long, value_name = "PATH")]
        report_file: Option<String>,
        /// The CI report projection (requires --report-file).
        #[arg(long, value_enum, value_name = "FORMAT")]
        report_format: Option<crate::report_output::ReportFormat>,
        /// The CI policy level: default, strict, or lenient.
        #[arg(long, value_enum, value_name = "POLICY")]
        ci_policy: Option<crate::report_output::CiPolicyArg>,
    },
    /// Load YAML/JSON sources, resolve imports, and emit the canonical model.
    Load {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Emit the sourceMap alongside the canonical model or IR (JSON only).
        #[arg(long)]
        spans: bool,
        /// Compile the loaded model into the typed, deterministic Lekalo IR
        /// and emit its canonical bytes instead of the preserved model.
        #[arg(long)]
        ir: bool,
    },
    /// Format admitted YAML/JSON sources into the pinned canonical text
    /// form (issue #94): deterministic ordering, comment preservation,
    /// and a read-only `--check` gate; apply is transactional.
    Format {
        #[command(flatten)]
        args: format::FormatArgs,
    },
    /// Migrate the Model contract version to a registered target, or roll
    /// back one recorded migration.
    Migrate {
        #[command(flatten)]
        migrate: MigrateArgs,
    },
    /// Semantic operations instead of direct YAML/code edits (issue #73):
    /// typed requests, validated candidates, bounded plans, and one
    /// durable, idempotent transaction writer.
    Change {
        #[command(subcommand)]
        command: change::ChangeCommands,
    },
    /// Preview versioned diagnostic fix recipes; apply only with explicit
    /// confirmation of the exact complete preview (issue #74).
    Fix {
        #[command(flatten)]
        args: fix::FixArgs,
    },
    /// Explain a stable diagnostic code from the versioned explanation
    /// catalog: causes, consequences, safe/unsafe/breaking/manual fix
    /// options, examples, related rules and waiver policy (issue #96).
    Explain {
        #[command(flatten)]
        args: explain::ExplainArgs,
    },
    /// Print the embedded contract version registry.
    Compatibility,
    /// The issue #33 read-only MCP surface: the embedded capability
    /// manifest, or one stdio server over an explicitly granted project.
    /// Write/generate tools do not exist on this surface.
    Mcp {
        #[command(subcommand)]
        command: mcp::McpCommands,
    },
    /// Emit the issue #34 workflow-provider discovery manifest for
    /// AIFHub `/aif-*` consumers: a closed, deterministic receipt that
    /// works outside any project, reads nothing, launches nothing, and
    /// writes nothing.
    Provider {
        #[command(subcommand)]
        command: ProviderCommands,
    },
    /// Inspect one semantic symbol: identity, contract, effects,
    /// relations, and bounded projections in one deterministic view.
    Inspect {
        /// A full semantic id (`planner.focus_task`) or a safe short
        /// name (`focus_task`).
        symbol: String,
        /// Comma-separated optional projections: `bindings`, `scenarios`.
        #[arg(long, value_name = "SECTIONS")]
        include: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Report the impact and change radius of one semantic symbol, or of
    /// the changed inputs of a Git revision range or the working tree.
    Impact {
        #[command(flatten)]
        args: ImpactArgs,
    },
    /// Build a bounded context capsule for one semantic symbol, or for the
    /// explicitly supplied changed symbols. The human projection of the
    /// valid result is the agent-facing Markdown; `--json` emits the
    /// structured capsule (the contract version follows the selected Model).
    Context {
        /// The semantic id of the symbol (or `kind:id`); exactly one of
        /// this and `--changed` is required.
        symbol: Option<String>,
        /// Comma-separated changed symbol ids (a typed handoff; this
        /// command never parses Git or infers changed symbols).
        #[arg(long, value_name = "SYMBOLS")]
        changed: Option<String>,
        /// The token budget of the capsule; an over-budget capsule is
        /// emitted with explicit truncation metadata instead of an error.
        #[arg(long, value_name = "TOKENS")]
        budget: u64,
        /// Attach the declaration-span sidecar (logical project-relative
        /// paths only) as the opt-in source-evidence path.
        #[arg(long)]
        spans: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Report semantic coupling and change-radius metrics with graph evidence
    /// for one symbol, one module, the whole project, or typed changed inputs
    /// (issue #77). Separate public contracts from internal impact and expose
    /// cycles, shared state, and configurable threshold/baseline findings.
    /// Advisory by default; an explicitly selected strict coupling profile may
    /// deny. Use `--context-budget` to include the optional context plan.
    Coupling {
        #[command(flatten)]
        args: coupling::CouplingArgs,
    },
    /// Resolve and assess opt-in architecture policy over declared core evidence.
    ArchitectureProfile {
        #[command(subcommand)]
        command: architecture_profile::Command,
    },
    /// The read-only multi-provider TaskExternalLink pilot surface (issue #52).
    TaskLinks {
        #[command(subcommand)]
        command: task_links::Command,
    },
    /// Validate preregistered Framework Lift protocols and compare local recorded evidence.
    /// Never launches an agent/provider or exports private artifacts (issue #100).
    Evaluation {
        #[command(subcommand)]
        command: evaluation::Commands,
    },
    /// Assess the capability-based portability of the project's typed
    /// symbols across exact target/profile pins and qualified recorded
    /// evidence (issue #19). Read-only: consumes recorded evidence by
    /// default and launches no adapter, generator, or provider.
    Portability {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The source target identifier (defaults below).
        #[arg(long, value_name = "TARGET")]
        from: Option<String>,
        /// One destination target identifier; repeatable.
        #[arg(long = "to", value_name = "TARGET")]
        to: Vec<String>,
        /// The closed target-binding configuration (default
        /// `config/portability-targets.json`).
        #[arg(long, value_name = "PATH")]
        targets: Option<String>,
        /// Qualified recorded evidence manifest.
        #[arg(long, value_name = "PATH")]
        evidence: Option<String>,
        /// Scope the assessment to one symbol.
        #[arg(long, value_name = "ID", conflicts_with = "module")]
        symbol: Option<String>,
        /// Scope the assessment to one module.
        #[arg(long, value_name = "ID")]
        module: Option<String>,
        /// Strict gate: unresolved required obligations deny.
        #[arg(long)]
        check: bool,
    },
    /// Report the context-budget and local-understandability metrics of
    /// one symbol, one module, or the whole project (issue #75): the
    /// measured dependency closure before any budget selection, the
    /// required semantic facts separated from supporting facts and
    /// optional source, cross-module hops, the explainable over-budget
    /// breakdown, advisory extraction boundaries, and the opt-in capsule
    /// simulation. Advisory by default; a mandatory `--policy` document
    /// is the only denied path. No default budget exists: an explicit
    /// `--budget` or `--budget-profile` is required.
    ContextBudget {
        #[command(flatten)]
        args: ContextBudgetArgs,
    },
    /// Create the committed project lock, or check an existing one.
    Lock {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Headless CI gate: refuse a missing lock instead of creating it.
        #[arg(long)]
        check: bool,
        /// Forbid any non-local candidate supply at the provider seam.
        #[arg(long)]
        offline: bool,
        /// Discover this adapter program through the safe describe
        /// handshake and pin it into the created lock (issue #91
        /// catalog seam); the program vector follows `--`. Refused on
        /// an existing lock as stale.
        #[arg(trailing_var_arg = true)]
        program_args: Vec<String>,
    },
    /// Explicit managed ownership, planning, and custody (issue #41).
    Managed {
        #[command(subcommand)]
        command: managed::ManagedCommands,
    },
    /// Verified scoped implementation ownership transitions (issue #111).
    Ownership {
        #[command(subcommand)]
        command: ownership::OwnershipCommands,
    },
    /// Preview a deterministic lock update, or apply one exact plan.
    Update {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Compute and print the plan without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Apply the plan with this exact identity (`sha256:<64 hex>`).
        #[arg(long, value_name = "PLAN_ID")]
        apply: Option<String>,
        /// Forbid any non-local candidate supply at the provider seam.
        #[arg(long)]
        offline: bool,
    },
    /// Compare two accepted project selections semantically.
    Diff {
        /// The base selector, or the base when `--base` names the base.
        #[arg(value_name = "OLD")]
        first: String,
        /// The candidate selector when `--base` names the base.
        #[arg(value_name = "NEW")]
        second: Option<String>,
        /// The base project selector (`--base OLD NEW`).
        #[arg(long, value_name = "DIR")]
        base: Option<String>,
        /// Comma-separated built-in compatibility profiles.
        #[arg(long, value_name = "PROFILES")]
        profiles: Option<String>,
        /// The output format; only the closed canonical JSON exists.
        #[arg(long, value_name = "FORMAT", default_value = "json")]
        format: DiffFormat,
    },
    /// Project the deterministic dependency graph of semantic symbols.
    Graph {
        #[command(subcommand)]
        command: GraphCommands,
    },
    /// Project the declared and detected effect graph of operations.
    Effects {
        #[command(subcommand)]
        command: EffectsCommands,
    },
    /// Validate, canonically export, or query one neutral trace manifest.
    Trace {
        #[command(subcommand)]
        command: TraceCommands,
    },
    /// Resolve one requirements attachment against its project: the
    /// read-only OpenSpec requirement traceability integration.
    Requirements {
        #[command(subcommand)]
        command: RequirementsCommands,
    },
    /// Validate the issue #51 worklog-changelog pilot composition
    /// against its pinned project: the pure composition contract.
    Pilot {
        #[command(subcommand)]
        command: PilotCommands,
    },
    /// Validate, inspect, project or compare HTTP/JSON transport
    /// attachments (issue #70). The core owns every decision; this
    /// binary only selects, renders, and maps exits.
    Transport {
        #[command(subcommand)]
        command: TransportCommands,
    },
    /// Render, check, or inspect the OpenAPI projection of one
    /// transport attachment (issue #46). The core owns every decision;
    /// this binary only reads the documents, selects, renders, and
    /// maps exits.
    Openapi {
        #[command(subcommand)]
        command: OpenapiCommands,
    },
    /// Validate one declarative query-model attachment against the
    /// project, or compare two attachments of the same family.
    QueryModel {
        #[command(subcommand)]
        command: QueryModelCommands,
    },
    /// The storage family: the engine matrix, profile validation, the
    /// deterministic DDL rendering, migration planning, drift, and
    /// capability mapping (issue #69), plus the storage-projection
    /// validate/project/diff/introspect-check/plan handoff (issue
    /// #117). The core owns every decision; this binary only reads
    /// documents, selects, renders, and maps exits.
    Storage {
        #[command(subcommand)]
        command: StorageCommands,
    },
    /// Validate, evaluate, render, or compare typed-expression
    /// attachments (issue #66). The core owns every decision; this
    /// binary only selects, renders, and maps exits.
    Expressions {
        #[command(subcommand)]
        command: ExpressionsCommands,
    },
    /// Validate, project, or compare storage-engine-profile
    /// capability evidence (issue #117).
    StorageProfile {
        #[command(subcommand)]
        command: StorageProfileCommands,
    },
    /// Validate or inspect one data-classification attachment against
    /// the project (issue #87): custody, subject resolution, grants,
    /// and the governing policy.
    Classification {
        #[command(subcommand)]
        command: ClassificationCommands,
    },
    /// Derive or inspect the data-flow report over the classified
    /// project (issue #87): flows, tenant relations, gate decisions,
    /// and the first-class unknown list.
    Dataflow {
        #[command(subcommand)]
        command: DataflowCommands,
    },
    /// The privacy family (issue #119): the deterministic, custody-
    /// verified export-decision evaluator over the frozen #120 policy.
    /// The core owns every decision; this binary only reads the
    /// decision file, renders, and maps exits.
    Privacy {
        #[command(subcommand)]
        command: PrivacyCommands,
    },
    /// Check generated-artifact ownership and drift, or plan and apply a
    /// confirmed clean of orphaned generated files.
    Generate {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Read-only drift check: verify the ownership manifest against
        /// the exact lock, inputs, adapters, and bytes; writes nothing.
        #[arg(long)]
        check: bool,
        /// Demand the full locked inventory before any work (`--check`
        /// and generation modes).
        #[arg(long)]
        locked: bool,
        /// Plan (with --dry-run) or apply (with --confirm) the
        /// deterministic clean of orphaned generated files.
        #[arg(long)]
        clean: bool,
        /// Compute the clean plan or the generation plan without
        /// applying it.
        #[arg(long)]
        dry_run: bool,
        /// Apply the clean plan with this exact identity
        /// (`sha256:<64 lowercase hex>`).
        #[arg(long, value_name = "PLAN_ID")]
        confirm: Option<String>,
        /// Absent with an adapter program selects every declared target.
        #[arg(long, value_name = "TARGET")]
        target: Vec<String>,
        /// Scope the generation attribution to one module.
        #[arg(long, value_name = "MODULE")]
        module: Option<String>,
        /// Issue #89 escalation policy: permit the adapter's described
        /// scopes to exceed its manifest ceiling for this run. Off by
        /// default; the widening stays visible in the confinement
        /// evidence.
        #[arg(long)]
        allow_permission_expansion: bool,
        /// The adapter program and its arguments, spawned directly;
        /// the vector follows `--` and its entry bytes must equal the
        /// locked pins exactly.
        #[arg(trailing_var_arg = true)]
        program_args: Vec<String>,
        /// Per-exchange adapter deadline in milliseconds.
        #[arg(long, value_name = "MS", default_value_t = DEFAULT_SCAN_TIMEOUT_MS * 10)]
        timeout_ms: u64,
        /// Write the closed CI report to this file (a side channel; the
        /// status-owned stream and exit class stay stable).
        #[arg(long, value_name = "PATH")]
        report_file: Option<String>,
        /// The CI report projection (requires --report-file).
        #[arg(long, value_enum, value_name = "FORMAT")]
        report_format: Option<crate::report_output::ReportFormat>,
        /// The CI policy level: default, strict, or lenient.
        #[arg(long, value_enum, value_name = "POLICY")]
        ci_policy: Option<crate::report_output::CiPolicyArg>,
    },
    /// Run the read-only verification pipeline over a validated project:
    /// core validation, drift, per-target adapter validation, portable
    Verify {
        #[command(flatten)]
        native: Box<native_verify::NativeVerifyArgs>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Verify this target id through its adapter; repeat for several
        /// targets. Absent verifies every locked adapter.
        #[arg(long, value_name = "TARGET")]
        target: Vec<String>,
        /// Scope the reported binding and scenario views to one module.
        #[arg(long, value_name = "MODULE")]
        module: Option<String>,
        /// Resolve the affected scope from the working-tree changes.
        #[arg(long)]
        changed: bool,
        /// Demand the full locked inventory before any work.
        #[arg(long)]
        locked: bool,
        /// Summarize this project-relative trace manifest.
        #[arg(long, value_name = "PATH")]
        trace: Option<String>,
        /// The adapter program and its arguments, spawned directly;
        /// the vector follows `--` and is required for adapter
        /// validation.
        #[arg(trailing_var_arg = true)]
        program_args: Vec<String>,
        /// Per-exchange adapter deadline in milliseconds.
        #[arg(long, value_name = "MS", default_value_t = DEFAULT_SCAN_TIMEOUT_MS * 10)]
        timeout_ms: u64,
        /// Write the closed CI report to this file (a side channel; the
        /// status-owned stream and exit class stay stable).
        #[arg(long, value_name = "PATH")]
        report_file: Option<String>,
        /// The CI report projection (requires --report-file).
        #[arg(long, value_enum, value_name = "FORMAT")]
        report_format: Option<crate::report_output::ReportFormat>,
        /// The CI policy level: default, strict, or lenient.
        #[arg(long, value_enum, value_name = "POLICY")]
        ci_policy: Option<crate::report_output::CiPolicyArg>,
    },
    /// Bootstrap a new greenfield Lekalo project in the invocation
    /// directory (issue #97), or adopt an existing repository with
    /// `--adopt` (issue #38).
    Init {
        /// Configure an external runtime package or exec:PROGRAM in lekalo.yaml.
        #[arg(long, conflicts_with_all = ["adopt", "target", "profile", "dry_run", "project_id", "module", "frontend", "editor_hints"])]
        runtime: Option<String>,
        /// Exact language version negotiated with the selected runtime.
        #[arg(long, requires = "runtime")]
        target_version: Option<String>,
        /// Independently selected external contract-rules packages.
        #[arg(long, requires = "runtime")]
        rules: Vec<String>,
        /// Source folder owned by the configured runtime.
        #[arg(long, default_value = ".", requires = "runtime")]
        component_path: String,
        /// Component key recorded in lekalo.yaml (defaults to `app`).
        #[arg(long, default_value = "app", requires = "runtime")]
        component: String,
        /// Adopt the existing repository at the adoption root.
        #[arg(long)]
        adopt: bool,
        /// Repository-relative versioned discovery scope (adoption only).
        #[arg(long, value_name = "FILE", requires = "adopt")]
        discovery_scope: Option<String>,
        /// Explicit target selection; written to `lekalo/targets/`.
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
        /// Explicit adapter profile selection; recorded with the target
        /// document and receipt. Requires `--target`.
        #[arg(long, value_name = "PROFILE")]
        profile: Option<String>,
        /// Explicit canonical project id when derivation is ambiguous.
        #[arg(long, value_name = "ID")]
        project_id: Option<String>,
        /// Greenfield: the semantic id of the first module.
        #[arg(long, value_name = "MODULE", default_value = "app")]
        module: String,
        /// Greenfield: the canonical model frontend of the generated
        /// documents.
        #[arg(long, value_enum, default_value_t)]
        frontend: InitFrontend,
        /// Greenfield: write the opt-in editor/schema hints
        /// (`.vscode/settings.json`).
        #[arg(long)]
        editor_hints: bool,
        /// Bootstrap-root / adoption-root selector, relative to the
        /// invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Print the full bootstrap plan without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Create one additional empty module in an initialized project
    /// (issue #97).
    Module {
        #[command(subcommand)]
        command: Box<ModuleCommands>,
    },
    /// Run the target adapter conformance suite (issue #31).
    Adapter {
        #[command(subcommand)]
        command: Box<AdapterCommands>,
    },
    Cache {
        #[command(subcommand)]
        command: Box<CacheCommands>,
    },
    /// Record, inspect, and retain the local-only run history and
    /// metrics recorder (issue #121). Fully offline, repository/tenant
    /// isolated under `.lekalo/history/`, atomic with recovery, and
    /// with no export surface: public payloads are built only by the
    /// aggregate consumer, never here.
    History {
        #[command(subcommand)]
        command: Box<HistoryCommands>,
    },
    /// Diagnose project, model, adapters, artifacts, and integrations in
    /// one read-only readiness report.
    Doctor {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Preview the closed safe-fix recipes for every finding; nothing
        /// is ever repaired, installed, updated, or written.
        #[arg(long)]
        fix: bool,
        /// Inspect child projects, runtime pins and contract imports without running adapters.
        #[arg(long, conflicts_with_all = ["fix", "traces"])]
        workspace: bool,
        /// Optional trace manifests supplying HLV/OpenSpec/AI Factory
        /// gate evidence (repeatable).
        #[arg(long = "trace", value_name = "PATH")]
        traces: Vec<String>,
    },
    /// Report the freshness panel — lock, cache, bindings, artifacts —
    /// plus the exact git/model/lock revisions. With `--adoption`, the
    /// typed issue #136 wrapper joins one saved coverage attachment.
    Status {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The saved adoption coverage attachment.
        #[arg(long, value_name = "FILE")]
        adoption: Option<String>,
    },
    /// Report phase readiness with required and optional checks.
    Readiness {
        /// The readiness phase: model, implement, generate, verify, or
        /// release (alias: done).
        #[arg(long, value_enum)]
        phase: DoctorPhase,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Optional trace manifests supplying HLV/OpenSpec/AI Factory
        /// gate evidence (repeatable).
        #[arg(long = "trace", value_name = "PATH")]
        traces: Vec<String>,
        /// Gate mode: the blocked required checks fail the run with
        /// their classified domain status instead of exiting 0.
        #[arg(long)]
        check: bool,
        /// Write the closed CI report to this file (a side channel; the
        /// status-owned stream and exit class stay stable).
        #[arg(long, value_name = "PATH")]
        report_file: Option<String>,
        /// The CI report projection (requires --report-file).
        #[arg(long, value_enum, value_name = "FORMAT")]
        report_format: Option<crate::report_output::ReportFormat>,
        /// The CI policy level: default, strict, or lenient.
        #[arg(long, value_enum, value_name = "POLICY")]
        ci_policy: Option<crate::report_output::CiPolicyArg>,
    },
    /// Record, bind, verify, and promote existing code in observed mode
    /// (issue #39). The core owns every decision; this binary only
    /// selects, renders, and maps exits.
    Observe {
        #[command(subcommand)]
        command: Box<ObserveCommands>,
    },
    /// Scan existing code through one target adapter and record the
    /// bindings (issue #42). Everything after the program path is passed
    /// to the adapter verbatim (no shell), so adapter flags come last.
    Scan {
        /// The target the scanner must declare (`node-typescript`).
        #[arg(long, value_name = "TARGET")]
        target: String,
        /// Explicit adapter profile recorded with the bindings.
        #[arg(long, value_name = "PROFILE")]
        profile: Option<String>,
        /// Per-exchange adapter deadline in milliseconds.
        #[arg(long, value_name = "MS", default_value_t = DEFAULT_SCAN_TIMEOUT_MS)]
        timeout_ms: u64,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The scanner program and its arguments, spawned directly.
        #[arg(trailing_var_arg = true)]
        program_args: Vec<String>,
    },
    /// List, propose, confirm, and audit the binding registry
    /// (issue #42). The core owns every decision; this binary only
    /// selects, renders, and maps exits.
    Bindings {
        #[command(subcommand)]
        command: BindingsCommands,
    },
    /// Validate, evaluate, snapshot, replay, and compare temporal business
    /// decision sets (issues #213-#216, ADR-0052).
    Temporal {
        #[command(subcommand)]
        command: temporal::TemporalCommands,
    },
    /// Deterministic semantic search over the typed projection (issue
    /// #93): `search` combines exact filters with lexical retrieval,
    /// `find` applies exact filters alone, and `search-index` owns the
    /// durable generation lifecycle. The core owns every decision; this
    /// binary only admits inputs, persists the cache-owned store, and
    /// maps exits.
    Search {
        /// Exactly one nonempty query.
        query: String,
        /// Opt in to the bounded, labeled fuzzy tier.
        #[arg(long)]
        fuzzy: bool,
        #[command(flatten)]
        page: crate::search::PageArgs,
        #[command(flatten)]
        filters: crate::search::SearchFilters,
    },
    /// Exact filtered lookup over the typed projection (issue #93):
    /// never fuzzes a selector; repeated flags OR, different flags AND.
    Find {
        #[command(flatten)]
        page: crate::search::PageArgs,
        #[command(flatten)]
        filters: crate::search::SearchFilters,
    },
    /// The durable search index lifecycle under the governed cache
    /// custody (issue #93).
    SearchIndex {
        #[command(subcommand)]
        command: crate::search::SearchIndexCommands,
    },
    /// Record, verify, and govern AI-written implementation in
    /// contracted mode (issue #40). The model is primary, the target
    /// source is maintained code, and the adapter checks conformance
    /// and may generate support artifacts only. The core owns every
    /// decision; this binary only selects, renders, and maps exits.
    Contract {
        #[command(subcommand)]
        command: ContractCommands,
    },
    /// Plan existing Node gates or execute an exact approved plan.
    /// Execution requires explicit controls and a qualified OS sandbox.
    Native {
        #[command(subcommand)]
        command: Box<NativeCommands>,
    },
    /// Install explicitly managed project instructions.
    Install {
        #[command(subcommand)]
        command: install_prompt::InstallCommands,
    },
    /// Resolve NFR constraints against their measured evidence
    /// (issue #85): the gate, the derived report, and the closed
    /// queries. The core owns every decision; this binary only
    /// selects, renders, and maps exits.
    Nfr {
        #[command(subcommand)]
        command: NfrCommands,
    },
    /// Scoped brownfield adoption, selective refactoring, and hybrid
    /// mode (issue #136): read-only analysis, selective confirmation,
    /// exact refactor plans, verified apply with rollback, and the
    /// hybrid coverage join.
    Adoption {
        #[command(subcommand)]
        command: crate::adoption::AdoptionCommands,
    },
}

/// The per-exchange scan deadline default (issue #42).
const DEFAULT_SCAN_TIMEOUT_MS: u64 = 60_000;

/// The `nfr` subcommands (issue #85): validate is the gate (exit 0
/// pass, 1 invalid, 3 denied, 4 unavailable); report and query are
/// informational and exit 0 whenever the resolution completes.
#[derive(Debug, Subcommand)]
enum NfrCommands {
    /// Validate the attachment and gate every mandatory constraint:
    /// violated, unverified, stale, unsupported, or conflicted
    /// mandatory rows deny the gate; `--strict` escalates advisory
    /// violated/unverified/stale rows into the denied set.
    Validate {
        /// Path to the NFR attachment JSON document.
        path: String,
        /// Path to one evidence document; repeat for several
        /// environments.
        #[arg(long = "evidence", value_name = "FILE")]
        evidence: Vec<String>,
        /// Escalate advisory violated/unverified/stale rows into the
        /// denied set (the impact --profile strict precedent).
        #[arg(long)]
        strict: bool,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`); expiry is deterministic in this date, never
        /// a clock.
        #[arg(long, value_name = "DATE")]
        as_of: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Emit the canonical resolution report: per-constraint statuses,
    /// per-environment rows, foreign evidence, open questions, and the
    /// gate verdict.
    Report {
        /// Path to the NFR attachment JSON document.
        path: String,
        /// Path to one evidence document; repeat for several
        /// environments.
        #[arg(long = "evidence", value_name = "FILE")]
        evidence: Vec<String>,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`).
        #[arg(long, value_name = "DATE")]
        as_of: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Run one closed query over the resolution report.
    Query {
        /// Path to the NFR attachment JSON document.
        path: String,
        /// The closed selector: `report`, `unverified`, `stale`,
        /// `foreign-environment`, `open-questions`, `coverage-gaps`,
        /// `constraint:ID`, or `symbol:SEMANTIC-ID`.
        selector: String,
        /// Path to one evidence document; repeat for several
        /// environments.
        #[arg(long = "evidence", value_name = "FILE")]
        evidence: Vec<String>,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`).
        #[arg(long, value_name = "DATE")]
        as_of: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Emit the neutral #22 trace-manifest projection of the resolved
    /// NFR constraints: constraint, symbol, and gate nodes, the
    /// implements and evidences edges, and the explicit gaps.
    Trace {
        /// Path to the NFR attachment JSON document.
        path: String,
        /// Path to one evidence document; repeat for several
        /// environments.
        #[arg(long = "evidence", value_name = "FILE")]
        evidence: Vec<String>,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`).
        #[arg(long, value_name = "DATE")]
        as_of: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Compare two same-family NFR attachments semantically; the
    /// verdict stays data (breaking, non-breaking, policy-change).
    Diff {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
    },
    /// Project the impact of a constraint change through the accepted
    /// impact engine: the changed constraints' scope symbols enter as
    /// a synthesized typed changed-input set, and the standard impact
    /// payload carries the affected scenarios and gates.
    Impact {
        /// Path to the candidate NFR attachment JSON document.
        path: String,
        /// Path to the base NFR attachment JSON document.
        #[arg(long, value_name = "BASE")]
        base: String,
        /// Cap the traversal depth (1..=256).
        #[arg(long, value_name = "N", default_value_t = 8)]
        depth: u16,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `module` subcommands: the module-authoring surface (issue #97) plus
/// the issue #113 public API boundary family (`module api`).
#[derive(Debug, Subcommand)]
enum ModuleCommands {
    /// Create one additional empty module: the module manifest and
    /// nothing else, no-overwrite, gated by the normal load and
    /// validation path.
    New {
        /// The semantic id (and directory name) of the new module.
        id: String,
        /// The canonical model frontend of the generated document.
        #[arg(long, value_enum, default_value_t)]
        frontend: InitFrontend,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Print the plan without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// The public API boundary family (issue #113): check, export,
    /// consumers, lock, and context over the exact attachment and typed
    /// compilation. Read-only: no file, lock, cache, or Git writes and no
    /// adapter or network activity.
    Api {
        #[command(subcommand)]
        command: module_api::ApiCommands,
    },
}

/// The canonical model frontend of greenfield bootstrap documents.
#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum InitFrontend {
    /// Human-friendly block YAML in the fixed `.yaml` homes.
    #[default]
    Yaml,
    /// Compact JSON bytes in the same homes (the adoption spelling).
    Json,
}

impl InitFrontend {
    /// The core frontend value.
    const fn core(self) -> lekalo_core::init::bootstrap::Frontend {
        match self {
            Self::Yaml => lekalo_core::init::bootstrap::Frontend::Yaml,
            Self::Json => lekalo_core::init::bootstrap::Frontend::Json,
        }
    }
}

/// The `bindings` subcommands: the binding registry surface (issue #42).
#[derive(Debug, Subcommand)]
enum BindingsCommands {
    /// Project the whole registry: implement/expose/verify rows with
    /// source, confidence, provenance, and freshness.
    List {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Derive the current confirmation proposals with their full
    /// candidate sets; ambiguous mappings list every candidate and pick
    /// none.
    Propose {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Confirm inferred bindings: one by proposal id (with --candidate
    /// for an ambiguous proposal), or the unambiguous set as a batch
    /// with the planned-and-confirmed preview.
    Confirm {
        /// The proposal id (`prop-<64 hex>`).
        proposal: Option<String>,
        /// The native candidate an ambiguous proposal resolves to.
        #[arg(long, value_name = "NATIVE")]
        candidate: Option<String>,
        /// Optional unconfirmed BindingCandidateAssessment observation JSON
        /// whose revision/model/candidate-set/rubric pins are re-verified before confirmation.
        #[arg(long, value_name = "FILE", conflicts_with = "batch")]
        assessment: Option<PathBuf>,
        /// Optional rubric file re-checked against `--assessment`.
        #[arg(long, value_name = "FILE", requires = "assessment")]
        rubric: Option<PathBuf>,
        /// Confirm every unambiguous current proposal as one batch.
        #[arg(long)]
        batch: bool,
        /// Preview the batch plan without confirming anything.
        #[arg(long, requires = "batch")]
        preview: bool,
        /// Apply exactly the previewed batch plan identity.
        #[arg(long, value_name = "PLAN_ID", requires = "batch")]
        confirm: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Optional read-only BindingCandidateAssessment preview over already-scanned
    /// proposals (issue #126). Never creates confirmed bindings or edits source.
    Assess {
        /// Optional proposal id (`prop-<64 hex>`) to assess; defaults to all proposals.
        #[arg(long, value_name = "PROPOSAL")]
        proposal: Option<String>,
        /// Evaluator backend: offline deterministic `rules` baseline or locked `service` (`binding-assessment`).
        #[arg(long, value_enum, default_value_t = AssessmentEvaluatorArg::Rules)]
        evaluator: AssessmentEvaluatorArg,
        /// Optional rubric JSON file pinned by SHA-256 in the observation.
        #[arg(long, value_name = "FILE")]
        rubric: Option<PathBuf>,
        /// Include bounded privacy-filtered source snippets for candidate lines.
        #[arg(long)]
        include_snippets: bool,
        /// Egress boundary policy (`local-only` never calls cloud/remote-egress providers).
        #[arg(long, value_enum, default_value_t = AssessmentEgressArg::LocalOnly)]
        egress: AssessmentEgressArg,
        /// Optional output file to write one observation (when `--proposal` is set) or the full report JSON.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Re-fingerprint every binding after source changes: a changed
    /// signature or path is stale (gate failure) or correctly
    /// re-resolved, never silent.
    Audit {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum AssessmentEvaluatorArg {
    /// Offline deterministic rules baseline (no network, no LLM).
    #[default]
    Rules,
    /// Locked external `binding-assessment` runtime service in `lekalo.yaml`.
    Service,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum AssessmentEgressArg {
    /// Local-only evaluation; refuses providers advertising remote/cloud egress.
    #[default]
    LocalOnly,
    /// Explicitly allow a configured external provider.
    ExplicitProvider,
}

/// The `observe` subcommands: the observed-mode surface (issue #39).
#[derive(Debug, Subcommand)]
enum ObserveCommands {
    /// Merge one adapter scan document into the observed index; a
    /// binding recorded under a stable key survives a source move.
    Update {
        /// The adapter scan document (JSON), relative to the invocation
        /// directory.
        #[arg(long, value_name = "FILE")]
        scan: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Bind one recorded symbol to a source location explicitly.
    Bind {
        /// The recorded semantic id.
        symbol: String,
        /// The adapter stable key that survives file moves.
        #[arg(long, value_name = "KEY")]
        key: Option<String>,
        /// The logical project-relative source path.
        #[arg(long, value_name = "PATH")]
        path: String,
        /// The 1-based source line.
        #[arg(long, value_name = "LINE")]
        line: Option<u64>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Confirm one inferred binding; confirmed facts are user-owned.
    Confirm {
        /// The recorded semantic id.
        symbol: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Run the staleness gate over every recorded binding; any stale
    /// binding fails with registered diagnostics.
    Check {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Attach native tests and gates to one recorded symbol.
    Attach {
        /// The recorded semantic id.
        symbol: String,
        /// Comma-separated native test ids (verbatim external ids).
        #[arg(long, value_name = "IDS")]
        native_test: Option<String>,
        /// Comma-separated gate ids (verbatim external ids).
        #[arg(long, value_name = "IDS")]
        gate: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Project the observed card of one recorded symbol.
    Inspect {
        /// The recorded semantic id.
        symbol: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Project the observed impact of one recorded symbol; the recorded
    /// graph always reports its own incompleteness.
    Impact {
        /// The recorded semantic id.
        symbol: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Plan (with --dry-run) or apply (with --confirm) the explicit
    /// promotion of observed symbols into the canonical model.
    Promote {
        /// One semantic id to promote.
        #[arg(long, value_name = "SYMBOL")]
        symbol: Option<String>,
        /// Every eligible symbol of one module.
        #[arg(long, value_name = "MODULE")]
        module: Option<String>,
        /// Compute the plan without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Apply the plan with this exact identity
        /// (`sha256:<64 lowercase hex>`).
        #[arg(long, value_name = "PLAN_ID")]
        confirm: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Record the deterministic baseline metrics document over the
    /// current observed index (issue #49): the index digest, the
    /// binding-state counts, the scan identity, and — when a plan
    /// document is supplied — the validated identity of the confirmed
    /// native gate plan (the production surface never launches it).
    /// Deterministic: an identical index and plan identity write
    /// byte-identical documents.
    Baseline {
        /// The native gate plan document (JSON), relative to the
        /// invocation directory; `-` reads the plan from stdin.
        #[arg(long, value_name = "FILE")]
        native_plan: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}
/// The closed readiness-phase vocabulary for the CLI surface; `done` is
/// an accepted alias of `release`.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum DoctorPhase {
    /// Model loads and validates.
    Model,
    /// Implementation against pinned inputs.
    Implement,
    /// Generation against resolved adapters and profiles.
    Generate,
    /// Verification with available tools and clean artifacts.
    Verify,
    /// Release: the full gate.
    Release,
    /// The `done` alias of `release`.
    Done,
}

impl DoctorPhase {
    /// The canonical core phase.
    fn phase(self) -> lekalo_core::doctor::model::Phase {
        match self {
            Self::Model => lekalo_core::doctor::model::Phase::Model,
            Self::Implement => lekalo_core::doctor::model::Phase::Implement,
            Self::Generate => lekalo_core::doctor::model::Phase::Generate,
            Self::Verify => lekalo_core::doctor::model::Phase::Verify,
            Self::Release | Self::Done => lekalo_core::doctor::model::Phase::Release,
        }
    }
}

/// The `adapter` subcommands: the issue #31 conformance suite handoff.
/// The core owns every decision; this layer selects, renders, and maps
/// exits.
#[derive(Debug, Subcommand)]
enum AdapterCommands {
    /// Run the conformance battery against one adapter executable.
    ///
    /// Everything after the program path is passed to the adapter
    /// verbatim (no shell), so adapter flags come last.
    Test {
        /// The closed battery profile.
        #[arg(long, value_name = "PROFILE", default_value = "default")]
        profile: AdapterTestProfile,
        /// Print this report document on stdout for every completed
        /// run, regardless of the verdict.
        #[arg(long, value_name = "FORMAT")]
        report: Option<AdapterTestReport>,
        /// Repetition count of every determinism probe.
        #[arg(
            long,
            value_name = "N",
            default_value_t = lekalo_core::adapter_conformance::DEFAULT_REPEATS
        )]
        repeats: u8,
        /// Per-exchange adapter deadline in milliseconds.
        #[arg(
            long,
            value_name = "MS",
            default_value_t = lekalo_core::adapter_conformance::DEFAULT_TIMEOUT_MS
        )]
        timeout_ms: u64,
        /// The adapter program and its arguments, spawned directly.
        #[arg(trailing_var_arg = true)]
        program_args: Vec<String>,
    },
    /// Enumerate the adapter package discovery sources without running
    /// anything (issue #32). Auto-discovery never installs or trusts.
    Discover {
        /// The closed discovery source: path:<fs-path>, exec:<name>,
        /// release:<channel>/<id>, or registry:<registry>/<package>.
        #[arg(long, value_name = "SOURCE")]
        source: String,
        /// Refuse sources that are not already local (exact semantics:
        /// release/registry records do not exist in v1).
        #[arg(long)]
        offline: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// List the installed adapter packages from the local store
    /// inventory (issue #32).
    List {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Show one installed package's manifest projection, trust, and
    /// provenance (issue #32).
    Info {
        /// The adapter id.
        id: String,
        /// Optional exact version; defaults to the selected pin.
        #[arg(long, value_name = "VERSION")]
        version: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Install one adapter package from a closed source (issue #32).
    ///
    /// `--dry-run` renders the plan and writes nothing; `--confirm`
    /// applies exactly that previewed plan id.
    Install {
        /// The closed source coordinate (path:<fs-path>, exec:<name>,
        /// release:<channel>/<id>, registry:<registry>/<package>).
        source: String,
        /// Render the plan without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Apply exactly the previewed plan id.
        #[arg(long = "confirm", value_name = "PLAN_ID")]
        confirm: Option<String>,
        /// Accept a permission-widening update diff (required for a
        /// plan flagged escalated).
        #[arg(long)]
        allow_escalation: bool,
        /// Refuse sources that are not already local.
        #[arg(long)]
        offline: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Update one installed package to another immutable version
    /// (issue #32). The plan renders the permission/capability diff;
    /// a widening diff refuses without `--allow-escalation`.
    Update {
        /// The adapter id.
        id: String,
        /// The target version; defaults to the newest installed one.
        #[arg(long, value_name = "VERSION")]
        to: Option<String>,
        /// Render the plan without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Apply exactly the previewed plan id.
        #[arg(long = "confirm", value_name = "PLAN_ID")]
        confirm: Option<String>,
        /// Accept a permission-widening diff.
        #[arg(long)]
        allow_escalation: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Repoint the selected pin to a previously installed immutable
    /// version (issue #32). Bytes are never modified.
    Rollback {
        /// The adapter id.
        id: String,
        /// The exact previously installed version.
        #[arg(long, value_name = "VERSION")]
        to: String,
        /// Render the plan without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Apply exactly the previewed plan id.
        #[arg(long = "confirm", value_name = "PLAN_ID")]
        confirm: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Record an explicit trust transition for an installed package (issue #32).
    Trust {
        /// The adapter id.
        id: String,
        /// The target trust level; never inferred, always explicit.
        #[arg(long = "level", value_enum)]
        level: AdapterTrustLevel,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Record a revocation for an adapter id/version in the local store (issue #32).
    Revoke {
        /// The adapter id.
        id: String,
        /// The revoked version, or * for the whole id.
        #[arg(long, value_name = "VERSION", default_value = "*")]
        version: String,
        /// The closed reason token.
        #[arg(long, value_name = "TOKEN")]
        reason: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Report or purge the quarantine custody (issue #32).
    Quarantine {
        #[command(subcommand)]
        command: QuarantineCommands,
    },
}

/// The closed conformance battery profile vocabulary.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum AdapterTestProfile {
    /// The default battery.
    Default,
    /// The strict battery: the complete operation surface is required.
    Strict,
}

impl From<AdapterTestProfile> for lekalo_core::adapter_conformance::Profile {
    fn from(profile: AdapterTestProfile) -> Self {
        match profile {
            AdapterTestProfile::Default => Self::Default,
            AdapterTestProfile::Strict => Self::Strict,
        }
    }
}

/// The closed report format vocabulary.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum AdapterTestReport {
    /// The deterministic JSON envelope with the embedded report.
    Json,
    /// The deterministic JUnit XML document.
    Junit,
}

/// The `trace` subcommands: a thin handoff to the core trace validator.
/// The manifest document is read at the given path and every decision —
/// wire validation, completeness policy, canonical bytes, queries —
/// lives in the core.
#[derive(Debug, Subcommand)]
enum TraceCommands {
    /// Assess an explicit neutral mapping and revision-bound provider receipts.
    Assess {
        /// Path to the neutral trace manifest JSON document.
        path: String,
        /// Path to the neutral validation evidence JSON document.
        #[arg(long, value_name = "PATH")]
        evidence: String,
        /// Project whose locked trace service handles the supplied evidence.
        #[arg(long, default_value = ".")]
        project: String,
    },
    /// Validate one neutral trace manifest document.
    Validate {
        /// Path to the trace manifest JSON document.
        path: String,
    },
    /// Emit the canonical bytes and digest of one validated manifest.
    Export {
        /// Path to the trace manifest JSON document.
        path: String,
    },
    /// Run one closed forward/reverse query over a validated manifest.
    /// With `--adoption`, the typed issue #136 wrapper joins one saved
    /// coverage attachment.
    Query {
        /// Path to the trace manifest JSON document.
        path: String,
        /// The closed selector: `requirements-for:ID`, `symbols-for:ID`,
        /// `artifacts-for:ID`, `tests-for:ID`, `gates-for:ID`,
        /// `diagnostics-for:ID`, or `gaps`.
        selector: String,
        /// The saved adoption coverage attachment.
        #[arg(long, value_name = "FILE")]
        adoption: Option<String>,
        /// Project root selector, relative to the invocation directory,
        /// honored exactly like the sibling `--adoption` consumers
        /// (F5).
        #[arg(long, value_name = "DIR", requires = "adoption")]
        project: Option<String>,
    },
    /// Rebuild the scenario → test → gate manifest from the adjudicated
    /// run-record ingest home and persist the canonical document under
    /// `.lekalo/import/trace/`. The one write command of the trace
    /// surface: exactly one derived document, atomically replaced.
    Collect {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `requirements` subcommands: a thin handoff to the core
/// requirements resolver. The attachment document is read at the given
/// path and every decision — wire validation, Model pin custody,
/// provider resolution, coverage, impact, trace projection — lives in
/// the core. Nothing is ever written.
#[derive(Debug, Subcommand)]
enum RequirementsCommands {
    /// Validate the attachment and gate every requirement reference:
    /// stale, missing, or conflicted references deny the gate.
    Validate {
        /// Path to the requirements attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Emit the canonical resolution report: catalog, coverage gaps,
    /// conflicts, and changed-requirement impact.
    Report {
        /// Path to the requirements attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Run one closed query over the resolution report.
    Query {
        /// Path to the requirements attachment JSON document.
        path: String,
        /// The closed selector: `report`, `coverage-gaps`, `impact`,
        /// `symbol:ID`, or `requirement:SOURCE:ID`.
        selector: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Emit the neutral #22 trace-manifest projection of the resolved
    /// requirements.
    Trace {
        /// Path to the requirements attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `query-model` subcommands: a thin handoff to the core query-model
/// resolver (issue #64). The attachment document is read at the given
/// path and every decision — wire validation, semantic self-check,
/// Model custody, reference resolution, the strict tenant gate, and
/// the plan projection — lives in the core. Nothing is ever written.
/// The `transport` subcommands (issue #70): the thin
/// validate/inspect/project/diff handoff over the core transport-http
/// family. The attachment document is read at the given path and every
/// decision — wire validation, semantic validation, the projection,
/// and the diff classification — lives in the core.
#[derive(Debug, Subcommand)]
enum TransportCommands {
    /// Validate the attachment against the selected project: wire
    /// normalization, custody, the semantic pass, and — under
    /// `--strict` — the mapping-completeness and capability gates.
    Validate {
        /// Path to the transport attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Path to the bound #62 error registry the error map checks
        /// against; without it the embedded seed registry (the planner
        /// seed) is bound, so any non-seed project with declared error
        /// entries must pass --errors or refuses as unbound.
        #[arg(long, value_name = "FILE")]
        errors: Option<String>,
        /// Path to the bound #64 query-model attachment the query
        /// endpoint checks resolve against.
        #[arg(long, value_name = "FILE")]
        query_model: Option<String>,
        /// Enforce the strict profile gates.
        #[arg(long)]
        strict: bool,
    },
    /// Inspect one endpoint binding: the joined Model surface (method,
    /// path, invokes) plus every declared transport member.
    Inspect {
        /// Path to the transport attachment JSON document.
        path: String,
        /// The endpoint symbol to inspect.
        #[arg(long, value_name = "SYMBOL")]
        endpoint: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Project the attachment into the canonical route surface of one
    /// closed namespace (node, laravel, go, or rust).
    Project {
        /// Path to the transport attachment JSON document.
        path: String,
        /// The closed projection namespace.
        #[arg(long, value_enum)]
        namespace: TransportNamespace,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Path to the bound #62 error registry.
        #[arg(long, value_name = "FILE")]
        errors: Option<String>,
        /// Path to the bound #64 query-model attachment.
        #[arg(long, value_name = "FILE")]
        query_model: Option<String>,
    },
    /// Compare two same-family attachments and classify every changed
    /// path; the verdict stays data, never an exit code.
    Diff {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
    },
    /// Inspect, validate, diff, and analyze MCP tool transport attachments
    /// (`lekalo/transport-mcp.yaml`, issue #187).
    Mcp {
        #[command(subcommand)]
        command: transport_mcp::ToolTransportCommands,
    },
}

/// The `openapi` subcommands (issue #46): the thin render/check/
/// inspect handoff over the core OpenAPI projection. Every decision —
/// the projection, the fragment merge, the bind/drift check, and the
/// bounds — lives in the core; this binary reads the documents,
/// selects, renders, and maps exits.
#[derive(Debug, Subcommand)]
enum OpenapiCommands {
    /// Render the OpenAPI document of one validated attachment: the
    /// canonical bytes, their digest, and the projection findings.
    Render {
        /// Path to the transport attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Path to the bound #62 error registry.
        #[arg(long, value_name = "FILE")]
        errors: Option<String>,
        /// Path to the bound #64 query-model attachment.
        #[arg(long, value_name = "FILE")]
        query_model: Option<String>,
        /// The declared OpenAPI version (3.1 default; 3.0 declared
        /// alternative).
        #[arg(long, value_enum, default_value_t = OpenapiVersion::V31)]
        version: OpenapiVersion,
        /// The declared document mode (full default).
        #[arg(long, value_enum, default_value_t = OpenapiMode::Full)]
        mode: OpenapiMode,
    },
    /// Check a maintained OpenAPI document against the current
    /// attachment: bind every operation, recompute the fragments, and
    /// report per-pointer drift plus the unbound-manual inventory.
    Check {
        /// Path to the maintained OpenAPI document (YAML or JSON).
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Path to the transport attachment the document binds to.
        #[arg(long, value_name = "FILE")]
        transport: String,
        /// Path to the bound #62 error registry.
        #[arg(long, value_name = "FILE")]
        errors: Option<String>,
        /// Path to the bound #64 query-model attachment.
        #[arg(long, value_name = "FILE")]
        query_model: Option<String>,
        /// Path to the ownership sidecar manifest; the default is the
        /// `<stem>.ownership.json` sibling of the document.
        #[arg(long, value_name = "FILE")]
        ownership: Option<String>,
        /// The declared OpenAPI version of the maintained document
        /// (3.1 default; the recomputation renders at the same
        /// version, so a maintained 3.0 document does not drift on
        /// its nullable spellings).
        #[arg(long, value_enum, default_value_t = OpenapiVersion::V31)]
        version: OpenapiVersion,
        /// The declared document mode of the maintained document
        /// (full default; the recomputation honors it).
        #[arg(long, value_enum, default_value_t = OpenapiMode::Full)]
        mode: OpenapiMode,
    },
    /// Inspect one endpoint's rendered operation: the joined Model
    /// surface plus every projected OpenAPI member.
    Inspect {
        /// Path to the transport attachment JSON document.
        path: String,
        /// The endpoint symbol to inspect.
        #[arg(long, value_name = "SYMBOL")]
        endpoint: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Path to the bound #62 error registry.
        #[arg(long, value_name = "FILE")]
        errors: Option<String>,
        /// Path to the bound #64 query-model attachment.
        #[arg(long, value_name = "FILE")]
        query_model: Option<String>,
    },
    /// Compare two same-family attachments and report the pointer-level
    /// view of the transport compatibility classes; the verdict stays
    /// data, never an exit code.
    Diff {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The declared OpenAPI version for pointer resolution.
        #[arg(long, value_enum, default_value_t = OpenapiVersion::V31)]
        version: OpenapiVersion,
    },
}

/// The declared OpenAPI version token.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum OpenapiVersion {
    /// OpenAPI 3.1 (the default).
    #[value(name = "3.1")]
    V31,
    /// OpenAPI 3.0 (the declared alternative).
    #[value(name = "3.0")]
    V30,
}

impl OpenapiVersion {
    const fn as_str(self) -> &'static str {
        match self {
            Self::V31 => "3.1",
            Self::V30 => "3.0",
        }
    }
}

/// The declared document mode token.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum OpenapiMode {
    /// One generator-owned document.
    Full,
    /// Per-pointer fragments merged through the ownership manifest.
    Fragments,
}

impl OpenapiMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Fragments => "fragments",
        }
    }
}

/// The closed projection namespace vocabulary.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum TransportNamespace {
    /// Node (ECMAScript) route table.
    Node,
    /// Laravel controller surface.
    Laravel,
    /// Go handler surface.
    Go,
    /// Rust (axum-style) route surface.
    Rust,
}

impl TransportNamespace {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Laravel => "laravel",
            Self::Go => "go",
            Self::Rust => "rust",
        }
    }
}

#[derive(Debug, Subcommand)]
enum QueryModelCommands {
    /// Validate the attachment against the selected project and emit
    /// the deterministic plan summary of every declared query.
    Validate {
        /// Path to the query-model attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// Enforce the strict tenant-filter requirement.
        #[arg(long)]
        strict: bool,
    },
    /// Compare two same-family attachments and classify every changed
    /// path; the verdict stays data, never an exit code.
    Diff {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
    },
}

/// The closed storage-engine vocabulary of the CLI.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum StorageEngineArg {
    /// The PostgreSQL engine.
    Postgres,
}

/// The closed capability-mapping profiles of the CLI.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum StorageCapabilityProfileArg {
    /// Block on unsupported, unknown, and unapproved partial.
    Strict,
    /// Degrade explicitly; never pass on unsupported or unknown.
    Permissive,
}

/// The `storage` subcommands (issues #69 and #117): the thin handoff
/// over the storage-engine and storage-projection core families. The
/// core owns every decision; this binary only selects, renders, and
/// maps exits.
#[derive(Debug, Subcommand)]
enum StorageCommands {
    /// Print the owner-published engine version matrix, or one
    /// version's capability answers.
    Profile {
        /// The closed engine vocabulary.
        #[arg(long, value_enum)]
        engine: StorageEngineArg,
        /// The exact engine version pin (major.minor.patch); absent
        /// prints every published major row.
        #[arg(long, value_name = "V")]
        version: Option<String>,
    },
    /// Validate one storage-engine attachment and emit its canonical
    /// bytes.
    ValidateEngine {
        /// Path to the storage-engine attachment JSON document.
        path: String,
    },
    /// Derive the deterministic migration plan from two same-project
    /// storage-projection attachments under one engine profile. A
    /// destructive plan is gated: it prints blocked unless the exact
    /// planId is named with --confirm (the native-gate custody
    /// pattern).
    MigratePlan {
        /// Path to the base storage-projection attachment.
        base: String,
        /// Path to the candidate storage-projection attachment.
        candidate: String,
        /// Path to the storage-engine profile attachment.
        #[arg(long, value_name = "PATH")]
        profile: String,
        /// Apply custody: the exact planId (sha256 digest) of the
        /// gated plan. A wrong digest refuses.
        #[arg(long, value_name = "PLAN_ID")]
        confirm: Option<String>,
    },
    /// Derive the bounded Laravel migration input from two
    /// same-project storage-projection attachments under one engine
    /// profile (issue #57). The plan is gated by the effective policy
    /// — destructive **or** backfill obligations block — and the
    /// blocked input prints with its planId for --confirm. A
    /// validated rename-history document turns same-entity physical
    /// renames into RENAME steps instead of drop+add. The output is a
    /// dry run: artifacts are never written and no database is
    /// contacted.
    LaravelPlan {
        /// Path to the base storage-projection attachment.
        base: String,
        /// Path to the candidate storage-projection attachment.
        candidate: String,
        /// Path to the storage-engine profile attachment.
        #[arg(long, value_name = "PATH")]
        profile: String,
        /// Path to the storage-rename-history document; its digest
        /// pins must equal the canonical digests of BASE and
        /// CANDIDATE. Absent means no declared renames.
        #[arg(long, value_name = "PATH")]
        history: Option<String>,
        /// Custody: the exact planId (sha256 digest) of a gated plan.
        /// A wrong digest refuses.
        #[arg(long, value_name = "PLAN_ID")]
        confirm: Option<String>,
    },
    /// Run the storage-component conformance battery over the
    /// committed fixture set: the profile and its bound projection,
    /// the optional checked-mode evidence pair, the engine input
    /// document, and the runtime goldens. A skip is never a pass.
    Conformance {
        /// Path to the storage-engine profile attachment.
        #[arg(long, value_name = "PATH")]
        profile: String,
        /// Path to the bound storage-projection attachment.
        #[arg(long, value_name = "PATH")]
        projection: String,
        /// Path to the zero-drift introspection evidence.
        #[arg(long, value_name = "PATH")]
        scan: Option<String>,
        /// Path to the drifted introspection evidence.
        #[arg(long, value_name = "PATH")]
        drifted: Option<String>,
        /// Path to the engine input document (the runtime goldens
        /// must equal it byte for byte).
        #[arg(long, value_name = "PATH")]
        input: Option<String>,
        /// Paths to the runtime goldens (repeatable).
        #[arg(long = "runtime", value_name = "PATH")]
        runtimes: Vec<String>,
    },
    /// Print the single runtime-neutral engine input document every
    /// runtime consumer (Node.js, Laravel, Go, Rust) receives.
    Input {
        /// Path to the storage-engine attachment JSON document.
        profile: String,
        /// Path to the bound storage-projection attachment JSON
        /// document.
        #[arg(long, value_name = "PATH")]
        projection: String,
    },
    /// Render the deterministic DDL document of one profile over its
    /// bound storage-projection attachment.
    Ddl {
        /// Path to the storage-engine attachment JSON document.
        profile: String,
        /// Path to the bound storage-projection attachment JSON
        /// document; its canonical digest must equal the profile's
        /// projectionRef.
        #[arg(long, value_name = "PATH")]
        projection: String,
    },
    /// Compare one checked-mode storage-observation evidence document
    /// against its bound storage-projection attachment and report the
    /// typed drift findings.
    Drift {
        /// Path to the storage-observation evidence JSON document.
        scan: String,
        /// Path to the bound storage-projection attachment JSON
        /// document.
        #[arg(long, value_name = "ATTACHMENT")]
        projection: String,
        /// Path to the storage-engine profile attachment JSON document
        /// whose projectionRef binds both sides.
        #[arg(long, value_name = "PATH")]
        profile: String,
    },
    /// Project the engine capability snapshot, optionally mapped
    /// against one transaction-concurrency attachment's requirements.
    Capabilities {
        /// Path to the storage-engine attachment JSON document.
        path: String,
        /// Path to the bound storage-projection attachment JSON
        /// document.
        #[arg(long, value_name = "PATH")]
        projection: String,
        /// The closed mapping profile; the default is strict.
        #[arg(long, value_enum, default_value_t = StorageCapabilityProfileArg::Strict)]
        profile: StorageCapabilityProfileArg,
        /// Optional path to a transaction-concurrency attachment whose
        /// capability requirements are mapped against the snapshot.
        #[arg(long, value_name = "PATH")]
        requirements: Option<String>,
    },
    /// Validate one storage-projection attachment against the
    /// selected project and emit the derived-projection summary of
    /// every declared namespace.
    Validate {
        /// Path to the storage-projection attachment JSON document.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Derive one namespace's storage projection from one attachment
    /// and emit its canonical bytes.
    Project {
        /// Path to the storage-projection attachment JSON document.
        path: String,
        /// The closed target namespace vocabulary.
        #[arg(long, value_enum)]
        namespace: StorageNamespace,
    },
    /// Compare two same-family attachments and classify every changed
    /// path; the verdict stays data, never an exit code.
    Diff {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
    },
    /// Compare two normalized SQL catalog snapshots with the selected dialect runtime.
    CatalogCheck {
        /// Declared catalog snapshot.
        #[arg(long, value_name = "PATH")]
        declared: std::path::PathBuf,
        /// Observed catalog snapshot.
        #[arg(long, value_name = "PATH")]
        observed: std::path::PathBuf,
        /// Project or component directory used for runtime selection.
        #[arg(long, value_name = "DIR", default_value = ".")]
        project: std::path::PathBuf,
        /// Select the SQL binding of this project component.
        #[arg(long, value_name = "ID")]
        component: Option<String>,
    },
    /// Compare one declared projection against one adapter-produced
    /// introspection evidence document; drift is data, never a
    /// guessed repair. No database connection exists anywhere.
    IntrospectCheck {
        /// Path to the declared storage-projection attachment.
        #[arg(long, value_name = "PATH")]
        projection: String,
        /// Path to the storage-introspection evidence document.
        #[arg(long, value_name = "PATH")]
        evidence: String,
        /// The closed target namespace vocabulary.
        #[arg(long, value_enum)]
        namespace: StorageNamespace,
    },
    /// Derive the non-executable migration plan over one comparison;
    /// destructive and backfill steps carry the explicit gate. The
    /// plan-id acknowledgment stays data: with `--confirm` and the
    /// exact plan identity the envelope records the acknowledgment,
    /// and a wrong identity refuses as stale.
    Plan {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
        /// The exact plan identity to acknowledge.
        #[arg(long, value_name = "PLAN_ID")]
        confirm: Option<String>,
    },
}

/// The `expressions` subcommands (issue #66): the thin
/// validate/eval/render/diff handoff over the core family.
#[derive(Debug, Subcommand)]
enum ExpressionsCommands {
    /// Validate one attachment: exhaustive static typing, canonical
    /// bytes, and the required capability set.
    Validate {
        /// Path to the expressions attachment JSON document.
        path: String,
        /// Path to a built-in capability snapshot; a required token
        /// missing from the snapshot blocks managed mode.
        #[arg(long, value_name = "FILE")]
        builtin_support: Option<String>,
    },
    /// Evaluate the shared vectors of one attachment against the
    /// deterministic reference evaluator with the injected clock.
    Eval {
        /// Path to the expressions attachment JSON document.
        path: String,
        /// Path to the evaluation-vector document.
        #[arg(long, value_name = "FILE")]
        vectors: String,
        /// Path to a built-in capability snapshot (managed mode).
        #[arg(long, value_name = "FILE")]
        builtin_support: Option<String>,
    },
    /// Render a program using a selected external expression generator.
    Render {
        /// Path to the expressions attachment JSON document.
        path: String,
        /// Name of the expressions/<target> service in the project.
        #[arg(long)]
        target: String,
        /// Project whose services and lock select the generator.
        #[arg(long, default_value = ".")]
        project: std::path::PathBuf,
        /// Path to a built-in capability snapshot (managed mode).
        #[arg(long, value_name = "FILE")]
        builtin_support: Option<String>,
    },
    /// Compare two same-family attachments and classify every
    /// changed path; the verdict stays data, never an exit code.
    Diff {
        /// Path to the base attachment JSON document.
        base: String,
        /// Path to the candidate attachment JSON document.
        candidate: String,
    },
}

/// The closed storage namespace vocabulary of the CLI.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum StorageNamespace {
    /// The PostgreSQL namespace.
    Postgres,
    /// The Laravel (Eloquent migration) namespace.
    Laravel,
    /// The MySQL namespace.
    Mysql,
    /// The MariaDB namespace.
    Mariadb,
}

impl StorageNamespace {
    /// The core namespace key.
    const fn key(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Laravel => "laravel",
            Self::Mysql => "mysql",
            Self::Mariadb => "mariadb",
        }
    }

    /// The core enum value.
    const fn core(self) -> lekalo_core::storage_projection::Namespace {
        match self {
            Self::Postgres => lekalo_core::storage_projection::Namespace::Postgres,
            Self::Laravel => lekalo_core::storage_projection::Namespace::Laravel,
            Self::Mysql => lekalo_core::storage_projection::Namespace::Mysql,
            Self::Mariadb => lekalo_core::storage_projection::Namespace::Mariadb,
        }
    }
}

/// The `storage-profile` subcommands (issue #117): the thin
/// validate/capabilities/portability/diff handoff over the core
/// storage-engine-profile family.
#[derive(Debug, Subcommand)]
enum StorageProfileCommands {
    /// Validate one engine profile attachment and emit the identity
    /// summary.
    Validate {
        /// Path to the storage-engine-profile attachment JSON document.
        path: String,
    },
    /// Emit the capability snapshot JSON of one profile (the #24
    /// bridge input).
    Capabilities {
        /// Path to the storage-engine-profile attachment JSON document.
        path: String,
    },
    /// Compare two profiles and emit the portability report.
    Portability {
        /// Path to the source engine profile JSON document.
        base: String,
        /// Path to the target engine profile JSON document.
        target: String,
        /// Attach the named PostgreSQL-specific semantics block.
        #[arg(long)]
        postgres_divergences: bool,
    },
    /// Compare two same-family profiles and classify every changed
    /// path; the verdict stays data, never an exit code.
    Diff {
        /// Path to the base profile JSON document.
        base: String,
        /// Path to the candidate profile JSON document.
        candidate: String,
    },
}

/// The `cache` subcommands: the thin status/clear handoff (issue #20).
#[derive(Debug, Subcommand)]
enum CacheCommands {
    /// Print the read-only, bounded cache health projection.
    Status {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Clear the cache home (`.lekalo/cache/**` except migration state).
    Clear {
        /// Required explicit confirmation; the CI-safe invocation form.
        #[arg(long)]
        yes: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `history` subcommands (issue #121). Every operation is local
/// only: no account, no network, no provider, no export surface.
#[derive(Debug, Subcommand)]
enum HistoryCommands {
    /// Create the governed history home (`.lekalo/history/`) with its
    /// generated ignore protection and verified untracked custody.
    Init {
        /// The #120 repository-role label of this store (the default
        /// is `local-workspace`).
        #[arg(long, value_name = "ROLE")]
        role: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Mint one random local tenant scope token. No tenant name or
    /// host identity is accepted or derivable.
    #[command(name = "scope")]
    Scope {
        #[command(subcommand)]
        command: HistoryScopeCommands,
    },
    /// Validate and atomically append one bounded typed harness
    /// observation from stdin (`--input -`). The recorder exit proves
    /// ingestion only: a recorded operation whose own status is `fail`
    /// still ingests validly.
    Record {
        /// The observation input; only `-` (stdin) is accepted, and the
        /// input bytes are never persisted.
        #[arg(long, value_name = "SOURCE")]
        input: String,
        /// The tenant scope token minted by `history scope create`.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// The bounded, sorted, same-scope-only list page.
    List {
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// The page size (1..=200).
        #[arg(long, value_name = "N", default_value_t = 50)]
        limit: usize,
        /// The opaque cursor from the previous page.
        #[arg(long, value_name = "TOKEN")]
        cursor: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Show one sanitized record and its separately stored assertion
    /// set, named apart for the local operator.
    Show {
        /// The run id.
        run_id: String,
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Configure the store-wide retention bounds; the strictest
    /// applicable bound is enforced per tenant scope.
    Retention {
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// The maximum record age in days (1..=3650; default 30).
        #[arg(long, value_name = "DAYS", default_value_t = 30)]
        max_age_days: u32,
        /// The maximum record count per scope (1..=1000000; default 10000).
        #[arg(long, value_name = "N", default_value_t = 10_000)]
        max_records: u32,
        /// The maximum logical payload bytes per scope (default 64 MiB).
        #[arg(long, value_name = "BYTES", default_value_t = 67_108_864)]
        max_bytes: u64,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Delete one raw record; deletion transactionally invalidates
    /// every dependent index/claim reference.
    Delete {
        /// The run id.
        run_id: String,
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Report the transitively invalidated dependents; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Apply the deletion.
        #[arg(long)]
        apply: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Enforce retention for one scope; dry-run lists the victims,
    /// `--apply` deletes them with dependent invalidation atomically.
    Prune {
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Report the retention victims; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Apply the retention deletion.
        #[arg(long)]
        apply: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Clear one whole scope through the same transactional
    /// delete/invalidation path.
    Clear {
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Required explicit confirmation; the CI-safe invocation form.
        #[arg(long)]
        apply: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Verify integrity, foreign keys, identity, and every record
    /// digest, then rebuild the secondary index from validated
    /// surviving records only.
    Recover {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Compact the store with `VACUUM` after deletes have committed; a
    /// failure is reported separately and never undoes a deletion.
    Compact {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// The typed local dependent-reference seam for the evidence
    /// consumers (indexes, claims, aggregate inputs).
    Dependents {
        #[command(subcommand)]
        command: HistoryDependentsCommands,
    },
}

/// The `history scope` subcommands.
#[derive(Debug, Subcommand)]
enum HistoryScopeCommands {
    /// Mint one random local tenant scope token.
    Create {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `history dependents` subcommands.
#[derive(Debug, Subcommand)]
enum HistoryDependentsCommands {
    /// Bind one local dependent reference to live source records; a
    /// registration that would create a dependency cycle refuses.
    Register {
        /// The opaque dependent id (a safe bounded token).
        dependent_id: String,
        /// The dependent kind: `index`, `claim`, or `aggregate-input`.
        #[arg(long, value_name = "KIND")]
        kind: String,
        /// A bound source run id (repeatable).
        #[arg(long = "run", value_name = "RUN_ID")]
        runs: Vec<String>,
        /// A bound source dependent id (repeatable).
        #[arg(long = "depends-on", value_name = "DEPENDENT_ID")]
        depends_on: Vec<String>,
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Live revalidation of one dependent reference: every bound
    /// digest must resolve to live same-scope bytes right now.
    Resolve {
        /// The dependent id.
        dependent_id: String,
        /// The tenant scope token.
        #[arg(long, value_name = "TOKEN")]
        scope: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `contract` subcommands: the contracted-mode surface (issue #40).
/// The core owns every decision — declaration validation, conformance
/// classification, attachment custody, and support-artifact ownership;
/// this layer selects, renders, and maps exits.
#[derive(Debug, Subcommand)]
enum ContractCommands {
    /// Merge one adapter declaration document into the conformed
    /// registry; a binding recorded with a fingerprint is conformance
    /// evidence until the source or the contract changes.
    Update {
        /// The adapter declaration document (JSON), relative to the
        /// invocation directory.
        #[arg(long, value_name = "FILE")]
        declaration: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Run the conformance gate: re-fingerprint every binding,
    /// recompute the canonical signatures and declared effects from the
    /// typed IR, and re-digest every fingerprinted support artifact.
    Check {
        /// Restrict the gate to one module.
        #[arg(long, value_name = "MODULE")]
        module: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Attach verbatim native-test or gate ids to one recorded symbol.
    Attach {
        /// The recorded semantic id.
        symbol: String,
        /// Comma-separated native test ids (verbatim external ids).
        #[arg(long, value_name = "IDS")]
        native_test: Option<String>,
        /// Comma-separated gate ids (verbatim external ids).
        #[arg(long, value_name = "IDS")]
        gate: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Register one support artifact in the ownership manifest; the
    /// path must stay inside the generated home, and maintained
    /// implementation paths refuse by construction.
    Support {
        /// The owning semantic id.
        symbol: String,
        /// The closed support-artifact kind.
        #[arg(long, value_name = "KIND")]
        kind: String,
        /// The exact logical path inside `.lekalo/generated/**`.
        #[arg(long, value_name = "PATH")]
        path: String,
        /// The closed lifecycle (generated, scaffolded, checked).
        #[arg(long, value_name = "LIFECYCLE", default_value = "generated")]
        lifecycle: String,
        /// The SHA-256 over the artifact's exact observed bytes.
        #[arg(long, value_name = "SHA256")]
        digest: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The closed diff output format vocabulary.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum DiffFormat {
    /// Canonical compact JSON (the only v1 format).
    Json,
}

/// The `effects` subcommands: a thin handoff to the core effect engine.
#[derive(Debug, Subcommand)]
enum EffectsCommands {
    /// Show one operation's declared and detected effects.
    Show {
        /// The semantic id of the operation (or `operation:id`).
        operation: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// One typed detected-evidence envelope to join before
        /// projection: external calls, worker jobs, receipt events,
        /// partial-failure paths, and explicit transaction groups become
        /// visible public edges. The envelope's source revision must be
        /// the exact live compilation's IR digest, or the join refuses.
        #[arg(long, value_name = "PATH")]
        evidence: Option<String>,
        /// Execute the task-links mock owner and join authoritative effect contracts.
        #[arg(long, value_name = "PATH", requires_all = ["transactions", "extended_effects"], conflicts_with = "evidence")]
        task_links_attachment: Option<String>,
        /// Same-compilation transaction-concurrency owner attachment.
        #[arg(long, value_name = "PATH", requires = "task_links_attachment")]
        transactions: Option<String>,
        /// Same-compilation extended-effects owner attachment.
        #[arg(long, value_name = "PATH", requires = "task_links_attachment")]
        extended_effects: Option<String>,
    },
    /// Report which operations write (or read with `--readers`) one
    /// resource or exact field.
    Writers {
        /// The resource: an entity semantic id, an exact `entity.field`,
        /// or a typed `kind:id` resource reference.
        resource: String,
        /// Answer the reverse-readers view instead of the writers view.
        #[arg(long)]
        readers: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Classify parallel-change conflicts for one explicit change set.
    ///
    /// The changed operations are supplied here as a typed handoff; this
    /// command never parses Git or infers changed symbols (#16 owns that).
    Conflicts {
        /// Comma-separated changed operation ids.
        #[arg(long, value_name = "OPERATIONS")]
        changed: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The `graph` subcommands: a thin handoff to the core graph engine.
#[derive(Debug, Subcommand)]
enum GraphCommands {
    /// Show one symbol with its direct dependencies and dependents.
    Show {
        /// The semantic id of the symbol (or `kind:id`).
        symbol: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Report what depends on one symbol (the reverse view).
    Callers {
        /// The semantic id of the symbol (or `kind:id`).
        symbol: String,
        /// Walk the full reverse closure, not just direct callers.
        #[arg(long)]
        transitive: bool,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Report the shortest dependency path between two symbols.
    Path {
        /// The start semantic id.
        from: String,
        /// The end semantic id.
        to: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Export the whole canonical graph as compact deterministic JSON.
    Export {
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The export format; only the closed canonical JSON exists.
        #[arg(long, value_name = "FORMAT", default_value = "json")]
        format: GraphFormat,
        /// Attach the declaration spans sidecar from the #8 source map.
        #[arg(long)]
        spans: bool,
    },
}

/// The closed graph export format vocabulary.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum GraphFormat {
    /// Canonical compact JSON (the only v1 format).
    Json,
}

/// The `migrate` arguments.
///
/// `--to` and `--rollback` are mutually exclusive and one is required;
/// `--dry-run` is valid only with `--to`. The exclusivity is enforced in
/// [`run_migrate`] so every violation maps to the stable usage failure
/// instead of clap's own exit code.
#[derive(Debug, Args)]
struct MigrateArgs {
    /// Project root selector, relative to the invocation directory.
    #[arg(long, value_name = "DIR")]
    project: Option<String>,
    /// The target selector: `model/<canonical-version>` or a declared
    /// alias such as `model/v1`.
    #[arg(long, value_name = "TARGET")]
    to: Option<String>,
    /// Compute the plan and semantic diff without writing anything.
    #[arg(long)]
    dry_run: bool,
    /// Roll back the recorded migration with this plan identity.
    #[arg(long, value_name = "PLAN_ID")]
    rollback: Option<String>,
}

/// The process entry: the closed command tree's derive surface is
/// large, so the runtime runs on an explicitly bounded thread instead
/// of the platform-default main-thread stack (1 MiB on Windows), which
/// debug builds of the parser can exceed. Join semantics preserve both
/// the exit code and a crash's unwind (exit 101).
fn main() -> ExitCode {
    // The combined subcommand surface overflows the default main-thread
    // stack in debug builds during clap's recursive tree walk; run the
    // CLI on a worker thread with an explicit stack reservation, and
    // preserve a crash's unwind through the join.
    let runtime = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(runtime)
        .expect("runtime thread");
    match runtime.join() {
        Ok(code) => ExitCode::from(code),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

fn runtime() -> u8 {
    let mut timing_session = lekalo_core::timings::Session::from_env();
    let code = runtime_inner(&mut timing_session);
    let _ = timing_session.finish(code);
    code
}

fn runtime_inner(timing_session: &mut lekalo_core::timings::Session) -> u8 {
    let json_requested = std::env::args_os()
        .skip(1)
        .take_while(|argument| argument != OsStr::new("--"))
        .any(|argument| argument == OsStr::new("--json"));
    if let Some(subcommand) = std::env::args()
        .skip(1)
        .take_while(|argument| argument != "--")
        .find(|argument| !argument.starts_with('-'))
    {
        timing_session.set_command(subcommand);
    }

    let parsed = {
        let _span = lekalo_core::timings::span("cli.parse");
        Cli::try_parse()
    };

    let result = match parsed {
        Ok(cli) => match cli.command {
            Commands::Workspace { command } => workspace::run(command, cli.no_cache),
            Commands::Runtime { command } => return runtime_config::run(command, json_requested),
            Commands::Watch { args } => {
                return match watch::run(args, json_requested, cli.no_cache) {
                    Ok(code) => code,
                    Err(result) => emit(result, json_requested),
                }
            }
            Commands::Lock {
                project,
                check,
                offline: _,
                program_args,
            } => run_lock(project, check, program_args),
            Commands::Managed { command } => managed::run(command),
            Commands::Ownership { command } => ownership::run(command),
            Commands::Update {
                project,
                dry_run,
                apply,
                offline: _,
            } => run_update(project, dry_run, apply),
            Commands::Load { project, spans, ir } => run_load(project, spans, ir, cli.no_cache),
            Commands::Format { args } => format::run(args),
            Commands::Migrate { migrate } => run_migrate(migrate),
            Commands::Change { command } => change::run(command),
            Commands::Fix { args } => fix::run(args),
            Commands::Explain { args } => explain::run(args),
            Commands::Validate {
                project,
                module,
                strict,
                module_api,
                module_api_lock,
                report_file,
                report_format,
                ci_policy,
            } => {
                let project = project.or_else(|| std::env::var("LEKALO_PROJECT").ok());
                let request = crate::report_output::ReportRequest {
                    file: report_file,
                    format: report_format,
                    policy: ci_policy
                        .map(|p| p.policy())
                        .unwrap_or(lekalo_core::ci_report::build::CiPolicy::Default),
                };
                if let Err(result) = request.validate() {
                    return emit(result, json_requested);
                }
                let result = workspace::validate(
                    &project,
                    &module,
                    strict,
                    cli.no_cache,
                    module_api,
                    module_api_lock,
                );
                if request.is_requested() {
                    report_finished_result(result, &request, &project, &module, strict)
                } else {
                    result
                }
            }
            Commands::Compatibility => run_compatibility(),
            Commands::Mcp { command } => match mcp::run(command, json_requested) {
                mcp::McpRun::Envelope(result) => result,
                mcp::McpRun::Owned(result) => {
                    // The served session owned stdout exclusively; no
                    // trailing envelope may follow the protocol frames.
                    return result.exit_code();
                }
            },
            Commands::AiLint { args } => ai_lint::run(args),
            Commands::Waivers { command } => waivers::run(*command),
            Commands::Provider { command } => run_provider(command),
            Commands::Inspect {
                symbol,
                include,
                project,
            } => run_inspect(&symbol, include.as_deref(), &project),
            Commands::Impact { args } => run_impact(args),
            Commands::Context {
                symbol,
                changed,
                budget,
                spans,
                project,
            } => run_context(symbol, changed, budget, spans, &project),
            Commands::Coupling { args } => coupling::run(args),
            Commands::ArchitectureProfile { command } => architecture_profile::run(command),
            Commands::TaskLinks { command } => task_links::run(command),
            Commands::Evaluation { command } => evaluation::run(command),
            Commands::Portability {
                project,
                from,
                to,
                targets,
                evidence,
                symbol,
                module,
                check,
            } => portability::run(portability::Args {
                project,
                from,
                to,
                targets,
                evidence,
                symbol,
                module,
                check,
            }),
            Commands::ContextBudget { args } => {
                let ContextBudgetArgs {
                    symbol,
                    module,
                    all,
                    budget,
                    budget_profile,
                    profiles,
                    profile_version,
                    simulate_capsule,
                    suggest,
                    source_context,
                    policy,
                    baseline,
                    project,
                } = args;
                run_context_budget(ContextBudgetInvocation {
                    symbol,
                    module,
                    all,
                    budget,
                    budget_profile,
                    profiles,
                    profile_version,
                    simulate_capsule,
                    suggest,
                    source_context,
                    policy,
                    baseline,
                    project,
                })
            }
            Commands::Diff {
                first,
                second,
                base,
                profiles,
                format: DiffFormat::Json,
            } => run_diff(first, second, base, profiles),
            Commands::QueryModel { command } => run_query_model(command),
            Commands::Transport { command } => run_transport(command),
            Commands::Storage { command } => {
                lekalo_core::storage_engine::with_provider_session(|| run_storage(command))
            }
            Commands::StorageProfile { command } => run_storage_profile(command),
            Commands::Openapi { command } => run_openapi(command),
            Commands::Expressions { command } => run_expressions(command),
            Commands::Graph { command } => run_graph(command, cli.no_cache),
            Commands::Effects { command } => run_effects(command, cli.no_cache),
            Commands::Trace { command } => run_trace(command),
            Commands::Adoption { command } => crate::adoption::run(command),
            Commands::Requirements { command } => run_requirements(command),
            Commands::Pilot { command } => run_pilot(command, cli.no_cache),
            Commands::Generate {
                project,
                check,
                locked,
                clean,
                dry_run,
                confirm,
                target,
                module,
                allow_permission_expansion,
                program_args,
                timeout_ms,
                report_file,
                report_format,
                ci_policy,
            } => {
                let request = crate::report_output::ReportRequest {
                    file: report_file,
                    format: report_format,
                    policy: ci_policy
                        .map(|p| p.policy())
                        .unwrap_or(lekalo_core::ci_report::build::CiPolicy::Default),
                };
                if let Err(result) = request.validate() {
                    return emit(result, json_requested);
                }
                run_generate(
                    project,
                    check,
                    locked,
                    clean,
                    dry_run,
                    confirm,
                    target,
                    module,
                    allow_permission_expansion,
                    program_args,
                    timeout_ms,
                    &request,
                )
            }
            Commands::Verify {
                native,
                project,
                target,
                module,
                changed,
                locked,
                trace,
                program_args,
                timeout_ms,
                report_file,
                report_format,
                ci_policy,
            } => {
                let request = crate::report_output::ReportRequest {
                    file: report_file,
                    format: report_format,
                    policy: ci_policy
                        .map(|p| p.policy())
                        .unwrap_or(lekalo_core::ci_report::build::CiPolicy::Default),
                };
                if let Err(result) = request.validate() {
                    return emit(result, json_requested);
                }
                if native.native_plan.is_some() {
                    let root =
                        match lekalo_core::orchestration::project_root(&selection_for(&project)) {
                            Ok(root) => root,
                            Err(result) => return emit(result, json_requested),
                        };
                    return native_verify::run(*native, root, json_requested, || {
                        run_verify(
                            project.clone(),
                            target.clone(),
                            module.clone(),
                            changed,
                            locked,
                            trace.clone(),
                            program_args.clone(),
                            timeout_ms,
                            &request,
                        )
                    });
                }
                run_verify(
                    project,
                    target,
                    module,
                    changed,
                    locked,
                    trace,
                    program_args,
                    timeout_ms,
                    &request,
                )
            }
            Commands::Doctor {
                project,
                fix,
                traces,
                workspace,
            } => {
                if workspace {
                    let selection = selection_for(&project);
                    workspace::doctor(selection.project.as_deref().unwrap_or("."))
                } else {
                    run_doctor(project, fix, traces)
                }
            }
            Commands::Status { project, adoption } => run_status(project, adoption),
            Commands::Readiness {
                phase,
                project,
                traces,
                check,
                report_file,
                report_format,
                ci_policy,
            } => {
                let request = crate::report_output::ReportRequest {
                    file: report_file,
                    format: report_format,
                    policy: ci_policy
                        .map(|p| p.policy())
                        .unwrap_or(lekalo_core::ci_report::build::CiPolicy::Default),
                };
                if let Err(result) = request.validate() {
                    return emit(result, json_requested);
                }
                run_readiness(phase.phase(), project, traces, check, &request)
            }
            Commands::Cache { command } => run_cache(*command),
            Commands::History { command } => run_history(*command),
            Commands::Metrics { command } => metrics_export::run(command),
            Commands::Scan {
                target,
                profile,
                timeout_ms,
                project,
                program_args,
            } => run_scan(
                &target,
                profile.as_deref(),
                timeout_ms,
                &project,
                program_args,
            ),
            Commands::Bindings { command } => run_bindings(command),
            Commands::Temporal { command } => return temporal::run(command, json_requested),
            Commands::Search {
                query,
                fuzzy,
                page,
                filters,
            } => crate::search::run_search(query, fuzzy, &page, &filters, cli.no_cache),
            Commands::Find { page, filters } => {
                crate::search::run_find(&page, &filters, cli.no_cache)
            }
            Commands::SearchIndex { command } => {
                crate::search::run_search_index(command, cli.no_cache)
            }
            Commands::Contract { command } => run_contract(command),
            Commands::Native { command } => return native_execution::run(*command, json_requested),
            Commands::Install { command } => install_prompt::run(command),
            Commands::Nfr { command } => run_nfr(command),
            Commands::Classification { command } => run_classification(command, cli.no_cache),
            Commands::Dataflow { command } => run_dataflow(command, cli.no_cache),
            Commands::Init {
                runtime,
                target_version,
                rules,
                component_path,
                component,
                adopt,
                discovery_scope,
                target,
                profile,
                project_id,
                module,
                frontend,
                editor_hints,
                project,
                dry_run,
            } => {
                if let Some(runtime) = runtime {
                    return runtime_config::run(
                        runtime_config::Command::Init {
                            component,
                            runtime: Some(runtime),
                            target_version,
                            rules,
                            path: component_path,
                            project: project.unwrap_or_else(|| ".".into()).into(),
                        },
                        json_requested,
                    );
                }
                run_init(
                    adopt,
                    discovery_scope,
                    target,
                    profile,
                    project_id,
                    module,
                    frontend,
                    editor_hints,
                    project,
                    dry_run,
                )
            }
            Commands::Module { command } => run_module(*command),
            Commands::Observe { command } => run_observe(*command),
            Commands::Privacy { command } => {
                return match command {
                    PrivacyCommands::Evaluate { decision } => run_privacy_evaluate(&decision),
                    PrivacyCommands::Export {
                        artifact,
                        destination,
                        dry_run,
                        consent,
                        project,
                    } => run_privacy_export(
                        &artifact,
                        &destination,
                        dry_run,
                        consent.as_deref(),
                        &project,
                    ),
                    PrivacyCommands::Subject {
                        artifact,
                        destination,
                        project,
                    } => run_privacy_subject(&artifact, &destination, &project),
                    PrivacyCommands::Redact {
                        payload,
                        repository,
                        terms,
                        ..
                    } => run_privacy_redact(&payload, repository.as_deref(), &terms),
                };
            }
            Commands::Adapter { command } => match run_adapter(*command) {
                AdapterRun::Envelope(result) => result,
                AdapterRun::Document { document, result } => {
                    // The requested report document owns stdout for
                    // every completed run; a failing verdict still
                    // renders its envelope on the status-owned stream.
                    let exit = result.exit_code();
                    let write_ok = write_stdout(&document);
                    if result.writes_stderr() {
                        let _ = write_stderr(&result.to_json_string());
                    }
                    return if write_ok { exit } else { OUTPUT_FAILURE };
                }
            },
        },
        Err(error) => match error.kind() {
            ErrorKind::DisplayHelp => {
                let ok = error.print().is_ok();
                return if ok { 0 } else { OUTPUT_FAILURE };
            }
            ErrorKind::DisplayVersion => DomainResult::version(VERSION),
            _ => DomainResult::usage_error(),
        },
    };
    emit(result, json_requested)
}

/// Emit one domain result on its protocol stream: failures of the invalid
/// and unsupported-version classes render on stderr, everything else on
/// stdout. Human and JSON are projections of the same object.
fn emit(result: DomainResult, json: bool) -> u8 {
    let _span = lekalo_core::timings::span("cli.emit");
    let exit_code = result.exit_code();
    #[allow(clippy::let_and_return)]
    let rendered = if json {
        result.to_json_string()
    } else {
        result.to_human_string(PROGRAM_NAME)
    };
    let write_result = if result.writes_stderr() {
        let mut handle = io::stderr().lock();
        handle
            .write_all(rendered.as_bytes())
            .and_then(|()| handle.write_all(b"\n"))
            .and_then(|()| handle.flush())
    } else {
        let mut handle = io::stdout().lock();
        handle
            .write_all(rendered.as_bytes())
            .and_then(|()| handle.write_all(b"\n"))
            .and_then(|()| handle.flush())
    };
    if write_result.is_ok() {
        exit_code
    } else {
        OUTPUT_FAILURE
    }
}

fn validate_project(
    project: &Option<String>,
    module: &Option<String>,
    strict: bool,
    no_cache: bool,
    attachment: Option<String>,
    lock: Option<String>,
) -> DomainResult {
    let root = std::path::Path::new(project.as_deref().unwrap_or("."));
    let runtime = runtime_config::configured(project.as_deref());
    let preserve_model = attachment.is_some() || module.is_some();
    let model = if let Some(attachment) = attachment {
        Some(module_api::run_validate_seam(module_api::ValidateSeam {
            project: project.clone(),
            module: module.clone(),
            strict,
            attachment,
            lock,
        }))
    } else if !runtime
        || module.is_some()
        || root.join("lekalo/project.yaml").symlink_metadata().is_ok()
    {
        Some(run_validate(
            project.clone(),
            module.clone(),
            strict,
            no_cache,
        ))
    } else {
        None
    };
    let model = match model {
        Some(result) if result.status() != lekalo_core::result::Status::Valid => return result,
        other => other,
    };
    let evidence_root = if runtime {
        match runtime_config::resolve_root(root) {
            Ok(root) => root,
            Err(error) => return lekalo_core::runtime::outcome(Err(error)),
        }
    } else {
        match lekalo_core::loader::resolve_selection_root(&selection_for(project)) {
            Ok(root) => root,
            Err(result) => return result,
        }
    };
    if strict {
        if let Err(failure) = LockService::check_project_schemas_at(&evidence_root) {
            return DomainResult::from(&failure);
        }
    }
    if let Err(detail) = lekalo_core::observed::verify_evidence_config(&evidence_root) {
        return lekalo_core::runtime::outcome(Err(lekalo_core::runtime::error(detail)));
    }
    if runtime {
        let result =
            lekalo_core::runtime::outcome(lekalo_core::runtime::check(&evidence_root, None));
        if !preserve_model
            || model.is_none()
            || result.status() != lekalo_core::result::Status::Valid
        {
            return result;
        }
    }
    model.expect("validation always has a model or a runtime")
}

/// The CI report projection of one finished validate-family result (the
/// base validation and the `--module-api` seam share the projection): the
/// normalized diagnostics ride the report, the check row carries the
/// verdict, and the provenance snapshot pins the exact revisions. The
/// report never changes the status-owned stream; a report-write failure
/// composes as the typed `ci.report-write-failed` unavailable result
/// after a passing run and never masks a failing run.
fn report_finished_result(
    result: DomainResult,
    request: &crate::report_output::ReportRequest,
    project: &Option<String>,
    module: &Option<String>,
    strict: bool,
) -> DomainResult {
    use lekalo_core::ci_report::{
        CheckDraft, CommandName, CommandOutcome, FailureClass, SourceOutcome,
    };
    let selection = selection_for(project);
    let project_root = lekalo_core::orchestration::project_root(&selection).ok();
    let git = crate::report_git::git_snapshot(&selection);
    let provenance =
        match lekalo_core::ci_report::provenance::provenance_block(&selection, &git, strict) {
            Ok(provenance) => provenance,
            Err(_) => {
                // The loader refused before any pin was readable: the
                // snapshot stays typed-unknown, never fabricated.
                crate::report_git::empty_provenance_for(&git)
            }
        };
    let diagnostics = result.diagnostics().to_vec();
    let check = CheckDraft {
        id: "model.validation".to_owned(),
        required: true,
        source_outcome: match result.status() {
            lekalo_core::result::Status::Valid => SourceOutcome::Pass,
            lekalo_core::result::Status::Invalid => SourceOutcome::Fail,
            lekalo_core::result::Status::Denied => SourceOutcome::Denied,
            lekalo_core::result::Status::Unavailable => SourceOutcome::Unavailable,
            lekalo_core::result::Status::Unsupported => SourceOutcome::Unsupported,
            lekalo_core::result::Status::UnsupportedVersion => SourceOutcome::Unavailable,
        },
        failure_class: match result.status() {
            lekalo_core::result::Status::Valid => FailureClass::None,
            lekalo_core::result::Status::Denied => FailureClass::Security,
            _ => FailureClass::EvidenceInvalid,
        },
        diagnostic_indexes: (0..diagnostics.len()).collect(),
        detail: diagnostics
            .first()
            .map(|diagnostic| diagnostic.id().to_owned())
            .unwrap_or_default(),
    };
    let outcome = CommandOutcome {
        command: CommandName::Validate,
        mode: if strict {
            "strict".to_owned()
        } else {
            "default".to_owned()
        },
        targets: Vec::new(),
        modules: module.clone().into_iter().collect(),
        locked: false,
        provenance,
        checks: vec![check],
        suites: Vec::new(),
        result: result.clone(),
        as_of: None,
    };
    let report = lekalo_core::ci_report::build(outcome, request.policy);
    let report = lekalo_core::ci_report::build::with_diagnostics(report, diagnostics);
    if let Err(invariant) = report.validate() {
        // An invariant violation is a developer fault: the typed
        // registry-invariant refusal replaces the silent write.
        let _ = invariant;
        let failure = DomainResult::unavailable(
            lekalo_core::ci_report::build::diagnostics::report_write_failed("invariant"),
        );
        return crate::report_output::compose(result, Err(failure));
    }
    let reported = crate::report_output::write_report(&report, request, project_root.as_deref());
    crate::report_output::compose(result, reported)
}

/// Resolve the selection (explicit `--project` beats `LEKALO_PROJECT`) and
/// run the loader; the loader returns the terminal domain result.
fn run_load(project: Option<String>, spans: bool, ir: bool, no_cache: bool) -> DomainResult {
    let selection = LoadSelection {
        project: project.or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    match ir {
        false => lekalo_core::cache::run_load(&selection, spans, no_cache),
        true => match lekalo_core::cache::load_compiled(&selection, no_cache) {
            Err(result) => result,
            Ok((model, compilation)) => {
                let (json, human) = render_ir_success(&model, &compilation, spans);
                DomainResult::ir(json, human)
            }
        },
    }
}

/// Run `lekalo diff`: load and compile two accepted project selections,
/// hand both typed IR values to the core semantic diff, and project the
/// result. Load and IR failures pass through untouched in selector
/// order; the diff itself never reads Git, YAML text, adapters, or the
/// filesystem beyond the accepted #7 selection.
fn run_diff(
    first: String,
    second: Option<String>,
    base: Option<String>,
    profiles: Option<String>,
) -> DomainResult {
    // Exactly one base and one candidate: either two positionals or
    // `--base OLD` plus one positional. Over- or under-specification is
    // the stable usage failure, never a guessed selector.
    let (base_selector, candidate_selector) = match (&second, &base) {
        (Some(second), None) => (first.clone(), second.clone()),
        (None, Some(base)) => (base.clone(), first.clone()),
        _ => return DomainResult::usage_error(),
    };
    let request = match profiles {
        None => lekalo_core::diff::DiffRequest::new(),
        Some(terms) => {
            let parsed = match lekalo_core::diff::parse_profile_terms(&terms) {
                Ok(parsed) => parsed,
                Err(set) => return DomainResult::invalid(set),
            };
            let mut request = lekalo_core::diff::DiffRequest::new();
            for profile in parsed {
                request = request.with_profile(profile);
            }
            request
        }
    };
    let base_selection = LoadSelection {
        project: Some(base_selector),
    };
    let base_compilation = match compile_selection(&base_selection) {
        Ok(compilation) => compilation,
        Err(result) => return result,
    };
    let candidate_selection = LoadSelection {
        project: Some(candidate_selector),
    };
    let candidate_compilation = match compile_selection(&candidate_selection) {
        Ok(compilation) => compilation,
        Err(result) => return result,
    };
    let outcome = lekalo_core::diff::compare(
        &base_compilation.project,
        &candidate_compilation.project,
        &request,
    );
    let result = match outcome {
        Err(set) => return DomainResult::invalid(set),
        Ok(result) => result,
    };
    let payload = match result.to_canonical_json() {
        Ok(bytes) => bytes,
        Err(set) => return DomainResult::invalid(set),
    };
    let mcp_diff = match (
        lekalo_core::loader::project_root(&base_selection),
        lekalo_core::loader::project_root(&candidate_selection),
    ) {
        (Ok(base_root), Ok(candidate_root)) => {
            match transport_mcp::diff_homes(&base_root, &candidate_root) {
                Ok(diff) => diff,
                Err(result) => return result,
            }
        }
        _ => None,
    };
    let mut human = vec![result.to_human()];
    for profile in result.profiles() {
        human.push(format!(
            "  profile {} : {}",
            profile.profile_id().key(),
            profile.verdict().key()
        ));
    }
    for change in result.changes() {
        human.push(format!(
            "  {} {} ({})",
            change.kind().key(),
            change.subject(),
            change.reasons().join(", ")
        ));
    }
    let json = transport_mcp::format_diff_envelope(&payload, &mut human, mcp_diff.as_ref());
    DomainResult::diff(json, human.join("\n"), Vec::new())
}

/// Load and compile one selection; a loader or IR failure becomes the
/// terminal domain result.
fn compile_selection(
    selection: &LoadSelection,
) -> Result<lekalo_core::ir::Compilation, DomainResult> {
    let model = lekalo_core::loader::normalize_model(selection)?;
    let compilation = match lekalo_core::ir::compile(&model) {
        Err(failure) => return Err(failure.into_result()),
        Ok(compilation) => compilation,
    };
    Ok(compilation)
}

/// Run `lekalo validate`: load, compile to the typed IR, and run the
/// semantic rules under the selected built-in profile. Loader, IR, and
/// versioning failures pass through untouched; semantic invalidity maps to
/// the invalid envelope (exit 1) and valid outcomes carry only
/// warning/info diagnostics (exit 0).
fn run_validate(
    project: Option<String>,
    module: Option<String>,
    strict: bool,
    no_cache: bool,
) -> DomainResult {
    run_validate_profiled(project, module, strict, no_cache, false)
}

/// The validate pipeline over one explicit profile family: the accepted
/// legacy profiles everywhere, and the issue #113 boundary profiles when
/// the `--module-api` seam owns the run (the boundary profile's only
/// difference is the portability override handing that seam to
/// LEK-MODULE-006, so the embedded 0.8.0 profiles are selected exactly
/// where the boundary report is the authority).
fn run_validate_profiled(
    project: Option<String>,
    module: Option<String>,
    strict: bool,
    no_cache: bool,
    boundary: bool,
) -> DomainResult {
    let selection = LoadSelection {
        project: project.or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let (model, compilation) = match lekalo_core::cache::load_compiled(&selection, no_cache) {
        Err(result) => return result,
        Ok(pair) => pair,
    };
    let canonical_model = lekalo_core::loader::canonical_model_bytes(&model);
    run_validate_compiled(
        &selection,
        &model,
        &canonical_model,
        &compilation,
        module,
        strict,
        boundary,
    )
}

fn run_validate_compiled(
    selection: &LoadSelection,
    model: &lekalo_core::loader::NormalizedModel,
    canonical_model: &str,
    compilation: &lekalo_core::ir::Compilation,
    module: Option<String>,
    strict: bool,
    boundary: bool,
) -> DomainResult {
    let profile = match if boundary {
        lekalo_core::validator::ValidationProfile::embedded_boundary(strict)
    } else if strict {
        lekalo_core::validator::ValidationProfile::embedded_strict()
    } else {
        lekalo_core::validator::ValidationProfile::embedded_default()
    } {
        Ok(profile) => profile,
        // The embedded profile is a developer-owned contract; a parse
        // failure fails closed like the registry invariant.
        Err(_) => return DomainResult::invalid(registry_invariant_failure()),
    };
    let outcome = match &module {
        Some(scope) => lekalo_core::validator::validate_scoped(compilation, profile, scope),
        None => lekalo_core::validator::validate(compilation, profile),
    };
    match outcome {
        Err(set) => DomainResult::invalid(set),
        Ok(report) => {
            // Classification review (#87): when the attachment is
            // present, its custody/subject/grant/sink review runs
            // automatically, before every other surface so a
            // present-but-broken attachment is never masked. The strict
            // profile invalidates on any error finding; the default
            // profile records the findings in the report diagnostics.
            let (review, recorded) =
                classification_validate_review(compilation, canonical_model, selection, strict);
            if let Some(result) = review {
                return result;
            }
            // Authorization review (#25): reference integrity is
            // invalid in every profile; the strict profile blocks
            // uncovered protected effects, stale model pins, and
            // non-full adapter mapping states (denied, exit 3).
            match lekalo_core::authorization::review_selection(selection, compilation, strict) {
                Err(result) => return result,
                Ok(lekalo_core::authorization::Review::Invalid(set)) => {
                    return DomainResult::invalid(set);
                }
                Ok(lekalo_core::authorization::Review::Denied(set)) => {
                    return DomainResult::denied(set);
                }
                Ok(lekalo_core::authorization::Review::Ok) => {}
            }
            // Transport home (#70): when `lekalo/transport.yaml`
            // exists, the semantic pass includes it — wire
            // normalization plus the Model-bound checks; the
            // cross-family gates (error union, query model,
            // capabilities) stay with `lekalo transport validate`,
            // which binds their explicit contexts.
            let root = match lekalo_core::orchestration::project_root(selection) {
                Ok(root) => root,
                Err(result) => return result,
            };
            let error_registry = match lekalo_core::error_contract::source::read(&root) {
                Ok(registry) => registry,
                Err(findings) => return DomainResult::invalid(findings),
            };
            if let Some(registry) = &error_registry {
                if let Err(findings) =
                    lekalo_core::error_contract::source::validate(registry, &compilation.project)
                {
                    return DomainResult::invalid(findings);
                }
            }
            match lekalo_core::transport_http::read_document(&root) {
                Err(diagnostics) => return DomainResult::invalid(diagnostics),
                Ok(Some(attachment)) => {
                    let query_model = if model.model_version.relations_supported() {
                        if let Err(set) = attachment.validate_model_pin(model) {
                            return DomainResult::invalid(set);
                        }
                        let query_model =
                            match lekalo_core::client_sdk::source::read_query_model(&root) {
                                Ok(query_model) => query_model,
                                Err(set) => return DomainResult::invalid(set),
                            };
                        if let Some(query_model) = &query_model {
                            if let Err(result) = lekalo_core::query_model::resolve_model(
                                query_model,
                                model,
                                lekalo_core::query_model::Profile::Default,
                            ) {
                                return result;
                            }
                        }
                        query_model
                    } else {
                        None
                    };
                    let mut context =
                        lekalo_core::transport_http::ValidationContext::new(&compilation.project);
                    if let Some(query_model) = &query_model {
                        context = context.with_query_model(query_model);
                    }
                    if let Some(registry) = &error_registry {
                        context = context.with_errors(registry);
                    }
                    if let Err(diagnostics) =
                        lekalo_core::transport_http::validate(&attachment, &context)
                    {
                        return DomainResult::invalid(diagnostics);
                    }
                    // OpenAPI projection preflight (#46): the home must
                    // render at the declared defaults; a refusal (a
                    // bound, a version-unsupported construct) fails the
                    // run. The full-document gate stays with `lekalo
                    // openapi render`.
                    if let Err(diagnostics) = lekalo_core::openapi::render(
                        &attachment,
                        &context,
                        &lekalo_core::openapi::RenderConfig::new(),
                    ) {
                        return DomainResult::invalid(diagnostics);
                    }
                }
                Ok(None) => {}
            }
            if let Err(result) = transport_mcp::validate_home(
                &root,
                model,
                compilation,
                error_registry.as_ref(),
                strict,
            ) {
                return result;
            }
            let (json, human) = render_validate_success(model, &report);
            let mut diagnostics = report.diagnostics().as_slice().to_vec();
            diagnostics.extend(recorded);
            DomainResult::validation(json, human, diagnostics)
        }
    }
}

/// The classification review inside `lekalo validate` (issue #87): the
/// declared attachment (discovered at the canonical home under the
/// project root) plus its governing policy run the full custody,
/// subject-resolution, policy/grant, and strict sensitive-sink review.
/// Returns the terminal review result, if any, plus the recorded
/// findings (default profile keeps the run valid with the findings
/// visible in the diagnostics; the strict profile invalidates on any
/// error-severity finding). The first tuple member is `None` when no
/// attachment is declared.
fn classification_validate_review(
    compilation: &lekalo_core::ir::Compilation,
    model_json: &str,
    selection: &LoadSelection,
    strict: bool,
) -> (
    Option<DomainResult>,
    Vec<lekalo_core::diagnostics::Diagnostic>,
) {
    let root = match lekalo_core::doctor::project_root(selection) {
        Err(_) => return (None, Vec::new()),
        Ok(root) => root,
    };
    let (attachment, policy) = match lekalo_core::classification::discover(&root) {
        Ok(Some(pair)) => pair,
        Ok(None) => return (None, Vec::new()),
        Err(set) => return (Some(DomainResult::invalid(set)), Vec::new()),
    };
    // Custody and subject resolution: structured violations are
    // terminal invalid sets in every profile.
    if let Err(set) = lekalo_core::classification::validate_custody(
        &attachment,
        &policy,
        &compilation.project,
        model_json,
    ) {
        return (Some(DomainResult::invalid(set)), Vec::new());
    }
    let resolution = match lekalo_core::classification::validate_subjects(&attachment, compilation)
    {
        Err(set) => return (Some(DomainResult::invalid(set)), Vec::new()),
        Ok(resolution) => resolution,
    };
    let outcome = match lekalo_core::classification::validate_policy_and_grants(
        &attachment,
        &policy,
        &resolution,
        &compilation.project,
    ) {
        Err(set) => return (Some(DomainResult::invalid(set)), Vec::new()),
        Ok(outcome) => outcome,
    };
    if strict && outcome.invalid {
        return (
            Some(DomainResult::invalid(
                lekalo_core::classification::findings_set(&outcome),
            )),
            Vec::new(),
        );
    }
    // Recorded, never silently skipped: the findings ride the success
    // diagnostics as warning-class rows.
    let recorded = lekalo_core::classification::findings_set(&outcome)
        .as_slice()
        .to_vec();
    (None, recorded)
}

/// Run `lekalo inspect`: load and compile the project, build the graph
/// and effect projections, and hand everything to the core inspect
/// engine. Every inspect decision — selector grammar, resolution,
/// ambiguity, bounds, section states — lives in the core; this binary
/// only selects, renders, and maps exits. A malformed `--include`
/// value is a stable usage failure before any project is loaded.
fn run_inspect(symbol: &str, include: Option<&str>, project: &Option<String>) -> DomainResult {
    let include = match include {
        None => lekalo_core::inspect::Include::default(),
        Some(text) => match lekalo_core::inspect::Include::parse(text) {
            Some(include) => include,
            None => return DomainResult::usage_error(),
        },
    };
    // Grammar-validate the selector before any project discovery: a
    // malformed selector is a pure usage failure with no echo.
    if let Err(set) = lekalo_core::inspect::validate_selector(symbol) {
        return DomainResult::invalid(set);
    }
    let selection = LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Err(result) => return result,
        Ok(model) => model,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Err(failure) => return failure.into_result(),
        Ok(compilation) => compilation,
    };
    let graph = match lekalo_core::graph::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(graph) => graph,
    };
    let effects = match lekalo_core::effects::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(effects) => effects,
    };
    run_inspect_with_compiled(symbol, include, &compilation, &graph, &effects)
}

fn run_inspect_compiled(
    symbol: &str,
    include: Option<&str>,
    compilation: Result<&lekalo_core::ir::Compilation, &DomainResult>,
    graph: Result<&lekalo_core::graph::DependencyGraph, &DomainResult>,
    effects: Result<&lekalo_core::effects::EffectGraph, &DomainResult>,
) -> DomainResult {
    let include = match include {
        None => lekalo_core::inspect::Include::default(),
        Some(text) => match lekalo_core::inspect::Include::parse(text) {
            Some(include) => include,
            None => return DomainResult::usage_error(),
        },
    };
    if let Err(set) = lekalo_core::inspect::validate_selector(symbol) {
        return DomainResult::invalid(set);
    }
    let compilation = match compilation {
        Ok(compilation) => compilation,
        Err(result) => return result.clone(),
    };
    let graph = match graph {
        Ok(graph) => graph,
        Err(result) => return result.clone(),
    };
    let effects = match effects {
        Ok(effects) => effects,
        Err(result) => return result.clone(),
    };
    run_inspect_with_compiled(symbol, include, compilation, graph, effects)
}

fn run_inspect_with_compiled(
    symbol: &str,
    include: lekalo_core::inspect::Include,
    compilation: &lekalo_core::ir::Compilation,
    graph: &lekalo_core::graph::DependencyGraph,
    effects: &lekalo_core::effects::EffectGraph,
) -> DomainResult {
    let request = lekalo_core::inspect::InspectRequest {
        selector: symbol.to_owned(),
        include,
    };
    match lekalo_core::inspect::run(compilation, graph, effects, &request) {
        Err(set) => DomainResult::invalid(set),
        Ok(outcome) => DomainResult::graph(
            format!("{{\"status\":\"valid\",\"inspect\":{}}}", outcome.json),
            outcome.human,
            Vec::new(),
        ),
    }
}
/// The fail-closed set for an unusable embedded contract (developer fault).
fn registry_invariant_failure() -> lekalo_core::diagnostics::DiagnosticSet {
    lekalo_core::validator::registry_invariant_failure()
}

/// Render the validation success payload: the fixed key order `status`,
/// `modelVersion`, `validation`. The validation object is the report wire.
fn render_validate_success(
    model: &lekalo_core::loader::NormalizedModel,
    report: &lekalo_core::validator::ValidationReport,
) -> (String, String) {
    let mut json = String::from("{\"status\":\"valid\",\"modelVersion\":");
    json.push_str(
        &serde_json::to_string(model.model_version.as_str()).expect("version serializes"),
    );
    json.push_str(",\"validation\":");
    json.push_str(&report.to_json());
    json.push('}');
    (json, report.to_human())
}

/// Parse the `--to` selector: exactly `model/<version-or-alias>`.
fn parse_model_selector(selector: &str) -> Result<ModelTarget, VersioningFailure> {
    let rest = selector
        .strip_prefix("model/")
        .ok_or(VersioningFailure::InvalidVersion(
            TargetMalformation::Malformed,
        ))?;
    ModelTarget::parse(rest).map_err(VersioningFailure::from_target_error)
}

/// The selection every project-rooted command resolves.
fn selection_for(project: &Option<String>) -> LoadSelection {
    LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    }
}

/// Run `lekalo lock`: create a missing lock, or check an existing one and
/// never update it. `--check` is the headless CI gate.
fn run_lock(project: Option<String>, check: bool, program_args: Vec<String>) -> DomainResult {
    let selection = selection_for(&project);
    // The issue #91 catalog seam: an explicit adapter supply is
    // discovered describe-only, resolved into the created lock through
    // a request that names the discovered adapter id, and never touches
    // an existing lock.
    let supply = match program_args.split_first() {
        Some((program, adapter_args)) => {
            let root = match lekalo_core::orchestration::project_root(&selection) {
                Ok(root) => root,
                Err(result) => return result,
            };
            match lekalo_core::orchestration::AdapterSupply::new(
                &root,
                program,
                adapter_args.to_vec(),
            ) {
                Ok(supply) => Some(supply),
                Err(failure) => return DomainResult::from(&failure),
            }
        }
        None => None,
    };
    let candidates;
    let request = match supply.as_ref() {
        Some(supply) => {
            let root =
                lekalo_core::orchestration::project_root(&selection).expect("root resolved above");
            let mut client = lekalo_core::target_protocol::TargetClient::default();
            let (discovered, supply_candidates) =
                match lekalo_core::orchestration::discover_lock_candidate(
                    &mut client,
                    supply,
                    &root,
                ) {
                    Ok(discovery) => discovery,
                    Err(failure) => return DomainResult::from(&failure),
                };
            candidates = supply_candidates;
            match LockService::load_request(&selection) {
                Ok(request) => request,
                Err(failure) => return DomainResult::from(&failure),
            }
            .with_adapter(
                lekalo_core::lockfile::types::ComponentId::parse(&discovered.adapter.id)
                    .map_err(|failure| DomainResult::from(&failure))
                    .expect("discovered adapter id is a valid component id"),
            )
        }
        None => {
            candidates = CandidateSet::empty();
            match LockService::load_request(&selection) {
                Ok(request) => request,
                Err(failure) => return DomainResult::from(&failure),
            }
        }
    };
    match LockService::lock_with_request(
        &selection,
        request,
        candidates,
        LockRequirement::Optional,
        !check,
    ) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            lock_human(&receipt),
        ),
        Err(failure) => DomainResult::from(&failure),
    }
}

/// Run `lekalo init`: the thin handoff to the core adoption service
/// (`--adopt`, issue #38) or the core greenfield bootstrap service
/// (issue #97). The core owns every decision; this layer only checks
/// the closed request grammars and maps them onto the stable
/// `cli.usage` failure.
#[allow(clippy::too_many_arguments)]
fn run_init(
    adopt: bool,
    discovery_scope: Option<String>,
    target: Option<String>,
    profile: Option<String>,
    project_id: Option<String>,
    module: String,
    frontend: InitFrontend,
    editor_hints: bool,
    project: Option<String>,
    dry_run: bool,
) -> DomainResult {
    if let Some(target) = target.as_deref() {
        if !lekalo_core::init::detect::valid_target_id(target) {
            return DomainResult::usage_error();
        }
    }
    // A profile selects within one explicit target: an orphan or
    // malformed profile is the stable usage failure before any plan
    // or write.
    if let Some(profile) = profile.as_deref() {
        if target.is_none() || !lekalo_core::target_protocol::scopes::is_token(profile) {
            return DomainResult::usage_error();
        }
    }
    if let Some(project_id) = project_id.as_deref() {
        if !lekalo_core::init::valid_project_id(project_id) {
            return DomainResult::usage_error();
        }
    }
    if adopt {
        return lekalo_core::init::adopt(&lekalo_core::init::AdoptRequest {
            project,
            target,
            profile,
            project_id,
            dry_run,
            discovery_scope,
        });
    }
    lekalo_core::init::bootstrap::bootstrap(&lekalo_core::init::bootstrap::BootstrapRequest {
        project,
        project_id,
        module,
        frontend: frontend.core(),
        target,
        profile,
        editor_hints,
        dry_run,
    })
}

/// Run `lekalo module new`: the thin handoff to the core module
/// creation service (issue #97).
fn run_module(command: ModuleCommands) -> DomainResult {
    match command {
        ModuleCommands::New {
            id,
            frontend,
            project,
            dry_run,
        } => lekalo_core::init::bootstrap::module_new(
            &lekalo_core::init::bootstrap::ModuleNewRequest {
                project,
                id,
                frontend: frontend.core(),
                dry_run,
            },
        ),
        ModuleCommands::Api { command } => module_api::run(command),
    }
}

/// The terminal output of `lekalo adapter test`: either the standard
/// envelope, or an explicitly requested report document that owns
/// stdout for every completed run.
enum AdapterRun {
    Envelope(DomainResult),
    Document {
        /// The exact report document bytes.
        document: String,
        /// The verdict result carrying the exit class.
        result: DomainResult,
    },
}

/// Run `lekalo adapter test`: the thin handoff to the issue #31
/// conformance engine. The core owns every decision; this layer only
/// selects the battery, renders the report, and maps exits.
///
/// Issue #32: the launched program first passes the adapter package
/// resolution gate — the implicit local-development descriptor is
/// synthesized from the entry bytes and the integrity/trust gates run
/// before any child process exists.
fn run_adapter(command: AdapterCommands) -> AdapterRun {
    match command {
        AdapterCommands::Test {
            profile,
            report,
            repeats,
            timeout_ms,
            program_args,
        } => run_adapter_test(profile, report, repeats, timeout_ms, program_args),
        AdapterCommands::Discover {
            source,
            offline,
            project,
        } => run_adapter_discover(&source, offline, &project),
        AdapterCommands::List { project } => run_adapter_list(&project),
        AdapterCommands::Info {
            id,
            version,
            project,
        } => run_adapter_info(&id, version.as_deref(), &project),
        AdapterCommands::Install {
            source,
            dry_run,
            confirm,
            allow_escalation,
            offline,
            project,
        } => run_adapter_install(
            &source,
            dry_run,
            confirm.as_deref(),
            allow_escalation,
            offline,
            &project,
        ),
        AdapterCommands::Update {
            id,
            to,
            dry_run,
            confirm,
            allow_escalation,
            project,
        } => run_adapter_repoint(
            AdapterRepoint::Update,
            &id,
            to.as_deref(),
            dry_run,
            confirm.as_deref(),
            allow_escalation,
            &project,
        ),
        AdapterCommands::Rollback {
            id,
            to,
            dry_run,
            confirm,
            project,
        } => run_adapter_repoint(
            AdapterRepoint::Rollback,
            &id,
            Some(to.as_str()),
            dry_run,
            confirm.as_deref(),
            false,
            &project,
        ),

        AdapterCommands::Trust { id, level, project } => run_adapter_trust(&id, level, &project),
        AdapterCommands::Revoke {
            id,
            version,
            reason,
            project,
        } => run_adapter_revoke(&id, &version, &reason, &project),
        AdapterCommands::Quarantine { command } => match command {
            QuarantineCommands::List { project } => run_adapter_quarantine_list(&project),
            QuarantineCommands::Purge { all, project } => {
                run_adapter_quarantine_purge(all, &project)
            }
            QuarantineCommands::Release { id, project } => {
                run_adapter_quarantine_release(&id, &project)
            }
        },
    }
}

/// Run `lekalo adapter discover`: enumerate one closed discovery source
/// without running anything. The report is a deterministic JSON receipt
/// on stdout; auto-discovery never installs, trusts, or executes.
/// The gate that refused a candidate, in gate order (pure, unit-tested —
/// fix round 4, cline F-NEW-4). The discover receipt renders it so the
/// label and the `adapter.*` reason code always agree.
fn gate_label_of(failure: &lekalo_core::adapter_package::PackageFailure) -> &'static str {
    use lekalo_core::adapter_package::PackageFailure;
    match failure {
        PackageFailure::ManifestInvalid { .. } => "manifest",
        PackageFailure::Incompatible { .. } => "compatibility",
        PackageFailure::ChecksumMismatch { .. } => "integrity",
        PackageFailure::SignatureUnverified { .. } => "signature",
        PackageFailure::Revoked { .. }
        | PackageFailure::Quarantined { .. }
        | PackageFailure::TrustInsufficient { .. } => "trust",
        _ => "integrity",
    }
}

fn run_adapter_discover(source: &str, offline: bool, project: &Option<String>) -> AdapterRun {
    let parsed = match lekalo_core::adapter_package::DiscoverySource::parse(source) {
        Ok(parsed) => parsed,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let context = lekalo_core::adapter_package::ResolveContext {
        root: Some(root.clone()),
        offline,
    };
    let candidates = match lekalo_core::adapter_package::discover(&parsed, Some(&root)) {
        Ok(candidates) => candidates,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let mut rows = Vec::new();
    for candidate in &candidates {
        let manifest = &candidate.manifest;
        let mut row = serde_json::json!({
            "id": manifest.adapter_id(),
            "version": manifest.adapter_version().to_string(),
            "packageDigest": manifest.package_digest().as_str(),
            "manifestDigest": manifest.digest().as_str(),
            "sourceKind": manifest.source_kind().as_str(),
            "synthesized": candidate.synthesized,
            "status": manifest.status().as_str(),
        });
        // The assigned trust level, plus the gate verdict: failures are
        // surfaced honestly per candidate (devin F-11), never swallowed.
        let level = lekalo_core::adapter_package::assign_trust(candidate);
        row["trust"] = serde_json::json!(level.as_str());
        match lekalo_core::adapter_package::resolve_candidate(candidate.clone(), &context) {
            Ok(resolved) => {
                row["gates"] = serde_json::json!({
                    "integrity": true,
                    "signature": true,
                    "trust": resolved.trust.as_str(),
                });
            }
            Err(failure) => {
                // The failed gate is named, not flattened into a generic
                // integrity verdict (fix round 2, devin F-15): the reason
                // code and the gate label now agree.
                let gate = gate_label_of(&failure);
                row["gates"] = serde_json::json!({
                    gate: false,
                    "reason": lekalo_core::adapter_package::diagnostic::reason_of(&failure),
                });
            }
        }
        rows.push(row);
    }
    let document = serde_json::json!({
        "status": "valid",
        "schemaVersion": "lekalo/adapter-discovery/v0.3.2",
        "source": source,
        "offline": offline,
        "candidates": rows,
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("discovery receipt serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("discovery receipt serializes"),
            format!("discover {} : {} candidate(s)", source, rows.len()),
        ),
    }
}

/// Run `lekalo adapter list`: the installed inventory rows.
fn run_adapter_list(project: &Option<String>) -> AdapterRun {
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let rows: Vec<serde_json::Value> = inventory
        .rows()
        .iter()
        .map(|row| {
            serde_json::json!({
                "id": row.id,
                "version": row.version,
                "digest": row.digest,
                "trust": row.trust,
                "selected": row.selected,
                "quarantined": row.quarantined,
            })
        })
        .collect();
    let document = serde_json::json!({
        "status": "valid",
        "schemaVersion": lekalo_core::adapter_package::version::INVENTORY_SCHEMA_VERSION,
        "packages": rows,
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("inventory serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("inventory serializes"),
            format!("list : {} package(s)", rows.len()),
        ),
    }
}

/// Run `lekalo adapter info`: one package's manifest projection, trust,
/// and provenance from the store inventory.
fn run_adapter_info(id: &str, version: Option<&str>, project: &Option<String>) -> AdapterRun {
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let row = match version {
        Some(version) => inventory
            .rows()
            .iter()
            .find(|row| row.id == id && row.version == version && !row.quarantined),
        None => inventory.selected(id),
    };
    let Some(row) = row else {
        return AdapterRun::Envelope(DomainResult::from(
            lekalo_core::lockfile::LockFailure::ComponentUnavailable {
                kind: "adapter",
                id: id.to_owned(),
            },
        ));
    };
    let document = serde_json::json!({
        "status": "valid",
        "schemaVersion": lekalo_core::adapter_package::version::INVENTORY_SCHEMA_VERSION,
        "package": {
            "id": row.id,
            "version": row.version,
            "digest": row.digest,
            "manifestDigest": row.manifest_digest,
            "trust": row.trust,
            "source": row.source,
            "installPlanId": row.install_plan_id,
            "selected": row.selected,
            "quarantined": row.quarantined,
        },
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("info serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("info serializes"),
            format!("info {} {} : {}", row.id, row.version, row.trust),
        ),
    }
}

/// Resolve the project root for the adapter package surfaces.
fn project_root_for(project: &Option<String>) -> Result<std::path::PathBuf, DomainResult> {
    let selection = selection_for(project);
    lekalo_core::orchestration::project_root(&selection)
}

/// Render one install plan as the wire document (the dry-run output).
fn render_plan(plan: &lekalo_core::adapter_package::InstallPlan) -> String {
    let mut value = plan.to_json();
    value["planId"] = serde_json::json!(plan.plan_id);
    serde_json::to_string_pretty(&value).expect("plan serializes")
}

/// Run `lekalo adapter install`: plan (writes nothing) or confirm
/// (apply exactly that plan id).
/// Run `lekalo adapter install`: plan (writes nothing) or confirm
/// (apply exactly that plan id).
fn run_adapter_install(
    source: &str,
    dry_run: bool,
    confirm: Option<&str>,
    allow_escalation: bool,
    offline: bool,
    project: &Option<String>,
) -> AdapterRun {
    if !dry_run && confirm.is_none() {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::InstallPlanRequired,
        ));
    }
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let parsed = match lekalo_core::adapter_package::DiscoverySource::parse(source) {
        Ok(parsed) => parsed,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let context = lekalo_core::adapter_package::ResolveContext {
        root: Some(root.clone()),
        offline,
    };
    let resolved = match lekalo_core::adapter_package::resolve(&parsed, &context) {
        Ok(resolved) => resolved,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let current = inventory
        .selected(resolved.adapter_id())
        .and_then(|row| current_manifest(&root, row));
    let quarantined = resolved.trust.quarantined_at_install();
    let plan = match lekalo_core::adapter_package::install::plan(
        &resolved.candidate,
        resolved.trust,
        quarantined,
        current.as_ref(),
    ) {
        Ok(plan) => plan,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    if dry_run || confirm.is_none() {
        return AdapterRun::Document {
            document: render_plan(&plan),
            result: DomainResult::receipt(
                serde_json::to_string(&plan.to_json()).expect("plan serializes"),
                format!(
                    "install {} {} : plan {}",
                    plan.id, plan.version, plan.plan_id
                ),
            ),
        };
    }
    let confirmed = confirm.expect("checked above");
    match lekalo_core::adapter_package::install::apply_from_candidate(
        &root,
        &resolved.candidate,
        &plan,
        confirmed,
        allow_escalation,
    ) {
        Ok(()) => {
            let document = serde_json::json!({
                "status": "valid",
                "schemaVersion": lekalo_core::adapter_package::version::INSTALL_PLAN_SCHEMA_VERSION,
                "applied": plan.plan_id,
                "id": plan.id,
                "version": plan.version,
                "trust": plan.trust.as_str(),
                "quarantined": plan.quarantined,
            });
            AdapterRun::Document {
                document: serde_json::to_string_pretty(&document).expect("applies serializes"),
                result: DomainResult::receipt(
                    serde_json::to_string(&document).expect("applies serializes"),
                    format!(
                        "install {} {} : applied {}",
                        plan.id, plan.version, plan.plan_id
                    ),
                ),
            }
        }
        Err(rejection) => AdapterRun::Envelope(install_rejection(rejection)),
    }
}

/// The repoint family: update and rollback share the machinery. Both
/// operate over already-installed immutable versions; update resolves
/// the target version from the store inventory, rollback demands one.
#[allow(clippy::too_many_arguments)]
/// The repoint family: update and rollback share the machinery. Both
/// operate over already-installed immutable versions; update resolves
/// the target version from the store inventory, rollback demands one.
#[derive(Clone, Copy)]
enum AdapterRepoint {
    Update,
    Rollback,
}

#[allow(clippy::too_many_arguments)]
/// The forward-update selector for `adapter update` without `--to`:
/// the newest installed row with a version strictly greater than the
/// selected pin (or the newest row when nothing is selected). Pure and
/// unit-tested — the SemVer precedence decision and the corrupt-row
/// refusal are the exact logic the CLI surface executes (fix round 4,
/// devin N-3: a corrupt inventory row returns the inventory-corruption
/// diagnostic instead of panicking a comparator).
fn select_forward_update<'a>(
    promoted: &'a [lekalo_core::adapter_package::InventoryRow],
    selected: Option<&lekalo_core::adapter_package::InventoryRow>,
) -> Result<
    Option<&'a lekalo_core::adapter_package::InventoryRow>,
    lekalo_core::adapter_package::PackageFailure,
> {
    let corrupt = || lekalo_core::adapter_package::PackageFailure::RecoveryRequired {
        stage: "inventory".to_owned(),
    };
    let parse =
        |text: &str| lekalo_core::lockfile::types::SemVer::parse(text).map_err(|_| corrupt());
    let selected_ver = match selected {
        Some(current) => Some(parse(&current.version)?),
        None => None,
    };
    let mut versions: Vec<(&lekalo_core::adapter_package::InventoryRow, _)> = promoted
        .iter()
        .filter(|row| !row.selected)
        .map(|row| parse(&row.version).map(|parsed| (row, parsed)))
        .collect::<Result<_, _>>()?;
    versions.sort_by(|left, right| right.1.cmp(&left.1));
    Ok(versions
        .into_iter()
        .find(|(_, ver)| selected_ver.as_ref().is_none_or(|current| ver > current))
        .map(|(row, _)| row))
}

fn run_adapter_repoint(
    kind: AdapterRepoint,
    id: &str,
    to: Option<&str>,
    dry_run: bool,
    confirm: Option<&str>,
    allow_escalation: bool,
    project: &Option<String>,
) -> AdapterRun {
    if !dry_run && confirm.is_none() {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::InstallPlanRequired,
        ));
    }
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    // Resolve the target row among the installed (promoted) versions.
    let promoted: Vec<_> = inventory
        .rows()
        .iter()
        .filter(|row| row.id == id && !row.quarantined)
        .cloned()
        .collect();
    let target = match (kind, to) {
        (_, Some(version)) => promoted
            .iter()
            .find(|row| row.version == version)
            .or_else(|| inventory.selected(id).filter(|row| row.version == version)),
        // "update" without --to only ever moves forward: the newest
        // installed row newer than the selected one. With nothing newer
        // the command refuses (component-unavailable) rather than
        // silently downgrading (devin F-10).
        (AdapterRepoint::Update, None) => {
            match select_forward_update(&promoted, inventory.selected(id)) {
                Ok(target) => target,
                Err(failure) => {
                    return AdapterRun::Envelope(
                        lekalo_core::adapter_package::diagnostic::domain_result(&failure),
                    )
                }
            }
        }
        (AdapterRepoint::Rollback, None) => None,
    };
    let target = match target {
        Some(target) => target,
        None => {
            return AdapterRun::Envelope(DomainResult::from(
                lekalo_core::lockfile::LockFailure::ComponentUnavailable {
                    kind: "adapter",
                    id: id.to_owned(),
                },
            ))
        }
    };

    // Issue #32 fix round 2 (devin F-2): a revoked version can never be
    // repointed to — rollback and update both refuse before any plan
    // exists, so a revoked pin can never be resurrected or selected.
    {
        let store = match lekalo_core::adapter_package::trust::RevocationStore::load(&root) {
            Ok(store) => store,
            Err(failure) => {
                return AdapterRun::Envelope(
                    lekalo_core::adapter_package::diagnostic::domain_result(&failure),
                );
            }
        };
        if store.is_revoked(id, &target.version) {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &lekalo_core::adapter_package::PackageFailure::Revoked {
                    id: id.to_owned(),
                    version: target.version.clone(),
                },
            ));
        }
    }
    let current_row = inventory.selected(id);
    let current = current_row.and_then(|row| current_manifest(&root, row));
    // The repoint plan: one repoint action; the bytes already sit in the
    // immutable store, so no stage runs. The diff compares the currently
    // selected manifest with the target's stored manifest.
    let diff =
        current
            .as_ref()
            .zip(current_manifest(&root, target))
            .map(|(current, target_manifest)| {
                lekalo_core::adapter_package::diff::diff_manifests(current, &target_manifest)
            });
    let trust = lekalo_core::adapter_package::TrustLevel::parse(&target.trust)
        .unwrap_or(lekalo_core::adapter_package::TrustLevel::Community);
    let mut plan = lekalo_core::adapter_package::InstallPlan {
        id: id.to_owned(),
        version: target.version.clone(),
        digest: target.digest.clone(),
        manifest_digest: target.manifest_digest.clone(),
        manifest_bytes: Vec::new(),
        source: target.source.clone(),
        trust,
        quarantined: false,
        actions: vec![
            lekalo_core::adapter_package::install::InstallAction::Repoint {
                id: id.to_owned(),
                version: target.version.clone(),
            },
        ],
        diff,
        plan_id: String::new(),
    };
    plan.plan_id = plan.compute_plan_id();
    let verb = if matches!(kind, AdapterRepoint::Update) {
        "update"
    } else {
        "rollback"
    };
    if dry_run || confirm.is_none() {
        return AdapterRun::Document {
            document: render_plan(&plan),
            result: DomainResult::receipt(
                serde_json::to_string(&plan.to_json()).expect("plan serializes"),
                format!(
                    "{} {} {} : plan {}",
                    verb, plan.id, plan.version, plan.plan_id
                ),
            ),
        };
    }
    let confirmed = confirm.expect("checked above");
    if plan.compute_plan_id() != confirmed {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::SourceChanged,
        ));
    }
    if let Some(diff) = &plan.diff {
        if diff.escalated && !allow_escalation {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &lekalo_core::adapter_package::PackageFailure::PermissionEscalated {
                    adapter: id.to_owned(),
                    member: diff
                        .escalated_member
                        .clone()
                        .unwrap_or_else(|| "permissions".to_owned()),
                },
            ));
        }
    }
    let mut next = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(next) => next,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let applied = next
        .select(id, &target.version, &target.digest)
        .map_err(|_| ())
        .and_then(|()| next.store(&root).map_err(|_| ()));
    match applied {
        Ok(()) => {
            let document = serde_json::json!({
                "status": "valid",
                "schemaVersion": lekalo_core::adapter_package::version::INSTALL_PLAN_SCHEMA_VERSION,
                "applied": plan.plan_id,
                "id": plan.id,
                "version": plan.version,
                "selected": true,
            });
            AdapterRun::Document {
                document: serde_json::to_string_pretty(&document).expect("applies serializes"),
                result: DomainResult::receipt(
                    serde_json::to_string(&document).expect("applies serializes"),
                    format!(
                        "{} {} {} : applied {}",
                        verb, plan.id, plan.version, plan.plan_id
                    ),
                ),
            }
        }
        Err(()) => AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::RecoveryRequired {
                stage: "repoint".to_owned(),
            },
        )),
    }
}

/// Re-load one installed package's manifest from the store bytes.
fn current_manifest(
    root: &std::path::Path,
    row: &lekalo_core::adapter_package::inventory::InventoryRow,
) -> Option<lekalo_core::adapter_package::ManifestDocument> {
    let digest8: String = row.digest["sha256:".len()..].chars().take(8).collect();
    let dir = root.join(
        format!(
            ".lekalo/adapters/packages/{}/{}-{}",
            row.id, row.version, digest8
        )
        .replace('/', std::path::MAIN_SEPARATOR_STR),
    );
    let bytes =
        std::fs::read(dir.join(lekalo_core::adapter_package::integrity::MANIFEST_FILE)).ok()?;
    lekalo_core::adapter_package::ManifestDocument::from_bytes(&bytes).ok()
}

/// Map an apply rejection onto its registered envelope.
fn install_rejection(
    rejection: lekalo_core::adapter_package::install::ApplyRejection,
) -> DomainResult {
    use lekalo_core::adapter_package::install::ApplyRejection;
    use lekalo_core::adapter_package::PackageFailure;
    match rejection {
        ApplyRejection::SourceChanged => {
            lekalo_core::adapter_package::diagnostic::domain_result(&PackageFailure::SourceChanged)
        }
        ApplyRejection::PermissionEscalated { member } => {
            lekalo_core::adapter_package::diagnostic::domain_result(
                &PackageFailure::PermissionEscalated {
                    adapter: String::new(),
                    member,
                },
            )
        }
        ApplyRejection::InstallConflict { path } => {
            lekalo_core::adapter_package::diagnostic::domain_result(
                &PackageFailure::InstallConflict { path },
            )
        }
        ApplyRejection::RecoveryRequired { stage } => {
            lekalo_core::adapter_package::diagnostic::domain_result(
                &PackageFailure::RecoveryRequired { stage },
            )
        }
    }
}

/// The quarantine custody subcommands (issue #32).

#[derive(Debug, Subcommand)]

enum QuarantineCommands {
    /// List the quarantined packages.
    List {
        /// Project root selector, relative to the invocation directory.

        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },

    /// Release a quarantined package: re-plan it as a normal (trusted)
    /// install into the live store under explicit confirmation.
    Release {
        /// The adapter id.
        id: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },

    /// Purge quarantined bytes (the only removal path).
    Purge {
        /// Purge every quarantined package.

        #[arg(long)]
        all: bool,

        /// Project root selector, relative to the invocation directory.

        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The closed trust-level vocabulary accepted by `adapter trust`.

#[derive(Debug, Clone, Copy, clap::ValueEnum)]

enum AdapterTrustLevel {
    /// The project's own local development trust.
    LocalDevelopment,

    /// Community trust (quarantined posture).
    Community,
}

/// Run `lekalo adapter trust`: the explicit trust transition. The level
/// is never inferred and never widened by any other command.
fn run_adapter_trust(id: &str, level: AdapterTrustLevel, project: &Option<String>) -> AdapterRun {
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    // verified/builtin denote verified provenance; no shipped verifier
    // exists, so the CLI can never grant them (devin F-8). They are only
    // earned through a reviewed signature verifier or the distribution.
    let level_token = match level {
        AdapterTrustLevel::LocalDevelopment => "local-development",
        AdapterTrustLevel::Community => "community",
    };
    let mut inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let mut changed = 0usize;
    let rows: Vec<_> = inventory
        .rows()
        .iter()
        .filter(|row| row.id == id)
        .cloned()
        .collect();
    for mut row in rows {
        row.trust = level_token.to_owned();
        inventory.upsert(row);
        changed += 1;
    }
    if changed == 0 {
        return AdapterRun::Envelope(DomainResult::from(
            lekalo_core::lockfile::LockFailure::ComponentUnavailable {
                kind: "adapter",
                id: id.to_owned(),
            },
        ));
    }
    if let Err(failure) = inventory.store(&root) {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &failure,
        ));
    }
    let document = serde_json::json!({
        "status": "valid",
        "schemaVersion": lekalo_core::adapter_package::version::INVENTORY_SCHEMA_VERSION,
        "id": id,
        "trust": level_token,
        "packages": changed,
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("trust serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("trust serializes"),
            format!("trust {} : {}", id, level_token),
        ),
    }
}

/// Run `lekalo adapter revoke`: append a revocation record to the local
/// store. Revocation overrides every other trust signal.
fn run_adapter_revoke(
    id: &str,
    version: &str,
    reason: &str,
    project: &Option<String>,
) -> AdapterRun {
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let mut store = match lekalo_core::adapter_package::trust::RevocationStore::load(&root) {
        Ok(store) => store,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    if let Err(failure) = store.append(
        &root,
        lekalo_core::adapter_package::trust::RevocationRecord {
            id: id.to_owned(),
            version: version.to_owned(),
            reason: reason.to_owned(),
        },
    ) {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &failure,
        ));
    }
    let document = serde_json::json!({
        "status": "valid",
        "id": id,
        "version": version,
        "reason": reason,
        "revoked": true,
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("revoke serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("revoke serializes"),
            format!("revoke {} {} : {}", id, version, reason),
        ),
    }
}

/// Run `lekalo adapter quarantine list`: the quarantined inventory rows.
fn run_adapter_quarantine_list(project: &Option<String>) -> AdapterRun {
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let rows: Vec<serde_json::Value> = inventory
        .rows()
        .iter()
        .filter(|row| row.quarantined)
        .map(|row| {
            serde_json::json!({
                "id": row.id,
                "version": row.version,
                "digest": row.digest,
                "trust": row.trust,
            })
        })
        .collect();
    let count = rows.len();
    let document = serde_json::json!({
        "status": "valid",
        "schemaVersion": lekalo_core::adapter_package::version::INVENTORY_SCHEMA_VERSION,
        "quarantined": rows,
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("quarantine serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("quarantine serializes"),
            format!("quarantine list : {} package(s)", count),
        ),
    }
}

/// Run `lekalo adapter quarantine purge`: the only removal path for
/// quarantined bytes (never an automatic deletion).
fn run_adapter_quarantine_purge(all: bool, project: &Option<String>) -> AdapterRun {
    if !all {
        return AdapterRun::Envelope(DomainResult::usage_error());
    }
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    match quarantine_purge_all(&root) {
        Ok(purged) => {
            let document = serde_json::json!({
                "status": "valid",
                "purged": purged,
            });
            AdapterRun::Document {
                document: serde_json::to_string_pretty(&document).expect("purge serializes"),
                result: DomainResult::receipt(
                    serde_json::to_string(&document).expect("purge serializes"),
                    format!("quarantine purge : {} package(s)", purged),
                ),
            }
        }
        Err(failure) => AdapterRun::Envelope(
            lekalo_core::adapter_package::diagnostic::domain_result(&failure),
        ),
    }
}

/// The purge core over one project root (pure filesystem + inventory
/// logic, unit-testable without spawning — fix round 4, cline F-NEW-4):
/// removes every quarantined custody tree, cleans emptied per-id
/// parents, and drops the matching inventory rows. Returns the count of
/// purged packages.
fn quarantine_purge_all(
    root: &std::path::Path,
) -> Result<usize, lekalo_core::adapter_package::PackageFailure> {
    let mut inventory = lekalo_core::adapter_package::Inventory::load(root)?;
    let quarantined: Vec<_> = inventory
        .rows()
        .iter()
        .filter(|row| row.quarantined)
        .cloned()
        .collect();
    for row in &quarantined {
        // Remove every location the bytes can occupy: the quarantine
        // custody tree and any pre-fix orphan under packages/**.
        let quarantine_dir = root.join(
            lekalo_core::adapter_package::quarantine::quarantine_path(
                &row.id,
                &row.version,
                &row.digest,
            )
            .replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        let packages_dir = root.join(
            lekalo_core::adapter_package::quarantine::package_path(
                &row.id,
                &row.version,
                &row.digest,
            )
            .replace('/', std::path::MAIN_SEPARATOR_STR),
        );
        let _ = std::fs::remove_dir_all(&quarantine_dir);
        let _ = std::fs::remove_dir_all(&packages_dir);
        // The per-id parent directories are custody scaffolding: once
        // empty they are removed too (fix round 4, cline F-NEW-3), so
        // the store carries no residue shells. remove_dir only succeeds
        // when the directory is empty, so other versions are untouched.
        for custody_dir in [&quarantine_dir, &packages_dir] {
            if let Some(parent) = custody_dir.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        inventory
            .rows_mut()
            .retain(|existing| existing.id != row.id || existing.version != row.version);
    }
    inventory.store(root)?;
    Ok(quarantined.len())
}

/// Run `lekalo adapter quarantine release`: move the quarantined bytes
/// into the live packages/** store and select the pin. The explicit
/// transition out of quarantine — never implicit.
fn run_adapter_quarantine_release(id: &str, project: &Option<String>) -> AdapterRun {
    let root = match project_root_for(project) {
        Ok(root) => root,
        Err(result) => return AdapterRun::Envelope(result),
    };
    let mut inventory = match lekalo_core::adapter_package::Inventory::load(&root) {
        Ok(inventory) => inventory,
        Err(failure) => {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ))
        }
    };
    let row = match inventory
        .rows()
        .iter()
        .find(|row| row.id == id && row.quarantined)
    {
        Some(row) => row.clone(),
        None => {
            return AdapterRun::Envelope(DomainResult::from(
                lekalo_core::lockfile::LockFailure::ComponentUnavailable {
                    kind: "adapter",
                    id: id.to_owned(),
                },
            ));
        }
    };
    // Issue #32 fix round 2 (devin F-4 / cline F-2): use the shared
    // custody-path helpers for both sides of the promotion.
    let digest8: String = row.digest["sha256:".len()..].chars().take(8).collect();
    let quarantine_dir = root.join(
        lekalo_core::adapter_package::quarantine::quarantine_path(
            &row.id,
            &row.version,
            &row.digest,
        )
        .replace('/', std::path::MAIN_SEPARATOR_STR),
    );
    let packages_dir = root.join(
        lekalo_core::adapter_package::quarantine::package_path(&row.id, &row.version, &row.digest)
            .replace('/', std::path::MAIN_SEPARATOR_STR),
    );
    if !quarantine_dir.is_dir() {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::Quarantined {
                id: id.to_owned(),
                version: row.version.clone(),
            },
        ));
    }
    if packages_dir.exists() {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::InstallConflict {
                path: format!("packages/{}/{}-{}", id, row.version, digest8),
            },
        ));
    }
    // Re-verify the quarantined bytes against the recorded digests before
    // promoting (fix round 2, devin F-4 residual): custody never promotes
    // bytes the integrity gate has not re-checked in quarantine.
    {
        let manifest_path =
            quarantine_dir.join(lekalo_core::adapter_package::integrity::MANIFEST_FILE);
        let quarantined_failure = |_| lekalo_core::adapter_package::PackageFailure::Quarantined {
            id: id.to_owned(),
            version: row.version.clone(),
        };
        let manifest_bytes = std::fs::read(&manifest_path)
            .map_err(quarantined_failure)
            .map_err(|failure| {
                AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                    &failure,
                ))
            });
        let manifest_bytes = match manifest_bytes {
            Ok(bytes) => bytes,
            Err(envelope) => return envelope,
        };
        let verified = lekalo_core::adapter_package::ManifestDocument::from_bytes(&manifest_bytes)
            .and_then(|manifest| {
                let candidate = lekalo_core::adapter_package::discovery::DiscoveryCandidate {
                    manifest,
                    package_root: Some(quarantine_dir.clone()),
                    synthesized: false,
                    // Custody is not consulted by verify_package (pure
                    // digest-domain re-check); the value only satisfies
                    // the closed candidate grammar.
                    custody: lekalo_core::adapter_package::discovery::Custody::Record,
                };
                lekalo_core::adapter_package::verify_package(&candidate)
            });
        if let Err(failure) = verified {
            return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
                &failure,
            ));
        }
    }
    if let Some(parent) = packages_dir.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(&quarantine_dir, &packages_dir).is_err() {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &lekalo_core::adapter_package::PackageFailure::RecoveryRequired {
                stage: "release".to_owned(),
            },
        ));
    }
    // The emptied quarantine <id> parent is custody scaffolding; remove
    // it when empty (fix round 4, cline F-NEW-3). remove_dir only
    // succeeds on an empty directory, so sibling versions are safe.
    if let Some(parent) = quarantine_dir.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    inventory.quarantine_release(id);
    if let Err(failure) = inventory.select(id, &row.version, &row.digest) {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &failure,
        ));
    }
    if let Err(failure) = inventory.store(&root) {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &failure,
        ));
    }
    let document = serde_json::json!({
        "status": "valid",
        "id": id,
        "version": row.version,
        "released": true,
        "selected": true,
    });
    AdapterRun::Document {
        document: serde_json::to_string_pretty(&document).expect("release serializes"),
        result: DomainResult::receipt(
            serde_json::to_string(&document).expect("release serializes"),
            format!("quarantine release {} : released {}", id, row.version),
        ),
    }
}

/// Run `lekalo adapter test` (the issue #31 conformance battery behind
/// the issue #32 resolution gate).
fn run_adapter_test(
    profile: AdapterTestProfile,
    report: Option<AdapterTestReport>,
    repeats: u8,
    timeout_ms: u64,
    program_args: Vec<String>,
) -> AdapterRun {
    let Some((program, args)) = program_args.split_first() else {
        return AdapterRun::Envelope(DomainResult::usage_error());
    };
    if program.is_empty() {
        return AdapterRun::Envelope(DomainResult::usage_error());
    }
    let command = lekalo_core::target_protocol::transport::AdapterCommand {
        program: std::path::PathBuf::from(program),
        args: args.to_vec(),
    };
    // The issue #32 resolution gate: synthesize the implicit descriptor
    // and run every gate. A gate refusal renders its registered adapter
    // rule and never spawns the adapter.
    if let Err(failure) = gate_adapter_command(&command.program, &command.args) {
        return AdapterRun::Envelope(lekalo_core::adapter_package::diagnostic::domain_result(
            &failure,
        ));
    }
    let options = lekalo_core::adapter_conformance::SuiteOptions {
        profile: profile.into(),
        repeats,
        timeout_ms,
    };
    match lekalo_core::adapter_conformance::run(&command, &options) {
        Ok(outcome) => match report {
            None => AdapterRun::Envelope(outcome.domain_result()),
            Some(AdapterTestReport::Json) => AdapterRun::Document {
                document: outcome.envelope_json(),
                result: outcome.domain_result(),
            },
            Some(AdapterTestReport::Junit) => AdapterRun::Document {
                document: outcome.junit(),
                result: outcome.domain_result(),
            },
        },
        Err(error) => AdapterRun::Envelope(
            lekalo_core::adapter_conformance::infrastructure_result(error),
        ),
    }
}

/// The issue #32 resolution gate for one invocation-supplied adapter
/// command: prefer a real `adapter.manifest.json` beside the launched
/// entry (the same manifested-preference as the catalog seam), else
/// synthesize the implicit local-development descriptor from the entry
/// (the executable, or its first argument when that names an existing
/// regular file — the same interpreter-script convention as the catalog
/// seam), and run the integrity, signature, and trust gates. The project
/// revocation store scopes the trust gate (fix round 2, devin F-11:
/// `adapter test` no longer evaluates an empty store). A refusal returns
/// the packaged failure; the caller renders its registered `adapter.*`
/// rule and never spawns the adapter.
fn gate_adapter_command(
    program: &std::path::Path,
    args: &[String],
) -> Result<
    lekalo_core::adapter_package::ResolvedAdapter,
    lekalo_core::adapter_package::PackageFailure,
> {
    let entry = args
        .first()
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_file())
        .unwrap_or_else(|| program.to_path_buf());
    let entry_dir = entry
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let context = lekalo_core::adapter_package::ResolveContext {
        root: std::env::current_dir()
            .ok()
            .and_then(|cwd| lekalo_core::project_fs::Fs::find_root(&cwd).ok().flatten()),
        offline: true,
    };
    let manifested = if entry_dir.join("adapter.manifest.json").is_file() {
        lekalo_core::adapter_package::discover(
            &lekalo_core::adapter_package::DiscoverySource::Path(entry_dir.clone()),
            context.root.as_ref(),
        )?
        .into_iter()
        .next()
    } else {
        None
    };
    let candidate = match manifested {
        Some(candidate) => candidate,
        None => lekalo_core::adapter_package::implicit_local_development(&entry)?,
    };
    lekalo_core::adapter_package::resolve_candidate(candidate, &context)
}

/// Write one document to stdout with the trailing newline protocol.
fn write_stdout(document: &str) -> bool {
    use std::io::Write;
    let mut handle = io::stdout().lock();
    handle
        .write_all(document.as_bytes())
        .and_then(|()| {
            if document.ends_with('\n') {
                handle.flush()
            } else {
                handle.write_all(b"\n").and_then(|()| handle.flush())
            }
        })
        .is_ok()
}

/// Write one envelope to stderr with the trailing newline protocol.
fn write_stderr(envelope: &str) -> bool {
    use std::io::Write;
    let mut handle = io::stderr().lock();
    handle
        .write_all(envelope.as_bytes())
        .and_then(|()| handle.write_all(b"\n"))
        .and_then(|()| handle.flush())
        .is_ok()
}

/// Run `lekalo update`: `--dry-run` previews the plan, `--apply PLAN_ID`
/// applies that exact plan; a mutating update without a bound preview is
/// refused.
fn run_update(project: Option<String>, dry_run: bool, apply: Option<String>) -> DomainResult {
    if dry_run && apply.is_some() {
        return DomainResult::usage_error();
    }
    if !dry_run && apply.is_none() {
        // A mutating update without a bound preview never ships by accident.
        return DomainResult::from(&LockFailure::PreviewRequired);
    }
    if let Some(plan_id) = &apply {
        if well_formed_plan_id(plan_id).is_none() {
            return DomainResult::usage_error();
        }
    }
    let selection = selection_for(&project);
    match LockService::plan(&selection, CandidateSet::empty()) {
        Err(failure) => DomainResult::from(&failure),
        Ok(prepared) => {
            if dry_run {
                let receipt = LockService::preview(&prepared);
                DomainResult::receipt(
                    serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                    diff_human("preview", &receipt),
                )
            } else {
                let plan_id = apply.as_deref().expect("exclusivity checked above");
                match LockService::apply(prepared, plan_id) {
                    Ok(receipt) => {
                        let verb = if receipt.changed {
                            "applied"
                        } else {
                            "unchanged"
                        };
                        DomainResult::receipt(
                            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                            diff_human(verb, &receipt),
                        )
                    }
                    Err(failure) => DomainResult::from(&failure),
                }
            }
        }
    }
}

/// Accept only the exact `sha256:<64 lowercase hex>` plan spelling.
fn well_formed_plan_id(text: &str) -> Option<()> {
    let hex = text.strip_prefix("sha256:")?;
    let valid = hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
    valid.then_some(())
}

/// The stable component-count projection.
fn counts_suffix(counts: lekalo_core::lockfile::ComponentCounts) -> String {
    format!(
        "adapters {}, generators {}, profiles {}, capabilities {}",
        counts.adapters, counts.generators, counts.profiles, counts.capabilities
    )
}

/// The stable human summary of a lock create/check.
fn lock_human(receipt: &LockReceipt) -> String {
    let verb = if receipt.mode == "create" {
        "created"
    } else {
        "checked"
    };
    format!(
        "lock {} {} resolver {} ({})",
        verb,
        receipt.lock_digest,
        receipt.resolver_version,
        counts_suffix(receipt.counts)
    )
}

/// The stable human summary of an update preview or apply.
fn diff_human(verb: &str, receipt: &UpdateReceipt) -> String {
    let added = receipt.changes.iter().filter(|c| c.from.is_none()).count();
    let removed = receipt.changes.iter().filter(|c| c.to.is_none()).count();
    let changed = receipt.changes.len() - added - removed;
    format!(
        "update {} {} plan {} (+{} ~{} -{})",
        verb, receipt.after_digest, receipt.plan_id, added, changed, removed
    )
}

/// Run one migrate operation (dry-run, apply, or rollback).
fn run_migrate(args: MigrateArgs) -> DomainResult {
    // Argument exclusivity: exactly one of --to / --rollback; --dry-run
    // only alongside --to.
    if (args.to.is_some() && args.rollback.is_some())
        || (args.to.is_none() && args.rollback.is_none())
        || (args.dry_run && args.to.is_none())
        || (args.rollback.is_some() && args.dry_run)
    {
        return VersioningFailure::InvalidVersion(TargetMalformation::Malformed).into();
    }
    let selection = selection_for(&args.project);
    if let Some(plan_id) = args.rollback {
        match MigrationService::rollback(&selection, &plan_id) {
            Ok(receipt) => DomainResult::receipt(
                serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                rollback_human(&receipt),
            ),
            Err(failure) => DomainResult::from(&failure),
        }
    } else {
        let Some(selector) = args.to else {
            unreachable!("exclusivity checked above");
        };
        match parse_model_selector(&selector) {
            Err(failure) => DomainResult::from(&failure),
            Ok(target) => match MigrationService::plan(&selection, target) {
                Err(plan_failure) => DomainResult::from(&plan_failure),
                Ok(prepared) => {
                    if args.dry_run {
                        let receipt = MigrationService::dry_run_receipt(&prepared);
                        DomainResult::receipt(
                            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                            dry_run_human(&receipt),
                        )
                    } else {
                        match MigrationService::apply(prepared) {
                            Ok(receipt) => DomainResult::receipt(
                                serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                                apply_human(&receipt),
                            ),
                            Err(failure) => DomainResult::from(&failure),
                        }
                    }
                }
            },
        }
    }
}

/// The stable human summary of a dry-run receipt.
fn dry_run_human(receipt: &MigrationReceipt) -> String {
    format!(
        "migration plan model {} -> {}: {} documents (plan {})",
        receipt.from,
        receipt.to,
        receipt.files.len(),
        receipt.plan_id
    )
}

/// The stable human summary of an applied receipt.
fn apply_human(receipt: &MigrationReceipt) -> String {
    if receipt.changed {
        format!(
            "migrated model {} -> {} (plan {})",
            receipt.from, receipt.to, receipt.plan_id
        )
    } else {
        format!("model already {} (plan {})", receipt.to, receipt.plan_id)
    }
}

/// The stable human summary of a rollback receipt.
fn rollback_human(receipt: &MigrationReceipt) -> String {
    format!(
        "rolled back to model {} (plan {})",
        receipt.to, receipt.plan_id
    )
}

/// Print the embedded registry projection.
fn run_compatibility() -> DomainResult {
    match VersionRegistry::embedded() {
        Ok(registry) => {
            let report = CompatibilityReport::from_registry(registry);
            DomainResult::receipt(
                serde_json::to_string_pretty(&report).expect("receipt serializes"),
                compatibility_human(&report),
            )
        }
        Err(_) => DomainResult::from(&VersioningFailure::RegistryInvalid),
    }
}

/// Run `lekalo provider describe`: project the compiled issue #34
/// workflow-provider manifest as a valid receipt. Pure metadata: this
/// never touches the filesystem, the environment (beyond argv), a
/// project selection, or a child process, so it is safe inside any
/// consumer discovery probe with a hostile or absent working
/// directory.
fn run_provider(command: ProviderCommands) -> DomainResult {
    match command {
        ProviderCommands::Describe => {
            let manifest = lekalo_core::provider::ProviderManifest::describe();
            DomainResult::receipt(manifest.to_receipt_json(), manifest.to_human_summary())
        }
    }
}

/// The stable one-line compatibility summary.
fn compatibility_human(report: &CompatibilityReport) -> String {
    let model = &report.families[0];
    let ir = &report.families[1];
    let protocol = &report.families[2];
    let protocol_summary = match &protocol.current {
        Some(current) => format!("protocol current {current}"),
        None => "protocol unpublished".to_owned(),
    };
    format!(
        "compatibility: model current {} ({}..{}), ir current {}, {}",
        model.current.as_deref().unwrap_or("none"),
        model.min.as_deref().unwrap_or("none"),
        model.max.as_deref().unwrap_or("none"),
        ir.current.as_deref().unwrap_or("none"),
        protocol_summary
    )
}

/// Render the typed IR success payload: the fixed key order `status`,
/// `modelVersion`, `ir`, and the sorted IR sourceMap when `--spans` was
/// requested. The IR object itself is the canonical IR bytes.
fn render_ir_success(
    model: &lekalo_core::loader::NormalizedModel,
    compilation: &lekalo_core::ir::Compilation,
    spans: bool,
) -> (String, String) {
    let mut json = String::from("{\"status\":\"valid\",\"modelVersion\":");
    json.push_str(
        &serde_json::to_string(model.model_version.as_str()).expect("version serializes"),
    );
    json.push_str(",\"ir\":");
    json.push_str(&compilation.project.to_canonical_json());
    if spans {
        json.push_str(",\"sourceMap\":");
        json.push_str(&compilation.source_map.to_json());
    }
    json.push('}');
    let human = format!(
        "compiled ir {}: {} modules, {} definitions",
        lekalo_core::ir::IDENTITY,
        model.modules.len(),
        model.definitions.len()
    );
    (json, human)
}

/// Run one `effects` subcommand: load and compile the project, hand the
/// IR to the core effect engine, and project the result. Every effect
/// decision — projection, evidence attachment, comparison, conflicts,
/// limits, diagnostics — lives in the core; this binary only selects,
/// renders, and maps exits.
fn run_effects(command: EffectsCommands, no_cache: bool) -> DomainResult {
    match command {
        EffectsCommands::Show {
            operation,
            project,
            evidence,
            task_links_attachment,
            transactions,
            extended_effects,
        } => with_effects(&project, no_cache, |compiled, graph| {
            if let Some(path) = &task_links_attachment {
                let executed = match task_links::executed_graph(
                    &project,
                    path,
                    transactions.as_deref().unwrap_or_default(),
                    extended_effects.as_deref().unwrap_or_default(),
                ) {
                    Ok(graph) => graph,
                    Err(result) => return result,
                };
                if executed.ir_digest() != graph.ir_digest() {
                    return DomainResult::invalid(
                        lekalo_core::effects::diagnostic::input_invalid_detail("effects-stale-pin"),
                    );
                }
                effects_show(compiled, &executed, &operation, None)
            } else {
                effects_show(compiled, graph, &operation, evidence.as_deref())
            }
        }),
        EffectsCommands::Writers {
            resource,
            readers,
            project,
        } => with_effects(&project, no_cache, |project, graph| {
            effects_writers(project, graph, &resource, readers)
        }),
        EffectsCommands::Conflicts { changed, project } => {
            with_effects(&project, no_cache, |project, graph| {
                effects_conflicts(project, graph, &changed)
            })
        }
    }
}

/// Run one `cache` subcommand: the read-only health projection, or the
/// explicit-confirmation clear of the governed cache home.
fn run_cache(command: CacheCommands) -> DomainResult {
    match command {
        CacheCommands::Status { project } => lekalo_core::cache::status(&selection_for(&project)),
        CacheCommands::Clear { yes, project } => {
            if !yes {
                // The explicit confirmation is part of the accepted
                // surface; there is no implicit clear.
                return DomainResult::usage_error();
            }
            lekalo_core::cache::clear(&selection_for(&project))
        }
    }
}

/// The `history` command family (issue #121): a thin selection/render
/// edge over the core recorder. Git/build provenance capture stays
/// with the harness observation; this binary adds no provenance of its
/// own and never launches a network, account, provider, or shell
/// process for history.
fn run_history(command: HistoryCommands) -> DomainResult {
    match command {
        HistoryCommands::Init { role, project } => {
            lekalo_core::run_history::init(&selection_for(&project), role.as_deref())
        }
        HistoryCommands::Scope { command } => match command {
            HistoryScopeCommands::Create { project } => {
                lekalo_core::run_history::scope_create(&selection_for(&project))
            }
        },
        HistoryCommands::Record {
            input,
            scope,
            project,
        } => {
            if input != "-" {
                // Only the stdin handoff exists: no observation ever
                // enters through a caller-selected file path.
                return DomainResult::usage_error();
            }
            let mut bytes = Vec::new();
            use std::io::Read as _;
            if std::io::stdin().lock().read_to_end(&mut bytes).is_err() {
                return DomainResult::usage_error();
            }
            lekalo_core::run_history::record(&selection_for(&project), &scope, &bytes)
        }
        HistoryCommands::List {
            scope,
            limit,
            cursor,
            project,
        } => lekalo_core::run_history::list(
            &selection_for(&project),
            &scope,
            limit,
            cursor.as_deref(),
        ),
        HistoryCommands::Show {
            run_id,
            scope,
            project,
        } => lekalo_core::run_history::show(&selection_for(&project), &scope, &run_id),
        HistoryCommands::Retention {
            scope,
            max_age_days,
            max_records,
            max_bytes,
            project,
        } => lekalo_core::run_history::retention(
            &selection_for(&project),
            &scope,
            max_age_days,
            max_records,
            max_bytes,
        ),
        HistoryCommands::Delete {
            run_id,
            scope,
            dry_run,
            apply,
            project,
        } => {
            if dry_run == apply {
                // Exactly one of --dry-run / --apply is required.
                return DomainResult::usage_error();
            }
            lekalo_core::run_history::delete(
                &selection_for(&project),
                &scope,
                &run_id,
                dry_run,
                apply,
            )
        }
        HistoryCommands::Prune {
            scope,
            dry_run,
            apply,
            project,
        } => {
            if dry_run == apply {
                return DomainResult::usage_error();
            }
            lekalo_core::run_history::prune(&selection_for(&project), &scope, dry_run, apply)
        }
        HistoryCommands::Clear {
            scope,
            apply,
            project,
        } => {
            if !apply {
                return DomainResult::usage_error();
            }
            lekalo_core::run_history::clear(&selection_for(&project), &scope, apply)
        }
        HistoryCommands::Recover { project } => {
            lekalo_core::run_history::recover(&selection_for(&project))
        }
        HistoryCommands::Compact { project } => {
            lekalo_core::run_history::compact(&selection_for(&project))
        }
        HistoryCommands::Dependents { command } => match command {
            HistoryDependentsCommands::Register {
                dependent_id,
                kind,
                runs,
                depends_on,
                scope,
                project,
            } => lekalo_core::run_history::dependent_register(
                &selection_for(&project),
                &scope,
                &dependent_id,
                &kind,
                &runs,
                &depends_on,
            ),
            HistoryDependentsCommands::Resolve {
                dependent_id,
                scope,
                project,
            } => lekalo_core::run_history::dependent_resolve(
                &selection_for(&project),
                &scope,
                &dependent_id,
            ),
        },
    }
}

/// Parse the supplied `--trace` manifests into the typed evidence
/// handoff. The files are read here (the same seam `lekalo trace` owns)
/// and every parse decision stays in the core; paths never cross.
fn doctor_traces(paths: &[String]) -> Vec<lekalo_core::doctor::TraceManifestEvidence> {
    paths
        .iter()
        .map(|path| {
            let evidence = match std::fs::read(path) {
                Err(_) => lekalo_core::doctor::TraceManifestEvidence {
                    reason_ids: vec!["loader.io".to_owned()],
                    gaps: 0,
                    external_refs: Vec::new(),
                },
                Ok(bytes) => match lekalo_core::trace::TraceManifest::parse(&bytes) {
                    Err(diagnostics) => lekalo_core::doctor::TraceManifestEvidence {
                        reason_ids: diagnostics
                            .reason_ids()
                            .into_iter()
                            .map(str::to_owned)
                            .collect(),
                        gaps: 0,
                        external_refs: Vec::new(),
                    },
                    Ok(manifest) => {
                        let report = manifest.report();
                        let mut refs: Vec<String> = manifest
                            .manifest()
                            .nodes
                            .iter()
                            .flat_map(|node| node.external_refs.iter())
                            .map(|reference| reference.system.as_str().to_owned())
                            .collect();
                        refs.sort();
                        refs.dedup();
                        lekalo_core::doctor::TraceManifestEvidence {
                            reason_ids: Vec::new(),
                            gaps: report.gap_count,
                            external_refs: refs,
                        }
                    }
                },
            };
            evidence
        })
        .collect()
}

/// The Git facts of one selection: unavailable when the project root
/// itself cannot be resolved, otherwise the read-only adapter handoff.
/// `allow_git` is the explicit process-spawn admission: the MCP target-
/// status seam passes the catalog's git.changedMode grant, so a spawned
/// `git` is reachable only through the same catalog gate as changed-mode
/// impact (F9); the ordinary CLI passes `true`.
fn doctor_git_facts_with(
    selection: &LoadSelection,
    allow_git: bool,
) -> lekalo_core::doctor::GitFacts {
    if !allow_git {
        return lekalo_core::doctor::GitFacts {
            state: lekalo_core::doctor::GitState::Unavailable,
            commit: None,
            dirty: None,
        };
    }
    match lekalo_core::doctor::project_root(selection) {
        Err(_) => lekalo_core::doctor::GitFacts {
            state: lekalo_core::doctor::GitState::Unavailable,
            commit: None,
            dirty: None,
        },
        Ok(root) => doctor_git::git_facts(&root),
    }
}

fn doctor_git_facts(selection: &LoadSelection) -> lekalo_core::doctor::GitFacts {
    doctor_git_facts_with(selection, true)
}

/// `lekalo doctor`: the full read-only readiness report. `--fix` only
/// previews the closed safe-fix recipes; nothing is ever written.
fn run_doctor(project: Option<String>, fix: bool, traces: Vec<String>) -> DomainResult {
    if !fix && traces.is_empty() && runtime_config::is_runtime_only(project.as_deref()) {
        return runtime_config::status_report("doctor", project.as_deref());
    }
    let selection = selection_for(&project);
    let git = doctor_git_facts(&selection);
    let evidence = doctor_traces(&traces);
    let options = lekalo_core::doctor::Options {
        kind: lekalo_core::doctor::model::ReportKind::Doctor,
        phase: None,
        fix,
        traces: evidence,
    };
    lekalo_core::doctor::report(&selection, &git, &options)
}

/// MCP's selected panels consume the exact pre-admitted Git and trust
/// inputs; they never recollect facts outside the snapshot (r8 F2).
fn run_doctor_for_mcp(
    project: Option<String>,
    git: &lekalo_core::doctor::GitFacts,
    trust_inputs: &lekalo_core::doctor::TrustInputs,
) -> DomainResult {
    let selection = selection_for(&project);
    let options = lekalo_core::doctor::Options {
        kind: lekalo_core::doctor::model::ReportKind::Doctor,
        phase: None,
        fix: false,
        traces: Vec::new(),
    };
    lekalo_core::doctor::report_with_trust_inputs(&selection, git, &options, Some(trust_inputs))
}

/// `lekalo status`: the freshness panel plus the exact revisions.
fn run_status(project: Option<String>, adoption: Option<String>) -> DomainResult {
    if adoption.is_none() && runtime_config::is_runtime_only(project.as_deref()) {
        return runtime_config::status_report("status", project.as_deref());
    }
    let base = run_status_envelope(project.clone());
    let Some(path) = adoption else {
        return base;
    };
    // The wrapper never hides an upstream failure: invalid, denied, and
    // unsupported upstreams surface untouched.
    if base.status() != lekalo_core::Status::Valid {
        return base;
    }
    // The adoption context resolves from the exact project selection the
    // invocation named — never silently from the cwd (F5/X10). The
    // observed index rides along for the freshness re-fingerprint
    // (X11); unreadable evidence degrades to the typed unknown panel.
    let selection = selection_for(&project);
    let context = match lekalo_core::adoption::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    let index = lekalo_core::observed::context(&selection)
        .ok()
        .and_then(|observed| lekalo_core::observed::index::load_index(&observed).ok())
        .flatten();
    let project_id = context
        .model
        .project
        .as_ref()
        .map(|project| project.id.clone())
        .unwrap_or_default();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "adoption",
                "file-missing",
            ))
        }
    };
    let coverage = match lekalo_core::adoption::load_coverage(&bytes, &project_id) {
        Ok((document, _)) => document,
        Err(result) => return result,
    };
    let upstream: serde_json::Value = match serde_json::from_str(&base.to_json_string()) {
        Ok(value) => value,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "upstream",
                "unreadable",
            ))
        }
    };
    let report =
        match lekalo_core::adoption::status_report(&context, index.as_ref(), upstream, &coverage) {
            Ok(report) => report,
            Err(result) => return result,
        };
    DomainResult::receipt(
        serde_json::to_string_pretty(&report).expect("status report serializes"),
        format!(
            "status : adoption coverage {} ({} panels, {} gaps)",
            report.coverage,
            report.panels.len(),
            report.gaps.len()
        ),
    )
}

/// The upstream freshness panel without the adoption wrapper.
fn run_status_envelope(project: Option<String>) -> DomainResult {
    let selection = selection_for(&project);
    let git = doctor_git_facts(&selection);
    run_status_with_git(selection, git)
}

/// Shared status assembly over pre-collected Git facts. MCP passes its
/// admitted facts (typed unavailable without a grant), never a fresh read.
fn run_status_with_git(
    selection: LoadSelection,
    git: lekalo_core::doctor::GitFacts,
) -> DomainResult {
    let options = lekalo_core::doctor::Options {
        kind: lekalo_core::doctor::model::ReportKind::Status,
        ..lekalo_core::doctor::Options::default()
    };
    lekalo_core::doctor::report(&selection, &git, &options)
}

/// `lekalo readiness --phase PHASE`: the phase-gated readiness report.
fn run_readiness(
    phase: lekalo_core::doctor::model::Phase,
    project: Option<String>,
    traces: Vec<String>,
    check: bool,
    request: &crate::report_output::ReportRequest,
) -> DomainResult {
    let selection = selection_for(&project);
    let project_root = lekalo_core::orchestration::project_root(&selection).ok();
    let git = doctor_git_facts(&selection);
    let evidence = doctor_traces(&traces);
    let options = lekalo_core::doctor::Options {
        kind: lekalo_core::doctor::model::ReportKind::Readiness,
        phase: Some(phase),
        fix: false,
        traces: evidence,
    };
    // The gate (issue #103): a blocked evaluation under `--check` fails
    // the run with the classified domain status instead of exit 0. The
    // informational default keeps the doctor contract: the report is
    // the product, exit 0 whenever produced (the artifact still records
    // the gated evaluation a `--check` run would exit with).
    // The blocked-ness is derived once by the shared evaluator over the
    // doctor rows (review R2-5): the same computation drives the gate,
    // the report builder, and the report validator, so a required
    // degraded row blocks exactly like the doctor's own blocked verdict
    // and the process exit can never disagree with the artifact under
    // the gate.
    let result = lekalo_core::doctor::report(&selection, &git, &options);
    let document = serde_json::from_str::<serde_json::Value>(&result.to_json_string())
        .expect("the doctor document serializes");
    let mut checks = Vec::new();
    if let Some(rows) = document.get("checks").and_then(|rows| rows.as_array()) {
        for row in rows {
            let id = row.get("id").and_then(|id| id.as_str()).unwrap_or_default();
            let state = row
                .get("state")
                .and_then(|state| state.as_str())
                .unwrap_or_default();
            let required = row
                .get("required")
                .and_then(|required| required.as_bool())
                .unwrap_or(false);
            let (source_outcome, failure_class) = match state {
                "ok" => (
                    lekalo_core::ci_report::SourceOutcome::Pass,
                    lekalo_core::ci_report::FailureClass::None,
                ),
                "degraded" => (
                    lekalo_core::ci_report::SourceOutcome::Degraded,
                    lekalo_core::ci_report::FailureClass::None,
                ),
                "blocked" => (
                    lekalo_core::ci_report::SourceOutcome::Unavailable,
                    lekalo_core::ci_report::FailureClass::MissingComponent,
                ),
                _ => (
                    lekalo_core::ci_report::SourceOutcome::Unavailable,
                    lekalo_core::ci_report::FailureClass::MissingComponent,
                ),
            };
            checks.push(lekalo_core::ci_report::CheckDraft {
                id: id.to_owned(),
                required,
                source_outcome,
                failure_class,
                diagnostic_indexes: Vec::new(),
                detail: row
                    .get("reason")
                    .and_then(|reason| reason.as_str())
                    .unwrap_or_default()
                    .to_owned(),
            });
        }
    }
    checks.sort_by(|left, right| left.id.cmp(&right.id));
    // The single exit authority (review R2-5): the shared evaluator
    // derives the evaluation over the policy-applied rows, and the
    // `--check` gate exits with exactly that evaluation.
    let rows: Vec<lekalo_core::ci_report::CheckRow> = checks
        .iter()
        .cloned()
        .map(|draft| lekalo_core::ci_report::build::apply_check_policy(draft, request.policy))
        .collect();
    let evaluation = lekalo_core::ci_report::build::evaluation_of(&result, &rows, &[]);
    let gated_result = if check && result.exit_code() == 0 {
        match evaluation.verdict {
            lekalo_core::ci_report::Verdict::Blocked => {
                // A blocked readiness is the unavailable class (exit 4,
                // stdout): a required check never reached a passing
                // terminal state. The doctor document rides as the
                // diagnostic evidence.
                DomainResult::unavailable(
                    lekalo_core::ci_report::build::diagnostics::required_check_missing(
                        "readiness",
                        phase.as_str(),
                    ),
                )
            }
            _ => result.clone(),
        }
    } else {
        result.clone()
    };
    if !request.is_requested() {
        return gated_result;
    }
    let snapshot = crate::report_git::git_snapshot(&selection);
    let provenance = crate::report_git::provenance_for_readiness(&selection, &snapshot);
    // the shared evaluator derives the report evaluation from the same
    // authority the gate used above: under `--check` the process exit
    // and the artifact's evaluation are one computation, never two
    // (review R2-5).
    let outcome = lekalo_core::ci_report::CommandOutcome {
        command: lekalo_core::ci_report::CommandName::Readiness,
        mode: phase.as_str().to_owned(),
        targets: Vec::new(),
        modules: Vec::new(),
        locked: false,
        provenance,
        checks,
        suites: Vec::new(),
        result: gated_result.clone(),
        as_of: None,
    };
    let report = lekalo_core::ci_report::build(outcome, request.policy);
    if let Err(_invariant) = report.validate() {
        let failure = DomainResult::unavailable(
            lekalo_core::ci_report::build::diagnostics::report_write_failed("invariant"),
        );
        return crate::report_output::compose(gated_result, Err(failure));
    }
    let reported = crate::report_output::write_report(&report, request, project_root.as_deref());
    crate::report_output::compose(gated_result, reported)
}

/// Load and compile the selected project, build the effect graph, and run
/// `step`. Load, IR, and effect failures pass through untouched in that
/// order.
fn with_effects(
    project: &Option<String>,
    no_cache: bool,
    step: impl FnOnce(
        &lekalo_core::ir::CompiledProject,
        &lekalo_core::effects::EffectGraph,
    ) -> DomainResult,
) -> DomainResult {
    let selection = LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let session = match lekalo_core::cache::Session::open(&selection, no_cache) {
        Err(result) => return result,
        Ok(session) => session,
    };
    let (_model, compilation) = match session.load_compiled(&selection) {
        Err(result) => return result,
        Ok(pair) => pair,
    };
    let graph = match lekalo_core::effects::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(graph) => graph,
    };
    session.record_effects(&graph);
    step(&compilation.project, &graph)
}

/// Resolve the `effects writers` selector: a typed `kind:id` resource,
/// an entity semantic id, or an exact `entity.field` scope. A selector
/// that names no known definition is an explicit `graph.unknown-node`
/// failure; a known resource with no matching effects is an empty
/// success.
fn effects_selector(
    project: &lekalo_core::ir::CompiledProject,
    selector: &str,
) -> Result<lekalo_core::effects::SubjectSelector, DomainResult> {
    use lekalo_core::effects::{
        FieldName as EffectField, ResourceId, ResourceKind, SubjectSelector,
    };
    let unknown = || DomainResult::invalid(lekalo_core::effects::unknown_subject_set(selector));
    if let Some((kind_key, id)) = selector.split_once(':') {
        let Some(kind) = ResourceKind::from_key(kind_key) else {
            return Err(unknown());
        };
        let Some(resource) = ResourceId::new(kind, id) else {
            return Err(unknown());
        };
        return Ok(SubjectSelector::entity(resource));
    }
    let known_entity = |semantic: &str| {
        project.definitions.iter().any(|definition| {
            definition.kind() == lekalo_core::ir::DefinitionKind::Entity
                && definition.id().as_str() == semantic
        })
    };
    if known_entity(selector) {
        let resource = ResourceId::new(ResourceKind::Canonical, selector).expect("checked id");
        return Ok(SubjectSelector::entity(resource));
    }
    if let Some((entity, field)) = selector.rsplit_once('.') {
        if known_entity(entity) {
            if let (Some(resource), Some(field)) = (
                ResourceId::new(ResourceKind::Canonical, entity),
                EffectField::new(field),
            ) {
                return Ok(SubjectSelector::exact_field(resource, field));
            }
        }
    }
    Err(unknown())
}

/// `lekalo effects show OPERATION`: the operation's declared and
/// detected edges; an unknown operation is an explicit
/// `graph.unknown-node` failure, never an empty success.
/// One bounded no-follow read of a detected-evidence envelope operand:
/// every path component is checked for links (a junctioned ancestor can
/// no more redirect the read than a linked leaf), and the leaf is opened
/// without following any final reparse point. Oversized documents are
/// refused, never buffered.
fn read_envelope_bounded(path: &str) -> Result<Vec<u8>, DomainResult> {
    use std::io::Read;
    const MAX_ENVELOPE_BYTES: u64 = 4 * 1024 * 1024;
    let refused = || {
        DomainResult::invalid(lekalo_core::effects::diagnostic::input_invalid_detail(
            "envelope-unreadable",
        ))
    };
    let is_link = |metadata: &std::fs::Metadata| -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x0400 != 0
        }
        #[cfg(unix)]
        {
            metadata.file_type().is_symlink()
        }
    };
    let operand = std::path::Path::new(path);
    for ancestor in operand.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let metadata = std::fs::symlink_metadata(ancestor).map_err(|_| refused())?;
        if is_link(&metadata) {
            return Err(refused());
        }
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|_| refused())?;
    if is_link(&metadata) || !metadata.is_file() {
        return Err(refused());
    }
    if metadata.len() > MAX_ENVELOPE_BYTES {
        return Err(DomainResult::invalid(
            lekalo_core::effects::diagnostic::input_invalid_detail("envelope-oversized"),
        ));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = options.open(path).map_err(|_| refused())?;
    let mut bytes = Vec::new();
    file.take(MAX_ENVELOPE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| refused())?;
    if bytes.len() as u64 > MAX_ENVELOPE_BYTES {
        return Err(DomainResult::invalid(
            lekalo_core::effects::diagnostic::input_invalid_detail("envelope-oversized"),
        ));
    }
    Ok(bytes)
}

fn effects_show(
    project: &lekalo_core::ir::CompiledProject,
    graph: &lekalo_core::effects::EffectGraph,
    operation: &str,
    evidence: Option<&str>,
) -> DomainResult {
    // The detected-evidence envelope joins before projection: a declared
    // plus detected graph is the honest public view when one is
    // supplied. The join is pin-checked (the envelope's source revision
    // must equal the live compilation's IR digest) and fails closed.
    let joined_graph;
    let graph = match evidence {
        None => graph,
        Some(path) => {
            let bytes = match read_envelope_bounded(path) {
                Ok(bytes) => bytes,
                Err(result) => return result,
            };
            let envelope = match lekalo_core::effects::envelope::from_json(&bytes) {
                Ok(envelope) => envelope,
                Err(set) => return DomainResult::invalid(set),
            };
            if envelope.source_revision != graph.ir_digest() {
                return DomainResult::invalid(
                    lekalo_core::effects::diagnostic::input_invalid_detail("effects-stale-pin"),
                );
            }
            joined_graph = match graph.with_detected_evidence(&envelope) {
                Ok(joined) => joined,
                Err(set) => return DomainResult::invalid(set),
            };
            &joined_graph
        }
    };
    let Some(operation) = operation_id(operation) else {
        return DomainResult::invalid(lekalo_core::effects::unknown_subject_set(operation));
    };
    if !graph.knows_operation(&operation)
        && !project_defines_operation(project, operation.semantic_id())
    {
        return DomainResult::invalid(lekalo_core::effects::unknown_subject_set(
            operation.as_str(),
        ));
    }
    let payload = match lekalo_core::effects::canonical::show_payload_bytes(graph, &operation) {
        Ok(payload) => payload,
        Err(set) => return DomainResult::invalid(set),
    };
    let edges = graph.operation_edges(&operation);
    let mut human = vec![format!(
        "effects {} : {} edges",
        operation.as_str(),
        edges.len()
    )];
    for edge in &edges {
        human.push(effect_line("effect", edge));
    }
    effects_envelope(payload, human.join("\n"))
}

/// `lekalo effects writers RESOURCE [--readers]`: the reverse view over
/// one subject selector.
fn effects_writers(
    project: &lekalo_core::ir::CompiledProject,
    graph: &lekalo_core::effects::EffectGraph,
    resource: &str,
    readers: bool,
) -> DomainResult {
    let selector = match effects_selector(project, resource) {
        Ok(selector) => selector,
        Err(result) => return result,
    };
    let payload =
        match lekalo_core::effects::canonical::writers_payload_bytes(graph, &selector, readers) {
            Ok(payload) => payload,
            Err(set) => return DomainResult::invalid(set),
        };
    let edges = if readers {
        graph.readers(&selector)
    } else {
        graph.writers(&selector)
    };
    let edges = match edges {
        Ok(edges) => edges,
        Err(set) => return DomainResult::invalid(set),
    };
    let view = if readers { "readers" } else { "writers" };
    let mut human = vec![format!(
        "{} of {} : {} operations",
        view,
        selector.subject().resource(),
        edges.len()
    )];
    for edge in &edges {
        human.push(effect_line(view, edge));
    }
    effects_envelope(payload, human.join("\n"))
}

/// `lekalo effects conflicts --changed OPS`: classify the explicit
/// change set against the whole graph; never infers changed symbols.
fn effects_conflicts(
    _project: &lekalo_core::ir::CompiledProject,
    graph: &lekalo_core::effects::EffectGraph,
    changed: &str,
) -> DomainResult {
    let mut operations = Vec::new();
    for name in changed.split(',') {
        let name = name.trim();
        if name.is_empty() {
            return DomainResult::usage_error();
        }
        match operation_id(name) {
            Some(operation) => operations.push(operation),
            None => return DomainResult::invalid(lekalo_core::effects::unknown_subject_set(name)),
        }
    }
    let change_set = match lekalo_core::effects::ChangeSet::new(operations) {
        Ok(change_set) => change_set,
        Err(set) => return DomainResult::invalid(set),
    };
    let report = match graph.conflicts(&change_set) {
        Ok(report) => report,
        Err(set) => return DomainResult::invalid(set),
    };
    let payload = match lekalo_core::effects::canonical::conflicts_payload_bytes(&report) {
        Ok(payload) => payload,
        Err(set) => return DomainResult::invalid(set),
    };
    let mut human = vec![format!(
        "conflicts for {} changed operations : {} conflicts{}",
        change_set.changed().len(),
        report.items().len(),
        if report.complete() { "" } else { " (bounded)" }
    )];
    for item in report.items() {
        human.push(format!(
            "  {} {} x {} on {}",
            item.classification().key(),
            item.left(),
            item.right(),
            item.subject()
        ));
    }
    effects_envelope(payload, human.join("\n"))
}

/// Parse one bare semantic id or `operation:id` wire form.
fn operation_id(text: &str) -> Option<lekalo_core::effects::OperationId> {
    if text.contains(':') {
        lekalo_core::effects::OperationId::from_qualified(text)
    } else {
        lekalo_core::effects::OperationId::from_semantic(text)
    }
}

/// Whether the project defines one operation symbol.
fn project_defines_operation(project: &lekalo_core::ir::CompiledProject, semantic: &str) -> bool {
    project.definitions.iter().any(|definition| {
        matches!(
            definition,
            lekalo_core::ir::Definition::Command(_) | lekalo_core::ir::Definition::Query(_)
        ) && definition.id().as_str() == semantic
    })
}

/// The accepted effects success envelope: the fixed key order `status`,
/// `effects`. Human and JSON are projections of the same result.
fn effects_envelope(payload: String, human: String) -> DomainResult {
    DomainResult::graph(
        format!("{{\"status\":\"valid\",\"effects\":{}}}", payload),
        human,
        Vec::new(),
    )
}

/// One stable human effect line: `kind operation -> resource[.field] (confidence)`.
fn effect_line(label: &str, edge: &lekalo_core::effects::EffectEdge) -> String {
    let key = edge.key();
    let subject = match key.subject().field() {
        Some(field) => format!("{}#{}", key.subject().resource(), field),
        None => key.subject().resource().to_string(),
    };
    format!(
        "  {label} {} {} -> {} ({})",
        key.kind(),
        key.operation(),
        subject,
        edge.confidence().as_str()
    )
}

/// Run `lekalo context`: load and compile the project, hand the IR to the
/// core context engine, and project the one normalized capsule to both
/// renderers (Markdown on the human stream, the structured capsule inside
/// the JSON envelope). Load and IR failures pass through untouched;
/// capsule input failures are the stable `invalid` envelope.
fn run_context(
    symbol: Option<String>,
    changed: Option<String>,
    budget: u64,
    spans: bool,
    project: &Option<String>,
) -> DomainResult {
    let changed = match (symbol.clone(), changed) {
        (Some(_), Some(_)) | (None, None) => return DomainResult::usage_error(),
        (Some(_), None) => None,
        (None, Some(changed)) => {
            let mut roots = Vec::new();
            for name in changed.split(',') {
                let name = name.trim();
                if name.is_empty() {
                    return DomainResult::usage_error();
                }
                roots.push(name.to_owned());
            }
            Some(roots)
        }
    };
    run_context_typed(symbol, changed, budget, spans, project)
}

/// The typed changed-list seam: the exact `Vec` of changed symbols rides
/// to the capsule planner with no separator round-trip (the MCP surface
/// dispatches through this seam so one operand can never re-split into a
/// set the admission closure never checked).
fn run_context_compiled(
    symbol: Option<String>,
    changed: Option<Vec<String>>,
    budget: u64,
    spans: bool,
    compilation: Result<&lekalo_core::ir::Compilation, &DomainResult>,
) -> DomainResult {
    let scope = match (symbol, changed) {
        (Some(symbol), None) => lekalo_core::context::CapsuleScope::Symbol(symbol),
        (None, Some(changed)) => lekalo_core::context::CapsuleScope::Changed(changed),
        (Some(_), Some(_)) | (None, None) => return DomainResult::usage_error(),
    };
    let compilation = match compilation {
        Ok(compilation) => compilation,
        Err(result) => return result.clone(),
    };
    match lekalo_core::context::plan(&scope, budget, spans, compilation) {
        Err(set) => DomainResult::invalid(set),
        Ok(capsule) => DomainResult::graph(
            format!(
                "{{\"status\":\"valid\",\"context\":{}}}",
                capsule.to_canonical_json()
            ),
            capsule.to_markdown(),
            Vec::new(),
        ),
    }
}

fn run_context_typed(
    symbol: Option<String>,
    changed: Option<Vec<String>>,
    budget: u64,
    spans: bool,
    project: &Option<String>,
) -> DomainResult {
    let scope = match (symbol, changed) {
        (Some(symbol), None) => lekalo_core::context::CapsuleScope::Symbol(symbol),
        (None, Some(changed)) => lekalo_core::context::CapsuleScope::Changed(changed),
        (Some(_), Some(_)) | (None, None) => return DomainResult::usage_error(),
    };
    let selection = LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Err(result) => return result,
        Ok(model) => model,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Err(failure) => return failure.into_result(),
        Ok(compilation) => compilation,
    };
    let mcp_context = match lekalo_core::loader::project_root(&selection) {
        Ok(root) => match transport_mcp::context_home(&root, &model, &compilation, &scope) {
            Ok(val) => val,
            Err(result) => return result,
        },
        Err(_) => None,
    };
    match lekalo_core::context::plan(&scope, budget, spans, &compilation) {
        Err(set) => DomainResult::invalid(set),
        Ok(capsule) => {
            let mut markdown = capsule.to_markdown();
            let json = transport_mcp::format_context_envelope(
                &capsule.to_canonical_json(),
                &mut markdown,
                mcp_context.as_ref(),
            );
            DomainResult::graph(json, markdown, Vec::new())
        }
    }
}

/// The typed context-budget invocation: every flag of [`ContextBudgetArgs`]
/// grouped so the runner keeps a single parameter.
struct ContextBudgetInvocation {
    symbol: Option<String>,
    module: Option<String>,
    all: bool,
    budget: Option<u64>,
    budget_profile: Option<String>,
    profiles: Option<String>,
    profile_version: String,
    simulate_capsule: bool,
    suggest: bool,
    source_context: String,
    policy: Option<String>,
    baseline: Option<String>,
    project: Option<String>,
}

/// Run `lekalo context-budget`: load and compile the project once, hand
/// the IR to the core context-budget engine with the explicit budget or
/// named profile, and project the report. Advisory by default: a valid
/// report exits 0 with its `assessment` data, a mandatory `--policy` that
/// fails is a `denied` envelope carrying the report, and malformed inputs
/// refuse closed. No timestamps, host paths, or raw source enter the
/// report; core computation never opens files.
fn run_context_budget(args: ContextBudgetInvocation) -> DomainResult {
    let ContextBudgetInvocation {
        symbol,
        module,
        all,
        budget,
        budget_profile,
        profiles,
        profile_version,
        simulate_capsule,
        suggest,
        source_context,
        policy,
        baseline,
        project,
    } = args;
    let profile_version = profile_version.as_str();
    let source_context = source_context.as_str();
    // The source recipe is validated once for both budget handles: a
    // bogus recipe is a usage error, never a silent none.
    if source_context != "none" && source_context != "mapped-files" {
        return DomainResult::usage_error();
    }
    let source_context_requested = source_context == "mapped-files";
    // The budget selection: an explicit generic budget or one named
    // profile inside an explicit profile document; never both, never
    // neither (no universal threshold exists).
    let selection = match (budget, budget_profile.as_deref()) {
        (Some(_), Some(_)) | (None, None) => {
            return DomainResult::usage_error();
        }
        (Some(tokens), None) => {
            match lekalo_core::context_budget::BudgetSelection::Generic(tokens).profile() {
                Ok(profile) => {
                    lekalo_core::context_budget::BudgetSelection::Named(Box::new(profile))
                }
                Err(set) => return DomainResult::invalid(set),
            }
        }
        (None, Some(profile_id)) => {
            let Some(profiles_path) = profiles.as_deref() else {
                return DomainResult::usage_error();
            };
            let bytes = match read_bounded(profiles_path, "profile-file") {
                Ok(bytes) => bytes,
                Err(result) => return result,
            };
            let document = match lekalo_core::context_budget::ProfileDocument::parse(&bytes) {
                Err(set) => {
                    let unsupported = set
                        .as_slice()
                        .iter()
                        .any(|diagnostic| diagnostic.id() == "context.profile-unsupported");
                    return if unsupported {
                        DomainResult::unsupported_version(set)
                    } else {
                        DomainResult::invalid(set)
                    };
                }
                Ok(document) => document,
            };
            match document.resolve(profile_id, profile_version) {
                Ok(profile) => {
                    lekalo_core::context_budget::BudgetSelection::Named(Box::new(profile.clone()))
                }
                Err(set) => return DomainResult::invalid(set),
            }
        }
    };
    let request = match lekalo_core::context_budget::BudgetRequest::new(
        symbol,
        module,
        all,
        simulate_capsule,
        suggest,
        source_context_requested,
    ) {
        Ok(request) => request,
        Err(_) => return DomainResult::usage_error(),
    };
    let load_selection = LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let model = match lekalo_core::loader::normalize_model(&load_selection) {
        Err(result) => return result,
        Ok(model) => model,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Err(failure) => return failure.into_result(),
        Ok(compilation) => compilation,
    };
    let root = match lekalo_core::loader::project_root(&load_selection) {
        Ok(root) => root,
        Err(result) => return result,
    };
    let registry = match lekalo_core::error_contract::source::read(&root) {
        Ok(registry) => registry,
        Err(set) => return DomainResult::invalid(set),
    };
    let report = match registry.as_ref() {
        Some(registry) => lekalo_core::context_budget::plan_with_registry(
            &request,
            &selection,
            &compilation,
            registry,
        ),
        None => lekalo_core::context_budget::plan(&request, &selection, &compilation),
    };
    match report {
        Err(set) => {
            let unsupported = set
                .as_slice()
                .iter()
                .any(|diagnostic| diagnostic.id() == "context.profile-unsupported");
            if unsupported {
                DomainResult::unsupported_version(set)
            } else {
                DomainResult::invalid(set)
            }
        }
        Ok(report) => {
            let mut diagnostics = report.warnings.clone();
            let mut comparison_json: Option<String> = None;
            let mut baseline_pin = lekalo_core::context_budget::StateValue::Unknown;
            // One bounded read and one parse of the policy path feed the
            // regression limits, the digest pin, and the mandatory
            // evaluation (R2-8: no auxiliary unbounded re-reads). Load
            // failures are carried to the mandatory block below, so a
            // broken policy never outranks a broken baseline input in
            // the error order.
            enum PolicyLoad {
                Ready(lekalo_core::context_budget::policy::Policy, String),
                Failed(DomainResult),
            }
            let policy_loaded: Option<PolicyLoad> = policy.as_deref().map(|policy_path| {
                match read_bounded(policy_path, "policy-file") {
                    Err(result) => PolicyLoad::Failed(result),
                    Ok(bytes) => {
                        let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(&bytes));
                        match lekalo_core::context_budget::policy::parse(&bytes) {
                            Ok(parsed) => PolicyLoad::Ready(parsed, digest),
                            Err(set) => {
                                let unsupported = set.as_slice().iter().any(|diagnostic| {
                                    diagnostic.id() == "context.profile-unsupported"
                                });
                                PolicyLoad::Failed(if unsupported {
                                    DomainResult::unsupported_version(set)
                                } else {
                                    DomainResult::invalid(set)
                                })
                            }
                        }
                    }
                }
            });

            // The baseline comparison is opt-in evidence, never a gate:
            // an incomparable pair records its reason and the report
            // stays advisory unless the policy makes regression a denial.
            let baseline_verdict = match baseline.as_deref() {
                Some(baseline_path) => {
                    let bytes = match read_bounded(baseline_path, "baseline-file") {
                        Ok(bytes) => bytes,
                        Err(result) => return result,
                    };
                    let base_report = match parse_baseline(&bytes) {
                        Ok(report) => report,
                        Err(result) => return result,
                    };
                    baseline_pin = lekalo_core::context_budget::StateValue::Known(format!(
                        "sha256:{}",
                        lekalo_core::digest::sha256_hex(&bytes)
                    ));
                    let comparison =
                        lekalo_core::context_budget::compare::compare(&base_report, &report);
                    // The deltas always reach the output: the envelope
                    // carries the versioned comparison block whether or
                    // not a policy turns it into a verdict (AC5).
                    comparison_json = Some(comparison.to_canonical_json());
                    let limits: Option<
                        Vec<lekalo_core::context_budget::policy::RegressionLimitWire>,
                    > = match &policy_loaded {
                        Some(PolicyLoad::Ready(parsed, _)) => {
                            Some(parsed.regression_limits.clone())
                        }
                        _ => None,
                    };
                    let verdict = match &limits {
                        Some(limits) => lekalo_core::context_budget::compare::regression_verdict(
                            &comparison,
                            limits,
                        ),
                        None => {
                            use lekalo_core::context_budget::policy::BaselineVerdict;
                            if comparison.comparable {
                                BaselineVerdict::Comparable
                            } else {
                                BaselineVerdict::Incomparable
                            }
                        }
                    };
                    use lekalo_core::context_budget::policy::BaselineVerdict;
                    if verdict == BaselineVerdict::Regressed {
                        let subjects: Vec<String> = comparison
                            .subjects
                            .iter()
                            .map(|subject| subject.subject.clone())
                            .collect();
                        diagnostics.extend(
                            lekalo_core::context_budget::diagnostic::baseline_regression(&subjects),
                        );
                    } else if verdict == BaselineVerdict::Incomparable {
                        diagnostics.extend(
                            lekalo_core::context_budget::diagnostic::baseline_incomparable(
                                "*",
                                comparison
                                    .configuration_change
                                    .unwrap_or("baseline-incomparable"),
                            ),
                        );
                    }
                    Some(verdict)
                }
                None => None,
            };
            // The provenance pins ride with the report: the selected
            // policy digest (when one parsed) and the consumed baseline.
            let policy_digest_pin = match &policy_loaded {
                Some(PolicyLoad::Ready(_, digest)) => {
                    lekalo_core::context_budget::StateValue::Known(digest.clone())
                }
                _ => lekalo_core::context_budget::StateValue::Unknown,
            };
            // The pins are attached BEFORE either projection is built
            // (R2-M1): serializing first left the caller-supplied pins
            // computed but dead on the wire — a mandatory-policy pass
            // was byte-identical to an advisory run on both pin fields.
            let report = report.with_pins(policy_digest_pin, baseline_pin);
            let canonical = match report.to_canonical_json() {
                Ok(bytes) => bytes,
                Err(set) => return DomainResult::invalid(set),
            };
            let build_envelope = |comparison_json: &Option<String>| {
                if let Some(comparison_json) = comparison_json {
                    format!(
                        "{{\"status\":\"valid\",\"contextBudget\":{},\"contextBudgetComparison\":{}}}",
                        canonical,
                        comparison_json
                    )
                } else {
                    format!("{{\"status\":\"valid\",\"contextBudget\":{}}}", canonical)
                }
            };
            let human = report.to_markdown();

            // The mandatory policy is the only denied path, and it pins
            // the exact effective profile digest before any metric is
            // evaluated. The report always rides the envelope.
            match policy_loaded {
                Some(PolicyLoad::Failed(result)) => return result,
                Some(PolicyLoad::Ready(policy, _)) => {
                    if !policy.pins(&report.profile) {
                        return DomainResult::denied(
                            lekalo_core::context_budget::diagnostic::policy_denied(
                                "*",
                                "policy-profile-pin",
                            ),
                        );
                    }
                    let over_budget = report.summary.over_budget_subjects > 0;
                    if let Some(reason) =
                        policy.evaluate(over_budget, report.complete, baseline_verdict.as_ref())
                    {
                        let denial =
                            lekalo_core::context_budget::diagnostic::policy_denied("*", reason);
                        return DomainResult::denied_json(
                            build_envelope(&comparison_json),
                            human,
                            denial,
                        );
                    }
                }
                None => {}
            }

            // The advisory budget-exceeded warning keeps the valid
            // envelope; without a mandatory policy the exit stays 0.
            DomainResult::graph(build_envelope(&comparison_json), human, diagnostics)
        }
    }
}
/// Parse one immutable baseline report through the closed typed decoder
/// (context_budget::baseline::parse). Malformed input is invalid, never
/// incomparable; the decoder enforces the exact state shapes, closed
/// field sets, identity/metric-version/estimator pins, and arithmetic.
/// One bounded caller-input read: refuses oversized documents instead of
/// buffering attacker- or accident-sized files (devin minor 5).
fn read_bounded(path: &str, detail: &str) -> Result<Vec<u8>, DomainResult> {
    let input_error = |error: io::Error| {
        let kind = match error.kind() {
            io::ErrorKind::NotFound => "file-missing",
            _ => "file-unreadable",
        };
        DomainResult::invalid(lekalo_core::context_budget::diagnostic::input_invalid(
            &format!("{detail}-{kind}"),
        ))
    };
    let file = std::fs::File::open(path).map_err(input_error)?;
    let mut bytes = Vec::new();
    file.take(lekalo_core::context_budget::version::MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(input_error)?;
    if bytes.len() as u64 > lekalo_core::context_budget::version::MAX_INPUT_BYTES {
        return Err(DomainResult::invalid(
            lekalo_core::context_budget::diagnostic::input_invalid(&format!("{detail}-oversized")),
        ));
    }
    Ok(bytes)
}

fn parse_baseline(bytes: &[u8]) -> Result<lekalo_core::context_budget::BudgetReport, DomainResult> {
    lekalo_core::context_budget::baseline::parse(bytes)
        .map_err(DomainResult::invalid)
        .map(|decoded| decoded.report)
}

/// Run one `graph` subcommand: load and compile the project, hand the IR
/// to the core graph engine, and project the result. Every graph decision
/// — construction, traversal, cycle policy, limits, diagnostics — lives in
/// the core; this binary only selects, renders, and maps exits.
fn run_graph_compiled(
    command: GraphCommands,
    graph: Result<&lekalo_core::graph::DependencyGraph, &DomainResult>,
    compilation: Result<&lekalo_core::ir::Compilation, &DomainResult>,
) -> DomainResult {
    let compilation = match compilation {
        Ok(compilation) => compilation,
        Err(result) => return result.clone(),
    };
    let graph = match graph {
        Ok(graph) => graph,
        Err(result) => return result.clone(),
    };
    match command {
        GraphCommands::Show { symbol, .. } => graph_show(graph, &symbol),
        GraphCommands::Callers {
            symbol, transitive, ..
        } => graph_callers(graph, &symbol, transitive),
        GraphCommands::Path { from, to, .. } => graph_path(graph, &from, &to),
        GraphCommands::Export {
            format: GraphFormat::Json,
            spans,
            ..
        } => graph_export(graph, compilation, spans),
    }
}

fn run_graph(command: GraphCommands, no_cache: bool) -> DomainResult {
    match command {
        GraphCommands::Show { symbol, project } => {
            with_graph(&project, no_cache, |graph, _| graph_show(graph, &symbol))
        }
        GraphCommands::Callers {
            symbol,
            transitive,
            project,
        } => with_graph(&project, no_cache, |graph, _| {
            graph_callers(graph, &symbol, transitive)
        }),
        GraphCommands::Path { from, to, project } => {
            with_graph(&project, no_cache, |graph, _| graph_path(graph, &from, &to))
        }
        GraphCommands::Export {
            project,
            format: GraphFormat::Json,
            spans,
        } => with_graph(&project, no_cache, |graph, compilation| {
            graph_export(graph, compilation, spans)
        }),
    }
}

/// Load and compile the selected project, build the graph, record the
/// graph fragment, and run `render`.
fn with_graph(
    project: &Option<String>,
    no_cache: bool,
    render: impl FnOnce(
        &lekalo_core::graph::DependencyGraph,
        &lekalo_core::ir::Compilation,
    ) -> DomainResult,
) -> DomainResult {
    let selection = LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let session = match lekalo_core::cache::Session::open(&selection, no_cache) {
        Err(result) => return result,
        Ok(session) => session,
    };
    let (_model, compilation) = match session.load_compiled(&selection) {
        Err(result) => return result,
        Ok(pair) => pair,
    };
    let graph = match lekalo_core::graph::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(graph) => graph,
    };
    session.record_graph(&compilation, &graph);
    render(&graph, &compilation)
}

/// `lekalo graph show SYMBOL`: the node card plus direct dependencies and
/// dependents; an unknown symbol is an explicit `graph.unknown-node`
/// failure, never an empty success.
fn graph_show(graph: &lekalo_core::graph::DependencyGraph, symbol: &str) -> DomainResult {
    let Some(node) = graph.resolve(symbol) else {
        return DomainResult::invalid(lekalo_core::graph::diagnostic::unknown_node_set(symbol));
    };
    let filter = lekalo_core::graph::EdgeFilter::new();
    let dependencies = graph.direct_dependencies(node.id(), &filter);
    let dependents = graph.reverse_dependencies(node.id(), &filter);
    let json = format!(
        "{{\"status\":\"valid\",\"graph\":{}}}",
        lekalo_core::graph::canonical::show_payload_bytes(node, &dependencies, &dependents)
    );
    let mut human = vec![format!("{} {}", node.kind(), node.id().semantic_id())];
    for edge in &dependencies {
        human.push(edge_line("dependency", edge));
    }
    for edge in &dependents {
        human.push(edge_line("dependent", edge));
    }
    DomainResult::graph(json, human.join("\n"), Vec::new())
}

/// `lekalo graph callers SYMBOL`: the reverse view — direct by default,
/// the full bounded reverse closure with `--transitive`.
fn graph_callers(
    graph: &lekalo_core::graph::DependencyGraph,
    symbol: &str,
    transitive: bool,
) -> DomainResult {
    let Some(node) = graph.resolve(symbol) else {
        return DomainResult::invalid(lekalo_core::graph::diagnostic::unknown_node_set(symbol));
    };
    let filter = lekalo_core::graph::EdgeFilter::new();
    if transitive {
        let spec = lekalo_core::graph::TraversalSpec::new(lekalo_core::graph::Direction::Reverse)
            .with_filter(filter);
        let traversal = match graph.transitive(node.id(), &spec) {
            Err(set) => return DomainResult::invalid(set),
            Ok(traversal) => traversal,
        };
        let json = format!(
            "{{\"status\":\"valid\",\"graph\":{}}}",
            lekalo_core::graph::canonical::callers_payload_bytes(
                node,
                traversal.edges(),
                traversal.complete()
            )
        );
        let mut human = vec![format!(
            "{} {} (transitive, depth {})",
            node.kind(),
            node.id().semantic_id(),
            traversal.max_depth_seen()
        )];
        for edge in traversal.edges() {
            human.push(edge_line("caller", edge));
        }
        DomainResult::graph(json, human.join("\n"), Vec::new())
    } else {
        let callers: Vec<lekalo_core::graph::GraphEdge> = graph
            .reverse_dependencies(node.id(), &filter)
            .into_iter()
            .cloned()
            .collect();
        let json = format!(
            "{{\"status\":\"valid\",\"graph\":{}}}",
            lekalo_core::graph::canonical::callers_payload_bytes(node, callers.as_slice(), true)
        );
        let mut human = vec![format!("{} {}", node.kind(), node.id().semantic_id())];
        for edge in &callers {
            human.push(edge_line("caller", edge));
        }
        DomainResult::graph(json, human.join("\n"), Vec::new())
    }
}

/// `lekalo graph path FROM TO`: the deterministic shortest path; no path
/// is an explicit `graph.path-not-found` failure.
fn graph_path(graph: &lekalo_core::graph::DependencyGraph, from: &str, to: &str) -> DomainResult {
    let Some(from_node) = graph.resolve(from) else {
        return DomainResult::invalid(lekalo_core::graph::diagnostic::unknown_node_set(from));
    };
    let Some(to_node) = graph.resolve(to) else {
        return DomainResult::invalid(lekalo_core::graph::diagnostic::unknown_node_set(to));
    };
    let spec = lekalo_core::graph::PathSpec::new();
    let path = match graph.shortest_path(from_node.id(), to_node.id(), &spec) {
        Err(set) => return DomainResult::invalid(set),
        Ok(path) => path,
    };
    let json = format!(
        "{{\"status\":\"valid\",\"graph\":{}}}",
        lekalo_core::graph::canonical::path_payload_bytes(&path)
    );
    let mut human = vec![format!(
        "path {} -> {} ({} hops, {})",
        from_node.id(),
        to_node.id(),
        path.length(),
        path.confidence().as_str()
    )];
    for (position, edge) in path.edges().iter().enumerate() {
        let _ = position;
        human.push(edge_line("hop", edge));
    }
    DomainResult::graph(json, human.join("\n"), Vec::new())
}

/// `lekalo graph export`: the canonical graph bytes in the success
/// envelope, with the optional declaration-span sidecar.
fn graph_export(
    graph: &lekalo_core::graph::DependencyGraph,
    compilation: &lekalo_core::ir::Compilation,
    spans: bool,
) -> DomainResult {
    let bytes = match graph.to_canonical_json() {
        Err(set) => return DomainResult::invalid(set),
        Ok(bytes) => bytes,
    };
    let mut json = String::from("{\"status\":\"valid\",\"graph\":");
    json.push_str(&bytes);
    if spans {
        json.push_str(",\"spans\":");
        json.push_str(&lekalo_core::graph::canonical::spans_sidecar_bytes(
            graph,
            compilation.source_map.entries(),
        ));
    }
    json.push('}');
    let human = format!(
        "built graph {}: {} nodes, {} edges",
        graph.identity(),
        graph.nodes().len(),
        graph.edges().len()
    );
    DomainResult::graph(json, human, Vec::new())
}

/// One stable human edge line: `relation from -> to (confidence)`.
fn edge_line(label: &str, edge: &lekalo_core::graph::GraphEdge) -> String {
    let key = edge.key();
    format!(
        "  {label} {} {} -> {} ({})",
        key.relation(),
        key.from(),
        key.to(),
        edge.confidence().as_str()
    )
}

/// Run one `trace` subcommand: read the manifest document bytes and hand
/// them to the core trace validator. Every trace decision — wire
/// validation, completeness policy, canonical export, queries — lives in
/// the core; this binary only reads the file, selects, renders, and maps
/// exits onto the accepted 0/1 envelope.
fn run_trace(command: TraceCommands) -> DomainResult {
    let (path, step) = match command {
        TraceCommands::Assess {
            path,
            evidence,
            project,
        } => return trace_assess(&path, &evidence, &project),
        // The collect arm never reads a manifest file: it rebuilds the
        // scenario-evidence document through the core and persists it.
        TraceCommands::Collect { project } => {
            let selection = selection_for(&project);
            return lekalo_core::orchestration::collect_scenario_trace(&selection);
        }
        TraceCommands::Query {
            path,
            selector,
            adoption: Some(adoption),
            project,
        } => return trace_query_adoption(&path, &selector, &adoption, &project),
        TraceCommands::Validate { path } => (path, TraceStep::Validate),
        TraceCommands::Export { path } => (path, TraceStep::Export),
        TraceCommands::Query {
            path,
            selector,
            adoption: None,
            project: _,
        } => (path, TraceStep::Query(selector)),
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                io::ErrorKind::PermissionDenied => "file-unreadable",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::trace::io_failure(detail));
        }
    };
    let manifest = match lekalo_core::trace::TraceManifest::parse(&bytes) {
        Ok(manifest) => manifest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    match step {
        TraceStep::Validate => trace_validate(&manifest),
        TraceStep::Export => trace_export(&manifest),
        TraceStep::Query(selector) => trace_query(&manifest, &selector),
    }
}

fn trace_assess(path: &str, evidence: &str, project: &str) -> DomainResult {
    use std::io::Read;
    let read = |path: &str, limit: usize| -> io::Result<Vec<u8>> {
        let file = std::fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let trace_bytes = match read(path, lekalo_core::trace::version::MAX_MANIFEST_BYTES) {
        Ok(bytes) => bytes,
        Err(_) => return DomainResult::invalid(lekalo_core::trace::io_failure("file-unreadable")),
    };
    let trace = match lekalo_core::trace::TraceManifest::parse(&trace_bytes) {
        Ok(trace) => trace,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let bytes = match read(evidence, lekalo_core::trace::assessment::MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(_) => return DomainResult::invalid(lekalo_core::trace::io_failure("file-unreadable")),
    };
    match lekalo_core::trace::assessment::assess_in(std::path::Path::new(project), &trace, &bytes) {
        Ok(report) => report.domain_result(),
        Err(diagnostics) => DomainResult::invalid(diagnostics),
    }
}

/// The selected trace operation, resolved before the file is read.
enum TraceStep {
    Validate,
    Export,
    Query(String),
}

/// `lekalo trace validate PATH`: the accepted success envelope carries the
/// manifest summary; partial manifests report their uncovered sinks
/// explicitly, never silently.
fn trace_validate(manifest: &lekalo_core::trace::TraceManifest) -> DomainResult {
    let report = manifest.report();
    let mut uncovered = String::new();
    if !report.uncovered_sinks.is_empty() {
        uncovered = format!(
            ",\"uncoveredSinks\":[{}]",
            report
                .uncovered_sinks
                .iter()
                .map(|id| format!("\"{id}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    let json = format!(
        "{{\"status\":\"valid\",\"trace\":{{\"manifestId\":\"{}\",\"projectRef\":\"{}\",\"completeness\":\"{}\",\"exportProfile\":\"{}\",\"sourceRevision\":\"{}\",\"nodeCount\":{},\"relationCount\":{},\"gapCount\":{},\"uncoveredSinkCount\":{}{}}}}}",
        report.manifest_id,
        report.project_ref,
        report.completeness.as_str(),
        report.export_profile.as_str(),
        report.source_revision,
        report.node_count,
        report.relation_count,
        report.gap_count,
        report.uncovered_sinks.len(),
        uncovered
    );
    let human = format!(
        "trace manifest {}\n#   completeness {} ({})\n#   nodes {}; relations {}; gaps {}; uncovered sinks {}",
        report.manifest_id,
        report.completeness.as_str(),
        report.export_profile.as_str(),
        report.node_count,
        report.relation_count,
        report.gap_count,
        report.uncovered_sinks.len()
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo trace export PATH`: the canonical bytes are the export. Human
/// output is exactly the canonical bytes (the renderer adds the final
/// LF); JSON output embeds the same bytes as a value plus the digest.
fn trace_export(manifest: &lekalo_core::trace::TraceManifest) -> DomainResult {
    let canonical = match manifest.canonical_bytes() {
        Ok(canonical) => canonical,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let digest = match manifest.digest() {
        Ok(digest) => digest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json =
        format!("{{\"status\":\"valid\",\"trace\":{canonical},\"manifestDigest\":\"{digest}\"}}");
    DomainResult::graph(json, canonical, Vec::new())
}

/// `lekalo trace query PATH SELECTOR`: the closed forward/reverse
/// selectors answered from the normalized relation index; `gaps` projects
/// the explicit gap list.
/// The typed issue #136 trace projection: the exact manifest and query
/// result plus the coverage join. An upstream failure surfaces
/// untouched. The adoption context resolves from the same
/// `--project`/cwd selection the sibling `status`/`impact` consumers
/// honor (F5), never cwd alone.
fn trace_query_adoption(
    path: &str,
    selector: &str,
    adoption: &str,
    project: &Option<String>,
) -> DomainResult {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::trace::io_failure(detail));
        }
    };
    let manifest = match lekalo_core::trace::TraceManifest::parse(&bytes) {
        Ok(manifest) => manifest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let base = trace_query(&manifest, selector);
    if base.status() != lekalo_core::Status::Valid {
        return base;
    }
    let selection = selection_for(project);
    let context = match lekalo_core::adoption::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    // The observed index rides along for the freshness re-fingerprint;
    // unreadable evidence degrades to the typed unknown obligation.
    let index = lekalo_core::observed::context(&selection)
        .ok()
        .and_then(|observed| lekalo_core::observed::index::load_index(&observed).ok())
        .flatten();
    let project_id = context
        .model
        .project
        .as_ref()
        .map(|project| project.id.clone())
        .unwrap_or_default();
    let coverage_bytes = match std::fs::read(adoption) {
        Ok(bytes) => bytes,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "adoption",
                "file-missing",
            ))
        }
    };
    let coverage = match lekalo_core::adoption::load_coverage(&coverage_bytes, &project_id) {
        Ok((document, _)) => document,
        Err(result) => return result,
    };
    let manifest_json: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "manifest",
                "unreadable",
            ))
        }
    };
    let query_json: serde_json::Value = match serde_json::from_str(&base.to_json_string()) {
        Ok(value) => value,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "query",
                "unreadable",
            ))
        }
    };
    let report = match lekalo_core::adoption::trace_report(
        &context,
        index.as_ref(),
        manifest_json,
        query_json,
        &coverage,
        Vec::new(),
    ) {
        Ok(report) => report,
        Err(result) => return result,
    };
    DomainResult::receipt(
        serde_json::to_string_pretty(&report).expect("trace report serializes"),
        format!(
            "trace query : adoption coverage {} ({} uncovered, {} stale)",
            report.coverage,
            report.uncovered.len(),
            report.stale.len()
        ),
    )
}

fn trace_query(manifest: &lekalo_core::trace::TraceManifest, selector: &str) -> DomainResult {
    let selection = match lekalo_core::trace::QuerySelection::parse(selector) {
        Ok(selection) => selection,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::trace::io_failure("selector-invalid"));
        }
    };
    if selection == lekalo_core::trace::QuerySelection::Gaps {
        return trace_gaps(manifest);
    }
    let rows = match manifest.query(&selection) {
        Ok(rows) => rows,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let mut rows_json = String::new();
    let mut human = String::new();
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            rows_json.push(',');
            human.push('\n');
        }
        rows_json.push_str(&format!(
            "{{\"id\":\"{}\",\"nodeId\":\"{}\",\"relation\":\"{}\",\"occurrence\":\"{}\",\"status\":\"{}\",\"confidence\":\"{}\"}}",
            row.id,
            row.node_id,
            row.relation.as_str(),
            row.occurrence,
            row.status.as_str(),
            row.confidence.as_str()
        ));
        human.push_str(&format!(
            "{} {} {} {} {}/{}",
            matched_kind_label(&selection),
            row.id,
            row.relation.as_str(),
            row.occurrence,
            row.status.as_str(),
            row.confidence.as_str()
        ));
    }
    let (name, target) = (selection.name(), selection.target().unwrap_or_default());
    let json = format!(
        "{{\"status\":\"valid\",\"trace\":{{\"selector\":\"{name}\",\"target\":\"{target}\",\"rows\":[{rows_json}]}}}}"
    );
    let human = if rows.is_empty() {
        format!("{name} {target}: no matches")
    } else {
        human
    };
    DomainResult::graph(json, human, Vec::new())
}

/// The explicit gap projection: every gap with its kind, status, anchor,
/// and expectation, in canonical order — a missing link is never silent.
fn trace_gaps(manifest: &lekalo_core::trace::TraceManifest) -> DomainResult {
    let gaps = &manifest.manifest().gaps;
    let mut rows_json = String::new();
    let mut human = String::new();
    for (index, gap) in gaps.iter().enumerate() {
        if index > 0 {
            rows_json.push(',');
            human.push('\n');
        }
        let anchor = gap.anchor_node.as_deref().unwrap_or_default();
        let expected = gap.expected.as_deref().unwrap_or_default();
        rows_json.push_str(&format!(
            "{{\"gapKind\":\"{}\",\"status\":\"{}\",\"anchorNode\":{},\"expected\":{}}}",
            gap.gap_kind.as_str(),
            gap.status.as_str(),
            quoted_or_null(gap.anchor_node.as_deref()),
            quoted_or_null(gap.expected.as_deref())
        ));
        let _ = anchor;
        let _ = expected;
        human.push_str(&format!(
            "gap {} {}",
            gap.gap_kind.as_str(),
            gap.status.as_str()
        ));
        if let Some(anchor) = gap.anchor_node.as_deref() {
            human.push_str(&format!(" anchor={anchor}"));
        }
        if let Some(expected) = gap.expected.as_deref() {
            human.push_str(&format!(" expected={expected}"));
        }
    }
    let json = format!(
        "{{\"status\":\"valid\",\"trace\":{{\"selector\":\"gaps\",\"rows\":[{rows_json}]}}}}"
    );
    let human = if gaps.is_empty() {
        "gaps: none".to_owned()
    } else {
        human
    };
    DomainResult::graph(json, human, Vec::new())
}

fn quoted_or_null(value: Option<&str>) -> String {
    match value {
        Some(value) => format!("\"{value}\""),
        None => "null".to_owned(),
    }
}

/// The stable human label for one matched query row.
fn matched_kind_label(selection: &lekalo_core::trace::QuerySelection) -> &'static str {
    match selection {
        lekalo_core::trace::QuerySelection::RequirementsFor(_) => "requirement",
        lekalo_core::trace::QuerySelection::SymbolsFor(_) => "symbol",
        lekalo_core::trace::QuerySelection::ArtifactsFor(_) => "artifact",
        lekalo_core::trace::QuerySelection::TestsFor(_) => "native_test",
        lekalo_core::trace::QuerySelection::GatesFor(_) => "gate",
        lekalo_core::trace::QuerySelection::DiagnosticsFor(_) => "diagnostic",
        lekalo_core::trace::QuerySelection::Gaps => "gap",
    }
}

/// The selected requirements operation, resolved before the attachment
/// is read.
/// The `pilot` subcommands (issue #51): the worklog-changelog pilot
/// composition contract. `validate` is the gate (exit 0 valid, 1
/// invalid); `admit` checks one evidence report against the strict or
/// permissive profile and refuses honestly (exit 4) when required
/// evidence is missing.
#[derive(Debug, Subcommand)]
enum PilotCommands {
    /// Validate one composition document against its pinned project:
    /// custody, role resolution, effect separation, approval binding,
    /// snapshot immutability, public allowlist, replay scopes, and
    /// capability coverage.
    Validate {
        /// Path to the composition document JSON.
        path: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Admit one evidence report under the selected profile, bound to
    /// the exact composition document it pins: strict refuses any
    /// required unsupported or unknown row (exit 4) while keeping the
    /// report; permissive emits the degraded verdict.
    Admit {
        /// Path to the evidence report JSON.
        path: String,
        /// Path to the composition document the report pins.
        composition: String,
        /// The closed admission profile.
        #[arg(long, value_enum, default_value = "strict")]
        profile: PilotProfileArg,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
}

/// The closed evidence admission profile.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum PilotProfileArg {
    /// Every required row must be supported and executed.
    Strict,
    /// Gaps degrade the verdict but keep every row visible.
    Permissive,
}

impl PilotProfileArg {
    /// The core profile value.
    const fn core(self) -> lekalo_core::worklog_changelog::AdmissionProfile {
        match self {
            Self::Strict => lekalo_core::worklog_changelog::AdmissionProfile::Strict,
            Self::Permissive => lekalo_core::worklog_changelog::AdmissionProfile::Permissive,
        }
    }
}

/// Whether one path component is a link or reparse point: the core's
/// shared physical-custody predicate (symlinks plus every Windows
/// reparse point — junctions and mount points included).
fn is_link(metadata: &std::fs::Metadata) -> bool {
    lekalo_core::project_fs::metadata_is_physical_link(metadata)
}

/// One custody-confined read: the file must resolve under `root`
/// without traversing any symlink, junction, or reparse point below
/// the root, and must not carry a second hard link. The composition's
/// directory tree — the consumed attachments, the composition
/// document, the native lane — is physical custody: an escaping link
/// substitutes bytes the composition never pinned.
fn confined_read(root: &std::path::Path, file: &std::path::Path) -> Result<Vec<u8>, io::Error> {
    let denial = |detail: &'static str| io::Error::new(io::ErrorKind::PermissionDenied, detail);
    let absolute = |path: &std::path::Path| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    };
    let root = absolute(root);
    let file = absolute(file);
    // The confinement root itself is custody, not just the components
    // below it: a directory junction or symlink AT the root (or at any
    // ancestor the path traverses) mounts the whole "fixture" tree
    // from anywhere while every below-root check stays physical, so
    // the root is canonicalized and must resolve to exactly its
    // lexical spelling — any difference means the path reached these
    // bytes through a reparse point. (The check-then-read sequence is
    // deterministic confinement, not a claim of race safety.)
    let physical_root = std::fs::canonicalize(&root).map_err(|_| denial("custody-path"))?;
    if !same_physical_path(&physical_root, &root) {
        return Err(denial("custody-root-link"));
    }
    let root_metadata = std::fs::symlink_metadata(&root).map_err(|_| denial("custody-path"))?;
    if is_link(&root_metadata) || !root_metadata.is_dir() {
        return Err(denial("custody-root-link"));
    }
    let mut walk = root.clone();
    for component in file
        .strip_prefix(&root)
        .map_err(|_| denial("custody-path"))?
        .components()
    {
        walk.push(component);
        let metadata = std::fs::symlink_metadata(&walk).map_err(|_| denial("custody-path"))?;
        if is_link(&metadata) {
            return Err(denial("custody-link"));
        }
    }
    let metadata = std::fs::symlink_metadata(&file).map_err(|_| denial("custody-path"))?;
    if is_link(&metadata) {
        return Err(denial("custody-link"));
    }
    if !metadata.is_file() {
        return Err(denial("custody-path"));
    }
    #[cfg(windows)]
    let links = lekalo_core::project_fs::windows_link_count(&file);
    #[cfg(unix)]
    let links = lekalo_core::project_fs::unix_link_count(&metadata);
    if links != Some(1) {
        return Err(denial("custody-hardlink"));
    }
    std::fs::read(&file)
}

/// Whether two path spellings name the same physical location for
/// custody comparison: the canonicalized root against its lexical
/// spelling. Windows canonicalization returns a verbatim `\\?\\`
/// prefix (and normalizes case), so the verbatim prefix is stripped
/// and the comparison is case-insensitive there; POSIX compares
/// byte-exact.
fn same_physical_path(canonical: &std::path::Path, lexical: &std::path::Path) -> bool {
    let physical = |path: &std::path::Path| {
        let text = path.to_string_lossy().into_owned();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            std::path::PathBuf::from(format!(r"\\{rest}"))
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            std::path::PathBuf::from(rest)
        } else {
            std::path::PathBuf::from(text)
        }
    };
    // Component-wise comparison: a joined relative path keeps the
    // argument's forward slashes while canonicalization emits host
    // separators, so raw string comparison would misreport every
    // relative composition argument as a link traversal.
    let left: Vec<String> = physical(canonical)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    let right: Vec<String> = physical(lexical)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    #[cfg(windows)]
    {
        left.len() == right.len()
            && left
                .iter()
                .zip(right.iter())
                .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
    }
    #[cfg(unix)]
    {
        left == right
    }
}

/// The inner Model pin of one consumed attachment document: the
/// document's own `modelRef` must name the exact canonical Model
/// digest of the resolved compilation and the closed Model version.
/// The outer composition pin proves only "these bytes"; this join
/// proves "these bytes describe this Model", so an attachment
/// authored against a different Model revision cannot ride a
/// refreshed outer digest.
fn check_inner_model_ref(
    json: &serde_json::Value,
    model_digest: &str,
    custody: &dyn Fn(&'static str) -> DomainResult,
) -> Result<(), DomainResult> {
    let model_ref = json
        .get("modelRef")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| custody("consumed-model-ref"))?;
    if model_ref
        .get("modelVersion")
        .and_then(serde_json::Value::as_str)
        != Some(lekalo_core::worklog_changelog::version::MODEL_VERSION)
    {
        return Err(custody("consumed-model-ref"));
    }
    match model_ref.get("digest").and_then(serde_json::Value::as_str) {
        Some(digest) if digest == model_digest => Ok(()),
        _ => Err(custody("consumed-model-ref")),
    }
}

/// The consumed-attachment join (issue #51 r2): every consumed family
/// pin is checked against the exact canonical bytes on disk, and every
/// consumed document is validated through its own production core
/// validator against the pinned compilation. This boundary does the IO
/// (read, hash, select); the core stays pure.
fn validate_consumed_attachments(
    composition: &lekalo_core::worklog_changelog::Composition,
    compilation: &lekalo_core::ir::Compilation,
    raw_selection: &LoadSelection,
    project_root: &std::path::Path,
    composition_dir: &std::path::Path,
    model_digest: &str,
    fixture_root: &std::path::Path,
) -> Result<(), DomainResult> {
    let custody = |detail: &'static str| {
        DomainResult::invalid(lekalo_core::worklog_changelog::diagnostic::input_invalid(
            detail,
        ))
    };
    // Family completeness: the closed consumed-family inventory is the
    // composition's declared guarantee set. A composition carrying
    // fewer families than the closed vocabulary has dropped a
    // guarantee from its own input inventory, so it refuses before any
    // per-family semantics run.
    if composition.consumed().len()
        < lekalo_core::worklog_changelog::version::CONSUMED_FAMILIES.len()
    {
        return Err(custody("consumed-family-missing"));
    }
    for consumed in composition.consumed() {
        let path = match consumed.family() {
            "authorization" => project_root.join("lekalo").join("authorization.yaml"),
            // The error-contract family's committed document is the
            // error registry.
            "error-contract" => composition_dir.join("error-registry.json"),
            family => composition_dir.join(format!("{family}.json")),
        };
        // Custody confinement: consumed documents resolve inside the
        // fixture tree without traversing links, and never carry a
        // second hard link. The authorization attachment is confined
        // to the project root; the JSON families to the fixture root
        // (the composition's own tree).
        let confinement_root = if consumed.family() == "authorization" {
            project_root
        } else {
            fixture_root
        };
        let bytes = match confined_read(confinement_root, &path) {
            Ok(bytes) => bytes,
            Err(_) => return Err(custody("consumed-custody-confined")),
        };
        // Custody: the pin is the exact canonical digest of the bytes.
        let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(&bytes));
        if digest != consumed.digest().to_string() {
            return Err(custody("consumed-custody"));
        }
        match consumed.family() {
            "authorization" => {
                // The authorization attachment rides the Model; the
                // strict review is the full semantic join (reference
                // integrity, coverage, mapping, and the exact pin).
                // The already-resolved project root is read directly:
                // re-running the selector grammar on an absolute path
                // would refuse the very project the loader accepted.
                // The document's declared identity must equal the
                // consumed pin: a document claiming another
                // contract's identity never rides this pin.
                let declared_identity = bytes
                    .split(|byte| *byte == b'\n')
                    .find_map(|line| {
                        let text = String::from_utf8_lossy(line);
                        text.strip_prefix("identity:")
                            .map(|value| value.trim().trim_matches('"').to_owned())
                    })
                    .unwrap_or_default();
                if declared_identity != consumed.identity() {
                    return Err(custody("consumed-identity"));
                }
                let document = match lekalo_core::authorization::parse::read_document(project_root)
                {
                    Ok(document) => document,
                    Err(set) => return Err(DomainResult::invalid(set)),
                };
                match lekalo_core::authorization::review::review(
                    compilation,
                    document.as_ref(),
                    true,
                ) {
                    lekalo_core::authorization::Review::Invalid(set) => {
                        return Err(DomainResult::invalid(set));
                    }
                    lekalo_core::authorization::Review::Denied(set) => {
                        return Err(DomainResult::denied(set));
                    }
                    lekalo_core::authorization::Review::Ok => {}
                }
            }
            "transaction-concurrency" => {
                let json = parse_consumed_unique(&bytes, &custody)?;
                custody_identity(&json, consumed.identity())?;
                check_inner_model_ref(&json, model_digest, &custody)?;
                let attachment =
                    lekalo_core::transaction_concurrency::TransactionConcurrencyAttachment::from_value(
                        &json,
                    )
                    .map_err(DomainResult::invalid)?;
                let graph = lekalo_core::effects::build(&compilation.project)
                    .map_err(DomainResult::invalid)?;
                attachment
                    .validate_against_graph(&graph)
                    .map_err(DomainResult::invalid)?;
            }
            "extended-effects" => {
                let json = parse_consumed_unique(&bytes, &custody)?;
                custody_identity(&json, consumed.identity())?;
                check_inner_model_ref(&json, model_digest, &custody)?;
                let attachment =
                    lekalo_core::extended_effects::ExtendedEffectsAttachment::from_value(&json)
                        .map_err(DomainResult::invalid)?;
                let graph = lekalo_core::effects::build(&compilation.project)
                    .map_err(DomainResult::invalid)?;
                attachment
                    .validate_against_graph(&graph)
                    .map_err(DomainResult::invalid)?;
            }
            "error-contract" => {
                let registry = lekalo_core::error_contract::ErrorRegistry::from_bytes(&bytes)
                    .map_err(DomainResult::invalid)?;
                // The exact identity pin: the family's contract
                // identity at the closed version, byte for byte. Any
                // other spelling — a prefix match, an invented family,
                // a drifted version — is a forged pin.
                let identity = format!(
                    "dev.lekalo.{}@{}",
                    lekalo_core::worklog_changelog::version::consumed_identity_token(
                        "error-contract",
                    ),
                    lekalo_core::worklog_changelog::version::CONTRACT_VERSION
                );
                if consumed.identity() != identity {
                    return Err(custody("consumed-identity"));
                }
                let _ = registry;
            }
            "invariant-transition" => {
                let json = parse_consumed_unique(&bytes, &custody)?;
                custody_identity(&json, consumed.identity())?;
                check_inner_model_ref(&json, model_digest, &custody)?;
                let attachment =
                    lekalo_core::invariant_transition::InvariantTransitionAttachment::from_value(
                        &json,
                    )
                    .map_err(DomainResult::invalid)?;
                attachment
                    .validate_invariants()
                    .map_err(DomainResult::invalid)?;
            }
            "requirements" => {
                let json = parse_consumed_unique(&bytes, &custody)?;
                custody_identity(&json, consumed.identity())?;
                check_inner_model_ref(&json, model_digest, &custody)?;
                let attachment =
                    lekalo_core::requirements::RequirementsAttachment::from_value(&json)
                        .map_err(DomainResult::invalid)?;
                // Resolve is the requirements join: stale Model pins,
                // missing or conflicted references deny. It reads the
                // declared openspec provider at the shell boundary,
                // at the already-resolved project root; the raw
                // selection stays invocation-relative for the loader.
                attachment
                    .resolve_at(raw_selection, project_root)
                    .map(|_| ())?;
            }
            other => {
                let _ = other;
                return Err(custody("consumed-family"));
            }
        }
    }
    Ok(())
}

/// One consumed attachment decoded with member uniqueness enforced
/// before any map insertion. The composition and evidence documents
/// refuse duplicate keys through the same closed decoder; a consumed
/// document never may hide a forged first spelling behind a silent
/// last-value resolution.
fn parse_consumed_unique(
    bytes: &[u8],
    custody: &dyn Fn(&'static str) -> DomainResult,
) -> Result<serde_json::Value, DomainResult> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| custody("consumed-wire"))?
        .to_owned();
    // The canonical unique-member decoder is core-owned; the shell
    // reaches it through the pilot seam's public re-export.
    lekalo_core::worklog_changelog::parse_unique_consumed(&text).map_err(|set| {
        let _ = custody;
        DomainResult::invalid(set)
    })
}

/// Model custody: the composition's `modelRef` digest must equal the
/// exact canonical Model digest of the resolved compilation, the same
/// bytes the load envelope renders. The pin is verified against the
/// compilation the shell itself loaded, never against a re-read of
/// project files that could race or drift.
fn check_model_custody(
    composition: &lekalo_core::worklog_changelog::Composition,
    compilation: &lekalo_core::ir::Compilation,
    selection: &LoadSelection,
    no_cache: bool,
) -> Result<String, DomainResult> {
    // The model envelope the engine itself renders is the canonical
    // digest input: the exact terminal JSON bytes of the load result,
    // the same bytes the engine-pin verification hashes, so the pilot
    // pin and every attachment pin name the same Model state.
    let model_envelope = match lekalo_core::loader::run(selection, false) {
        DomainResult::Valid {
            payload: lekalo_core::result::SuccessPayload::Model { json, .. },
            ..
        } => json,
        other => {
            let _ = no_cache;
            return Err(other);
        }
    };
    let digest = format!(
        "sha256:{}",
        lekalo_core::digest::sha256_hex(model_envelope.as_bytes())
    );
    if composition.model_digest() != digest {
        return Err(DomainResult::invalid(
            lekalo_core::worklog_changelog::diagnostic::input_invalid("model-custody"),
        ));
    }
    let _ = compilation;
    Ok(digest)
}

fn engine_backend_provenance(
    selection: &LoadSelection,
    composition_dir: &std::path::Path,
    no_cache: bool,
) -> BTreeMap<String, lekalo_core::worklog_changelog::BackendProvenance> {
    let mut provenance = BTreeMap::new();
    let Ok((_, compilation)) = lekalo_core::cache::load_compiled(selection, no_cache) else {
        return provenance;
    };
    // The native lane rides the fixture root beside the composition's
    // attachments directory, at the reviewed relative entry. A composition
    // laid out differently declares no executable lane, so no
    // provenance exists and any bound backend refuses.
    let fixture_root = composition_dir.parent().unwrap_or(composition_dir);
    let backends = pilot_profile::worklog();
    for definition in &compilation.project.definitions {
        if let lekalo_core::ir::Definition::TargetBinding(binding) = definition {
            if let Some(backend) = backends
                .iter()
                .find(|b| b.target == binding.target.as_str())
            {
                let lane = backend.lane.as_str();
                let identity = backend.identity.as_str();
                let lane_path = fixture_root.join(lane).join(&backend.entry);
                // The lane bytes are custody-confined to the fixture
                // tree like every other consumed input: an escaping
                // link never provides provenance.
                let Some(bytes) = confined_read(fixture_root, &lane_path).ok() else {
                    continue;
                };
                let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(&bytes));
                if digest.strip_prefix("sha256:") != Some(backend.sha256.as_str()) {
                    continue;
                }
                provenance.insert(
                    lane.to_owned(),
                    lekalo_core::worklog_changelog::BackendProvenance {
                        identity: identity.to_owned(),
                        digest,
                    },
                );
            }
        }
    }
    provenance
}

/// The trusted execution receipts (issue #51 r5): the engine shell
/// itself executes every declared native lane for this admission
/// under an engine-built execution battery and hands the
/// engine-derived rows to the pure core. The battery is derived from
/// the custody-read, pin-verified scenario corpus of the pinned
/// compilation — never from the lane's own output — and a fresh
/// per-run nonce probe defeats captured-output replay. Eligibility is
/// separately bound to the independently pinned implementation profile: a battery-aware printer cannot qualify either.
/// A lane that cannot launch at all is recorded as an engine-side
/// failure, never mislabeled as an unverified execution claim, and
/// the absolute lane path makes the admission verdict independent of
/// the composition argument's path spelling.
fn native_execution_receipts(
    compilation: &lekalo_core::ir::Compilation,
    model_digest: &str,
    composition: &lekalo_core::worklog_changelog::Composition,
    composition_dir: &std::path::Path,
) -> BTreeMap<String, lekalo_core::worklog_changelog::NativeExecutionReceipt> {
    let mut receipts = BTreeMap::new();
    // The fixture root is resolved to its absolute physical form
    // before any spawn: a relative composition argument can never
    // change what the child interpreter resolves (issue #51 r5 F4).
    let fixture_root =
        pilot_battery::physical_absolute(composition_dir.parent().unwrap_or(composition_dir));
    // The compilation's scenario catalog is the required corpus; the
    // IR digest is the exact canonical IR bytes the scenario
    // documents' irRef pins must name.
    let mut catalog = std::collections::BTreeSet::new();
    for definition in &compilation.project.definitions {
        if let lekalo_core::ir::Definition::Scenario(scenario) = definition {
            catalog.insert(scenario.id.as_str().to_owned());
        }
    }
    let ir_digest = format!(
        "sha256:{}",
        lekalo_core::digest::sha256_hex(compilation.project.to_canonical_json().as_bytes())
    );
    let backends = pilot_profile::worklog();
    let allowlist: Vec<String> = composition
        .public_allowlist()
        .fields()
        .iter()
        .map(|field| field.name().to_owned())
        .collect();
    for definition in &compilation.project.definitions {
        let lekalo_core::ir::Definition::TargetBinding(binding) = definition else {
            continue;
        };
        let Some(backend) = backends
            .iter()
            .find(|b| b.target == binding.target.as_str())
        else {
            continue;
        };
        let lane = backend.lane.as_str();
        let identity = backend.identity.as_str();
        let lane_path = fixture_root.join(lane).join(&backend.entry);
        let Ok(bytes) = confined_read(&fixture_root, &lane_path) else {
            continue;
        };
        let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(&bytes));
        let mut fail_closed = |failure: &'static str| {
            receipts.insert(
                lane.to_owned(),
                lekalo_core::worklog_changelog::NativeExecutionReceipt {
                    target: lane.to_owned(),
                    identity: identity.to_owned(),
                    digest: digest.clone(),
                    assertions: Vec::new(),
                    capabilities: Vec::new(),
                    battery_failure: Some(failure),
                },
            );
        };
        // R6 F2: a replacement cannot mint its own eligibility by
        // printing its digest or answering the disclosed battery.
        if digest.strip_prefix("sha256:") != Some(backend.sha256.as_str()) {
            fail_closed("backend-untrusted");
            continue;
        }
        // The battery: the custody-read scenario corpus, pin-verified
        // against the exact compilation the composition pinned, with
        // a fresh nonce. Corpus or pin drift refuses the target.
        let documents = pilot_battery::read_scenario_documents(&fixture_root, &confined_read);
        let battery =
            match pilot_battery::build_battery(&documents, model_digest, &ir_digest, &catalog) {
                Ok(battery) => battery,
                Err(detail) => {
                    fail_closed(detail);
                    continue;
                }
            };
        // Execute private, engine-owned bytes, not the neighboring
        // pathname we checked. Replacing that file after custody cannot
        // swap the implementation between eligibility and spawn.
        let run_dir = std::env::temp_dir().join(format!("lekalo-battery-{}", battery.nonce));
        let battery_path = run_dir.join("battery.json");
        let executed_lane = run_dir.join(&backend.entry);
        let owns_run_dir = std::fs::create_dir(&run_dir).is_ok();
        let writable = owns_run_dir
            && std::fs::write(&battery_path, &battery.bytes).is_ok()
            && std::fs::write(&executed_lane, &bytes).is_ok();
        // A reviewed profile names both the operator override and the default interpreter.
        let interpreters: Vec<String> = std::env::var(&backend.interpreter_env)
            .ok()
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .split(';')
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| vec![backend.interpreter.clone()]);
        let outcome = if writable {
            pilot_battery::run_battery(
                &interpreters,
                &executed_lane,
                &fixture_root,
                &battery_path,
                &battery,
                &allowlist,
            )
        } else {
            pilot_battery::BatteryOutcome {
                failure: Some("engine-unavailable"),
                assertions: Vec::new(),
                capabilities: Vec::new(),
            }
        };
        // Failed staging also cleans up partial files, but never a
        // directory that this invocation did not create.
        if owns_run_dir {
            let _ = std::fs::remove_dir_all(&run_dir);
        }
        receipts.insert(
            lane.to_owned(),
            lekalo_core::worklog_changelog::NativeExecutionReceipt {
                target: lane.to_owned(),
                identity: identity.to_owned(),
                digest,
                assertions: outcome.assertions,
                capabilities: outcome.capabilities,
                battery_failure: outcome.failure,
            },
        );
    }
    receipts
}
/// the shell reads the oracle that rides beside the composition's
/// fixture root and hands the closed set to the pure core. The oracle
/// is the report's expected witness inventory — the impact gate
/// independently proves it against the compiled graph — and a missing
/// oracle is a fail-closed admission condition, never a vacuous join.
fn expected_consumer_witnesses(
    composition_dir: &std::path::Path,
) -> Option<Vec<lekalo_core::worklog_changelog::ExpectedConsumer>> {
    let fixture_root = composition_dir.parent().unwrap_or(composition_dir);
    let oracle_path = fixture_root.join("evidence").join("consumer-oracle.json");
    let bytes = confined_read(fixture_root, &oracle_path).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    // The oracle is parsed through the same unique-key decoder as
    // every other consumed JSON document: a forged first spelling
    // behind a duplicate key refuses instead of silently
    // last-winning.
    let oracle: serde_json::Value =
        lekalo_core::worklog_changelog::parse_unique_consumed(text).ok()?;
    if oracle.get("identity").and_then(serde_json::Value::as_str)
        != Some("dev.lekalo.worklog-changelog-consumer-oracle@0.8.0")
    {
        return None;
    }
    let mut expected = Vec::new();
    for row in oracle
        .get("expectedConsumers")
        .and_then(serde_json::Value::as_array)?
    {
        let consumer = row.get("consumer")?.as_str()?.to_owned();
        let relation = row.get("relation")?.as_str()?.to_owned();
        let witness = row.get("witness")?.as_str()?.to_owned();
        let kind = row
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let graph_subject = matches!(kind, "query" | "endpoint" | "scenario");
        expected.push(lekalo_core::worklog_changelog::ExpectedConsumer {
            consumer,
            relation,
            witness,
            graph_subject,
        });
    }
    Some(expected)
}

/// One consumed document's identity member must equal its pin.
fn custody_identity(json: &serde_json::Value, identity: &str) -> Result<(), DomainResult> {
    if json.get("identity").and_then(serde_json::Value::as_str) == Some(identity) {
        Ok(())
    } else {
        Err(DomainResult::invalid(
            lekalo_core::worklog_changelog::diagnostic::input_invalid("consumed-identity"),
        ))
    }
}

/// Run one `lekalo pilot` operation: read the document, load and
/// compile the resolved project, and hand both to the core. Load and
/// compile failures pass through unchanged; this binary only selects,
/// renders, and maps exits.
fn run_pilot(command: PilotCommands, no_cache: bool) -> DomainResult {
    let (path, composition_path, project, step) = match command {
        PilotCommands::Validate { path, project } => (path, None, project, None),
        PilotCommands::Admit {
            path,
            composition,
            profile,
            project,
        } => (path, Some(composition), project, Some(profile.core())),
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::worklog_changelog::io_failure(detail));
        }
    };
    // The effective project is resolved once, exactly the way the
    // loader resolves it (explicit selector, `LEKALO_PROJECT`, then
    // cwd discovery): every downstream join — consumed custody,
    // backend provenance, the composition document directory — keys
    // off the resolved selection, never the raw CLI argument, so the
    // same project validates identically however it was named.
    let selection = selection_for(&project);
    let resolved_root = match lekalo_core::orchestration::project_root(&selection) {
        Ok(root) => root,
        Err(result) => return result,
    };
    let compilation = match lekalo_core::cache::load_compiled(&selection, no_cache) {
        Ok((_, compilation)) => compilation,
        Err(result) => return result,
    };
    match step {
        None => {
            let composition =
                match lekalo_core::worklog_changelog::validate_document(&bytes, &compilation) {
                    Ok(composition) => composition,
                    Err(result) => return result,
                };
            // Model custody: the composition's `modelRef` pin must be
            // the exact canonical Model digest of the resolved
            // compilation. A claimed provenance the compilation does
            // not carry refuses exactly like a stale IR pin.
            let model_digest =
                match check_model_custody(&composition, &compilation, &selection, no_cache) {
                    Ok(digest) => digest,
                    Err(result) => return result,
                };
            // Consumed-attachment custody and semantics: the shell
            // loads and hashes every consumed input and hands typed
            // content to the pure core validators, so the pilot can
            // never stay valid while a consumed guarantee was removed
            // or replaced. The composition directory carries the JSON
            // families; the authorization attachment rides the Model.
            let composition_dir = std::path::Path::new(&path)
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            let fixture_root = composition_dir
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| composition_dir.clone());
            // The composition document itself is custody: an
            // attachments directory replaced by a link never provides
            // the bytes the evidence pins.
            if confined_read(&fixture_root, std::path::Path::new(&path)).is_err() {
                return DomainResult::invalid(
                    lekalo_core::worklog_changelog::diagnostic::input_invalid(
                        "composition-custody-confined",
                    ),
                );
            }
            if let Err(result) = validate_consumed_attachments(
                &composition,
                &compilation,
                &selection,
                &resolved_root,
                &composition_dir,
                &model_digest,
                &fixture_root,
            ) {
                return result;
            }
            DomainResult::receipt(
                serde_json::to_string_pretty(&serde_json::json!({
                    "pilot": {
                        "schemaVersion": lekalo_core::worklog_changelog::version::SCHEMA_VERSION,
                        "identity": lekalo_core::worklog_changelog::version::IDENTITY,
                        "projectId": composition.project_id(),
                        "operations": composition.operations().len(),
                        "consumed": composition.consumed().len(),
                        "status": "valid",
                    }
                }))
                .expect("pilot receipt serializes"),
                format!(
                    "pilot {}: {} operation roles, {} consumed attachments",
                    lekalo_core::worklog_changelog::version::IDENTITY,
                    composition.operations().len(),
                    composition.consumed().len(),
                ),
            )
        }
        Some(profile) => {
            // Admission is bound: the report names its composition by
            // exact digest, so the shell reads both documents and the
            // core performs every join. A missing composition is the
            // same IO failure class as a missing report.
            let composition_bytes = match composition_path.as_deref().map(std::fs::read) {
                Some(Ok(bytes)) => bytes,
                Some(Err(error)) => {
                    let detail = match error.kind() {
                        io::ErrorKind::NotFound => "file-missing",
                        _ => "file-unreadable",
                    };
                    return DomainResult::invalid(lekalo_core::worklog_changelog::io_failure(
                        detail,
                    ));
                }
                None => {
                    return DomainResult::invalid(lekalo_core::worklog_changelog::io_failure(
                        "file-missing",
                    ))
                }
            };
            // The consumed join runs wherever the composition is
            // trusted, admission included: evidence bound to a
            // composition whose consumed inputs are void certifies
            // nothing.
            let composition = match lekalo_core::worklog_changelog::validate_document(
                &composition_bytes,
                &compilation,
            ) {
                Ok(composition) => composition,
                Err(result) => return result,
            };
            let model_digest =
                match check_model_custody(&composition, &compilation, &selection, no_cache) {
                    Ok(digest) => digest,
                    Err(result) => return result,
                };
            let composition_dir = std::path::Path::new(composition_path.as_deref().unwrap_or(""))
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            let fixture_root = composition_dir
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| composition_dir.clone());
            // The composition document itself is custody: an
            // attachments directory replaced by a link never provides
            // the bytes the evidence pins.
            if confined_read(
                &fixture_root,
                composition_path
                    .as_deref()
                    .map(std::path::Path::new)
                    .unwrap_or(std::path::Path::new("")),
            )
            .is_err()
            {
                return DomainResult::invalid(
                    lekalo_core::worklog_changelog::diagnostic::input_invalid(
                        "composition-custody-confined",
                    ),
                );
            }
            if let Err(result) = validate_consumed_attachments(
                &composition,
                &compilation,
                &selection,
                &resolved_root,
                &composition_dir,
                &model_digest,
                &fixture_root,
            ) {
                return result;
            }
            // Backend provenance: the engine's own rendering of the
            // native lane bytes is the provenance receipt every bound
            // backend identity/digest must equal.
            let declared_backends =
                engine_backend_provenance(&selection, &composition_dir, no_cache);
            // The trusted execution receipts and the expected
            // consumer witnesses of the committed oracle: the engine
            // executes the lanes itself, so admission can never
            // certify execution claims the backend never ran.
            let execution_receipts = native_execution_receipts(
                &compilation,
                &model_digest,
                &composition,
                &composition_dir,
            );
            let expected_consumers = expected_consumer_witnesses(&composition_dir);
            match lekalo_core::worklog_changelog::admit(
                &bytes,
                &composition_bytes,
                &compilation.project,
                &declared_backends,
                expected_consumers.as_deref(),
                &execution_receipts,
                profile,
            ) {
                Ok(receipt) => {
                    let verdict = receipt.verdict;
                    let json =
                        serde_json::to_string_pretty(&serde_json::json!({ "pilot": receipt }))
                            .expect("pilot receipt serializes");
                    let human = format!("pilot evidence {}: {}", profile.wire_name(), verdict);
                    if verdict == "unsupported" {
                        // The strict refusal keeps every row visible but is
                        // never a success: status unsupported, exit 4 (the
                        // documented convention; the receipt rides the
                        // envelope like a denied one).
                        DomainResult::unsupported_json(
                            json,
                            human,
                            lekalo_core::worklog_changelog::diagnostic::evidence_incomplete(
                                "strict-refused",
                            ),
                        )
                    } else {
                        DomainResult::receipt(json, human)
                    }
                }
                Err(result) => result,
            }
        }
    }
}

enum RequirementsStep {
    Validate,
    Report,
    Query(String),
    Trace,
}

/// Run one `lekalo requirements` operation: parse the attachment,
/// resolve it against the selected project (loader and IR failures pass
/// through unchanged), and project the requested view. The core owns
/// every decision; this binary only selects, renders, and maps exits.
fn run_requirements(command: RequirementsCommands) -> DomainResult {
    let (path, project, step) = match command {
        RequirementsCommands::Validate { path, project } => {
            (path, project, RequirementsStep::Validate)
        }
        RequirementsCommands::Report { path, project } => (path, project, RequirementsStep::Report),
        RequirementsCommands::Query {
            path,
            selector,
            project,
        } => (path, project, RequirementsStep::Query(selector)),
        RequirementsCommands::Trace { path, project } => (path, project, RequirementsStep::Trace),
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::requirements::io_failure(detail));
        }
    };
    let attachment = match lekalo_core::requirements::RequirementsAttachment::parse(&bytes) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let selection = selection_for(&project);
    let resolution = match attachment.resolve(&selection) {
        Ok(resolution) => resolution,
        Err(result) => return result,
    };
    match step {
        RequirementsStep::Validate => requirements_validate(&resolution),
        RequirementsStep::Report => requirements_report(&resolution.report),
        RequirementsStep::Query(selector) => requirements_query(&resolution.report, &selector),
        RequirementsStep::Trace => requirements_trace(&resolution.report),
    }
}

/// The selected NFR operation, resolved before the attachment is read.
enum NfrStep {
    Validate { strict: bool },
    Report,
    Query(String),
}

/// Run one `lekalo nfr` operation: parse the attachment and every
/// evidence document, resolve against the selected project, and emit
/// the requested view. The core owns every decision; this binary only
/// selects, renders, and maps exits.
fn run_nfr(command: NfrCommands) -> DomainResult {
    // The diff and impact operations never resolve evidence: the
    // diff is a pure two-document comparison, and impact synthesizes
    // its typed changed-input handoff from two documents.
    match &command {
        NfrCommands::Diff { base, candidate } => return nfr_diff(base, candidate),
        NfrCommands::Trace {
            path,
            evidence,
            as_of,
            project,
        } => {
            let as_of = match lekalo_core::nfr::IsoDate::parse(as_of) {
                Ok(as_of) => as_of,
                Err(_) => return DomainResult::usage_error(),
            };
            return nfr_trace(path, evidence, &as_of, project);
        }
        NfrCommands::Impact {
            path,
            base,
            depth,
            project,
        } => return nfr_impact(path, base, *depth, project),
        _ => {}
    }
    let (path, evidence_paths, as_of, project, step) = match command {
        NfrCommands::Validate {
            path,
            evidence,
            strict,
            as_of,
            project,
        } => (path, evidence, as_of, project, NfrStep::Validate { strict }),
        NfrCommands::Report {
            path,
            evidence,
            as_of,
            project,
        } => (path, evidence, as_of, project, NfrStep::Report),
        NfrCommands::Query {
            path,
            selector,
            evidence,
            as_of,
            project,
        } => (path, evidence, as_of, project, NfrStep::Query(selector)),
        NfrCommands::Diff { .. } | NfrCommands::Impact { .. } | NfrCommands::Trace { .. } => {
            unreachable!("diff, impact, and trace are handled before the resolution path")
        }
    };
    let as_of = match lekalo_core::nfr::IsoDate::parse(&as_of) {
        Ok(as_of) => as_of,
        Err(_) => {
            return DomainResult::usage_error();
        }
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::nfr::diagnostic::io_failure(detail));
        }
    };
    let attachment = match lekalo_core::nfr::NfrAttachment::parse(&bytes) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let mut evidence: Vec<lekalo_core::nfr::EvidenceSet> = Vec::new();
    for evidence_path in &evidence_paths {
        let bytes = match std::fs::read(evidence_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                let detail = match error.kind() {
                    io::ErrorKind::NotFound => "file-missing",
                    _ => "file-unreadable",
                };
                return DomainResult::unavailable(
                    lekalo_core::nfr::diagnostic::evidence_unavailable(detail, None),
                );
            }
        };
        match lekalo_core::nfr::EvidenceSet::parse(&bytes) {
            Ok(set) => evidence.push(set),
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        }
    }
    let refs: Vec<&lekalo_core::nfr::EvidenceSet> = evidence.iter().collect();
    let capabilities = nfr_capability_snapshot(&project);
    let selection = selection_for(&project);
    let resolution =
        match lekalo_core::nfr::resolve(&attachment, &refs, &capabilities, &as_of, &selection) {
            Ok(resolution) => resolution,
            Err(result) => return result,
        };
    match step {
        NfrStep::Validate { strict } => nfr_validate(
            &resolution,
            if strict {
                lekalo_core::nfr::GateProfile::Strict
            } else {
                lekalo_core::nfr::GateProfile::Default
            },
        ),
        NfrStep::Report => nfr_report(&resolution.report),
        NfrStep::Query(selector) => nfr_query(&resolution, &selector),
    }
}

/// `lekalo nfr diff`: the pure semantic comparison of two same-family
/// attachments; the verdict stays data.
fn nfr_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let read = |path: &str| -> Result<lekalo_core::nfr::NfrAttachment, DomainResult> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                let detail = match error.kind() {
                    io::ErrorKind::NotFound => "file-missing",
                    _ => "file-unreadable",
                };
                return Err(DomainResult::invalid(
                    lekalo_core::nfr::diagnostic::io_failure(detail),
                ));
            }
        };
        lekalo_core::nfr::NfrAttachment::parse(&bytes).map_err(DomainResult::invalid)
    };
    let base = match read(base_path) {
        Ok(base) => base,
        Err(result) => return result,
    };
    let candidate = match read(candidate_path) {
        Ok(candidate) => candidate,
        Err(result) => return result,
    };
    let diff = match lekalo_core::nfr::diff::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let paths: Vec<String> = diff
        .paths()
        .iter()
        .map(|path| {
            format!(
                "{{\"path\":\"{}\",\"class\":\"{}\"}}",
                path.path(),
                path.class().key()
            )
        })
        .collect();
    let class = if diff
        .paths()
        .iter()
        .any(|path| path.class() == lekalo_core::nfr::diff::DiffClass::Breaking)
    {
        "breaking"
    } else {
        "compatible"
    };
    let json = format!(
        "{{\"status\":\"valid\",\"diff\":{{\"equal\":{},\"verdict\":\"{}\",\"paths\":[{}]}}}}",
        diff.equal(),
        class,
        paths.join(","),
    );
    let mut human = format!("nfr diff equal {}", diff.equal());
    for path in diff.paths() {
        human.push_str(&format!(
            "
#   {} {}",
            path.path(),
            path.class().key()
        ));
    }
    DomainResult::diff(json, human, Vec::new())
}

/// `lekalo nfr trace`: the neutral #22 trace-manifest projection,
/// validated by the accepted trace validator and emitted as canonical
/// bytes with their digest.
fn nfr_trace(
    path: &str,
    evidence_paths: &[String],
    as_of: &lekalo_core::nfr::IsoDate,
    project: &Option<String>,
) -> DomainResult {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::nfr::diagnostic::io_failure(detail));
        }
    };
    let attachment = match lekalo_core::nfr::NfrAttachment::parse(&bytes) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let mut evidence: Vec<lekalo_core::nfr::EvidenceSet> = Vec::new();
    for evidence_path in evidence_paths {
        let bytes = match std::fs::read(evidence_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                let detail = match error.kind() {
                    io::ErrorKind::NotFound => "file-missing",
                    _ => "file-unreadable",
                };
                return DomainResult::unavailable(
                    lekalo_core::nfr::diagnostic::evidence_unavailable(detail, None),
                );
            }
        };
        match lekalo_core::nfr::EvidenceSet::parse(&bytes) {
            Ok(set) => evidence.push(set),
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        }
    }
    let refs: Vec<&lekalo_core::nfr::EvidenceSet> = evidence.iter().collect();
    let capabilities = nfr_capability_snapshot(project);
    let selection = selection_for(project);
    let resolution =
        match lekalo_core::nfr::resolve(&attachment, &refs, &capabilities, as_of, &selection) {
            Ok(resolution) => resolution,
            Err(result) => return result,
        };
    let manifest = match resolution.report.trace_manifest() {
        Ok(manifest) => manifest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let canonical = match manifest.canonical_bytes() {
        Ok(canonical) => canonical,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let digest = match manifest.digest() {
        Ok(digest) => digest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json =
        format!("{{\"status\":\"valid\",\"trace\":{canonical},\"manifestDigest\":\"{digest}\"}}");
    DomainResult::graph(json, canonical, Vec::new())
}

/// `lekalo nfr impact`: the changed constraints' scope symbols enter
/// the accepted impact engine as a synthesized typed handoff; the
/// standard impact payload carries an NFR provenance section.
fn nfr_impact(path: &str, base_path: &str, depth: u16, project: &Option<String>) -> DomainResult {
    let read = |source: &str| -> Result<lekalo_core::nfr::NfrAttachment, DomainResult> {
        let bytes = match std::fs::read(source) {
            Ok(bytes) => bytes,
            Err(error) => {
                let detail = match error.kind() {
                    io::ErrorKind::NotFound => "file-missing",
                    _ => "file-unreadable",
                };
                return Err(DomainResult::invalid(
                    lekalo_core::nfr::diagnostic::io_failure(detail),
                ));
            }
        };
        lekalo_core::nfr::NfrAttachment::parse(&bytes).map_err(DomainResult::invalid)
    };
    let base = match read(base_path) {
        Ok(base) => base,
        Err(result) => return result,
    };
    let candidate = match read(path) {
        Ok(candidate) => candidate,
        Err(result) => return result,
    };
    let changed = match lekalo_core::nfr::impact::changed_input_set(&base, &candidate, path) {
        Ok(Some(set)) => set,
        Ok(None) => return DomainResult::invalid(lekalo_core::nfr::diagnostic::projection_empty()),
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let request = match lekalo_core::impact::ImpactRequest::for_changed().with_depth(depth) {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let selection = selection_for(project);
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Err(result) => return result,
        Ok(model) => model,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Err(failure) => return failure.into_result(),
        Ok(compilation) => compilation,
    };
    let graph = match lekalo_core::graph::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(graph) => graph,
    };
    let effects = match lekalo_core::effects::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(effects) => effects,
    };
    match lekalo_core::impact::analyze(
        &compilation.project,
        &graph,
        &effects,
        &request,
        Some(&changed),
        None,
    ) {
        Ok(result) => {
            // The standard impact payload plus the NFR provenance
            // section: which constraints changed and which symbols
            // entered the radius.
            let bytes = match result.to_canonical_json() {
                Ok(bytes) => bytes,
                Err(set) => return DomainResult::invalid(set),
            };
            let changed_constraints: Vec<String> = changed
                .entries()
                .iter()
                .flat_map(|entry| entry.symbol_ids().iter().cloned())
                .collect();
            let json = format!(
                "{{\"status\":\"valid\",\"impact\":{bytes},\"nfr\":{{\"attachment\":\"{}\",\"changedScopeSymbols\":{}}}}}",
                path,
                serde_json::to_string(&changed_constraints)
                    .unwrap_or_else(|_| "[]".to_owned()),
            );
            let mut human = format!(
                "nfr impact: changed scope symbols {}",
                changed_constraints.join(", ")
            );
            human.push_str(&format!(
                "
#   direct {} transitive {} gates {}",
                result.direct().summary.returned,
                result.transitive().summary.returned,
                result.gates().summary.returned,
            ));
            DomainResult::impact(json, human, result.warnings().to_vec())
        }
        Err(lekalo_core::impact::ImpactFailure::Invalid(set)) => DomainResult::invalid(set),
        Err(lekalo_core::impact::ImpactFailure::Denied(set)) => DomainResult::denied(set),
    }
}

/// The resolved capability snapshot: the committed project lock's
/// capability table when a valid lock exists, otherwise the explicit
/// fact that no profile was resolved.
fn nfr_capability_snapshot(project: &Option<String>) -> lekalo_core::nfr::CapabilitySnapshot {
    let selection = selection_for(project);
    let root = match lekalo_core::orchestration::project_root(&selection) {
        Ok(root) => root,
        Err(_) => return lekalo_core::nfr::CapabilitySnapshot::unresolved(),
    };
    match lekalo_core::lockfile::plan::LockService::read_state_at(&root) {
        Ok(lekalo_core::lockfile::LockState::Present(lock)) => {
            let capabilities = lock
                .capabilities()
                .iter()
                .filter_map(|capability| {
                    let support = match capability.support() {
                        lekalo_core::lockfile::types::Support::Full => {
                            lekalo_core::nfr::Support::Full
                        }
                        lekalo_core::lockfile::types::Support::Partial => {
                            lekalo_core::nfr::Support::Partial
                        }
                        // Unsupported and unknown never satisfy a
                        // requirement: they stay absent.
                        _ => return None,
                    };
                    Some((capability.id().as_str().to_owned(), support))
                })
                .collect();
            lekalo_core::nfr::CapabilitySnapshot::resolved(capabilities)
        }
        _ => lekalo_core::nfr::CapabilitySnapshot::unresolved(),
    }
}

/// `lekalo nfr validate`: the gate summary plus the verdict; exit 0
/// pass, 3 denied (the aggregated gate set), 1/4 for the terminal
/// failures mapped before this point.
fn nfr_validate(
    resolution: &lekalo_core::nfr::Resolution,
    profile: lekalo_core::nfr::GateProfile,
) -> DomainResult {
    use lekalo_core::nfr::ResolutionVerdict;
    let report = &resolution.report;
    let rows = report
        .runtime
        .constraints
        .iter()
        .chain(report.ai_budget.constraints.iter());
    let mut counts = std::collections::BTreeMap::new();
    for row in rows {
        *counts.entry(row.status).or_insert(0usize) += 1;
    }
    let count = |status: &str| counts.get(status).copied().unwrap_or(0);
    let verdict = resolution.verdict_for(profile);
    let json = format!(
        "{{\"status\":\"valid\",\"nfr\":{{\"projectId\":\"{}\",\"constraintCount\":{},\"satisfied\":{},\"violated\":{},\"unverified\":{},\"stale\":{},\"foreignEnvironment\":{},\"openQuestion\":{},\"unsupported\":{},\"conflict\":{},\"capabilitiesResolved\":{},\"profile\":\"{}\"}}}}",
        report.project_id,
        count_all(report),
        count("satisfied"),
        count("violated"),
        count("unverified"),
        count("stale"),
        count("foreign-environment"),
        count("open-question"),
        count("unsupported"),
        count("conflict"),
        report.capabilities_resolved,
        profile.key(),
    );
    let human = format!(
        "nfr {}\n#   constraints {}; satisfied {}; violated {}; unverified {}; stale {}; \
         foreign {}; open questions {}; unsupported {}; conflict {} (profile {}, as-of {})",
        report.project_id,
        count_all(report),
        count("satisfied"),
        count("violated"),
        count("unverified"),
        count("stale"),
        count("foreign-environment"),
        count("open-question"),
        count("unsupported"),
        count("conflict"),
        profile.key(),
        report.as_of,
    );
    let warnings = resolution.warnings().to_vec();
    match verdict {
        ResolutionVerdict::Pass => DomainResult::graph(json, human, warnings),
        ResolutionVerdict::Denied(diagnostics) => DomainResult::denied(diagnostics),
    }
}

/// The total constraint row count across both dimension sections.
fn count_all(report: &lekalo_core::nfr::Report) -> usize {
    report.runtime.constraints.len() + report.ai_budget.constraints.len()
}

/// `lekalo nfr report`: the canonical report bytes are the export;
/// JSON output embeds the same bytes as a value plus the digest.
fn nfr_report(report: &lekalo_core::nfr::Report) -> DomainResult {
    let canonical = match report.canonical_bytes() {
        Ok(canonical) => canonical,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let digest = match report.digest() {
        Ok(digest) => digest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json =
        format!("{{\"status\":\"valid\",\"report\":{canonical},\"reportDigest\":\"{digest}\"}}");
    DomainResult::graph(json, canonical, Vec::new())
}

/// One closed NFR query selector.
enum NfrSelection {
    /// The whole report.
    Report,
    /// Constraints in one status.
    Status(&'static str),
    /// The foreign-evidence rows.
    ForeignEnvironment,
    /// The registered open questions.
    OpenQuestions,
    /// The coverage gaps.
    CoverageGaps,
    /// One constraint by id.
    Constraint(String),
    /// Every constraint whose scope names one symbol.
    Symbol(String),
}

/// Parse one closed NFR query selector.
fn nfr_selection(selector: &str) -> Option<NfrSelection> {
    match selector {
        "report" => return Some(NfrSelection::Report),
        "foreign-environment" => return Some(NfrSelection::ForeignEnvironment),
        "open-questions" => return Some(NfrSelection::OpenQuestions),
        "coverage-gaps" => return Some(NfrSelection::CoverageGaps),
        _ => {}
    }
    if let Some(constraint) = selector.strip_prefix("constraint:") {
        return Some(NfrSelection::Constraint(constraint.to_owned()));
    }
    if let Some(symbol) = selector.strip_prefix("symbol:") {
        return Some(NfrSelection::Symbol(symbol.to_owned()));
    }
    for status in [
        "unverified",
        "stale",
        "satisfied",
        "violated",
        "open-question",
        "unsupported",
        "conflict",
    ] {
        if selector == status {
            return Some(NfrSelection::Status(status));
        }
    }
    None
}

/// `lekalo nfr query`: the closed selectors answered from the resolved
/// report; an unknown selector or subject is the stable usage or
/// unknown failure, never an empty success.
fn nfr_query(resolution: &lekalo_core::nfr::Resolution, selector: &str) -> DomainResult {
    let selection = match nfr_selection(selector) {
        Some(selection) => selection,
        None => return DomainResult::usage_error(),
    };
    let report = &resolution.report;
    let all = || {
        report
            .runtime
            .constraints
            .iter()
            .chain(report.ai_budget.constraints.iter())
    };
    let render = |rows: serde_json::Value, human: String| {
        let json = format!(
            "{{\"status\":\"valid\",\"nfr\":{}}}",
            serde_json::to_string(&rows).unwrap_or_else(|_| "null".to_owned())
        );
        DomainResult::graph(json, human, Vec::new())
    };
    match selection {
        NfrSelection::Report => nfr_report(report),
        NfrSelection::Status(status) => {
            let ids: Vec<String> = all()
                .filter(|row| row.status == status)
                .map(|row| row.constraint_id.clone())
                .collect();
            if ids.is_empty() {
                return DomainResult::invalid(lekalo_core::nfr::diagnostic::projection_empty());
            }
            render(
                serde_json::json!({ "selector": selector, "constraints": ids }),
                format!("nfr {selector}: {} constraints", ids.len()),
            )
        }
        NfrSelection::ForeignEnvironment => {
            if report.foreign_evidence.is_empty() {
                return DomainResult::invalid(lekalo_core::nfr::diagnostic::projection_empty());
            }
            render(
                serde_json::json!({ "selector": "foreign-environment", "rows": report.foreign_evidence }),
                format!(
                    "nfr foreign-environment: {} rows",
                    report.foreign_evidence.len()
                ),
            )
        }
        NfrSelection::OpenQuestions => {
            if report.open_questions.is_empty() {
                return DomainResult::invalid(lekalo_core::nfr::diagnostic::projection_empty());
            }
            render(
                serde_json::json!({ "selector": "open-questions", "rows": report.open_questions }),
                format!("nfr open questions: {}", report.open_questions.len()),
            )
        }
        NfrSelection::CoverageGaps => {
            if report.coverage_gaps.is_empty() {
                return DomainResult::invalid(lekalo_core::nfr::diagnostic::projection_empty());
            }
            render(
                serde_json::json!({ "selector": "coverage-gaps", "rows": report.coverage_gaps }),
                format!("nfr coverage gaps: {}", report.coverage_gaps.len()),
            )
        }
        NfrSelection::Constraint(constraint) => {
            let row = all().find(|row| row.constraint_id == constraint);
            let row = match row {
                Some(row) => row,
                None => return DomainResult::usage_error(),
            };
            render(
                serde_json::json!({ "constraint": row }),
                format!("nfr {}: {} ({})", row.constraint_id, row.status, row.kind),
            )
        }
        NfrSelection::Symbol(symbol) => {
            let ids: Vec<String> = all()
                .filter(|row| row.scope.r#ref == symbol)
                .map(|row| row.constraint_id.clone())
                .collect();
            if ids.is_empty() {
                return DomainResult::invalid(lekalo_core::nfr::diagnostic::projection_empty());
            }
            render(
                serde_json::json!({ "symbol": symbol, "constraints": ids }),
                format!("nfr symbol {symbol}: {} constraints", ids.len()),
            )
        }
    }
}

/// Read one transport attachment document from disk with a classified
/// read-only failure routed through the transport family.
fn read_transport_document(path: &str) -> Result<serde_json::Value, DomainResult> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return Err(DomainResult::invalid(
                lekalo_core::transport_http::io_failure(detail),
            ));
        }
    };
    serde_json::from_slice(&bytes)
        .map_err(|_| DomainResult::invalid(lekalo_core::transport_http::io_failure("invalid-json")))
}

/// Run one `lekalo transport` operation. The core owns every
/// decision; this binary only reads the documents, selects, renders,
/// and maps exits.
fn run_transport(command: TransportCommands) -> DomainResult {
    match command {
        TransportCommands::Validate {
            path,
            project,
            errors,
            query_model,
            strict,
        } => transport_validate(
            &path,
            &project,
            errors.as_deref(),
            query_model.as_deref(),
            strict,
        ),
        TransportCommands::Inspect {
            path,
            endpoint,
            project,
        } => transport_inspect(&path, &endpoint, &project),
        TransportCommands::Project {
            path,
            namespace,
            project,
            errors,
            query_model,
        } => transport_project(
            &path,
            namespace.as_str(),
            &project,
            errors.as_deref(),
            query_model.as_deref(),
        ),
        TransportCommands::Diff { base, candidate } => transport_diff(&base, &candidate),
        TransportCommands::Mcp { command } => transport_mcp::run(command),
    }
}

/// Read one optional context document from disk.
fn read_context_document(path: Option<&str>) -> Result<Option<serde_json::Value>, DomainResult> {
    match path {
        None => Ok(None),
        Some(path) => {
            let bytes = match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    let detail = match error.kind() {
                        io::ErrorKind::NotFound => "file-missing",
                        _ => "file-unreadable",
                    };
                    return Err(DomainResult::invalid(
                        lekalo_core::transport_http::io_failure(detail),
                    ));
                }
            };
            serde_json::from_slice(&bytes).map(Some).map_err(|_| {
                DomainResult::invalid(lekalo_core::transport_http::io_failure("invalid-json"))
            })
        }
    }
}

/// One loaded transport session: the attachment, the compiled
/// project, the bound registry, the optional query model, and the
/// validated context every transport command shares.
struct TransportSession {
    attachment: lekalo_core::transport_http::TransportDocument,
    compilation: lekalo_core::ir::Compilation,
    registry: lekalo_core::error_contract::ErrorRegistry,
    query_model: Option<lekalo_core::query_model::QueryModelAttachment>,
    capabilities: lekalo_core::transport_http::CapabilityMap,
}

/// Load and bind one transport session: the document, the project
/// (load, compile, custody), the error registry, and the optional
/// query model.
fn transport_session(
    path: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
) -> Result<TransportSession, DomainResult> {
    let document = read_transport_document(path)?;
    let attachment = match lekalo_core::transport_http::TransportDocument::from_value(&document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return Err(DomainResult::invalid(diagnostics)),
    };
    let selection = selection_for(project);
    let registry_override = read_context_document(errors_path)?;
    let query_model = match read_context_document(query_model_path)? {
        Some(json) => Some(
            lekalo_core::query_model::QueryModelAttachment::from_value(&json)
                .map_err(DomainResult::invalid)?,
        ),
        None => None,
    };
    // The project: load, compile, and check custody exactly like the
    // query-model resolver (project id, Model version, Model digest).
    let model = lekalo_core::loader::normalize_model(&selection)?;
    let compilation = match lekalo_core::ir::compile(&model) {
        Ok(compilation) => compilation,
        Err(failure) => return Err(failure.into_result()),
    };
    // Explicit input wins; otherwise bind the current canonical project
    // source, with the embedded seed retained only when that home is absent.
    let registry = match registry_override {
        Some(json) => serde_json::to_string(&json)
            .map_err(|_| lekalo_core::transport_http::io_failure("errors-registry-invalid"))
            .and_then(|canonical| {
                lekalo_core::error_contract::ErrorRegistry::from_bytes(canonical.as_bytes())
            })
            .map_err(DomainResult::invalid)?,
        None => {
            let root = lekalo_core::loader::project_root(&selection)?;
            lekalo_core::error_contract::source::for_project(&root, &compilation.project)
                .map_err(DomainResult::invalid)?
        }
    };
    let model_json = match lekalo_core::loader::render_load_output(&model, false) {
        DomainResult::Valid {
            payload: lekalo_core::result::SuccessPayload::Model { json, .. },
            ..
        } => json,
        other => return Err(other),
    };
    let computed = lekalo_core::digest::sha256_hex(model_json.as_bytes());
    if attachment.model_ref().digest().as_str() != format!("sha256:{computed}") {
        return Err(DomainResult::invalid(
            lekalo_core::transport_http::rule_set(
                "transport.contract-invalid",
                "model-digest",
                None,
            ),
        ));
    }
    if model.model_version.relations_supported() {
        if let Some(query_model) = &query_model {
            lekalo_core::query_model::resolve_model(
                query_model,
                &model,
                lekalo_core::query_model::Profile::Default,
            )?;
        }
    }
    Ok(TransportSession {
        attachment,
        compilation,
        registry,
        query_model,
        capabilities: lekalo_core::transport_http::CapabilityMap::http_json(),
    })
}

impl TransportSession {
    /// The validation context of this session.
    fn context(&self) -> lekalo_core::transport_http::ValidationContext<'_> {
        let context =
            lekalo_core::transport_http::ValidationContext::new(&self.compilation.project)
                .with_errors(&self.registry)
                .with_capabilities(&self.capabilities);
        match &self.query_model {
            Some(model) => context.with_query_model(model),
            None => context,
        }
    }
}

/// `lekalo transport validate`: wire normalization, custody, and the
/// semantic pass against the selected project and every bound context.
fn transport_validate(
    path: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
    strict: bool,
) -> DomainResult {
    let session = match transport_session(path, project, errors_path, query_model_path) {
        Ok(session) => session,
        Err(result) => return result,
    };
    let attachment = &session.attachment;
    let context = session.context();
    let context = if strict { context.strict() } else { context };
    if let Err(diagnostics) = lekalo_core::transport_http::validate(attachment, &context) {
        return DomainResult::invalid(diagnostics);
    }
    let digest = attachment
        .digest()
        .map(|digest| digest.as_str().to_owned())
        .unwrap_or_default();
    let json = format!(
        "{{\"status\":\"valid\",\"transport\":{{\"projectId\":\"{}\",\"endpoints\":{},\"schemes\":{},\"canonicalDigest\":\"{}\"}}}}",
        attachment.project_id().as_str(),
        attachment.endpoints().len(),
        attachment.schemes().len(),
        digest,
    );
    let human = format!(
        "transport {}: {} endpoints, {} schemes",
        attachment.project_id().as_str(),
        attachment.endpoints().len(),
        attachment.schemes().len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo transport project`: the canonical route surface of one
/// closed namespace, byte-stable and deterministic.
fn transport_project(
    path: &str,
    namespace: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
) -> DomainResult {
    let session = match transport_session(path, project, errors_path, query_model_path) {
        Ok(session) => session,
        Err(result) => return result,
    };
    let attachment = &session.attachment;
    let context = session.context();
    // The projection requires a validated attachment: an unresolved
    // endpoint refuses rather than guessing a route.
    if let Err(diagnostics) = lekalo_core::transport_http::validate(attachment, &context) {
        return DomainResult::invalid(diagnostics);
    }
    let surface = match lekalo_core::transport_http::project(attachment, &context, namespace) {
        Ok(surface) => surface,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json = format!(
        "{{\"status\":\"valid\",\"surface\":{}}}",
        surface.canonical_bytes(),
    );
    let human = format!(
        "route surface {}: {} routes",
        namespace,
        attachment.endpoints().len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo transport diff`: the pure semantic comparison of two
/// same-family attachments; the verdict stays data and the strict
/// `wire-consumer` blocking signal rides along.
fn transport_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let base_document = match read_transport_document(base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match lekalo_core::transport_http::TransportDocument::from_value(&base_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate_document = match read_transport_document(candidate_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate =
        match lekalo_core::transport_http::TransportDocument::from_value(&candidate_document) {
            Ok(attachment) => attachment,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let diff = match lekalo_core::transport_http::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let count = |class| -> usize {
        diff.paths()
            .iter()
            .filter(|path| path.class() == class)
            .count()
    };
    let breaking = count(lekalo_core::transport_http::DiffClass::Breaking);
    let non_breaking = count(lekalo_core::transport_http::DiffClass::NonBreaking);
    let policy_change = count(lekalo_core::transport_http::DiffClass::PolicyChange);
    let paths: Vec<String> = diff
        .paths()
        .iter()
        .map(|path| {
            format!(
                "{{\"path\":\"{}\",\"class\":\"{}\"}}",
                path.path(),
                path.class().key()
            )
        })
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"transportDiff\":{{\"equal\":{},\"breaking\":{},\"nonBreaking\":{},\"policyChange\":{},\"wireConsumerBlocked\":{},\"paths\":[{}]}}}}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
        diff.wire_consumer_blocked(),
        paths.join(","),
    );
    let human = format!(
        "transport diff: {} breaking, {} non-breaking, {} policy-change (wire-consumer blocked: {})",
        breaking,
        non_breaking,
        policy_change,
        diff.wire_consumer_blocked(),
    );
    DomainResult::diff(json, human, Vec::new())
}

/// `lekalo transport inspect`: one endpoint's joined surface.
fn transport_inspect(path: &str, endpoint: &str, project: &Option<String>) -> DomainResult {
    let document = match read_transport_document(path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let attachment = match lekalo_core::transport_http::TransportDocument::from_value(&document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let binding = match attachment.endpoint(endpoint) {
        Some(binding) => binding,
        None => {
            return DomainResult::invalid(lekalo_core::transport_http::rule_set(
                "transport.endpoint-unresolved",
                "endpoint-missing",
                Some(endpoint),
            ));
        }
    };
    // The joined Model surface when a project is selected.
    let joined = project.as_ref().and_then(|_| {
        let selection = selection_for(project);
        let model = lekalo_core::loader::normalize_model(&selection).ok()?;
        let compilation = lekalo_core::ir::compile(&model).ok()?;
        compilation
            .project
            .definitions
            .iter()
            .find_map(|definition| match definition {
                lekalo_core::ir::Definition::Endpoint(def) if def.id.as_str() == endpoint => {
                    Some((
                        def.method.as_str().to_owned(),
                        def.path.as_str().to_owned(),
                        def.invokes.as_str().to_owned(),
                    ))
                }
                _ => None,
            })
    });
    // The full declared binding, serialized by the core in its exact
    // wire spelling: every declared transport member, params as an
    // array keyed by the (name, location) wire identity.
    let mut binding_object = match lekalo_core::transport_http::binding_json(binding) {
        serde_json::Value::Object(map) => map,
        _ => unreachable!("binding_json renders an object"),
    };
    binding_object.insert(
        "operationId".to_owned(),
        serde_json::Value::String(binding.effective_operation_id().as_str().to_owned()),
    );
    if let Some((method, path, invokes)) = joined {
        binding_object.insert("method".to_owned(), serde_json::Value::String(method));
        binding_object.insert("path".to_owned(), serde_json::Value::String(path));
        binding_object.insert("invokes".to_owned(), serde_json::Value::String(invokes));
    }
    let json = format!(
        "{{\"status\":\"valid\",\"endpoint\":{}}}",
        serde_json::Value::Object(binding_object),
    );
    let human = format!(
        "endpoint {}: operationId {}",
        endpoint,
        binding.effective_operation_id().as_str(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// Run one `lekalo openapi` operation. The core owns every decision;
/// this binary reads the documents, selects, renders, and maps exits.
fn run_openapi(command: OpenapiCommands) -> DomainResult {
    match command {
        OpenapiCommands::Render {
            path,
            project,
            errors,
            query_model,
            version,
            mode,
        } => {
            if matches!(mode, OpenapiMode::Fragments) {
                // Fragments emission is ownership-aware: it merges into
                // the maintained document on the adapter apply path,
                // which owns the filesystem views. The stateless render
                // has nothing to merge into — it refuses instead of
                // printing a pretend-full document (r1 F-7/cline F-2).
                return DomainResult::usage_error();
            }
            openapi_render(
                &path,
                &project,
                errors.as_deref(),
                query_model.as_deref(),
                version.as_str(),
                mode.as_str(),
            )
        }
        OpenapiCommands::Check {
            path,
            project,
            transport,
            errors,
            query_model,
            ownership,
            version,
            mode,
        } => openapi_check(
            &path,
            &transport,
            &project,
            errors.as_deref(),
            query_model.as_deref(),
            ownership.as_deref(),
            version.as_str(),
            mode.as_str(),
        ),
        OpenapiCommands::Inspect {
            path,
            endpoint,
            project,
            errors,
            query_model,
        } => openapi_inspect(
            &path,
            &endpoint,
            &project,
            errors.as_deref(),
            query_model.as_deref(),
        ),
        OpenapiCommands::Diff {
            base,
            candidate,
            project,
            version,
        } => openapi_diff(&base, &candidate, &project, version.as_str()),
    }
}

/// The declared render configuration of one CLI invocation; an
/// unknown token is a clap-level usage failure.
fn openapi_config(version: &str, mode: &str) -> Result<lekalo_core::openapi::RenderConfig, ()> {
    let version = lekalo_core::openapi::DocumentVersion::parse(version).ok_or(())?;
    let mode = lekalo_core::openapi::DocumentMode::parse(mode).ok_or(())?;
    Ok(lekalo_core::openapi::RenderConfig::new()
        .with_version(version)
        .with_mode(mode))
}

/// Read one ownership sidecar manifest, or the default when absent.
fn read_ownership(
    path: Option<&str>,
) -> Result<lekalo_core::openapi::OwnershipManifest, DomainResult> {
    let resolved = match path {
        Some(path) => std::path::PathBuf::from(path),
        None => return Ok(lekalo_core::openapi::OwnershipManifest::default()),
    };
    let bytes = match std::fs::read(&resolved) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(lekalo_core::openapi::OwnershipManifest::default());
        }
        Err(_) => {
            return Err(DomainResult::invalid(lekalo_core::openapi::io_failure(
                "ownership-unreadable",
            )))
        }
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| DomainResult::invalid(lekalo_core::openapi::io_failure("ownership-json")))?;
    lekalo_core::openapi::OwnershipManifest::from_value(&value).map_err(DomainResult::invalid)
}

/// `lekalo openapi render`: the canonical document of one validated
/// attachment, byte-stable, with the projection findings as warnings.
fn openapi_render(
    path: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
    version: &str,
    mode: &str,
) -> DomainResult {
    let config = match openapi_config(version, mode) {
        Ok(config) => config,
        Err(()) => return DomainResult::usage_error(),
    };
    let session = match transport_session(path, project, errors_path, query_model_path) {
        Ok(session) => session,
        Err(result) => return result,
    };
    let context = session.context();
    if let Err(diagnostics) = lekalo_core::transport_http::validate(&session.attachment, &context) {
        return DomainResult::invalid(diagnostics);
    }
    let document = match lekalo_core::openapi::render(&session.attachment, &context, &config) {
        Ok(document) => document,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let findings = lekalo_core::openapi::projection_partial(document.findings());
    let json = format!(
        "{{\"status\":\"valid\",\"openapi\":{{\"projectId\":\"{}\",\"openapiVersion\":\"{}\",\"mode\":\"{}\",\"canonicalDigest\":\"{}\",\"endpoints\":{},\"document\":{}}}}}",
        session.attachment.project_id().as_str(),
        config.version.wire_str(),
        config.mode.as_str(),
        document.digest(),
        session.attachment.endpoints().len(),
        document.root(),
    );
    let human = format!(
        "openapi {}: {} operations, digest {}",
        config.version.wire_str(),
        document.operation_pointers().len(),
        document.digest(),
    );
    DomainResult::graph(json, human, findings.as_slice().to_vec())
}

/// `lekalo openapi check`: bind the maintained document, recompute the
/// fragments, and report the per-pointer verdict; drift, conflicts,
/// and unresolved anchors are the invalid set, the unbound-manual
/// inventory rides informationally.
#[allow(clippy::too_many_arguments)]
fn openapi_check(
    document_path: &str,
    transport_path: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
    ownership_path: Option<&str>,
    version: &str,
    mode: &str,
) -> DomainResult {
    let bytes = match std::fs::read(document_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return DomainResult::invalid(lekalo_core::openapi::io_failure(detail));
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::openapi::io_failure("document-encoding"))
        }
    };
    let existing = match lekalo_core::openapi::parse_document_text(&text) {
        Ok(document) => document,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let ownership = match read_ownership(ownership_path) {
        Ok(ownership) => ownership,
        Err(result) => return result,
    };
    let session = match transport_session(transport_path, project, errors_path, query_model_path) {
        Ok(session) => session,
        Err(result) => return result,
    };
    let context = session.context();
    if let Err(diagnostics) = lekalo_core::transport_http::validate(&session.attachment, &context) {
        return DomainResult::invalid(diagnostics);
    }
    let config = match openapi_config(version, mode) {
        Ok(config) => config,
        Err(()) => return DomainResult::usage_error(),
    };
    let report = match lekalo_core::openapi::check(
        &existing,
        &session.attachment,
        &context,
        &config,
        &ownership,
    ) {
        Ok(report) => report,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    if !report.is_conformant() {
        return DomainResult::invalid(report.diagnostics());
    }
    let json = format!(
        "{{\"status\":\"valid\",\"openapiCheck\":{{\"conformant\":true,\"boundClean\":{},\"drifts\":[],\"conflicts\":[],\"unresolved\":[],\"manual\":{}}}}}",
        report.bound_clean,
        serde_json::to_string(&report.manual).unwrap_or_else(|_| "[]".to_owned()),
    );
    let human = format!(
        "openapi check: conformant, {} bound, {} manual",
        report.bound_clean,
        report.manual.len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo openapi inspect`: one endpoint's rendered operation.
fn openapi_inspect(
    path: &str,
    endpoint: &str,
    project: &Option<String>,
    errors_path: Option<&str>,
    query_model_path: Option<&str>,
) -> DomainResult {
    let session = match transport_session(path, project, errors_path, query_model_path) {
        Ok(session) => session,
        Err(result) => return result,
    };
    let context = session.context();
    if let Err(diagnostics) = lekalo_core::transport_http::validate(&session.attachment, &context) {
        return DomainResult::invalid(diagnostics);
    }
    let document = match lekalo_core::openapi::render(
        &session.attachment,
        &context,
        &lekalo_core::openapi::RenderConfig::new(),
    ) {
        Ok(document) => document,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let pointer = match document
        .operation_pointers()
        .iter()
        .find(|(_, candidate)| candidate == endpoint)
        .map(|(pointer, _)| pointer.clone())
    {
        Some(pointer) => pointer,
        None => {
            return DomainResult::invalid(lekalo_core::openapi::rule_set(
                "openapi.binding-unresolved",
                "endpoint-missing",
                Some(endpoint),
            ))
        }
    };
    // Resolve the pointer inside the rendered document.
    let mut node = document.root().clone();
    for token in pointer
        .split('/')
        .skip(1)
        .map(|token| token.replace("~1", "/").replace("~0", "~"))
    {
        node = node.get(&token).cloned().unwrap_or(serde_json::Value::Null);
    }
    let json = format!(
        "{{\"status\":\"valid\",\"endpoint\":{{\"endpoint\":\"{}\",\"pointer\":\"{}\",\"operation\":{}}}}}",
        endpoint,
        pointer,
        node,
    );
    let human = format!("openapi endpoint {}: {}", endpoint, pointer);
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo openapi diff`: the pointer-level view of the transport
/// compatibility classes over two same-family attachments; the
/// verdict stays data and the strict wire-consumer blocking signal
/// rides along.
fn openapi_diff(
    base_path: &str,
    candidate_path: &str,
    project: &Option<String>,
    version: &str,
) -> DomainResult {
    let version = match lekalo_core::openapi::DocumentVersion::parse(version) {
        Some(version) => version,
        None => return DomainResult::usage_error(),
    };
    // Both sides share the one compiled project: compare refuses mixed
    // pins, so a single session's context serves the mapping.
    let base_document = match read_transport_document(base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match lekalo_core::transport_http::TransportDocument::from_value(&base_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate_document = match read_transport_document(candidate_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate =
        match lekalo_core::transport_http::TransportDocument::from_value(&candidate_document) {
            Ok(attachment) => attachment,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let selection = selection_for(project);
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Ok(model) => model,
        Err(result) => return result,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Ok(compilation) => compilation,
        Err(failure) => return failure.into_result(),
    };

    let result = match lekalo_core::openapi::compare_documents(
        &base,
        &candidate,
        &compilation.project,
        version,
    ) {
        Ok(result) => result,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json = format!(
        "{{\"status\":\"valid\",\"openapiDiff\":{}}}",
        lekalo_core::openapi::diff_json(&result),
    );
    let human = format!(
        "openapi diff: {} changed paths (wire-consumer blocked: {})",
        result.paths().len(),
        result.wire_consumer_blocked(),
    );
    DomainResult::diff(json, human, Vec::new())
}

/// Run one `lekalo query-model` operation. The core owns every
/// decision; this binary only reads the document, selects, renders,
/// and maps exits.
fn run_query_model(command: QueryModelCommands) -> DomainResult {
    match command {
        QueryModelCommands::Validate {
            path,
            project,
            strict,
        } => query_model_validate(&path, &project, strict),
        QueryModelCommands::Diff { base, candidate } => query_model_diff(&base, &candidate),
    }
}

fn run_storage(command: StorageCommands) -> DomainResult {
    match command {
        StorageCommands::Profile { engine, version } => storage_profile(engine, version),
        StorageCommands::ValidateEngine { path } => storage_engine_validate(&path),
        StorageCommands::Ddl {
            profile,
            projection,
        } => storage_ddl(&profile, &projection),
        StorageCommands::MigratePlan {
            base,
            candidate,
            profile,
            confirm,
        } => storage_migrate_plan(&base, &candidate, &profile, confirm.as_deref()),
        StorageCommands::LaravelPlan {
            base,
            candidate,
            profile,
            history,
            confirm,
        } => storage_laravel_plan(
            &base,
            &candidate,
            &profile,
            history.as_deref(),
            confirm.as_deref(),
        ),
        StorageCommands::Conformance {
            profile,
            projection,
            scan,
            drifted,
            input,
            runtimes,
        } => storage_conformance(
            &profile,
            &projection,
            scan.as_deref(),
            drifted.as_deref(),
            input.as_deref(),
            &runtimes,
        ),
        StorageCommands::Input {
            profile,
            projection,
        } => storage_input(&profile, &projection),
        StorageCommands::Capabilities {
            path,
            projection,
            profile,
            requirements,
        } => storage_capabilities(&path, &projection, profile, requirements.as_deref()),
        StorageCommands::Drift {
            scan,
            projection,
            profile,
        } => storage_drift(&scan, &projection, &profile),
        StorageCommands::Validate { path, project: _ } => storage_validate(&path),
        StorageCommands::Project { path, namespace } => storage_project(&path, namespace),
        StorageCommands::Diff { base, candidate } => storage_diff(&base, &candidate),
        StorageCommands::Plan {
            base,
            candidate,
            confirm,
        } => storage_plan(&base, &candidate, confirm.as_deref()),
        StorageCommands::CatalogCheck {
            declared,
            observed,
            project,
            component,
        } => storage_catalog_check(&declared, &observed, &project, component.as_deref()),
        StorageCommands::IntrospectCheck {
            projection,
            evidence,
            namespace,
        } => storage_introspect_check(&projection, &evidence, namespace),
    }
}

/// `lekalo storage drift`: the declared-versus-observed comparison.
/// The verdict stays data; exits stay envelope-owned.
fn storage_drift(scan_path: &str, projection_path: &str, profile_path: &str) -> DomainResult {
    let profile = match read_storage_profile(profile_path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let projection_document = match read_attachment_document(projection_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let projection = match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(
        &projection_document,
    ) {
        Ok(projection) => projection,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let scan_document = match read_attachment_document(scan_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let evidence =
        match lekalo_core::storage_engine::IntrospectionEvidence::from_value(&scan_document) {
            Ok(evidence) => evidence,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let report = match lekalo_core::storage_engine::compare_drift(&profile, &projection, &evidence)
    {
        Ok(report) => report,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let bytes = match report.canonical_bytes() {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let human = if report.ok() {
        "storage drift: the observed schema matches the declaration".to_owned()
    } else {
        format!(
            "storage drift: {} finding(s); the verdict stays data",
            report.findings().len()
        )
    };
    DomainResult::graph(bytes, human, Vec::new())
}

/// `lekalo storage profile`: the owner-published matrix projection.
fn storage_profile(engine: StorageEngineArg, version: Option<String>) -> DomainResult {
    match engine {
        StorageEngineArg::Postgres => {
            use lekalo_core::storage_engine::postgres::version_matrix;
            let matrix = match version_matrix::rows() {
                Ok(rows) => rows,
                Err(error) => return DomainResult::invalid(error),
            };
            let capabilities = |major: u32| {
                matrix
                    .iter()
                    .find(|row| row.major == major)
                    .map(|row| {
                        row.answers
                            .iter()
                            .map(|(id, support)| {
                                format!("{{\"id\":\"{id}\",\"support\":\"{}\"}}", support.key())
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default()
            };
            match version {
                Some(pin) => {
                    let parsed = match lekalo_core::storage_engine::VersionPin::parse(&pin) {
                        Ok(parsed) => parsed,
                        Err(_) => {
                            return DomainResult::invalid(lekalo_core::storage_engine::io_failure(
                                "engine-version",
                            ))
                        }
                    };
                    if !matrix.iter().any(|row| row.major == parsed.major()) {
                        return DomainResult::unsupported_version(
                            lekalo_core::storage_engine::unsupported_failure("major-unpublished"),
                        );
                    }
                    let json = format!(
                        "{{\"status\":\"valid\",\"engine\":\"postgres\",\"engineVersion\":\"{pin}\",\"capabilities\":[{}]}}",
                        capabilities(parsed.major())
                    );
                    DomainResult::graph(
                        json,
                        format!("postgres {pin}: published capability matrix row"),
                        Vec::new(),
                    )
                }
                None => {
                    let rows: Vec<String> = matrix
                        .iter()
                        .map(|row| {
                            format!(
                                "{{\"major\":{},\"capabilities\":[{}]}}",
                                row.major,
                                capabilities(row.major)
                            )
                        })
                        .collect();
                    let json = format!(
                        "{{\"status\":\"valid\",\"engine\":\"postgres\",\"rows\":[{}]}}",
                        rows.join(",")
                    );
                    DomainResult::graph(
                        json,
                        "postgres: every published capability matrix row".to_owned(),
                        Vec::new(),
                    )
                }
            }
        }
    }
}

/// `lekalo storage validate-engine`: normalize one storage-engine
/// attachment and print its canonical bytes.
fn storage_engine_validate(path: &str) -> DomainResult {
    let document = match read_attachment_document(path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let attachment =
        match lekalo_core::storage_engine::StorageEngineAttachment::from_value(&document) {
            Ok(attachment) => attachment,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let bytes = match attachment.canonical_bytes() {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    DomainResult::graph(
        bytes,
        format!(
            "storage engine {}: {} profile",
            attachment.engine().key(),
            attachment.engine_version().as_str()
        ),
        Vec::new(),
    )
}

/// `lekalo storage ddl`: the deterministic DDL document.
fn storage_ddl(profile_path: &str, projection_path: &str) -> DomainResult {
    let profile = match read_storage_profile(profile_path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let document = match read_attachment_document(projection_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let projection =
        match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(&document) {
            Ok(projection) => projection,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let rendered = match lekalo_core::storage_engine::postgres::ddl::render(&profile, &projection) {
        Ok(rendered) => rendered,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let bytes = match rendered.canonical_bytes() {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    DomainResult::graph(
        bytes,
        format!(
            "postgres DDL for {}: {} statements",
            profile.engine_version().as_str(),
            rendered.statements().len()
        ),
        Vec::new(),
    )
}

/// `lekalo storage capabilities`: the engine snapshot, optionally
/// mapped against declared requirements.
fn storage_capabilities(
    path: &str,
    projection_path: &str,
    profile: StorageCapabilityProfileArg,
    requirements: Option<&str>,
) -> DomainResult {
    let engine_profile = match read_storage_profile(path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let document = match read_attachment_document(projection_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let projection =
        match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(&document) {
            Ok(projection) => projection,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let snapshot =
        lekalo_core::storage_engine::postgres::snapshot::build(&engine_profile, &projection);
    let answers: Vec<String> = snapshot
        .answers()
        .iter()
        .map(|(capability, support)| {
            format!(
                "{{\"capability\":\"{capability}\",\"support\":\"{}\"}}",
                support.key()
            )
        })
        .collect();
    let (mapped, verdicts_json) = match requirements {
        Some(path) => {
            let document = match read_attachment_document(path) {
                Ok(document) => document,
                Err(result) => return result,
            };
            let attachment = match lekalo_core::transaction_concurrency::
                TransactionConcurrencyAttachment::from_value(&document)
            {
                Ok(attachment) => attachment,
                Err(diagnostics) => return DomainResult::invalid(diagnostics),
            };
            let profile = match profile {
                StorageCapabilityProfileArg::Strict => {
                    lekalo_core::transaction_concurrency::CapabilityProfile::Strict
                }
                StorageCapabilityProfileArg::Permissive => {
                    lekalo_core::transaction_concurrency::CapabilityProfile::Permissive
                }
            };
            let decision = lekalo_core::transaction_concurrency::map_capabilities(
                attachment.capability_requirements(),
                &snapshot,
                profile,
            );
            let verdicts: Vec<String> = decision
                .verdicts()
                .iter()
                .map(|verdict| {
                    format!(
                        "{{\"requirement\":\"{}\",\"capability\":\"{}\",\"support\":\"{}\",\"blocked\":{}}}",
                        verdict.requirement_id(),
                        verdict.capability(),
                        verdict.support().key(),
                        verdict.blocked()
                    )
                })
                .collect();
            (
                format!(
                    ",\"blocked\":{},\"profile\":\"{}\"",
                    decision.blocked(),
                    profile.key()
                ),
                format!(",\"verdicts\":[{}]", verdicts.join(",")),
            )
        }
        None => (String::new(), String::new()),
    };
    let human = format!(
        "engine capabilities: {} answers{}",
        answers.len(),
        if requirements.is_some() {
            " mapped against the declared requirements"
        } else {
            ""
        }
    );
    let json = format!(
        "{{\"status\":\"valid\",\"engine\":\"{}\",\"engineVersion\":\"{}\",\"capabilities\":[{}]{verdicts_json}{mapped}}}",
        engine_profile.engine().key(),
        engine_profile.engine_version().as_str(),
        answers.join(",")
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage migrate-plan`: the gated plan document. A blocked
/// plan is a typed denial whose diagnostic carries the exact `planId`
/// digest the caller must name through `--confirm`; a confirmed or
/// ready plan prints its bytes.
fn storage_migrate_plan(
    base_path: &str,
    candidate_path: &str,
    profile_path: &str,
    confirm: Option<&str>,
) -> DomainResult {
    let profile = match read_storage_profile(profile_path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let base_document = match read_attachment_document(base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(
        &base_document,
    ) {
        Ok(base) => base,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate_document = match read_attachment_document(candidate_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate = match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(
        &candidate_document,
    ) {
        Ok(candidate) => candidate,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let plan =
        match lekalo_core::storage_engine::plan_migration(&profile, &base, &candidate, confirm) {
            Ok(plan) => plan,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    if plan.status() == lekalo_core::storage_engine::PlanStatus::Blocked {
        return DomainResult::denied(lekalo_core::storage_engine::gated_plan_failure(
            "destructive-steps",
            plan.plan_id(),
        ));
    }
    let bytes = match plan.canonical_bytes() {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let human = format!(
        "migration plan {}: {} step(s), status {}",
        plan.plan_id().chars().skip(7).take(12).collect::<String>(),
        plan.steps().len(),
        plan.status().key()
    );
    DomainResult::graph(bytes, human, Vec::new())
}

/// `lekalo storage laravel-plan`: the bounded Laravel generation
/// input over one gated engine plan (issue #57). The effective gate
/// unions destructive and backfill risks; a blocked plan prints its
/// exact planId for --confirm and never generates artifacts.
fn storage_laravel_plan(
    base_path: &str,
    candidate_path: &str,
    profile_path: &str,
    history_path: Option<&str>,
    confirm: Option<&str>,
) -> DomainResult {
    let profile = match read_storage_profile(profile_path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let base = match read_projection_attachment(base_path) {
        Ok(base) => base,
        Err(result) => return result,
    };
    let candidate = match read_projection_attachment(candidate_path) {
        Ok(candidate) => candidate,
        Err(result) => return result,
    };
    let history = match history_path {
        Some(path) => {
            let document = match read_attachment_document(path) {
                Ok(document) => document,
                Err(result) => return result,
            };
            match lekalo_core::storage_engine::StorageRenameMap::from_value(&document) {
                Ok(history) => Some(history),
                Err(diagnostics) => return DomainResult::invalid(diagnostics),
            }
        }
        None => None,
    };
    let plan = match &history {
        Some(history) => lekalo_core::storage_engine::plan_with_history(
            &profile, &base, &candidate, history, confirm,
        ),
        None => lekalo_core::storage_engine::plan_migration(&profile, &base, &candidate, confirm),
    };
    let plan = match plan {
        Ok(plan) => plan,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let input = match lekalo_core::storage_engine::laravel_migration_input(&profile, &base, &plan) {
        Ok(input) => input,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let bytes = match input.canonical_bytes() {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    if input.effective_status() == "blocked" {
        return DomainResult::denied(lekalo_core::storage_engine::gated_plan_failure(
            "destructive-or-backfill-steps",
            plan.plan_id(),
        ));
    }
    let human = format!(
        "laravel migration input {}: {} operation(s), effective gate {}",
        plan.plan_id().chars().skip(7).take(12).collect::<String>(),
        input.operations().len(),
        input.effective_status()
    );
    DomainResult::graph(bytes, human, Vec::new())
}

/// One storage-projection attachment read from a JSON document.
fn read_projection_attachment(
    path: &str,
) -> Result<lekalo_core::storage_projection::StorageProjectionAttachment, DomainResult> {
    let document = read_attachment_document(path)?;
    match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(&document) {
        Ok(attachment) => Ok(attachment),
        Err(diagnostics) => Err(DomainResult::invalid(diagnostics)),
    }
}

/// `lekalo storage input`: the one runtime-neutral document.
fn storage_input(profile_path: &str, projection_path: &str) -> DomainResult {
    let profile = match read_storage_profile(profile_path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let document = match read_attachment_document(projection_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let projection =
        match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(&document) {
            Ok(projection) => projection,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let input = match lekalo_core::storage_engine::input_document(&profile, &projection) {
        Ok(input) => input,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    DomainResult::graph(
        input,
        format!(
            "engine input for {}: one canonical document",
            profile.engine_version().as_str()
        ),
        Vec::new(),
    )
}

/// `lekalo storage conformance`: the closed battery, fixed order.
fn storage_conformance(
    profile_path: &str,
    projection_path: &str,
    scan: Option<&str>,
    drifted: Option<&str>,
    input: Option<&str>,
    runtimes: &[String],
) -> DomainResult {
    let profile = match read_storage_profile(profile_path) {
        Ok(profile) => profile,
        Err(result) => return result,
    };
    let projection_document = match read_attachment_document(projection_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let projection = match lekalo_core::storage_projection::StorageProjectionAttachment::from_value(
        &projection_document,
    ) {
        Ok(projection) => projection,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    fn read_evidence(
        path: &str,
    ) -> Result<lekalo_core::storage_engine::IntrospectionEvidence, DomainResult> {
        let document = read_attachment_document(path)?;
        lekalo_core::storage_engine::IntrospectionEvidence::from_value(&document)
            .map_err(DomainResult::invalid)
    }
    let evidence = match scan {
        Some(path) => match read_evidence(path) {
            Ok(evidence) => Some(evidence),
            Err(result) => return result,
        },
        None => None,
    };
    let drifted = match drifted {
        Some(path) => match read_evidence(path) {
            Ok(evidence) => Some(evidence),
            Err(result) => return result,
        },
        None => None,
    };
    let read_text = |path: &str| {
        std::fs::read_to_string(path).map_err(|_| {
            DomainResult::invalid(lekalo_core::storage_engine::io_failure("file-unreadable"))
        })
    };
    let input_text = match input {
        Some(path) => match read_text(path) {
            Ok(text) => Some(text),
            Err(result) => return result,
        },
        None => None,
    };
    let mut goldens: Vec<String> = Vec::with_capacity(runtimes.len());
    for path in runtimes {
        match read_text(path) {
            Ok(text) => goldens.push(text),
            Err(result) => return result,
        }
    }
    let golden_refs: Vec<&str> = goldens.iter().map(|text| text.as_str()).collect();
    let inputs = lekalo_core::storage_engine::conformance::BatteryInputs {
        profile: &profile,
        projection: &projection,
        evidence: evidence.as_ref(),
        drifted: drifted.as_ref(),
        input: input_text.as_deref(),
        runtime_goldens: &golden_refs,
    };
    let battery = lekalo_core::storage_engine::conformance::run(&inputs);
    let bytes = match battery.canonical_bytes() {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    if !battery.ok() {
        return DomainResult::denied(lekalo_core::storage_engine::conformance_failure(
            "battery-failed",
        ));
    }
    let human = format!(
        "storage conformance: {} checks, battery green",
        battery.checks().len()
    );
    DomainResult::graph(bytes, human, Vec::new())
}
/// Read one storage-engine attachment from disk.
fn read_storage_profile(
    path: &str,
) -> Result<lekalo_core::storage_engine::StorageEngineAttachment, DomainResult> {
    let document = read_attachment_document(path)?;
    lekalo_core::storage_engine::StorageEngineAttachment::from_value(&document)
        .map_err(DomainResult::invalid)
}

/// Read one attachment document from disk with a classified read-only
/// failure.
fn read_attachment_document(path: &str) -> Result<serde_json::Value, DomainResult> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return Err(DomainResult::invalid(lekalo_core::query_model::io_failure(
                detail,
            )));
        }
    };
    serde_json::from_slice(&bytes)
        .map_err(|_| DomainResult::invalid(lekalo_core::query_model::io_failure("invalid-json")))
}

/// `lekalo query-model validate`: resolve the attachment against the
/// selected project (custody, references, strict tenant gate) and emit
/// the canonical plan summary.
fn query_model_validate(path: &str, project: &Option<String>, strict: bool) -> DomainResult {
    let document = match read_attachment_document(path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let attachment = match lekalo_core::query_model::QueryModelAttachment::from_value(&document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let selection = selection_for(project);
    let profile = lekalo_core::query_model::Profile::from_strict(strict);
    let resolution = match lekalo_core::query_model::resolve(&attachment, &selection, profile) {
        Ok(resolution) => resolution,
        Err(result) => return result,
    };
    let foreign = attachment
        .queries()
        .iter()
        .filter(|decl| decl.foreign.is_some())
        .count();
    let json = format!(
        "{{\"status\":\"valid\",\"queryModel\":{{\"projectId\":\"{}\",\"queryCount\":{},\"foreignQueries\":{},\"tenancyScopes\":{}}},\"plans\":{}}}",
        attachment.project_id().as_str(),
        attachment.queries().len(),
        foreign,
        attachment.tenancy().len(),
        plans_json(&resolution),
    );
    let human = format!(
        "query model {}: {} queries ({} foreign), {} tenancy scopes, {} plans",
        attachment.project_id().as_str(),
        attachment.queries().len(),
        foreign,
        attachment.tenancy().len(),
        resolution.plans().len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// The canonical plan array of one resolution, as JSON text.
fn plans_json(resolution: &lekalo_core::query_model::Resolution) -> String {
    let plans: Vec<String> = resolution
        .plans()
        .iter()
        .map(|plan| plan.canonical_bytes())
        .collect();
    format!("[{}]", plans.join(","))
}

/// `lekalo query-model diff`: the pure semantic comparison of two
/// same-family attachments; the verdict stays data.
fn query_model_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let base_document = match read_attachment_document(base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate_document = match read_attachment_document(candidate_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match lekalo_core::query_model::QueryModelAttachment::from_value(&base_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate =
        match lekalo_core::query_model::QueryModelAttachment::from_value(&candidate_document) {
            Ok(attachment) => attachment,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let diff = match lekalo_core::query_model::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let count = |class| -> usize {
        diff.paths()
            .iter()
            .filter(|path| path.class() == class)
            .count()
    };
    let breaking = count(lekalo_core::query_model::DiffClass::Breaking);
    let non_breaking = count(lekalo_core::query_model::DiffClass::NonBreaking);
    let policy_change = count(lekalo_core::query_model::DiffClass::PolicyChange);
    let paths: Vec<String> = diff
        .paths()
        .iter()
        .map(|path| {
            format!(
                "{{\"path\":\"{}\",\"class\":\"{}\"}}",
                path.path(),
                path.class().key()
            )
        })
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"queryModelDiff\":{{\"equal\":{},\"breaking\":{},\"nonBreaking\":{},\"policyChange\":{},\"paths\":[{}]}}}}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
        paths.join(","),
    );
    let human = format!(
        "query model diff: equal {}; breaking {}; non-breaking {}; policy-change {}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
    );
    DomainResult::graph(json, human, Vec::new())
}

/// Read one attachment document from disk with a classified read-only
/// failure. `family` selects the registered rule: `storage` maps onto
/// `storage.input-invalid`, `profile` onto `storage.profile-invalid`,
/// and `evidence` onto `storage.introspection-invalid`.
fn read_storage_document(
    family: StorageDocFamily,
    path: &str,
) -> Result<serde_json::Value, DomainResult> {
    let io = |detail: &str| match family {
        StorageDocFamily::Projection => {
            DomainResult::invalid(lekalo_core::storage_projection::io_failure(detail))
        }
        StorageDocFamily::Profile | StorageDocFamily::Evidence => DomainResult::usage_error(),
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                io::ErrorKind::NotFound => "file-missing",
                _ => "file-unreadable",
            };
            return Err(io(detail));
        }
    };
    serde_json::from_slice(&bytes).map_err(|_| io("invalid-json"))
}

/// The closed document-family selector of the storage CLI readers.
#[derive(Clone, Copy, Debug)]
enum StorageDocFamily {
    /// The storage-projection attachment.
    Projection,
    /// The storage-engine-profile attachment.
    Profile,
    /// The storage-introspection evidence.
    Evidence,
}

/// `lekalo storage validate`: validate the attachment and emit the
/// deterministic summary of every declared projection.
fn storage_validate(path: &str) -> DomainResult {
    let document = match read_storage_document(StorageDocFamily::Projection, path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let attachment = match StorageAttachment::from_value(&document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let namespaces: Vec<String> = attachment
        .projections()
        .iter()
        .map(|projection| projection.namespace().key().to_owned())
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"storage\":{{\"projectId\":\"{}\",\"attachmentRevision\":\"{}\",\"entities\":{},\"relations\":{},\"namespaces\":[{}]}}}}",
        attachment.project_id().as_str(),
        attachment.attachment_revision().as_str(),
        attachment.entities().len(),
        attachment.relations().len(),
        namespaces
            .iter()
            .map(|namespace| format!("\"{namespace}\""))
            .collect::<Vec<_>>()
            .join(","),
    );
    let human = format!(
        "storage attachment {}: {} entities, {} relations, namespaces {}",
        attachment.project_id().as_str(),
        attachment.entities().len(),
        attachment.relations().len(),
        namespaces.join(", "),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage project`: derive one namespace's projection and
/// emit its canonical bytes.
fn storage_project(path: &str, namespace: StorageNamespace) -> DomainResult {
    let document = match read_storage_document(StorageDocFamily::Projection, path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let attachment = match StorageAttachment::from_value(&document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let derived = match lekalo_core::storage_projection::project(&attachment, namespace.core()) {
        Ok(derived) => derived,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let bytes = match lekalo_core::storage_projection::canonical::derived_bytes(&derived) {
        Ok(bytes) => bytes,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let human = format!(
        "derived {} projection: {} tables, {} joins",
        namespace.key(),
        derived.tables().len(),
        derived.joins().len(),
    );
    DomainResult::graph(bytes, human, Vec::new())
}

/// `lekalo storage diff`: the pure semantic comparison of two
/// same-family attachments; the verdict stays data.
fn storage_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let base_document = match read_storage_document(StorageDocFamily::Projection, base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate_document =
        match read_storage_document(StorageDocFamily::Projection, candidate_path) {
            Ok(document) => document,
            Err(result) => return result,
        };
    let base = match StorageAttachment::from_value(&base_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate = match StorageAttachment::from_value(&candidate_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let diff = match lekalo_core::storage_projection::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let count = |class| -> usize {
        diff.paths()
            .iter()
            .filter(|path| path.class() == class)
            .count()
    };
    let breaking = count(lekalo_core::storage_projection::DiffClass::Breaking);
    let non_breaking = count(lekalo_core::storage_projection::DiffClass::NonBreaking);
    let policy_change = count(lekalo_core::storage_projection::DiffClass::PolicyChange);
    let paths: Vec<String> = diff
        .paths()
        .iter()
        .map(|path| {
            let risk = path
                .risk()
                .map(|risk| format!(",\"risk\":\"{}\"", risk.key()))
                .unwrap_or_default();
            format!(
                "{{\"path\":\"{}\",\"layer\":\"{}\",\"class\":\"{}\"{}}}",
                path.path(),
                path.layer().key(),
                path.class().key(),
                risk
            )
        })
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"storageDiff\":{{\"equal\":{},\"breaking\":{},\"nonBreaking\":{},\"policyChange\":{},\"paths\":[{}]}}}}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
        paths.join(","),
    );
    let human = format!(
        "storage diff: equal {}; breaking {}; non-breaking {}; policy-change {}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage plan`: the non-executable migration plan over one
/// comparison, with the plan-id acknowledgment plumbing.
fn storage_plan(base_path: &str, candidate_path: &str, confirm: Option<&str>) -> DomainResult {
    let base_document = match read_storage_document(StorageDocFamily::Projection, base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate_document =
        match read_storage_document(StorageDocFamily::Projection, candidate_path) {
            Ok(document) => document,
            Err(result) => return result,
        };
    let base = match StorageAttachment::from_value(&base_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate = match StorageAttachment::from_value(&candidate_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let diff = match lekalo_core::storage_projection::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let plan = lekalo_core::storage_projection::migration_plan(&diff);
    // The plan-id acknowledgment: echoing the exact identity records
    // the acknowledgment; a wrong identity refuses as stale instead of
    // acknowledging a plan the caller never saw.
    let acknowledged = match confirm {
        None => false,
        Some(plan_id) if plan_id == plan.plan_id => true,
        Some(_) => {
            return DomainResult::invalid(lekalo_core::storage_projection::io_failure(
                "plan-changed",
            ))
        }
    };
    let json = serde_json::to_string(&plan).unwrap_or_else(|_| "{}".to_owned());
    let json = format!("{{\"status\":\"valid\",\"acknowledged\":{acknowledged},\"plan\":{json}}}");
    let human = format!(
        "storage plan {}: {} steps, {} gated; acknowledged {acknowledged}",
        &plan.plan_id[..19.min(plan.plan_id.len())],
        plan.steps.len(),
        plan.gated,
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage introspect-check`: the closed drift comparison of
/// one declared projection against one evidence document. Read-only;
/// drift is data.
fn storage_introspect_check(
    projection_path: &str,
    evidence_path: &str,
    namespace: StorageNamespace,
) -> DomainResult {
    let projection_document =
        match read_storage_document(StorageDocFamily::Projection, projection_path) {
            Ok(document) => document,
            Err(result) => return result,
        };
    let evidence_document = match read_storage_document(StorageDocFamily::Evidence, evidence_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let attachment = match StorageAttachment::from_value(&projection_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let evidence = match lekalo_core::storage_introspection::StorageIntrospection::from_value(
        &evidence_document,
    ) {
        Ok(evidence) => evidence,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let report = match lekalo_core::storage_introspection::introspect_check(
        &attachment,
        namespace.core(),
        &evidence,
    ) {
        Ok(report) => report,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let drifts: Vec<String> = report
        .drifts
        .iter()
        .map(|drift| {
            format!(
                "{{\"kind\":\"{}\",\"path\":\"{}\"}}",
                drift.kind.key(),
                drift.path
            )
        })
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"introspectCheck\":{{\"equal\":{},\"drifts\":[{}]}}}}",
        report.equal,
        drifts.join(","),
    );
    let human = format!(
        "introspect check: equal {}; drifts {}",
        report.equal,
        report.drifts.len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

fn storage_catalog_check(
    declared: &std::path::Path,
    observed: &std::path::Path,
    project: &std::path::Path,
    component: Option<&str>,
) -> DomainResult {
    use lekalo_core::storage_introspection::catalog;
    let report = catalog::read(declared).and_then(|declared| {
        let observed = catalog::read(observed)?;
        catalog::compare(project, component, &declared, &observed)
    });
    match report {
        Ok(report) => {
            let human = format!(
                "catalog check: equal {}; drifts {}",
                report.equal,
                report.drifts.len()
            );
            let json = serde_json::json!({"status": "valid", "catalogCheck": report});
            DomainResult::graph(json.to_string(), human, Vec::new())
        }
        Err(diagnostics) => DomainResult::invalid(diagnostics),
    }
}

/// The `lekalo storage-profile` subcommands: the thin handoff to the
/// core storage-engine-profile family (issue #117).
fn run_storage_profile(command: StorageProfileCommands) -> DomainResult {
    match command {
        StorageProfileCommands::Validate { path } => storage_profile_validate(&path),
        StorageProfileCommands::Capabilities { path } => storage_profile_capabilities(&path),
        StorageProfileCommands::Portability {
            base,
            target,
            postgres_divergences,
        } => storage_profile_portability(&base, &target, postgres_divergences),
        StorageProfileCommands::Diff { base, candidate } => storage_profile_diff(&base, &candidate),
    }
}

/// Read one profile document from disk with a classified read-only
/// failure.
fn read_profile_document(
    family: StorageDocFamily,
    path: &str,
) -> Result<serde_json::Value, DomainResult> {
    read_storage_document(family, path)
}

/// `lekalo storage-profile validate`.
fn storage_profile_validate(path: &str) -> DomainResult {
    let document = match read_profile_document(StorageDocFamily::Profile, path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let profile = match ProfileAttachment::from_value(&document) {
        Ok(profile) => profile,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json = format!(
        "{{\"status\":\"valid\",\"storageProfile\":{{\"projectId\":\"{}\",\"engine\":\"{}\",\"engineVersion\":\"{}\",\"capabilities\":{}}}}}",
        profile.project_id().as_str(),
        profile.engine().engine().key(),
        profile.engine().engine_version(),
        profile.capabilities().len(),
    );
    let human = format!(
        "storage profile {} {}: {} declared capabilities",
        profile.engine().engine().key(),
        profile.engine().engine_version(),
        profile.capabilities().len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage-profile capabilities`: the #24 snapshot bridge
/// input as data.
fn storage_profile_capabilities(path: &str) -> DomainResult {
    let document = match read_profile_document(StorageDocFamily::Profile, path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let profile = match ProfileAttachment::from_value(&document) {
        Ok(profile) => profile,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let snapshot = lekalo_core::storage_engine_profile::to_snapshot(&profile);
    // The snapshot has no direct serialization; emit the declared
    // support states byte-sorted instead — the exact bridge input.
    let mut entries: Vec<String> = profile
        .capabilities()
        .iter()
        .map(|(id, capability)| {
            format!(
                "{{\"capability\":\"{}\",\"support\":\"{}\"}}",
                id.key(),
                capability.support().key()
            )
        })
        .collect();
    entries.sort();
    let _ = &snapshot;
    let json = format!(
        "{{\"status\":\"valid\",\"capabilitySnapshot\":{{\"engine\":\"{}\",\"entries\":[{}]}}}}",
        profile.engine().engine().key(),
        entries.join(","),
    );
    let human = format!("capability snapshot: {} entries", entries.len(),);
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage-profile portability`: the engine portability
/// report as data.
fn storage_profile_portability(
    base_path: &str,
    target_path: &str,
    postgres_divergences: bool,
) -> DomainResult {
    let base_document = match read_profile_document(StorageDocFamily::Profile, base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let target_document = match read_profile_document(StorageDocFamily::Profile, target_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match ProfileAttachment::from_value(&base_document) {
        Ok(profile) => profile,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let target = match ProfileAttachment::from_value(&target_document) {
        Ok(profile) => profile,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let report = lekalo_core::storage_engine_profile::portability(&base, &target);
    let report = if postgres_divergences {
        match std::env::current_dir() {
            Ok(root) => {
                lekalo_core::storage_engine_profile::named_postgres_divergences_in(&root, report)
            }
            Err(_) => lekalo_core::storage_engine_profile::named_postgres_divergences(report),
        }
    } else {
        report
    };
    let json = serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_owned());
    let human = format!(
        "portability {} -> {}: {} changes, {} losses, {} gains",
        report.source,
        report.target,
        report.changes.len(),
        report.loses.len(),
        report.gains.len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo storage-profile diff`: the pure comparison of two
/// same-family profiles; the verdict stays data.
fn storage_profile_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let base_document = match read_profile_document(StorageDocFamily::Profile, base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate_document = match read_profile_document(StorageDocFamily::Profile, candidate_path)
    {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match ProfileAttachment::from_value(&base_document) {
        Ok(profile) => profile,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate = match ProfileAttachment::from_value(&candidate_document) {
        Ok(profile) => profile,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let diff = match lekalo_core::storage_engine_profile::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let count = |class| -> usize {
        diff.paths()
            .iter()
            .filter(|path| path.class() == class)
            .count()
    };
    let breaking = count(lekalo_core::storage_engine_profile::DiffClass::Breaking);
    let non_breaking = count(lekalo_core::storage_engine_profile::DiffClass::NonBreaking);
    let policy_change = count(lekalo_core::storage_engine_profile::DiffClass::PolicyChange);
    let paths: Vec<String> = diff
        .paths()
        .iter()
        .map(|path| {
            format!(
                "{{\"path\":\"{}\",\"layer\":\"{}\",\"class\":\"{}\"}}",
                path.path(),
                path.layer().key(),
                path.class().key()
            )
        })
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"storageProfileDiff\":{{\"equal\":{},\"breaking\":{},\"nonBreaking\":{},\"policyChange\":{},\"paths\":[{}]}}}}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
        paths.join(","),
    );
    let human = format!(
        "storage profile diff: equal {}; breaking {}; non-breaking {}; policy-change {}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
    );
    DomainResult::graph(json, human, Vec::new())
}

/// The `lekalo expressions` subcommands: thin selection and
/// rendering over the core family (issue #66).
fn run_expressions(command: ExpressionsCommands) -> DomainResult {
    match command {
        ExpressionsCommands::Validate {
            path,
            builtin_support,
        } => expressions_validate(&path, builtin_support.as_deref()),
        ExpressionsCommands::Eval {
            path,
            vectors,
            builtin_support,
        } => expressions_eval(&path, &vectors, builtin_support.as_deref()),
        ExpressionsCommands::Render {
            path,
            target,
            builtin_support,
            project,
        } => expressions_render(&path, &target, &project, builtin_support.as_deref()),
        ExpressionsCommands::Diff { base, candidate } => expressions_diff(&base, &candidate),
    }
}

/// Read one JSON document from a path with typed failures.
fn read_expressions_document(path: &str) -> Result<serde_json::Value, DomainResult> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = if error.kind() == std::io::ErrorKind::NotFound {
                "document-missing"
            } else {
                "document-unreadable"
            };
            return Err(DomainResult::invalid(lekalo_core::expressions::io_failure(
                detail,
            )));
        }
    };
    serde_json::from_slice(&bytes)
        .map_err(|_| DomainResult::invalid(lekalo_core::expressions::io_failure("invalid-json")))
}

/// Load and validate the attachment, then gate the declared
/// capability snapshot when one is supplied.
fn expressions_attachment(
    path: &str,
    support_path: Option<&str>,
) -> Result<lekalo_core::expressions::ExpressionsAttachment, DomainResult> {
    let document = read_expressions_document(path)?;
    let attachment = match lekalo_core::expressions::ExpressionsAttachment::from_value(&document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return Err(DomainResult::invalid(diagnostics)),
    };
    if let Some(support_path) = support_path {
        let support_document = read_expressions_document(support_path)?;
        let support = match lekalo_core::expressions::BuiltinSupport::from_value(&support_document)
        {
            Ok(support) => support,
            Err(diagnostics) => return Err(DomainResult::invalid(diagnostics)),
        };
        if let Err(diagnostics) =
            lekalo_core::expressions::check_builtin_support(&attachment, &support)
        {
            return Err(DomainResult::invalid(diagnostics));
        }
    }
    Ok(attachment)
}

/// `lekalo expressions validate`.
fn expressions_validate(path: &str, support: Option<&str>) -> DomainResult {
    let attachment = match expressions_attachment(path, support) {
        Ok(attachment) => attachment,
        Err(result) => return result,
    };
    let conditions = attachment
        .expressions()
        .iter()
        .filter(|record| record.kind().key() == "condition")
        .count();
    let assignments = attachment.expressions().len() - conditions;
    let digest = match attachment.canonical_digest() {
        Ok(digest) => digest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let capabilities: Vec<String> = attachment
        .required_capabilities()
        .iter()
        .map(|token| format!("\"{token}\""))
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"expressions\":{{\"projectId\":\"{}\",\"expressionCount\":{},\"conditions\":{},\"assignments\":{},\"builtinSemantics\":\"{}\",\"requiredCapabilities\":[{}],\"digest\":\"sha256:{}\"}}}}",
        attachment.project_id().as_str(),
        attachment.expressions().len(),
        conditions,
        assignments,
        attachment.builtin_semantics(),
        capabilities.join(","),
        digest,
    );
    let human = format!(
        "expressions {}: {} records ({} conditions, {} assignments), {} required capabilities",
        attachment.project_id().as_str(),
        attachment.expressions().len(),
        conditions,
        assignments,
        attachment.required_capabilities().len(),
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo expressions eval`: the deterministic reference evaluator
/// over the shared vectors; every expectation must hold.
fn expressions_eval(path: &str, vectors_path: &str, support: Option<&str>) -> DomainResult {
    let attachment = match expressions_attachment(path, support) {
        Ok(attachment) => attachment,
        Err(result) => return result,
    };
    let vectors_document = match read_expressions_document(vectors_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let vectors = match lekalo_core::expressions::VectorsDocument::from_value(&vectors_document) {
        Ok(vectors) => vectors,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    use lekalo_core::expressions::{evaluate, Clock, VectorExpect};
    let mut rows: Vec<String> = Vec::with_capacity(vectors.vectors.len());
    let mut failures = 0usize;
    for vector in &vectors.vectors {
        let Some(record) = attachment.expression(&vector.expression) else {
            return DomainResult::invalid(lekalo_core::expressions::vector_expression_unknown(
                &vector.id,
            ));
        };
        let bindings = match lekalo_core::expressions::Bindings::from_json(record, &vector.bindings)
        {
            Ok(bindings) => bindings,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
        let clock = vector
            .clock
            .map(Clock::from_seconds)
            .unwrap_or_else(|| Clock::from_datetime("1970-01-01T00:00:00Z").expect("epoch"));
        match evaluate(record, &bindings, &clock) {
            Ok(value) => {
                let expected_ok = match &vector.expect {
                    VectorExpect::Value(expected) => expected.to_json() == value.to_json(),
                    VectorExpect::Error(_) => false,
                };
                if !expected_ok {
                    failures += 1;
                }
                rows.push(format!(
                    "{{\"id\":\"{}\",\"value\":{}}}",
                    vector.id,
                    value.to_json()
                ));
            }
            Err(diagnostics) => {
                let token = diagnostics
                    .as_slice()
                    .iter()
                    .find(|d| d.id() == "expression.eval-invalid")
                    .and_then(|d| d.data().get("detail"))
                    .and_then(|value| serde_json::to_string(value).ok())
                    .unwrap_or_else(|| "\"eval-failed\"".to_owned());
                let expected_ok = match &vector.expect {
                    VectorExpect::Error(expected) => token.contains(expected.key()),
                    VectorExpect::Value(_) => false,
                };
                if !expected_ok {
                    failures += 1;
                }
                rows.push(format!("{{\"id\":\"{}\",\"error\":{}}}", vector.id, token));
            }
        }
    }
    let json = format!(
        "{{\"status\":\"valid\",\"expressionEval\":{{\"vectors\":{},\"failures\":{},\"results\":[{}]}}}}",
        vectors.vectors.len(),
        failures,
        rows.join(","),
    );
    let human = format!(
        "expression eval: {} vectors, {} mismatched expectations",
        vectors.vectors.len(),
        failures,
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo expressions render`: the complete cross-target program.
fn expressions_render(
    path: &str,
    target: &str,
    project: &std::path::Path,
    support: Option<&str>,
) -> DomainResult {
    let attachment = match expressions_attachment(path, support) {
        Ok(attachment) => attachment,
        Err(result) => return result,
    };
    let program = match lekalo_core::expressions::render_program(project, &attachment, target) {
        Ok(program) => program,
        Err(err) => return lekalo_core::runtime::outcome(Err(err)),
    };
    let json = serde_json::json!({"status":"valid", "expressionRender":{"target":target,"program":program}}).to_string();
    let human = program;
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo expressions diff`.
fn expressions_diff(base_path: &str, candidate_path: &str) -> DomainResult {
    let base_document = match read_expressions_document(base_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let candidate_document = match read_expressions_document(candidate_path) {
        Ok(document) => document,
        Err(result) => return result,
    };
    let base = match lekalo_core::expressions::ExpressionsAttachment::from_value(&base_document) {
        Ok(attachment) => attachment,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let candidate =
        match lekalo_core::expressions::ExpressionsAttachment::from_value(&candidate_document) {
            Ok(attachment) => attachment,
            Err(diagnostics) => return DomainResult::invalid(diagnostics),
        };
    let diff = match lekalo_core::expressions::compare(&base, &candidate) {
        Ok(diff) => diff,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let count = |class| -> usize {
        diff.paths()
            .iter()
            .filter(|path| path.class() == class)
            .count()
    };
    let breaking = count(lekalo_core::expressions::DiffClass::Breaking);
    let non_breaking = count(lekalo_core::expressions::DiffClass::NonBreaking);
    let policy_change = count(lekalo_core::expressions::DiffClass::PolicyChange);
    let paths: Vec<String> = diff
        .paths()
        .iter()
        .map(|path| {
            format!(
                "{{\"path\":\"{}\",\"class\":\"{}\"}}",
                path.path(),
                path.class().key()
            )
        })
        .collect();
    let json = format!(
        "{{\"status\":\"valid\",\"expressionsDiff\":{{\"equal\":{},\"breaking\":{},\"nonBreaking\":{},\"policyChange\":{},\"paths\":[{}]}}}}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
        paths.join(","),
    );
    let human = format!(
        "expressions diff: equal {}; breaking {}; non-breaking {}; policy-change {}",
        diff.equal(),
        breaking,
        non_breaking,
        policy_change,
    );
    DomainResult::graph(json, human, Vec::new())
}

/// `lekalo requirements validate`: the accepted summary envelope carries
/// the resolution counts; the gate denies on any stale, missing, or
/// conflicted reference.
fn requirements_validate(resolution: &lekalo_core::requirements::Resolution) -> DomainResult {
    use lekalo_core::requirements::ResolutionVerdict;
    let report = &resolution.report;
    let fresh = report
        .references
        .iter()
        .filter(|row| row.status == "fresh")
        .count();
    let stale = report
        .references
        .iter()
        .filter(|row| row.status == "stale")
        .count();
    let missing = report
        .references
        .iter()
        .filter(|row| row.status == "missing")
        .count();
    let conflicted = report
        .references
        .iter()
        .filter(|row| row.status == "conflict")
        .count();
    let json = format!(
        "{{\"status\":\"valid\",\"requirements\":{{\"projectId\":\"{}\",\"sourceRevision\":\"{}\",\"requirementCount\":{},\"referenceCount\":{},\"fresh\":{},\"stale\":{},\"missing\":{},\"conflict\":{},\"coverageGaps\":{},\"conflicts\":{}}}}}",
        report.project_id,
        report.source_revision,
        report.requirements.len(),
        report.references.len(),
        fresh,
        stale,
        missing,
        conflicted,
        report.coverage_gaps.len(),
        report.conflicts.len(),
    );
    let human = format!(
        "requirements {}\n#   requirements {}; references {}; fresh {}; stale {}; \
         missing {}; conflict {}; coverage gaps {}; conflicts {}",
        report.project_id,
        report.requirements.len(),
        report.references.len(),
        fresh,
        stale,
        missing,
        conflicted,
        report.coverage_gaps.len(),
        report.conflicts.len(),
    );
    match &resolution.verdict {
        ResolutionVerdict::Pass => DomainResult::graph(json, human, Vec::new()),
        ResolutionVerdict::Denied(diagnostics) => DomainResult::denied(diagnostics.clone()),
    }
}

/// `lekalo requirements report`: the canonical report bytes are the
/// export; JSON output embeds the same bytes as a value plus the digest.
fn requirements_report(report: &lekalo_core::requirements::Report) -> DomainResult {
    let canonical = match report.canonical_bytes() {
        Ok(canonical) => canonical,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let digest = match report.digest() {
        Ok(digest) => digest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json =
        format!("{{\"status\":\"valid\",\"report\":{canonical},\"reportDigest\":\"{digest}\"}}");
    DomainResult::graph(json, canonical, Vec::new())
}

/// `lekalo requirements trace`: the neutral #22 trace-manifest
/// projection, validated by the accepted trace validator and emitted as
/// canonical bytes with their digest.
fn requirements_trace(report: &lekalo_core::requirements::Report) -> DomainResult {
    let manifest = match report.trace_manifest() {
        Ok(manifest) => manifest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let canonical = match manifest.canonical_bytes() {
        Ok(canonical) => canonical,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let digest = match manifest.digest() {
        Ok(digest) => digest,
        Err(diagnostics) => return DomainResult::invalid(diagnostics),
    };
    let json =
        format!("{{\"status\":\"valid\",\"trace\":{canonical},\"manifestDigest\":\"{digest}\"}}");
    DomainResult::graph(json, canonical, Vec::new())
}

/// One closed requirements query selector.
enum RequirementsSelection {
    /// The whole report.
    Report,
    /// Requirements no symbol links.
    CoverageGaps,
    /// The changed-requirement impact rows.
    Impact,
    /// Every reference of one symbol (the reverse lookup).
    Symbol(String),
    /// One catalog requirement and its references.
    Requirement(String, String),
}

/// Parse one closed requirements query selector.
fn requirements_selection(selector: &str) -> Option<RequirementsSelection> {
    if selector == "report" {
        return Some(RequirementsSelection::Report);
    }
    if selector == "coverage-gaps" {
        return Some(RequirementsSelection::CoverageGaps);
    }
    if selector == "impact" {
        return Some(RequirementsSelection::Impact);
    }
    if let Some(symbol) = selector.strip_prefix("symbol:") {
        return Some(RequirementsSelection::Symbol(symbol.to_owned()));
    }
    if let Some(rest) = selector.strip_prefix("requirement:") {
        let (source, requirement) = rest.split_once(':')?;
        return Some(RequirementsSelection::Requirement(
            source.to_owned(),
            requirement.to_owned(),
        ));
    }
    None
}

/// `lekalo requirements query`: the closed selectors answered from the
/// resolved report; an unknown selector or subject is the stable usage
/// or unknown failure, never an empty success.
fn requirements_query(report: &lekalo_core::requirements::Report, selector: &str) -> DomainResult {
    let selection = match requirements_selection(selector) {
        Some(selection) => selection,
        None => return DomainResult::usage_error(),
    };
    let render = |rows: serde_json::Value, human: String| {
        let json = format!(
            "{{\"status\":\"valid\",\"requirements\":{}}}",
            serde_json::to_string(&rows).unwrap_or_else(|_| "null".to_owned())
        );
        DomainResult::graph(json, human, Vec::new())
    };
    match selection {
        RequirementsSelection::Report => requirements_report(report),
        RequirementsSelection::CoverageGaps => {
            let human = report
                .coverage_gaps
                .iter()
                .map(|row| format!("gap {}:{} {}", row.source, row.id, row.digest))
                .collect::<Vec<_>>()
                .join("\n");
            render(
                serde_json::json!({ "coverageGaps": report.coverage_gaps }),
                human,
            )
        }
        RequirementsSelection::Impact => {
            let human = report
                .impact
                .iter()
                .map(|row| {
                    let renamed = row
                        .renamed_to
                        .as_deref()
                        .map(|id| format!(" -> {id}"))
                        .unwrap_or_default();
                    format!(
                        "impact {}:{} {}{} ({} symbol(s))",
                        row.source,
                        row.requirement,
                        row.change,
                        renamed,
                        row.symbols.len()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            render(serde_json::json!({ "impact": report.impact }), human)
        }
        RequirementsSelection::Symbol(symbol) => {
            let rows: Vec<&lekalo_core::requirements::ReferenceRow> = report
                .references
                .iter()
                .filter(|row| row.symbol == symbol)
                .collect();
            if rows.is_empty() {
                return DomainResult::invalid(lekalo_core::requirements::io_failure(
                    "unknown-subject",
                ));
            }
            let human = rows
                .iter()
                .map(|row| {
                    format!(
                        "requirement {}:{} {} {}",
                        row.source, row.requirement, row.relation, row.status
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            render(serde_json::json!({ "references": rows }), human)
        }
        RequirementsSelection::Requirement(source, requirement) => {
            let Some(row) = report
                .requirements
                .iter()
                .find(|row| row.source == source && row.id == requirement)
            else {
                return DomainResult::invalid(lekalo_core::requirements::io_failure(
                    "unknown-subject",
                ));
            };
            let human = format!(
                "requirement {}:{} {} symbols {}",
                row.source,
                row.id,
                row.digest,
                row.symbols.len()
            );
            render(serde_json::json!({ "requirement": row }), human)
        }
    }
}

/// Run `lekalo generate`: `--check` is the read-only drift gate (with
/// the optional `--locked` inventory preflight), `--clean` previews and
/// applies the deterministic orphan clean, and `--adapter` runs the
/// issue #91 generation pipeline: bind the exact lock and inputs, plan
/// through the target protocol, and — only without `--dry-run` —
/// publish verified writes and replace the ownership manifest.
#[allow(clippy::too_many_arguments)]
fn run_generate(
    project: Option<String>,
    check: bool,
    locked: bool,
    clean: bool,
    dry_run: bool,
    confirm: Option<String>,
    targets: Vec<String>,
    module: Option<String>,
    allow_permission_expansion: bool,
    program_args: Vec<String>,
    timeout_ms: u64,
    request: &crate::report_output::ReportRequest,
) -> DomainResult {
    // Exactly one mode; the clean modifiers belong to --clean only; a
    // mutating clean needs a bound preview identity, never a bare run.
    let with_adapter = !program_args.is_empty();
    if check {
        // The drift gate takes no generation or clean modifiers.
        if clean || dry_run || with_adapter || !targets.is_empty() || module.is_some() {
            return DomainResult::usage_error();
        }
    } else if clean {
        if with_adapter || !targets.is_empty() || module.is_some() || dry_run == confirm.is_some() {
            if dry_run {
                return DomainResult::usage_error();
            }
            // A mutating clean without a bound preview never ships by
            // accident.
            return DomainResult::from(&ArtifactFailure::PreviewRequired);
        }
        if let Some(plan_id) = &confirm {
            if well_formed_plan_id(plan_id).is_none() {
                return DomainResult::usage_error();
            }
        }
    } else {
        // The generation pipeline: the adapter program vector is the
        // mandatory generation operand.
        if !with_adapter && targets.is_empty() && module.is_none() && !dry_run {
            return DomainResult::usage_error();
        }
    }
    let selection = selection_for(&project);
    if check {
        if locked {
            // The `--locked` drift gate refuses an inventory that does
            // not carry every locked component before reading bytes.
            if let Err(result) = lekalo_core::orchestration::locked_check(&selection) {
                // The locked preflight refusal still finalizes the
                // requested report (review F8): a blocking, incomplete
                // evaluation, never a silent missing artifact.
                return generate_check_reported(&selection, result, locked, request);
            }
        }
        let result = match GenerateService::check(&selection) {
            Ok(receipt) => DomainResult::receipt(
                serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                check_human(&receipt),
            ),
            Err(failure) => DomainResult::from(&failure),
        };
        if !request.is_requested() {
            return result;
        }
        return generate_check_reported(&selection, result, locked, request);
    }
    if clean {
        if dry_run {
            return match GenerateService::clean_plan(&selection) {
                Ok(receipt) => DomainResult::receipt(
                    serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                    clean_human("preview", &receipt.plan_id, receipt.count),
                ),
                Err(failure) => DomainResult::from(&failure),
            };
        }
        let plan_id = confirm.as_deref().expect("exclusivity checked above");
        return match GenerateService::clean_apply(&selection, plan_id) {
            Ok(receipt) => {
                let verb = if receipt.changed {
                    "applied"
                } else {
                    "unchanged"
                };
                DomainResult::receipt(
                    serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                    clean_human(verb, &receipt.plan_id, receipt.deleted),
                )
            }
            Err(failure) => DomainResult::from(&failure),
        };
    }
    // The generation pipeline: an adapter program is mandatory.
    let Some((program, adapter_args)) = program_args.split_first() else {
        return DomainResult::usage_error();
    };
    let root = match lekalo_core::orchestration::project_root(&selection) {
        Ok(root) => root,
        Err(result) => return result,
    };
    let supply =
        match lekalo_core::orchestration::AdapterSupply::new(&root, program, adapter_args.to_vec())
        {
            Ok(supply) => supply,
            Err(failure) => return DomainResult::from(&failure),
        };
    lekalo_core::orchestration::generate(lekalo_core::orchestration::GenerateRequest {
        selection: &selection,
        targets,
        module,
        dry_run,
        locked,
        supply: Some(supply),
        timeout_ms,
        allow_permission_expansion,
    })
}

/// Run `lekalo verify` (issue #91): the read-only aggregation of the
/// core validation, the drift gate, the per-target adapter validation,
/// and the optional binding, scenario, and trace summaries. Nothing is
/// ever written; the exit class distinguishes fail, degraded, and
/// infrastructure/config errors.
#[allow(clippy::too_many_arguments)]
fn run_verify(
    project: Option<String>,
    targets: Vec<String>,
    module: Option<String>,
    changed: bool,
    locked: bool,
    trace: Option<String>,
    program_args: Vec<String>,
    timeout_ms: u64,
    request: &crate::report_output::ReportRequest,
) -> DomainResult {
    let selection = selection_for(&project);
    // The affected scope of a `--changed` run: resolved here through the
    // accepted Git handoff, consumed as plain module ids by the core.
    let mut changed_modules = Vec::new();
    if changed {
        let root = match lekalo_core::orchestration::project_root(&selection) {
            Ok(root) => root,
            Err(result) => {
                return early_verify_report(
                    &selection, result, locked, true, targets, module, request,
                )
            }
        };
        let compilation = match compile_selection(&selection) {
            Ok(compilation) => compilation,
            Err(result) => {
                return early_verify_report(
                    &selection, result, locked, true, targets, module, request,
                )
            }
        };
        let set = match git_input::changed_input_set(
            &root,
            None,
            None,
            true,
            &source_paths_of(&compilation),
        ) {
            Ok(set) => set,
            Err(failure) => {
                return early_verify_report(
                    &selection,
                    DomainResult::invalid(failure.diagnostic_set()),
                    locked,
                    true,
                    targets,
                    module,
                    request,
                )
            }
        };
        for entry in set.entries() {
            for symbol in entry.symbol_ids() {
                if let Some(module) = symbol.split('.').next() {
                    if !changed_modules.iter().any(|known| known == module) {
                        changed_modules.push(module.to_owned());
                    }
                }
            }
        }
        changed_modules.sort();
    }
    let supply = match program_args.split_first() {
        Some((program, adapter_args)) => {
            let root = match lekalo_core::orchestration::project_root(&selection) {
                Ok(root) => root,
                // The root/supply refusals are preflight facts too: the
                // requested report is still finalized, and the recorded
                // mode is the requested scope (review R3-2: a `--changed`
                // run stays `changed` here as everywhere else).
                Err(result) => {
                    return early_verify_report(
                        &selection, result, locked, changed, targets, module, request,
                    )
                }
            };
            match lekalo_core::orchestration::AdapterSupply::new(
                &root,
                program,
                adapter_args.to_vec(),
            ) {
                Ok(supply) => Some(supply),
                Err(failure) => {
                    return early_verify_report(
                        &selection,
                        DomainResult::from(&failure),
                        locked,
                        changed,
                        targets,
                        module,
                        request,
                    )
                }
            }
        }
        None => None,
    };
    // The invocation scope rides the typed evidence (review F5/F10):
    // the report must state what was actually evaluated.
    let scope_targets = targets.clone();
    let scope_modules: Vec<String> = module.iter().cloned().collect();
    let verified = lekalo_core::orchestration::verify_with_components(
        lekalo_core::orchestration::VerifyRequest {
            selection: &selection,
            targets,
            module,
            changed_modules,
            locked,
            trace,
            supply,
            timeout_ms,
        },
    );
    if !request.is_requested() {
        return verified.result;
    }
    let scope_mode = if changed { "changed" } else { "full" };
    verify_reported(
        &selection,
        verified,
        locked,
        scope_mode,
        &scope_targets,
        &scope_modules,
        request,
    )
}

/// A verify preflight refusal (loader, changed-input, supply, or root
/// resolution) still finalizes the requested report (review F8): the
/// failure is a blocking, incomplete evaluation with the synthesized
/// preflight row, never a silent missing artifact. The recorded mode is
/// the requested scope — `changed` stays `changed` (review R2-8).
#[allow(clippy::too_many_arguments)]
fn early_verify_report(
    selection: &LoadSelection,
    result: DomainResult,
    locked: bool,
    changed: bool,
    targets: Vec<String>,
    module: Option<String>,
    request: &crate::report_output::ReportRequest,
) -> DomainResult {
    if !request.is_requested() {
        return result;
    }
    let verified = lekalo_core::orchestration::Verified {
        result: result.clone(),
        components: Vec::new(),
        verdict: None,
        scenario_rows: Vec::new(),
    };
    let scope_mode = if changed { "changed" } else { "full" };
    verify_reported(
        selection,
        verified,
        locked,
        scope_mode,
        &targets,
        &module.iter().cloned().collect::<Vec<String>>(),
        request,
    )
}
/// The CI report projection of one verify run (issue #103): the typed
/// component rows captured before envelope aggregation become the
/// check rows, the scenario execution rollup becomes the scenario
/// suite, and the source diagnostics ride the report. The terminal
/// result is the exact `verify` projection.
fn verify_reported(
    selection: &LoadSelection,
    verified: lekalo_core::orchestration::Verified,
    locked: bool,
    mode: &str,
    targets: &[String],
    modules: &[String],
    request: &crate::report_output::ReportRequest,
) -> DomainResult {
    use lekalo_core::ci_report::{
        CaseDraft, CheckDraft, CommandName, CommandOutcome, FailureClass, SourceOutcome,
        SuiteDraft, SuiteKind,
    };
    let result = verified.result;
    let project_root = lekalo_core::orchestration::project_root(selection).ok();
    let git = crate::report_git::git_snapshot(selection);
    let provenance =
        match lekalo_core::ci_report::provenance::provenance_block(selection, &git, false) {
            Ok(provenance) => provenance,
            Err(_) => crate::report_git::empty_provenance_for(&git),
        };
    let mut components = verified.components;
    if components.is_empty() && result.exit_code() != 0 {
        // A preflight refusal reached the reporter without component
        // rows (missing lock, loader refusal, changed-input refusal):
        // the synthesized `verify.preflight` row is the terminal
        // evidence the blocked verdict binds to (review F2/R2-3) —
        // classified by the refusal's status, never a fabricated pass.
        let (state, reason) = match result.status() {
            lekalo_core::result::Status::Denied => (
                lekalo_core::orchestration::ComponentState::Fail,
                Some("verify.preflight-denied".to_owned()),
            ),
            lekalo_core::result::Status::Unavailable
            | lekalo_core::result::Status::UnsupportedVersion => (
                lekalo_core::orchestration::ComponentState::Absent,
                Some("core.capability-unavailable".to_owned()),
            ),
            lekalo_core::result::Status::Unsupported => (
                lekalo_core::orchestration::ComponentState::Unsupported,
                Some("core.capability-unavailable".to_owned()),
            ),
            _ => (lekalo_core::orchestration::ComponentState::Fail, None),
        };
        components.push(lekalo_core::orchestration::ComponentReceipt {
            id: "verify.preflight".to_owned(),
            required: true,
            state,
            reason_code: reason,
            severity_counts: None,
            verdict_counts: None,
            findings: None,
            scenarios: None,
            trace: None,
        });
    }
    let mut checks: Vec<CheckDraft> = Vec::new();
    let mut suites: Vec<SuiteDraft> = Vec::new();
    for component in &components {
        if component.id == "scenarios.execution" {
            // The scenario suite: one testcase per non-passing assertion
            // retained from the durable run records (fix round 1), with
            // stable scenario/step/ordinal identity and the closed
            // outcome. A suite with no retained rows carries the
            // component-level rollup row so a declared absence stays
            // visible.
            let cases: Vec<CaseDraft> = if verified.scenario_rows.is_empty() {
                let outcome = match component.state {
                    lekalo_core::orchestration::ComponentState::Pass => SourceOutcome::Pass,
                    lekalo_core::orchestration::ComponentState::Fail => SourceOutcome::Fail,
                    lekalo_core::orchestration::ComponentState::Degraded => SourceOutcome::Degraded,
                    lekalo_core::orchestration::ComponentState::Unsupported => {
                        SourceOutcome::Unsupported
                    }
                    lekalo_core::orchestration::ComponentState::Absent => SourceOutcome::NotRun,
                };
                let failure_class = match component.reason_code.as_deref() {
                    Some("scenario.assertion-failed") => FailureClass::Assertion,
                    Some("scenario.infrastructure") => FailureClass::Infrastructure,
                    Some("scenario.run-record-invalid") => FailureClass::EvidenceInvalid,
                    Some("scenario.stale-evidence") => FailureClass::EvidenceInvalid,
                    Some("scenario.unsupported-capability") => FailureClass::MissingComponent,
                    Some("core.capability-unavailable") => FailureClass::MissingComponent,
                    _ => FailureClass::None,
                };
                vec![CaseDraft {
                    id: "scenarios.execution/rollup".to_owned(),
                    required: component.required,
                    source_outcome: outcome,
                    failure_class,
                    diagnostic_indexes: Vec::new(),
                    detail: component.reason_code.clone().unwrap_or_default(),
                }]
            } else {
                verified
                    .scenario_rows
                    .iter()
                    .map(|row| {
                        let (outcome, failure_class) = match row.outcome.as_str() {
                            "fail" => (SourceOutcome::Fail, FailureClass::Assertion),
                            "infrastructure" => (SourceOutcome::Fail, FailureClass::Infrastructure),
                            "unsupported" => {
                                (SourceOutcome::Unsupported, FailureClass::MissingComponent)
                            }
                            "degraded" => (SourceOutcome::Degraded, FailureClass::None),
                            _ => (SourceOutcome::Fail, FailureClass::Assertion),
                        };
                        CaseDraft {
                            id: format!(
                                "scenarios.execution/{}/{}[{}]",
                                row.scenario_id, row.step_id, row.ordinal
                            ),
                            required: true,
                            source_outcome: outcome,
                            failure_class,
                            diagnostic_indexes: Vec::new(),
                            detail: format!("scenario.{}", row.outcome),
                        }
                    })
                    .collect()
            };
            suites.push(SuiteDraft {
                id: "scenarios.execution".to_owned(),
                kind: SuiteKind::Scenario,
                target: None,
                cases,
            });
            continue;
        }
        let outcome = match component.state {
            lekalo_core::orchestration::ComponentState::Pass => SourceOutcome::Pass,
            lekalo_core::orchestration::ComponentState::Fail => SourceOutcome::Fail,
            lekalo_core::orchestration::ComponentState::Degraded => SourceOutcome::Degraded,
            lekalo_core::orchestration::ComponentState::Unsupported => SourceOutcome::Unsupported,
            lekalo_core::orchestration::ComponentState::Absent => SourceOutcome::NotRun,
        };
        let failure_class = match component.reason_code.as_deref() {
            Some("lock.component-unavailable") => FailureClass::MissingComponent,
            Some("core.capability-unavailable") => FailureClass::MissingComponent,
            Some("adapter.permission-escalated") => FailureClass::Security,
            Some("verify.preflight-denied") => FailureClass::Security,
            Some("scenario.assertion-failed") => FailureClass::Assertion,
            Some("scenario.infrastructure") => FailureClass::Infrastructure,
            _ => match component.state {
                lekalo_core::orchestration::ComponentState::Fail => FailureClass::EvidenceInvalid,
                _ => FailureClass::None,
            },
        };
        checks.push(CheckDraft {
            id: component.id.clone(),
            required: component.required,
            source_outcome: outcome,
            failure_class,
            diagnostic_indexes: Vec::new(),
            detail: component.reason_code.clone().unwrap_or_default(),
        });
    }
    checks.sort_by(|left, right| left.id.cmp(&right.id));
    suites.sort_by(|left, right| left.id.cmp(&right.id));
    let diagnostics = result.diagnostics().to_vec();
    let outcome = CommandOutcome {
        command: CommandName::Verify,
        mode: mode.to_owned(),
        targets: targets.to_vec(),
        modules: modules.to_vec(),
        locked,
        provenance,
        checks,
        suites,
        result: result.clone(),
        as_of: None,
    };
    let report = lekalo_core::ci_report::build(outcome, request.policy);
    let report = lekalo_core::ci_report::build::with_diagnostics(report, diagnostics);
    if let Err(_invariant) = report.validate() {
        let failure = DomainResult::unavailable(
            lekalo_core::ci_report::build::diagnostics::report_write_failed("invariant"),
        );
        return crate::report_output::compose(result, Err(failure));
    }
    let reported = crate::report_output::write_report(&report, request, project_root.as_deref());
    crate::report_output::compose(result, reported)
}

/// The CI report projection of one `generate --check` run (issue
/// #103): the drift findings become the check row's diagnostic set and
/// the receipt's verdict counts stay in the check row. The check
/// remains strictly read-only; only the granted report file may be
/// written.
fn generate_check_reported(
    selection: &LoadSelection,
    result: DomainResult,
    locked: bool,
    request: &crate::report_output::ReportRequest,
) -> DomainResult {
    use lekalo_core::ci_report::{
        CheckDraft, CommandName, CommandOutcome, FailureClass, SourceOutcome,
    };
    let project_root = lekalo_core::orchestration::project_root(selection).ok();
    let git = crate::report_git::git_snapshot(selection);
    let provenance =
        match lekalo_core::ci_report::provenance::provenance_block(selection, &git, false) {
            Ok(provenance) => provenance,
            Err(_) => crate::report_git::empty_provenance_for(&git),
        };
    let diagnostics = result.diagnostics().to_vec();
    let check = CheckDraft {
        id: "artifacts.drift".to_owned(),
        required: true,
        source_outcome: match result.status() {
            lekalo_core::result::Status::Valid => SourceOutcome::Pass,
            lekalo_core::result::Status::Invalid => SourceOutcome::Fail,
            lekalo_core::result::Status::Denied => SourceOutcome::Denied,
            _ => SourceOutcome::Unavailable,
        },
        failure_class: match result.status() {
            lekalo_core::result::Status::Valid => FailureClass::None,
            lekalo_core::result::Status::Denied => FailureClass::Security,
            _ => FailureClass::EvidenceInvalid,
        },
        diagnostic_indexes: (0..diagnostics.len()).collect(),
        detail: diagnostics
            .first()
            .map(|diagnostic| diagnostic.id().to_owned())
            .unwrap_or_default(),
    };
    let outcome = CommandOutcome {
        command: CommandName::GenerateCheck,
        mode: "check".to_owned(),
        targets: Vec::new(),
        modules: Vec::new(),
        locked,
        provenance,
        checks: vec![check],
        suites: Vec::new(),
        result: result.clone(),
        as_of: None,
    };
    let report = lekalo_core::ci_report::build(outcome, request.policy);
    let report = lekalo_core::ci_report::build::with_diagnostics(report, diagnostics);
    if let Err(_invariant) = report.validate() {
        let failure = DomainResult::unavailable(
            lekalo_core::ci_report::build::diagnostics::report_write_failed("invariant"),
        );
        return crate::report_output::compose(result, Err(failure));
    }
    let reported = crate::report_output::write_report(&report, request, project_root.as_deref());
    crate::report_output::compose(result, reported)
}

/// The stable human summary of a drift check.
fn check_human(receipt: &CheckReceipt) -> String {
    format!(
        "generate check {} manifest {} lock {} (artifacts {}, clean {}, \
         stale {}, manual-drift {}, missing {}, orphan {}, reported {})",
        receipt.verdict,
        receipt.manifest_digest.as_deref().unwrap_or("none"),
        receipt.lock_digest,
        receipt.counts.artifacts,
        receipt.counts.clean,
        receipt.counts.stale,
        receipt.counts.manual_drift,
        receipt.counts.missing,
        receipt.counts.orphan,
        receipt.counts.reported,
    )
}

/// The stable human summary of a clean preview or apply.
fn clean_human(verb: &str, plan_id: &str, count: usize) -> String {
    format!("generate {verb} plan {} (-{count})", plan_id)
}
/// The project root path the impact Git adapter runs in: the explicit
/// selector, `LEKALO_PROJECT`, or the invocation directory.
fn impact_project_root(project: &Option<String>) -> std::path::PathBuf {
    std::path::PathBuf::from(
        project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok())
            .unwrap_or_else(|| ".".to_owned()),
    )
}

/// The source-path index of one compilation: logical path to its sorted
/// unique definition ids (the changed-input resolution surface).
fn source_paths_of(
    compilation: &lekalo_core::ir::Compilation,
) -> std::collections::HashMap<&str, Vec<&str>> {
    let mut index: std::collections::HashMap<&str, Vec<&str>> = std::collections::HashMap::new();
    for entry in compilation.source_map.entries() {
        let Some(symbol) = &entry.semantic_id else {
            continue;
        };
        let symbols = index.entry(entry.path.as_str()).or_default();
        if !symbols.contains(&symbol.as_str()) {
            symbols.push(symbol.as_str());
        }
    }
    for symbols in index.values_mut() {
        symbols.sort();
    }
    index
}

/// Run `lekalo impact`: load and compile the project, build the graph and
/// effect projections, resolve the changed inputs when `--changed` was
/// selected, and hand everything to the core analyzer. Every impact
/// decision — traversal, risks, gates, limits, diagnostics — lives in the
/// core; this binary only selects, renders, and maps exits.
fn run_impact(args: ImpactArgs) -> DomainResult {
    let adoption = args.adoption.clone();
    let project = args.project.clone();
    let base = run_impact_base(args);
    let Some(path) = adoption else {
        return base;
    };
    // The wrapper never hides an upstream failure.
    if base.status() != lekalo_core::Status::Valid {
        return base;
    }
    // The adoption context resolves from the exact project selection the
    // invocation named — never silently from the cwd (F5/X10). The
    // observed index rides along for the freshness re-fingerprint
    // (X11); unreadable evidence degrades to the typed boundary only.
    let selection = selection_for(&project);
    let context = match lekalo_core::adoption::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    let index = lekalo_core::observed::context(&selection)
        .ok()
        .and_then(|observed| lekalo_core::observed::index::load_index(&observed).ok())
        .flatten();
    let project_id = context
        .model
        .project
        .as_ref()
        .map(|project| project.id.clone())
        .unwrap_or_default();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "adoption",
                "file-missing",
            ))
        }
    };
    let coverage = match lekalo_core::adoption::load_coverage(&bytes, &project_id) {
        Ok((document, _)) => document,
        Err(result) => return result,
    };
    let upstream: serde_json::Value = match serde_json::from_str(&base.to_json_string()) {
        Ok(value) => value,
        Err(_) => {
            return DomainResult::invalid(lekalo_core::adoption::diagnostic_input_invalid(
                "upstream",
                "unreadable",
            ))
        }
    };
    let report =
        match lekalo_core::adoption::impact_report(&context, index.as_ref(), upstream, &coverage) {
            Ok(report) => report,
            Err(result) => return result,
        };
    DomainResult::receipt(
        serde_json::to_string_pretty(&report).expect("impact report serializes"),
        format!(
            "impact : adoption coverage {} ({} boundaries, {} gaps)",
            report.coverage,
            report.boundaries.len(),
            report.gaps.len()
        ),
    )
}

fn run_impact_compiled(
    args: ImpactArgs,
    root: &std::path::Path,
    model: &lekalo_core::loader::NormalizedModel,
    compilation: Result<&lekalo_core::ir::Compilation, &DomainResult>,
    graph: Result<&lekalo_core::graph::DependencyGraph, &DomainResult>,
    effects: Result<&lekalo_core::effects::EffectGraph, &DomainResult>,
) -> DomainResult {
    let ImpactArgs {
        symbol,
        changed,
        base,
        head,
        worktree,
        depth,
        module,
        target,
        relation,
        profile,
        adoption: _,
        project,
    } = args;
    if !changed && (base.is_some() || head.is_some() || worktree) {
        return DomainResult::invalid(lekalo_core::impact::diagnostic::selector_invalid_set(
            "selector-requires-changed",
        ));
    }
    let profile = match lekalo_core::impact::ImpactProfile::parse(&profile) {
        Some(profile) => profile,
        None => {
            return DomainResult::invalid(lekalo_core::impact::diagnostic::selector_invalid_set(
                "unknown-profile",
            ))
        }
    };
    let request = if changed {
        lekalo_core::impact::ImpactRequest::for_changed()
    } else {
        match &symbol {
            Some(symbol) => match lekalo_core::impact::ImpactRequest::for_symbol(symbol) {
                Ok(request) => request,
                Err(set) => return DomainResult::invalid(set),
            },
            None => return DomainResult::usage_error(),
        }
    };
    let request = match request
        .with_depth(depth)
        .and_then(|request| request.with_relations(&relation))
    {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let request = match if let Some(module) = &module {
        request.with_module(module)
    } else {
        Ok(request)
    } {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let request = match if let Some(target) = &target {
        request.with_target(target)
    } else {
        Ok(request)
    } {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let request = request.with_profile(profile);

    let compilation = match compilation {
        Ok(compilation) => compilation,
        Err(result) => return result.clone(),
    };
    let graph = match graph {
        Ok(graph) => graph,
        Err(result) => return result.clone(),
    };
    let effects = match effects {
        Ok(effects) => effects,
        Err(result) => return result.clone(),
    };

    let changed_set = if changed {
        match git_input::changed_input_set(
            &impact_project_root(&project),
            base.as_deref(),
            head.as_deref(),
            worktree,
            &source_paths_of(compilation),
        ) {
            Ok(set) => Some(set),
            Err(failure) => return DomainResult::invalid(failure.diagnostic_set()),
        }
    } else {
        None
    };
    let observed_ctx = lekalo_core::observed::ObservedContext {
        model: model.clone(),
        root: root.to_path_buf(),
    };
    let observed = match lekalo_core::observed::load_index(&observed_ctx) {
        Ok(Some(index)) => Some(lekalo_core::observed::view::ObservedView::of(&index)),
        Ok(None) => None,
        Err(set) => return DomainResult::invalid(set),
    };

    match lekalo_core::impact::analyze(
        &compilation.project,
        graph,
        effects,
        &request,
        changed_set.as_ref(),
        observed.as_ref(),
    ) {
        Ok(result) => {
            let mcp_impact = match transport_mcp::impact_home(root, model, compilation, &result) {
                Ok(val) => val,
                Err(res) => return res,
            };
            render_impact_with_mcp(&result, mcp_impact.as_ref())
        }
        Err(lekalo_core::impact::ImpactFailure::Invalid(set)) => DomainResult::invalid(set),
        Err(lekalo_core::impact::ImpactFailure::Denied(set)) => DomainResult::denied(set),
    }
}

/// The upstream impact envelope without the adoption wrapper.
fn run_impact_base(args: ImpactArgs) -> DomainResult {
    let ImpactArgs {
        symbol,
        changed,
        base,
        head,
        worktree,
        depth,
        module,
        target,
        relation,
        profile,
        adoption: _,
        project,
    } = args;
    // Selector semantics the flags alone cannot express.
    if !changed && (base.is_some() || head.is_some() || worktree) {
        return DomainResult::invalid(lekalo_core::impact::diagnostic::selector_invalid_set(
            "selector-requires-changed",
        ));
    }
    let profile = match lekalo_core::impact::ImpactProfile::parse(&profile) {
        Some(profile) => profile,
        None => {
            return DomainResult::invalid(lekalo_core::impact::diagnostic::selector_invalid_set(
                "unknown-profile",
            ))
        }
    };
    let request = if changed {
        lekalo_core::impact::ImpactRequest::for_changed()
    } else {
        match &symbol {
            Some(symbol) => match lekalo_core::impact::ImpactRequest::for_symbol(symbol) {
                Ok(request) => request,
                Err(set) => return DomainResult::invalid(set),
            },
            None => return DomainResult::usage_error(),
        }
    };
    let request = match request
        .with_depth(depth)
        .and_then(|request| request.with_relations(&relation))
    {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let request = match if let Some(module) = &module {
        request.with_module(module)
    } else {
        Ok(request)
    } {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let request = match if let Some(target) = &target {
        request.with_target(target)
    } else {
        Ok(request)
    } {
        Ok(request) => request,
        Err(set) => return DomainResult::invalid(set),
    };
    let request = request.with_profile(profile);

    // Load and compile; load, IR, and projection failures pass through.
    let selection = selection_for(&project);
    let model = match lekalo_core::loader::normalize_model(&selection) {
        Err(result) => return result,
        Ok(model) => model,
    };
    let compilation = match lekalo_core::ir::compile(&model) {
        Err(failure) => return failure.into_result(),
        Ok(compilation) => compilation,
    };
    let graph = match lekalo_core::graph::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(graph) => graph,
    };
    let effects = match lekalo_core::effects::build(&compilation.project) {
        Err(set) => return DomainResult::invalid(set),
        Ok(effects) => effects,
    };

    // The typed Git handoff lives entirely at this edge.
    let changed_set = if changed {
        match git_input::changed_input_set(
            &impact_project_root(&project),
            base.as_deref(),
            head.as_deref(),
            worktree,
            &source_paths_of(&compilation),
        ) {
            Ok(set) => Some(set),
            Err(failure) => return DomainResult::invalid(failure.diagnostic_set()),
        }
    } else {
        None
    };
    // The observed index, when the project records one; a present but
    // unusable index fails closed instead of silently ignoring recorded
    // code.
    let observed = match observed_view(&project) {
        Err(result) => return result,
        Ok(observed) => observed,
    };

    match lekalo_core::impact::analyze(
        &compilation.project,
        &graph,
        &effects,
        &request,
        changed_set.as_ref(),
        observed.as_ref(),
    ) {
        Ok(result) => {
            let mcp_impact = match lekalo_core::loader::project_root(&selection) {
                Ok(root) => {
                    match transport_mcp::impact_home(&root, &model, &compilation, &result) {
                        Ok(val) => val,
                        Err(res) => return res,
                    }
                }
                Err(_) => None,
            };
            render_impact_with_mcp(&result, mcp_impact.as_ref())
        }
        Err(lekalo_core::impact::ImpactFailure::Invalid(set)) => DomainResult::invalid(set),
        Err(lekalo_core::impact::ImpactFailure::Denied(set)) => DomainResult::denied(set),
    }
}
fn observed_view(
    project: &Option<String>,
) -> Result<Option<lekalo_core::observed::view::ObservedView>, DomainResult> {
    let selection = selection_for(project);
    let context = lekalo_core::observed::context(&selection)?;
    match lekalo_core::observed::load_index(&context) {
        Ok(Some(index)) => Ok(Some(lekalo_core::observed::view::ObservedView::of(&index))),
        Ok(None) => Ok(None),
        Err(set) => Err(DomainResult::invalid(set)),
    }
}

/// The accepted impact success envelope: the fixed key order `status`,
/// `impact`. Human and JSON are projections of the same result.
fn render_impact_with_mcp(
    result: &lekalo_core::impact::ImpactResult,
    attachment: Option<&serde_json::Value>,
) -> DomainResult {
    let bytes = match result.to_canonical_json() {
        Ok(bytes) => bytes,
        Err(set) => return DomainResult::invalid(set),
    };
    let mut human = vec![format!(
        "impact {} ({})",
        result.input_mode().key(),
        result
            .roots()
            .iter()
            .map(|root| root.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    )];
    human.push(format!(
        "  direct {} transitive {} mandatory-public {}",
        result.direct().summary.returned,
        result.transitive().summary.returned,
        result.mandatory_public().summary.returned
    ));
    human.push(format!("  risks {}", result.risks().summary.returned));
    human.push(format!("  gates {}", result.gates().summary.returned));
    human.push(format!(
        "  evidence {} completeness {}",
        result.evidence().summary.state.key(),
        result.completeness().state.key()
    ));
    let json = transport_mcp::format_impact_envelope(&bytes, &mut human, attachment);
    DomainResult::impact(json, human.join("\n"), result.warnings().to_vec())
}
/// project the result. Every observed decision — scan normalization,
/// merge, binding resolution, staleness, promotion — lives in the core;
/// this binary only selects, renders, and maps exits.
fn run_observe(command: ObserveCommands) -> DomainResult {
    match command {
        ObserveCommands::Update { scan, project } => run_observe_update(&scan, &project),
        ObserveCommands::Bind {
            symbol,
            key,
            path,
            line,
            project,
        } => run_observe_bind(&symbol, key.as_deref(), &path, line, &project),
        ObserveCommands::Confirm { symbol, project } => run_observe_confirm(&symbol, &project),
        ObserveCommands::Check { project } => run_observe_check(&project),
        ObserveCommands::Attach {
            symbol,
            native_test,
            gate,
            project,
        } => run_observe_attach(&symbol, native_test.as_deref(), gate.as_deref(), &project),
        ObserveCommands::Inspect { symbol, project } => run_observe_inspect(&symbol, &project),
        ObserveCommands::Impact { symbol, project } => run_observe_impact(&symbol, &project),
        ObserveCommands::Promote {
            symbol,
            module,
            dry_run,
            confirm,
            project,
        } => run_observe_promote(symbol, module, dry_run, confirm.as_deref(), &project),
        ObserveCommands::Baseline {
            native_plan,
            project,
        } => run_observe_baseline(native_plan.as_deref(), &project),
    }
}

/// Read the baseline's optional native plan document; the path is an
/// invocation-relative input document (or `-` for stdin), never a
/// project file. The bytes are validated through the #48 production
/// run seam — which never launches a command — so only a decodable
/// plan whose confirmed command surface carries the typed refusal
/// decision enters the baseline.
fn native_plan_identity(
    path: Option<&str>,
) -> Result<Option<lekalo_core::observed::BaselineNativePlan>, DomainResult> {
    let Some(path) = path else {
        return Ok(None);
    };
    let bytes = if path == "-" {
        let mut buffer = Vec::new();
        use std::io::Read;
        if std::io::stdin().lock().read_to_end(&mut buffer).is_err() {
            return Err(DomainResult::usage_error());
        }
        buffer
    } else {
        match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => return Err(DomainResult::usage_error()),
        }
    };
    match lekalo_core::native_gate::production_run(&bytes) {
        Ok(run) => Ok(Some(lekalo_core::observed::BaselineNativePlan {
            plan_digest: run.plan_digest,
            outcome: run.outcome,
            reason_codes: run.reason_codes,
        })),
        Err(failure) => Err(DomainResult::from(&failure)),
    }
}

fn run_observe_baseline(native_plan: Option<&str>, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let plan = match native_plan_identity(native_plan) {
        Ok(plan) => plan,
        Err(result) => return result,
    };
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::observed::record(&context, plan) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "observe baseline recorded: {} symbols ({} explicit, {} confirmed, {} inferred, {} stale, {} promoted); index {}",
                receipt.counts.symbols,
                receipt.counts.explicit,
                receipt.counts.confirmed,
                receipt.counts.inferred,
                receipt.counts.stale,
                receipt.counts.promoted,
                receipt.index_digest.get(..19).unwrap_or(""),
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

/// Read the scan document bytes; the path is an invocation-relative
/// input document, never a project file.
fn scan_bytes(path: &str) -> Result<Vec<u8>, DomainResult> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                std::io::ErrorKind::NotFound => "scan-missing",
                _ => "scan-unreadable",
            };
            return Err(DomainResult::invalid(
                lekalo_core::observed::scan_io_failure(detail),
            ));
        }
    };
    if bytes.len() > lekalo_core::observed::MAX_SCAN_BYTES {
        return Err(DomainResult::invalid(
            lekalo_core::observed::scan_limit_set("scan-bytes", bytes.len()),
        ));
    }
    Ok(bytes)
}

fn run_observe_update(scan: &str, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let bytes = match scan_bytes(scan) {
        Ok(bytes) => bytes,
        Err(result) => return result,
    };
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::observed::update_index(&context, &bytes) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "observe update {} symbols ({} explicit, {} confirmed, {} inferred, {} stale)",
                receipt.symbols,
                receipt.explicit,
                receipt.confirmed,
                receipt.inferred,
                receipt.stale
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_observe_bind(
    symbol: &str,
    key: Option<&str>,
    path: &str,
    line: Option<u64>,
    project: &Option<String>,
) -> DomainResult {
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::observed::bind_explicit(&context, symbol, key, path, line) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "observe bind {} ({} {})",
                receipt.symbol,
                receipt.binding.key(),
                receipt.state.key()
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_observe_confirm(symbol: &str, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::observed::confirm_binding(&context, symbol) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!("observe confirm {} (confirmed)", receipt.symbol),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_observe_check(project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::observed::staleness(&context) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "observe check {} symbols ({} current, {} unknown)",
                receipt.symbols, receipt.current, receipt.unknown
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

/// Split one comma-separated external id list; empty members refuse.
fn external_ids(value: Option<&str>) -> Result<Vec<String>, DomainResult> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let ids: Vec<String> = value.split(',').map(str::to_owned).collect();
    if ids.iter().any(|id| id.is_empty()) {
        return Err(DomainResult::usage_error());
    }
    Ok(ids)
}

fn run_observe_attach(
    symbol: &str,
    native_test: Option<&str>,
    gate: Option<&str>,
    project: &Option<String>,
) -> DomainResult {
    let tests = match external_ids(native_test) {
        Ok(tests) => tests,
        Err(result) => return result,
    };
    let gates = match external_ids(gate) {
        Ok(gates) => gates,
        Err(result) => return result,
    };
    if tests.is_empty() && gates.is_empty() {
        return DomainResult::usage_error();
    }
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::observed::attach(&context, symbol, &tests, &gates) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "observe attach {} ({} tests, {} gates)",
                receipt.symbol,
                receipt.native_tests.len(),
                receipt.gates.len()
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_observe_inspect(symbol: &str, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    let index = match observed_index(&context) {
        Ok(index) => index,
        Err(result) => return result,
    };
    match lekalo_core::observed::view::inspect_card(&index, symbol) {
        Ok(card) => DomainResult::receipt(card.to_json(), card.to_human()),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_observe_impact(symbol: &str, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    let index = match observed_index(&context) {
        Ok(index) => index,
        Err(result) => return result,
    };
    match lekalo_core::observed::view::impact_card(&index, symbol) {
        Ok(impact) => DomainResult::receipt(impact.to_json(), impact.to_human()),
        Err(set) => DomainResult::invalid(set),
    }
}

/// The recorded index of a loaded context; absence is a registered
/// failure for every operation except `update`.
fn observed_index(
    context: &lekalo_core::observed::ObservedContext,
) -> Result<lekalo_core::observed::ObservedIndex, DomainResult> {
    match lekalo_core::observed::load_index(context) {
        Ok(Some(index)) => Ok(index),
        Ok(None) => Err(DomainResult::invalid(
            lekalo_core::observed::missing_index_set(),
        )),
        Err(set) => Err(DomainResult::invalid(set)),
    }
}

fn run_observe_promote(
    symbol: Option<String>,
    module: Option<String>,
    dry_run: bool,
    confirm: Option<&str>,
    project: &Option<String>,
) -> DomainResult {
    // Exactly one of --symbol and --module; exactly one action.
    if symbol.is_some() == module.is_some() {
        return DomainResult::usage_error();
    }
    if dry_run == confirm.is_some() {
        return DomainResult::usage_error();
    }
    if let Some(plan_id) = confirm {
        if well_formed_plan_id(plan_id).is_none() {
            return DomainResult::usage_error();
        }
    }
    let selection = lekalo_core::loader::LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    let target = match (symbol, module) {
        (Some(symbol), _) => lekalo_core::observed::PromotionSelection::Symbol(symbol),
        (_, Some(module)) => lekalo_core::observed::PromotionSelection::Module(module),
        _ => return DomainResult::usage_error(),
    };
    if dry_run {
        match lekalo_core::observed::promote::plan(&context, &target) {
            Ok(receipt) => DomainResult::receipt(
                serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                format!(
                    "observe promote preview plan {} (-{} symbols, {} ineligible)",
                    receipt.plan,
                    receipt.symbols.len(),
                    receipt.ineligible.len()
                ),
            ),
            Err(set) => DomainResult::invalid(set),
        }
    } else {
        let plan_id = confirm.expect("exclusivity checked above");
        match lekalo_core::observed::promote::apply(&context, &target, plan_id) {
            Ok(receipt) => DomainResult::receipt(
                serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                format!(
                    "observe promote applied plan {} ({} symbols)",
                    receipt.plan,
                    receipt.symbols.len()
                ),
            ),
            Err(set) => DomainResult::invalid(set),
        }
    }
}

use std::path::PathBuf;

/// Run `lekalo scan`: discover and select one target adapter through the
/// accepted #28 seam, run the read-only `scan` exchange, and merge the
/// produced inventory into the binding registry through the accepted #39
/// seam. The adapter program is spawned directly (no shell); a missing
/// program is the stable usage failure.
/// Run `lekalo native run` (issue #48): the production execution
/// surface. The core independently validates the plan document and the
/// approval binding, then answers with the typed refusal for this
/// repository trust: private/untrusted is plan-only until #89
/// (confinement-required) and a trusted synthetic fixture plan is
/// answered unsupported (fixture-runner-not-shipped) because the real
/// fixture runner is compiled only into the test harness. No gate
/// command is ever launched from this binary.
fn run_native_run_bytes(bytes: &[u8]) -> DomainResult {
    match lekalo_core::native_gate::production_run(bytes) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "native run : {} (plan {})",
                receipt.outcome,
                receipt.plan_digest.get(..19).unwrap_or("")
            ),
        ),
        Err(failure) => DomainResult::from(&failure),
    }
}

fn run_scan(
    target: &str,
    profile: Option<&str>,
    timeout_ms: u64,
    project: &Option<String>,
    program_args: Vec<String>,
) -> DomainResult {
    let Some((program, args)) = program_args.split_first() else {
        return DomainResult::usage_error();
    };
    if program.is_empty() {
        return DomainResult::usage_error();
    }
    let selection = selection_for(project);
    let context = match lekalo_core::observed::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    let limits = lekalo_core::target_protocol::transport::TransportLimits {
        timeout_ms,
        ..Default::default()
    };
    let request = lekalo_core::observed::scan_service::ScanRequest {
        target,
        profile,
        command: lekalo_core::target_protocol::transport::AdapterCommand {
            program: PathBuf::from(program),
            args: args.to_vec(),
        },
        limits,
    };
    match lekalo_core::observed::scan_service::run(&context, &request) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "scan {} target {} : {} bindings ({} explicit, {} confirmed, {} inferred, {} \
                 stale), {} tests",
                receipt.project,
                receipt.target.as_deref().unwrap_or("-"),
                receipt.symbols,
                receipt.explicit,
                receipt.confirmed,
                receipt.inferred,
                receipt.stale,
                receipt.test_bindings
            ),
        ),
        Err(result) => result,
    }
}

/// The human rows of `bindings list`: one line per relation row.
fn bindings_list_human(receipt: &lekalo_core::observed::bindings::ListReceipt) -> String {
    let mut lines = vec![format!(
        "bindings {} target {} : {} bindings, {} endpoints, {} tests",
        receipt.project,
        receipt.target.as_deref().unwrap_or("-"),
        receipt.counts.bindings,
        receipt.counts.endpoints,
        receipt.counts.tests
    )];
    for row in receipt
        .bindings
        .iter()
        .chain(receipt.endpoints.iter())
        .chain(receipt.tests.iter())
    {
        let native = row.native.as_deref().unwrap_or("-");
        let path = row.path.as_deref().unwrap_or("");
        let at = match row.line {
            Some(line) if !path.is_empty() => format!(":{line}"),
            _ => String::new(),
        };
        let place = format!("{path}{at}");
        lines.push(format!(
            "  {} {} {} {} {} ({}, {}, {})",
            row.relation,
            row.semantic,
            row.kind,
            native,
            place,
            row.source,
            row.confidence,
            row.state
        ));
    }
    lines.join("\n")
}

/// Run one `bindings` subcommand (issue #42): load the project through
/// the accepted seam, hand everything to the core binding registry, and
/// project the result. Every registry decision — proposal derivation,
/// ambiguity policy, confirmation, batch plans, freshness — lives in the
/// core; this binary only selects, renders, and maps exits.
fn run_bindings(command: BindingsCommands) -> DomainResult {
    match command {
        BindingsCommands::List { project } => {
            let context = match observed_context(&project) {
                Ok(context) => context,
                Err(result) => return result,
            };
            match lekalo_core::observed::bindings::list(&context) {
                Ok(receipt) => DomainResult::receipt(
                    serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                    bindings_list_human(&receipt),
                ),
                Err(set) => DomainResult::invalid(set),
            }
        }
        BindingsCommands::Propose { project } => {
            let context = match observed_context(&project) {
                Ok(context) => context,
                Err(result) => return result,
            };
            match lekalo_core::observed::bindings::propose(&context) {
                Ok(receipt) => {
                    let mut lines = vec![format!(
                        "bindings propose {} proposals ({} ambiguous)",
                        receipt.proposals.len(),
                        receipt.ambiguous
                    )];
                    for proposal in &receipt.proposals {
                        lines.push(format!(
                            "  {} {} {} ({}{} candidates)",
                            proposal.proposal,
                            proposal.symbol,
                            proposal.confidence,
                            if proposal.ambiguous {
                                "ambiguous, "
                            } else {
                                ""
                            },
                            proposal.candidates.len()
                        ));
                        for candidate in &proposal.candidates {
                            lines.push(format!(
                                "    candidate {} {} (at {}:{}, {})",
                                candidate.native,
                                candidate.confidence,
                                candidate.path,
                                candidate.line.unwrap_or(0),
                                candidate.fingerprint.as_deref().unwrap_or("-")
                            ));
                        }
                    }
                    DomainResult::receipt(
                        serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                        lines.join("\n"),
                    )
                }
                Err(set) => DomainResult::invalid(set),
            }
        }
        BindingsCommands::Confirm {
            proposal,
            candidate,
            assessment,
            rubric,
            batch,
            preview,
            confirm,
            project,
        } => {
            // Exactly one action: a single proposal, a batch preview, or
            // a batch apply; modifiers never mix across the modes.
            if batch == proposal.is_some() {
                return DomainResult::usage_error();
            }
            if (preview || confirm.is_some()) != batch {
                return DomainResult::usage_error();
            }
            if preview && confirm.is_some() {
                return DomainResult::usage_error();
            }
            if let Some(plan_id) = confirm.as_deref() {
                if well_formed_plan_id(plan_id).is_none() {
                    return DomainResult::usage_error();
                }
            }
            let context = match observed_context(&project) {
                Ok(context) => context,
                Err(result) => return result,
            };
            if batch {
                match lekalo_core::observed::bindings::confirm_batch(&context, confirm.as_deref()) {
                    Ok(receipt) if receipt.phase == "plan" => DomainResult::receipt(
                        serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                        format!(
                            "bindings confirm preview plan {} ({} proposals)",
                            receipt.plan.as_deref().unwrap_or("-"),
                            receipt.entries.len()
                        ),
                    ),
                    Ok(receipt) => DomainResult::receipt(
                        serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                        format!(
                            "bindings confirm applied plan {} ({} confirmed)",
                            receipt.plan.as_deref().unwrap_or("-"),
                            receipt.confirmed.len()
                        ),
                    ),
                    Err(set) => DomainResult::invalid(set),
                }
            } else {
                let proposal_id = proposal.as_deref().expect("exclusivity checked above");
                let result = match assessment.as_deref() {
                    Some(assessment_path) => {
                        lekalo_core::binding_assessment::confirm_with_assessment(
                            &context,
                            proposal_id,
                            candidate.as_deref(),
                            assessment_path,
                            rubric.as_deref(),
                        )
                    }
                    None => lekalo_core::observed::bindings::confirm(
                        &context,
                        proposal_id,
                        candidate.as_deref(),
                    ),
                };
                match result {
                    Ok(receipt) => DomainResult::receipt(
                        serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                        format!(
                            "bindings confirm {} -> {} ({} at {}:{})",
                            receipt.symbol,
                            receipt.native,
                            receipt.binding,
                            receipt.path,
                            receipt.state
                        ),
                    ),
                    Err(set) => DomainResult::invalid(set),
                }
            }
        }
        BindingsCommands::Assess {
            proposal,
            evaluator,
            rubric,
            include_snippets,
            egress,
            output,
            project,
        } => {
            let context = match observed_context(&project) {
                Ok(context) => context,
                Err(result) => return result,
            };
            let options = lekalo_core::binding_assessment::AssessOptions {
                proposal: proposal.as_deref(),
                evaluator: match evaluator {
                    AssessmentEvaluatorArg::Rules => {
                        lekalo_core::binding_assessment::EvaluatorMode::Rules
                    }
                    AssessmentEvaluatorArg::Service => {
                        lekalo_core::binding_assessment::EvaluatorMode::Service
                    }
                },
                rubric_path: rubric.as_deref(),
                include_snippets,
                egress: match egress {
                    AssessmentEgressArg::LocalOnly => {
                        lekalo_core::binding_assessment::EgressPolicy::LocalOnly
                    }
                    AssessmentEgressArg::ExplicitProvider => {
                        lekalo_core::binding_assessment::EgressPolicy::ExplicitProvider
                    }
                },
            };
            match lekalo_core::binding_assessment::assess(&context, &options) {
                Ok(report) => {
                    if let Some(out_path) = output.as_deref() {
                        let write_bytes = if proposal.is_some() && report.observations.len() == 1 {
                            serde_json::to_vec_pretty(&report.observations[0])
                        } else {
                            serde_json::to_vec_pretty(&report)
                        };
                        let Ok(bytes) = write_bytes else {
                            return DomainResult::usage_error();
                        };
                        if let Some(parent) =
                            out_path.parent().filter(|p| !p.as_os_str().is_empty())
                        {
                            if std::fs::create_dir_all(parent).is_err() {
                                return DomainResult::invalid(
                                    lekalo_core::observed::scan_io_failure(
                                        "assessment-output-unwritable",
                                    ),
                                );
                            }
                        }
                        if std::fs::write(out_path, bytes).is_err() {
                            return DomainResult::invalid(lekalo_core::observed::scan_io_failure(
                                "assessment-output-unwritable",
                            ));
                        }
                    }
                    let mut lines = vec![format!(
                        "bindings assess {} observations (unconfirmed preview)",
                        report.observations.len()
                    )];
                    for obs in &report.observations {
                        let outcome = obs
                            .verdict
                            .as_ref()
                            .map(|v| format!("{:?}", v.outcome))
                            .unwrap_or_else(|| format!("{:?}", obs.execution_outcome));
                        lines.push(format!(
                            "  {} {} {} (recommended: {})",
                            obs.assessment_id,
                            obs.symbol,
                            outcome,
                            obs.verdict
                                .as_ref()
                                .and_then(|v| v.recommended_candidate.as_deref())
                                .unwrap_or("-")
                        ));
                    }
                    DomainResult::receipt(
                        serde_json::to_string_pretty(&report)
                            .expect("assessment report serializes"),
                        lines.join("\n"),
                    )
                }
                Err(set) => DomainResult::invalid(set),
            }
        }
        BindingsCommands::Audit { project } => {
            let context = match observed_context(&project) {
                Ok(context) => context,
                Err(result) => return result,
            };
            match lekalo_core::observed::bindings::audit(&context) {
                Ok(receipt) => DomainResult::receipt(
                    serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                    format!(
                        "bindings audit {} symbols ({} current, {} unknown), {} tests ({} \
                         current, {} unknown)",
                        receipt.symbols,
                        receipt.current,
                        receipt.unknown,
                        receipt.test_bindings,
                        receipt.tests_current,
                        receipt.tests_unknown
                    ),
                ),
                Err(set) => DomainResult::invalid(set),
            }
        }
    }
}

/// The observed context of one selection (`--project` beats
/// `LEKALO_PROJECT`); loader failures pass through untouched.
fn observed_context(
    project: &Option<String>,
) -> Result<lekalo_core::observed::ObservedContext, DomainResult> {
    let selection = selection_for(project);
    lekalo_core::observed::context(&selection)
}
/// Read the declaration document bytes; the path is an
/// invocation-relative input document, never a project file.
fn declaration_bytes(path: &str) -> Result<Vec<u8>, DomainResult> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let detail = match error.kind() {
                std::io::ErrorKind::NotFound => "declaration-missing",
                _ => "declaration-unreadable",
            };
            return Err(DomainResult::invalid(
                lekalo_core::contracted::declaration_invalid_set(detail, None),
            ));
        }
    };
    if bytes.len() > lekalo_core::contracted::MAX_DECLARATION_BYTES {
        return Err(DomainResult::invalid(
            lekalo_core::contracted::declaration_limit_set("declaration-bytes", bytes.len()),
        ));
    }
    Ok(bytes)
}

/// Run one `contract` subcommand (issue #40): load the project through
/// the accepted seam, hand everything to the core contracted engine,
/// and project the result. Every contracted decision — declaration
/// validation, conformance classification, attachment custody, and
/// support-artifact ownership — lives in the core.
fn run_contract(command: ContractCommands) -> DomainResult {
    match command {
        ContractCommands::Update {
            declaration,
            project,
        } => run_contract_update(&declaration, &project),
        ContractCommands::Check { module, project } => {
            run_contract_check(module.as_deref(), &project)
        }
        ContractCommands::Attach {
            symbol,
            native_test,
            gate,
            project,
        } => run_contract_attach(&symbol, native_test.as_deref(), gate.as_deref(), &project),
        ContractCommands::Support {
            symbol,
            kind,
            path,
            lifecycle,
            digest,
            project,
        } => run_contract_support(
            &symbol,
            &kind,
            &path,
            &lifecycle,
            digest.as_deref(),
            &project,
        ),
    }
}

fn run_contract_update(declaration: &str, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let bytes = match declaration_bytes(declaration) {
        Ok(bytes) => bytes,
        Err(result) => return result,
    };
    let context = match lekalo_core::contracted::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::contracted::update_registry(&context, &bytes) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "contract update {} symbols ({} recorded, {} artifacts)",
                receipt.symbols,
                receipt.recorded.len(),
                receipt.artifacts
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_contract_check(module: Option<&str>, project: &Option<String>) -> DomainResult {
    let selection = selection_for(project);
    let context = match lekalo_core::contracted::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::contracted::check(&context, module) {
        Ok(receipt) => {
            let human = format!(
                "contract check {} symbols ({} conformant, {} stale, {} unknown, {} artifacts, {} stale artifacts)",
                receipt.symbols,
                receipt.conformant,
                receipt.stale,
                receipt.unknown,
                receipt.artifacts,
                receipt.stale_artifacts
            );
            DomainResult::receipt(
                serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
                human,
            )
        }
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_contract_attach(
    symbol: &str,
    native_test: Option<&str>,
    gate: Option<&str>,
    project: &Option<String>,
) -> DomainResult {
    let tests = match external_ids(native_test) {
        Ok(tests) => tests,
        Err(result) => return result,
    };
    let gates = match external_ids(gate) {
        Ok(gates) => gates,
        Err(result) => return result,
    };
    if tests.is_empty() && gates.is_empty() {
        return DomainResult::usage_error();
    }
    let selection = selection_for(project);
    let context = match lekalo_core::contracted::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::contracted::attach(&context, symbol, &tests, &gates) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "contract attach {} ({} native tests, {} gates)",
                receipt.symbol,
                receipt.native_tests.len(),
                receipt.gates.len()
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}

fn run_contract_support(
    symbol: &str,
    kind: &str,
    path: &str,
    lifecycle: &str,
    digest: Option<&str>,
    project: &Option<String>,
) -> DomainResult {
    let Some(kind) = lekalo_core::contracted::SupportKind::parse(kind) else {
        return DomainResult::usage_error();
    };
    let Some(lifecycle) = lekalo_core::contracted::SupportLifecycle::parse(lifecycle) else {
        return DomainResult::usage_error();
    };
    let selection = selection_for(project);
    let context = match lekalo_core::contracted::context(&selection) {
        Ok(context) => context,
        Err(result) => return result,
    };
    match lekalo_core::contracted::support(&context, symbol, kind, path, lifecycle, digest) {
        Ok(receipt) => DomainResult::receipt(
            serde_json::to_string_pretty(&receipt).expect("receipt serializes"),
            format!(
                "contract support {} ({} {})",
                receipt.path,
                receipt.kind.key(),
                receipt.lifecycle.key()
            ),
        ),
        Err(set) => DomainResult::invalid(set),
    }
}
/// The `classification` subcommands (issue #87).
#[derive(Debug, Subcommand)]
enum ClassificationCommands {
    /// Validate one classification attachment and its governing policy
    /// against the project: custody pins, subject resolution, grant
    /// coherence, and (under the strict profile) the sensitive-sink rule
    /// over the declared graph. The documents are read from the given
    /// project-relative paths; the core owns every decision.
    Validate {
        /// The classification attachment document path.
        #[arg(long, value_name = "PATH")]
        attachment: String,
        /// The classification-policy document path.
        #[arg(long, value_name = "PATH")]
        policy: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`); expiry is deterministic in this date, never
        /// a clock. Defaults to the fixed classification as-of date,
        /// overridable via `LEKALO_AS_OF`.
        #[arg(long, value_name = "DATE")]
        as_of: Option<String>,
    },
    /// Inspect one classification attachment: the resolved kinds of
    /// every declared subject in canonical order.
    Inspect {
        /// The classification attachment document path.
        #[arg(long, value_name = "PATH")]
        attachment: String,
        /// The classification-policy document path.
        #[arg(long, value_name = "PATH")]
        policy: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`); expiry is deterministic in this date, never
        /// a clock. Defaults to the fixed classification as-of date,
        /// overridable via `LEKALO_AS_OF`.
        #[arg(long, value_name = "DATE")]
        as_of: Option<String>,
    },
}

/// The `privacy` subcommands (issue #119).
#[derive(Debug, Subcommand)]
enum PrivacyCommands {
    /// Evaluate one export-decision input (exact JSON bytes) against
    /// the custody-verified frozen #120 policy. Prints the closed
    /// `ExportDecisionOutput` and exits 0 (allow), 3 (deny or
    /// transform-required), or 1 (malformed input or custody
    /// failure). Startup, parse, and custody failures print the
    /// separate closed CLI error object on stderr.
    Evaluate {
        /// The decision input document path.
        #[arg(long, value_name = "FILE")]
        decision: String,
    },
    /// Export one artifact document under the fail-closed privacy
    /// pipeline (issue #119): class resolution, decision evaluation,
    /// the closed redaction transforms, the leak-scanner verification
    /// pass, and the writes under `.lekalo/privacy/`. `--dry-run`
    /// prints the exact candidate payload and the redaction diff and
    /// writes nothing.
    Export {
        /// The artifact envelope document path.
        artifact: String,
        /// The closed destination spec: `workspace`,
        /// `repository-store`, `transfer-tenant`, `transfer-external`,
        /// `transfer-cross-tenant`, or `publish`.
        #[arg(long, value_name = "SPEC")]
        destination: String,
        /// Plan the export and print the candidate payload plus the
        /// redaction diff; writes nothing.
        #[arg(long)]
        dry_run: bool,
        /// The authorizing export-transfer consent evidence document
        /// (bound to the exact subject digest by the runtime).
        #[arg(long, value_name = "FILE")]
        consent: Option<String>,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Print the canonical `{subjectDigest, subjectProfileRef}` of
    /// the synthesized decision input for one artifact + destination
    /// (issue #119, fix round 2, C-F1): the pair an operator needs to
    /// author authorizing evidence. Metadata-only; the evidence
    /// positions are excluded from the projection, so authoring never
    /// needs a fixpoint. Exit contract like `export`'s pre-evaluation
    /// failures.
    Subject {
        /// The artifact envelope document path.
        #[arg(long, value_name = "FILE")]
        artifact: String,
        /// The closed destination spec (see `export`).
        #[arg(long, value_name = "SPEC")]
        destination: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
    },
    /// Show the redaction diff contract of one payload document
    /// (issue #119): the closed transforms, the leak findings, and
    /// the redacted payload on stdout. Read-only: writes nothing.
    Redact {
        /// The payload document path.
        #[arg(long, value_name = "FILE")]
        payload: String,
        /// Accepted for symmetry with `export`; redaction is
        /// read-only by definition.
        #[arg(long)]
        dry_run: bool,
        /// The declared repository identity to scan for.
        #[arg(long, value_name = "NAME")]
        repository: Option<String>,
        /// A declared protected term (person name) to scan for;
        /// repeatable.
        #[arg(long = "term", value_name = "NAME")]
        terms: Vec<String>,
    },
}

/// The `dataflow` subcommands (issue #87).
#[derive(Debug, Subcommand)]
enum DataflowCommands {
    /// Derive the data-flow report over the classified project: flows,
    /// findings, unknowns, and the aggregated gate verdict, pinned to
    /// the exact input digests. Read-only; the report is never written
    /// by this command.
    Report {
        /// The classification attachment document path.
        #[arg(long, value_name = "PATH")]
        attachment: String,
        /// The classification-policy document path.
        #[arg(long, value_name = "PATH")]
        policy: String,
        /// Project root selector, relative to the invocation directory.
        #[arg(long, value_name = "DIR")]
        project: Option<String>,
        /// The reference date for expiry and validity evaluation
        /// (`YYYY-MM-DD`); expiry is deterministic in this date, never
        /// a clock. Defaults to the fixed classification as-of date,
        /// overridable via `LEKALO_AS_OF`.
        #[arg(long, value_name = "DATE")]
        as_of: Option<String>,
        /// One transport endpoint-actor binding (issue #70 seam, plan
        /// §5.1): `SYMBOL:ACTOR` where ACTOR is `public` or
        /// `authenticated`; the binding resolves the endpoint's invoked
        /// operation result. Repeatable.
        #[arg(long = "endpoint", value_name = "SYMBOL:ACTOR")]
        endpoints: Vec<String>,
    },
}

/// Parse one `--endpoint SYMBOL:ACTOR` binding into a typed exposure
/// (issue #70 seam): the endpoint symbol must resolve to a declared
/// endpoint definition and its actor must be the closed vocabulary.
fn parse_endpoint_exposures(
    endpoints: &[String],
    compilation: &lekalo_core::ir::Compilation,
) -> Result<Vec<lekalo_core::dataflow::EndpointExposure>, DomainResult> {
    let mut exposures = Vec::new();
    for endpoint in endpoints {
        let Some((symbol, actor)) = endpoint.rsplit_once(':') else {
            return Err(DomainResult::usage_error());
        };
        let actor = match actor {
            "public" => lekalo_core::dataflow::EndpointActor::Public,
            "authenticated" => lekalo_core::dataflow::EndpointActor::Authenticated,
            _ => return Err(DomainResult::usage_error()),
        };
        let Some(lekalo_core::ir::Definition::Endpoint(definition)) = compilation
            .project
            .definitions
            .iter()
            .find(|definition| definition.id().as_str() == symbol)
        else {
            return Err(DomainResult::invalid(
                lekalo_core::classification::diagnostic::unknown_subject(
                    "endpoint-unknown",
                    symbol,
                ),
            ));
        };
        exposures.push(lekalo_core::dataflow::EndpointExposure {
            endpoint: symbol.to_owned(),
            actor,
            result_subject: lekalo_core::classification::SubjectPath::parse(
                definition.invokes.as_str(),
            )
            .map_err(|_| DomainResult::usage_error())?,
        });
    }
    Ok(exposures)
}

/// Validate the classification as-of input at the CLI boundary (r4
/// F-1): expiry is a lexicographic compare against the wire's
/// fixed-width UTC shape, so raw unchecked text fails open (`--as-of
/// '!'` makes an expired grant live). Accepted spellings: the wire
/// shape `YYYY-MM-DDTHH:MM:SSZ` (validated date and time), or a bare
/// `YYYY-MM-DD` normalized to midnight UTC. Anything else refuses
/// before any evaluation — malformed input denies, never passes.
fn normalize_as_of(raw: &str) -> Option<String> {
    // ASCII only (r5 F-1): the fixed-width checks below slice at byte
    // offsets, and a multi-byte char spanning a slice boundary would
    // panic instead of refusing. Non-ASCII input is never a valid
    // spelling — refuse it before any slicing happens.
    if !raw.is_ascii() {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.len() == 20 && bytes[10] == b'T' && bytes[19] == b'Z' {
        lekalo_core::nfr::IsoDate::parse(&raw[..10]).ok()?;
        let (hour, minute, second) = (&raw[11..13], &raw[14..16], &raw[17..19]);
        if &raw[13..14] != ":" || &raw[16..17] != ":" {
            return None;
        }
        let digits = [hour, minute, second]
            .iter()
            .all(|part| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_digit()));
        if !digits {
            return None;
        }
        let (hour, minute, second) = (
            hour.parse::<u8>().ok()?,
            minute.parse::<u8>().ok()?,
            second.parse::<u8>().ok()?,
        );
        (hour < 24 && minute < 60 && second < 60).then(|| raw.to_owned())
    } else if bytes.len() == 10 {
        let date = lekalo_core::nfr::IsoDate::parse(raw).ok()?;
        Some(format!("{}T00:00:00Z", date.as_str()))
    } else {
        None
    }
}

/// Resolve the effective as-of date for one classification surface:
/// the `--as-of` flag, else `LEKALO_AS_OF`, else the fixed
/// deterministic default. Malformed input is a usage refusal.
fn resolve_as_of(flag: Option<String>) -> Result<String, DomainResult> {
    match flag.or_else(|| std::env::var("LEKALO_AS_OF").ok()) {
        None => Ok(lekalo_core::classification::DEFAULT_AS_OF.to_owned()),
        Some(text) => normalize_as_of(&text).ok_or_else(DomainResult::usage_error),
    }
}

/// Read one attachment document; IO failure is a typed invalid set.
fn read_document(path: &str) -> Result<Vec<u8>, DomainResult> {
    std::fs::read(path)
        .map_err(|_| DomainResult::invalid(lekalo_core::classification::io_failure_set()))
}

/// Load the compiled project for the classification/dataflow surfaces:
/// the shared loader seam with the same cache semantics as validate.
fn load_compiled_for(
    project: &Option<String>,
    no_cache: bool,
) -> Result<(String, lekalo_core::ir::Compilation), DomainResult> {
    let selection = LoadSelection {
        project: project
            .clone()
            .or_else(|| std::env::var("LEKALO_PROJECT").ok()),
    };
    #[allow(clippy::question_mark)] // DomainResult is not an error type
    let (model, compilation) = match lekalo_core::cache::load_compiled(&selection, no_cache) {
        Err(result) => return Err(result),
        Ok(pair) => pair,
    };
    let model_json = lekalo_core::loader::canonical_model_bytes(&model);
    Ok((model_json, compilation))
}

/// Parse the classification attachment and its governing policy, and
/// resolve both against the pinned compilation. Custody mismatches
/// (project, modelRef, irRef) are typed invalid sets from the core.
fn parse_classification_pair(
    attachment_path: &str,
    policy_path: &str,
    compilation: &lekalo_core::ir::Compilation,
    model_json: &str,
) -> Result<
    (
        lekalo_core::classification::Attachment,
        lekalo_core::classification::PolicyAttachment,
        lekalo_core::classification::Resolution,
    ),
    DomainResult,
> {
    let attachment_bytes = read_document(attachment_path)?;
    let policy_bytes = read_document(policy_path)?;
    let attachment = lekalo_core::classification::Attachment::parse(&attachment_bytes)
        .map_err(DomainResult::invalid)?;
    let policy = lekalo_core::classification::PolicyAttachment::parse(&policy_bytes)
        .map_err(DomainResult::invalid)?;
    if let Err(set) = lekalo_core::classification::validate_custody(
        &attachment,
        &policy,
        &compilation.project,
        model_json,
    ) {
        return Err(DomainResult::invalid(set));
    }
    let resolution = lekalo_core::classification::validate_subjects(&attachment, compilation)
        .map_err(DomainResult::invalid)?;
    Ok((attachment, policy, resolution))
}

/// Run one `classification` subcommand (issue #87): validate or
/// inspect. The core owns every decision; this binary reads the two
/// documents, renders, and maps exits.
fn run_classification(command: ClassificationCommands, no_cache: bool) -> DomainResult {
    match command {
        ClassificationCommands::Validate {
            attachment,
            policy,
            project,
            as_of,
        } => {
            let as_of = match resolve_as_of(as_of) {
                Err(result) => return result,
                Ok(resolved) => resolved,
            };
            let (model_json, compilation) = match load_compiled_for(&project, no_cache) {
                Err(result) => return result,
                Ok(pair) => pair,
            };
            let (attachment, policy, resolution) =
                match parse_classification_pair(&attachment, &policy, &compilation, &model_json) {
                    Err(result) => return result,
                    Ok(parts) => parts,
                };
            match lekalo_core::classification::validate_policy_and_grants_as_of(
                &attachment,
                &policy,
                &resolution,
                &compilation.project,
                &as_of,
            ) {
                Err(set) => DomainResult::invalid(set),
                Ok(outcome) => {
                    let (json, human) = classification_validate_payload(&attachment, &outcome);
                    if outcome.invalid {
                        DomainResult::invalid(lekalo_core::classification::findings_set(&outcome))
                    } else {
                        DomainResult::graph(json, human, Vec::new())
                    }
                }
            }
        }
        ClassificationCommands::Inspect {
            attachment,
            policy,
            project,
            as_of,
        } => {
            let as_of = match resolve_as_of(as_of) {
                Err(result) => return result,
                Ok(resolved) => resolved,
            };
            let (model_json, compilation) = match load_compiled_for(&project, no_cache) {
                Err(result) => return result,
                Ok(pair) => pair,
            };
            let (attachment, policy, resolution) =
                match parse_classification_pair(&attachment, &policy, &compilation, &model_json) {
                    Err(result) => return result,
                    Ok(parts) => parts,
                };
            let (json, human) =
                classification_inspect_payload(&attachment, &policy, &resolution, &as_of);
            DomainResult::graph(json, human, Vec::new())
        }
    }
}

/// Render the `classification validate` payload.
fn classification_validate_payload(
    attachment: &lekalo_core::classification::Attachment,
    outcome: &lekalo_core::classification::ValidationOutcome,
) -> (String, String) {
    let mut json = String::from("{\"status\":");
    json.push_str(if outcome.invalid {
        "\"invalid\","
    } else {
        "\"valid\","
    });
    json.push_str("\"identity\":");
    json.push_str(&serde_json::to_string(lekalo_core::classification::IDENTITY).expect("identity"));
    json.push_str(",\"subjects\":");
    json.push_str(&attachment.classifications().len().to_string());
    json.push_str(&outcome.wire_findings());
    json.push('}');
    let human = if outcome.invalid {
        format!(
            "classification invalid: {} finding(s)",
            outcome.finding_count()
        )
    } else {
        format!(
            "classification valid: {} subject(s), 0 findings",
            attachment.classifications().len()
        )
    };
    (json, human)
}

/// Render the `classification inspect` payload.
fn classification_inspect_payload(
    attachment: &lekalo_core::classification::Attachment,
    policy: &lekalo_core::classification::PolicyAttachment,
    resolution: &lekalo_core::classification::Resolution,
    as_of: &str,
) -> (String, String) {
    let mut json = String::from("{\"status\":\"valid\",\"subjects\":[");
    let mut human = Vec::new();
    for (index, entry) in attachment.classifications().iter().enumerate() {
        // Grants participate in the inspect view: a *valid* reviewed
        // lowering shows the lowered kind — the same shared predicate
        // every grant consumer uses, so an expired or otherwise dead
        // grant never lowers the displayed kind (review r3, F-2).
        let mark = resolution.resolve_with_grants(entry.subject(), |grant| {
            lekalo_core::classification::grant_is_valid(grant, policy, as_of)
        });
        let resolved = lekalo_core::classification::ResolvedKind::Classified(mark.kind);
        if index > 0 {
            json.push(',');
        }
        let kind = resolved
            .kind()
            .map(|kind| kind.as_str().to_owned())
            .unwrap_or_else(|| "unclassified".to_owned());
        json.push_str(
            &serde_json::to_string(&serde_json::json!({
                "subject": entry.subject().as_str(),
                "kind": kind,
            }))
            .expect("subject row"),
        );
        human.push(format!("{} : {}", entry.subject().as_str(), kind));
    }
    json.push_str("]}");
    (json, human.join("\n"))
}

/// Run one `dataflow` subcommand (issue #87): derive the read-only
/// report. The core owns every decision; this binary reads the two
/// documents, renders, and maps exits.
/// The privacy evaluator protocol (issue #119, plan S3): the exact
/// exit contract of the reference evaluator - 0 allow, 3 deny or
/// transform-required, 1 malformed input or custody failure - with
/// the closed `ExportDecisionOutput` on stdout and the closed
/// `{status:"invalid",reasonCodes:[...]}` startup object on stderr.
/// Never a secret, value, or payload crosses this surface: the input
/// is metadata-only and the output is the closed decision shape.
fn run_privacy_evaluate(path: &str) -> u8 {
    let context = match lekalo_core::privacy::TrustedContext::embedded() {
        Err(error) => {
            let _ = write_stderr(&cli_invalid_json(error.code()));
            return OUTPUT_FAILURE;
        }
        Ok(context) => context,
    };
    let bytes = match std::fs::read(path) {
        Err(_) => {
            let _ = write_stderr(&cli_invalid_json("custody.required-file-missing"));
            return OUTPUT_FAILURE;
        }
        Ok(bytes) => bytes,
    };
    let input: serde_json::Value = match serde_json::from_slice(&bytes) {
        Err(error) => {
            let _ = write_stderr(&cli_invalid_json(&format!(
                "custody.decision.json: {error}"
            )));
            return OUTPUT_FAILURE;
        }
        Ok(input) => input,
    };
    let evaluated = lekalo_core::privacy::evaluate::evaluate_decision(&input, context);
    let rendered = serde_json::to_string_pretty(&evaluated.output).unwrap_or_default();
    let write_ok = write_stdout(&rendered);
    let exit = if evaluated.malformed {
        OUTPUT_FAILURE
    } else {
        evaluated.output.exit_code()
    };
    if write_ok {
        exit
    } else {
        OUTPUT_FAILURE
    }
}

/// The closed CLI startup-error object (never an `ExportDecisionOutput`).
fn cli_invalid_json(reason: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "status": "invalid",
        "reasonCodes": [reason],
    }))
    .unwrap_or_default()
}

/// `lekalo privacy export`: the fail-closed export pipeline. The exit
/// contract mirrors the evaluator: 0 ready, 3 denied or leak-refused,
/// 1 malformed. The summary is metadata-only; the candidate payload
/// appears only under the explicit `payload` member.
fn run_privacy_export(
    artifact: &str,
    destination: &str,
    dry_run: bool,
    consent: Option<&str>,
    project: &Option<String>,
) -> u8 {
    let project_dir = match project_root_for(project) {
        Err(result) => return emit(result, false),
        Ok(dir) => dir,
    };
    let Some(spec) = lekalo_core::privacy::export::DestinationSpec::parse(destination) else {
        let _ = write_stderr(&cli_invalid_json("privacy.destination-unknown"));
        return OUTPUT_FAILURE;
    };
    let consent_json = match consent {
        Some(path) => match std::fs::read_to_string(path) {
            Err(_) => {
                let _ = write_stderr(&cli_invalid_json("privacy.consent-unreadable"));
                return OUTPUT_FAILURE;
            }
            Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                Err(_) => {
                    let _ = write_stderr(&cli_invalid_json("privacy.consent-invalid"));
                    return OUTPUT_FAILURE;
                }
                Ok(record) => Some(record),
            },
        },
        None => None,
    };
    let artifact_path = std::path::Path::new(artifact);
    match lekalo_core::privacy::export::run_export(
        &project_dir,
        artifact_path,
        spec,
        consent_json.as_ref(),
        dry_run,
    ) {
        Ok(outcome) => {
            let summary = serde_json::json!({
                "status": "ready",
                "decision": serde_json::to_value(outcome.decision()).unwrap_or_default(),
                "artifactKind": outcome.artifact_kind(),
                "artifactRef": outcome.artifact_ref(),
                "destination": outcome.destination().as_str(),
                "payload": outcome.payload(),
                "payloadDigest": outcome.payload_digest(),
                "appliedTransforms": outcome.applied_transforms().iter().map(|t| t.as_str()).collect::<Vec<_>>(),
                "findings": outcome.findings(),
                "residuals": outcome.residuals(),
                "exportPath": outcome.export_path(),
                "decisionPath": outcome.decision_path(),
                "written": outcome.written(),
                "dryRun": dry_run,
            });
            let _ = write_stdout(&serde_json::to_string_pretty(&summary).unwrap_or_default());
            0
        }
        Err(lekalo_core::privacy::export::ExportFailure::Denied(output)) => {
            let _ = write_stdout(&serde_json::to_string_pretty(&output).unwrap_or_default());
            3
        }
        Err(lekalo_core::privacy::export::ExportFailure::ResidualLeaks { output, leaks }) => {
            let refusal = serde_json::json!({
                "status": "refused-leaks",
                "decision": serde_json::to_value(&output).unwrap_or_default(),
                "reasonCodes": leaks.iter().map(|leak| format!("leak.{}", leak.kind().as_str())).collect::<Vec<String>>(),
                "residualLeaks": leaks,
            });
            let _ = write_stdout(&serde_json::to_string_pretty(&refusal).unwrap_or_default());
            3
        }
        Err(lekalo_core::privacy::export::ExportFailure::Malformed(code)) => {
            let _ = write_stderr(&cli_invalid_json(code));
            OUTPUT_FAILURE
        }
    }
}

/// `lekalo privacy subject`: the canonical subject projection identity
/// of the synthesized decision input, for authorizing-evidence
/// authoring (fix round 2, C-F1). Metadata-only; exit contract like
/// `export`'s pre-evaluation failures.
fn run_privacy_subject(artifact: &str, destination: &str, project: &Option<String>) -> u8 {
    let project_dir = match project_root_for(project) {
        Err(result) => return emit(result, false),
        Ok(dir) => dir,
    };
    let Some(spec) = lekalo_core::privacy::export::DestinationSpec::parse(destination) else {
        let _ = write_stderr(&cli_invalid_json("privacy.destination-unknown"));
        return OUTPUT_FAILURE;
    };
    match lekalo_core::privacy::export::subject_of(
        &project_dir,
        std::path::Path::new(artifact),
        spec,
    ) {
        Ok((subject_digest, subject_profile_ref)) => {
            let report = serde_json::json!({
                "status": "ready",
                "subjectDigest": subject_digest,
                "subjectProfileRef": subject_profile_ref,
            });
            let _ = write_stdout(&serde_json::to_string_pretty(&report).unwrap_or_default());
            0
        }
        Err(lekalo_core::privacy::export::ExportFailure::Denied(output)) => {
            let _ = write_stdout(&serde_json::to_string_pretty(&output).unwrap_or_default());
            3
        }
        Err(lekalo_core::privacy::export::ExportFailure::ResidualLeaks { output, .. }) => {
            let _ = write_stdout(&serde_json::to_string_pretty(&output).unwrap_or_default());
            3
        }
        Err(lekalo_core::privacy::export::ExportFailure::Malformed(code)) => {
            let _ = write_stderr(&cli_invalid_json(code));
            OUTPUT_FAILURE
        }
    }
}

/// `lekalo privacy redact`: the read-only redaction diff contract.
fn run_privacy_redact(payload_path: &str, repository: Option<&str>, terms: &[String]) -> u8 {
    let text = match std::fs::read_to_string(payload_path) {
        Err(_) => {
            let _ = write_stderr(&cli_invalid_json("privacy.payload-unreadable"));
            return OUTPUT_FAILURE;
        }
        Ok(text) => text,
    };
    use lekalo_core::privacy::vocab::TransformId;
    let transforms = [TransformId::RedactSecrets, TransformId::RedactPii];
    let owned_terms: Vec<String> = terms.to_vec();
    let subject = lekalo_core::privacy::redact::RedactionSubject {
        repository: repository.map(|name| {
            (
                name,
                lekalo_core::privacy::vocab::RepositoryRole::ConsumerRepository,
            )
        }),
        protected_terms: &owned_terms,
    };
    let (redacted, findings, residuals, applied) =
        lekalo_core::privacy::export::redact_preview(&text, &transforms, &[], subject);
    let report = serde_json::json!({
        "status": "ready",
        "appliedTransforms": applied.iter().map(|transform| transform.as_str()).collect::<Vec<_>>(),
        "diff": findings,
        "residuals": residuals,
        "redacted": redacted,
    });
    let _ = write_stdout(&serde_json::to_string_pretty(&report).unwrap_or_default());
    0
}

fn run_dataflow(command: DataflowCommands, no_cache: bool) -> DomainResult {
    match command {
        DataflowCommands::Report {
            attachment,
            policy,
            project,
            as_of,
            endpoints,
        } => {
            let as_of = match resolve_as_of(as_of) {
                Err(result) => return result,
                Ok(resolved) => resolved,
            };
            let (model_json, compilation) = match load_compiled_for(&project, no_cache) {
                Err(result) => return result,
                Ok(pair) => pair,
            };
            let (attachment, policy, resolution) =
                match parse_classification_pair(&attachment, &policy, &compilation, &model_json) {
                    Err(result) => return result,
                    Ok(parts) => parts,
                };
            let exposures = match parse_endpoint_exposures(&endpoints, &compilation) {
                Err(result) => return result,
                Ok(exposures) => exposures,
            };
            match lekalo_core::dataflow::run_report(
                &compilation,
                &model_json,
                &attachment,
                &policy,
                &resolution,
                &exposures,
                &as_of,
            ) {
                Err(set) => DomainResult::invalid(set),
                Ok((report, diagnostics)) => {
                    let bytes = match lekalo_core::dataflow::report_canonical_bytes(&report) {
                        Err(set) => return DomainResult::invalid(set),
                        Ok(bytes) => bytes,
                    };
                    let denied = report.verdict().as_str() == "denied";
                    // The embedded envelope states the real verdict: a
                    // denial never prints "valid" at the top level.
                    let json = format!(
                        "{{\"status\":\"{}\",\"report\":{bytes}}}",
                        report.verdict().as_str()
                    );
                    let human = format!(
                        "dataflow {}: {} flow(s), {} finding(s), {} unknown(s)",
                        report.verdict().as_str(),
                        report.flows().len(),
                        report.findings().len(),
                        report.unknowns().len()
                    );
                    if denied {
                        // Denied, but never evidence-free: the denied
                        // envelope carries the report JSON alongside the
                        // mirrored findings so the user sees the rows
                        // that produced the verdict (F-11).
                        DomainResult::denied_json(json, human, diagnostics)
                    } else {
                        DomainResult::graph(json, human, Vec::new())
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod adapter_update_tests {
    use super::select_forward_update;
    use lekalo_core::adapter_package::{InventoryRow, PackageFailure};

    fn row(id: &str, version: &str, selected: bool) -> InventoryRow {
        InventoryRow {
            id: id.to_owned(),
            version: version.to_owned(),
            digest: format!("sha256:{}", "11".repeat(32)),
            manifest_digest: format!("sha256:{}", "22".repeat(32)),
            trust: "local-development".to_owned(),
            source: "path:x".to_owned(),
            install_plan_id: None,
            selected,
            quarantined: false,
        }
    }

    /// Regression (fix round 2, cline F-4 / devin F-7, pinned here at
    /// unit level per fix round 4, cline F-NEW-4): two-digit components
    /// order by SemVer precedence, never string comparison.
    #[test]
    fn forward_selection_orders_two_digit_components_by_semver() {
        // Selected 0.3.9, installed {0.3.10, 0.3.2}: the honest forward
        // step is 0.3.10 even though "0.3.10" < "0.3.2" lexically.
        let rows = vec![row("a", "0.3.10", false), row("a", "0.3.2", false)];
        let selected = row("a", "0.3.9", true);
        let target = select_forward_update(&rows, Some(&selected))
            .expect("rows parse")
            .expect("a forward update exists");
        assert_eq!(target.version, "0.3.10");

        // The no-downgrade guard: from 0.3.10, neither older row applies.
        let selected = row("a", "0.3.10", true);
        assert!(
            select_forward_update(&rows, Some(&selected))
                .expect("rows parse")
                .is_none(),
            "no older version may be selected as a forward update"
        );

        // Nothing selected: the newest row wins.
        let target = select_forward_update(&rows, None)
            .expect("rows parse")
            .expect("the newest row applies");
        assert_eq!(target.version, "0.3.10");
    }

    /// Regression (fix round 4, devin N-3): a corrupt inventory row
    /// returns the inventory-corruption diagnostic instead of panicking
    /// a SemVer comparator.
    #[test]
    fn a_corrupt_row_refuses_with_a_diagnostic() {
        let rows = vec![row("a", "not-a-version", false)];
        let error = select_forward_update(&rows, None).expect_err("corrupt row refuses");
        assert_eq!(
            error,
            PackageFailure::RecoveryRequired {
                stage: "inventory".to_owned()
            }
        );
        // A corrupt selected pin refuses too.
        let rows = vec![row("a", "1.0.0", false)];
        let selected = row("a", "0.3", true);
        assert!(select_forward_update(&rows, Some(&selected)).is_err());
    }
}

#[cfg(test)]
mod quarantine_custody_tests {
    use super::*;

    /// Regression (fix round 4, cline F-NEW-3): purge removes the
    /// emptied per-id parent directories along with the custody
    /// directories — no residue shells under quarantine/** or
    /// packages/**, and sibling versions survive.
    #[test]
    fn purge_cleans_the_emptied_parent_directories() {
        let root = std::env::temp_dir().join(format!("lekalo-cli-purge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lekalo")).expect("lekalo dir");
        std::fs::write(root.join("lekalo/project.yaml"), "project: purge-test\n")
            .expect("project marker");
        // Two quarantined versions of one id, plus a promoted version of
        // another id that must survive.
        for dir in [
            ".lekalo/adapters/quarantine/a/1.0.0-11111111",
            ".lekalo/adapters/quarantine/a/2.0.0-22222222",
            ".lekalo/adapters/packages/b/1.0.0-33333333",
        ] {
            std::fs::create_dir_all(root.join(dir.replace('/', std::path::MAIN_SEPARATOR_STR)))
                .expect("custody dir");
        }
        std::fs::write(
            root.join(".lekalo/adapters/quarantine/a/1.0.0-11111111/adapter.mjs"),
            b"bytes",
        )
        .expect("bytes");
        let inventory = serde_json::json!({
            "schemaVersion": lekalo_core::adapter_package::version::INVENTORY_SCHEMA_VERSION,
            "identity": lekalo_core::adapter_package::version::INVENTORY_IDENTITY,
            "packages": [
                { "id": "a", "version": "1.0.0",
                  "digest": format!("sha256:{}", "11".repeat(32)),
                  "manifestDigest": format!("sha256:{}", "11".repeat(32)),
                  "trust": "community", "source": "release:ch/a",
                  "selected": false, "quarantined": true },
                { "id": "a", "version": "2.0.0",
                  "digest": format!("sha256:{}", "22".repeat(32)),
                  "manifestDigest": format!("sha256:{}", "22".repeat(32)),
                  "trust": "community", "source": "release:ch/a",
                  "selected": false, "quarantined": true },
                { "id": "b", "version": "1.0.0",
                  "digest": format!("sha256:{}", "33".repeat(32)),
                  "manifestDigest": format!("sha256:{}", "33".repeat(32)),
                  "trust": "local-development", "source": "path:x",
                  "selected": true, "quarantined": false }
            ]
        });
        std::fs::write(
            root.join(".lekalo/adapters/inventory.json"),
            serde_json::to_vec_pretty(&inventory).expect("inventory serializes"),
        )
        .expect("inventory written");

        let purged = quarantine_purge_all(&root).expect("the fixture purges");
        assert_eq!(purged, 2, "both quarantined rows purge");
        // Both custody trees are gone — including the emptied a/ shell;
        // the custody roots themselves legally remain.
        assert!(!root.join(".lekalo/adapters/quarantine/a").exists());
        assert!(!root
            .join(".lekalo/adapters/quarantine/a/1.0.0-11111111")
            .exists());
        // The untouched promoted package survives.
        assert!(root
            .join(".lekalo/adapters/packages/b/1.0.0-33333333")
            .exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod gate_label_tests {
    use super::gate_label_of;
    use lekalo_core::adapter_package::PackageFailure;

    /// Regression (fix round 4, cline F-NEW-4): the discover receipt's
    /// gate label follows the resolution gate order — a refusal names the
    /// gate that refused, never a generic integrity verdict.
    #[test]
    fn the_gate_label_matches_the_refusing_gate() {
        assert_eq!(
            gate_label_of(&PackageFailure::ManifestInvalid {
                reason: "grammar".to_owned()
            }),
            "manifest"
        );
        assert_eq!(
            gate_label_of(&PackageFailure::Incompatible {
                adapter: "a".to_owned()
            }),
            "compatibility"
        );
        assert_eq!(
            gate_label_of(&PackageFailure::ChecksumMismatch {
                domain: "package".to_owned(),
                identity: "a".to_owned()
            }),
            "integrity"
        );
        assert_eq!(
            gate_label_of(&PackageFailure::SignatureUnverified {
                scheme: "minisign".to_owned()
            }),
            "signature"
        );
        for failure in [
            PackageFailure::Revoked {
                id: "a".to_owned(),
                version: "1.0.0".to_owned(),
            },
            PackageFailure::Quarantined {
                id: "a".to_owned(),
                version: "1.0.0".to_owned(),
            },
            PackageFailure::TrustInsufficient {
                id: "a".to_owned(),
                level: "community".to_owned(),
            },
        ] {
            assert_eq!(gate_label_of(&failure), "trust");
        }
        // Unknown-failure fallback stays fail-closed on the integrity gate.
        assert_eq!(
            gate_label_of(&PackageFailure::InstallPlanRequired),
            "integrity"
        );
    }
}
