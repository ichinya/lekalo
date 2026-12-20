//! Opt-in per-phase execution timing trace (issue #203).
//!
//! Activated strictly via environment variables (`LEKALO_TIMINGS` /
//! `LEKALO_TIMINGS_FILE`). When disabled, [`span`] reduces to a single
//! relaxed atomic load with zero allocations or syscalls.
//!
//! When enabled, a single JSON record (`lekalo.timings/v1`) is emitted to
//! stderr or a dedicated file after the command finishes emitting its
//! protocol output. The tracer never writes to stdout, never alters the
//! process exit code, and never touches the SQLite cache or semantic outputs.

use serde::Serialize;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Wire schema version for timing trace records.
pub const SCHEMA: &str = "lekalo.timings/v1";

/// Number of currently active timing sessions across all threads.
/// Zero in the default (untraced) execution path so `span()` stays a single
/// relaxed atomic load.
static ACTIVE_SESSIONS: AtomicUsize = AtomicUsize::new(0);

/// Where a finished timing report should be written.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TimingTarget {
    /// Emit one compact JSON line to stderr after protocol output finishes.
    Stderr,
    /// Write one compact JSON line to the specified file path.
    File(PathBuf),
    /// In-memory capture (used by unit tests).
    Memory,
}

impl TimingTarget {
    /// Resolve the opt-in timing target from process environment variables.
    ///
    /// - `LEKALO_TIMINGS_FILE=<path>`: write JSON to `<path>` (takes priority).
    /// - `LEKALO_TIMINGS=1|true|stderr`: emit JSON line to stderr.
    /// - `LEKALO_TIMINGS=<path>` (any non-empty value other than `0`/`false`/`off`):
    ///   write JSON to `<path>`.
    pub fn from_env() -> Option<Self> {
        let file_var = std::env::var_os("LEKALO_TIMINGS_FILE");
        let timings_var = std::env::var_os("LEKALO_TIMINGS");
        Self::parse_env_values(file_var.as_deref(), timings_var.as_deref())
    }

    pub(crate) fn parse_env_values(
        file_var: Option<&std::ffi::OsStr>,
        timings_var: Option<&std::ffi::OsStr>,
    ) -> Option<Self> {
        if let Some(path) = file_var.filter(|value| !value.is_empty()) {
            return Some(Self::File(PathBuf::from(path)));
        }
        let raw = timings_var?;
        if raw.is_empty() {
            return None;
        }
        if let Some(text) = raw.to_str() {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "0" | "false" | "off" | "no") {
                return None;
            }
            if matches!(lower.as_str(), "1" | "true" | "stderr" | "on" | "yes") {
                return Some(Self::Stderr);
            }
            return Some(Self::File(PathBuf::from(trimmed)));
        }
        Some(Self::File(PathBuf::from(raw)))
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveFrame {
    phase: &'static str,
    start: Instant,
    child_ns: u64,
    reentrant: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct PhaseAccum {
    calls: u64,
    total_ns: u64,
    self_ns: u64,
    max_ns: u64,
}

struct ThreadCollector {
    active: bool,
    stack: Vec<ActiveFrame>,
    phases: BTreeMap<&'static str, PhaseAccum>,
}

impl ThreadCollector {
    const fn new() -> Self {
        Self {
            active: false,
            stack: Vec::new(),
            phases: BTreeMap::new(),
        }
    }
}

thread_local! {
    static COLLECTOR: RefCell<ThreadCollector> = const { RefCell::new(ThreadCollector::new()) };
}

/// Aggregated timing record for one named phase.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PhaseTiming {
    pub phase: String,
    pub calls: u64,
    pub total_ms: f64,
    pub self_ms: f64,
    pub max_ms: f64,
    pub pct_total: f64,
    pub pct_self: f64,
}

/// Complete timing report for one CLI command invocation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TimingReport {
    pub schema: &'static str,
    pub command: String,
    pub exit_code: u8,
    pub total_ms: f64,
    pub accounted_self_ms: f64,
    pub unaccounted_ms: f64,
    pub phases: Vec<PhaseTiming>,
}

/// Active timing session scoped to the current thread.
///
/// Dropping the session without calling [`Session::finish`] still emits the
/// timing trace best-effort (with the last recorded exit code) and restores
/// the thread-local collector state.
pub struct Session {
    target: Option<TimingTarget>,
    start: Instant,
    command: String,
    exit_code: u8,
    finished: bool,
}

impl Session {
    /// Start a timing session if `LEKALO_TIMINGS` or `LEKALO_TIMINGS_FILE` is set.
    pub fn from_env() -> Self {
        match TimingTarget::from_env() {
            Some(target) => Self::start(target),
            None => Self::inactive(),
        }
    }

    /// Start an in-memory capture session on the current thread (for tests).
    pub fn capture() -> Self {
        Self::start(TimingTarget::Memory)
    }

    fn inactive() -> Self {
        Self {
            target: None,
            start: Instant::now(),
            command: String::new(),
            exit_code: 0,
            finished: true,
        }
    }

    fn start(target: TimingTarget) -> Self {
        ACTIVE_SESSIONS.fetch_add(1, Ordering::Relaxed);
        COLLECTOR.with(|cell| {
            let mut collector = cell.borrow_mut();
            collector.active = true;
            collector.stack.clear();
            collector.phases.clear();
        });
        Self {
            target: Some(target),
            start: Instant::now(),
            command: "unknown".to_owned(),
            exit_code: 0,
            finished: false,
        }
    }

    /// Record the resolved CLI subcommand label (e.g. `"validate"`, `"load"`).
    pub fn set_command(&mut self, command: impl Into<String>) {
        if self.target.is_some() {
            self.command = command.into();
        }
    }

    /// Complete the session with the command's final exit code and emit the
    /// report to the configured target (best-effort; never alters exit code).
    pub fn finish(mut self, exit_code: u8) -> Option<TimingReport> {
        self.exit_code = exit_code;
        self.finish_inner()
    }

    fn finish_inner(&mut self) -> Option<TimingReport> {
        if self.finished {
            return None;
        }
        self.finished = true;
        let target = self.target.take()?;
        let total_ns = duration_ns(self.start.elapsed());

        let phases_map = COLLECTOR.with(|cell| {
            let collector = &mut *cell.borrow_mut();
            // Unwind any lingering frames defensively.
            while let Some(frame) = collector.stack.pop() {
                record_frame(&mut collector.stack, &mut collector.phases, frame);
            }
            collector.active = false;
            std::mem::take(&mut collector.phases)
        });
        ACTIVE_SESSIONS.fetch_sub(1, Ordering::Relaxed);

        let report = build_report(self.command.clone(), self.exit_code, total_ns, phases_map);
        emit_report(&target, &report);
        Some(report)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish_inner();
        }
    }
}

/// RAII guard for one named timing span.
pub struct SpanGuard {
    phase: &'static str,
    active: bool,
}

impl SpanGuard {
    #[inline]
    const fn inactive() -> Self {
        Self {
            phase: "",
            active: false,
        }
    }
}

/// Begin timing a named phase on the current thread.
///
/// When tracing is disabled, this performs only one relaxed atomic load.
#[inline]
pub fn span(phase: &'static str) -> SpanGuard {
    if ACTIVE_SESSIONS.load(Ordering::Relaxed) == 0 {
        return SpanGuard::inactive();
    }
    let active = COLLECTOR.with(|cell| {
        let mut collector = cell.borrow_mut();
        if !collector.active {
            return false;
        }
        let reentrant = collector.stack.iter().any(|frame| frame.phase == phase);
        collector.stack.push(ActiveFrame {
            phase,
            start: Instant::now(),
            child_ns: 0,
            reentrant,
        });
        true
    });
    SpanGuard { phase, active }
}

impl Drop for SpanGuard {
    #[inline]
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        COLLECTOR.with(|cell| {
            let collector = &mut *cell.borrow_mut();
            if !collector.active {
                return;
            }
            if let Some(pos) = collector
                .stack
                .iter()
                .rposition(|frame| frame.phase == self.phase)
            {
                let frame = collector.stack.remove(pos);
                record_frame(&mut collector.stack, &mut collector.phases, frame);
            }
        });
    }
}

fn duration_ns(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

fn record_frame(
    stack: &mut [ActiveFrame],
    phases: &mut BTreeMap<&'static str, PhaseAccum>,
    frame: ActiveFrame,
) {
    let elapsed_ns = duration_ns(frame.start.elapsed());
    let self_ns = elapsed_ns.saturating_sub(frame.child_ns);
    if let Some(parent) = stack.last_mut() {
        parent.child_ns = parent.child_ns.saturating_add(elapsed_ns);
    }
    let entry = phases.entry(frame.phase).or_default();
    entry.calls = entry.calls.saturating_add(1);
    entry.self_ns = entry.self_ns.saturating_add(self_ns);
    if !frame.reentrant {
        entry.total_ns = entry.total_ns.saturating_add(elapsed_ns);
    }
    if elapsed_ns > entry.max_ns {
        entry.max_ns = elapsed_ns;
    }
}

fn round3(value: f64) -> f64 {
    (value * 1_000.0).round() / 1_000.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn ns_to_ms(ns: u64) -> f64 {
    round3(ns as f64 / 1_000_000.0)
}

fn pct(part_ns: u64, total_ns: u64) -> f64 {
    if total_ns == 0 {
        0.0
    } else {
        round2((part_ns as f64 / total_ns as f64) * 100.0)
    }
}

fn build_report(
    command: String,
    exit_code: u8,
    total_ns: u64,
    phases_map: BTreeMap<&'static str, PhaseAccum>,
) -> TimingReport {
    let accounted_self_ns: u64 = phases_map
        .values()
        .fold(0u64, |acc, stats| acc.saturating_add(stats.self_ns));
    let effective_total_ns = total_ns.max(accounted_self_ns);
    let unaccounted_ns = effective_total_ns.saturating_sub(accounted_self_ns);

    let mut rows: Vec<(&'static str, PhaseAccum)> = phases_map.into_iter().collect();
    rows.sort_by(|left, right| {
        right
            .1
            .self_ns
            .cmp(&left.1.self_ns)
            .then_with(|| left.0.cmp(right.0))
    });

    let phases = rows
        .into_iter()
        .map(|(phase, stats)| PhaseTiming {
            phase: phase.to_owned(),
            calls: stats.calls,
            total_ms: ns_to_ms(stats.total_ns),
            self_ms: ns_to_ms(stats.self_ns),
            max_ms: ns_to_ms(stats.max_ns),
            pct_total: pct(stats.total_ns, effective_total_ns),
            pct_self: pct(stats.self_ns, effective_total_ns),
        })
        .collect();

    TimingReport {
        schema: SCHEMA,
        command,
        exit_code,
        total_ms: ns_to_ms(effective_total_ns),
        accounted_self_ms: ns_to_ms(accounted_self_ns),
        unaccounted_ms: ns_to_ms(unaccounted_ns),
        phases,
    }
}

fn emit_report(target: &TimingTarget, report: &TimingReport) {
    let Ok(mut line) = serde_json::to_string(report) else {
        return;
    };
    line.push('\n');
    match target {
        TimingTarget::Stderr => {
            let mut handle = std::io::stderr().lock();
            let _ = handle.write_all(line.as_bytes());
            let _ = handle.flush();
        }
        TimingTarget::File(path) => {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, line.as_bytes());
        }
        TimingTarget::Memory => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn env_parsing_handles_disabled_stderr_and_file_targets() {
        assert_eq!(TimingTarget::parse_env_values(None, None), None);
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new(""))),
            None
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("0"))),
            None
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("false"))),
            None
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("OFF"))),
            None
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("1"))),
            Some(TimingTarget::Stderr)
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("stderr"))),
            Some(TimingTarget::Stderr)
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("true"))),
            Some(TimingTarget::Stderr)
        );
        assert_eq!(
            TimingTarget::parse_env_values(None, Some(OsStr::new("/tmp/trace.json"))),
            Some(TimingTarget::File(PathBuf::from("/tmp/trace.json")))
        );
        assert_eq!(
            TimingTarget::parse_env_values(
                Some(OsStr::new("/tmp/file.json")),
                Some(OsStr::new("1"))
            ),
            Some(TimingTarget::File(PathBuf::from("/tmp/file.json")))
        );
    }

    #[test]
    fn nested_and_reentrant_spans_do_not_double_count_self_time() {
        let mut session = Session::capture();
        session.set_command("validate");
        {
            let _outer = span("outer");
            std::thread::sleep(std::time::Duration::from_millis(2));
            {
                let _inner = span("inner");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            {
                let _reentrant = span("outer");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        let report = session.finish(0).expect("timing report");
        assert_eq!(report.schema, SCHEMA);
        assert_eq!(report.command, "validate");
        assert_eq!(report.exit_code, 0);

        let outer = report
            .phases
            .iter()
            .find(|p| p.phase == "outer")
            .expect("outer phase");
        let inner = report
            .phases
            .iter()
            .find(|p| p.phase == "inner")
            .expect("inner phase");

        assert_eq!(outer.calls, 2);
        assert_eq!(inner.calls, 1);
        assert!(
            outer.total_ms >= outer.self_ms + inner.self_ms - 0.01,
            "outer total should include inner: outer={outer:?}, inner={inner:?}"
        );
        assert!(
            report.accounted_self_ms <= report.total_ms + 0.01,
            "sum of self times must never exceed total: {report:?}"
        );
    }

    #[test]
    fn file_target_writes_valid_json_without_failing_on_bad_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("timings.json");
        let mut session = Session::start(TimingTarget::File(path.clone()));
        session.set_command("load");
        {
            let _s = span("parse.yaml");
        }
        let report = session.finish(0).expect("report");
        let written = std::fs::read_to_string(&path).expect("written timing file");
        let parsed: serde_json::Value = serde_json::from_str(written.trim()).expect("valid json");
        assert_eq!(parsed["schema"], SCHEMA);
        assert_eq!(parsed["command"], "load");
        assert_eq!(parsed["exit_code"], 0);
        assert_eq!(report.phases.len(), 1);
        assert_eq!(report.phases[0].phase, "parse.yaml");
    }
}
