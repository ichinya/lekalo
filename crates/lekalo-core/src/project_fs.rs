//! Capability-safe project filesystem access for the loader.
//!
//! This layer ports the accepted #4 physical rules (`scripts/check-structure.mjs`)
//! into the loader's own read path and provides descriptor-relative,
//! no-follow reads on Unix and reparse-checked component reads on Windows.
//! It never writes, never reads `.lekalo/**` as model input, and fails
//! closed on every enumeration, metadata, or read error.

use std::path::{Component, Path, PathBuf};

/// Package paths may contain a current-directory component. Callers that
/// require canonical paths must additionally reject it.
pub fn is_relative_package_path(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.contains(['\\', ':', '\0'])
        && !s.starts_with('/')
        && s.split('/').all(|p| !p.is_empty() && p != "..")
        && Path::new(s)
            .components()
            .all(|p| matches!(p, Component::Normal(_) | Component::CurDir))
}

/// Maximum directory depth accepted while scanning a governed tree.
pub const MAX_WALK_DEPTH: usize = 64;

/// Maximum entries accepted across one governed-tree scan.
pub const MAX_WALK_ENTRIES: usize = 10_000;

/// Maximum directory entries inspected when verifying exact path casing.
const MAX_CASE_PROBE_ENTRIES: usize = 65_536;

/// Exact-case lookup result for one project-relative path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CaseMatch {
    /// Every path segment matches its exact on-disk spelling with no
    /// different-case sibling in the same directory.
    Exact,
    /// At least one segment does not exist on disk and has no different-case
    /// sibling.
    Missing,
    /// At least one segment is absent in its requested case, while a
    /// different-case entry with the same ASCII-folded name exists.
    CaseMismatch,
    /// At least one segment exists in its requested case and a different-case
    /// sibling also exists in the same directory.
    Ambiguous,
}

/// `FILE_ATTRIBUTE_REPARSE_POINT` — every Windows reparse point (symlink,
/// junction, mount point) must be rejected on sight.
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// The optional definition-kind file stems inside a module directory.
pub const KIND_STEMS: [&str; 7] = [
    "entities",
    "commands",
    "queries",
    "policies",
    "events",
    "scenarios",
    "bindings",
];

/// `module.yaml` plus every kind stem: the closed module file set.
pub const MODULE_STEMS: [&str; 8] = [
    "module",
    "entities",
    "commands",
    "queries",
    "policies",
    "events",
    "scenarios",
    "bindings",
];

/// Physical entry classification used by the structure scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryType {
    File,
    Directory,
    Symlink,
    Special,
}

/// One stable structure reason: a `structure.*` code plus an optional
/// logical project-relative path.
#[derive(Clone, Debug, PartialEq)]
pub struct StructureReason {
    pub code: &'static str,
    pub path: Option<String>,
}

impl StructureReason {
    pub const fn new(code: &'static str) -> Self {
        Self { code, path: None }
    }

    pub fn at(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

/// The module directory names and target stems found by validation.
#[derive(Clone, Debug)]
pub struct StructureReport {
    pub modules: Vec<String>,
    pub targets: Vec<String>,
}

/// Terminal outcome of the structure validation pass.
#[derive(Clone, Debug)]
pub enum StructureOutcome {
    Valid(StructureReport),
    Invalid(Vec<StructureReason>),
    Denied(Vec<StructureReason>),
}

/// Fail-closed filesystem error class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsErrorKind {
    /// Any non-missing I/O or metadata failure.
    Io,
    /// The entry does not exist; the only legal "absent" signal.
    NotFound,
    /// A read exceeded its byte limit.
    Limit { max: usize, found: u64 },
}

/// Whether raw metadata identifies a symlink or Windows reparse point.
fn metadata_is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(unix)]
    {
        metadata.file_type().is_symlink()
    }
}

/// Whether one path's raw metadata identifies a link (symlink or
/// Windows reparse point): the shared physical-custody predicate for
/// shells that read governed trees outside the loader itself.
pub fn metadata_is_physical_link(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || metadata_is_link(metadata)
}

/// The hard-link count of one file, for physical-custody checks: a
/// second link means the bytes live outside the governed tree as
/// well. Windows has no stable link count in std, so the file is
/// opened and `nNumberOfLinks` is read through
/// `GetFileInformationByHandle` (the accepted run-history pattern):
/// a count that cannot be read is `None` — the check is verifiable
/// or the caller refuses, never assumes. Unix reads `nlink`.
pub fn windows_link_count(path: &std::path::Path) -> Option<u32> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let file = std::fs::File::open(path).ok()?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        if ok == 0 {
            return None;
        }
        Some(info.nNumberOfLinks)
    }
    #[cfg(unix)]
    {
        let _ = path;
        None
    }
}

/// The Unix hard-link count of one file (`nlink`), the physical-custody
/// counterpart of [`windows_link_count`].
#[cfg(unix)]
pub fn unix_link_count(metadata: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(metadata.nlink() as u32)
}

/// Ports `checkPathGrammar`: the closed project-relative path grammar.
///
/// Returns the first stable `structure.*` violation code, or `None` when the
/// path is portable. Classification order matches the checker exactly.
pub fn path_violation(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("structure.path-empty");
    }
    if !is_nfc(path) {
        return Some("structure.path-not-nfc");
    }
    if path.starts_with('/') || path.starts_with("\\\\") || path.starts_with("//") {
        return Some("structure.path-absolute");
    }
    if starts_with_drive_or_scheme(path) || path.starts_with('~') {
        return Some("structure.path-absolute");
    }
    if path.contains('\\') || contains_percent_escape(path) || path.contains(':') {
        return Some("structure.path-escape");
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment.len() > 64 {
            return Some("structure.path-segment");
        }
        if segment == "." || segment == ".." || segment.ends_with('.') || segment.ends_with(' ') {
            return Some("structure.path-traversal");
        }
        if is_dos_device(segment) {
            return Some("structure.path-device");
        }
        if contains_short_name(segment) {
            return Some("structure.path-short-name");
        }
        if segment.chars().any(|c| c.is_ascii_uppercase()) {
            return Some("structure.path-case");
        }
        if !segment_is_portable(segment) {
            return Some("structure.path-segment");
        }
    }
    None
}

/// The closed `artifactRef` grammar of the portability contracts
/// (`portability-evidence/v0.8.0` and `portability-targets/v0.8.0`):
/// a bounded project-relative reference whose every segment starts and
/// ends with `[a-z0-9]`, carries only `[a-z0-9._-]`, spans at most 64
/// characters, and is never a DOS-device stem (device name with any
/// extension). This mirrors the published Draft 2020-12 pattern exactly
/// — decoder/schema parity in both directions — and it is strictly
/// narrower than [`path_violation`], which stays the grammar of the
/// filesystem layer regardless: every reference this grammar admits is
/// also a portable project path, so the confined reads never loosen.
pub fn artifact_ref_violation(reference: &str) -> Option<&'static str> {
    if reference.is_empty() || reference.len() > 256 {
        return Some("structure.artifact-ref-length");
    }
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let portable = |c: char| alnum(c) || matches!(c, '.' | '_' | '-');
    for segment in reference.split('/') {
        if segment.is_empty() || segment.len() > 64 {
            return Some("structure.artifact-ref-length");
        }
        if is_dos_device(segment) {
            return Some("structure.artifact-ref-device");
        }
        let first = segment.chars().next().expect("non-empty segment");
        let last = segment.chars().next_back().expect("non-empty segment");
        if !alnum(first) || !alnum(last) || !segment.chars().all(portable) {
            return Some("structure.artifact-ref-segment");
        }
    }
    None
}

/// Ports `checkSelectionGrammar`: the invocation-relative root selector
/// grammar.
pub fn selection_violation(selector: &str) -> Option<&'static str> {
    if selector.is_empty() {
        return Some("structure.selection-empty");
    }
    if !is_nfc(selector) || selector.chars().any(is_control_char) {
        return Some("structure.selection-segment");
    }
    if selector.starts_with('/')
        || selector.starts_with("\\\\")
        || selector.starts_with("//")
        || selector.starts_with('~')
    {
        return Some("structure.selection-absolute");
    }
    if starts_with_drive_or_scheme(selector) {
        return Some("structure.selection-absolute");
    }
    if selector.contains('\\') || contains_percent_escape(selector) || selector.contains(':') {
        return Some("structure.selection-escape");
    }
    if selector == "." {
        return None;
    }
    let trimmed = selector.strip_prefix("./").unwrap_or(selector);
    for segment in trimmed.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with('.')
            || segment.ends_with(' ')
        {
            return Some("structure.selection-traversal");
        }
        if is_dos_device(segment) {
            return Some("structure.selection-device");
        }
        if contains_short_name(segment) {
            return Some("structure.selection-short-name");
        }
    }
    None
}

fn starts_with_drive_or_scheme(path: &str) -> bool {
    let mut chars = path.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let scheme_run = chars
        .by_ref()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '.' || *c == '-')
        .count();
    // Either `X:` (drive) or `X<run>:` (URI-style scheme).
    path.chars().nth(1) == Some(':') || path.chars().nth(1 + scheme_run) == Some(':')
}

fn is_control_char(character: char) -> bool {
    matches!(character as u32, 0x0000..=0x001F | 0x007F)
}

fn contains_percent_escape(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes
        .windows(3)
        .any(|w| w[0] == b'%' && w[1].is_ascii_hexdigit() && w[2].is_ascii_hexdigit())
}

fn contains_short_name(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes
        .windows(2)
        .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

fn segment_is_portable(segment: &str) -> bool {
    let mut chars = segment.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() || first == '_' => {}
        _ => return false,
    }
    chars.count() <= 63
        && segment.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-'
        })
}

/// Unicode NFC acceptance (the raw spelling must already be NFC).
fn is_nfc(text: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    text.chars().nfc().eq(text.chars())
}

/// DOS device detection after NFKC compatibility normalization, matching the
/// checker's closed device list (device name with any extension).
fn is_dos_device(segment: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    const DOS_DEVICES: [&str; 25] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CONIN$",
        "CONOUT$", "CLOCK$",
    ];
    let normalized: String = segment.chars().nfkc().collect();
    let base = normalized.split('.').next().unwrap_or("");
    let upper = base.to_uppercase();
    DOS_DEVICES.contains(&upper.as_str())
}

/// Split a logical POSIX path into segments (empty logical path = root).
fn logical_segments(logical: &str) -> impl Iterator<Item = &str> {
    logical.split('/').filter(|segment| !segment.is_empty())
}

/// Shared sort helper: entries are ordered by raw byte order of their names.
pub fn sort_names(entries: &mut [(String, EntryType)]) {
    entries.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
}

#[cfg(unix)]
mod imp {
    use super::{EntryType, FsErrorKind};
    use rustix::fd::OwnedFd;
    use rustix::fs::{openat, statat, AtFlags, Dir, FileType, Mode, OFlags};
    use rustix::io::Errno;
    use std::path::Path;

    /// Root directory handle: an O_NOFOLLOW|O_DIRECTORY descriptor.
    pub struct FsInner {
        root_fd: OwnedFd,
    }

    fn classify(file_type: FileType) -> EntryType {
        if file_type.is_file() {
            EntryType::File
        } else if file_type.is_dir() {
            EntryType::Directory
        } else if file_type.is_symlink() {
            EntryType::Symlink
        } else {
            EntryType::Special
        }
    }

    fn error_of(errno: Errno) -> FsErrorKind {
        if errno == Errno::NOENT {
            FsErrorKind::NotFound
        } else {
            FsErrorKind::Io
        }
    }

    const DIR_OPEN: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    impl super::Fs {
        pub fn open(root: &Path) -> Result<Self, FsErrorKind> {
            let root_fd =
                openat(rustix::fs::CWD, root, DIR_OPEN, Mode::empty()).map_err(error_of)?;
            Ok(Self {
                inner: FsInner { root_fd },
            })
        }

        /// Open a directory descriptor for a logical path ("" = root).
        ///
        /// Every component is opened `openat`-relative with `O_NOFOLLOW`, so
        /// a component swapped for a symlink mid-walk fails closed instead
        /// of escaping the root.
        fn dir_handle(&self, logical: &str) -> Result<OwnedFd, FsErrorKind> {
            let mut current = self
                .inner
                .root_fd
                .try_clone()
                .map_err(|_| FsErrorKind::Io)?;
            for segment in super::logical_segments(logical) {
                current = openat(&current, segment, DIR_OPEN, Mode::empty()).map_err(error_of)?;
            }
            Ok(current)
        }

        pub fn entry_type(&self, logical_dir: &str, name: &str) -> Result<EntryType, FsErrorKind> {
            let dir = self.dir_handle(logical_dir)?;
            let stat = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(error_of)?;
            Ok(classify(FileType::from_raw_mode(stat.st_mode)))
        }

        pub fn entries(&self, logical_dir: &str) -> Result<Vec<(String, EntryType)>, FsErrorKind> {
            self.entries_bounded(logical_dir, usize::MAX)
        }

        /// Enumerate without allocating beyond the caller's entry bound.
        pub fn entries_bounded(
            &self,
            logical_dir: &str,
            max: usize,
        ) -> Result<Vec<(String, EntryType)>, FsErrorKind> {
            let dir = self.dir_handle(logical_dir)?;
            let mut handle = Dir::read_from(&dir).map_err(error_of)?;
            let mut collected = Vec::new();
            while let Some(entry) = handle.read() {
                let entry = entry.map_err(error_of)?;
                // Raw getdents yields "." and ".."; std read_dir semantics
                // (the shared contract) exclude them.
                let raw = entry.file_name();
                if raw.to_bytes() == b"." || raw.to_bytes() == b".." {
                    continue;
                }
                if collected.len() >= max {
                    return Err(FsErrorKind::Limit {
                        max,
                        found: collected.len() as u64 + 1,
                    });
                }
                let name = raw.to_str().map_err(|_| FsErrorKind::Io)?.to_owned();
                let entry_type = match entry.file_type() {
                    FileType::Unknown => {
                        // d_type unknown on this filesystem: resolve with a
                        // no-follow statat instead of guessing.
                        let stat = statat(&dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
                            .map_err(error_of)?;
                        classify(FileType::from_raw_mode(stat.st_mode))
                    }
                    other => classify(other),
                };
                collected.push((name, entry_type));
            }
            super::sort_names(&mut collected);
            Ok(collected)
        }

        /// Check exact and ASCII-case-folded matches for `target` inside
        /// `logical_dir` without allocating per entry or stating unrelated
        /// entries.
        pub(crate) fn probe_entry_case(
            &self,
            logical_dir: &str,
            target: &str,
        ) -> Result<super::CaseMatch, FsErrorKind> {
            let dir = match self.dir_handle(logical_dir) {
                Ok(dir) => dir,
                Err(FsErrorKind::NotFound) => return Ok(super::CaseMatch::Missing),
                Err(other) => return Err(other),
            };
            let mut handle = Dir::read_from(&dir).map_err(error_of)?;
            let target_bytes = target.as_bytes();
            let mut exact = false;
            let mut other_case = false;
            let mut scanned = 0usize;
            while let Some(entry) = handle.read() {
                let entry = entry.map_err(error_of)?;
                let raw = entry.file_name().to_bytes();
                if raw == b"." || raw == b".." {
                    continue;
                }
                scanned += 1;
                if scanned > super::MAX_CASE_PROBE_ENTRIES {
                    return Err(FsErrorKind::Limit {
                        max: super::MAX_CASE_PROBE_ENTRIES,
                        found: scanned as u64,
                    });
                }
                if raw == target_bytes {
                    exact = true;
                } else if raw.eq_ignore_ascii_case(target_bytes) {
                    other_case = true;
                }
                if exact && other_case {
                    return Ok(super::CaseMatch::Ambiguous);
                }
            }
            Ok(match (exact, other_case) {
                (true, true) => super::CaseMatch::Ambiguous,
                (true, false) => super::CaseMatch::Exact,
                (false, true) => super::CaseMatch::CaseMismatch,
                (false, false) => super::CaseMatch::Missing,
            })
        }

        fn open_regular_file(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<std::fs::File, FsErrorKind> {
            let dir = self.dir_handle(logical_dir)?;
            let before = statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(error_of)?;
            if !FileType::from_raw_mode(before.st_mode).is_file() {
                return Err(FsErrorKind::Io);
            }
            // A multi-link inode is a hardlink alias (issue #33 r4 F3,
            // issue #19 r3 F14): a second name for the same bytes —
            // possibly outside the validated root — is not single-owner
            // in-root content, so the seam fails closed on a link count
            // above one, before and after the open.
            if before.st_nlink != 1 {
                return Err(FsErrorKind::Io);
            }
            let file = openat(
                &dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(error_of)?;
            let after = rustix::fs::fstat(&file).map_err(error_of)?;
            // Close the preflight/read window: same device, inode, type,
            // and single-owner link count.
            if after.st_dev != before.st_dev
                || after.st_ino != before.st_ino
                || !FileType::from_raw_mode(after.st_mode).is_file()
                || after.st_nlink != 1
            {
                return Err(FsErrorKind::Io);
            }
            if after.st_size as u64 > max as u64 {
                return Err(FsErrorKind::Limit {
                    max,
                    found: after.st_size as u64,
                });
            }
            Ok(std::fs::File::from(file))
        }

        pub fn read_file_opt(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<Option<Vec<u8>>, FsErrorKind> {
            super::read_limited(&self.open_regular_file(logical_dir, name, max)?, max).map(Some)
        }

        /// Read bytes and the owner execute bit through the same validated descriptor.
        pub fn read_file_with_owner_execute(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<(Vec<u8>, bool), FsErrorKind> {
            use std::os::unix::fs::PermissionsExt;
            let file = self.open_regular_file(logical_dir, name, max)?;
            let mode = || {
                file.metadata()
                    .map(|metadata| metadata.permissions().mode() & 0o100 != 0)
                    .map_err(|_| FsErrorKind::Io)
            };
            let owner_execute = mode()?;
            let bytes = super::read_limited(&file, max)?;
            if owner_execute != mode()? {
                return Err(FsErrorKind::Io);
            }
            Ok((bytes, owner_execute))
        }

        pub fn sha256_file_opt(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<Option<String>, FsErrorKind> {
            super::sha256_limited(self.open_regular_file(logical_dir, name, max)?, max).map(Some)
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{metadata_is_link, EntryType, FsErrorKind};
    use std::fs;
    use std::path::{Path, PathBuf};

    pub struct FsInner {
        root: PathBuf,
    }

    fn classify(metadata: &fs::Metadata) -> EntryType {
        if metadata_is_link(metadata) {
            EntryType::Symlink
        } else if metadata.is_dir() {
            EntryType::Directory
        } else if metadata.is_file() {
            EntryType::File
        } else {
            EntryType::Special
        }
    }

    fn error_of(error: &std::io::Error) -> FsErrorKind {
        if error.kind() == std::io::ErrorKind::NotFound {
            FsErrorKind::NotFound
        } else {
            FsErrorKind::Io
        }
    }

    /// Whether the opened handle's own metadata reports a single-owner
    /// link count (`BY_HANDLE_FILE_INFORMATION.nNumberOfLinks`, issue #33
    /// r4 F3). `false` when the volume cannot answer: the caller fails
    /// closed rather than answering "single owner" by omission.
    fn single_owner_windows(file: &fs::File) -> bool {
        use std::os::windows::io::AsRawHandle;
        let mut information = windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION {
            dwFileAttributes: 0,
            ftCreationTime: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            ftLastAccessTime: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            ftLastWriteTime: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            dwVolumeSerialNumber: 0,
            nFileSizeHigh: 0,
            nFileSizeLow: 0,
            nNumberOfLinks: 0,
            nFileIndexHigh: 0,
            nFileIndexLow: 0,
        };
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle(
                file.as_raw_handle(),
                &mut information,
            )
        };
        ok != 0 && information.nNumberOfLinks == 1
    }

    impl FsInner {
        /// Check the root and every directory component before any operation,
        /// even enumeration of an empty directory or a missing-child probe.
        fn directory(&self, logical: &str) -> Result<PathBuf, FsErrorKind> {
            let mut path = self.root.clone();
            let metadata = fs::symlink_metadata(&path).map_err(|error| error_of(&error))?;
            if classify(&metadata) != EntryType::Directory {
                return Err(FsErrorKind::Io);
            }
            for segment in super::logical_segments(logical) {
                path.push(segment);
                let metadata = fs::symlink_metadata(&path).map_err(|error| error_of(&error))?;
                if classify(&metadata) != EntryType::Directory {
                    return Err(FsErrorKind::Io);
                }
            }
            Ok(path)
        }
    }

    impl super::Fs {
        pub fn open(root: &Path) -> Result<Self, FsErrorKind> {
            let metadata = fs::symlink_metadata(root).map_err(|error| error_of(&error))?;
            if classify(&metadata) != EntryType::Directory {
                return Err(FsErrorKind::Io);
            }
            Ok(Self {
                inner: FsInner {
                    root: root.to_path_buf(),
                },
            })
        }

        pub fn entry_type(&self, logical_dir: &str, name: &str) -> Result<EntryType, FsErrorKind> {
            let mut path = self.inner.directory(logical_dir)?;
            path.push(name);
            let metadata = fs::symlink_metadata(&path).map_err(|error| error_of(&error))?;
            Ok(classify(&metadata))
        }

        pub fn entries(&self, logical_dir: &str) -> Result<Vec<(String, EntryType)>, FsErrorKind> {
            self.entries_bounded(logical_dir, usize::MAX)
        }

        /// Enumerate without allocating beyond the caller's entry bound.
        pub fn entries_bounded(
            &self,
            logical_dir: &str,
            max: usize,
        ) -> Result<Vec<(String, EntryType)>, FsErrorKind> {
            let path = self.inner.directory(logical_dir)?;
            let read = fs::read_dir(&path).map_err(|error| error_of(&error))?;
            let mut collected = Vec::new();
            for entry in read {
                if collected.len() >= max {
                    return Err(FsErrorKind::Limit {
                        max,
                        found: collected.len() as u64 + 1,
                    });
                }
                let entry = entry.map_err(|error| error_of(&error))?;
                let name = entry
                    .file_name()
                    .to_str()
                    .ok_or(FsErrorKind::Io)?
                    .to_owned();
                // std treats junctions as directories; the reparse attribute
                // is the authoritative link signal on Windows.
                let metadata =
                    fs::symlink_metadata(entry.path()).map_err(|error| error_of(&error))?;
                collected.push((name, classify(&metadata)));
            }
            super::sort_names(&mut collected);
            Ok(collected)
        }

        /// Check exact and ASCII-case-folded matches for `target` inside
        /// `logical_dir` against the on-disk NTFS entry spellings without
        /// querying metadata on unrelated entries.
        pub(crate) fn probe_entry_case(
            &self,
            logical_dir: &str,
            target: &str,
        ) -> Result<super::CaseMatch, FsErrorKind> {
            let path = match self.inner.directory(logical_dir) {
                Ok(path) => path,
                Err(FsErrorKind::NotFound) => return Ok(super::CaseMatch::Missing),
                Err(other) => return Err(other),
            };
            let read = fs::read_dir(&path).map_err(|error| error_of(&error))?;
            let mut exact = false;
            let mut other_case = false;
            let mut scanned = 0usize;
            for entry in read {
                let entry = entry.map_err(|error| error_of(&error))?;
                scanned += 1;
                if scanned > super::MAX_CASE_PROBE_ENTRIES {
                    return Err(FsErrorKind::Limit {
                        max: super::MAX_CASE_PROBE_ENTRIES,
                        found: scanned as u64,
                    });
                }
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if name == target {
                    exact = true;
                } else if name.eq_ignore_ascii_case(target) {
                    other_case = true;
                }
                if exact && other_case {
                    return Ok(super::CaseMatch::Ambiguous);
                }
            }
            Ok(match (exact, other_case) {
                (true, true) => super::CaseMatch::Ambiguous,
                (true, false) => super::CaseMatch::Exact,
                (false, true) => super::CaseMatch::CaseMismatch,
                (false, false) => super::CaseMatch::Missing,
            })
        }

        fn open_regular_file(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<fs::File, FsErrorKind> {
            let mut component_path = self.inner.directory(logical_dir)?;
            component_path.push(name);
            let before = fs::symlink_metadata(&component_path).map_err(|error| error_of(&error))?;
            if classify(&before) != EntryType::File {
                return Err(FsErrorKind::Io);
            }
            let file = fs::File::open(&component_path).map_err(|error| error_of(&error))?;
            let after = file.metadata().map_err(|error| error_of(&error))?;
            // Close the preflight/read window as far as the platform permits:
            // same reparse-free regular-file classification, same length,
            // and a single-owner link count — a hardlink alias carries the
            // shared count on the opened handle's own metadata (issue #33
            // r4 F3, through the same windows-sys seam the CLI read seam
            // uses; std's number_of_links is still unstable), so an
            // in-root second name for out-of-root bytes refuses exactly
            // like a multi-link Unix inode. A volume that cannot answer
            // the query fails closed.
            if classify(&after) != EntryType::File
                || after.len() != before.len()
                || !single_owner_windows(&file)
            {
                return Err(FsErrorKind::Io);
            }
            if after.len() > max as u64 {
                return Err(FsErrorKind::Limit {
                    max,
                    found: after.len(),
                });
            }
            Ok(file)
        }

        pub fn read_file_opt(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<Option<Vec<u8>>, FsErrorKind> {
            super::read_limited(&self.open_regular_file(logical_dir, name, max)?, max).map(Some)
        }

        pub fn sha256_file_opt(
            &self,
            logical_dir: &str,
            name: &str,
            max: usize,
        ) -> Result<Option<String>, FsErrorKind> {
            super::sha256_limited(self.open_regular_file(logical_dir, name, max)?, max).map(Some)
        }
    }
}

fn read_limited(file: &std::fs::File, max: usize) -> Result<Vec<u8>, FsErrorKind> {
    use std::io::Read;
    let hint = file
        .metadata()
        .ok()
        .map(|meta| meta.len().min(max as u64).min(1024 * 1024) as usize)
        .unwrap_or(0);
    let mut buffer = Vec::with_capacity(hint);
    file.take((max as u64) + 1)
        .read_to_end(&mut buffer)
        .map_err(|_| FsErrorKind::Io)?;
    if buffer.len() > max {
        return Err(FsErrorKind::Limit {
            max,
            found: buffer.len() as u64,
        });
    }
    Ok(buffer)
}

fn sha256_limited(mut file: std::fs::File, max: usize) -> Result<String, FsErrorKind> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    let limit = max as u64;
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(FsErrorKind::Io),
        };
        total = total.saturating_add(read as u64);
        if total > limit {
            return Err(FsErrorKind::Limit { max, found: total });
        }
        hasher.update(&buffer[..read]);
    }
    Ok(crate::digest::hex(&hasher.finalize()))
}

use imp::FsInner;

/// The validated-root filesystem capability. All access is logical-path
/// based, no-follow, and fail-closed.
pub struct Fs {
    inner: FsInner,
}

/// Result alias for filesystem operations.
pub type FsResult<T> = Result<T, FsErrorKind>;

impl Fs {
    /// Read one full logical file path (for example `lekalo/project.yaml`)
    /// with the same no-follow, link- and hardlink-refusing discipline as
    /// [`Fs::read_file_opt`] (r8, devin F3 + omp F5/F6 residual: the
    /// ledger, pin, and postcondition reads of the change family route
    /// through here, so no serde-decoded or journaled path can ever make
    /// the reader follow a link out of the root). `Err(NotFound)` when
    /// the file does not exist; any other failure is fail-closed `Io`.
    pub fn read_logical(&self, logical: &str, max: usize) -> Result<Option<Vec<u8>>, FsErrorKind> {
        if crate::project_fs::path_violation(logical).is_some() {
            return Err(FsErrorKind::Io);
        }
        let (directory, name) = match logical.rsplit_once('/') {
            Some((directory, name)) => (directory, name),
            None => ("", logical),
        };
        self.read_file_opt(directory, name, max)
    }

    /// Reject every component of an absolute path that is a symlink, Windows
    /// reparse point, or (on Windows) an 8.3/case alias of a longer name.
    ///
    /// Missing intermediate components surface as
    /// `structure.selection-unreadable` to match the checker's realpath
    /// failure classification.
    fn reject_aliases(absolute: &Path) -> Result<(), StructureReason> {
        let mut prefix = PathBuf::new();
        #[cfg(windows)]
        let mut expected_normals: Vec<&std::ffi::OsStr> = Vec::new();
        for component in absolute.components() {
            // Drive/UNC prefixes and the root separator are the trusted
            // anchor; current-directory components carry no information.
            let name: &std::ffi::OsStr = match &component {
                Component::Prefix(_) | Component::RootDir => {
                    prefix.push(component.as_os_str());
                    continue;
                }
                Component::CurDir => continue,
                Component::ParentDir => {
                    return Err(StructureReason::new("structure.selection-traversal"));
                }
                Component::Normal(name) => name,
            };
            prefix.push(name);
            let metadata = std::fs::symlink_metadata(&prefix)
                .map_err(|_| StructureReason::new("structure.selection-unreadable"))?;
            if metadata_is_link(&metadata) {
                return Err(StructureReason::new("structure.selection-alias"));
            }
            #[cfg(windows)]
            expected_normals.push(name);
        }
        #[cfg(windows)]
        {
            // Issue #208: resolve the full path with one `canonicalize` call
            // instead of one Win32 GetFinalPathNameByHandleW syscall per path
            // component. 8.3 short names and case mismatches resolve to a
            // different segment spelling and are rejected identically.
            let resolved = std::fs::canonicalize(absolute)
                .map_err(|_| StructureReason::new("structure.selection-unreadable"))?;
            let resolved_normals: Vec<&std::ffi::OsStr> = resolved
                .components()
                .filter_map(|component| match component {
                    Component::Normal(name) => Some(name),
                    _ => None,
                })
                .collect();
            if resolved_normals != expected_normals {
                return Err(StructureReason::new("structure.selection-alias"));
            }
        }
        Ok(())
    }

    /// Ports `checkPhysicalSelection` for an invocation-relative selector.
    /// Returns the absolute, alias-free selection directory.
    pub fn check_selection(
        selector: &str,
        missing_code: &'static str,
    ) -> Result<PathBuf, StructureOutcome> {
        let cwd = std::env::current_dir().map_err(|_| {
            StructureOutcome::Invalid(vec![StructureReason::new("structure.selection-unreadable")])
        })?;
        let lexical = if selector == "." {
            cwd
        } else {
            let mut path = cwd;
            for segment in selector.split('/') {
                if segment.is_empty() || segment == "." {
                    continue;
                }
                path.push(segment);
            }
            path
        };
        let metadata = match std::fs::symlink_metadata(&lexical) {
            Ok(metadata) => metadata,
            Err(_) => {
                return Err(StructureOutcome::Invalid(vec![StructureReason::new(
                    missing_code,
                )]))
            }
        };
        if metadata_is_link(&metadata) {
            return Err(StructureOutcome::Denied(vec![StructureReason::new(
                "structure.selection-alias",
            )]));
        }
        if !metadata.is_dir() {
            return Err(StructureOutcome::Invalid(vec![StructureReason::new(
                missing_code,
            )]));
        }
        match Self::reject_aliases(&lexical) {
            Ok(()) => Ok(lexical),
            Err(reason) if reason.code == "structure.selection-unreadable" => {
                Err(StructureOutcome::Invalid(vec![reason]))
            }
            Err(reason) => Err(StructureOutcome::Denied(vec![reason])),
        }
    }

    /// Ports `findRoot`: walk upward from `from` to the nearest marker.
    pub fn find_root(from: &Path) -> Result<Option<PathBuf>, StructureOutcome> {
        let entry_kind =
            |path: &Path| -> Option<std::fs::Metadata> { std::fs::symlink_metadata(path).ok() };
        let mut current = from.to_path_buf();
        loop {
            for candidate in [
                current.join("lekalo"),
                current.join("lekalo").join("project.yaml"),
            ] {
                if entry_kind(&candidate).is_some_and(|metadata| metadata_is_link(&metadata)) {
                    return Err(StructureOutcome::Denied(vec![StructureReason::new(
                        "structure.path-link",
                    )]));
                }
            }
            let lekalo_dir = entry_kind(&current.join("lekalo"));
            let marker = entry_kind(&current.join("lekalo").join("project.yaml"));
            if let (Some(lekalo_dir), Some(marker)) = (lekalo_dir, marker) {
                if lekalo_dir.is_dir() && marker.is_file() {
                    return Ok(Some(current));
                }
            }
            match current.parent() {
                Some(parent) if parent != current => current = parent.to_path_buf(),
                _ => return Ok(None),
            }
        }
    }
}

/// The closed set of canonical `lekalo/` root entries.
pub(crate) const CANONICAL_ROOT_ENTRIES: [&str; 19] = [
    "project.yaml",
    "modules",
    "targets",
    "contracts",
    "authorization.yaml",
    "transport.yaml",
    // Issue #187: the canonical MCP tool transport attachment home (optional).
    "transport-mcp.yaml",
    // Issue #47: the scenario IR home and the test-port contract are
    // canonical declaration homes of every project (optional).
    "scenarios",
    "test-port.json",
    // Issue #87: the classification attachment and its governing policy
    // are canonical declaration homes of every project (optional).
    "classification.json",
    "classification-policy.json",
    // Issue #72: the conventional query-model home the client-SDK
    // evidence derivation binds (optional).
    "query-model.yaml",
    // Issue #73: the canonical change audit history sidecar (optional).
    // The change service owns it; the loader never decodes it as model
    // input (docs/canonical-structure.md).
    "change-history.json",
    // Issue #73: the project-owned #62 registry; not Model input.
    "error-registry.json",
    // Issue #73: optional policy in the existing #41 owner format.
    "ownership.json",
    "ownership-state.json",
    // Issue #58: the PHP type-generation input home (optional).
    "types",
    // Issue #59: the PHP operations-generation input home (optional).
    "operations",
    // Issue #60: the PHP routes-generation input home (optional).
    "routes",
];

/// The closed runtime top-level entries under `.lekalo/`. `adapters` is
/// the governed issue #32 store (fix round 4, devin N-1): the vocabulary
/// must know it or every project-loading command refuses once an
/// adapter is installed.
const RUNTIME_ENTRIES: [&str; 6] = [
    "import",
    "cache",
    "generated",
    "consumer",
    "privacy",
    "adapters",
];

/// The closed runtime top-level FILES under `.lekalo/`: the durable
/// change provenance registry (issue #73) anchors transaction journals
/// OUTSIDE the transaction cache home, so a journal planted into
/// `.lekalo/cache` alone can never mint recovery authority.
const RUNTIME_FILES: [&str; 2] = ["pending-transactions.json", "change-history-pin.json"];

/// The closed children of `.lekalo/adapters/` — the custody tree the
/// adapter package model owns (docs/canonical-structure.md).
const RUNTIME_ADAPTERS_CHILDREN: [&str; 5] = [
    "packages",
    "quarantine",
    "staging",
    "evidence",
    "inventory.json",
];

const RUNTIME_CONSUMER_CHILDREN: [&str; 2] = ["model", "bindings"];
const RUNTIME_PRIVACY_CHILDREN: [&str; 4] = ["exports", "redacted", "aggregates", "decisions"];
const RUNTIME_DECISIONS_CHILDREN: [&str; 3] = ["export", "redaction", "aggregate"];

/// One stop-early failure collected during a governed-tree scan.
type ScanFailure = StructureReason;

struct ScanCounter {
    entries: usize,
}

impl ScanCounter {
    fn new() -> Self {
        Self { entries: 0 }
    }
}

fn runtime_placement_failure(entry_type: EntryType, logical: &str) -> Option<ScanFailure> {
    let runtime = logical.strip_prefix(".lekalo/")?;
    let segments: Vec<&str> = runtime.split('/').collect();
    let top = segments[0];
    if segments.len() == 1 && RUNTIME_FILES.contains(&top) {
        return (entry_type != EntryType::File)
            .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if !RUNTIME_ENTRIES.contains(&top) {
        return Some(StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if segments.len() == 1 {
        return (entry_type != EntryType::Directory)
            .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if matches!(top, "import" | "cache" | "generated") {
        return None;
    }
    if top == "consumer" {
        if !RUNTIME_CONSUMER_CHILDREN.contains(&segments[1]) {
            return Some(StructureReason::new("structure.runtime-unexpected-entry").at(logical));
        }
        return (segments.len() == 2 && entry_type != EntryType::Directory)
            .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if top == "adapters" {
        if !RUNTIME_ADAPTERS_CHILDREN.contains(&segments[1]) {
            return Some(StructureReason::new("structure.runtime-unexpected-entry").at(logical));
        }
        if segments[1] == "inventory.json" {
            return (segments.len() != 2 || entry_type != EntryType::File)
                .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
        }
        if segments.len() == 2 {
            return (entry_type != EntryType::Directory)
                .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
        }
        // The evidence tree is closed one level deeper: the record files
        // (`releases.json`, `registry.json`, `revocations.json`) and the
        // `installs/<id>/receipt.json` receipt subtree.
        if segments[1] == "evidence" && segments.len() > 3 && segments[2] != "installs" {
            return Some(StructureReason::new("structure.runtime-unexpected-entry").at(logical));
        }
        // packages/quarantine/staging subtrees are the custody trees:
        // <id>/<version>-<digest8>/<staged files>.
        return None;
    }
    if !RUNTIME_PRIVACY_CHILDREN.contains(&segments[1]) {
        return Some(StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if segments.len() == 2 {
        return (entry_type != EntryType::Directory)
            .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if segments[1] != "decisions" {
        return None;
    }
    if !RUNTIME_DECISIONS_CHILDREN.contains(&segments[2]) {
        return Some(StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    if segments.len() == 3 {
        return (entry_type != EntryType::Directory)
            .then(|| StructureReason::new("structure.runtime-unexpected-entry").at(logical));
    }
    None
}

/// Validate case-preserving native source paths and runtime cache filenames.
/// Model documents continue to use the lowercase grammar in `path_violation`.
pub(crate) fn source_path_violation(path: &str) -> Option<&'static str> {
    // Normalize ASCII case only for validation, not filesystem access.
    // Merely swallowing path-case would skip later portability checks
    // on an uppercase name that also contains hostile characters.
    path_violation(&path.to_ascii_lowercase())
}

/// Ports `scanGovernedTree`: fail-closed, sorted, bounded directory scan.
fn scan_governed_tree(
    fs: &Fs,
    dir_logical: &str,
    depth: usize,
    counter: &mut ScanCounter,
    visit: &mut dyn FnMut(EntryType, &str, &str) -> Option<ScanFailure>,
) -> Option<ScanFailure> {
    if depth > MAX_WALK_DEPTH || counter.entries > MAX_WALK_ENTRIES {
        return Some(StructureReason::new("structure.scan-limit").at(dir_logical));
    }
    let entries = match fs.entries(dir_logical) {
        Ok(entries) => entries,
        Err(_) => {
            return Some(StructureReason::new("structure.directory-unreadable").at(dir_logical))
        }
    };
    for (name, entry_type) in entries {
        counter.entries += 1;
        if counter.entries > MAX_WALK_ENTRIES {
            return Some(StructureReason::new("structure.scan-limit").at(dir_logical));
        }
        let logical = format!("{dir_logical}/{name}");
        if entry_type == EntryType::Symlink {
            return Some(StructureReason::new("structure.path-link").at(&logical));
        }
        if entry_type != EntryType::File && entry_type != EntryType::Directory {
            return Some(StructureReason::new("structure.path-special").at(&logical));
        }
        // The cache owner's subtree is policed under the runtime-artifact
        // name policy; every other subtree keeps the full source grammar.
        let in_runtime_cache =
            dir_logical == ".lekalo/cache" || dir_logical.starts_with(".lekalo/cache/");
        let violation = if in_runtime_cache {
            source_path_violation(&name)
        } else {
            path_violation(&name)
        };
        if let Some(code) = violation {
            return Some(StructureReason::new(code).at(&logical));
        }
        if let Some(failure) = visit(entry_type, &name, &logical) {
            return Some(failure);
        }
        if entry_type == EntryType::Directory {
            if let Some(failure) = scan_governed_tree(fs, &logical, depth + 1, counter, visit) {
                return Some(failure);
            }
        }
    }
    None
}

impl Fs {
    /// Verify exact on-disk casing and absence of case-only sibling collisions
    /// at every segment of `logical_path`.
    pub(crate) fn probe_case_path(&self, logical_path: &str) -> Result<CaseMatch, FsErrorKind> {
        let mut dir = String::new();
        let mut saw_segment = false;
        for segment in logical_path.split('/') {
            if segment.is_empty() {
                return Err(FsErrorKind::Io);
            }
            saw_segment = true;
            match self.probe_entry_case(&dir, segment)? {
                CaseMatch::Exact => {
                    if !dir.is_empty() {
                        dir.push('/');
                    }
                    dir.push_str(segment);
                }
                other => return Ok(other),
            }
        }
        if saw_segment {
            Ok(CaseMatch::Exact)
        } else {
            Err(FsErrorKind::Io)
        }
    }

    /// Validate an absolute project root: alias rejection, then the full
    /// canonical-tree, module, target, lockfile, and runtime checks.
    pub fn validate_project(root: &Path) -> StructureOutcome {
        if let Err(reason) = Self::reject_aliases(root) {
            return classify_failure(reason);
        }
        let fs = match Fs::open(root) {
            Ok(fs) => fs,
            Err(_) => {
                return StructureOutcome::Invalid(vec![StructureReason::new(
                    "structure.root-unreadable",
                )])
            }
        };
        match fs.validate_selected_root() {
            Ok(report) => StructureOutcome::Valid(report),
            Err(failure) => classify_failure(failure),
        }
    }

    /// Validate the already-selected root: canonical tree, modules, targets,
    /// lockfile, and runtime placement, in the checker's order.
    pub(crate) fn validate_selected_root(&self) -> Result<StructureReport, ScanFailure> {
        // lekalo/ must be a real directory.
        let lekalo_type = self.entry_type("", "lekalo").map_err(|_| {
            StructureReason::new("structure.document-missing").at("lekalo/project.yaml")
        })?;
        if lekalo_type == EntryType::Symlink {
            return Err(StructureReason::new("structure.path-link").at("lekalo"));
        }
        if lekalo_type != EntryType::Directory {
            return Err(
                StructureReason::new("structure.document-missing").at("lekalo/project.yaml")
            );
        }

        // Grammar/link/special/nested-root scan of the whole canonical tree.
        let mut counter = ScanCounter::new();
        if let Some(failure) = scan_governed_tree(
            self,
            "lekalo",
            0,
            &mut counter,
            &mut |entry_type, name, logical| {
                if entry_type == EntryType::Directory && name == "lekalo" {
                    return Some(StructureReason::new("structure.nested-root").at(logical));
                }
                None
            },
        ) {
            return Err(failure);
        }

        // project.yaml must be a physical regular file.
        match self.entry_type("lekalo", "project.yaml").map_err(|_| {
            StructureReason::new("structure.document-missing").at("lekalo/project.yaml")
        })? {
            EntryType::File => {}
            _ => {
                return Err(
                    StructureReason::new("structure.document-missing").at("lekalo/project.yaml")
                )
            }
        }

        // Closed root entries.
        for (name, entry_type) in self
            .entries("lekalo")
            .map_err(|_| StructureReason::new("structure.directory-unreadable").at("lekalo"))?
        {
            if !CANONICAL_ROOT_ENTRIES.contains(&name.as_str()) {
                return Err(StructureReason::new("structure.canonical-unexpected-entry")
                    .at(format!("lekalo/{name}")));
            }
            if name == "project.yaml" && entry_type != EntryType::File {
                return Err(
                    StructureReason::new("structure.document-missing").at("lekalo/project.yaml")
                );
            }
            if matches!(
                name.as_str(),
                "modules" | "targets" | "scenarios" | "types" | "contracts"
            ) && entry_type != EntryType::Directory
            {
                return Err(StructureReason::new("structure.directory-required")
                    .at(format!("lekalo/{name}")));
            }
            if name == "authorization.yaml" && entry_type != EntryType::File {
                return Err(StructureReason::new("structure.directory-required")
                    .at("lekalo/authorization.yaml"));
            }
            if name == "transport.yaml" && entry_type != EntryType::File {
                return Err(StructureReason::new("structure.directory-required")
                    .at("lekalo/transport.yaml"));
            }
            if name == "transport-mcp.yaml" && entry_type != EntryType::File {
                return Err(StructureReason::new("structure.directory-required")
                    .at("lekalo/transport-mcp.yaml"));
            }
            if name == "test-port.json" && entry_type != EntryType::File {
                return Err(
                    StructureReason::new("structure.document-missing").at("lekalo/test-port.json")
                );
            }
            if matches!(
                name.as_str(),
                "classification.json"
                    | "classification-policy.json"
                    | "error-registry.json"
                    | "ownership.json"
                    | "ownership-state.json"
            ) && entry_type != EntryType::File
            {
                return Err(
                    StructureReason::new("structure.document-missing").at(format!("lekalo/{name}"))
                );
            }
        }

        // Modules.
        let mut modules = Vec::new();
        match self.entry_type("lekalo", "modules") {
            Ok(EntryType::Directory) | Err(FsErrorKind::NotFound) => {}
            Ok(_) => {
                return Err(
                    StructureReason::new("structure.directory-required").at("lekalo/modules")
                )
            }
            Err(_) => {
                return Err(
                    StructureReason::new("structure.directory-unreadable").at("lekalo/modules")
                )
            }
        }
        if let Ok(module_dirs) = self.entries("lekalo/modules").map_err(|_| {
            StructureReason::new("structure.directory-unreadable").at("lekalo/modules")
        }) {
            for (name, entry_type) in module_dirs {
                let module_path = format!("lekalo/modules/{name}");
                if entry_type != EntryType::Directory {
                    return Err(StructureReason::new("structure.canonical-unexpected-entry")
                        .at(&module_path));
                }
                modules.push(name.clone());
                match self.entry_type(&module_path, "module.yaml").map_err(|_| {
                    StructureReason::new("structure.document-missing")
                        .at(format!("{module_path}/module.yaml"))
                })? {
                    EntryType::File => {}
                    _ => {
                        return Err(StructureReason::new("structure.document-missing")
                            .at(format!("{module_path}/module.yaml")))
                    }
                }
                for (file, file_type) in self.entries(&module_path).map_err(|_| {
                    StructureReason::new("structure.directory-unreadable").at(&module_path)
                })? {
                    let file_path = format!("{module_path}/{file}");
                    if file_type == EntryType::Directory {
                        return Err(
                            StructureReason::new("structure.module-subdirectory").at(&file_path)
                        );
                    }
                    let stem = file.strip_suffix(".yaml");
                    match stem {
                        Some(stem) if MODULE_STEMS.contains(&stem) => {}
                        _ => {
                            return Err(StructureReason::new(
                                "structure.canonical-unexpected-entry",
                            )
                            .at(&file_path))
                        }
                    }
                }
            }
        }

        // Targets.
        let mut targets = Vec::new();
        if self.entry_type("lekalo", "targets") == Ok(EntryType::Directory) {
            for (name, entry_type) in self.entries("lekalo/targets").map_err(|_| {
                StructureReason::new("structure.directory-unreadable").at("lekalo/targets")
            })? {
                let target_path = format!("lekalo/targets/{name}");
                let legal =
                    entry_type == EntryType::File && name.ends_with(".yaml") && name != ".yaml";
                if !legal {
                    return Err(StructureReason::new("structure.canonical-unexpected-entry")
                        .at(&target_path));
                }
                targets.push(name.trim_end_matches(".yaml").to_owned());
            }
        }

        // Scenario IR documents (issue #47): flat .json files only.
        if self.entry_type("lekalo", "scenarios") == Ok(EntryType::Directory) {
            for (name, entry_type) in self.entries("lekalo/scenarios").map_err(|_| {
                StructureReason::new("structure.directory-unreadable").at("lekalo/scenarios")
            })? {
                let scenario_path = format!("lekalo/scenarios/{name}");
                let legal =
                    entry_type == EntryType::File && name.ends_with(".json") && name != ".json";
                if !legal {
                    return Err(StructureReason::new("structure.canonical-unexpected-entry")
                        .at(&scenario_path));
                }
            }
        }

        // PHP type-generation input documents (issue #58): flat
        // `*.types.json` files only, mirroring the scenario home.
        if self.entry_type("lekalo", "types") == Ok(EntryType::Directory) {
            for (name, entry_type) in self.entries("lekalo/types").map_err(|_| {
                StructureReason::new("structure.directory-unreadable").at("lekalo/types")
            })? {
                let types_path = format!("lekalo/types/{name}");
                let legal = entry_type == EntryType::File
                    && name.ends_with(".types.json")
                    && name != ".types.json";
                if !legal {
                    return Err(StructureReason::new("structure.canonical-unexpected-entry")
                        .at(&types_path));
                }
            }
        }

        // Lockfile and optional root pack/workspace manifests.
        for (name, non_file_code) in [
            ("lekalo.lock", "structure.lock-not-file"),
            ("lekalo.runtime.lock", "structure.lock-not-file"),
            ("lekalo.yaml", "structure.document-missing"),
            ("lekalo.evidence.json", "structure.document-missing"),
            ("lekalo.workspace.yaml", "structure.document-missing"),
        ] {
            match self.entry_type("", name) {
                Ok(EntryType::Symlink) => {
                    return Err(StructureReason::new("structure.path-link").at(name))
                }
                Ok(EntryType::File) | Err(FsErrorKind::NotFound) => {}
                Ok(_) | Err(_) => return Err(StructureReason::new(non_file_code).at(name)),
            }
        }

        // Runtime area (.lekalo): placement validation only; never read.
        match self.entry_type("", ".lekalo") {
            Err(FsErrorKind::NotFound) => {}
            Ok(EntryType::Symlink) => {
                return Err(StructureReason::new("structure.path-link").at(".lekalo"))
            }
            Ok(EntryType::Directory) => {
                let mut runtime_counter = ScanCounter::new();
                if let Some(failure) = scan_governed_tree(
                    self,
                    ".lekalo",
                    0,
                    &mut runtime_counter,
                    &mut |entry_type, name, logical| {
                        if entry_type == EntryType::Directory && name == "lekalo" {
                            return Some(StructureReason::new("structure.nested-root").at(logical));
                        }
                        runtime_placement_failure(entry_type, logical)
                    },
                ) {
                    return Err(failure);
                }
            }
            Ok(_) => {
                return Err(StructureReason::new("structure.runtime-unexpected-entry").at(".lekalo"))
            }
            Err(_) => {
                return Err(StructureReason::new("structure.runtime-unexpected-entry").at(".lekalo"))
            }
        }

        Ok(StructureReport { modules, targets })
    }
}

/// The closed set of structure codes whose refusal is a policy denial
/// (the denied exit class): links, reparse aliases, special files,
/// hostile names, and placement violations. One source of truth for the
/// checker and for downstream services that must reclassify a loader
/// passthrough without weakening the rule identity.
pub(crate) fn structure_policy_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "structure.path-link" => "structure.path-link",
        "structure.path-special" => "structure.path-special",
        "structure.selection-alias" => "structure.selection-alias",
        "structure.nested-root" => "structure.nested-root",
        "structure.canonical-unexpected-entry" => "structure.canonical-unexpected-entry",
        "structure.module-subdirectory" => "structure.module-subdirectory",
        "structure.runtime-unexpected-entry" => "structure.runtime-unexpected-entry",
        _ => return None,
    })
}

/// Map a scan failure onto the accepted outcome classes: links, reparse
/// aliases, and special files are policy denials; everything else is
/// malformed structure.
pub fn classify_failure(failure: ScanFailure) -> StructureOutcome {
    if structure_policy_code(failure.code).is_some() {
        StructureOutcome::Denied(vec![failure])
    } else {
        StructureOutcome::Invalid(vec![failure])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_placement_mirrors_the_checker_containers() {
        assert!(runtime_placement_failure(EntryType::Directory, ".lekalo/import/notes").is_none());
        // The change provenance registry: exactly a file at the top level.
        assert!(
            runtime_placement_failure(EntryType::File, ".lekalo/pending-transactions.json")
                .is_none()
        );
        assert!(runtime_placement_failure(
            EntryType::Directory,
            ".lekalo/pending-transactions.json"
        )
        .is_some());
        assert!(runtime_placement_failure(EntryType::File, ".lekalo/pending-other.json").is_some());
        assert!(
            runtime_placement_failure(EntryType::Directory, ".lekalo/consumer/model").is_none()
        );
        assert!(runtime_placement_failure(
            EntryType::Directory,
            ".lekalo/privacy/decisions/export"
        )
        .is_none());
        assert_eq!(
            runtime_placement_failure(EntryType::File, ".lekalo/cache.sqlite")
                .unwrap()
                .code,
            "structure.runtime-unexpected-entry"
        );
        assert_eq!(
            runtime_placement_failure(EntryType::File, ".lekalo/consumer")
                .unwrap()
                .code,
            "structure.runtime-unexpected-entry"
        );
        assert_eq!(
            runtime_placement_failure(EntryType::Directory, ".lekalo/consumer/other")
                .unwrap()
                .code,
            "structure.runtime-unexpected-entry"
        );
        assert_eq!(
            runtime_placement_failure(EntryType::File, ".lekalo/privacy/decisions/other")
                .unwrap()
                .code,
            "structure.runtime-unexpected-entry"
        );
    }

    /// Regression (fix round 4, devin N-1): the governed adapter store
    /// is part of the runtime vocabulary — every legal custody spelling
    /// passes, and an unknown child refuses.
    #[test]
    fn adapter_store_placement_is_part_of_the_runtime_vocabulary() {
        for (entry_type, logical) in [
            (EntryType::Directory, ".lekalo/adapters"),
            (EntryType::Directory, ".lekalo/adapters/packages"),
            (EntryType::Directory, ".lekalo/adapters/packages/a"),
            (
                EntryType::Directory,
                ".lekalo/adapters/packages/a/1.0.0-277089d9",
            ),
            (
                EntryType::File,
                ".lekalo/adapters/packages/a/1.0.0-277089d9/adapter.mjs",
            ),
            (EntryType::Directory, ".lekalo/adapters/quarantine"),
            (
                EntryType::Directory,
                ".lekalo/adapters/quarantine/a/1.0.0-277089d9",
            ),
            (EntryType::Directory, ".lekalo/adapters/staging"),
            (EntryType::Directory, ".lekalo/adapters/evidence"),
            (EntryType::File, ".lekalo/adapters/evidence/releases.json"),
            (
                EntryType::File,
                ".lekalo/adapters/evidence/revocations.json",
            ),
            (EntryType::Directory, ".lekalo/adapters/evidence/installs"),
            (EntryType::Directory, ".lekalo/adapters/evidence/installs/a"),
            (
                EntryType::File,
                ".lekalo/adapters/evidence/installs/a/receipt.json",
            ),
            (EntryType::File, ".lekalo/adapters/inventory.json"),
        ] {
            assert!(
                runtime_placement_failure(entry_type, logical).is_none(),
                "{logical} must be a legal runtime home"
            );
        }
        for (entry_type, logical) in [
            (EntryType::File, ".lekalo/adapters"),
            (EntryType::File, ".lekalo/adapters/other"),
            (EntryType::Directory, ".lekalo/adapters/other"),
            (EntryType::Directory, ".lekalo/adapters/inventory.json"),
            (EntryType::File, ".lekalo/adapters/evidence/other/deep.json"),
            (EntryType::File, ".lekalo/adapters/inventory.json.bak"),
        ] {
            assert_eq!(
                runtime_placement_failure(entry_type, logical).unwrap().code,
                "structure.runtime-unexpected-entry",
                "{logical} must refuse"
            );
        }
    }
}
#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn path_grammar_ports_the_closed_rules_in_fixed_order() {
        let cases: [(&str, Option<&str>); 24] = [
            ("", Some("structure.path-empty")),
            ("le\u{0301}kalo", Some("structure.path-not-nfc")),
            ("/etc", Some("structure.path-absolute")),
            ("\\\\server", Some("structure.path-absolute")),
            ("C:/x", Some("structure.path-absolute")),
            ("https://x", Some("structure.path-absolute")),
            ("a:b", Some("structure.path-absolute")),
            ("~home", Some("structure.path-absolute")),
            ("a\\b", Some("structure.path-escape")),
            ("a%20b", Some("structure.path-escape")),
            ("a//b", Some("structure.path-segment")),
            ("a/..", Some("structure.path-traversal")),
            ("a/segment.", Some("structure.path-traversal")),
            ("a/con.txt", Some("structure.path-device")),
            ("a/ＣＯＮ", Some("structure.path-device")),
            ("a/~1x", Some("structure.path-short-name")),
            ("a/Audit", Some("structure.path-case")),
            ("a/-bad", Some("structure.path-segment")),
            ("a/ok_yaml.2", None),
            ("lekalo/modules/planner_v2/module.yaml", None),
            ("src/shop/__init__.py", None),
            ("src/shop/__main__.py", None),
            ("pkg/_private.py", None),
            ("pkg/__pycache__/cache.pyc", None),
        ];
        for (input, expected) in cases {
            assert_eq!(path_violation(input), expected, "input {input:?}");
        }
    }
}

#[cfg(test)]
mod grammar_tests {
    use super::*;

    #[test]
    fn selection_grammar_rejects_absolute_upward_and_encoded_selectors() {
        let cases = [
            ("", Some("structure.selection-empty")),
            ("/tmp", Some("structure.selection-absolute")),
            ("a\\b", Some("structure.selection-escape")),
            ("proj%20x", Some("structure.selection-escape")),
            ("C:\\x", Some("structure.selection-absolute")),
            ("~", Some("structure.selection-absolute")),
            ("..", Some("structure.selection-traversal")),
            ("a/./b", Some("structure.selection-traversal")),
            ("a/ ", Some("structure.selection-traversal")),
            ("CON", Some("structure.selection-device")),
            ("~1", Some("structure.selection-absolute")),
            (".", None),
            ("./fixtures", None),
            ("samples/demo", None),
        ];
        for (input, expected) in cases {
            assert_eq!(selection_violation(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn dos_device_detection_covers_compatibility_aliases_and_dollar_names() {
        assert!(is_dos_device("CON"));
        assert!(is_dos_device("con.txt"));
        assert!(is_dos_device("ＣＯＮ"));
        assert!(is_dos_device("CLOCK$"));
        assert!(is_dos_device("CONIN$"));
        assert!(!is_dos_device("constants"));
        assert!(!is_dos_device("console"));
    }

    /// Regression (fix round 5, findings 3/4): the `artifactRef`
    /// grammar mirrors the published contract pattern exactly — every
    /// segment starts and ends `[a-z0-9]` and is never a DOS-device
    /// stem — and storage-profile references additionally respect the
    /// 252-character emit-composition bound.
    #[test]
    fn artifact_ref_grammar_mirrors_the_published_pattern_exactly() {
        // Admitted: exactly the schema-pattern space.
        for reference in [
            "reports/receipts/focus-flow.json",
            "reports/implementation.json",
            "config/profiles/node.json",
            "a.b/c_d-e.f9",
            "a..b",
            "x",
            "reports/lpt9z/r.json",
            "reports/con1/r.json",
            "reports/com12/r.json",
        ] {
            assert_eq!(artifact_ref_violation(reference), None, "{reference}");
        }
        // Refused: schema-invalid spellings the closed project path
        // grammar alone used to admit (decoder/schema parity gap).
        for reference in [
            "reports/x-/r.json",
            "reports/x_/r.json",
            "-x/r.json",
            "x./r.json",
            "a//b",
            "a/b/",
            "",
        ] {
            assert!(
                artifact_ref_violation(reference).is_some(),
                "{reference} must refuse"
            );
        }
        // Refused: DOS-device stems the published pattern now also
        // excludes (both directions of the parity boundary).
        for reference in [
            "reports/nul/r.json",
            "reports/con.json",
            "reports/com1.d/r.json",
            "reports/prn",
            "reports/aux.x.y",
            "reports/conin$/r.json",
        ] {
            assert_eq!(
                artifact_ref_violation(reference),
                Some("structure.artifact-ref-device"),
                "{reference} must refuse as a device stem"
            );
        }
        // The published bounds: 64 characters per segment, 256 total.
        // The published bounds: 64 characters per segment, 256 total.
        assert_eq!(artifact_ref_violation(&"a".repeat(64)), None);
        assert_eq!(
            artifact_ref_violation(&"a".repeat(65)),
            Some("structure.artifact-ref-length")
        );
        let at_bound = format!(
            "{}/{}/{}/{}",
            "a".repeat(64),
            "b".repeat(64),
            "c".repeat(64),
            "d".repeat(61)
        );
        assert_eq!(at_bound.len(), 256);
        assert_eq!(artifact_ref_violation(&at_bound), None);
        let over_bound = format!("{at_bound}x");
        assert_eq!(
            artifact_ref_violation(&over_bound),
            Some("structure.artifact-ref-length")
        );
        // Every admitted reference stays a portable project path: the
        // artifact grammar is strictly narrower than the filesystem
        // grammar, which never loosens.
        for reference in [
            "reports/receipts/focus-flow.json",
            "a.b/c_d-e.f9",
            "reports/com12/r.json",
        ] {
            assert_eq!(path_violation(reference), None, "{reference}");
        }
    }

    #[test]
    fn drive_and_scheme_detection_matches_the_checker() {
        assert!(starts_with_drive_or_scheme("C:\\x"));
        assert!(starts_with_drive_or_scheme("z:"));
        assert!(starts_with_drive_or_scheme("https://x"));
        assert!(starts_with_drive_or_scheme("a+b:"));
        assert!(!starts_with_drive_or_scheme("planner"));
        assert!(!starts_with_drive_or_scheme("a/b"));
    }

    #[test]
    fn wal_open_close_and_transient_sidecars_revalidate() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical root");
        #[cfg(windows)]
        let root = {
            let text = root.to_string_lossy();
            std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
        };
        std::fs::create_dir_all(root.join("lekalo")).expect("model home");
        std::fs::write(root.join("lekalo/project.yaml"), "project: wal-probe\n").expect("marker");
        std::fs::create_dir_all(root.join(".lekalo/cache")).expect("cache home");
        let connection = rusqlite::Connection::open(root.join(".lekalo/cache/cache.sqlite"))
            .expect("open WAL database");
        connection
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE probe (id INTEGER);")
            .expect("enable WAL and create table");
        assert!(matches!(
            Fs::validate_project(&root),
            StructureOutcome::Valid(_)
        ));
        drop(connection);
        std::fs::write(root.join(".lekalo/cache/CACHE.SQLITE-SHM.tmp"), b"teardown")
            .expect("Windows teardown spelling");
        assert!(matches!(
            Fs::validate_project(&root),
            StructureOutcome::Valid(_)
        ));
        std::fs::write(root.join("lekalo/Upper.yaml"), b"not runtime").expect("source control");
        assert!(!matches!(
            Fs::validate_project(&root),
            StructureOutcome::Valid(_)
        ));
    }

    #[test]
    fn runtime_cache_names_tolerate_platform_spellings_but_refuse_hostile_ones() {
        // The Windows WAL-teardown transient spelling (uppercase sidecar
        // with a `.tmp` tail) is a runtime artifact, never a source
        // document: the cache owner's subtree admits it.
        assert_eq!(source_path_violation("CACHE.SQLITE-SHM.tmp"), None);
        assert_eq!(source_path_violation("cache.sqlite-wal"), None);
        assert_eq!(source_path_violation("current.json"), None);
        assert_eq!(
            source_path_violation("CACHE*.tmp"),
            Some("structure.path-segment")
        );
        assert_eq!(
            source_path_violation("Cache/../secret"),
            Some("structure.path-traversal")
        );
        // The case exemption is the ONLY relaxation: every hostile
        // spelling still refuses under the cache subtree.
        assert_eq!(
            source_path_violation("cache-sqlite/../../secrets"),
            Some("structure.path-traversal")
        );
        assert_eq!(
            source_path_violation("con.sqlite"),
            Some("structure.path-device")
        );
        assert_eq!(
            source_path_violation("cache%2fsqlite"),
            Some("structure.path-escape")
        );
        assert_eq!(
            source_path_violation("cache~1.wal"),
            Some("structure.path-short-name")
        );
        // The source grammar itself never relaxed: uppercase still
        // refuses outside the cache owner's subtree.
        assert_eq!(
            path_violation("CACHE.SQLITE-SHM.tmp"),
            Some("structure.path-case")
        );
    }

    #[test]
    fn streaming_sha256_matches_in_memory_digest_and_enforces_limit() {
        let dir = tempfile::tempdir().unwrap();
        let payload: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.path().join("blob.bin"), &payload).unwrap();
        let fs = Fs::open(dir.path()).unwrap();
        let streamed = fs
            .sha256_file_opt("", "blob.bin", payload.len())
            .unwrap()
            .unwrap();
        assert_eq!(streamed, crate::digest::sha256_hex(&payload));
        assert!(matches!(
            fs.sha256_file_opt("", "blob.bin", payload.len() - 1),
            Err(FsErrorKind::Limit { .. })
        ));
    }

    #[test]
    fn probe_case_path_verifies_exact_casing_and_detects_collisions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/Components")).unwrap();
        std::fs::write(dir.path().join("src/Components/FocusView.tsx"), b"a").unwrap();
        std::fs::write(dir.path().join("FocusRoot.tsx"), b"r").unwrap();

        let fs = Fs::open(dir.path()).unwrap();
        assert_eq!(
            fs.probe_case_path("src/Components/FocusView.tsx").unwrap(),
            CaseMatch::Exact
        );
        assert_eq!(
            fs.probe_case_path("FocusRoot.tsx").unwrap(),
            CaseMatch::Exact
        );
        assert_eq!(
            fs.probe_case_path("src/Components/Missing.tsx").unwrap(),
            CaseMatch::Missing
        );
        assert_eq!(
            fs.probe_case_path("src/MissingDir/FocusView.tsx").unwrap(),
            CaseMatch::Missing
        );
        // Wrong file or directory case must never resolve as Exact, even on
        // case-insensitive Windows NTFS and macOS APFS.
        assert_eq!(
            fs.probe_case_path("src/Components/focusView.tsx").unwrap(),
            CaseMatch::CaseMismatch
        );
        assert_eq!(
            fs.probe_case_path("src/components/FocusView.tsx").unwrap(),
            CaseMatch::CaseMismatch
        );
        assert_eq!(
            fs.probe_case_path("focusRoot.tsx").unwrap(),
            CaseMatch::CaseMismatch
        );

        // On case-sensitive filesystems (Linux), two siblings differing only
        // in ASCII case must report Ambiguous instead of silently choosing one.
        let probe_dir = dir.path().join("probe");
        std::fs::create_dir_all(&probe_dir).unwrap();
        std::fs::write(probe_dir.join("focusTask.ts"), b"one").unwrap();
        let _ = std::fs::write(probe_dir.join("FocusTask.ts"), b"two");
        let distinct_count = std::fs::read_dir(&probe_dir)
            .unwrap()
            .filter_map(Result::ok)
            .count();
        if distinct_count == 2 {
            assert_eq!(
                fs.probe_case_path("probe/focusTask.ts").unwrap(),
                CaseMatch::Ambiguous
            );
            assert_eq!(
                fs.probe_case_path("probe/FocusTask.ts").unwrap(),
                CaseMatch::Ambiguous
            );
            std::fs::create_dir_all(dir.path().join("src/components")).unwrap();
            std::fs::write(dir.path().join("src/components/other.tsx"), b"b").unwrap();
            assert_eq!(
                fs.probe_case_path("src/Components/FocusView.tsx").unwrap(),
                CaseMatch::Ambiguous
            );
        }
    }
}
