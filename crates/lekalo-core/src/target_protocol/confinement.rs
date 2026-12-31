//! Private scoped project views and OS-enforced execution. The adapter
//! never receives write access to the real project. Only a verified plan
//! is published by core after the isolated process and all its children exit.

use super::{plan, scopes, transport, wire, TargetFailure};
use crate::project_fs::Fs;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
#[path = "confinement_windows.rs"]
mod windows;

/// Windows' hard job-memory cap, also macOS watch's sampled resident
/// kill threshold (degraded, not a hard cap). Never host-derived.
pub(super) const SANDBOX_MEMORY_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The bounded process/task count applied when the budget denies
/// children on Linux. `RLIMIT_NPROC` counts tasks (threads included),
/// so the bound must admit a runtime's own thread pool while still
/// capping fork bombs. It is applied only where it bounds the sandbox
/// namespace itself (kernel ≥ 5.14, see
/// [`PER_USERNS_NPROC_KERNEL`]); it is an honest bound, not a fork
/// primitive.
pub(super) const SANDBOX_TASK_BOUND: u64 = 64;

/// The Linux address-space bound (`RLIMIT_AS`) applied through the
/// prlimit wrapper inside the sandbox namespace. Unlike the Windows
/// job commit-charge cap this counts *reservations*: a V8 runtime
/// reserves multi-GiB virtual cages while committing far less, so the
/// honest bound must cover the reservation, not the commit charge. It
/// is a real cap on runaway mappings — enforcement is recorded
/// `Degraded`, never claimed equivalent to the Windows memory job.
pub(super) const SANDBOX_ADDRESS_SPACE_LIMIT_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// The read-only execution lane one host can actually build. This is
/// the hermetic model the platform probes resolve into; the watch
/// target admission (`TargetClient::bounded_read_only_available`)
/// requires both a memory and a process bound before any adapter runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReadOnlyLane {
    /// Windows job object: commit-charge memory cap and an
    /// active-process cap of one when children are denied.
    WindowsJob,
    /// Linux bubblewrap namespace with the prlimit wrapper: an
    /// address-space cap plus the per-user-namespace task bound
    /// (kernel ≥ 5.14). Resource enforcement is honestly `Degraded`.
    LinuxNamespace,
    /// macOS seatbelt denies fork; the host samples owned-process RSS
    /// and kills at the resident threshold. Sampling can overshoot:
    /// resource evidence is degraded, never a hard allocation ceiling.
    MacOsSupervised,
    /// No bounded lane exists (unknown platform, or Linux without
    /// bubblewrap/prlimit/kernel support).
    Unavailable,
}

/// Resolve the lane from platform facts. Pure and testable on any
/// development platform; the callers feed it their `cfg!`/host probes.
pub(super) fn read_only_lane(
    windows: bool,
    linux: bool,
    macos: bool,
    bwrap: bool,
    prlimit: bool,
) -> ReadOnlyLane {
    if windows {
        ReadOnlyLane::WindowsJob
    } else if linux {
        if bwrap && prlimit {
            ReadOnlyLane::LinuxNamespace
        } else {
            ReadOnlyLane::Unavailable
        }
    } else if macos {
        ReadOnlyLane::MacOsSupervised
    } else {
        ReadOnlyLane::Unavailable
    }
}

/// The lane's honest memory bound (`None` when the platform has no
/// primitive and execution must refuse).
pub(super) fn lane_memory_bound(lane: ReadOnlyLane) -> Option<u64> {
    match lane {
        ReadOnlyLane::WindowsJob => Some(SANDBOX_MEMORY_LIMIT_BYTES),
        ReadOnlyLane::LinuxNamespace => Some(SANDBOX_ADDRESS_SPACE_LIMIT_BYTES),
        ReadOnlyLane::MacOsSupervised => Some(SANDBOX_MEMORY_LIMIT_BYTES),
        ReadOnlyLane::Unavailable => None,
    }
}

/// The lane's honest process/task bound (`None` when children are
/// merely unenforced rather than bounded).
pub(super) fn lane_process_bound(lane: ReadOnlyLane, children_denied: bool) -> Option<u64> {
    if !children_denied {
        return None;
    }
    match lane {
        ReadOnlyLane::WindowsJob => Some(1),
        ReadOnlyLane::LinuxNamespace => Some(SANDBOX_TASK_BOUND),
        ReadOnlyLane::MacOsSupervised => Some(1),
        ReadOnlyLane::Unavailable => None,
    }
}

#[cfg(target_os = "linux")]
const BWRAP_PROGRAM: &str = "/usr/bin/bwrap";

/// Whether the Linux bubblewrap sandbox binary exists (the namespace
/// the prlimit bounds apply inside).
#[cfg(target_os = "linux")]
pub(super) fn bwrap_available() -> bool {
    Path::new(BWRAP_PROGRAM).is_file()
}

#[cfg(not(target_os = "linux"))]
pub(super) fn bwrap_available() -> bool {
    false
}

/// The per-session sandbox policy the budget projects onto the OS
/// primitives (issue #89).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SandboxPolicy {
    /// Production native jobs share a bounded commit/process budget.
    /// This is an internal host policy, never an adapter-supplied flag.
    pub native_execution: bool,
    /// Watch's opt-in resource controls (Linux address space / macOS
    /// sampled RSS); predecessor command policies remain unchanged.
    pub bounded_resources: bool,
    /// `processes.children: denied` — children are refused where the
    /// platform has a primitive and bounded/honestly reported where it
    /// does not. Children that do spawn stay inside the sandbox either
    /// way.
    pub children_denied: bool,
    /// `network.mode: allowlist` — no supported platform offers a
    /// namespace-level destination filter, so the sandbox keeps its
    /// denial and the report degrades honestly (issue #89).
    pub network_allowlist: bool,
}

impl SandboxPolicy {
    /// The strictest policy: children denied, network denied (read-only
    /// probes and the describe handshake).
    pub fn strict() -> Self {
        Self {
            native_execution: false,
            bounded_resources: false,
            children_denied: true,
            network_allowlist: false,
        }
    }

    pub fn with_bounded_resources(mut self, required: bool) -> Self {
        self.bounded_resources = required;
        self
    }

    /// Project the session budget onto the sandbox policy.
    pub fn from_budget(budget: &crate::adapter_package::budget::SessionBudget) -> Self {
        use crate::adapter_package::budget::{ChildPolicy, NetworkBudget};
        Self {
            native_execution: false,
            bounded_resources: false,
            children_denied: budget.children() == ChildPolicy::Denied,
            network_allowlist: matches!(budget.network(), NetworkBudget::Allowlist(_)),
        }
    }
}

/// The honest enforcement verdict of one confinement dimension.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Enforcement {
    /// An OS primitive enforces the declared policy on this platform.
    Enforced,
    /// The declared policy cannot be enforced as spelled; the sandbox
    /// degrades to denial/bounding and says so. Never a silent
    /// allowance.
    Degraded,
    /// The platform has no primitive; the gap is recorded, and the
    /// namespace/job containment still applies.
    Unenforced,
}

impl Enforcement {
    /// The stable evidence token.
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Enforced => "enforced",
            Self::Degraded => "degraded",
            Self::Unenforced => "unenforced",
        }
    }
}

/// The honest per-dimension confinement record of one sandbox: what
/// the platform enforced, degraded, or could not enforce. Network
/// denial is `enforced` on every supported platform; an allowlist
/// mode degrades to denial (`Degraded`) because no supported platform
/// offers a namespace-level destination filter (issue #89).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ConfinementReport {
    components: u64,
    native_execution: bool,
    pub network: Enforcement,
    pub children: Enforcement,
    pub resources: Enforcement,
    pub children_denied: bool,
}

impl ConfinementReport {
    /// Compute the honest record for the host platform from the sandbox
    /// policy.
    pub(super) fn compute(policy: SandboxPolicy) -> Self {
        let children = if policy.children_denied {
            if cfg!(windows) || (policy.bounded_resources && macos_supervisor_available()) {
                Enforcement::Enforced
            } else if cfg!(target_os = "linux") && prlimit_available() {
                // Bounded, and only where the bound is namespace-local.
                Enforcement::Degraded
            } else {
                Enforcement::Unenforced
            }
        } else {
            // `declared` is the policy the sandbox already implements:
            // children stay inside the namespace/job.
            Enforcement::Enforced
        };
        let resources = if cfg!(windows) {
            Enforcement::Enforced
        } else if policy.bounded_resources
            && cfg!(target_os = "linux")
            && prlimit_available()
            && bwrap_available()
        {
            // The namespace bounds the adapter's address space through
            // RLIMIT_AS. That is a real cap on runaway mappings, but it
            // counts reservations rather than commit charge — an honest
            // `Degraded`, never a claim of Windows-job equivalence.
            Enforcement::Degraded
        } else if policy.bounded_resources && macos_supervisor_available() {
            // Host-observed RSS kill threshold, not a hard allocation cap.
            Enforcement::Degraded
        } else {
            // Linux RLIMIT_RSS is a historical no-op and macOS exposes
            // no sandbox primitive: recording anything stronger would
            // be a dishonest claim.
            Enforcement::Unenforced
        };
        Self {
            components: 1,
            native_execution: policy.native_execution,
            network: if policy.network_allowlist {
                Enforcement::Degraded
            } else {
                Enforcement::Enforced
            },
            children,
            resources,
            children_denied: policy.children_denied,
        }
    }

    /// The effective process bound for the evidence (Windows job cap 1
    /// when denied; the Linux task bound where the wrapper exists and
    /// the kernel bounds the namespace, `None` otherwise).
    pub(super) fn process_limit(&self) -> Option<u64> {
        if self.native_execution && cfg!(windows) {
            return Some(32);
        }
        lane_process_bound(host_read_only_lane(), self.children_denied)
            .filter(|_| self.children != Enforcement::Unenforced)
            .map(|bound| bound * self.components)
    }

    /// The effective memory bound for the evidence: the Windows job
    /// commit-charge cap, or the Linux namespace address-space bound.
    pub(super) fn memory_limit(&self) -> Option<u64> {
        if self.native_execution && cfg!(windows) {
            return Some(512 * 1024 * 1024);
        }
        lane_memory_bound(host_read_only_lane())
            .filter(|_| {
                self.resources == Enforcement::Enforced || self.resources == Enforcement::Degraded
            })
            .map(|bound| bound * self.components)
    }
}

/// The lane this host can actually build, from its `cfg` platform and
/// the resolved sandbox/wrapper probes.
fn host_read_only_lane() -> ReadOnlyLane {
    if cfg!(target_os = "macos") && !macos_supervisor_available() {
        return ReadOnlyLane::Unavailable;
    }
    read_only_lane(
        cfg!(windows),
        cfg!(target_os = "linux"),
        cfg!(target_os = "macos"),
        bwrap_available(),
        prlimit_available(),
    )
}

#[cfg(target_os = "macos")]
fn macos_supervisor_available() -> bool {
    super::memory::available()
}
#[cfg(not(target_os = "macos"))]
fn macos_supervisor_available() -> bool {
    false
}

/// Whether the Linux `prlimit` wrapper is available for the bounded
/// children policy — and the kernel charges `RLIMIT_NPROC` per user
/// namespace, so a fixed `--nproc` bound tracks the sandbox namespace
/// rather than the whole-uid host task count. Otherwise the wrapper is
/// skipped and the report honestly says `denied-unenforced`
/// (issue #89 fix round 2, C-F2).
#[cfg(target_os = "linux")]
fn prlimit_available() -> bool {
    prlimit_path().is_some() && kernel_bounds_nproc_per_userns()
}

/// The prlimit wrapper location, resolved once to the first existing
/// path. The availability check and the spawned wrapper share this one
/// resolution, so a report of `denied-bounded` always corresponds to a
/// wrapper that was actually spawnable (issue #89 fix round 2, C-F7).
#[cfg(target_os = "linux")]
fn prlimit_path() -> Option<PathBuf> {
    static RESOLVED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    RESOLVED
        .get_or_init(|| {
            ["/usr/bin/prlimit", "/bin/prlimit"]
                .iter()
                .map(Path::new)
                .find(|path| path.is_file())
                .map(Path::to_path_buf)
        })
        .clone()
}

/// The kernel release where the ucounts rework (5.14,
/// torvalds/linux@21d1c5e386bc) made `RLIMIT_NPROC` a per-uid-per-
/// user-namespace charge: a fresh `--unshare-all` namespace starts its
/// task count at zero, so a fixed `--nproc` bound bounds the namespace
/// deterministically. Older kernels count tasks per real uid across the
/// whole host, where a fixed bound denies the runtime's own threads on
/// any busy machine — fail-closed, but wrong.
#[cfg(target_os = "linux")]
const PER_USERNS_NPROC_KERNEL: (u64, u64) = (5, 14);

/// Parse the leading `major.minor` of a kernel release string
/// (`6.5.0-18-generic` → `(6, 5)`); `None` when unparseable.
#[cfg(target_os = "linux")]
fn parse_kernel_release(release: &str) -> Option<(u64, u64)> {
    let mut parts = release.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Whether the host kernel charges `RLIMIT_NPROC` per user namespace
/// (release ≥ [`PER_USERNS_NPROC_KERNEL`]), resolved once per process.
/// An unreadable or unparseable release fails closed: the bound is
/// skipped and reported `denied-unenforced`.
#[cfg(target_os = "linux")]
fn kernel_bounds_nproc_per_userns() -> bool {
    static PER_USERNS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PER_USERNS.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .ok()
            .and_then(|release| parse_kernel_release(release.trim()))
            .is_some_and(|release| release >= PER_USERNS_NPROC_KERNEL)
    })
}

#[cfg(not(target_os = "linux"))]
fn prlimit_available() -> bool {
    false
}

/// The fixed private environment names of the Windows LPAC block
/// (pointing at the per-exchange staging paths). They are provided
/// unconditionally so the runtime can locate system directories
/// without inheriting the host environment.
pub(super) const WINDOWS_PRIVATE_ENV_NAMES: [&str; 9] = [
    "APPDATA",
    "LOCALAPPDATA",
    "NODE_DISABLE_COMPILE_CACHE",
    "SystemDrive",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "windir",
];

/// Whether a granted environment name collides (case-insensitively)
/// with the fixed private block of this platform and is therefore
/// dropped at spawn: the private value must never be overridden by a
/// host-sourced grant. The spawn path and the evidence consult this
/// one predicate, so a dropped name can never reach the child and is
/// always visible in `budget.envDropped` (issue #89 fix round 2, C-F5).
pub(super) fn env_grant_dropped(name: &str) -> bool {
    cfg!(windows)
        && WINDOWS_PRIVATE_ENV_NAMES
            .iter()
            .any(|fixed| fixed.eq_ignore_ascii_case(name))
}

pub(super) struct Sandbox {
    owned: tempfile::TempDir,
    pub project: PathBuf,
    pub(super) runtime: PathBuf,
    write_roots: Vec<PathBuf>,
    /// The effective write scopes this sandbox was built for; the
    /// publication guard validates every published entry against them
    /// (issue #89: a staged file outside the scopes cannot publish).
    write_scopes: Vec<String>,
    /// The sandbox policy projected from the session budget. Read by
    /// the Windows job cap and the Linux task bound; the macOS seatbelt
    /// profile expresses the same denial through its static rule set, so
    /// the field is platform-dead there.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(super) policy: SandboxPolicy,
    /// The honest per-dimension enforcement record.
    pub(super) report: ConfinementReport,
    runtime_provenance: std::sync::Mutex<Option<wire::CompilerRuntime>>,
    launch_pin: Option<super::LaunchPin>,
}

fn refusal(detail: &'static str) -> TargetFailure {
    TargetFailure::TransportFailed { detail }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // On Windows the confined child's directory handles can outlive
        // its exit status by a few hundred ms; a single remove_dir_all
        // would then fail and leak the staging dir. Retry briefly —
        // the TempDir field still performs the final removal after this.
        #[cfg(windows)]
        {
            let path = self.owned.path().to_path_buf();
            for _ in 0..40 {
                if !path.exists() || std::fs::remove_dir_all(&path).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

impl Sandbox {
    /// A private, already pinned native input tree. Only the Windows
    /// LPAC/job lane currently qualifies its mandatory hard resource cap.
    #[cfg(windows)]
    pub(super) fn native_stage(root: &Path, assets: Option<&Path>) -> Result<Self, TargetFailure> {
        let mut policy = SandboxPolicy::strict();
        policy.children_denied = false;
        policy.native_execution = true;
        let mut sandbox = Self::new(root, &[], &[], false, policy)?;
        crate::native_gate::copy_execution_tree(root, &sandbox.project)
            .map_err(|_| refusal("native-snapshot"))?;
        if let Some(assets) = assets {
            crate::native_gate::copy_execution_tree(
                assets,
                &sandbox
                    .owned
                    .path()
                    .join(super::native_host::RuntimeHostProfile::WINDOWS_NODE_V1.assets_dir),
            )
            .map_err(|_| refusal("native-assets"))?;
        }
        sandbox.write_roots.push(sandbox.project.clone());
        std::fs::create_dir_all(sandbox.project.join(".lekalo-temp"))
            .map_err(|_| refusal("native-temp"))?;
        Ok(sandbox)
    }

    #[cfg(windows)]
    pub(super) fn run_native_at(
        &self,
        command: &transport::AdapterCommand,
        cwd: &str,
        expected_program_digest: &str,
        limits: &transport::TransportLimits,
        cancel: Option<&AtomicBool>,
        env: &[(String, String)],
    ) -> Result<transport::TransportSuccess, TargetFailure> {
        let started = std::time::Instant::now();
        if cwd != "." && !scopes::is_logical_path(cwd) {
            return Err(refusal("native-cwd"));
        }
        let cwd = if cwd == "." {
            self.project.clone()
        } else {
            self.project.join(cwd)
        };
        let cwd = std::fs::canonicalize(cwd).map_err(|_| refusal("native-cwd"))?;
        let project = std::fs::canonicalize(&self.project).map_err(|_| refusal("native-cwd"))?;
        if !cwd.starts_with(&project) {
            return Err(refusal("native-cwd"));
        }
        let command = self.command(command)?;
        let metadata = std::fs::metadata(&command.program).map_err(|_| refusal("native-tool"))?;
        if metadata.len() > 256 * 1024 * 1024 {
            return Err(refusal("native-tool"));
        }
        let bytes = std::fs::read(&command.program).map_err(|_| refusal("native-tool"))?;
        if format!("sha256:{}", crate::digest::sha256_hex(&bytes)) != expected_program_digest {
            return Err(refusal("native-tool-custody"));
        }
        let mut remaining = *limits;
        remaining.timeout_ms = limits
            .timeout_ms
            .saturating_sub(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
        if remaining.timeout_ms == 0 {
            return Err(TargetFailure::Timeout);
        }
        windows::run_at(
            &command,
            b"",
            &remaining,
            self,
            &super::native_host::NativeSandbox::runtime_path(&cwd),
            cancel,
            env,
        )
        .map_err(super::transport_failure)
    }

    #[cfg(windows)]
    pub(super) fn close_native(self) -> Result<(), TargetFailure> {
        let path = self.owned.path();
        for _ in 0..40 {
            match std::fs::remove_dir_all(path) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
        Err(refusal("native-cleanup"))
    }
    pub fn publish(
        &self,
        root: &Path,
        writes: &[wire::WriteEntry],
        before: &plan::Snapshot,
    ) -> Result<(), TargetFailure> {
        use std::io::Write;
        // Issue #89 publication guard: only paths inside the effective
        // write scopes this sandbox was built for can ever publish. A
        // staged file outside them refuses before any real-project I/O.
        for entry in writes {
            if !plan::covered_by(&entry.path, &self.write_scopes) {
                return Err(TargetFailure::SecurityRefusal {
                    check: "writes-outside-scopes",
                    detail: "publication-guard",
                });
            }
        }
        plan::validate_preconditions(writes, before)?;
        let staged = Fs::open(&self.project).map_err(|_| refusal("sandbox-view"))?;
        let real = Fs::open(root).map_err(|_| refusal("project-root"))?;
        // Retain before bytes for ordinary I/O rollback. Files are replaced
        // atomically, never modified in place (including hard-linked files).
        let mut documents = Vec::new();
        for entry in writes {
            let (dir, name) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
            let previous = match real.read_file_opt(dir, name, super::version::MAX_FILE_BYTES) {
                Ok(value) => value,
                Err(crate::project_fs::FsErrorKind::NotFound) => None,
                Err(_) => return Err(refusal("publish-preflight")),
            };
            if previous.as_ref().map(|b| plan::sha256_hex(b)).as_ref() != before.get(&entry.path) {
                return Err(TargetFailure::plan_mismatch(None, "before-drift"));
            }
            let after = if entry.action == wire::WriteAction::Delete {
                None
            } else {
                Some(
                    staged
                        .read_file_opt(dir, name, super::version::MAX_FILE_BYTES)
                        .map_err(|_| refusal("publish-preflight"))?
                        .ok_or_else(|| refusal("publish-preflight"))?,
                )
            };
            documents.push((entry, previous, after));
        }
        let mut applied: Vec<usize> = Vec::new();
        let mut directories = Vec::new();
        for (index, (entry, _, bytes)) in documents.iter().enumerate() {
            let result = (|| -> std::io::Result<()> {
                let destination = checked_destination(root, &entry.path, &mut directories)?;
                match bytes {
                    Some(bytes) => {
                        let mut temporary =
                            tempfile::NamedTempFile::new_in(destination.parent().expect("parent"))?;
                        temporary.write_all(bytes)?;
                        temporary.as_file().sync_all()?;
                        if entry.action == wire::WriteAction::Create {
                            temporary
                                .persist_noclobber(&destination)
                                .map_err(|e| e.error)?;
                        } else {
                            temporary.persist(&destination).map_err(|e| e.error)?;
                        }
                    }
                    None => std::fs::remove_file(destination)?,
                }
                Ok(())
            })();
            if result.is_err() {
                let mut partial = false;
                for &done in applied.iter().rev() {
                    let (entry, original, _) = &documents[done];
                    let restored = (|| -> std::io::Result<()> {
                        let destination = checked_destination(root, &entry.path, &mut directories)?;
                        if let Some(original) = original {
                            let mut file = tempfile::NamedTempFile::new_in(
                                destination.parent().expect("parent"),
                            )?;
                            file.write_all(original)?;
                            file.as_file().sync_all()?;
                            file.persist(destination).map_err(|e| e.error)?;
                        } else {
                            std::fs::remove_file(destination)?;
                        }
                        Ok(())
                    })();
                    partial |= restored.is_err();
                }
                for directory in directories.iter().rev() {
                    let _ = std::fs::remove_dir(directory);
                }
                return Err(TargetFailure::OperationFailed {
                    class: wire::ErrorClass::Infrastructure,
                    code: "core-publication".into(),
                    partial,
                    context: Vec::new(),
                });
            }
            applied.push(index);
        }
        Ok(())
    }
    pub fn new(
        root: &Path,
        reads: &[String],
        writes: &[String],
        apply: bool,
        policy: SandboxPolicy,
    ) -> Result<Self, TargetFailure> {
        let fs = Fs::open(root).map_err(|_| refusal("sandbox-input"))?;
        let inputs = plan::snapshot_reads(&fs, reads).map_err(super::snapshot_rejection)?;
        Self::from_read_view(root, &inputs, writes, apply, policy)
    }

    pub(super) fn from_read_view(
        root: &Path,
        reads: &plan::Snapshot,
        writes: &[String],
        apply: bool,
        policy: SandboxPolicy,
    ) -> Result<Self, TargetFailure> {
        let root = std::fs::canonicalize(root).map_err(|_| refusal("project-root"))?;
        #[cfg(windows)]
        windows::check_project_boundary(&root).map_err(|_| refusal("sandbox-project-access"))?;
        #[cfg(target_os = "linux")]
        if ["/usr", "/bin", "/lib", "/lib64", "/proc", "/dev"]
            .iter()
            .any(|p| root.starts_with(p))
        {
            return Err(refusal("sandbox-project-location"));
        }
        #[cfg(target_os = "macos")]
        if [
            "/System",
            "/usr/lib",
            "/dev",
            "/opt/homebrew/Cellar",
            "/opt/homebrew/opt",
            "/usr/local/Cellar",
            "/usr/local/opt",
        ]
        .iter()
        .any(|p| root.starts_with(p))
        {
            return Err(refusal("sandbox-project-location"));
        }
        let owned = tempfile::Builder::new()
            .prefix("lekalo-target-sandbox-")
            .tempdir()
            .map_err(|_| refusal("sandbox-create"))?;
        // macOS checks executable and profile paths after resolving /var.
        // Use one canonical spelling for the whole private view, including
        // the copied program, script, request and writable output paths.
        #[cfg(target_os = "macos")]
        let owned_root =
            std::fs::canonicalize(owned.path()).map_err(|_| refusal("sandbox-create"))?;
        #[cfg(not(target_os = "macos"))]
        let owned_root = owned.path();
        let project = owned_root.join("project");
        let runtime = owned_root.join("runtime");
        std::fs::create_dir(&project)
            .and_then(|()| std::fs::create_dir(&runtime))
            .map_err(|_| refusal("sandbox-create"))?;
        let fs = Fs::open(&root).map_err(|_| refusal("sandbox-input"))?;
        let mut snapshot = reads.clone();
        for (path, digest) in
            plan::snapshot_scopes(&fs, writes).map_err(super::snapshot_rejection)?
        {
            if snapshot.get(&path).is_some_and(|read| *read != digest) {
                return Err(refusal("sandbox-input"));
            }
            snapshot.insert(path, digest);
        }
        let mut total = 0usize;
        for (path, digest) in snapshot {
            if !scopes::is_read_path(&path) {
                return Err(refusal("sandbox-path"));
            }
            let dest = project.join(&path);
            if digest == "directory" {
                std::fs::create_dir_all(dest).map_err(|_| refusal("sandbox-copy"))?;
            } else {
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
                let bytes = fs
                    .read_file_opt(dir, name, super::version::MAX_FILE_BYTES)
                    .map_err(|_| refusal("sandbox-input"))?
                    .ok_or_else(|| refusal("sandbox-input"))?;
                total = total.saturating_add(bytes.len());
                if total > 64 * 1024 * 1024 || plan::sha256_hex(&bytes) != digest {
                    return Err(refusal("sandbox-input"));
                }
                // Write authority reveals only the existing output's shape,
                // never its source bytes. Reading content requires an explicit
                // read scope even for a path that can be replaced or deleted.
                let bytes = if reads.contains_key(&path) {
                    bytes
                } else {
                    Vec::new()
                };
                std::fs::create_dir_all(dest.parent().expect("inside project"))
                    .and_then(|()| std::fs::write(dest, bytes))
                    .map_err(|_| refusal("sandbox-copy"))?;
            }
        }
        let mut write_roots = Vec::new();
        if apply {
            for scope in writes {
                let relative = scope.strip_suffix("/**").unwrap_or(scope);
                let destination = project.join(relative);
                if scope.ends_with("/**") {
                    std::fs::create_dir_all(&destination).map_err(|_| refusal("sandbox-copy"))?;
                } else if cfg!(target_os = "linux") || !destination.exists() {
                    // Creating an exact file needs a writable parent. Linux
                    // also needs that directory for unlink: binding an existing
                    // file itself leaves its directory entry read-only.
                    // This grants only private-stage access; whole-tree
                    // verification still permits publication of only the plan.
                    let parent = destination.parent().expect("project child");
                    std::fs::create_dir_all(parent).map_err(|_| refusal("sandbox-copy"))?;
                    write_roots.push(parent.to_path_buf());
                    continue;
                }
                write_roots.push(destination);
            }
        }
        Ok(Self {
            owned,
            project,
            runtime,
            write_roots,
            write_scopes: writes.to_vec(),
            report: ConfinementReport::compute(policy),
            runtime_provenance: std::sync::Mutex::new(None),
            launch_pin: None,
            policy,
        })
    }

    /// The honest per-dimension enforcement record of this sandbox.
    pub(super) fn report(&self) -> ConfinementReport {
        self.report
    }

    pub(super) fn compiler_runtime(&self) -> Option<wire::CompilerRuntime> {
        self.runtime_provenance.lock().unwrap().clone()
    }

    pub(super) fn record_runtime(&self, runtime: wire::CompilerRuntime) {
        *self.runtime_provenance.lock().unwrap() = Some(runtime);
    }

    pub(super) fn combined_report(&self) -> ConfinementReport {
        let mut report = self.report();
        if self.compiler_runtime().is_some() {
            report.components = 2;
        }
        report
    }

    pub(super) fn with_launch_pin(mut self, pin: Option<super::LaunchPin>) -> Self {
        self.launch_pin = pin;
        self
    }

    pub(super) fn project_root(&self) -> &Path {
        &self.project
    }

    fn command(
        &self,
        command: &transport::AdapterCommand,
    ) -> Result<transport::AdapterCommand, TargetFailure> {
        let program =
            resolve_program(&command.program).ok_or_else(|| refusal("sandbox-program"))?;
        let filename = program
            .file_name()
            .ok_or_else(|| refusal("sandbox-program"))?;
        let destination = if program.starts_with(&self.runtime) {
            program.clone()
        } else {
            self.runtime.join(filename)
        };
        let same_program = program == destination
            || std::fs::canonicalize(&program)
                .ok()
                .zip(std::fs::canonicalize(&destination).ok())
                .is_some_and(|(source, target)| source == target);
        if !same_program {
            std::fs::copy(&program, &destination).map_err(|_| refusal("sandbox-runtime"))?;
        }
        // The runtime-asset closure (issue #106 review r6 #5): an
        // interpreter is not always one self-contained executable. A
        // dynamically linked runtime (PHP's `php.exe` + `php8.dll`) cannot
        // start from a bare copy — the loader resolves siblings of the
        // executable image only. The closed per-interpreter asset list
        // below is copied from the interpreter's own directory beside the
        // copied program; missing assets skip (the confined run then
        // fails as an honest crash the battery classifies), never fall
        // back to host-derived search paths. Copies confer no filesystem
        // grants beyond executing the already-selected interpreter.
        for asset in runtime_assets(&program) {
            if filename.eq_ignore_ascii_case(asset) {
                continue;
            }
            let Some(parent) = program.parent() else {
                continue;
            };
            let source = parent.join(asset);
            if source.is_file() {
                let target = self.runtime.join(asset);
                if target != destination {
                    let _ = std::fs::copy(&source, &target);
                }
            }
        }
        let mut args = command.args.clone();
        let compiler_peer = matches!(
            super::compiler_peer::context(),
            Some((_, super::compiler_peer::Role::Compiler))
        );
        // A script explicitly supplied as the interpreter's first argument
        // is executable code, copied read-only. Other argv values confer no
        // filesystem grants. Packages with additional runtime assets need a
        // future explicit runtime bundle contract, not an ambient fallback.
        if let Some(first) = args.first_mut().filter(|_| !compiler_peer) {
            let script = Path::new(first);
            let canonical = std::fs::canonicalize(script).ok();
            let in_project = canonical
                .as_ref()
                .zip(std::fs::canonicalize(&self.project).ok())
                .is_some_and(|(script, root)| script.starts_with(root));
            let in_assets = self.policy.native_execution
                && canonical
                    .as_ref()
                    .zip(
                        std::fs::canonicalize(self.owned.path().join(
                            super::native_host::RuntimeHostProfile::WINDOWS_NODE_V1.assets_dir,
                        ))
                        .ok(),
                    )
                    .is_some_and(|(script, root)| script.starts_with(root));
            if script.is_file()
                && (self.launch_pin.is_some() || (!in_project && !in_assets))
                && !script.starts_with(&self.runtime)
            {
                let script_name = script
                    .file_name()
                    .ok_or_else(|| refusal("sandbox-runtime"))?;
                let target = self.runtime.join(script_name);
                if target == destination {
                    return Err(refusal("sandbox-runtime"));
                }
                if script != target {
                    std::fs::copy(script, &target).map_err(|_| refusal("sandbox-runtime"))?;
                }
                *first = target.to_string_lossy().into_owned();
            }
        }
        if let Some(pin) = &self.launch_pin {
            let program_digest = bounded_launch_digest(&destination);
            let entry = args
                .first()
                .map(Path::new)
                .filter(|p| p.starts_with(&self.runtime) && p.is_file());
            let entry_digest = match entry {
                Some(path) => bounded_launch_digest(path),
                None => program_digest.clone(),
            };
            if program_digest.as_ref() != Some(&pin.program_digest)
                || entry_digest.as_ref() != Some(&pin.entry_digest)
            {
                return Err(refusal("evidence-producer"));
            }
        }
        if filename.eq_ignore_ascii_case("lekalo-cpython")
            || filename.eq_ignore_ascii_case("lekalo-cpython.exe")
        {
            let entry = args
                .first()
                .map(Path::new)
                .filter(|entry| entry.parent() == Some(self.runtime.as_path()) && entry.is_file())
                .ok_or_else(|| refusal("sandbox-runtime"))?;
            stage_cpython(&program, entry, &self.runtime)?;
        }
        let pre_args = interpreter_pre_args(&destination);
        if !pre_args.is_empty() {
            args.splice(0..0, pre_args.iter().map(|arg| (*arg).to_owned()));
        }
        Ok(transport::AdapterCommand {
            program: destination,
            args,
        })
    }

    /// Stage the declared, digest-verified closure of an external runtime.
    /// The package is read-only code/data, separate from the empty project.
    pub(super) fn external_package(
        &self,
        command: &transport::AdapterCommand,
        root: &Path,
        files: &std::collections::BTreeMap<String, String>,
    ) -> Result<transport::AdapterCommand, TargetFailure> {
        if files.is_empty() || files.len() > 257 {
            return Err(refusal("package-files"));
        }
        let destination = self.runtime.join("package");
        let fs = Fs::open(root).map_err(|_| refusal("package-root"))?;
        let mut total = 0;
        for (path, digest) in files {
            if !crate::project_fs::is_relative_package_path(path)
                || path.split('/').any(|part| part == ".")
            {
                return Err(refusal("package-path"));
            }
            let relative = Path::new(path);
            let name = relative
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| refusal("package-path"))?;
            let parent = relative.parent().unwrap_or_else(|| Path::new(""));
            let bytes = fs
                .read_file_opt(&parent.to_string_lossy(), name, 32 * 1024 * 1024)
                .map_err(|_| refusal("package-file"))?
                .ok_or_else(|| refusal("package-file"))?;
            total += bytes.len();
            if total > 128 * 1024 * 1024
                || format!("sha256:{}", plan::sha256_hex(&bytes)) != *digest
            {
                return Err(refusal("package-digest"));
            }
            let target = destination.join(relative);
            std::fs::create_dir_all(target.parent().unwrap())
                .map_err(|_| refusal("package-stage"))?;
            std::fs::write(&target, bytes).map_err(|_| refusal("package-stage"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o555))
                    .map_err(|_| refusal("package-stage"))?;
            }
        }
        let rewrite = |path: &Path| -> Result<std::path::PathBuf, TargetFailure> {
            match path.strip_prefix(root) {
                Ok(relative)
                    if files.contains_key(&relative.to_string_lossy().replace('\\', "/")) =>
                {
                    Ok(destination.join(relative))
                }
                Ok(_) => Err(refusal("package-entry")),
                Err(_) => Ok(path.to_path_buf()),
            }
        };
        let mut args = command.args.clone();
        if let Some(first) = args.first_mut() {
            *first = rewrite(Path::new(first))?.to_string_lossy().into_owned();
        }
        Ok(transport::AdapterCommand {
            program: rewrite(&command.program)?,
            args,
        })
    }

    pub fn run(
        &self,
        command: &transport::AdapterCommand,
        request: &[u8],
        limits: &transport::TransportLimits,
        file_transport: bool,
        cancel: Option<&AtomicBool>,
        env: &[(String, String)],
    ) -> Result<transport::TransportSuccess, TargetFailure> {
        *self.runtime_provenance.lock().unwrap() = None;
        if request.len() > limits.max_request_bytes {
            return Err(refusal("request-size"));
        }
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(TargetFailure::Cancelled);
        }
        if super::runtime_bundle::declared(command) {
            return super::runtime_bundle::run(self, command, request, limits, cancel, env);
        }
        self.run_inner(command, request, limits, file_transport, cancel, env)
    }

    pub(super) fn run_inner(
        &self,
        command: &transport::AdapterCommand,
        request: &[u8],
        limits: &transport::TransportLimits,
        file_transport: bool,
        cancel: Option<&AtomicBool>,
        env: &[(String, String)],
    ) -> Result<transport::TransportSuccess, TargetFailure> {
        let _custody = self.owned.path();
        if request.len() > limits.max_request_bytes {
            return Err(refusal("request-size"));
        }
        let mut command = self.command(command)?;
        if file_transport {
            let path = self.runtime.join("request.json");
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&path).map_err(|_| refusal("request-write"))?;
            file.write_all(request)
                .map_err(|_| refusal("request-write"))?;
            command.args.extend([
                "--lekalo-request-file".to_owned(),
                path.to_string_lossy().into_owned(),
            ]);
        }
        #[cfg(windows)]
        let result = windows::run(&command, request, limits, self, cancel, env);
        #[cfg(target_os = "linux")]
        let result = self.run_linux(&command, request, limits, cancel, env);
        #[cfg(target_os = "macos")]
        let result = self.run_macos(&command, request, limits, cancel, env);
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let result = Err(transport::TransportFailure::Spawn);
        let result = result.map_err(super::transport_failure);
        #[cfg(target_os = "linux")]
        if matches!(
            result,
            Err(TargetFailure::TransportFailed { detail: "spawn" })
        ) && std::fs::metadata(BWRAP_PROGRAM)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(TargetFailure::TransportFailed {
                detail: "bubblewrap-missing",
            });
        }
        result
    }

    #[cfg(target_os = "linux")]
    fn run_linux(
        &self,
        command: &transport::AdapterCommand,
        request: &[u8],
        limits: &transport::TransportLimits,
        cancel: Option<&AtomicBool>,
        env: &[(String, String)],
    ) -> Result<transport::TransportSuccess, transport::TransportFailure> {
        // Issue #89 (fix round 1, devin F-1): no `--clearenv`/`--setenv`
        // — `--setenv` would put granted values (secrets included) into
        // the bwrap argv, readable via /proc/<pid>/cmdline for the whole
        // run. `run_private` env_clears the spawned process and injects
        // exactly the grant pairs via envp, so bwrap's own environment
        // is the grant set and the namespaced child inherits it
        // identically without any argv exposure. envp is the only
        // environment channel on this platform.
        let mut args: Vec<String> = [
            "--die-with-parent",
            "--unshare-all",
            "--new-session",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
        ]
        .map(str::to_owned)
        .to_vec();
        for root in ["/usr", "/bin", "/lib", "/lib64"] {
            if Path::new(root).exists() {
                args.extend(["--ro-bind".into(), root.into(), root.into()]);
            }
        }
        for root in [&self.runtime, &self.project] {
            args.extend([
                "--ro-bind".into(),
                root.to_string_lossy().into_owned(),
                root.to_string_lossy().into_owned(),
            ]);
        }
        for root in &self.write_roots {
            args.extend([
                "--bind".into(),
                root.to_string_lossy().into_owned(),
                root.to_string_lossy().into_owned(),
            ]);
        }
        args.extend([
            // The synthetic root and bind-mount ancestor directories are
            // otherwise writable. A nonrecursive remount preserves only
            // the separate output mounts explicitly granted above.
            "--remount-ro".into(),
            "/".into(),
            "--chdir".into(),
            self.project.to_string_lossy().into_owned(),
            "--".into(),
        ]);
        // Issue #89/#95: the prlimit wrapper bounds the payload INSIDE
        // the namespace, not around bwrap. Outside the namespace the
        // rlimit check compares against the whole-uid task total, so a
        // busy host trips the bound before bwrap's setup fork even
        // runs; inside the fresh userns the count covers only this
        // tree. The namespace lane additionally caps the address space
        // (`--as=`, reservation-inclusive, recorded honestly as a
        // degraded memory bound); the task bound applies when children
        // are denied. The report records whichever bounds actually
        // applied (or their honest absence).
        let lane = self.policy.bounded_resources
            && matches!(host_read_only_lane(), ReadOnlyLane::LinuxNamespace);
        let mut wrapper_limits = Vec::new();
        if lane {
            wrapper_limits.push(format!("--as={SANDBOX_ADDRESS_SPACE_LIMIT_BYTES}"));
        }
        if self.policy.children_denied {
            wrapper_limits.push(format!("--nproc={SANDBOX_TASK_BOUND}"));
        }
        if !wrapper_limits.is_empty() {
            if let Some(prlimit) = prlimit_path() {
                args.push(prlimit.to_string_lossy().into_owned());
                args.extend(wrapper_limits);
                args.push("--".into());
            }
        }
        args.push(command.program.to_string_lossy().into_owned());
        args.extend(command.args.clone());
        let wrapper = transport::AdapterCommand {
            program: BWRAP_PROGRAM.into(),
            args,
        };
        transport::run_private(&wrapper, request, limits, &self.project, cancel, env)
    }

    #[cfg(target_os = "macos")]
    fn run_macos(
        &self,
        command: &transport::AdapterCommand,
        request: &[u8],
        limits: &transport::TransportLimits,
        cancel: Option<&AtomicBool>,
        env: &[(String, String)],
    ) -> Result<transport::TransportSuccess, transport::TransportFailure> {
        // sandbox-exec inherits the spawning environment; the private
        // runner scrubs it (env -i semantics) and re-grants exactly the
        // budget pairs at spawn, keeping host values out of argv.
        transport::run_private_macos(
            &self.macos_command(command),
            request,
            limits,
            &self.project,
            cancel,
            env,
            self.policy.bounded_resources,
        )
    }

    #[cfg(target_os = "macos")]
    fn macos_command(&self, command: &transport::AdapterCommand) -> transport::AdapterCommand {
        let quoted = |p: &Path| serde_json::to_string(&p.to_string_lossy()).expect("string");
        // dyld opens the filesystem root while resolving its runtime paths.
        // This literal permits that directory alone, never its descendants.
        let mut profile = format!("(version 1)(deny default)(allow process-exec)(allow sysctl-read)(allow mach-lookup (global-name \"com.apple.system.logger\"))(allow file-read* (literal \"/\") (subpath \"/System\") (subpath \"/usr/lib\") (subpath \"/dev\") (subpath {}) (subpath {}))", quoted(&self.runtime), quoted(&self.project));
        profile.push_str(macos_interpreter_library_rules(&command.program));
        profile.push_str(macos_child_process_rule(self.policy));
        for root in &self.write_roots {
            profile.push_str(&format!("(allow file-write* (subpath {}))", quoted(root)));
        }
        let mut args = vec![
            "-p".into(),
            profile,
            command.program.to_string_lossy().into_owned(),
        ];
        args.extend(command.args.clone());
        transport::AdapterCommand {
            program: "/usr/bin/sandbox-exec".into(),
            args,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_child_process_rule(policy: SandboxPolicy) -> &'static str {
    if !policy.children_denied {
        // A fork inherits the same filesystem and network restrictions.
        "(allow process-fork)"
    } else if policy.bounded_resources {
        "(deny process-fork)"
    } else {
        // Preserve the predecessor deny-default profile.
        ""
    }
}

// Homebrew PHP links to platform libraries outside /usr/lib. Permit only
// shared-library files in its two fixed package roots, with metadata traversal;
// never package configuration, application sources or whole-prefix reads.
#[cfg(any(target_os = "macos", test))]
fn macos_interpreter_library_rules(program: &Path) -> &'static str {
    if program.file_name() != Some(std::ffi::OsStr::new("php")) {
        return "";
    }
    r##"(allow file-read-metadata (literal "/opt") (literal "/opt/homebrew") (literal "/usr") (literal "/usr/local") (subpath "/opt/homebrew/Cellar") (subpath "/opt/homebrew/opt") (subpath "/usr/local/Cellar") (subpath "/usr/local/opt"))(allow file-read* (regex #"^/(opt/homebrew|usr/local)/(Cellar|opt)/[^/]+(/[^/]+)?/lib/[^/]+[.]dylib$"))"##
}

fn checked_destination(
    root: &Path,
    logical: &str,
    created: &mut Vec<PathBuf>,
) -> std::io::Result<PathBuf> {
    let mut current = root.to_path_buf();
    let segments: Vec<_> = logical.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        current.push(segment);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) => {
                let link = metadata.file_type().is_symlink();
                #[cfg(windows)]
                let link = {
                    use std::os::windows::fs::MetadataExt;
                    link || metadata.file_attributes() & 0x400 != 0
                };
                if link
                    || (index + 1 < segments.len() && !metadata.is_dir())
                    || (index + 1 == segments.len() && !metadata.is_file())
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "project-entry",
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if index + 1 < segments.len() {
                    std::fs::create_dir(&current)?;
                    created.push(current.clone());
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(current)
}

// An explicit portable interpreter can be relocated without exposing the
// host installation. The script (pinned as the entry) binds every companion.
// Neither input documents nor project paths can supply file names.
fn stage_cpython(program: &Path, entry: &Path, runtime: &Path) -> Result<(), TargetFailure> {
    use std::io::{BufRead, Read, Write};
    const HEADER: &str = "# lekalo-cpython/1 ";
    const ASSETS: &[&str] = &[
        "python313.zip",
        "python313.dll",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "unicodedata.pyd",
        "_hashlib.pyd",
        "libcrypto-3.dll",
        "Python",
        "_sha2.so",
        "_md5.so",
        "_sha1.so",
        "_sha3.so",
        "_blake2.so",
        "unicodedata.so",
        "math.so",
        "_struct.so",
        "binascii.so",
        "_opcode.so",
    ];
    let invalid = || refusal("sandbox-runtime");
    let file = std::fs::File::open(entry).map_err(|_| invalid())?;
    let mut line = Vec::new();
    std::io::BufReader::new(file.take(4096))
        .read_until(b'\n', &mut line)
        .map_err(|_| invalid())?;
    let header = std::str::from_utf8(&line)
        .map_err(|_| invalid())?
        .strip_prefix(HEADER)
        .and_then(|s| s.strip_suffix('\n'))
        .ok_or_else(invalid)?;
    let assets: std::collections::BTreeMap<String, String> =
        serde_json::from_str(header).map_err(|_| invalid())?;
    if !assets.contains_key("python313.zip") || assets.keys().any(|k| !ASSETS.contains(&k.as_str()))
    {
        return Err(invalid());
    }
    let source = Fs::open(program.parent().ok_or_else(invalid)?).map_err(|_| invalid())?;
    let install = |name: &str, data: &[u8]| {
        std::fs::File::create_new(runtime.join(name))
            .and_then(|mut output| output.write_all(data))
            .map_err(|_| invalid())
    };
    let mut remaining = 128 * 1024 * 1024;
    for (name, expected) in assets {
        let bytes = source
            .read_file_opt("", &name, remaining.min(64 * 1024 * 1024))
            .map_err(|_| invalid())?
            .ok_or_else(invalid)?;
        if plan::sha256_hex(&bytes) != expected {
            return Err(invalid());
        }
        remaining -= bytes.len();
        install(&name, &bytes)?;
    }
    // A fixed ._pth avoids site initialization, registry and environment paths.
    install("lekalo-cpython._pth", b"python313.zip\n.\n")?;
    if cfg!(windows) {
        install("python313._pth", b"python313.zip\n.\n")?;
    }
    Ok(())
}

fn bounded_launch_digest(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    const LIMIT: u64 = 256 * 1024 * 1024;
    let mut input = std::fs::File::open(path).ok()?.take(LIMIT + 1);
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut total = 0;
    loop {
        let read = input.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > LIMIT {
            return None;
        }
        digest.update(&buffer[..read]);
    }
    Some(format!("sha256:{}", crate::digest::hex(&digest.finalize())))
}

fn resolve_program(program: &Path) -> Option<PathBuf> {
    if program.is_absolute() || program.components().count() > 1 {
        return program.is_file().then(|| program.to_path_buf());
    }
    for dir in std::env::var_os("PATH")
        .as_deref()
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
    {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let candidate = candidate.with_extension("exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Declarative sandbox launch metadata per dynamically linked or symlink-walking
/// interpreter image (issue #106 review r6 #5): keeps interpreter-specific
/// pre-args and bounded Windows sibling DLL closures in one table.
struct InterpreterRuntimeSpec {
    stem: &'static str,
    pre_args: &'static [&'static str],
    windows_assets: &'static [&'static str],
}

const INTERPRETER_RUNTIME_SPECS: &[InterpreterRuntimeSpec] = &[
    InterpreterRuntimeSpec {
        stem: "lekalo-cpython",
        pre_args: &["-I", "-S", "-B"],
        windows_assets: &[],
    },
    // Node otherwise walks every host ancestor of an absolute main script with
    // lstat; preserving symlinks avoids granting access to C:\ or user-home ancestors.
    InterpreterRuntimeSpec {
        stem: "node",
        pre_args: &["--preserve-symlinks", "--preserve-symlinks-main"],
        windows_assets: &[],
    },
    // On Windows, `php.exe` requires its core DLL and ICU tables beside the image.
    InterpreterRuntimeSpec {
        stem: "php",
        pre_args: &[],
        windows_assets: &[
            "php8.dll",
            "icudt77.dll",
            "icuin77.dll",
            "icuio77.dll",
            "icuuc77.dll",
        ],
    },
];

fn interpreter_spec(program: &Path) -> Option<&'static InterpreterRuntimeSpec> {
    let name = program.file_name().and_then(|s| s.to_str())?;
    let stem = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name);
    INTERPRETER_RUNTIME_SPECS
        .iter()
        .find(|spec| stem.eq_ignore_ascii_case(spec.stem))
}

fn interpreter_pre_args(program: &Path) -> &'static [&'static str] {
    interpreter_spec(program)
        .map(|spec| spec.pre_args)
        .unwrap_or(&[])
}

fn runtime_assets(program: &Path) -> &'static [&'static str] {
    if !cfg!(windows) {
        return &[];
    }
    interpreter_spec(program)
        .map(|spec| spec.windows_assets)
        .unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_python_requires_the_pinned_library_and_only_known_assets() {
        let source = tempfile::tempdir().unwrap();
        let program = source.path().join("lekalo-cpython");
        let entry = source.path().join("entry.py");
        let library = source.path().join("python313.zip");
        std::fs::write(&library, b"library").unwrap();
        let digest = super::plan::sha256_hex(b"library");
        let run = |key: &str| {
            let runtime = tempfile::tempdir().unwrap();
            let header = serde_json::json!({"python313.zip": &digest, (key): &digest});
            std::fs::write(&entry, format!("# lekalo-cpython/1 {header}\npass\n")).unwrap();
            super::stage_cpython(&program, &entry, runtime.path()).map(|()| runtime)
        };
        let staged = run("python313.zip").unwrap();
        assert_eq!(
            std::fs::read(staged.path().join("python313.zip")).unwrap(),
            b"library"
        );
        let opcode = source.path().join("_opcode.so");
        std::fs::write(&opcode, b"library").unwrap();
        let staged = run("_opcode.so").unwrap();
        assert_eq!(
            std::fs::read(staged.path().join("_opcode.so")).unwrap(),
            b"library"
        );
        std::fs::write(&opcode, b"changed").unwrap();
        assert!(run("_opcode.so").is_err());
        std::fs::write(source.path().join("unexpected.so"), b"library").unwrap();
        assert!(run("unexpected.so").is_err());
        assert!(run("../library").is_err());
        assert!(run("sitecustomize.py").is_err());
        std::fs::write(&library, b"changed").unwrap();
        assert!(run("python313.zip").is_err());
    }

    #[test]
    fn an_already_staged_program_is_not_copied_over_itself() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("compiler.exe");
        std::fs::write(&source, b"pinned native compiler bytes").unwrap();
        let sandbox = Sandbox::new(root.path(), &[], &[], false, SandboxPolicy::strict()).unwrap();
        let staged = sandbox
            .command(&transport::AdapterCommand {
                program: source,
                args: vec![],
            })
            .unwrap();
        let restaged = sandbox.command(&staged).unwrap();
        assert_eq!(staged.program, restaged.program);
        assert_eq!(
            std::fs::read(restaged.program).unwrap(),
            b"pinned native compiler bytes"
        );
    }

    #[test]
    fn macos_children_grant_is_explicit_and_default_denial_is_preserved() {
        let strict = SandboxPolicy::strict();
        assert_eq!(macos_child_process_rule(strict), "");
        assert_eq!(
            macos_child_process_rule(strict.with_bounded_resources(true)),
            "(deny process-fork)"
        );
        let allowed = SandboxPolicy {
            children_denied: false,
            ..strict
        };
        assert_eq!(macos_child_process_rule(allowed), "(allow process-fork)");
        assert_eq!(
            macos_child_process_rule(allowed.with_bounded_resources(true)),
            "(allow process-fork)"
        );
    }

    #[test]
    fn homebrew_library_rules_are_fixed_and_interpreter_specific() {
        assert_eq!(
            macos_interpreter_library_rules(Path::new("runtime/node")),
            ""
        );
        assert_eq!(
            macos_interpreter_library_rules(Path::new("runtime/php-fake")),
            ""
        );
        let rules = macos_interpreter_library_rules(Path::new("runtime/php"));
        assert!(!rules.is_empty());
    }

    // The lane model is hermetic: every platform combination resolves
    // identically on any development host, so the Linux/macOS watch
    // target admission behavior is provable without a hosted lane
    // (issue #95). Real bwrap/prlimit execution stays on the unix
    // qualification test below and the hosted CI matrix.
    #[test]
    fn read_only_lanes_resolve_from_platform_facts() {
        assert_eq!(
            read_only_lane(true, false, false, false, false),
            ReadOnlyLane::WindowsJob
        );
        // Linux needs both bubblewrap and the prlimit wrapper: either
        // missing is an honest refusal, never an unbounded run.
        assert_eq!(
            read_only_lane(false, true, false, true, true),
            ReadOnlyLane::LinuxNamespace
        );
        assert_eq!(
            read_only_lane(false, true, false, true, false),
            ReadOnlyLane::Unavailable
        );
        assert_eq!(
            read_only_lane(false, true, false, false, true),
            ReadOnlyLane::Unavailable
        );
        // macOS supervision is degraded sampling, not a kernel ceiling.
        assert_eq!(
            read_only_lane(false, false, true, true, true),
            ReadOnlyLane::MacOsSupervised
        );
        assert_eq!(
            read_only_lane(false, false, false, true, true),
            ReadOnlyLane::Unavailable
        );
    }

    #[test]
    fn lane_bounds_admit_only_both_dimensions() {
        // A watch target run requires a memory AND a process bound
        // (`TargetClient::bounded_read_only_available`): the job lane
        // and supervised macOS qualify; unavailable never.
        for (lane, memory, processes) in [
            (
                ReadOnlyLane::WindowsJob,
                Some(SANDBOX_MEMORY_LIMIT_BYTES),
                Some(1),
            ),
            (
                ReadOnlyLane::LinuxNamespace,
                Some(SANDBOX_ADDRESS_SPACE_LIMIT_BYTES),
                Some(SANDBOX_TASK_BOUND),
            ),
            (
                ReadOnlyLane::MacOsSupervised,
                Some(SANDBOX_MEMORY_LIMIT_BYTES),
                Some(1),
            ),
            (ReadOnlyLane::Unavailable, None, None),
        ] {
            assert_eq!(lane_memory_bound(lane), memory, "{lane:?}");
            assert_eq!(lane_process_bound(lane, true), processes, "{lane:?}");
            assert_eq!(
                lane_process_bound(lane, false),
                None,
                "{lane:?} declared children"
            );
        }
        // The Linux address-space bound is a weaker semantics than the
        // Windows commit-charge cap: it must stay strictly larger so a
        // degraded report can never claim job-equivalence by accident.
        const _: () = assert!(SANDBOX_ADDRESS_SPACE_LIMIT_BYTES > SANDBOX_MEMORY_LIMIT_BYTES);
    }

    #[test]
    fn linux_lane_reports_degraded_resources_and_qualifies_for_watch() {
        // The namespace lane computes a Degraded (never Enforced)
        // resources dimension with both bounds present.
        #[cfg(target_os = "linux")]
        if matches!(host_read_only_lane(), ReadOnlyLane::LinuxNamespace) {
            let report =
                ConfinementReport::compute(SandboxPolicy::strict().with_bounded_resources(true));
            assert_eq!(report.resources, Enforcement::Degraded);
            let legacy = ConfinementReport::compute(SandboxPolicy::strict());
            assert_eq!(legacy.resources, Enforcement::Unenforced);
            assert_eq!(legacy.memory_limit(), None);
            assert!(report.memory_limit().is_some() && report.process_limit().is_some());
            return;
        }
        // On any host without a live namespace lane, the model still
        // proves the report a Degraded lane would publish.
        assert!(lane_memory_bound(ReadOnlyLane::LinuxNamespace).is_some());
    }

    // Runtime-specific Node qualification runs in lekalo-typescript's
    // public scan suite. The core suite exercises both confined transports.
    #[cfg(unix)]
    #[test]
    fn unix_confined_scan_fixture_qualification() {
        let root = tempfile::tempdir().unwrap();
        let command = transport::AdapterCommand {
            program: super::super::fake_adapter::binary("typescript-scan-adapter").to_owned(),
            args: vec![],
        };
        let request = include_bytes!(
            "../../../../tests/fixtures/target-protocol/valid/describe-request.json"
        );
        let sent: serde_json::Value = serde_json::from_slice(request).unwrap();
        let limits = transport::TransportLimits {
            timeout_ms: 5_000,
            max_output_bytes: 8_192,
            max_stderr_bytes: 8_192,
            ..Default::default()
        };
        for file in [false, true] {
            let sandbox =
                Sandbox::new(root.path(), &[], &[], false, SandboxPolicy::strict()).unwrap();
            let result = sandbox
                .run(&command, request, &limits, file, None, &[])
                .unwrap();
            assert_eq!(
                result.exit_code,
                0,
                "private scan fixture stderr: {:?}",
                String::from_utf8_lossy(&result.stderr)
            );
            let response: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(response["operation"], "describe");
            assert_eq!(response["request_id"], sent["request_id"]);
            assert_eq!(response["status"], "ok");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_confined_runtime_qualification() {
        let root = tempfile::tempdir().unwrap();
        let request = include_bytes!(
            "../../../../tests/fixtures/target-protocol/valid/describe-request.json"
        );
        let limits = transport::TransportLimits {
            timeout_ms: 5_000,
            max_output_bytes: 8_192,
            max_stderr_bytes: 8_192,
            ..Default::default()
        };
        // Denied absolute writes must fail inside the namespace as well as
        // preserve the real project. Empty mount ancestors are not outputs.
        std::fs::create_dir_all(root.path().join(".lekalo/ir")).unwrap();
        std::fs::write(root.path().join(".lekalo/ir/input.json"), b"owned input").unwrap();
        let sandbox = Sandbox::new(root.path(), &[], &[], false, SandboxPolicy::strict()).unwrap();
        let command = transport::AdapterCommand {
            program: super::super::fake_adapter::binary("boundary-adapter").to_owned(),
            args: vec![
                "--mode".into(),
                "describe-read".into(),
                "--host-root".into(),
                root.path().to_string_lossy().into_owned(),
            ],
        };
        let result = sandbox
            .run(&command, request, &limits, false, None, &[])
            .unwrap();
        assert_eq!(
            result.exit_code,
            0,
            "private synthetic boundary evidence: stderr={:?}",
            String::from_utf8_lossy(&result.stderr)
        );
        let response: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(response["operation"], "describe");
        assert_eq!(
            std::fs::read(root.path().join(".lekalo/ir/input.json")).unwrap(),
            b"owned input"
        );
        assert!(!root.path().join("other").exists());
    }

    // The kernel-release parser runs the per-userns gate; its floor and
    // spellings are pinned here (linux-only: the gate reads /proc).
    #[cfg(target_os = "linux")]
    #[test]
    fn kernel_release_parsing_drives_the_per_userns_floor() {
        assert_eq!(parse_kernel_release("6.5.0-18-generic"), Some((6, 5)));
        assert_eq!(parse_kernel_release("5.14.0-1022-azure"), Some((5, 14)));
        assert_eq!(parse_kernel_release("5.15"), Some((5, 15)));
        assert_eq!(parse_kernel_release("4.19.0"), Some((4, 19)));
        assert_eq!(parse_kernel_release(""), None);
        assert_eq!(parse_kernel_release("x.y"), None);
        // The floor itself passes; anything below it does not.
        assert!((5, 14) >= PER_USERNS_NPROC_KERNEL);
        assert!((5, 13) < PER_USERNS_NPROC_KERNEL);
        assert!((6, 0) >= PER_USERNS_NPROC_KERNEL);
        assert!((4, 20) < PER_USERNS_NPROC_KERNEL);
    }

    #[test]
    fn env_grants_colliding_with_the_private_block_are_dropped() {
        // The matching itself is case-insensitive over the fixed names.
        assert!(super::WINDOWS_PRIVATE_ENV_NAMES
            .iter()
            .any(|fixed| fixed.eq_ignore_ascii_case("temp")));
        assert!(super::WINDOWS_PRIVATE_ENV_NAMES
            .iter()
            .any(|fixed| fixed.eq_ignore_ascii_case("WINDIR")));
        assert!(!super::WINDOWS_PRIVATE_ENV_NAMES
            .iter()
            .any(|fixed| fixed.eq_ignore_ascii_case("PATH")));
        // On Windows the grant is dropped; elsewhere there is no
        // private block and nothing is dropped.
        assert_eq!(env_grant_dropped("TEMP"), cfg!(windows));
        assert_eq!(
            env_grant_dropped("node_disable_compile_cache"),
            cfg!(windows)
        );
        assert!(!env_grant_dropped("LEKALO_GRANTED_VAR"));
    }

    #[test]
    fn isolated_adapter_handshake_has_a_working_positive_control() {
        let root = tempfile::tempdir().unwrap();
        let mut client = super::super::TargetClient::default();
        let command = transport::AdapterCommand {
            program: super::super::fake_adapter::executable().to_owned(),
            args: vec![],
        };
        let result = client.describe(&command, root.path());
        assert!(result.is_ok(), "{result:?}");
    }

    // Issue #89 (plan S5): read-only modes never receive write authority
    // — `apply` false builds no write roots at all.
    #[test]
    fn read_only_sandboxes_have_no_write_roots() {
        let root = tempfile::tempdir().unwrap();
        let sandbox = Sandbox::new(
            root.path(),
            &["a/**".into()],
            &["b/**".into()],
            false,
            SandboxPolicy::strict(),
        )
        .unwrap();
        assert!(sandbox.write_roots.is_empty(), "no write roots");
        let sandbox = Sandbox::new(
            root.path(),
            &["a/**".into()],
            &["b/**".into()],
            true,
            SandboxPolicy::strict(),
        )
        .unwrap();
        assert!(!sandbox.write_roots.is_empty(), "apply builds write roots");
        assert_eq!(sandbox.write_scopes, ["b/**"], "effective scopes stored");
    }

    // Issue #89 (plan S5): a staged file outside the effective write
    // scopes cannot publish — the publication guard refuses before any
    // real-project I/O. The guard logic is platform-independent, so the
    // test runs everywhere (issue #89 fix round 2, C-F9).
    #[test]
    fn a_staged_file_outside_the_write_scopes_cannot_publish() {
        let root = tempfile::tempdir().unwrap();
        let sandbox = Sandbox::new(
            root.path(),
            &[".lekalo/ir/**".into()],
            &["out/**".into()],
            true,
            SandboxPolicy::strict(),
        )
        .unwrap();
        // Simulate an impossible-in-confinement out-of-scope staged
        // write (an adapter breaching its sandbox view).
        let staged = sandbox.project.join("elsewhere");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("escape.txt"), b"breach").unwrap();
        let entries = [wire::WriteEntry {
            path: "elsewhere/escape.txt".into(),
            action: wire::WriteAction::Create,
            sha256: Some(format!("sha256:{}", plan::sha256_hex(b"breach"))),
        }];
        let before = plan::Snapshot::new();
        let error = sandbox
            .publish(root.path(), &entries, &before)
            .expect_err("publication guard");
        assert!(
            matches!(error, TargetFailure::SecurityRefusal { .. }),
            "security refusal, got {error:?}"
        );
        assert!(
            !root.path().join("elsewhere").exists(),
            "the real project is untouched"
        );
    }
}
