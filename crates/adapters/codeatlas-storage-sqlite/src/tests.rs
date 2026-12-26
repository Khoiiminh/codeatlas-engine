//! Synthetic failure/recovery tests. Keep their databases for diagnosis; never fill the host disk.
use super::*;
use codeatlas_application::{CancellationToken, NoProgress};
use serde_json::json;
use std::path::PathBuf;

#[test]
fn n02_integrity_responder_spawn_failure_is_unavailable_without_panic() {
    let mut conn = Connection::open_in_memory().unwrap();
    let result = SqliteStore::integrity_check_with_builder(
        &mut conn,
        &RunContext::detached(),
        std::thread::Builder::new().stack_size(usize::MAX),
    );
    assert!(
        matches!(result, Err(StorageError::Unavailable(_))),
        "{result:?}"
    );
    assert_eq!(
        SqliteStore::integrity_check(&mut conn, &RunContext::detached()).unwrap(),
        "ok"
    );
}

fn sample(id: &str) -> Snapshot {
    serde_json::from_value::<codec::Snapshot>(json!({
        "info": {"snapshotId":id,"repository":{"name":"synthetic"},"source":{"contentFingerprint":"ab".repeat(32)},
            "contractVersion":"0.1.0","engineVersion":"0.1.0-test","configFingerprint":"cd".repeat(32),
            "createdAt":"2026-12-12T10:00:00Z","status":"complete",
            "stats":{"files":1,"nodes":2,"edges":1,"unresolvedEdges":0,"diagnostics":1}},
        "nodes":[
            {"id":"file:a.ts","kind":"file","name":"a.ts","language":"typescript","contentHash":"ef".repeat(32),
                "location":{"path":"a.ts","range":{"start":{"line":0,"character":0},"end":{"line":10,"character":0}}}},
            {"id":"symbol:a.ts#f","kind":"function","name":"f","qualifiedName":"f","exported":true,"language":"typescript",
                "location":{"path":"a.ts","range":{"start":{"line":1,"character":0},"end":{"line":1,"character":5}}}}
        ],
        "edges":[{"id":"legacy-contains-id","kind":"contains","source":"file:a.ts","target":"symbol:a.ts#f","resolution":"resolved",
            "evidence":[{"kind":"syntactic","analyzer":"tree-sitter","detail":"original detail retained",
                "location":{"path":"a.ts","range":{"start":{"line":1,"character":0},"end":{"line":1,"character":5}}}}]}],
        "diagnostics":[{"severity":"warning","code":"CA2001","message":"synthetic incomplete analysis warning"}]
    })).unwrap().into()
}
fn database() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    loop {
        let dir = std::env::temp_dir().join(format!(
            "loc01-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        // Atomic creation refuses reuse, including retained directories from an earlier process.
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir.join("store.sqlite"),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("cannot create synthetic database directory: {e}"),
        }
    }
}
static RUN: std::sync::LazyLock<RunContext<'static>> =
    std::sync::LazyLock::new(RunContext::detached);

#[test]
fn a1_s01_file_backed_open_rejects_ephemeral_sqlite_selectors() {
    for path in [":memory:", ""] {
        assert!(
            SqliteStore::open(path).is_err(),
            "{path:?} cannot be a durable store"
        );
    }
    assert!(
        SqliteStore::in_memory().is_ok(),
        "explicit test-only memory API remains separate"
    );
}

#[test]
fn preserves_optional_fields_metadata_evidence_and_sql_text_after_reopen() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let mut s = sample("quote'; DROP TABLE snapshots; --");
    s.info.repository.remote_url = Some("https://example.invalid/synthetic".into());
    s.info.source.commit = Some("0123456789abcdef".into());
    s.info.source.dirty = Some(false);
    s.info.completed_at = Some("2026-12-12T17:00:01.123456789+07:00".into());
    store.save(&s, &RUN).unwrap();
    drop(store);
    let reopened = SqliteStore::open(path).unwrap();
    assert_eq!(reopened.get(&s.info.snapshot_id, &RUN).unwrap(), s);
    assert_eq!(
        reopened.list(None, None, &RUN).unwrap(),
        vec![s.info.clone()]
    );
    assert_eq!(reopened.delete("absent", &RUN), Err(StorageError::NotFound));
    assert_eq!(reopened.get(&s.info.snapshot_id, &RUN).unwrap(), s);
}

#[test]
fn sorts_real_instants_and_id_ties_not_timestamp_text() {
    let store = SqliteStore::in_memory().unwrap();
    for (id, time) in [
        ("b", "2026-12-12T10:00:00Z"),
        ("a", "2026-12-12T17:00:00+07:00"),
        ("c", "2026-12-12T09:30:00Z"),
        ("d", "2026-12-12T10:00:00.001Z"),
    ] {
        let mut s = sample(id);
        s.info.created_at = time.into();
        store.save(&s, &RUN).unwrap();
    }
    let ids: Vec<_> = store
        .list(None, None, &RUN)
        .unwrap()
        .into_iter()
        .map(|s| s.snapshot_id)
        .collect();
    assert_eq!(ids, ["d", "a", "b", "c"]);
    assert!(store.list(None, Some(0), &RUN).unwrap().is_empty());
    assert!(store.list(Some("other"), None, &RUN).unwrap().is_empty());
}

#[test]
fn duplicate_and_invalid_save_never_change_previous_snapshot() {
    let store = SqliteStore::in_memory().unwrap();
    let s = sample("one");
    store.save(&s, &RUN).unwrap();
    let mut duplicate = s.clone();
    duplicate.diagnostics[0].message = "changed".into();
    assert_eq!(
        store.save(&duplicate, &RUN),
        Err(StorageError::AlreadyExists)
    );
    let mut bad = sample("bad");
    bad.edges[0].target = Some("symbol:missing".into());
    assert!(matches!(
        store.save(&bad, &RUN),
        Err(StorageError::Invalid(_))
    ));
    assert_eq!(store.get("one", &RUN).unwrap(), s);
    assert_eq!(store.get("bad", &RUN), Err(StorageError::NotFound));
}

struct CancelWhileLocked<'a>(&'a Mutex<Connection>);
impl CancellationToken for CancelWhileLocked<'_> {
    fn is_cancelled(&self) -> bool {
        matches!(self.0.try_lock(), Err(TryLockError::WouldBlock))
    }
}
#[test]
fn cancellation_after_insert_and_delete_rolls_back_the_transaction() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let original = sample("one");
    store.save(&original, &RUN).unwrap();
    let token = CancelWhileLocked(&store.connection);
    let run = RunContext::new(&token, &NoProgress);
    assert_eq!(
        store.save(&sample("two"), &run),
        Err(StorageError::Cancelled)
    );
    assert_eq!(store.delete("one", &run), Err(StorageError::Cancelled));
    assert_eq!(store.get("two", &RUN), Err(StorageError::NotFound));
    drop(store);
    assert_eq!(
        SqliteStore::open(path).unwrap().get("one", &RUN).unwrap(),
        original
    );
}

#[test]
fn pre_cancelled_operations_never_return_partial_results_or_modify_data() {
    let store = SqliteStore::in_memory().unwrap();
    let original = sample("one");
    store.save(&original, &RUN).unwrap();
    let flag = codeatlas_application::CancelFlag::new();
    flag.cancel();
    let run = RunContext::new(&flag, &NoProgress);
    assert_eq!(
        store.save(&sample("two"), &run),
        Err(StorageError::Cancelled)
    );
    assert_eq!(store.get("one", &run), Err(StorageError::Cancelled));
    assert_eq!(store.list(None, None, &run), Err(StorageError::Cancelled));
    assert_eq!(
        store.latest("synthetic", &run),
        Err(StorageError::Cancelled)
    );
    assert_eq!(store.delete("one", &run), Err(StorageError::Cancelled));
    assert_eq!(store.get("one", &RUN).unwrap(), original);
}

#[test]
fn sqlite_full_error_preserves_saved_data_and_connection_recovers() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let original = sample("one");
    store.save(&original, &RUN).unwrap();
    {
        let conn = store.connection.lock().unwrap();
        let pages: i64 = conn
            .pragma_query_value(None, "page_count", |r| r.get(0))
            .unwrap();
        conn.pragma_update(None, "max_page_count", pages).unwrap();
    }
    let mut huge = sample("two");
    huge.diagnostics[0].message = "x".repeat(1024 * 1024);
    assert_eq!(store.save(&huge, &RUN), Err(StorageError::Full));
    assert_eq!(store.get("one", &RUN).unwrap(), original);
    assert_eq!(store.get("two", &RUN), Err(StorageError::NotFound));
    store
        .connection
        .lock()
        .unwrap()
        .pragma_update(None, "max_page_count", 1_000_000)
        .unwrap();
    store.save(&sample("three"), &RUN).unwrap();
    drop(store);
    assert_eq!(
        SqliteStore::open(path).unwrap().get("one", &RUN).unwrap(),
        original
    );
}

#[test]
fn valid_payload_with_stale_checksum_is_rejected_by_every_snapshot_reader() {
    let store = SqliteStore::in_memory().unwrap();
    let original = sample("checksum");
    store.save(&original, &RUN).unwrap();
    assert_eq!(store.get("checksum", &RUN).unwrap(), original);

    let mut changed = original.clone();
    changed.edges[0].evidence[0].detail = Some("valid but altered evidence detail".into());
    assert_ne!(changed, original);
    changed.validate(&RUN).unwrap();
    let payload = serde_json::to_string(&codec::Snapshot::from(changed.clone())).unwrap();
    let decoded: Snapshot = serde_json::from_str::<codec::Snapshot>(&payload)
        .unwrap()
        .into();
    assert_eq!(decoded, changed);
    decoded.validate(&RUN).unwrap();
    {
        let conn = store.connection.lock().unwrap();
        let checksum: String = conn
            .query_row(
                "SELECT digest FROM snapshots WHERE id='checksum'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(digest(&payload), checksum);
        assert_eq!(
            conn.execute(
                "UPDATE snapshots SET payload=?1 WHERE id='checksum'",
                [&payload],
            )
            .unwrap(),
            1
        );
        let retained: String = conn
            .query_row(
                "SELECT digest FROM snapshots WHERE id='checksum'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(retained, checksum);
    }
    let expected = StorageError::Corrupt("snapshot checksum: checksum mismatch".into());
    assert_eq!(store.get("checksum", &RUN), Err(expected.clone()));
    assert_eq!(store.latest("synthetic", &RUN), Err(expected.clone()));
    assert_eq!(store.list(None, None, &RUN), Err(expected));

    // The same persisted payload passes every reader once its digest matches.
    store
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE snapshots SET digest=?1 WHERE id='checksum'",
            [digest(&payload)],
        )
        .unwrap();
    assert_eq!(store.get("checksum", &RUN).unwrap(), changed);
    assert_eq!(store.latest("synthetic", &RUN).unwrap(), changed.info);
    assert_eq!(store.list(None, None, &RUN).unwrap(), vec![changed.info]);
}

#[test]
fn changed_payload_is_a_clear_corruption_error_even_if_json_is_valid() {
    let store = SqliteStore::in_memory().unwrap();
    store.save(&sample("one"), &RUN).unwrap();
    store
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE snapshots SET payload='{}' WHERE id='one'", [])
        .unwrap();
    assert!(matches!(
        store.get("one", &RUN),
        Err(StorageError::Corrupt(_))
    ));
    assert!(matches!(
        store.list(None, None, &RUN),
        Err(StorageError::Corrupt(_))
    ));
}

#[test]
fn reload_checks_graph_invariants_even_with_a_matching_checksum() {
    for defect in [
        "target",
        "evidence",
        "container",
        "duplicate-node",
        "duplicate-edge",
        "stats",
        "resolution",
        "diagnostic",
    ] {
        let store = SqliteStore::in_memory().unwrap();
        let mut bad = sample("one");
        match defect {
            "target" => bad.edges[0].target = Some("missing".into()),
            "evidence" => bad.edges[0].evidence.clear(),
            "container" => {
                bad.edges.clear();
                bad.info.stats.edges = 0;
            }
            "duplicate-node" => {
                bad.nodes.push(bad.nodes[0].clone());
                bad.info.stats.nodes += 1;
            }
            "duplicate-edge" => {
                bad.edges.push(bad.edges[0].clone());
                bad.info.stats.edges += 1;
            }
            "stats" => bad.info.stats.nodes = 99,
            "resolution" => bad.edges[0].resolution = "unresolved".into(),
            "diagnostic" => bad.diagnostics[0].severity = "quiet".into(),
            _ => unreachable!(),
        }
        let payload = serde_json::to_string(&codec::Snapshot::from(bad)).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO snapshots VALUES('one',?1,?2)",
                params![payload, digest(&payload)],
            )
            .unwrap();
        assert!(
            matches!(store.get("one", &RUN), Err(StorageError::Corrupt(_))),
            "{defect}"
        );
    }
}

#[test]
fn damaged_file_and_unknown_or_future_database_are_never_reset() {
    let corrupt = database();
    std::fs::write(&corrupt, b"synthetic damaged database bytes").unwrap();
    let before = std::fs::read(&corrupt).unwrap();
    assert!(matches!(
        SqliteStore::open(&corrupt),
        Err(StorageError::Corrupt(_))
    ));
    assert_eq!(std::fs::read(corrupt).unwrap(), before);
    for version in [0, 2] {
        let path = database();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE history(value TEXT); INSERT INTO history VALUES('keep me');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        drop(conn);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            SqliteStore::open(&path),
            Err(StorageError::Migration(_))
        ));
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    store.save(&sample("existing-history"), &RUN).unwrap();
    drop(store);
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 2).unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    assert!(matches!(
        SqliteStore::open(&path),
        Err(StorageError::Migration(_))
    ));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let conn = Connection::open(path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM snapshots WHERE id='existing-history'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn write_contention_is_bounded_and_does_not_erase_existing_snapshots() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let original = sample("one");
    store.save(&original, &RUN).unwrap();
    let mut other = Connection::open(&path).unwrap();
    let tx = other
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let started = Instant::now();
    assert_eq!(store.save(&sample("two"), &RUN), Err(StorageError::Busy));
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(tx);
    store.save(&sample("two"), &RUN).unwrap();
    assert_eq!(store.get("one", &RUN).unwrap(), original);
}

#[test]
fn interruption_child() {
    let Some(path) = std::env::var_os("LOC01_CHILD_DB") else {
        return;
    };
    let mut conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "cache_size", 2).unwrap();
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let mut value = sample("interrupted");
    value.diagnostics[0].message = "x".repeat(2 * 1024 * 1024);
    let payload = serde_json::to_string(&codec::Snapshot::from(value)).unwrap();
    tx.execute(
        "INSERT INTO snapshots VALUES ('interrupted',?1,?2)",
        params![payload, digest(&payload)],
    )
    .unwrap();
    std::fs::write(
        PathBuf::from(path).with_extension("ready"),
        b"transaction is uncommitted",
    )
    .unwrap();
    std::thread::sleep(Duration::from_secs(15));
    drop(tx);
}

#[test]
fn killed_writer_recovers_rollback_journal_and_preserves_previous_snapshot() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let original = sample("one");
    store.save(&original, &RUN).unwrap();
    drop(store);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::interruption_child", "--nocapture"])
        .env("LOC01_CHILD_DB", &path)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.with_extension("ready").exists()
        && Instant::now() < deadline
        && child.try_wait().unwrap().is_none()
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ready = path.with_extension("ready").exists();
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    child.wait().unwrap();
    assert!(ready, "child never reached its uncommitted insert");
    let reopened = SqliteStore::open(path).unwrap();
    assert_eq!(reopened.get("one", &RUN).unwrap(), original);
    assert_eq!(
        reopened.get("interrupted", &RUN),
        Err(StorageError::NotFound)
    );
    reopened.save(&sample("recovered"), &RUN).unwrap();
}

#[test]
fn independent_connections_and_shared_port_are_thread_safe() {
    fn require_ports<T: SnapshotStore + GraphReader + Send + Sync>() {}
    require_ports::<SqliteStore>();
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let other = SqliteStore::open(path).unwrap();
    store.save(&sample("one"), &RUN).unwrap();
    assert_eq!(other.get("one", &RUN).unwrap(), sample("one"));
    other.delete("one", &RUN).unwrap();
    assert_eq!(store.get("one", &RUN), Err(StorageError::NotFound));
}

#[test]
fn empty_evidence_detail_remains_present_after_reopen() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let mut s = sample("empty-detail");
    s.edges[0].evidence[0].detail = Some(String::new());
    store.save(&s, &RUN).unwrap();
    drop(store);
    let loaded = SqliteStore::open(path)
        .unwrap()
        .get("empty-detail", &RUN)
        .unwrap();
    assert_eq!(loaded.edges[0].evidence[0].detail.as_deref(), Some(""));
    assert_eq!(loaded, s);
}

struct CancelWhenCommitted(Mutex<Connection>);
impl CancellationToken for CancelWhenCommitted {
    fn is_cancelled(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM snapshots WHERE id='committed')",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }
}
#[test]
fn cancellation_after_commit_still_acknowledges_saved_snapshot() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    // An independent reader sees the row only once the save transaction has committed.
    let token = CancelWhenCommitted(Mutex::new(Connection::open(&path).unwrap()));
    let run = RunContext::new(&token, &NoProgress);
    let s = sample("committed");
    assert_eq!(store.save(&s, &run), Ok(()));
    assert!(token.is_cancelled());
    assert_eq!(store.get("committed", &RUN).unwrap(), s);
}

#[test]
fn failed_snapshots_must_have_accurate_statistics_on_save_and_reload() {
    let store = SqliteStore::in_memory().unwrap();
    for field in ["nodes", "edges"] {
        let mut s = sample(field);
        s.info.status = "failed".into();
        match field {
            "nodes" => s.info.stats.nodes += 1,
            "edges" => s.info.stats.edges += 1,
            _ => unreachable!(),
        }
        assert!(matches!(
            store.save(&s, &RUN),
            Err(StorageError::Invalid(_))
        ));
        assert_eq!(store.get(field, &RUN), Err(StorageError::NotFound));
        let payload = serde_json::to_string(&codec::Snapshot::from(s)).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO snapshots VALUES(?1,?2,?3)",
                params![field, payload, digest(&payload)],
            )
            .unwrap();
        assert!(matches!(
            store.get(field, &RUN),
            Err(StorageError::Corrupt(_))
        ));
    }
}

#[test]
fn sqlite_cache_is_a_user_table_and_refusal_keeps_the_entire_file() {
    for codeatlas_identity in [false, true] {
        let path = database();
        if codeatlas_identity {
            drop(SqliteStore::open(&path).unwrap());
        }
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sqliteCache(value TEXT); INSERT INTO sqliteCache VALUES('keep me');",
        )
        .unwrap();
        let identity: (i64, i64) = (
            conn.pragma_query_value(None, "application_id", |r| r.get(0))
                .unwrap(),
            conn.pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap(),
        );
        drop(conn);
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            SqliteStore::open(&path),
            Err(StorageError::Migration(_))
        ));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "schema, identity and rows must stay intact"
        );
        let conn = Connection::open(path).unwrap();
        assert_eq!(
            conn.query_row("SELECT value FROM sqliteCache", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "keep me"
        );
        assert_eq!(
            (
                conn.pragma_query_value(None, "application_id", |r| r.get::<_, i64>(0))
                    .unwrap(),
                conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                    .unwrap(),
            ),
            identity
        );
    }
}

#[test]
fn missing_index_entry_is_corrupt_even_when_quick_check_passes() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    store.save(&sample("one"), &RUN).unwrap();
    let conn = store.connection.lock().unwrap();
    let page_size = conn
        .pragma_query_value(None, "page_size", |r| r.get::<_, u32>(0))
        .unwrap() as usize;
    let root = conn
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name='sqlite_autoindex_snapshots_1'",
            [],
            |r| r.get::<_, u32>(0),
        )
        .unwrap() as usize;
    drop(conn);
    drop(store);
    // Synthetic one-row database: change only the index key, preserving its entry count.
    let mut bytes = std::fs::read(&path).unwrap();
    let header = (root - 1) * page_size;
    assert_eq!(bytes[header], 0x0a, "expected an index leaf page");
    let cell = u16::from_be_bytes([bytes[header + 8], bytes[header + 9]]) as usize;
    let key = bytes[header + cell..header + page_size]
        .windows(3)
        .position(|w| w == b"one")
        .unwrap();
    bytes[header + cell + key..header + cell + key + 3].copy_from_slice(b"two");
    std::fs::write(&path, bytes).unwrap();
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        conn.pragma_query_value(None, "quick_check", |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM snapshots NOT INDEXED", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM snapshots WHERE id='one'", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    drop(conn);
    assert!(matches!(
        SqliteStore::open(path),
        Err(StorageError::Corrupt(_))
    ));
}

#[test]
fn malformed_snapshot_text_is_corrupt_on_get_and_list() {
    for column in ["payload", "digest", "id"] {
        let store = SqliteStore::in_memory().unwrap();
        store.save(&sample("one"), &RUN).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                &format!("UPDATE snapshots SET {column}=CAST(x'80' AS TEXT)"),
                [],
            )
            .unwrap();
        if column != "id" {
            assert!(
                matches!(store.get("one", &RUN), Err(StorageError::Corrupt(_))),
                "{column}"
            );
        }
        assert!(
            matches!(store.list(None, None, &RUN), Err(StorageError::Corrupt(_))),
            "{column}"
        );
    }
    assert!(matches!(
        sql_error(rusqlite::Error::InvalidColumnType(
            1,
            "payload".into(),
            rusqlite::types::Type::Blob
        )),
        StorageError::Corrupt(_)
    ));
}

fn search(text: &str) -> GraphQuery {
    GraphQuery {
        kind: "find_symbols".into(),
        text: Some(text.into()),
        node_id: None,
        edge_kinds: None,
        depth: None,
        limit: None,
    }
}

fn named_sample(name: &str) -> Snapshot {
    let mut s = sample("named");
    s.nodes[1].id = format!("symbol:a.ts#{name}");
    s.nodes[1].name = name.into();
    s.nodes[1].qualified_name = Some(name.into());
    s.edges[0].target = Some(s.nodes[1].id.clone());
    s
}

#[test]
fn search_folds_unicode_and_matches_substrings() {
    for (name, text) in [
        ("loadUserById", "USER"),
        ("ς", "Σ"),
        ("Σ", "ς"),
        ("Straße", "STRASSE"),
        ("ﬃ", "FFI"),
    ] {
        let s = named_sample(name);
        let store = SqliteStore::in_memory().unwrap();
        store.save(&s, &RUN).unwrap();
        let result = store.query("named", &search(text), &RUN).unwrap();
        assert_eq!(result.nodes, vec![s.nodes[1].clone()], "{name} / {text}");
        assert!(result.edges.is_empty());
        assert!(!result.truncated);
    }
}

struct CancelOnCheck(std::sync::atomic::AtomicUsize, usize);
impl CancellationToken for CancelOnCheck {
    fn is_cancelled(&self) -> bool {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= self.1
    }
}
#[test]
fn symbol_search_checks_cancellation_after_collecting_and_sorting() {
    let s = named_sample("f");
    let token = CancelOnCheck(std::sync::atomic::AtomicUsize::new(0), 1 + s.nodes.len());
    let run = RunContext::new(&token, &NoProgress);
    assert_eq!(
        query::query(&s, &search("f"), &run),
        Err(StorageError::Cancelled)
    );
}

#[test]
fn traversal_expands_shared_node_at_shortest_distance() {
    let mut s = sample("bfs");
    for name in ["b", "c", "d", "e", "z"] {
        let n = named_sample(name).nodes[1].clone();
        let mut contains = s.edges[0].clone();
        contains.id = format!("contains-{name}");
        contains.target = Some(n.id.clone());
        s.nodes.push(n);
        s.edges.push(contains);
    }
    // Stack traversal reaches d through z,c first, at the depth limit, and loses e.
    // Queue traversal reaches d through b first: f -> b -> d -> e.
    for (source, target) in [
        ("f", "b"),
        ("f", "z"),
        ("z", "c"),
        ("c", "d"),
        ("b", "d"),
        ("d", "e"),
    ] {
        let mut edge = s.edges[0].clone();
        edge.id = format!("calls-{source}-{target}");
        edge.kind = "calls".into();
        edge.source = format!("symbol:a.ts#{source}");
        edge.target = Some(format!("symbol:a.ts#{target}"));
        s.edges.push(edge);
    }
    s.info.stats.nodes = 7;
    s.info.stats.edges = 12;
    let store = SqliteStore::in_memory().unwrap();
    store.save(&s, &RUN).unwrap();
    let q = GraphQuery {
        kind: "callees".into(),
        node_id: Some("symbol:a.ts#f".into()),
        depth: Some(3),
        limit: None,
        text: None,
        edge_kinds: None,
    };
    let result = store.query("bfs", &q, &RUN).unwrap();
    assert_eq!(
        result
            .nodes
            .iter()
            .map(|n| n.id.as_str())
            .collect::<Vec<_>>(),
        [
            "symbol:a.ts#b",
            "symbol:a.ts#c",
            "symbol:a.ts#d",
            "symbol:a.ts#e",
            "symbol:a.ts#z"
        ]
    );
    assert_eq!(
        result
            .edges
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        [
            "calls-b-d",
            "calls-c-d",
            "calls-d-e",
            "calls-f-b",
            "calls-f-z",
            "calls-z-c"
        ]
    );
    assert!(!result.truncated);
}

#[test]
fn stored_identity_and_all_location_paths_are_validated() {
    for defect in [
        "empty-file-name",
        "short-name",
        "external-empty",
        "external-name",
        "diagnostic-drive",
        "node-drive",
        "evidence-drive",
    ] {
        let mut s = sample("bad");
        match defect {
            "empty-file-name" => s.nodes[0].name.clear(),
            "short-name" => s.nodes[1].name = "total".into(),
            "external-empty" | "external-name" => {
                let mut n = s.nodes[0].clone();
                n.id = "external:".into();
                n.name = if defect == "external-empty" {
                    ""
                } else {
                    "react"
                }
                .into();
                n.kind = "external_module".into();
                n.location = None;
                let mut e = s.edges[0].clone();
                e.id = "import".into();
                e.kind = "imports".into();
                e.target = Some(n.id.clone());
                s.nodes.push(n);
                s.edges.push(e);
                s.info.stats.nodes += 1;
                s.info.stats.edges += 1;
            }
            "diagnostic-drive" => {
                let mut loc = s.nodes[0].location.clone().unwrap();
                loc.path = "D:/sample.ts".into();
                s.diagnostics[0].location = Some(loc);
            }
            "node-drive" => {
                s.nodes[0].id = "file:D:/sample.ts".into();
                s.nodes[0].location.as_mut().unwrap().path = "D:/sample.ts".into();
                s.edges[0].source = s.nodes[0].id.clone();
            }
            "evidence-drive" => s.edges[0].evidence[0].location.path = "D:/sample.ts".into(),
            _ => unreachable!(),
        }
        let store = SqliteStore::in_memory().unwrap();
        assert!(
            matches!(store.save(&s, &RUN), Err(StorageError::Invalid(_))),
            "{defect}"
        );
        let payload = serde_json::to_string(&codec::Snapshot::from(s)).unwrap();
        store
            .connection
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO snapshots VALUES('bad',?1,?2)",
                params![payload, digest(&payload)],
            )
            .unwrap();
        assert!(
            matches!(store.get("bad", &RUN), Err(StorageError::Corrupt(_))),
            "{defect}"
        );
    }
}

#[test]
fn leap_second_snapshots_sort_between_last_second_and_midnight() {
    let store = SqliteStore::in_memory().unwrap();
    for (id, time) in [
        ("before", "2016-12-31T23:59:59.999Z"),
        ("leap", "2016-12-31T23:59:60Z"),
        ("offset-leap", "2017-01-01T06:59:60+07:00"),
        ("after", "2017-01-01T00:00:00Z"),
    ] {
        let mut s = sample(id);
        s.info.created_at = time.into();
        store.save(&s, &RUN).unwrap();
        assert_eq!(store.get(id, &RUN).unwrap(), s);
    }
    assert_eq!(
        store
            .list(None, None, &RUN)
            .unwrap()
            .iter()
            .map(|i| i.snapshot_id.as_str())
            .collect::<Vec<_>>(),
        ["after", "leap", "offset-leap", "before"]
    );
    assert_eq!(
        store.latest("synthetic", &RUN).unwrap().snapshot_id,
        "after"
    );
}

#[test]
fn cancellable_open_stops_before_creating_a_file_and_inside_integrity_scan() {
    let path = database();
    let flag = codeatlas_application::CancelFlag::new();
    flag.cancel();
    assert!(matches!(
        SqliteStore::open_with_context(&path, &RunContext::new(&flag, &NoProgress)),
        Err(StorageError::Cancelled)
    ));
    assert!(!path.exists());
    let store = SqliteStore::open(&path).unwrap();
    for i in 0..200 {
        store.save(&sample(&format!("row-{i}")), &RUN).unwrap();
    }
    let mut expected: Vec<_> = (0..200).map(|i| format!("row-{i}")).collect();
    expected.sort();
    let row_ids = |store: &SqliteStore| {
        store
            .list(None, None, &RUN)
            .unwrap()
            .into_iter()
            .map(|info| info.snapshot_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row_ids(&store),
        expected,
        "integrity test setup must contain only its own rows"
    );
    drop(store);
    let before = std::fs::read(&path).unwrap();
    // The first two checks are entry/initialization; the third is SQLite's progress callback.
    let token = CancelOnCheck(std::sync::atomic::AtomicUsize::new(0), 2);
    let start = Instant::now();
    assert!(matches!(
        SqliteStore::open_with_context(&path, &RunContext::new(&token, &NoProgress)),
        Err(StorageError::Cancelled)
    ));
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(token.0.load(std::sync::atomic::Ordering::SeqCst) >= 4);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(row_ids(&SqliteStore::open(path).unwrap()), expected);
}

fn external_sample() -> Snapshot {
    let mut s = sample("external-location");
    let mut external = s.nodes[0].clone();
    external.id = "external:pkg".into();
    external.kind = "external_module".into();
    external.name = "pkg".into();
    let mut imports = s.edges[0].clone();
    imports.id = "imports-pkg".into();
    imports.kind = "imports".into();
    imports.target = Some(external.id.clone());
    s.nodes.push(external);
    s.edges.push(imports);
    s.info.stats.nodes = 3;
    s.info.stats.edges = 2;
    s
}

fn member_sample() -> Snapshot {
    let mut s = sample("member-export");
    s.nodes[1].id = "symbol:a.ts#Box".into();
    s.nodes[1].name = "Box".into();
    s.nodes[1].qualified_name = Some("Box".into());
    s.nodes[1].kind = "class".into();
    s.nodes[1].location.as_mut().unwrap().range.end.line = 9;
    s.edges[0].target = Some(s.nodes[1].id.clone());
    let mut method = s.nodes[1].clone();
    method.id = "symbol:a.ts#Box.open".into();
    method.name = "open".into();
    method.qualified_name = Some("Box.open".into());
    method.kind = "method".into();
    method.exported = Some(false);
    method.location.as_mut().unwrap().range.start.line = 2;
    method.location.as_mut().unwrap().range.end.line = 3;
    let mut contains = s.edges[0].clone();
    contains.id = "contains-method".into();
    contains.source = s.nodes[1].id.clone();
    contains.target = Some(method.id.clone());
    contains.evidence[0].location = method.location.clone().unwrap();
    s.nodes.push(method);
    s.edges.push(contains);
    s.info.stats.nodes = 3;
    s.info.stats.edges = 2;
    s
}

fn rejects_on_save_and_reload(s: Snapshot, message: &str) {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    let id = s.info.snapshot_id.clone();
    assert_eq!(
        store.save(&s, &RUN),
        Err(StorageError::Invalid(message.into()))
    );
    assert_eq!(store.get(&id, &RUN), Err(StorageError::NotFound));
    let payload = serde_json::to_string(&codec::Snapshot::from(s)).unwrap();
    store
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO snapshots VALUES(?1,?2,?3)",
            params![id, payload, digest(&payload)],
        )
        .unwrap();
    drop(store);
    let reopened = SqliteStore::open(path).unwrap();
    assert!(
        matches!(reopened.get(&id, &RUN), Err(StorageError::Corrupt(e)) if e.contains(message))
    );
    assert!(
        matches!(reopened.list(None, None, &RUN), Err(StorageError::Corrupt(e)) if e.contains(message))
    );
}

#[test]
fn external_optional_locations_are_validated_on_save_and_reload() {
    for defect in ["drive", "reversed"] {
        let mut s = external_sample();
        // First prove the graph is otherwise valid and its optional location round-trips.
        let store = SqliteStore::in_memory().unwrap();
        store.save(&s, &RUN).unwrap();
        assert_eq!(store.get(&s.info.snapshot_id, &RUN).unwrap(), s);
        let loc = s.nodes[2].location.as_mut().unwrap();
        let message = if defect == "drive" {
            loc.path = "D:/outside.ts".into();
            "repository-relative location"
        } else {
            loc.range.start.line = 11;
            "reversed source range"
        };
        rejects_on_save_and_reload(s, message);
    }
    let mut s = external_sample();
    s.nodes[2].location = None;
    let store = SqliteStore::in_memory().unwrap();
    store.save(&s, &RUN).unwrap();
    assert_eq!(store.get(&s.info.snapshot_id, &RUN).unwrap(), s);
}

#[test]
fn member_export_contradictions_are_rejected_but_absence_is_preserved() {
    for exported in [None, Some(false)] {
        let mut s = member_sample();
        s.nodes[2].exported = exported;
        let store = SqliteStore::in_memory().unwrap();
        store.save(&s, &RUN).unwrap();
        assert_eq!(store.get(&s.info.snapshot_id, &RUN).unwrap(), s);
    }
    let mut s = member_sample();
    s.nodes[2].exported = Some(true);
    rejects_on_save_and_reload(s, "symbol export flag differs from its identity");
}

#[test]
fn whole_file_locations_start_at_zero_on_save_and_reload() {
    for (line, character) in [(2, 0), (0, 1)] {
        let mut s = sample("partial-file");
        let range = &mut s.nodes[0].location.as_mut().unwrap().range;
        range.start = Position { line, character };
        range.end = Position {
            line: 4,
            character: 0,
        };
        rejects_on_save_and_reload(s, "whole-file location must start at zero");
    }
}

#[test]
fn latest_finds_newest_complete_beyond_newer_failed_and_list_limits() {
    let path = database();
    let store = SqliteStore::open(&path).unwrap();
    for (id, time, status, repository) in [
        ("old", "2026-12-12T01:00:00Z", "complete", "synthetic"),
        (
            "newest-complete",
            "2026-12-12T02:00:00Z",
            "complete",
            "synthetic",
        ),
        ("failed-1", "2026-12-12T03:00:00Z", "failed", "synthetic"),
        ("failed-2", "2026-12-12T04:00:00Z", "failed", "synthetic"),
        ("failed-3", "2026-12-12T05:00:00Z", "failed", "synthetic"),
        ("other", "2026-12-12T06:00:00Z", "complete", "other"),
    ] {
        let mut s = sample(id);
        s.info.created_at = time.into();
        s.info.status = status.into();
        s.info.repository.name = repository.into();
        store.save(&s, &RUN).unwrap();
    }
    drop(store);
    let store = SqliteStore::open(path).unwrap();
    for (limit, expected) in [
        (1, vec!["failed-3"]),
        (3, vec!["failed-3", "failed-2", "failed-1"]),
    ] {
        assert_eq!(
            store
                .list(Some("synthetic"), Some(limit), &RUN)
                .unwrap()
                .iter()
                .map(|i| i.snapshot_id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            store.latest("synthetic", &RUN).unwrap().snapshot_id,
            "newest-complete"
        );
    }
}

#[test]
fn list_checks_cancellation_during_collection_and_before_return() {
    let store = SqliteStore::in_memory().unwrap();
    for id in ["a", "b", "c"] {
        store.save(&sample(id), &RUN).unwrap();
    }
    let counter = CancelOnCheck(std::sync::atomic::AtomicUsize::new(0), usize::MAX);
    store
        .snapshots(&RunContext::new(&counter, &NoProgress))
        .unwrap();
    let read_checks = counter.0.load(std::sync::atomic::Ordering::SeqCst);
    // After the read and post-sort check: each collection step, then the final return.
    for limit in [Some(0), Some(1), None] {
        for offset in 0..=limit.unwrap_or(3) {
            let token = CancelOnCheck(
                std::sync::atomic::AtomicUsize::new(0),
                read_checks + 1 + offset,
            );
            assert_eq!(
                store.list(None, limit, &RunContext::new(&token, &NoProgress)),
                Err(StorageError::Cancelled),
                "limit {limit:?}, collection offset {offset}"
            );
        }
    }
}

#[test]
fn latest_checks_cancellation_while_skipping_failed_and_before_each_outcome() {
    for has_complete in [false, true] {
        let store = SqliteStore::in_memory().unwrap();
        for (id, status) in [
            ("a", "failed"),
            ("b", "failed"),
            ("c", if has_complete { "complete" } else { "failed" }),
        ] {
            let mut s = sample(id);
            s.info.status = status.into();
            s.info.created_at = match id {
                "a" => "2026-12-12T05:00:00Z",
                "b" => "2026-12-12T04:00:00Z",
                _ => "2026-12-12T02:00:00Z",
            }
            .into();
            store.save(&s, &RUN).unwrap();
        }
        let counter = CancelOnCheck(std::sync::atomic::AtomicUsize::new(0), usize::MAX);
        store
            .list(
                Some("synthetic"),
                None,
                &RunContext::new(&counter, &NoProgress),
            )
            .unwrap();
        let list_checks = counter.0.load(std::sync::atomic::Ordering::SeqCst);
        for offset in 0..=3 {
            let token = CancelOnCheck(std::sync::atomic::AtomicUsize::new(0), list_checks + offset);
            assert_eq!(
                store.latest("synthetic", &RunContext::new(&token, &NoProgress)),
                Err(StorageError::Cancelled),
                "complete {has_complete}, selection offset {offset}"
            );
        }
        assert_eq!(
            store.latest("synthetic", &RUN).map(|i| i.snapshot_id),
            if has_complete {
                Ok("c".into())
            } else {
                Err(StorageError::NotFound)
            }
        );
    }
}

#[test]
fn long_external_names_use_bounded_domain_ids_and_quoted_member_names_keep_dots() {
    let mut s = sample("identities");
    let specifier = "synthetic-module-".repeat(50);
    let mut external = s.nodes[0].clone();
    external.id = codeatlas_application::NodeId::external(&specifier)
        .as_str()
        .into();
    external.kind = "external_module".into();
    external.name = specifier;
    external.location = None;
    let mut imports = s.edges[0].clone();
    imports.id = "import-long-name".into();
    imports.kind = "imports".into();
    imports.target = Some(external.id.clone());
    s.nodes.push(external);
    s.edges.push(imports);
    s.info.stats.nodes += 1;
    s.info.stats.edges += 1;
    let store = SqliteStore::in_memory().unwrap();
    store.save(&s, &RUN).unwrap();
    assert_eq!(store.get("identities", &RUN).unwrap(), s);
    let mut dotted = named_sample("quoted.member.name");
    let mut owner = dotted.nodes[1].clone();
    owner.id = "symbol:a.ts#Owner".into();
    owner.name = "Owner".into();
    owner.qualified_name = Some("Owner".into());
    owner.kind = "class".into();
    owner.location.as_mut().unwrap().range.end.line = 9;
    let mut owner_edge = dotted.edges[0].clone();
    owner_edge.id = "contains-owner".into();
    owner_edge.target = Some(owner.id.clone());
    dotted.nodes[1].kind = "method".into();
    dotted.nodes[1].id = "symbol:a.ts#Owner.quoted.member.name".into();
    dotted.nodes[1].qualified_name = Some("Owner.quoted.member.name".into());
    dotted.nodes[1].exported = Some(false);
    dotted.edges[0].source = owner.id.clone();
    dotted.edges[0].target = Some(dotted.nodes[1].id.clone());
    dotted.nodes.push(owner);
    dotted.edges.push(owner_edge);
    dotted.info.stats.nodes = 3;
    dotted.info.stats.edges = 2;
    store.save(&dotted, &RUN).unwrap();
    assert_eq!(store.get("named", &RUN).unwrap(), dotted);
}
