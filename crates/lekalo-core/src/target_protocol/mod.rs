//! The target adapter process protocol (issue #27).
//!
//! Target adapters are separate executables in any language — never Rust
//! dynamic plugins and never internal core dependencies. This module owns
//! the client side of the published `lekalo.target/v1` process protocol:
//!
//! - the closed wire envelopes ([`wire`]) and their schema artifact
//!   `contracts/target-protocol.schema.v0.3.2.json` (the retired 0.3.1
//!   document is archived under `tests/fixtures/target-protocol/frozen-0.3.1/`);
//! - the direct, shell-free process transport with deadline, cancellation,
//!   and output-size limits ([`transport`]);
//! - scope grammar, protected canonical homes, and coverage checks
//!   ([`scopes`]);
//! - declared output plans verified against the observed project state,
//!   with mandatory dry-run planning before any apply ([`plan`]);
//! - the typed failure taxonomy mapped onto the registered `target.*`
//!   diagnostics ([`TargetFailure`], [`diagnostic`]).
//!
//! The only coupling to an adapter is this process protocol: core never
//! loads a library, ABI, or plugin, and a protocol mismatch is refused as
//! `unsupported` (exit 4/stdout) before any generation can start.

pub mod capability;
mod compiler_peer;
mod confinement;
#[cfg(test)]
mod conformance;
pub mod diagnostic;
pub mod discovery;
pub mod evidence;
#[cfg(test)]
#[path = "../../../../tests/fixtures/target-protocol/fake-adapter/fixture.rs"]
pub(crate) mod fake_adapter;
#[cfg(any(target_os = "macos", test))]
mod memory;
mod native_host;
mod native_schema;
pub mod plan;
pub(crate) mod runtime_bundle;
pub mod scan_evidence;
pub mod scopes;
pub mod selection;
pub mod transport;
mod verification_host;
pub mod version;
pub mod watch;
pub mod wire;

pub(crate) use native_host::{NativeSandbox, RuntimeHostProfile};
pub use verification_host::run_confined_ownership_verification;
pub use verification_host::run_confined_verification;

/// Whether the Linux adapter sandbox binary (`/usr/bin/bwrap`) is present on
/// this host. Returns `false` on non-Linux hosts.
#[doc(hidden)]
pub fn linux_bubblewrap_available() -> bool {
    confinement::bwrap_available()
}

use std::sync::atomic::AtomicBool;

use crate::adapter_package::budget::SessionBudget;
use crate::project_fs::Fs;
use transport::AdapterCommand;
use wire::{Operation, RequestEnvelope, ResponseEnvelope, ResponseInvalidity, ResponseStatus};

/// The negotiated, verified result of one `describe` handshake.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DescribeOutcome {
    /// The capabilities the adapter declared (identity, versions,
    /// operations, transports, scopes, and — on a 0.3.1 session — IR
    /// versions, named capability support states, and constraints).
    pub capabilities: wire::Capabilities,
    /// The digest over the canonical capability bytes: the evidence anchor
    /// every later operation binds to.
    pub capability_digest: String,
    /// The exact protocol version this session negotiated: the highest
    /// supported version the adapter declared, proven by a describe
    /// exchange at exactly that version.
    pub negotiated_version: &'static str,
}

/// One pending planned exchange, bound by a successful dry run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanBinding {
    /// The planning operation that produced the plan (`generate` dry-run
    /// or `plan-clean`).
    pub operation: Operation,
    /// The deterministic plan identifier.
    pub plan_id: String,
    /// The exact declared entries, in canonical order.
    pub entries: Vec<wire::WriteEntry>,
    /// Private authorization context; never projected into diagnostics.
    context: String,
    before: plan::Snapshot,
}

/// The caller's request for one adapter operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallRequest<'a> {
    pub operation: Operation,
    pub target: Option<&'a str>,
    pub profile: Option<&'a str>,
    /// The resolved profile snapshot the operation binds to (issue #29).
    /// Only a session negotiated at protocol 0.3.1 accepts it; on older
    /// sessions the caller is refused instead of silently dropping the
    /// resolution, so an adapter always receives negotiated capabilities
    /// or nothing.
    pub profile_resolution: Option<&'a wire::ProfileResolution>,
    pub ir_path: Option<&'a str>,
    /// Required (as a boolean) for `generate`, refused elsewhere.
    pub dry_run: Option<bool>,
    /// Required for apply operations; must equal the bound plan identity.
    pub plan_id: Option<&'a str>,
    /// The read-only native gate planning input; required for
    /// `plan-native`, refused elsewhere (issue #48). The borrowed value
    /// is serialized into the envelope; ownership stays with the caller.
    pub native_request: Option<&'a wire::NativeRequest>,
    pub lint_request: Option<&'a wire::LintRequest>,
}

/// One completed, verified adapter operation.
#[derive(Clone, Debug, PartialEq)]
pub struct CallOutcome {
    /// The validated response envelope.
    pub response: ResponseEnvelope,
    /// The plan identifier the exchange bound (planning and apply).
    pub plan_id: Option<String>,
    /// The deterministic confinement evidence of the exchange (issue
    /// #89): granted budget, described scopes, effective scopes, and
    /// the honest per-dimension enforcement record.
    pub confinement: evidence::ConfinementEvidence,
}

/// The closed failure taxonomy of the target protocol client.
///
/// Every variant maps onto one registered rule via [`diagnostic`]; the
/// status — and therefore the exit class — is owned by the mapping, never
/// by severity or category.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TargetFailure {
    /// The version registry publishes no protocol; nothing can run.
    ProtocolUnpublished,
    /// The embedded registry itself is invalid (developer fault).
    RegistryInvalid,
    /// The request could not be assembled.
    RequestInvalid { detail: &'static str },
    /// An operation ran without a successful handshake for this adapter.
    HandshakeRequired { operation: Operation },
    /// The adapter speaks a different protocol line or version.
    ProtocolMismatch { detail: wire::ProtocolMismatch },
    /// The adapter does not offer the requested operation/target/profile.
    CapabilityUnsupported { detail: &'static str },
    /// The adapter did not declare the core IR contract version, so no
    /// IR-carrying operation may be sent to it (issue #28).
    IrUnsupported,
    /// A declared scope violates grammar, protection, or verifiability.
    ScopeViolation {
        path: Option<String>,
        detail: &'static str,
    },
    /// A plan path touches a canonical home adapters may never write.
    ProtectedPath { path: String, home: &'static str },
    /// A dry-run exchange changed the project.
    DryRunMutation { path: Option<String> },
    /// Observed project state disagrees with the declared plan.
    PlanMismatch {
        path: Option<String>,
        detail: &'static str,
    },
    /// The adapter reported an operation error in a well-formed envelope.
    OperationFailed {
        class: wire::ErrorClass,
        code: String,
        partial: bool,
        context: Vec<diagnostic::ScanContext>,
    },
    /// The response is malformed (unparseable or semantically invalid).
    ResponseInvalid { detail: ResponseInvalidity },
    /// The process could not be started or the request not delivered.
    TransportFailed { detail: &'static str },
    /// The deadline elapsed; the child was killed.
    Timeout,
    /// The child exited abnormally without a usable error envelope.
    Crash { detail: String },
    /// A response stream exceeded its cap.
    OutputLimit { stream: transport::Stream },
    /// The caller cancelled the exchange.
    Cancelled,
    /// The adapter's described scopes exceed its manifest-enforced
    /// confinement budget (issue #89): refused before any sandbox.
    PermissionEscalated {
        /// The exceeded capability member (`capabilities.readScopes` or
        /// `capabilities.writeScopes`).
        member: &'static str,
        /// The adapter identity the session is bound to.
        adapter: String,
    },
    /// A confinement guarantee was violated or could not be honored
    /// (issue #89): fail-closed refusal mapped onto the registered
    /// `adapter.security-failure` rule.
    SecurityRefusal {
        /// The violated check (bounded token, e.g. `writes-outside-scopes`).
        check: &'static str,
        /// The bounded reason token (e.g. `publication-guard`).
        detail: &'static str,
    },
}

impl TargetFailure {
    #[doc(hidden)]
    pub fn plan_mismatch(path: Option<String>, detail: &'static str) -> Self {
        Self::PlanMismatch { path, detail }
    }

    pub(crate) fn protected_path(path: &str, home: &'static str) -> Self {
        Self::ProtectedPath {
            path: path.to_owned(),
            home,
        }
    }

    pub(crate) fn scope_violation(path: Option<String>, detail: &'static str) -> Self {
        Self::ScopeViolation { path, detail }
    }

    /// A non-zero exit with an unparseable or malformed envelope is a
    /// crash; a zero exit with one is a malformed response.
    fn crash_or_invalid(exit_code: i32, invalid: ResponseInvalidity) -> Self {
        if exit_code != 0 {
            Self::Crash {
                detail: format!("exit-{exit_code}"),
            }
        } else {
            Self::ResponseInvalid { detail: invalid }
        }
    }

    /// The registered rule id and status this failure projects.
    pub fn rule(&self) -> (&'static str, crate::result::Status) {
        diagnostic::rule_for(self)
    }
}

/// The target protocol client: one instance drives one adapter executable.
///
/// The handshake is explicit and mandatory before any operation:
/// [`Self::describe`] negotiates the exact protocol version, validates the
/// declared scopes, and caches the capability verdict. Apply operations
/// additionally require a prior successful planning exchange whose plan
/// identifier the caller echoes.
pub struct TargetClient {
    limits: transport::TransportLimits,
    described: Option<(AdapterCommand, DescribeOutcome)>,
    binding: Option<PlanBinding>,
    /// The execution confinement budget (issue #89). The default is the
    /// strict implicit budget; `scan_service`/`catalog` set it from the
    /// resolved manifest after the trust/consistency gates.
    budget: SessionBudget,
    /// Watch opts into resource controls on every exchange (including
    /// macOS' honestly degraded sampled supervisor, not a hard cap).
    bounded_read_only: bool,
    scan_exclusions: Vec<String>,
    launch_pin: Option<LaunchPin>,
}

#[derive(Clone)]
pub(crate) struct LaunchPin {
    pub program_digest: String,
    pub entry_digest: String,
}

impl Default for TargetClient {
    fn default() -> Self {
        Self::new(transport::TransportLimits::default())
    }
}

impl TargetClient {
    /// Build one client with explicit transport limits.
    /// Watch requires both admitted resource controls and process
    /// containment. This is availability, not successful execution or
    /// a claim that macOS sampling is a hard memory allocation ceiling.
    #[doc(hidden)]
    pub fn bounded_read_only_available() -> bool {
        let report = confinement::ConfinementReport::compute(
            confinement::SandboxPolicy::strict().with_bounded_resources(true),
        );
        report.memory_limit().is_some() && report.process_limit().is_some()
    }

    pub fn new(limits: transport::TransportLimits) -> Self {
        Self {
            limits,
            described: None,
            binding: None,
            budget: SessionBudget::strict_implicit(),
            bounded_read_only: false,
            scan_exclusions: Vec::new(),
            launch_pin: None,
        }
    }

    pub(crate) fn set_scan_exclusions(&mut self, exclusions: Vec<String>) {
        self.scan_exclusions = exclusions;
    }

    pub(crate) fn set_launch_pin(&mut self, pin: LaunchPin) {
        self.launch_pin = Some(pin);
    }

    #[doc(hidden)]
    pub fn require_bounded_read_only(&mut self) {
        self.bounded_read_only = true;
    }

    /// Set the session's confinement budget (issue #89). Called after
    /// the package gates have resolved the verified manifest; the
    /// budget is the enforcement ceiling of every later exchange.
    pub fn set_budget(&mut self, budget: SessionBudget) {
        self.budget = budget;
    }

    /// The session's confinement budget.
    pub fn budget(&self) -> &SessionBudget {
        &self.budget
    }

    /// The cached handshake outcome, if any.
    pub fn describe_outcome(&self) -> Option<&DescribeOutcome> {
        self.described.as_ref().map(|(_, outcome)| outcome)
    }

    /// The pending plan binding, if any.
    pub fn plan_binding(&self) -> Option<&PlanBinding> {
        self.binding.as_ref()
    }

    /// Run the `describe` handshake: negotiate the exact protocol version,
    /// validate the declared scopes, and cache the capability verdict.
    /// The handshake always travels over stdin; the file transport applies
    /// only to later operations when the adapter declared no stdin support.
    pub fn describe(
        &mut self,
        command: &AdapterCommand,
        cwd: &std::path::Path,
    ) -> Result<&DescribeOutcome, TargetFailure> {
        self.describe_with_cancel(command, cwd, None)
    }

    /// [`Self::describe`] with an explicit caller cancel flag.
    pub fn describe_with_cancel(
        &mut self,
        command: &AdapterCommand,
        cwd: &std::path::Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<&DescribeOutcome, TargetFailure> {
        // Every public refresh path revokes authority before any fallible work,
        // including an already-cancelled attempt and command/setup failures.
        self.described = None;
        self.binding = None;
        // Probe at the base wire version every v1-line adapter accepts,
        // then upgrade only to a version the adapter explicitly declared.
        // A session therefore always runs on a version both sides named.
        let probe = usable_protocol_versions()?[0];
        let (capabilities, digest) = self.run_describe(command, cwd, cancel, probe)?;
        let negotiated = wire::negotiated(&capabilities);
        let (capabilities, digest) = if negotiated != probe {
            let (upgraded, digest) = self.run_describe(command, cwd, cancel, negotiated)?;
            if wire::negotiated(&upgraded) != negotiated {
                return Err(TargetFailure::ProtocolMismatch {
                    detail: wire::ProtocolMismatch::Negotiation,
                });
            }
            (upgraded, digest)
        } else {
            (capabilities, digest)
        };
        let outcome = DescribeOutcome {
            capability_digest: digest,
            capabilities,
            negotiated_version: negotiated,
        };
        self.described = Some((command.clone(), outcome));
        Ok(&self.described.as_ref().expect("just stored").1)
    }

    /// Run one bounded `describe` exchange at exactly `session_version`
    /// and validate the response against the closed #27 contract plus the
    /// #28 extension rules. Safe discovery: no IR path, no write
    /// operation, read-only confined private view.
    fn run_describe(
        &mut self,
        command: &AdapterCommand,
        cwd: &std::path::Path,
        cancel: Option<&AtomicBool>,
        session_version: &'static str,
    ) -> Result<(wire::Capabilities, String), TargetFailure> {
        let mut envelope = base_envelope(
            Operation::Describe,
            session_version.to_owned(),
            self.wire_limits(),
        );
        envelope.request_id = wire::request_id(&envelope);
        let serialized = serialize(&envelope)?;
        let sandbox = confinement::Sandbox::new(
            cwd,
            &[],
            &[],
            false,
            confinement::SandboxPolicy::strict().with_bounded_resources(self.bounded_read_only),
        )?
        .with_launch_pin(self.launch_pin.clone());
        // Safe discovery discloses nothing but the request bytes: the
        // handshake runs with empty scopes and an empty environment
        // regardless of the session budget (issue #89).
        let exchange = sandbox.run(command, &serialized, &self.limits, false, cancel, &[]);
        let response = self.interpret(
            exchange,
            &envelope,
            sandbox.compiler_runtime().as_ref(),
            None,
        )?;
        let invalid = |detail| Err(TargetFailure::ResponseInvalid { detail });
        if response.writes.is_some() {
            return invalid(ResponseInvalidity::UnexpectedMember);
        }
        if response.result.is_some() || response.progress.is_some() {
            return invalid(ResponseInvalidity::UnexpectedMember);
        }
        let Some(capabilities) = response.capabilities.clone() else {
            return invalid(ResponseInvalidity::Shape);
        };
        if response.evidence.adapter != capabilities.adapter {
            return invalid(ResponseInvalidity::Evidence);
        }
        if !capabilities.operations.contains(&Operation::Describe) {
            return Err(TargetFailure::CapabilityUnsupported { detail: "describe" });
        }
        if !capabilities
            .protocol_versions
            .iter()
            .any(|v| v == session_version)
        {
            return Err(TargetFailure::ProtocolMismatch {
                detail: wire::ProtocolMismatch::Negotiation,
            });
        }
        if capabilities.transports.is_empty() {
            return invalid(ResponseInvalidity::Shape);
        }
        self.validate_scopes(&capabilities.read_scopes, true, session_version)?;
        self.validate_scopes(&capabilities.write_scopes, false, session_version)?;
        if !scopes::is_token(&capabilities.adapter.id)
            || !wire::is_sha256_digest(&capabilities.adapter.digest)
        {
            return invalid(ResponseInvalidity::Evidence);
        }
        let digest = format!(
            "sha256:{}",
            plan::sha256_hex(&canonical_bytes(&capabilities))
        );
        Ok((capabilities, digest))
    }

    /// Run one adapter operation end to end: request validation against the
    /// cached capabilities, bounded transport, envelope interpretation, and
    /// — for write-carrying operations — plan verification against the
    /// observed project state.
    pub fn call(
        &mut self,
        command: &AdapterCommand,
        request: CallRequest<'_>,
        cwd: &std::path::Path,
        _fs: &Fs,
        cancel: Option<&AtomicBool>,
    ) -> Result<CallOutcome, TargetFailure> {
        self.call_selected(command, request, cwd, cancel, None)
    }

    /// Read-only partition exchange; legacy sessions are refused before
    /// selection bytes are serialized or any process is launched.
    #[doc(hidden)]
    pub fn call_watch(
        &mut self,
        command: &AdapterCommand,
        request: CallRequest<'_>,
        cwd: &std::path::Path,
        cancel: Option<&AtomicBool>,
        selection: &watch::WatchSelection,
    ) -> Result<CallOutcome, TargetFailure> {
        self.call_selected(command, request, cwd, cancel, Some(selection))
    }

    fn call_selected(
        &mut self,
        command: &AdapterCommand,
        request: CallRequest<'_>,
        cwd: &std::path::Path,
        cancel: Option<&AtomicBool>,
        selection: Option<&watch::WatchSelection>,
    ) -> Result<CallOutcome, TargetFailure> {
        let applying = request.operation == Operation::Clean
            || (request.operation == Operation::Generate && request.dry_run == Some(false));
        let planning = request.operation == Operation::PlanClean
            || (request.operation == Operation::Generate && request.dry_run == Some(true));
        // Every apply attempt consumes authority before any fallible work.
        // An uncertain/partial operation must be replanned, never replayed.
        let pending = if applying { self.binding.take() } else { None };
        if planning {
            self.binding = None;
        }
        let Some((described_command, described)) = self.described.as_ref() else {
            return Err(TargetFailure::HandshakeRequired {
                operation: request.operation,
            });
        };
        if described_command != command {
            return Err(TargetFailure::HandshakeRequired {
                operation: request.operation,
            });
        }
        let capabilities = described.capabilities.clone();
        if selection.is_some()
            && (!version::supports_watch(described.negotiated_version)
                || !capabilities.watch.as_ref().is_some_and(|s| s.selection))
        {
            return Err(TargetFailure::CapabilityUnsupported {
                detail: "watch-selection",
            });
        }
        if let Some(selection) = selection {
            if !selection.valid() {
                return Err(TargetFailure::RequestInvalid {
                    detail: "watch-selection",
                });
            }
            if !capabilities.watch.as_ref().is_some_and(|support| {
                support
                    .model_versions
                    .contains(&selection.pins.model_version)
            }) || !capabilities
                .ir_versions
                .contains(&selection.pins.ir_version)
            {
                return Err(TargetFailure::IrUnsupported);
            }
        }
        // Issue #89: the manifest-enforced budget is the ceiling. The
        // described scopes pass through the budget check before any
        // sandbox exists; exceeding scopes refuse as
        // `adapter.permission-escalated` (denied) unless the session
        // carries an explicit escalation policy.
        let (read_claim, write_claim) = if let Some(lint) = request.lint_request {
            if lint.files.iter().any(|path| {
                !capabilities
                    .read_scopes
                    .iter()
                    .any(|scope| scopes::read_scope_covers(scope, path))
            }) {
                return Err(TargetFailure::RequestInvalid {
                    detail: "lint-read-scope",
                });
            }
            (lint.files.clone(), Vec::new())
        } else if request.operation == Operation::Scan
            && described.negotiated_version == version::SOURCE_PATH_VERSION
        {
            // Generator output scopes grant no file access during an observed scan.
            (capabilities.read_scopes.clone(), Vec::new())
        } else {
            (
                capabilities.read_scopes.clone(),
                capabilities.write_scopes.clone(),
            )
        };
        let effective = self
            .budget
            .check_scopes(&read_claim, &write_claim)
            .map_err(|escalation| TargetFailure::PermissionEscalated {
                member: escalation.member(),
                adapter: capabilities.adapter.id.clone(),
            })?;
        // Refuse undeclared IR support before disclosing project IR.
        if request.operation.requires_ir()
            && !capabilities.ir_versions.iter().any(|declared| {
                declared
                    == selection.map_or(crate::ir::version::VERSION, |s| s.pins.ir_version.as_str())
            })
        {
            return Err(TargetFailure::IrUnsupported);
        }
        // A resolved profile (issue #29) is bound to 0.3.1 sessions only:
        // an older session refuses the caller rather than silently
        // dropping the resolution.
        if request.profile_resolution.is_some()
            && !version::is_supported_version(described.negotiated_version)
        {
            return Err(TargetFailure::CapabilityUnsupported {
                detail: "profile-resolution",
            });
        }
        self.validate_call_request(&request, &capabilities, &effective.read)?;
        if applying && pending.is_none() {
            return Err(TargetFailure::RequestInvalid { detail: "plan-id" });
        }
        // Observe the execution root ourselves; an unrelated caller Fs can
        // never supply authorization evidence for the child cwd.
        let root = std::fs::canonicalize(cwd).map_err(|_| TargetFailure::RequestInvalid {
            detail: "project-root",
        })?;
        let fs = Fs::open(&root).map_err(|_| TargetFailure::RequestInvalid {
            detail: "project-root",
        })?;
        // The budget-checked (effective) scopes — not the raw describe
        // claim — drive every snapshot and the sandbox view (issue #89).
        let scan = request.operation == Operation::Scan;
        let exclusions = if scan {
            self.scan_exclusions.as_slice()
        } else {
            &[]
        };
        let read_inputs = || {
            plan::snapshot_read_view(&fs, &effective.read, exclusions).map_err(|error| {
                if let plan::SnapshotRejection::FileSize { path, found, limit } = error {
                    if scan {
                        return TargetFailure::OperationFailed {
                            class: wire::ErrorClass::Invalid,
                            partial: false,
                            code: "outcome-failed-scan-source-budget".into(),
                            context: vec![
                                diagnostic::ScanContext::File {
                                    reason: "scan-source-budget",
                                    path,
                                    line: 0,
                                    range: None,
                                },
                                diagnostic::ScanContext::Bytes { found, limit },
                            ],
                        };
                    }
                    return TargetFailure::scope_violation(None, "scope-limit");
                }
                snapshot_rejection(error)
            })
        };
        let inputs = read_inputs()?;
        if request
            .ir_path
            .is_some_and(|path| inputs.get(path).is_none_or(|value| value == "directory"))
        {
            return Err(TargetFailure::RequestInvalid { detail: "ir-input" });
        }
        if let Some(selection) = selection {
            let ir = request.ir_path.ok_or(TargetFailure::RequestInvalid {
                detail: "watch-ir-pin",
            })?;
            let (dir, name) = ir.rsplit_once('/').unwrap_or(("", ir));
            let bytes = fs
                .read_file_opt(dir, name, version::MAX_FILE_BYTES)
                .map_err(|_| TargetFailure::RequestInvalid {
                    detail: "watch-ir-pin",
                })?
                .ok_or(TargetFailure::RequestInvalid {
                    detail: "watch-ir-pin",
                })?;
            if !selection.pins.matches_ir(&bytes) {
                return Err(TargetFailure::RequestInvalid {
                    detail: "watch-ir-pin",
                });
            }
        }
        let context = plan::sha256_hex(&canonical_bytes(&(
            &root,
            request.target,
            request.profile,
            request
                .profile_resolution
                .map(|resolution| resolution.digest.as_str()),
            request.ir_path,
            &inputs,
            &described.capability_digest,
        )));
        let before = snapshot_scopes(&fs, &effective.write)?;
        if applying {
            let binding = pending
                .as_ref()
                .ok_or(TargetFailure::RequestInvalid { detail: "plan-id" })?;
            let expected_operation = if request.operation == Operation::Clean {
                Operation::PlanClean
            } else {
                Operation::Generate
            };
            if binding.plan_id != request.plan_id.unwrap_or("")
                || binding.operation != expected_operation
                || binding.context != context
            {
                return Err(TargetFailure::plan_mismatch(None, "plan-context"));
            }
            if binding.before != before {
                return Err(TargetFailure::plan_mismatch(None, "before-drift"));
            }
            plan::validate_preconditions(&binding.entries, &before)?;
        }
        let protocol_version = described.negotiated_version.to_owned();
        let dry_run = match request.operation {
            Operation::Generate => request.dry_run,
            _ => None,
        };
        let plan_request = if request.operation.is_destructive_apply()
            || (request.operation == Operation::Generate && request.dry_run == Some(false))
        {
            request.plan_id.map(str::to_owned)
        } else {
            None
        };
        let mut envelope = base_envelope(request.operation, protocol_version, self.wire_limits());
        envelope.ir_path = request.ir_path.map(str::to_owned);
        envelope.target = request.target.map(str::to_owned);
        envelope.profile = request.profile.map(str::to_owned);
        envelope.dry_run = dry_run;
        envelope.plan_id = plan_request;
        envelope.lint_request = request.lint_request.cloned();
        envelope.watch_request = selection.cloned();
        if let Some(native) = request.native_request {
            envelope.native_request = Some(native.clone());
        }
        if let Some(resolution) = request.profile_resolution {
            envelope.profile_digest = Some(resolution.digest.clone());
            envelope.profile_capabilities = Some(resolution.capabilities.clone());
        }
        envelope.request_id = format!(
            "req-{}",
            plan::sha256_hex(&canonical_bytes(&(
                wire::request_id(&envelope),
                &context,
                &before,
            )))
        );
        let serialized = serialize(&envelope)?;
        let use_file = !capabilities.transports.contains(&wire::Transport::Stdin);

        let sandbox = confinement::Sandbox::from_read_view(
            &root,
            &inputs,
            &effective.write,
            applying,
            confinement::SandboxPolicy::from_budget(&self.budget)
                .with_bounded_resources(self.bounded_read_only),
        )?
        .with_launch_pin(self.launch_pin.clone());
        let stage_fs = Fs::open(&sandbox.project).map_err(|_| TargetFailure::TransportFailed {
            detail: "sandbox-view",
        })?;
        let stage_before = plan::snapshot_all(&stage_fs).map_err(snapshot_rejection)?;
        // The granted environment pairs resolve at spawn time from the
        // session budget; values enter only the child environment block
        // and are never logged, persisted, or echoed (issue #89).
        let granted_env = self.budget.resolve_environment();
        let exchange = sandbox.run(
            command,
            &serialized,
            &self.limits,
            use_file,
            cancel,
            &granted_env,
        );
        let response = self.interpret(
            exchange,
            &envelope,
            sandbox.compiler_runtime().as_ref(),
            Some((&inputs, &stage_fs)),
        )?;
        self.validate_response_payload(&request, &response, &capabilities)?;
        if response.evidence.watch_digest != selection.map(watch::WatchSelection::digest) {
            return Err(TargetFailure::ResponseInvalid {
                detail: ResponseInvalidity::Evidence,
            });
        }
        let writes = response.writes.clone().unwrap_or_default();

        let mut outcome_plan_id = None;
        let mut write_audit = None;
        let declared_writes = writes.len();
        if request.operation.declares_writes() {
            let after = plan::snapshot_all(&stage_fs).map_err(snapshot_rejection)?;
            // Issue #89 write-plan versus actual audit: every staged
            // change is compared against the effective write scopes;
            // the passing case is an empty `outsideScopes` list.
            let changed = plan::changed_paths(&stage_before, &after);
            let outside_scopes: Vec<String> = changed
                .iter()
                .filter(|path| !plan::covered_by(path, &effective.write))
                .cloned()
                .collect();
            let is_planning = request.operation == Operation::PlanClean
                || (request.operation == Operation::Generate && request.dry_run == Some(true));
            if is_planning {
                if let Some(path) = changed.first() {
                    return Err(TargetFailure::DryRunMutation {
                        path: Some(path.clone()),
                    });
                }
                plan::validate_preconditions(&writes, &before)?;
                if request.operation == Operation::PlanClean
                    && writes
                        .iter()
                        .any(|entry| entry.action != wire::WriteAction::Delete)
                {
                    return Err(TargetFailure::plan_mismatch(None, "clean-action"));
                }
                let identity = format!(
                    "plan-{}",
                    plan::sha256_hex(&canonical_bytes(&(
                        request.operation,
                        &context,
                        &before,
                        &writes,
                    )))
                );
                self.binding = Some(PlanBinding {
                    operation: request.operation,
                    plan_id: identity.clone(),
                    entries: writes,
                    context,
                    before,
                });
                outcome_plan_id = Some(identity);
            } else {
                let Some(binding) = pending else {
                    return Err(TargetFailure::RequestInvalid { detail: "plan-id" });
                };
                if binding.plan_id != envelope.plan_id.as_deref().unwrap_or("") {
                    return Err(TargetFailure::plan_mismatch(None, "plan-id"));
                }
                if response.evidence.plan_id.as_deref() != Some(binding.plan_id.as_str()) {
                    return Err(TargetFailure::plan_mismatch(None, "plan-id"));
                }
                if !plan::plans_equal(&binding.entries, &writes) {
                    return Err(TargetFailure::plan_mismatch(None, "plan-drift"));
                }
                // Issue #89: a staged change outside the effective write
                // scopes is a confinement violation — refuse before any
                // publication, never silently drop it. The security
                // classification fires before plan verification (fix
                // round 2, C-F3) so an out-of-scope staged change is
                // observed as `adapter.security-failure`; undeclared
                // changes still refuse as plan-mismatch below.
                if !outside_scopes.is_empty() {
                    return Err(TargetFailure::SecurityRefusal {
                        check: "writes-outside-scopes",
                        detail: "publication-guard",
                    });
                }
                plan::verify_applied(&stage_fs, &writes, &stage_before, &after)?;
                // Validate every response and staged byte before publishing.
                // Re-check real inputs/output pre-state after the child exits.
                if read_inputs()? != inputs || snapshot_scopes(&fs, &effective.write)? != before {
                    return Err(TargetFailure::plan_mismatch(None, "before-drift"));
                }
                if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
                    return Err(TargetFailure::Cancelled);
                }
                sandbox.publish(&root, &writes, &before)?;
                outcome_plan_id = Some(binding.plan_id);
            }
            write_audit = Some(evidence::WriteAuditEvidence::new(
                declared_writes,
                changed,
                outside_scopes,
            ));
        }
        Ok(CallOutcome {
            response,
            plan_id: outcome_plan_id,
            confinement: evidence::ConfinementEvidence::build(
                &self.budget,
                &capabilities.read_scopes,
                &capabilities.write_scopes,
                &effective.read,
                &effective.write,
                write_audit,
                sandbox.combined_report(),
            ),
        })
    }

    /// Map one transport exchange onto a validated response envelope.
    fn interpret(
        &self,
        exchange: Result<transport::TransportSuccess, TargetFailure>,
        request: &RequestEnvelope,
        runtime: Option<&wire::CompilerRuntime>,
        snapshot: Option<(&plan::Snapshot, &Fs)>,
    ) -> Result<ResponseEnvelope, TargetFailure> {
        let success = exchange?;
        // The envelope is the protocol: unparseable output is an
        // infrastructure refusal; a non-zero exit with a well-formed error
        // envelope stays an operation error, anything else is a crash.
        let response = match wire::decode_response(&success.stdout) {
            Ok(response) => response,
            Err(detail) => {
                return Err(TargetFailure::crash_or_invalid(success.exit_code, detail));
            }
        };
        let expected_runtime = if version::supports_compiler_runtime(&response.protocol_version) {
            runtime
        } else {
            None
        };
        if response.evidence.compiler_runtime.as_ref() != expected_runtime {
            return Err(TargetFailure::ResponseInvalid {
                detail: ResponseInvalidity::Evidence,
            });
        }
        if response.status == ResponseStatus::Ok && success.exit_code != 0 {
            return Err(TargetFailure::Crash {
                detail: format!("exit-{}", success.exit_code),
            });
        }
        match wire::validate_response_identity(
            &response,
            &request.protocol_version,
            &request.request_id,
            request.operation,
        ) {
            Ok(()) => {}
            Err(wire::ResponseRejection::Protocol(detail)) => {
                return Err(TargetFailure::ProtocolMismatch { detail });
            }
            Err(wire::ResponseRejection::Invalid(detail)) => {
                return Err(TargetFailure::ResponseInvalid { detail });
            }
        }
        // A well-formed error envelope is an operation failure for every
        // operation, describe included; the pairing is part of the shape.
        // decode_response already enforces nonempty strings and the schema's
        // Unicode character bounds. This check enforces only status pairing.
        let pairing_ok = matches!(
            (&response.status, &response.error),
            (ResponseStatus::Ok, None) | (ResponseStatus::Error, Some(_))
        );
        if !pairing_ok {
            return Err(TargetFailure::ResponseInvalid {
                detail: ResponseInvalidity::ErrorPairing,
            });
        }
        if let Some((_, described)) = self.described.as_ref() {
            if response.evidence.adapter != described.capabilities.adapter {
                return Err(TargetFailure::ResponseInvalid {
                    detail: ResponseInvalidity::Evidence,
                });
            }
        }
        if response.status == ResponseStatus::Error {
            let error = response.error.as_ref().expect("pairing checked");
            if response.capabilities.is_some()
                || response.result.is_some()
                || response.progress.is_some()
            {
                return Err(TargetFailure::ResponseInvalid {
                    detail: ResponseInvalidity::UnexpectedMember,
                });
            }
            if let Some(writes) = &response.writes {
                if !request.operation.declares_writes() || error.partial != Some(true) {
                    return Err(TargetFailure::ResponseInvalid {
                        detail: ResponseInvalidity::UnexpectedMember,
                    });
                }
                let scopes = self
                    .describe_outcome()
                    .map(|d| d.capabilities.write_scopes.as_slice())
                    .unwrap_or(&[]);
                wire::validate_writes(writes, scopes)?;
            }
            return Err(TargetFailure::OperationFailed {
                class: error.class,
                code: error.code.clone(),
                partial: error.partial.unwrap_or(false),
                context: diagnostic::scan_context(request.operation, error, snapshot),
            });
        }
        Ok(response)
    }

    /// Validate the caller's request against the cached capabilities and
    /// the closed per-operation member table.
    fn validate_call_request(
        &self,
        request: &CallRequest<'_>,
        capabilities: &wire::Capabilities,
        effective_read: &[String],
    ) -> Result<(), TargetFailure> {
        let invalid = |detail| Err(TargetFailure::RequestInvalid { detail });
        if (request.operation == Operation::Lint) != request.lint_request.is_some() {
            return invalid("lint-request");
        }
        if request.operation == Operation::Describe {
            // `describe` travels through `TargetClient::describe` only.
            return invalid("operation");
        }
        if !capabilities.operations.contains(&request.operation) {
            return Err(TargetFailure::CapabilityUnsupported {
                detail: "operation",
            });
        }
        if request.operation.requires_ir() && request.ir_path.is_none() {
            return invalid("ir-path");
        }
        if request.operation == Operation::Generate && request.dry_run.is_none() {
            return invalid("dry-run");
        }
        if request.operation != Operation::Generate && request.dry_run.is_some() {
            return invalid("dry-run");
        }
        if request.operation == Operation::PlanNative {
            // Read-only planning: no plan echo, no target/profile binding
            // requirements beyond the shared grammar. The native_request
            // member pairing is validated by the wire decoder.
            if request.plan_id.is_some() {
                return invalid("plan-id");
            }
            if request.native_request.is_none() {
                return invalid("native-request");
            }
        }
        let apply = request.operation.is_destructive_apply()
            || (request.operation == Operation::Generate && request.dry_run == Some(false));
        if apply != request.plan_id.is_some() {
            // Apply exchanges must echo a plan; planning exchanges must not.
            return invalid("plan-id");
        }
        if request.plan_id.is_some_and(|id| !wire::is_plan_id(id)) {
            return invalid("plan-id");
        }
        if request.operation == Operation::Generate && request.target.is_none() {
            return invalid("target");
        }
        if request.operation == Operation::Bind {
            if request.target.is_none() {
                return invalid("target");
            }
            if request.profile.is_none() {
                return invalid("profile");
            }
        }
        if let Some(target) = request.target {
            if !scopes::is_token(target) {
                return invalid("grammar");
            }
            if !capabilities.targets.is_empty()
                && !capabilities.targets.iter().any(|offered| offered == target)
            {
                return Err(TargetFailure::CapabilityUnsupported { detail: "target" });
            }
        }
        if let Some(profile) = request.profile {
            if !scopes::is_token(profile) {
                return invalid("grammar");
            }
            if !capabilities.profiles.is_empty()
                && !capabilities
                    .profiles
                    .iter()
                    .any(|offered| offered == profile)
            {
                return Err(TargetFailure::CapabilityUnsupported { detail: "profile" });
            }
        } else if request.profile_resolution.is_some() {
            return invalid("profile");
        }
        if let Some(ir_path) = request.ir_path {
            if !scopes::is_logical_path(ir_path) {
                return invalid("grammar");
            }
            if !plan::covered_by(ir_path, effective_read) {
                return Err(TargetFailure::scope_violation(
                    Some(ir_path.to_owned()),
                    "ir-uncovered",
                ));
            }
        }
        Ok(())
    }

    /// Validate the grammar and protection rules of one declared scope list.
    fn validate_scopes(
        &self,
        scope_list: &[String],
        read: bool,
        protocol: &str,
    ) -> Result<(), TargetFailure> {
        if scope_list.len() > version::MAX_SCOPES {
            return Err(TargetFailure::scope_violation(None, "scope-limit"));
        }
        for scope in scope_list {
            let valid = if read && protocol == version::SOURCE_PATH_VERSION {
                scopes::is_read_scope(scope)
            } else {
                scopes::is_scope(scope)
            };
            if !valid {
                return Err(TargetFailure::scope_violation(
                    Some(scope.clone()),
                    "grammar",
                ));
            }
            if !read && scopes::scope_touches_protected_home(scope).is_some() {
                return Err(TargetFailure::scope_violation(
                    Some(scope.clone()),
                    "protected",
                ));
            }
        }
        Ok(())
    }

    /// Validate the operation-specific payload members of a response.
    fn validate_response_payload(
        &self,
        request: &CallRequest<'_>,
        response: &ResponseEnvelope,
        capabilities: &wire::Capabilities,
    ) -> Result<(), TargetFailure> {
        let invalid = |detail| Err(TargetFailure::ResponseInvalid { detail });
        if response.capabilities.is_some() {
            return invalid(ResponseInvalidity::UnexpectedMember);
        }
        if (request.operation == Operation::Clean
            || (request.operation == Operation::Generate && request.dry_run == Some(false)))
            && response.evidence.plan_id.as_deref() != request.plan_id
        {
            return Err(TargetFailure::plan_mismatch(None, "plan-id"));
        }
        // Progress is legal only from an adapter that declared it.
        if response.progress.is_some() && !capabilities.progress {
            return invalid(ResponseInvalidity::UnexpectedMember);
        }
        if let Some(result) = response.result.as_ref() {
            if result.lint_evidence.is_some() && request.operation != Operation::Lint {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            if result.entries.is_some() && request.operation != Operation::Scan {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            if result.bindings.is_some() && request.operation != Operation::Bind {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            if result.ok.is_some()
                && !matches!(request.operation, Operation::Validate | Operation::Verify)
            {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            if result.findings.is_some()
                && !matches!(request.operation, Operation::Validate | Operation::Verify)
            {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            if result.truncated.is_some() && request.operation != Operation::Scan {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            // Issue #48: the native_plan member is forbidden on every
            // operation but plan-native; a plan-native result missing it
            // falls through to the completeness check below.
            if result.native_plan.is_some() && !request.operation.carries_native_plan() {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
            if result.entries.is_some() && request.operation == Operation::PlanNative {
                return invalid(ResponseInvalidity::UnexpectedMember);
            }
        }
        let result = response.result.as_ref();
        let complete = match request.operation {
            Operation::Scan => result.is_some_and(|r| r.entries.is_some()),
            Operation::Bind => result.is_some_and(|r| r.bindings.is_some()),
            Operation::Validate | Operation::Verify => result.is_some_and(|r| r.ok.is_some()),
            Operation::PlanNative => result.is_some_and(|r| r.native_plan.is_some()),
            Operation::Lint => result.is_some_and(|r| r.lint_evidence.is_some()),
            _ => result.is_none(),
        };
        if !complete {
            return invalid(ResponseInvalidity::Shape);
        }
        if request.operation.declares_writes() {
            let Some(writes) = &response.writes else {
                return invalid(ResponseInvalidity::WritesMissing);
            };
            wire::validate_writes(writes, &capabilities.write_scopes)?;
        } else if response.writes.is_some() {
            return invalid(ResponseInvalidity::UnexpectedMember);
        }
        Ok(())
    }

    /// The wire projection of the client's transport limits.
    fn wire_limits(&self) -> wire::Limits {
        wire::Limits {
            timeout_ms: Some(self.limits.timeout_ms),
            max_output_bytes: Some(self.limits.max_output_bytes as u64),
        }
    }
}

/// The supported protocol versions the embedded registry currently
/// publishes, ascending. The describe probe uses the first; negotiation
/// may raise the session to any later entry. A registry that publishes
/// nothing is the #27 `ProtocolUnpublished` refusal; a published version
/// outside this core's decoder set is a registry/decoder drift refused
/// as the developer-fault `RegistryInvalid`.
fn usable_protocol_versions() -> Result<Vec<&'static str>, TargetFailure> {
    use crate::versioning::family::ProtocolContract;
    use crate::versioning::version::ContractVersion;
    let registry = crate::versioning::VersionRegistry::embedded()
        .map_err(|_| TargetFailure::RegistryInvalid)?;
    let usable: Vec<&'static str> = version::SUPPORTED_VERSIONS
        .iter()
        .copied()
        .filter(|spelling| {
            ContractVersion::<ProtocolContract>::parse_canonical(spelling).is_ok_and(|parsed| {
                registry
                    .protocol()
                    .record(&parsed)
                    .is_some_and(|record| record.state.is_usable())
            })
        })
        .collect();
    if usable.is_empty() {
        return Err(TargetFailure::ProtocolUnpublished);
    }
    Ok(usable)
}

/// The shared envelope prefix every request carries.
fn base_envelope(
    operation: Operation,
    protocol_version: String,
    limits: wire::Limits,
) -> RequestEnvelope {
    RequestEnvelope {
        protocol: version::PROTOCOL_TOKEN.to_owned(),
        protocol_version,
        operation,
        request_id: String::new(),
        project_root: ".".to_owned(),
        ir_path: None,
        target: None,
        profile: None,
        profile_digest: None,
        profile_capabilities: None,
        dry_run: None,
        limits: Some(limits),
        plan_id: None,
        native_request: None,

        lint_request: None,
        watch_request: None,
    }
}

/// Serialize one request to compact canonical JSON, bounded.
fn serialize(envelope: &RequestEnvelope) -> Result<Vec<u8>, TargetFailure> {
    wire::validate_request(envelope)?;
    let bytes = serde_json::to_vec(envelope).map_err(|_| TargetFailure::RequestInvalid {
        detail: "serialize",
    })?;
    if bytes.len() > version::MAX_REQUEST_BYTES {
        return Err(TargetFailure::RequestInvalid {
            detail: "request-size",
        });
    }
    Ok(bytes)
}

/// Canonical JSON bytes of any serializable capability payload.
fn canonical_bytes(value: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec(value).expect("capability payload serializes")
}

/// Map a scope-snapshot refusal onto its closed target failure. Snapshot
/// I/O during verification means the plan cannot be proven, so it fails
/// closed as a plan mismatch.
fn snapshot_rejection(rejection: plan::SnapshotRejection) -> TargetFailure {
    match rejection {
        plan::SnapshotRejection::Io => TargetFailure::plan_mismatch(None, "verification-io"),
        plan::SnapshotRejection::Scope { path, reason } => {
            TargetFailure::scope_violation(path, reason.detail())
        }
        other => TargetFailure::scope_violation(None, other.detail()),
    }
}

/// Snapshot every declared write scope, mapping refusals onto failures.
fn snapshot_scopes(fs: &Fs, write_scopes: &[String]) -> Result<plan::Snapshot, TargetFailure> {
    plan::snapshot_scopes(fs, write_scopes).map_err(snapshot_rejection)
}

fn transport_failure(error: transport::TransportFailure) -> TargetFailure {
    match error {
        transport::TransportFailure::Spawn => TargetFailure::TransportFailed { detail: "spawn" },
        transport::TransportFailure::CompilerExited => TargetFailure::TransportFailed {
            detail: "compiler-exited",
        },
        transport::TransportFailure::ResourceLimit => TargetFailure::TransportFailed {
            detail: "resident-memory-limit",
        },
        transport::TransportFailure::ResourceMonitorUnavailable => TargetFailure::TransportFailed {
            detail: "resident-monitor-unavailable",
        },
        transport::TransportFailure::RequestWrite => TargetFailure::TransportFailed {
            detail: "request-write",
        },
        transport::TransportFailure::Timeout => TargetFailure::Timeout,
        transport::TransportFailure::Cancelled => TargetFailure::Cancelled,
        transport::TransportFailure::OutputLimit { stream } => {
            TargetFailure::OutputLimit { stream }
        }
    }
}

/// Run a data-only external runtime in the same empty, read-only sandbox used
/// by target discovery. All project/rules inputs travel in the bounded request;
/// the runtime gets no ambient project filesystem or environment authority.
pub fn runtime_exchange(
    command: &transport::AdapterCommand,
    request: &[u8],
    root: &std::path::Path,
    limits: &transport::TransportLimits,
    package: Option<(
        &std::path::Path,
        &std::collections::BTreeMap<String, String>,
    )>,
) -> Result<transport::TransportSuccess, TargetFailure> {
    runtime_exchange_with_source(command, request, root, limits, package, None)
}

/// Stage a single immutable inspection input without exposing its project path.
pub(crate) fn runtime_exchange_with_source(
    command: &transport::AdapterCommand,
    request: &[u8],
    root: &std::path::Path,
    limits: &transport::TransportLimits,
    package: Option<(
        &std::path::Path,
        &std::collections::BTreeMap<String, String>,
    )>,
    source: Option<&[u8]>,
) -> Result<transport::TransportSuccess, TargetFailure> {
    let sandbox =
        confinement::Sandbox::new(root, &[], &[], false, confinement::SandboxPolicy::strict())?;
    if let Some(bytes) = source {
        if bytes.len() > version::INSPECTION_SOURCE_LIMIT {
            return Err(TargetFailure::TransportFailed {
                detail: "inspection-source-limit",
            });
        }
        // The sandbox owns this empty directory. Its process has read-only access.
        std::fs::write(sandbox.project_root().join(version::INSPECTION_FILE), bytes).map_err(
            |_| TargetFailure::TransportFailed {
                detail: "inspection-source-stage",
            },
        )?;
    }
    let staged;
    let command = if let Some((root, files)) = package {
        staged = sandbox.external_package(command, root, files)?;
        &staged
    } else {
        command
    };
    // This protocol never opts into a language-specific legacy bundle by header.
    sandbox.run_inner(command, request, limits, false, None, &[])
}
