//! LOC-02: unchanged port scenarios through the application use case, plus synthetic
//! analysis/storage/domain-query parity. No TypeScript analyzer process is started here.
#[path = "sqlite_support/bridge.rs"]
mod bridge;

use app::{GraphReader, SnapshotStore};
use codeatlas_application::{
    AnalyzeOptions, AnalyzeRepository, QueryGraph, QueryGraphError, QueryGraphRequest, QueryKind,
    QuerySpec, RunContext, SemanticError, SemanticOutput, SemanticResolver, query_graph,
    storage as app,
};
use codeatlas_core::{AnalyzerName, RelationKind, SourceFile};
use codeatlas_fixture_tests::{
    QueryError, SnapshotPorts, StoreError, load_seeds, ports_dir, read_json, run_scenario,
};
use codeatlas_parser_treesitter::TreeSitterParser;
use codeatlas_protocol::{analysis as wire, jsonrpc, mapping};
use codeatlas_scanner_fs::{FsSourceReader, FsSourceScanner};
use codeatlas_storage_sqlite::SqliteStore;
use std::path::{Path, PathBuf};

fn convert<T: serde::Serialize, U: serde::de::DeserializeOwned>(value: T) -> U {
    serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
}
fn store_error(error: app::StorageError) -> StoreError {
    match error {
        app::StorageError::AlreadyExists => StoreError::AlreadyExists,
        app::StorageError::InvalidStatus => StoreError::InvalidStatus,
        app::StorageError::NotFound => StoreError::NotFound,
        error => panic!("unexpected storage error: {error}"),
    }
}
struct Ports {
    store: SqliteStore,
    reopen: Option<PathBuf>,
}
impl SnapshotPorts for Ports {
    fn save(&mut self, snapshot: wire::Snapshot) -> Result<(), StoreError> {
        let value: bridge::Snapshot = convert(snapshot);
        self.store
            .save(&value.into(), &RunContext::detached())
            .map_err(store_error)
    }
    fn get(&self, id: &str) -> Result<wire::Snapshot, StoreError> {
        self.store
            .get(id, &RunContext::detached())
            .map(|s| convert(bridge::Snapshot::from(s)))
            .map_err(store_error)
    }
    fn list(&self, repository: Option<&str>, limit: Option<usize>) -> Vec<wire::SnapshotInfo> {
        self.store
            .list(repository, limit, &RunContext::detached())
            .unwrap()
            .into_iter()
            .map(|s| convert(bridge::SnapshotInfo::from(s)))
            .collect()
    }
    fn latest(&self, repository: &str) -> Result<wire::SnapshotInfo, StoreError> {
        self.store
            .latest(repository, &RunContext::detached())
            .map(|s| convert(bridge::SnapshotInfo::from(s)))
            .map_err(store_error)
    }
    fn delete(&mut self, id: &str) -> Result<(), StoreError> {
        self.store
            .delete(id, &RunContext::detached())
            .map_err(store_error)
    }
    fn query(
        &self,
        id: &str,
        query: &jsonrpc::GraphQuery,
    ) -> Result<jsonrpc::GraphQueryResult, QueryError> {
        let reopened = self
            .reopen
            .as_ref()
            .map(|path| SqliteStore::open(path).unwrap());
        let reader = reopened.as_ref().unwrap_or(&self.store);
        let value: bridge::GraphQuery = convert(query);
        let value = value.into();
        QueryGraph::new(reader)
            .execute(
                &QueryGraphRequest {
                    snapshot_id: id,
                    query: &value,
                },
                &RunContext::detached(),
            )
            .map(|result| convert(bridge::GraphQueryResult::from(result)))
            .map_err(|error| match error {
                QueryGraphError::Storage(app::StorageError::SnapshotNotFound) => {
                    QueryError::SnapshotNotFound
                }
                QueryGraphError::Storage(app::StorageError::SnapshotNotComplete) => {
                    QueryError::SnapshotNotComplete
                }
                QueryGraphError::Storage(app::StorageError::NodeNotFound) => {
                    QueryError::NodeNotFound
                }
                error => panic!("unexpected use-case error: {error}"),
            })
    }
}
fn directory() -> PathBuf {
    // Retain author-test artifacts. TEMP/TMP/TMPDIR are explicitly directed to the D: task.
    tempfile::Builder::new()
        .prefix("loc02-query-")
        .tempdir()
        .unwrap()
        .keep()
}
fn scenario(name: &str) {
    let scenario = read_json(
        &ports_dir()
            .join("graph-reader")
            .join(format!("{name}.json")),
    );
    let seeds = load_seeds();
    run_scenario(
        &mut Ports {
            store: SqliteStore::in_memory().unwrap(),
            reopen: None,
        },
        &scenario,
        &seeds,
    )
    .unwrap();
    for reopen in [false, true] {
        let path = directory().join("snapshots.sqlite");
        run_scenario(
            &mut Ports {
                store: SqliteStore::open(&path).unwrap(),
                reopen: reopen.then_some(path),
            },
            &scenario,
            &seeds,
        )
        .unwrap();
    }
}
#[test]
fn callers_and_callees() {
    scenario("callers-and-callees");
}
#[test]
fn dependencies_and_dependents() {
    scenario("dependencies-and-dependents");
}
#[test]
fn find_symbols() {
    scenario("find-symbols");
}
#[test]
fn neighbors() {
    scenario("neighbors");
}
#[test]
fn query_errors() {
    scenario("query-errors");
}
#[test]
fn truncation() {
    scenario("truncation");
}

struct UnavailableSemantics;
impl SemanticResolver for UnavailableSemantics {
    fn analyzer(&self) -> AnalyzerName {
        AnalyzerName::new("synthetic-unavailable").unwrap()
    }
    fn resolve(
        &self,
        _: &Path,
        _: &[SourceFile],
        _: &RunContext<'_>,
    ) -> Result<SemanticOutput, SemanticError> {
        Err(SemanticError::Unavailable(
            "synthetic parser-only test".into(),
        ))
    }
}
fn q(kind: &str) -> app::GraphQuery {
    app::GraphQuery {
        kind: kind.into(),
        text: Some("f".into()),
        node_id: Some("file:a.ts".into()),
        edge_kinds: None,
        depth: None,
        limit: None,
    }
}
fn execute(
    store: &SqliteStore,
    query: &app::GraphQuery,
) -> Result<app::GraphQueryResult, QueryGraphError> {
    QueryGraph::new(store).execute(
        &QueryGraphRequest {
            snapshot_id: "snap-loc02",
            query,
        },
        &RunContext::detached(),
    )
}

#[test]
fn analysis_to_sqlite_to_use_case_preserves_graph_and_matches_pure_queries() {
    let root = directory();
    std::fs::write(
        root.join("a.ts"),
        "import { f } from './b';\nexport function start() { f(); }\n",
    )
    .unwrap();
    std::fs::write(root.join("b.ts"), "export function f() {}\n").unwrap();
    let analysis = AnalyzeRepository::new(
        &FsSourceScanner,
        &FsSourceReader,
        &TreeSitterParser,
        &UnavailableSemantics,
    )
    .execute(&root, &AnalyzeOptions::default(), &RunContext::detached())
    .unwrap();
    assert_eq!(
        analysis
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect::<Vec<_>>(),
        // SemanticReport::diagnostics emits one global warning for an unavailable resolver.
        ["CA2001"]
    );
    let (nodes, edges) = mapping::graph(&analysis.graph);
    // Identity/metadata are synthetic; the analysis supplies every node, edge and diagnostic.
    let mut snapshot = load_seeds()["synchrostream-2"].clone();
    snapshot.info.snapshot_id = "snap-loc02".into();
    snapshot.info.repository.name = "loc02-synthetic".into();
    snapshot.nodes = nodes;
    snapshot.edges = edges;
    snapshot.diagnostics = analysis
        .diagnostics
        .iter()
        .map(mapping::diagnostic)
        .collect();
    snapshot.info.stats = wire::SnapshotStats {
        files: 2,
        nodes: 4,
        edges: 3,
        unresolved_edges: 0,
        diagnostics: 1,
    };
    assert_eq!(
        snapshot
            .nodes
            .iter()
            .map(|n| n.id.as_str())
            .collect::<Vec<_>>(),
        [
            "file:a.ts",
            "file:b.ts",
            "symbol:a.ts#start",
            "symbol:b.ts#f"
        ]
    );
    assert_eq!(
        snapshot
            .edges
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        [
            "edge:contains:file:a.ts->symbol:a.ts#start",
            "edge:contains:file:b.ts->symbol:b.ts#f",
            "edge:imports:file:a.ts->file:b.ts",
        ]
    );
    let snapshot: bridge::Snapshot = convert(snapshot);
    let snapshot: app::Snapshot = snapshot.into();
    let path = directory().join("analysis.sqlite");
    let stores = [
        SqliteStore::in_memory().unwrap(),
        SqliteStore::open(&path).unwrap(),
    ];
    for store in &stores {
        store.save(&snapshot, &RunContext::detached()).unwrap();
    }
    let reopened = SqliteStore::open(path).unwrap();
    for store in stores.iter().chain([&reopened]) {
        assert_eq!(
            store.get("snap-loc02", &RunContext::detached()).unwrap(),
            snapshot
        );
        for kind in [
            "find_symbols",
            "callers",
            "callees",
            "dependencies",
            "dependents",
            "neighbors",
        ] {
            for filters in [
                None,
                Some(vec![]),
                Some(vec!["calls".into()]),
                Some(vec!["imports".into()]),
            ] {
                let mut query = q(kind);
                query.edge_kinds = filters;
                let kinds = query.edge_kinds.as_ref().map(|names| {
                    names
                        .iter()
                        .map(|name| {
                            RelationKind::ALL
                                .into_iter()
                                .find(|kind| kind.as_str() == name)
                                .unwrap()
                        })
                        .collect::<Vec<_>>()
                });
                let selected = query_graph(
                    &analysis.graph,
                    &QuerySpec {
                        kind: QueryKind::parse(kind).unwrap(),
                        text: query.text.as_deref(),
                        node_id: query.node_id.as_deref(),
                        edge_kinds: kinds.as_deref(),
                        depth: query.depth,
                        limit: query.limit,
                    },
                    || false,
                )
                .unwrap();
                let expected = jsonrpc::GraphQueryResult {
                    nodes: selected
                        .nodes
                        .iter()
                        .map(|node| mapping::node(&analysis.graph, node))
                        .collect(),
                    edges: selected
                        .edges
                        .iter()
                        .map(|edge| mapping::edge(edge))
                        .collect(),
                    truncated: selected.truncated,
                };
                let expected: bridge::GraphQueryResult = convert(expected);
                let result = execute(store, &query).unwrap();
                assert_eq!(result, expected.into(), "{kind} {:?}", query.edge_kinds);
                assert_eq!(
                    result,
                    store
                        .query("snap-loc02", &query, &RunContext::detached())
                        .unwrap()
                );
            }
        }
        let dependencies = execute(store, &q("dependencies")).unwrap();
        assert_eq!(
            dependencies
                .nodes
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            ["file:b.ts"]
        );
        assert_eq!(dependencies.edges[0].evidence[0].kind, "inferred");
        assert_eq!(
            dependencies.edges[0].evidence[0].detail.as_deref(),
            Some(mapping::INFERRED_DETAIL)
        );
        // No compiler: calls stay absent instead of being guessed from spelling.
        let mut calls = q("callees");
        calls.node_id = Some("symbol:a.ts#start".into());
        assert_eq!(
            execute(store, &calls).unwrap(),
            app::GraphQueryResult {
                nodes: vec![],
                edges: vec![],
                truncated: false
            }
        );
    }
}
