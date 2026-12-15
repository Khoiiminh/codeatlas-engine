//! Physical database versioning. No best-effort repair or downgrade.
use crate::{StorageError, sql_error};
use rusqlite::{Connection, TransactionBehavior};
pub(crate) const APPLICATION_ID: i64 = 1128354865;
pub(crate) const VERSION: i64 = 1;
const CREATE: &str = "CREATE TABLE snapshots (id TEXT PRIMARY KEY NOT NULL, payload TEXT NOT NULL, digest TEXT NOT NULL) STRICT;";

pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StorageError> {
    migrate_with(conn, CREATE)
}
fn migrate_with(conn: &mut Connection, ddl: &str) -> Result<(), StorageError> {
    // Acquire the write lock before inspecting: two simultaneous first opens must not race.
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    let app: i64 = tx
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(sql_error)?;
    let version: i64 = tx
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(sql_error)?;
    let objects: i64 = tx
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'",
            [],
            |r| r.get(0),
        )
        .map_err(sql_error)?;
    if app == 0 && version == 0 && objects == 0 {
        tx.execute_batch(ddl)
            .map_err(|e| StorageError::Migration(e.to_string()))?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(sql_error)?;
        tx.pragma_update(None, "user_version", VERSION)
            .map_err(sql_error)?;
    } else if app != APPLICATION_ID || version != VERSION {
        return Err(StorageError::Migration(format!(
            "unsupported database identity/version: {app}/{version}; file left intact"
        )));
    }
    // Reject extra objects such as triggers that could change the immutable-save semantics.
    let definitions: Vec<(String, String)> = {
        let mut statement = tx
            .prepare(
                "SELECT name, sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY name",
            )
            .map_err(sql_error)?;
        statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(sql_error)?
            .collect::<Result<_, _>>()
            .map_err(sql_error)?
    };
    if definitions.len() != 1
        || definitions[0].0 != "snapshots"
        || definitions[0].1.trim_end_matches(';') != CREATE.trim_end_matches(';')
    {
        return Err(StorageError::Migration(
            "unexpected schema; file left intact".into(),
        ));
    }
    tx.commit().map_err(sql_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_initial_migration_rolls_back_ddl_and_version() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert!(matches!(
            migrate_with(&mut conn, "CREATE TABLE scratch(x); SELECT no_such_column;"),
            Err(StorageError::Migration(_))
        ));
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='scratch'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 0);
        migrate(&mut conn).unwrap();
    }
}
