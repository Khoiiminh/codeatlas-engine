//! SQLite SnapshotStore and GraphReader (LOC-01). See docs/architecture/sqlite-storage.md.
mod codec;
mod encode;
mod query;
mod schema;
#[cfg(test)]
mod tests;

use codeatlas_application::RunContext;
use codeatlas_application::storage::*;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

pub use codeatlas_application::storage::StorageError;

/// One serialized connection. Independent instances coordinate through SQLite file locks.
pub struct SqliteStore {
    connection: Mutex<Connection>,
}

pub(crate) fn sql_error(e: rusqlite::Error) -> StorageError {
    match &e {
        rusqlite::Error::SqliteFailure(code, _) => match code.code {
            ErrorCode::DiskFull => StorageError::Full,
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => StorageError::Busy,
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                StorageError::Corrupt(e.to_string())
            }
            _ => StorageError::Unavailable(e.to_string()),
        },
        rusqlite::Error::FromSqlConversionFailure(..)
        | rusqlite::Error::InvalidColumnType(..)
        | rusqlite::Error::IntegralValueOutOfRange(..)
        | rusqlite::Error::Utf8Error(..) => StorageError::Corrupt(e.to_string()),
        _ => StorageError::Unavailable(e.to_string()),
    }
}
pub(crate) fn digest(payload: &str) -> String {
    codeatlas_core::ContentHash::from_bytes(Sha256::digest(payload.as_bytes()).into()).to_hex()
}

impl SqliteStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open_with_context(path, &RunContext::detached())
    }
    /// Open with cooperative cancellation, including SQLite's table/index integrity scan.
    pub fn open_with_context(
        path: impl AsRef<Path>,
        run: &RunContext<'_>,
    ) -> Result<Self, StorageError> {
        check_cancel(run)?;
        if path.as_ref().as_os_str().is_empty() {
            return Err(StorageError::Invalid(
                "file-backed database path is empty".into(),
            ));
        }
        // Deliberately omit SQLITE_OPEN_URI. Operator paths are literal file paths.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        Self::initialize(
            Connection::open_with_flags(path, flags).map_err(sql_error)?,
            run,
            false,
        )
    }
    pub fn in_memory() -> Result<Self, StorageError> {
        Self::initialize(
            Connection::open_in_memory().map_err(sql_error)?,
            &RunContext::detached(),
            true,
        )
    }
    fn initialize(
        mut conn: Connection,
        run: &RunContext<'_>,
        allow_memory: bool,
    ) -> Result<Self, StorageError> {
        check_cancel(run)?;
        conn.busy_timeout(Duration::from_millis(200))
            .map_err(sql_error)?;
        let integrity = Self::integrity_check(&mut conn, run)?;
        if integrity != "ok" {
            return Err(StorageError::Corrupt(integrity));
        }
        schema::migrate(&mut conn)?;
        check_cancel(run)?;
        let journal: String = conn
            .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))
            .map_err(sql_error)?;
        if journal != "delete" && !(allow_memory && journal == "memory") {
            return Err(StorageError::Unavailable(
                "durable rollback journal unavailable".into(),
            ));
        }
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(sql_error)?;
        conn.pragma_update(None, "temp_store", "MEMORY")
            .map_err(sql_error)?;
        check_cancel(run)?;
        Ok(Self {
            connection: Mutex::new(conn),
        })
    }
    fn integrity_check(
        conn: &mut Connection,
        run: &RunContext<'_>,
    ) -> Result<String, StorageError> {
        Self::integrity_check_with_builder(conn, run, std::thread::Builder::new())
    }
    fn integrity_check_with_builder(
        conn: &mut Connection,
        run: &RunContext<'_>,
        builder: std::thread::Builder,
    ) -> Result<String, StorageError> {
        // rusqlite owns a 'static callback. A scoped responder lets it consult the borrowed
        // token without unsafe lifetime extension, busy polling or a detached worker.
        std::thread::scope(|scope| {
            let (request, requests) = std::sync::mpsc::channel();
            let (answer, answers) = std::sync::mpsc::channel();
            builder
                .spawn_scoped(scope, move || {
                    while requests.recv().is_ok() {
                        if answer.send(run.is_cancelled()).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|_| {
                    StorageError::Unavailable("could not start integrity responder".into())
                })?;
            conn.progress_handler(
                1000,
                Some(move || request.send(()).is_err() || answers.recv().unwrap_or(true)),
            )
            .map_err(sql_error)?;
            let result = conn.pragma_query_value(None, "integrity_check", |r| r.get(0));
            // Removing the callback closes the request channel and joins the responder.
            conn.progress_handler(0, None::<fn() -> bool>)
                .map_err(sql_error)?;
            check_cancel(run)?;
            result.map_err(sql_error)
        })
    }
    fn lock(&self, run: &RunContext<'_>) -> Result<MutexGuard<'_, Connection>, StorageError> {
        let start = Instant::now();
        loop {
            check_cancel(run)?;
            match self.connection.try_lock() {
                Ok(c) => return Ok(c),
                Err(TryLockError::Poisoned(_)) => {
                    return Err(StorageError::Unavailable(
                        "storage connection poisoned".into(),
                    ));
                }
                Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_millis(200) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                _ => return Err(StorageError::Busy),
            }
        }
    }
    fn decode(
        id: &str,
        payload: &str,
        checksum: &str,
        run: &RunContext<'_>,
    ) -> Result<Snapshot, StorageError> {
        check_cancel(run)?;
        if digest(payload) != checksum {
            return Err(StorageError::Corrupt(format!(
                "snapshot {id}: checksum mismatch"
            )));
        }
        let snapshot: Snapshot = serde_json::from_str::<codec::Snapshot>(payload)
            .map_err(|e| StorageError::Corrupt(e.to_string()))?
            .into();
        if snapshot.info.snapshot_id != id {
            return Err(StorageError::Corrupt(
                "row and snapshot identities differ".into(),
            ));
        }
        snapshot.validate(run).map_err(|e| {
            if e == StorageError::Cancelled {
                e
            } else {
                StorageError::Corrupt(e.to_string())
            }
        })?;
        Ok(snapshot)
    }
    fn snapshots(&self, run: &RunContext<'_>) -> Result<Vec<Snapshot>, StorageError> {
        let mut connection = self.lock(run)?;
        let tx = connection.transaction().map_err(sql_error)?;
        let mut values = Vec::new();
        {
            let mut statement = tx
                .prepare("SELECT id,payload,digest FROM snapshots ORDER BY id")
                .map_err(sql_error)?;
            let mut rows = statement.query([]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                check_cancel(run)?;
                values.push(Self::decode(
                    &row.get::<_, String>(0).map_err(sql_error)?,
                    &row.get::<_, String>(1).map_err(sql_error)?,
                    &row.get::<_, String>(2).map_err(sql_error)?,
                    run,
                )?);
            }
        }
        tx.commit().map_err(sql_error)?;
        check_cancel(run)?;
        Ok(values)
    }
}
impl SnapshotStore for SqliteStore {
    fn save(&self, snapshot: &Snapshot, run: &RunContext<'_>) -> Result<(), StorageError> {
        snapshot.validate(run)?;
        let (payload, checksum) = encode::encode(snapshot, run)?;
        check_cancel(run)?;
        let mut connection = self.lock(run)?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM snapshots WHERE id=?1)",
                [&snapshot.info.snapshot_id],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if exists {
            return Err(StorageError::AlreadyExists);
        }
        tx.execute(
            "INSERT INTO snapshots(id,payload,digest) VALUES (?1,?2,?3)",
            params![snapshot.info.snapshot_id, payload, checksum],
        )
        .map_err(sql_error)?;
        check_cancel(run)?;
        tx.commit().map_err(sql_error)
    }
    fn get(&self, id: &str, run: &RunContext<'_>) -> Result<Snapshot, StorageError> {
        let connection = self.lock(run)?;
        let raw: Option<(String, String)> = connection
            .query_row(
                "SELECT payload,digest FROM snapshots WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(sql_error)?;
        let (payload, checksum) = raw.ok_or(StorageError::NotFound)?;
        Self::decode(id, &payload, &checksum, run)
    }
    fn list(
        &self,
        repository: Option<&str>,
        limit: Option<usize>,
        run: &RunContext<'_>,
    ) -> Result<Vec<SnapshotInfo>, StorageError> {
        let mut infos: Vec<_> = self
            .snapshots(run)?
            .into_iter()
            .filter(|s| repository.is_none_or(|name| s.info.repository.name == name))
            .map(|s| Ok((timestamp(&s.info.created_at)?, s.info)))
            .collect::<Result<_, StorageError>>()?;
        infos.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.snapshot_id.cmp(&y.snapshot_id)));
        check_cancel(run)?;
        let mut result = Vec::new();
        for (_, info) in infos.into_iter().take(limit.unwrap_or(usize::MAX)) {
            check_cancel(run)?;
            result.push(info);
        }
        check_cancel(run)?;
        Ok(result)
    }
    fn latest(&self, repository: &str, run: &RunContext<'_>) -> Result<SnapshotInfo, StorageError> {
        let mut latest = None;
        for info in self.list(Some(repository), None, run)? {
            check_cancel(run)?;
            if info.status == "complete" {
                latest = Some(info);
                break;
            }
        }
        check_cancel(run)?;
        latest.ok_or(StorageError::NotFound)
    }
    fn delete(&self, id: &str, run: &RunContext<'_>) -> Result<(), StorageError> {
        let mut connection = self.lock(run)?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let count = tx
            .execute("DELETE FROM snapshots WHERE id=?1", [id])
            .map_err(sql_error)?;
        if count == 0 {
            return Err(StorageError::NotFound);
        }
        check_cancel(run)?;
        tx.commit().map_err(sql_error)
    }
}
impl GraphReader for SqliteStore {
    fn query(
        &self,
        id: &str,
        query: &GraphQuery,
        run: &RunContext<'_>,
    ) -> Result<GraphQueryResult, StorageError> {
        let snapshot = self.get(id, run).map_err(|e| {
            if e == StorageError::NotFound {
                StorageError::SnapshotNotFound
            } else {
                e
            }
        })?;
        query::query(&snapshot, query, run)
    }
}
