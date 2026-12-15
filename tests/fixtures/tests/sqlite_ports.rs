//! Run the unchanged language-neutral port scenarios through the real SQLite adapter.
#[path = "sqlite_support/bridge.rs"]
mod bridge;
use app::{GraphReader, SnapshotStore};
use codeatlas_application::{RunContext, storage as app};
use codeatlas_fixture_tests::{
    QueryError, SnapshotPorts, StoreError, load_seeds, ports_dir, read_json, run_scenario,
};
use codeatlas_protocol::{analysis as wire, jsonrpc};
use codeatlas_storage_sqlite::SqliteStore;

fn into_app<T: serde::Serialize, U: serde::de::DeserializeOwned>(v: T) -> U {
    serde_json::from_value(serde_json::to_value(v).unwrap()).unwrap()
}
struct Ports(SqliteStore);
fn store_error(e: app::StorageError) -> StoreError {
    match e {
        app::StorageError::AlreadyExists => StoreError::AlreadyExists,
        app::StorageError::InvalidStatus => StoreError::InvalidStatus,
        app::StorageError::NotFound => StoreError::NotFound,
        _ => panic!("unexpected storage error: {e}"),
    }
}
impl SnapshotPorts for Ports {
    fn save(&mut self, snapshot: wire::Snapshot) -> Result<(), StoreError> {
        let value: bridge::Snapshot = into_app(snapshot);
        self.0
            .save(&value.into(), &RunContext::detached())
            .map_err(store_error)
    }
    fn get(&self, id: &str) -> Result<wire::Snapshot, StoreError> {
        self.0
            .get(id, &RunContext::detached())
            .map(|s| into_app(bridge::Snapshot::from(s)))
            .map_err(store_error)
    }
    fn list(&self, repo: Option<&str>, limit: Option<usize>) -> Vec<wire::SnapshotInfo> {
        self.0
            .list(repo, limit, &RunContext::detached())
            .unwrap()
            .into_iter()
            .map(|s| into_app(bridge::SnapshotInfo::from(s)))
            .collect()
    }
    fn latest(&self, repo: &str) -> Result<wire::SnapshotInfo, StoreError> {
        self.0
            .latest(repo, &RunContext::detached())
            .map(|s| into_app(bridge::SnapshotInfo::from(s)))
            .map_err(store_error)
    }
    fn delete(&mut self, id: &str) -> Result<(), StoreError> {
        self.0
            .delete(id, &RunContext::detached())
            .map_err(store_error)
    }
    fn query(
        &self,
        id: &str,
        q: &jsonrpc::GraphQuery,
    ) -> Result<jsonrpc::GraphQueryResult, QueryError> {
        let value: bridge::GraphQuery = into_app(q);
        self.0
            .query(id, &value.into(), &RunContext::detached())
            .map(|r| into_app(bridge::GraphQueryResult::from(r)))
            .map_err(|e| match e {
                app::StorageError::SnapshotNotFound => QueryError::SnapshotNotFound,
                app::StorageError::SnapshotNotComplete => QueryError::SnapshotNotComplete,
                app::StorageError::NodeNotFound => QueryError::NodeNotFound,
                _ => panic!("unexpected query error: {e}"),
            })
    }
}
fn scenario(area: &str, name: &str) {
    let seeds = load_seeds();
    let scenario = read_json(&ports_dir().join(area).join(format!("{name}.json")));
    // Both fresh memory and persisted/reopened databases run every unchanged scenario.
    run_scenario(
        &mut Ports(SqliteStore::in_memory().unwrap()),
        &scenario,
        &seeds,
    )
    .unwrap();
    let dir = tempfile::Builder::new()
        .prefix("loc01-ports-")
        .tempdir()
        .unwrap()
        .keep();
    let path = dir.join("snapshots.sqlite");
    run_scenario(
        &mut Ports(SqliteStore::open(&path).unwrap()),
        &scenario,
        &seeds,
    )
    .unwrap();
    SqliteStore::open(path)
        .unwrap()
        .list(None, None, &RunContext::detached())
        .unwrap();
}
macro_rules! cases { ($area:literal; $($test:ident => $name:literal),+ $(,)?) => {$(#[test] fn $test(){scenario($area,$name);})+}; }
cases!("snapshot-store";
    save_and_get_round_trip=>"save-and-get-round-trip",save_rejects_duplicate_id=>"save-rejects-duplicate-id",
    save_rejects_in_progress=>"save-rejects-in-progress",get_unknown_snapshot=>"get-unknown-snapshot",
    latest_ignores_failed=>"latest-ignores-failed",list_newest_first=>"list-newest-first",
    delete_removes_only_that_snapshot=>"delete-removes-only-that-snapshot");
cases!("graph-reader";
    callers_and_callees=>"callers-and-callees",dependencies_and_dependents=>"dependencies-and-dependents",
    find_symbols=>"find-symbols",neighbors=>"neighbors",query_errors=>"query-errors",truncation=>"truncation");

#[test]
fn every_finished_seed_survives_reopen_without_changing_any_field() {
    let dir = tempfile::Builder::new()
        .prefix("loc01-roundtrip-")
        .tempdir()
        .unwrap()
        .keep();
    let path = dir.join("snapshots.sqlite");
    for (name, seed) in load_seeds() {
        if seed.info.status == wire::SnapshotStatus::InProgress || name.ends_with("conflict") {
            continue;
        }
        let store = SqliteStore::open(&path).unwrap();
        let dto: bridge::Snapshot = into_app(seed.clone());
        let original: app::Snapshot = dto.into();
        store.save(&original, &RunContext::detached()).unwrap();
        drop(store);
        let reloaded = SqliteStore::open(&path)
            .unwrap()
            .get(&original.info.snapshot_id, &RunContext::detached())
            .unwrap();
        assert_eq!(original, reloaded, "{name}: application round trip");
        let wire: wire::Snapshot = into_app(bridge::Snapshot::from(reloaded));
        assert_eq!(seed, wire, "{name}: wire round trip");
    }
}

#[test]
fn both_ports_use_full_unicode_folding_and_substring_search() {
    use codeatlas_fixture_tests::ReferenceStore;
    use serde_json::json;
    for (name, text) in [
        ("loadUserById", "USER"),
        ("ς", "Σ"),
        ("Σ", "ς"),
        ("Straße", "STRASSE"),
        ("ﬃ", "FFI"),
    ] {
        let id = format!("symbol:a.ts#{name}");
        let location = json!({"path":"a.ts","range":{"start":{"line":1,"character":0},"end":{"line":1,"character":5}}});
        let symbol =
            json!({"id":id,"kind":"function","name":name,"qualifiedName":name,"location":location});
        let seed: wire::Snapshot = serde_json::from_value(json!({
            "info":{"snapshotId":"unicode-search","repository":{"name":"synthetic"},"source":{"contentFingerprint":"ab".repeat(32)},
                "contractVersion":"0.1.0","engineVersion":"0.1.0-test","configFingerprint":"cd".repeat(32),
                "createdAt":"2026-12-13T00:00:00Z","status":"complete",
                "stats":{"files":1,"nodes":2,"edges":1,"unresolvedEdges":0,"diagnostics":0}},
            "nodes":[{"id":"file:a.ts","kind":"file","name":"a.ts","language":"typescript","contentHash":"ef".repeat(32),
                "location":{"path":"a.ts","range":{"start":{"line":0,"character":0},"end":{"line":10,"character":0}}}},symbol],
            "edges":[{"id":"contains-symbol","kind":"contains","source":"file:a.ts","target":id,"resolution":"resolved",
                "evidence":[{"kind":"syntactic","analyzer":"tree-sitter","location":location}]}],"diagnostics":[]
        })).unwrap();
        let seeds = std::collections::BTreeMap::from([("unicode-search".into(), seed)]);
        // The expected result is authored from the synthetic input, not from either adapter.
        let scenario = json!({"given":["unicode-search"],"steps":[{"op":"query","snapshotId":"unicode-search",
            "query":{"kind":"find_symbols","text":text},
            "expect":{"result":{"nodes":[symbol],"edges":[],"truncated":false}}}]});
        run_scenario(&mut ReferenceStore::default(), &scenario, &seeds).unwrap();
        run_scenario(
            &mut Ports(SqliteStore::in_memory().unwrap()),
            &scenario,
            &seeds,
        )
        .unwrap();
        let dir = tempfile::Builder::new()
            .prefix("loc01-unicode-")
            .tempdir()
            .unwrap()
            .keep();
        let path = dir.join("snapshots.sqlite");
        run_scenario(
            &mut Ports(SqliteStore::open(&path).unwrap()),
            &scenario,
            &seeds,
        )
        .unwrap();
        let store = Ports(SqliteStore::open(path).unwrap());
        let query: jsonrpc::GraphQuery =
            serde_json::from_value(json!({"kind":"find_symbols","text":text})).unwrap();
        let result = SnapshotPorts::query(&store, "unicode-search", &query).unwrap();
        assert_eq!(result.nodes.len(), 1);
        assert_eq!(result.nodes[0].id, id);
        assert_eq!(result.nodes[0].name, name);
    }
}
