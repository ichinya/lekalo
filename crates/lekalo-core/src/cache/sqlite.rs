//! The SQLite cache backend (issue #20, optimized in issue #207).
//!
//! One logical cache update is one durable transaction (`journal_mode=WAL`,
//! `synchronous=FULL`) covering the entry row(s) and their dependency edges;
//! readers never observe half a record. Writer serialization is SQLite's
//! own (`BEGIN IMMEDIATE` under a bounded busy timeout); readers run
//! concurrently. All reads use explicit canonical `ORDER BY` — never
//! rowid or insertion order.
//!
//! Open-time validation checks `cache_meta` read-only on existing stores
//! (avoiding a DDL write transaction and full-store scans on every warm open),
//! runs `PRAGMA quick_check` immediately whenever an uncheckpointed `-wal`
//! sidecar is present, periodically after bounded write batches, and on every
//! explicit health check (`cache status` / `doctor`). Any `SQLITE_CORRUPT`
//! or unsupported schema version triggers whole-file quarantine and rebuild;
//! corrupted bytes are never returned as a hit.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use super::key::RecordKind;
use super::limits::{LOCK_WAIT_MILLIS, MAX_PAYLOAD_BYTES, QUICK_CHECK_WRITE_INTERVAL};
use super::record::Record;
use super::version;
use super::{StoreError, StoredEntry};

const META_WRITES_SINCE_CHECK: &str = "writes_since_check";

/// One prepared entry waiting to be persisted in a single transaction.
pub(crate) struct PendingWrite<'a> {
    pub(crate) key_digest: String,
    pub(crate) record: &'a Record,
    pub(crate) snapshot: Option<&'a [u8]>,
}

/// Summary returned by a durable write batch.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct WriteOutcome {
    /// Number of newly inserted entries (`INSERT OR IGNORE` changes).
    pub(crate) inserted: usize,
    /// Whether the periodic `PRAGMA quick_check` threshold was reached.
    pub(crate) integrity_check_due: bool,
}

/// The open store.
#[derive(Debug)]
pub(crate) struct SqliteStore {
    connection: Connection,
    writable: bool,
    needs_integrity_check: bool,
}

impl SqliteStore {
    /// Open (creating when absent) for cached reads and writes.
    ///
    /// Existing valid stores open read-only at the metadata level without
    /// running a DDL write transaction. Fresh empty stores are initialized
    /// inside one `BEGIN IMMEDIATE` transaction.
    pub(crate) fn open_create(path: &Path) -> Result<Self, StoreError> {
        let had_nonempty_wal = has_nonempty_wal(path);
        let connection = Connection::open(path).map_err(|_| StoreError::Io)?;
        let _ = connection.busy_timeout(Duration::from_millis(LOCK_WAIT_MILLIS));
        let mut store = Self {
            connection,
            writable: true,
            needs_integrity_check: had_nonempty_wal,
        };
        match store.check_meta() {
            Ok(()) => {
                Self::configure_existing(&store.connection)?;
                Ok(store)
            }
            Err(StoreError::UnsupportedVersion) => Err(StoreError::UnsupportedVersion),
            Err(StoreError::Locked) => Err(StoreError::Locked),
            Err(StoreError::Corrupt) => {
                if store.is_fresh_empty_database()? {
                    Self::configure_writable(&store.connection)?;
                    store.initialize()?;
                    store.needs_integrity_check = false;
                    Ok(store)
                } else {
                    Err(StoreError::Corrupt)
                }
            }
            Err(other) => Err(other),
        }
    }

    /// Open read-only for `cache status` / `doctor`; never creates or writes.
    pub(crate) fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
                | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|_| StoreError::Io)?;
        let _ = connection.busy_timeout(Duration::from_millis(LOCK_WAIT_MILLIS));
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(Self::classify)?;
        let store = Self {
            connection,
            writable: false,
            needs_integrity_check: false,
        };
        store.check_meta()?;
        Ok(store)
    }

    /// Whether open-time heuristics (such as a non-empty `-wal` sidecar from
    /// an unclean shutdown) require an immediate `PRAGMA quick_check`.
    pub(crate) fn needs_integrity_check(&self) -> bool {
        self.needs_integrity_check
    }

    fn configure_existing(connection: &Connection) -> Result<(), StoreError> {
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(Self::classify)?;
        let journal_mode: Result<String, _> =
            connection.pragma_query_value(None, "journal_mode", |row| row.get(0));
        if !matches!(journal_mode, Ok(ref mode) if mode.eq_ignore_ascii_case("wal")) {
            let _ = connection.pragma_update(None, "journal_mode", "WAL");
        }
        Ok(())
    }

    fn configure_writable(connection: &Connection) -> Result<(), StoreError> {
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(Self::classify)?;
        Ok(())
    }

    /// True strictly when SQLite opened a brand-new database with zero tables.
    /// Any non-SQLite file, truncated header, or damaged database with tables
    /// missing `cache_meta` returns `Err(StoreError::Corrupt)` or `Ok(false)`.
    fn is_fresh_empty_database(&self) -> Result<bool, StoreError> {
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |row| row.get(0),
            )
            .map_err(Self::classify_read)?;
        Ok(count == 0)
    }

    /// Create the closed schema and the identity metadata.
    fn initialize(&self) -> Result<(), StoreError> {
        self.connection
            .execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE IF NOT EXISTS cache_meta (
                     key TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 ) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS entries (
                     entry_key_digest TEXT PRIMARY KEY,
                     record_kind TEXT NOT NULL,
                     key_bytes BLOB NOT NULL,
                     payload BLOB NOT NULL,
                     payload_digest TEXT NOT NULL,
                     payload_bytes INTEGER NOT NULL,
                     snapshot BLOB
                 ) WITHOUT ROWID;
                 CREATE TABLE IF NOT EXISTS dependencies (
                     entry_key_digest TEXT NOT NULL,
                     dependency_key_digest TEXT NOT NULL,
                     role TEXT NOT NULL,
                     ordinal INTEGER NOT NULL,
                     PRIMARY KEY (entry_key_digest, dependency_key_digest, role, ordinal)
                 ) WITHOUT ROWID;
                 INSERT OR IGNORE INTO cache_meta(key, value)
                     VALUES ('schema_version', 'lekalo/cache/v0.2.16'),
                             ('identity', 'dev.lekalo.cache@0.2.16'),
                             ('writes_since_check', '0');
                 COMMIT;",
            )
            .map_err(Self::classify)?;
        self.check_meta()?;
        Ok(())
    }

    /// The persisted schema identity must be exactly this contract; any
    /// other version is corruption for the running implementation.
    fn check_meta(&self) -> Result<(), StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT key, value FROM cache_meta ORDER BY key")
            .map_err(Self::classify_read)?;
        let mut schema_version = None;
        let mut identity = None;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(Self::classify_read)?;
        for row in rows {
            let (key, value) = row.map_err(Self::classify_read)?;
            match key.as_str() {
                "schema_version" => schema_version = Some(value),
                "identity" => identity = Some(value),
                _ => {}
            }
        }
        if schema_version.as_deref() != Some(version::SCHEMA_VERSION)
            || identity.as_deref() != Some(version::IDENTITY)
        {
            return Err(StoreError::UnsupportedVersion);
        }
        Ok(())
    }

    /// Whether the store passes a bounded integrity check.
    pub(crate) fn integrity_ok(&self) -> bool {
        let mut statement = match self.connection.prepare("PRAGMA quick_check") {
            Ok(statement) => statement,
            Err(_) => return false,
        };
        let mut rows = match statement.query([]) {
            Ok(rows) => rows,
            Err(_) => return false,
        };
        match rows.next() {
            Ok(Some(row)) => matches!(row.get::<_, String>(0), Ok(value) if value == "ok"),
            _ => false,
        }
    }

    /// Reset the periodic write counter after a passing integrity check.
    pub(crate) fn reset_writes_since_check(&self) -> Result<(), StoreError> {
        if !self.writable {
            return Err(StoreError::ReadOnly);
        }
        self.begin_immediate()?;
        let updated = self
            .connection
            .prepare_cached("INSERT OR REPLACE INTO cache_meta(key, value) VALUES (?1, '0')")
            .and_then(|mut stmt| stmt.execute([META_WRITES_SINCE_CHECK]));
        if let Err(error) = updated {
            let _ = self.connection.execute_batch("ROLLBACK");
            return Err(Self::classify(error));
        }
        self.connection
            .execute_batch("COMMIT")
            .map_err(Self::classify)?;
        Ok(())
    }

    /// Fast existence check by key digest so warm summary records (`ir`,
    /// `graph`, `effects`) skip opening a write transaction when already stored.
    pub(crate) fn contains(&self, key_digest: &str) -> Result<bool, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT 1 FROM entries WHERE entry_key_digest = ?1")
            .map_err(Self::classify_read)?;
        let mut rows = statement.query([key_digest]).map_err(Self::classify_read)?;
        Ok(rows.next().map_err(Self::classify_read)?.is_some())
    }

    /// Fetch one raw entry by its key digest. The caller validates the
    /// payload digest and the canonical key bytes before any typed use.
    pub(crate) fn get(&self, key_digest: &str) -> Result<Option<StoredEntry>, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT record_kind, key_bytes, payload, payload_digest, snapshot
                 FROM entries WHERE entry_key_digest = ?1",
            )
            .map_err(Self::classify_read)?;
        let mut rows = statement.query([key_digest]).map_err(Self::classify_read)?;
        let row = match rows.next().map_err(Self::classify_read)? {
            Some(row) => row,
            None => return Ok(None),
        };
        let entry = StoredEntry {
            record_kind: row.get(0).map_err(Self::classify_read)?,
            key_bytes: row.get(1).map_err(Self::classify_read)?,
            payload: row.get(2).map_err(Self::classify_read)?,
            payload_digest: row.get(3).map_err(Self::classify_read)?,
            snapshot: row.get(4).map_err(Self::classify_read)?,
        };
        Ok(Some(entry))
    }

    /// One durable put: the entry row and its dependency edges commit
    /// atomically. Returns `false` when an equal entry already exists.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn put(
        &self,
        key_digest: &str,
        record: &Record,
        snapshot: Option<&[u8]>,
    ) -> Result<bool, StoreError> {
        let outcome = self.put_batch(&[PendingWrite {
            key_digest: key_digest.to_owned(),
            record,
            snapshot,
        }])?;
        Ok(outcome.inserted > 0)
    }

    /// Commit a batch of records atomically inside one `BEGIN IMMEDIATE`
    /// transaction. Validates every record and bound before touching SQLite.
    pub(crate) fn put_batch(&self, items: &[PendingWrite<'_>]) -> Result<WriteOutcome, StoreError> {
        if !self.writable {
            return Err(StoreError::ReadOnly);
        }
        if items.is_empty() {
            return Ok(WriteOutcome::default());
        }
        let mut prepared = Vec::with_capacity(items.len());
        for item in items {
            // Full envelope validation before any typed allocation: a record
            // that fails here is corruption by construction, never a hit.
            if !item.record.validate() {
                return Err(StoreError::Corrupt);
            }
            let payload_value_bytes = super::canonical::canonical_bytes(&item.record.payload.value);
            if payload_value_bytes.len() > MAX_PAYLOAD_BYTES {
                return Err(StoreError::LimitExceeded);
            }
            let key_bytes = super::canonical::canonical_bytes(&item.record.key);
            prepared.push((item, key_bytes, payload_value_bytes));
        }

        self.begin_immediate()?;
        let mut inserted = 0usize;
        for (item, key_bytes, payload_value_bytes) in &prepared {
            match self.insert_entry(
                &item.key_digest,
                item.record,
                key_bytes,
                payload_value_bytes,
                item.snapshot,
            ) {
                Ok(true) => inserted += 1,
                Ok(false) => {}
                Err(error) => {
                    let _ = self.connection.execute_batch("ROLLBACK");
                    return Err(error);
                }
            }
        }
        let integrity_check_due = if inserted > 0 {
            match self.bump_writes_since_check() {
                Ok(count) => count >= QUICK_CHECK_WRITE_INTERVAL,
                Err(error) => {
                    let _ = self.connection.execute_batch("ROLLBACK");
                    return Err(error);
                }
            }
        } else {
            false
        };
        self.connection
            .execute_batch("COMMIT")
            .map_err(Self::classify)?;
        Ok(WriteOutcome {
            inserted,
            integrity_check_due,
        })
    }

    fn bump_writes_since_check(&self) -> Result<u64, StoreError> {
        let mut select = self
            .connection
            .prepare_cached("SELECT value FROM cache_meta WHERE key = ?1")
            .map_err(Self::classify)?;
        let current =
            match select.query_row([META_WRITES_SINCE_CHECK], |row| row.get::<_, String>(0)) {
                Ok(raw) => raw.parse::<u64>().unwrap_or(QUICK_CHECK_WRITE_INTERVAL),
                Err(rusqlite::Error::QueryReturnedNoRows) => 0,
                Err(error) => return Err(Self::classify(error)),
            };
        let next = current.saturating_add(1);
        let next_text = next.to_string();
        let mut update = self
            .connection
            .prepare_cached("INSERT OR REPLACE INTO cache_meta(key, value) VALUES (?1, ?2)")
            .map_err(Self::classify)?;
        update
            .execute(rusqlite::params![META_WRITES_SINCE_CHECK, next_text])
            .map_err(Self::classify)?;
        Ok(next)
    }

    /// One entry insert inside the open immediate transaction; the
    /// return value mirrors `INSERT OR IGNORE`.
    fn insert_entry(
        &self,
        key_digest: &str,
        record: &Record,
        key_bytes: &[u8],
        payload_value_bytes: &[u8],
        snapshot: Option<&[u8]>,
    ) -> Result<bool, StoreError> {
        let inserted = {
            let mut stmt = self
                .connection
                .prepare_cached(
                    "INSERT OR IGNORE INTO entries(
                         entry_key_digest, record_kind, key_bytes,
                         payload, payload_digest, payload_bytes, snapshot
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(Self::classify)?;
            stmt.execute(rusqlite::params![
                key_digest,
                record.record_kind.as_str(),
                key_bytes,
                payload_value_bytes,
                record.payload_digest,
                payload_value_bytes.len() as i64,
                snapshot,
            ])
            .map_err(Self::classify)?
        };
        if inserted == 0 {
            return Ok(false);
        }
        if !record.dependencies.is_empty() {
            let mut dep_stmt = self
                .connection
                .prepare_cached(
                    "INSERT OR IGNORE INTO dependencies(
                         entry_key_digest, dependency_key_digest, role, ordinal
                     ) VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(Self::classify)?;
            for edge in &record.dependencies {
                dep_stmt
                    .execute(rusqlite::params![
                        key_digest,
                        edge.key_digest,
                        edge.role.as_str(),
                        edge.ordinal as i64,
                    ])
                    .map_err(Self::classify)?;
            }
        }
        Ok(true)
    }

    /// Open one bounded immediate write transaction on the shared
    /// connection; SQLite serializes writers and applies the busy timeout.
    fn begin_immediate(&self) -> Result<(), StoreError> {
        self.connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(Self::classify)?;
        Ok(())
    }

    /// Bounded record counts by kind, in canonical kind order.
    pub(crate) fn record_counts(&self) -> Result<Vec<(RecordKind, u64)>, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT record_kind, COUNT(*) FROM entries
                 GROUP BY record_kind ORDER BY record_kind",
            )
            .map_err(Self::classify_read)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(Self::classify_read)?;
        let mut counts = Vec::new();
        for row in rows {
            let (kind, count) = row.map_err(Self::classify_read)?;
            let Some(kind) = RecordKind::parse(&kind) else {
                return Err(StoreError::Corrupt);
            };
            counts.push((kind, count.max(0) as u64));
        }
        Ok(counts)
    }

    /// The total number of dependency edges.
    pub(crate) fn dependency_edge_count(&self) -> Result<u64, StoreError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT COUNT(*) FROM dependencies")
            .map_err(Self::classify_read)?;
        let count: i64 = statement
            .query_row([], |row| row.get(0))
            .map_err(Self::classify_read)?;
        Ok(count.max(0) as u64)
    }

    /// Deterministic, non-semantic eviction: over the entry or byte limit,
    /// evict by frozen retention class (opaque-reference kinds first,
    /// `source` last), larger payload first, smaller key digest first.
    /// Returns the number of entries removed.
    pub(crate) fn evict(
        &self,
        max_entries: usize,
        max_total_bytes: usize,
    ) -> Result<usize, StoreError> {
        if !self.writable {
            return Err(StoreError::ReadOnly);
        }
        let (entries, bytes): (i64, i64) = {
            let mut stmt = self
                .connection
                .prepare_cached("SELECT COUNT(*), COALESCE(SUM(payload_bytes), 0) FROM entries")
                .map_err(Self::classify_read)?;
            stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(Self::classify_read)?
        };
        let current_entries = entries.max(0) as usize;
        let current_bytes = bytes.max(0) as usize;
        if current_entries <= max_entries && current_bytes <= max_total_bytes {
            return Ok(0);
        }
        // Walk the ranked entries and stop at the first prefix that
        // satisfies both limits: deterministic, bounded, non-semantic.
        let victims = {
            let mut statement = self
                .connection
                .prepare_cached(
                    "SELECT entry_key_digest, payload_bytes FROM entries
                     ORDER BY CASE record_kind
                         WHEN 'context-key' THEN 0
                         WHEN 'artifact-manifest-key' THEN 1
                         WHEN 'adapter-result' THEN 2
                         WHEN 'adapter-capability' THEN 3
                         WHEN 'effect-fragment' THEN 4
                         WHEN 'graph-fragment' THEN 5
                         WHEN 'ir-fragment' THEN 6
                         WHEN 'parsed-fragment' THEN 7
                         WHEN 'source' THEN 8
                         ELSE 9
                     END ASC,
                     payload_bytes DESC,
                     entry_key_digest ASC",
                )
                .map_err(Self::classify_read)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(Self::classify_read)?;
            let mut evicted_bytes = 0usize;
            let mut cut = 0usize;
            let mut victims: Vec<String> = Vec::new();
            for row in rows {
                let (digest, payload_bytes) = row.map_err(Self::classify_read)?;
                victims.push(digest);
                evicted_bytes += payload_bytes.max(0) as usize;
                cut += 1;
                if cut + max_entries >= current_entries
                    && evicted_bytes + max_total_bytes >= current_bytes
                {
                    break;
                }
            }
            victims
        };
        if victims.is_empty() {
            return Ok(0);
        }
        self.begin_immediate()?;
        let delete_result: Result<(), rusqlite::Error> = (|| {
            let mut del_deps = self
                .connection
                .prepare_cached("DELETE FROM dependencies WHERE entry_key_digest = ?1")?;
            let mut del_entries = self
                .connection
                .prepare_cached("DELETE FROM entries WHERE entry_key_digest = ?1")?;
            for digest in &victims {
                del_deps.execute([digest])?;
                del_entries.execute([digest])?;
            }
            Ok(())
        })();
        if let Err(error) = delete_result {
            let _ = self.connection.execute_batch("ROLLBACK");
            return Err(Self::classify(error));
        }
        self.connection
            .execute_batch("COMMIT")
            .map_err(Self::classify)?;
        Ok(victims.len())
    }

    fn classify_read(error: rusqlite::Error) -> StoreError {
        match error {
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::DatabaseBusy
                    || code.code == rusqlite::ErrorCode::DatabaseLocked =>
            {
                StoreError::Locked
            }
            _ => StoreError::Corrupt,
        }
    }

    fn classify(error: rusqlite::Error) -> StoreError {
        match error {
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::DatabaseBusy
                    || code.code == rusqlite::ErrorCode::DatabaseLocked =>
            {
                StoreError::Locked
            }
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::SystemIoFailure
                    || code.code == rusqlite::ErrorCode::DiskFull =>
            {
                StoreError::Io
            }
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::NotADatabase
                    || code.code == rusqlite::ErrorCode::DatabaseCorrupt =>
            {
                StoreError::Corrupt
            }
            _ => StoreError::Io,
        }
    }
}

fn has_nonempty_wal(db_path: &Path) -> bool {
    let mut wal = OsString::from(db_path.as_os_str());
    wal.push("-wal");
    std::fs::metadata(PathBuf::from(wal))
        .map(|meta| meta.len() > 0)
        .unwrap_or(false)
}
