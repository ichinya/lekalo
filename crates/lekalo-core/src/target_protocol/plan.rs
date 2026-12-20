//! Declared output plans and their verification against the project
//! (issue #27).
//!
//! A planning exchange (`generate` with `dry_run: true`, or `plan-clean`)
//! produces the declared output plan: the exact logical paths, the action,
//! and for `create`/`replace` the SHA-256 of the exact resulting bytes. An
//! apply exchange must reproduce the identical plan (deterministic
//! adapters make plans reproducible; nothing persists between the two
//! child processes), and after the child exits core verifies the observed
//! project state against the plan: every declared write matches the
//! declared digest, every declared deletion is gone, and nothing else
//! inside the declared write scopes changed. Dry-run exchanges must change
//! nothing at all.

use std::collections::BTreeMap;

use super::scopes;
use super::wire::{plan_id, WriteAction, WriteEntry};

/// SHA-256 of arbitrary bytes as lowercase hex (no prefix).
#[doc(hidden)]
pub fn sha256_hex(bytes: &[u8]) -> String {
    crate::digest::sha256_hex(bytes)
}

/// A snapshot of one write scope: logical path to observed content digest.
/// Directories have a distinct marker. Unreadable, oversized and special
/// entries refuse the snapshot; unknown content never proves equality.
pub type Snapshot = BTreeMap<String, String>;

/// Inspect every entry in a private scoped view, including empty directories.
pub(super) fn snapshot_all(fs: &crate::project_fs::Fs) -> Result<Snapshot, SnapshotRejection> {
    let mut out = Snapshot::new();
    let entries = bounded_entries(fs, "")?;
    walk_entries(fs, "", &entries, &mut out, &mut 0, true, &[])?;
    Ok(out)
}

/// Directory identity cannot be confused with a file digest.
const DIRECTORY: &str = "directory";

/// Observe one declared scope: recursive scopes walk their root, exact
/// scopes record the single named file. A scope over a not-yet-existing
/// root observes nothing.
///
/// Refuses when the scope holds more entries than the verification bound:
/// an unverifiable scope is a policy refusal, never a silent pass.
/// Observe one declared scope and record its files into the snapshot.
pub fn snapshot_scope(
    fs: &crate::project_fs::Fs,
    scope: &str,
    out: &mut Snapshot,
) -> Result<(), SnapshotRejection> {
    snapshot_scope_bounded(fs, scope, out, &mut 0, false, &[])
}

fn snapshot_scope_bounded(
    fs: &crate::project_fs::Fs,
    scope: &str,
    out: &mut Snapshot,
    bytes: &mut usize,
    read: bool,
    exclusions: &[String],
) -> Result<(), SnapshotRejection> {
    let valid = if read {
        scopes::is_read_scope(scope)
    } else {
        scopes::is_scope(scope)
    };
    if !valid {
        return Err(SnapshotRejection::scope(
            None,
            ScopeRejectionReason::Grammar,
        ));
    }
    if excluded(scope.strip_suffix("/**").unwrap_or(scope), exclusions) {
        return Ok(());
    }
    let parts: Vec<&str> = scope.split('/').collect();
    let recursive = parts.last() == Some(&"**");
    let (dir, name) = match parts.split_last() {
        Some((last, head)) => (head.join("/"), *last),
        None => {
            return Err(SnapshotRejection::scope(
                None,
                ScopeRejectionReason::Grammar,
            ))
        }
    };
    if recursive {
        if name != "**" {
            return Err(SnapshotRejection::scope(
                None,
                ScopeRejectionReason::Grammar,
            ));
        }
        // A scope over a not-yet-existing root observes nothing; any other
        // refusal (non-directory root, symlinked root/ancestor, unreadable
        // entry) is an unverifiable scope, never a silent pass.
        match bounded_entries(fs, &dir) {
            Ok(entries) => {
                out.insert(dir.clone(), DIRECTORY.to_owned());
                walk_entries(fs, &dir, &entries, out, bytes, read, exclusions)?;
            }
            Err(SnapshotRejection::Missing) => {}
            Err(SnapshotRejection::Io) if !dir.is_empty() => {
                return Err(diagnose_unopenable_dir(fs, &dir));
            }
            Err(error) => return Err(error),
        }
    } else {
        let logical = if dir.is_empty() {
            name.to_owned()
        } else {
            format!("{dir}/{name}")
        };
        match fs.entry_type(&dir, name) {
            Ok(crate::project_fs::EntryType::File) => record_file(fs, &logical, out, bytes)?,
            Err(crate::project_fs::FsErrorKind::NotFound) => {}
            Ok(crate::project_fs::EntryType::Symlink) => {
                return Err(SnapshotRejection::scope(
                    Some(logical),
                    ScopeRejectionReason::Symlink,
                ));
            }
            Ok(crate::project_fs::EntryType::Directory) => {
                return Err(SnapshotRejection::scope(
                    Some(logical),
                    ScopeRejectionReason::EntryType,
                ));
            }
            Ok(_) => {
                return Err(SnapshotRejection::scope(
                    Some(logical),
                    ScopeRejectionReason::SpecialEntry,
                ));
            }
            Err(_) if !dir.is_empty() => {
                return Err(diagnose_unopenable_dir(fs, &dir));
            }
            Err(_) => return Err(SnapshotRejection::Io),
        }
    }
    if out.len() > super::version::MAX_SCOPED_FILES {
        return Err(SnapshotRejection::Limit);
    }
    Ok(())
}

fn excluded(path: &str, exclusions: &[String]) -> bool {
    exclusions.iter().any(|base| {
        path == base
            || path
                .strip_prefix(base.as_str())
                .is_some_and(|tail| tail.starts_with('/'))
    })
}

/// Walk one directory's already-listed entries recursively, recording every
/// regular file.
fn walk_entries(
    fs: &crate::project_fs::Fs,
    dir: &str,
    entries: &[(String, crate::project_fs::EntryType)],
    out: &mut Snapshot,
    bytes: &mut usize,
    read: bool,
    exclusions: &[String],
) -> Result<(), SnapshotRejection> {
    let mut spellings = std::collections::BTreeSet::new();
    for (child, kind) in entries {
        let logical = if dir.is_empty() {
            child.clone()
        } else {
            format!("{dir}/{child}")
        };
        if excluded(&logical, exclusions) {
            continue;
        }
        if read && !spellings.insert(child.to_ascii_lowercase()) {
            return Err(SnapshotRejection::scope(
                Some(logical),
                ScopeRejectionReason::CaseCollision,
            ));
        }
        let valid = if read {
            scopes::is_read_path(&logical)
        } else {
            scopes::is_logical_path(&logical)
        };
        if !valid {
            return Err(SnapshotRejection::scope(
                Some(logical),
                ScopeRejectionReason::InvalidSegment,
            ));
        }
        if out.len() >= super::version::MAX_SCOPED_FILES {
            return Err(SnapshotRejection::Limit);
        }
        match kind {
            crate::project_fs::EntryType::File => {
                record_file(fs, &logical, out, bytes)?;
            }
            crate::project_fs::EntryType::Directory => {
                out.insert(logical.clone(), DIRECTORY.to_owned());
                let nested = bounded_entries(fs, &logical)?;
                walk_entries(fs, &logical, &nested, out, bytes, read, exclusions)?;
            }
            // Symlinks and reparse points are never followed inside confined
            // scopes (read or write); callers either exclude them via
            // `exclusions` or target concrete non-symlinked directories.
            crate::project_fs::EntryType::Symlink => {
                return Err(SnapshotRejection::scope(
                    Some(logical),
                    ScopeRejectionReason::Symlink,
                ));
            }
            // Special entries (FIFOs, sockets, devices) cannot be snapshotted.
            _ => {
                return Err(SnapshotRejection::scope(
                    Some(logical),
                    ScopeRejectionReason::SpecialEntry,
                ));
            }
        }
        if out.len() > super::version::MAX_SCOPED_FILES {
            return Err(SnapshotRejection::Limit);
        }
    }
    Ok(())
}

/// Split a logical path into `(dir, name)` for the descriptor API; a
/// root-level file splits into the empty directory.
fn split_logical(logical: &str) -> Option<(String, String)> {
    match logical.rsplit_once('/') {
        Some((dir, name)) => Some((dir.to_owned(), name.to_owned())),
        None => Some((String::new(), logical.to_owned())),
    }
}

/// Record one verified digest under the aggregate 64 MiB observation cap.
fn record_file(
    fs: &crate::project_fs::Fs,
    logical: &str,
    out: &mut Snapshot,
    observed_bytes: &mut usize,
) -> Result<(), SnapshotRejection> {
    if out.contains_key(logical) {
        return Ok(());
    }
    let (dir, name) = split_logical(logical).ok_or_else(|| {
        SnapshotRejection::scope(Some(logical.to_owned()), ScopeRejectionReason::Grammar)
    })?;
    match fs.read_file_opt(&dir, &name, super::version::MAX_FILE_BYTES) {
        Ok(Some(bytes)) => {
            *observed_bytes = observed_bytes.saturating_add(bytes.len());
            if *observed_bytes > 64 * 1024 * 1024 {
                return Err(SnapshotRejection::Limit);
            }
            out.insert(logical.to_owned(), sha256_hex(&bytes));
        }
        Ok(None) => return Err(SnapshotRejection::Io),
        Err(crate::project_fs::FsErrorKind::Limit { max, found }) => {
            return Err(SnapshotRejection::FileSize {
                path: logical.to_owned(),
                found,
                limit: max as u64,
            })
        }
        Err(_) => return Err(SnapshotRejection::Io),
    }
    Ok(())
}

/// Why one scope root or walked entry could not be verified.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeRejectionReason {
    /// The scope string itself is not grammatical.
    Grammar,
    /// A walked path segment violates the read or write path grammar.
    InvalidSegment,
    /// A walked entry or scope root/ancestor is a symlink or reparse point.
    Symlink,
    /// A walked entry is neither a regular file nor a directory.
    SpecialEntry,
    /// Two entries inside the same read directory collide under ASCII case folding.
    CaseCollision,
    /// A scope root's entry type disagrees with its file/tree declaration.
    EntryType,
}

impl ScopeRejectionReason {
    /// The bounded wire token carried in diagnostic `data.detail`.
    pub const fn detail(self) -> &'static str {
        match self {
            Self::Grammar => "unverifiable-scope",
            Self::InvalidSegment => "unverifiable-scope-segment",
            Self::Symlink => "unverifiable-scope-symlink",
            Self::SpecialEntry => "unverifiable-scope-special",
            Self::CaseCollision => "unverifiable-scope-case",
            Self::EntryType => "unverifiable-scope-entry",
        }
    }
}

/// Why a scope snapshot could not be taken.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotRejection {
    /// The named root is absent; internal walks treat this as unverified.
    Missing,
    /// The scope or one of its entries violates grammar, link custody, or
    /// entry-type rules.
    Scope {
        path: Option<String>,
        reason: ScopeRejectionReason,
    },
    /// The scope holds more files than the verification bound.
    Limit,
    /// An admitted file exceeds the per-file observation budget.
    FileSize {
        path: String,
        found: u64,
        limit: u64,
    },
    /// The filesystem refused the walk.
    Io,
}

impl SnapshotRejection {
    pub(crate) fn scope(path: Option<String>, reason: ScopeRejectionReason) -> Self {
        Self::Scope { path, reason }
    }

    /// The bounded wire token carried in diagnostic data.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Missing => "verification-io",
            Self::Scope { reason, .. } => reason.detail(),
            Self::Limit | Self::FileSize { .. } => "scope-limit",
            Self::Io => "verification-io",
        }
    }
}

/// Inspect prefix segments of a directory that `bounded_entries` failed to
/// open with `Io`, so symlinked or non-directory scope roots/ancestors report
/// the exact offending logical path and reason instead of opaque `Io`.
fn diagnose_unopenable_dir(fs: &crate::project_fs::Fs, logical_dir: &str) -> SnapshotRejection {
    let mut parent = String::new();
    for segment in logical_dir.split('/') {
        let current = if parent.is_empty() {
            segment.to_owned()
        } else {
            format!("{parent}/{segment}")
        };
        match fs.entry_type(&parent, segment) {
            Ok(crate::project_fs::EntryType::Directory) => {
                parent = current;
            }
            Ok(crate::project_fs::EntryType::Symlink) => {
                return SnapshotRejection::scope(Some(current), ScopeRejectionReason::Symlink);
            }
            Ok(crate::project_fs::EntryType::File) => {
                return SnapshotRejection::scope(Some(current), ScopeRejectionReason::EntryType);
            }
            Ok(_) => {
                return SnapshotRejection::scope(Some(current), ScopeRejectionReason::SpecialEntry);
            }
            Err(_) => break,
        }
    }
    SnapshotRejection::Io
}

fn bounded_entries(
    fs: &crate::project_fs::Fs,
    logical: &str,
) -> Result<Vec<(String, crate::project_fs::EntryType)>, SnapshotRejection> {
    if logical.split('/').count() > 64 {
        return Err(SnapshotRejection::Limit);
    }
    fs.entries_bounded(logical, super::version::MAX_SCOPED_FILES)
        .map_err(|error| match error {
            crate::project_fs::FsErrorKind::NotFound => SnapshotRejection::Missing,
            crate::project_fs::FsErrorKind::Limit { .. } => SnapshotRejection::Limit,
            _ => SnapshotRejection::Io,
        })
}

/// Snapshot every declared write scope in canonical order.
pub fn snapshot_scopes(
    fs: &crate::project_fs::Fs,
    write_scopes: &[String],
) -> Result<Snapshot, SnapshotRejection> {
    snapshot_with_mode(fs, write_scopes, false, &[])
}

pub(super) fn snapshot_reads(
    fs: &crate::project_fs::Fs,
    scopes: &[String],
) -> Result<Snapshot, SnapshotRejection> {
    snapshot_with_mode(fs, scopes, true, &[])
}

pub(super) fn snapshot_read_view(
    fs: &crate::project_fs::Fs,
    scopes: &[String],
    exclusions: &[String],
) -> Result<Snapshot, SnapshotRejection> {
    snapshot_with_mode(fs, scopes, true, exclusions)
}

fn snapshot_with_mode(
    fs: &crate::project_fs::Fs,
    scopes: &[String],
    read: bool,
    exclusions: &[String],
) -> Result<Snapshot, SnapshotRejection> {
    let mut out = Snapshot::new();
    let mut bytes = 0;
    for scope in scopes {
        snapshot_scope_bounded(fs, scope, &mut out, &mut bytes, read, exclusions)?;
    }
    Ok(out)
}

/// Compare two snapshots: the sorted list of paths whose digest changed,
/// appeared, or disappeared.
pub fn changed_paths(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut changed = Vec::new();
    for (path, digest) in before {
        if after.get(path) != Some(digest) {
            changed.push(path.clone());
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            changed.push(path.clone());
        }
    }
    changed.sort();
    changed.dedup();
    changed
}

/// Verify the observed project state against the declared plan after an
/// apply exchange: `create`/`replace` entries exist with the declared
/// digest, `delete` entries are gone, and the only snapshot changes are the
/// declared paths.
pub fn verify_applied(
    fs: &crate::project_fs::Fs,
    writes: &[WriteEntry],
    before: &Snapshot,
    after: &Snapshot,
) -> Result<(), super::TargetFailure> {
    validate_preconditions(writes, before)?;
    for entry in writes {
        let (dir, name) = split_logical(&entry.path)
            .ok_or_else(|| super::TargetFailure::plan_mismatch(Some(entry.path.clone()), "path"))?;
        let observed = match fs.read_file_opt(&dir, &name, super::version::MAX_FILE_BYTES) {
            Ok(opt) => Ok(opt),
            // A missing file is the absent signal, not a refusal.
            Err(crate::project_fs::FsErrorKind::NotFound) => Ok(None),
            Err(other) => Err(other),
        };
        match (&entry.action, observed) {
            (WriteAction::Delete, Ok(None)) => {}
            (WriteAction::Delete, _) => {
                return Err(super::TargetFailure::plan_mismatch(
                    Some(entry.path.clone()),
                    "not-deleted",
                ));
            }
            (_, Ok(Some(bytes))) => {
                let Some(expected) = &entry.sha256 else {
                    return Err(super::TargetFailure::plan_mismatch(
                        Some(entry.path.clone()),
                        "digest",
                    ));
                };
                let observed_digest = format!("sha256:{}", sha256_hex(&bytes));
                if &observed_digest != expected {
                    return Err(super::TargetFailure::plan_mismatch(
                        Some(entry.path.clone()),
                        "digest",
                    ));
                }
            }
            (_, Ok(None)) => {
                return Err(super::TargetFailure::plan_mismatch(
                    Some(entry.path.clone()),
                    "missing",
                ));
            }
            (_, Err(_)) => {
                return Err(super::TargetFailure::plan_mismatch(
                    Some(entry.path.clone()),
                    "verification-io",
                ));
            }
        }
    }
    let declared: std::collections::BTreeSet<&str> =
        writes.iter().map(|e| e.path.as_str()).collect();
    for path in changed_paths(before, after) {
        // Creating the parent directories needed by a declared new file is
        // the only implicit mutation allowed by a file plan.
        if !before.contains_key(&path)
            && after.get(&path).is_some_and(|kind| kind == DIRECTORY)
            && writes.iter().any(|entry| {
                entry.action != WriteAction::Delete && entry.path.starts_with(&format!("{path}/"))
            })
        {
            continue;
        }
        if !declared.contains(path.as_str()) {
            return Err(super::TargetFailure::plan_mismatch(
                Some(path),
                "undeclared",
            ));
        }
    }
    Ok(())
}

/// Check action meaning before launching the applying child. A create can
/// never overwrite; replace/delete require an observed regular file.
pub fn validate_preconditions(
    writes: &[WriteEntry],
    before: &Snapshot,
) -> Result<(), super::TargetFailure> {
    for entry in writes {
        let previous = before.get(&entry.path);
        let valid = match entry.action {
            WriteAction::Create => previous.is_none(),
            WriteAction::Replace | WriteAction::Delete => {
                previous.is_some_and(|value| value != DIRECTORY)
            }
        };
        if !valid {
            return Err(super::TargetFailure::plan_mismatch(
                Some(entry.path.clone()),
                "precondition",
            ));
        }
    }
    Ok(())
}

/// Whether two plan renderings are the identical plan: same length, same
/// order, same paths, actions, and digests.
pub fn plans_equal(a: &[WriteEntry], b: &[WriteEntry]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.path == y.path && x.action == y.action && x.sha256 == y.sha256)
}

/// The deterministic identifier of one plan.
pub fn plan_identity(entries: &[WriteEntry]) -> String {
    plan_id(entries)
}

/// Whether the logical path sits inside at least one declared scope.
pub fn covered_by(path: &str, scopes_list: &[String]) -> bool {
    scopes_list
        .iter()
        .any(|scope| scopes::scope_covers(scope, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_exclusions_apply_before_observing_a_file_or_tree() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("src/Assets")).unwrap();
        std::fs::write(project.path().join("src/App.src"), b"source").unwrap();
        let limit = super::super::version::MAX_FILE_BYTES as u64;
        let found = limit + 17;
        let path = "src/Assets/large.bin";
        std::fs::File::create(project.path().join(path))
            .unwrap()
            .set_len(found)
            .unwrap();
        let fs = crate::project_fs::Fs::open(project.path()).unwrap();
        let scopes = ["src/**".into(), "src/App.src".into(), path.into()];
        assert_eq!(
            snapshot_read_view(&fs, &scopes, &[]),
            Err(SnapshotRejection::FileSize {
                path: path.into(),
                found,
                limit
            })
        );
        for exclude in [path, "src/Assets"] {
            let snapshot = snapshot_read_view(&fs, &scopes, &[exclude.into()]).unwrap();
            assert!(!snapshot.contains_key(path));
            assert_eq!(snapshot["src/App.src"], sha256_hex(b"source"));
        }
    }

    #[test]
    fn snapshots_bound_directory_depth_and_enumeration_before_recursing() {
        let project = tempfile::tempdir().unwrap();
        let mut directory = project.path().join("out");
        std::fs::create_dir(&directory).unwrap();
        for _ in 0..64 {
            directory = directory.join("x");
            std::fs::create_dir(&directory).unwrap();
        }
        let fs = crate::project_fs::Fs::open(project.path()).unwrap();
        assert_eq!(
            snapshot_scopes(&fs, &["out/**".into()]),
            Err(SnapshotRejection::Limit)
        );
        let wide = tempfile::tempdir().unwrap();
        std::fs::write(wide.path().join("one"), b"1").unwrap();
        std::fs::write(wide.path().join("two"), b"2").unwrap();
        let fs = crate::project_fs::Fs::open(wide.path()).unwrap();
        assert!(matches!(
            fs.entries_bounded("", 1),
            Err(crate::project_fs::FsErrorKind::Limit { max: 1, .. })
        ));
        assert_eq!(fs.entries_bounded("", 2).unwrap().len(), 2);
    }

    #[test]
    fn sha256_matches_the_known_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn plan_equality_is_exact_and_order_sensitive() {
        let entry = |path: &str, digest: Option<&str>| WriteEntry {
            path: path.to_owned(),
            action: WriteAction::Create,
            sha256: digest.map(str::to_owned),
        };
        let a = vec![
            entry("a.ts", Some("sha256:00")),
            entry("b.ts", Some("sha256:01")),
        ];
        let same = vec![
            entry("a.ts", Some("sha256:00")),
            entry("b.ts", Some("sha256:01")),
        ];
        let reordered = vec![
            entry("b.ts", Some("sha256:01")),
            entry("a.ts", Some("sha256:00")),
        ];
        assert!(plans_equal(&a, &same));
        assert!(!plans_equal(&a, &reordered));
    }

    #[test]
    fn changed_paths_report_both_sides() {
        let mut before = Snapshot::new();
        before.insert("a".to_owned(), "1".to_owned());
        before.insert("b".to_owned(), "2".to_owned());
        let mut after = Snapshot::new();
        after.insert("a".to_owned(), "1".to_owned());
        after.insert("b".to_owned(), "x".to_owned());
        after.insert("c".to_owned(), "3".to_owned());
        assert_eq!(changed_paths(&before, &after), ["b", "c"]);
    }

    #[test]
    fn scoped_npm_read_views_stage_cleanly_and_report_offending_segment_or_symlink() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("node_modules/@scope/pkg/dist")).unwrap();
        std::fs::write(
            project
                .path()
                .join("node_modules/@scope/pkg/dist/index.d.ts"),
            b"export declare const answer: number;\n",
        )
        .unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(
            project.path().join("src/index.ts"),
            b"import { answer } from '@scope/pkg';\nexport const x = answer;\n",
        )
        .unwrap();

        let fs = crate::project_fs::Fs::open(project.path()).unwrap();
        // Targeted scoped npm root and whole node_modules both succeed without symlinks.
        let targeted = snapshot_read_view(
            &fs,
            &["src/**".into(), "node_modules/@scope/pkg/**".into()],
            &[],
        )
        .unwrap();
        assert_eq!(
            targeted["node_modules/@scope/pkg/dist/index.d.ts"],
            sha256_hex(b"export declare const answer: number;\n")
        );
        let broad = snapshot_read_view(&fs, &["node_modules/**".into()], &[]).unwrap();
        assert!(broad.contains_key("node_modules/@scope/pkg/dist/index.d.ts"));

        // Write scopes still reject `@scope` segments strictly.
        assert_eq!(
            snapshot_scopes(&fs, &["node_modules/@scope/pkg/**".into()]),
            Err(SnapshotRejection::scope(
                None,
                ScopeRejectionReason::Grammar
            ))
        );
        assert_eq!(
            snapshot_scopes(&fs, &["node_modules/**".into()]),
            Err(SnapshotRejection::scope(
                Some("node_modules/@scope".into()),
                ScopeRejectionReason::InvalidSegment,
            ))
        );

        // An invalid segment inside a read scope reports the exact path and reason.
        std::fs::create_dir_all(project.path().join("node_modules/bad$pkg")).unwrap();
        std::fs::write(project.path().join("node_modules/bad$pkg/a.js"), b"x").unwrap();
        assert_eq!(
            snapshot_read_view(&fs, &["node_modules/**".into()], &[]),
            Err(SnapshotRejection::scope(
                Some("node_modules/bad$pkg".into()),
                ScopeRejectionReason::InvalidSegment,
            ))
        );
        // Excluding the offending subtree lets the rest of node_modules succeed.
        let excluded_bad = snapshot_read_view(
            &fs,
            &["node_modules/**".into()],
            &["node_modules/bad$pkg".into()],
        )
        .unwrap();
        assert!(excluded_bad.contains_key("node_modules/@scope/pkg/dist/index.d.ts"));
        std::fs::remove_dir_all(project.path().join("node_modules/bad$pkg")).unwrap();

        // A symlink inside node_modules/.bin is refused fail-closed with path + symlink reason
        // unless excluded or bypassed by targeting node_modules/@scope/pkg directly.
        std::fs::create_dir_all(project.path().join("node_modules/.bin")).unwrap();
        let link_path = project.path().join("node_modules/.bin/tool");
        #[cfg(unix)]
        let linked =
            std::os::unix::fs::symlink("../@scope/pkg/dist/index.d.ts", &link_path).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(
            project
                .path()
                .join("node_modules/@scope/pkg/dist/index.d.ts"),
            &link_path,
        )
        .is_ok();
        if linked {
            assert_eq!(
                snapshot_read_view(&fs, &["node_modules/**".into()], &[]),
                Err(SnapshotRejection::scope(
                    Some("node_modules/.bin/tool".into()),
                    ScopeRejectionReason::Symlink,
                ))
            );
            let with_exclusion = snapshot_read_view(
                &fs,
                &["node_modules/**".into()],
                &["node_modules/.bin".into()],
            )
            .unwrap();
            assert!(with_exclusion.contains_key("node_modules/@scope/pkg/dist/index.d.ts"));
            let targeted_only =
                snapshot_read_view(&fs, &["node_modules/@scope/pkg/**".into()], &[]).unwrap();
            assert!(targeted_only.contains_key("node_modules/@scope/pkg/dist/index.d.ts"));
        }

        // A symlinked directory scope root reports its exact logical path and Symlink reason.
        let dir_link = project.path().join("node_modules/@scope/linked");
        #[cfg(unix)]
        let dir_linked = std::os::unix::fs::symlink("pkg", &dir_link).is_ok();
        #[cfg(windows)]
        let dir_linked = std::os::windows::fs::symlink_dir(
            project.path().join("node_modules/@scope/pkg"),
            &dir_link,
        )
        .is_ok();
        if dir_linked {
            assert_eq!(
                snapshot_read_view(&fs, &["node_modules/@scope/linked/**".into()], &[]),
                Err(SnapshotRejection::scope(
                    Some("node_modules/@scope/linked".into()),
                    ScopeRejectionReason::Symlink,
                ))
            );
        }
    }
}
