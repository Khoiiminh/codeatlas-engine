//! Persisted graph queries enter through this use case (ADR-0010 rule 8).
use crate::{
    RunContext,
    storage::{GraphQuery, GraphQueryResult, GraphReader, StorageError},
};
use codeatlas_core::RelationKind;
use codeatlas_graph::{QueryKind, QuerySpec, QueryValidationError};

#[derive(Debug, Clone, Copy)]
pub struct QueryGraphRequest<'a> {
    pub snapshot_id: &'a str,
    pub query: &'a GraphQuery,
}

pub type QueryGraphResponse = GraphQueryResult;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryGraphError {
    InvalidSnapshotId,
    InvalidQuery(QueryValidationError),
    Cancelled,
    Storage(StorageError),
}

impl std::fmt::Display for QueryGraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "query graph: {self:?}")
    }
}
impl std::error::Error for QueryGraphError {}

pub struct QueryGraph<'a> {
    reader: &'a dyn GraphReader,
}

impl<'a> QueryGraph<'a> {
    pub fn new(reader: &'a dyn GraphReader) -> Self {
        Self { reader }
    }

    /// Reject malformed requests before the port call. For valid requests the port owns
    /// snapshot/status/node error precedence. Valid filters outside neighbors are ignored.
    /// No reconstruction, sorting or truncation of returned records can discard evidence.
    pub fn execute(
        &self,
        request: &QueryGraphRequest<'_>,
        run: &RunContext<'_>,
    ) -> Result<QueryGraphResponse, QueryGraphError> {
        run.check().map_err(|_| QueryGraphError::Cancelled)?;
        if request.snapshot_id.is_empty() || request.snapshot_id.chars().take(129).count() > 128 {
            return Err(QueryGraphError::InvalidSnapshotId);
        }
        let q = request.query;
        let kind = QueryKind::parse(&q.kind)
            .ok_or(QueryGraphError::InvalidQuery(QueryValidationError::Kind))?;
        let kinds = q
            .edge_kinds
            .as_ref()
            .map(|names| {
                if names.len() > RelationKind::ALL.len() {
                    return Err(QueryGraphError::InvalidQuery(
                        QueryValidationError::EdgeKinds,
                    ));
                }
                names
                    .iter()
                    .map(|name| {
                        run.check().map_err(|_| QueryGraphError::Cancelled)?;
                        RelationKind::ALL
                            .into_iter()
                            .find(|kind| kind.as_str() == name)
                            .ok_or(QueryGraphError::InvalidQuery(
                                QueryValidationError::EdgeKinds,
                            ))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        QuerySpec {
            kind,
            text: q.text.as_deref(),
            node_id: q.node_id.as_deref(),
            edge_kinds: kinds.as_deref(),
            depth: q.depth,
            limit: q.limit,
        }
        .validate()
        .map_err(QueryGraphError::InvalidQuery)?;
        run.check().map_err(|_| QueryGraphError::Cancelled)?;
        let result = self.reader.query(request.snapshot_id, q, run);
        run.check().map_err(|_| QueryGraphError::Cancelled)?;
        result.map_err(|error| match error {
            StorageError::Cancelled => QueryGraphError::Cancelled,
            error => QueryGraphError::Storage(error),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CancelFlag, NoProgress, storage::*};
    use std::sync::Mutex;

    struct Fake {
        answer: Result<GraphQueryResult, StorageError>,
        calls: Mutex<Vec<(String, GraphQuery, usize)>>,
        cancel: Option<CancelFlag>,
    }
    impl GraphReader for Fake {
        fn query(
            &self,
            id: &str,
            q: &GraphQuery,
            run: &RunContext<'_>,
        ) -> Result<GraphQueryResult, StorageError> {
            self.calls
                .lock()
                .unwrap()
                .push((id.into(), q.clone(), run.workers().get()));
            if let Some(flag) = &self.cancel {
                flag.cancel();
            }
            self.answer.clone()
        }
    }
    fn query_value(kind: &str) -> GraphQuery {
        GraphQuery {
            kind: kind.into(),
            text: Some("Straße".into()),
            node_id: Some("file:a.ts".into()),
            edge_kinds: None,
            depth: None,
            limit: None,
        }
    }
    fn fake(answer: Result<GraphQueryResult, StorageError>) -> Fake {
        Fake {
            answer,
            calls: Mutex::new(vec![]),
            cancel: None,
        }
    }
    fn empty() -> GraphQueryResult {
        GraphQueryResult {
            nodes: vec![],
            edges: vec![],
            truncated: false,
        }
    }
    fn execute(
        fake: &Fake,
        id: &str,
        q: &GraphQuery,
    ) -> Result<QueryGraphResponse, QueryGraphError> {
        QueryGraph::new(fake).execute(
            &QueryGraphRequest {
                snapshot_id: id,
                query: q,
            },
            &RunContext::detached(),
        )
    }
    #[test]
    fn snapshot_id_boundaries_count_unicode_scalars_and_forward_exactly() {
        let q = query_value("neighbors");
        for (scalars, bytes) in [(65, 130), (128, 256)] {
            let id = "é".repeat(scalars);
            assert_eq!(id.len(), bytes);
            let fake = fake(Ok(empty()));
            assert_eq!(execute(&fake, &id, &q), Ok(empty()));
            assert_eq!(*fake.calls.lock().unwrap(), [(id, q.clone(), 1)]);
        }
        let fake = fake(Ok(empty()));
        assert_eq!(
            execute(&fake, &"é".repeat(129), &q),
            Err(QueryGraphError::InvalidSnapshotId)
        );
        assert!(fake.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn node_id_boundaries_count_unicode_scalars_and_forward_exactly() {
        for kind in [
            "find_symbols",
            "callers",
            "callees",
            "dependencies",
            "dependents",
            "neighbors",
        ] {
            for (scalars, bytes) in [(257, 514), (512, 1024)] {
                let mut q = query_value(kind);
                let id = "é".repeat(scalars);
                assert_eq!(id.len(), bytes);
                q.node_id = Some(id);
                let fake = fake(Ok(empty()));
                assert_eq!(execute(&fake, "snap-1", &q), Ok(empty()));
                assert_eq!(*fake.calls.lock().unwrap(), [("snap-1".into(), q, 1)]);
            }
            let mut q = query_value(kind);
            q.node_id = Some("é".repeat(513));
            let fake = fake(Ok(empty()));
            assert_eq!(
                execute(&fake, "snap-1", &q),
                Err(QueryGraphError::InvalidQuery(QueryValidationError::NodeId))
            );
            assert!(fake.calls.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn crate_root_query_constants_are_exact() {
        assert_eq!(crate::DEFAULT_QUERY_DEPTH, 1);
        assert_eq!(crate::MAX_QUERY_DEPTH, 5);
        assert_eq!(crate::DEFAULT_QUERY_LIMIT, 200);
        assert_eq!(crate::MAX_QUERY_LIMIT, 1000);
    }

    #[test]
    fn separated_duplicate_edge_kinds_never_reach_the_port() {
        let fake = fake(Ok(empty()));
        for kind in [
            "find_symbols",
            "callers",
            "callees",
            "dependencies",
            "dependents",
            "neighbors",
        ] {
            let mut q = query_value(kind);
            q.edge_kinds = Some(vec!["calls".into(), "imports".into(), "calls".into()]);
            assert_eq!(
                execute(&fake, "snap-1", &q),
                Err(QueryGraphError::InvalidQuery(
                    QueryValidationError::EdgeKinds
                )),
                "{kind}"
            );
        }
        assert!(fake.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn consecutive_same_analyzer_evidence_preserves_distinct_sites_in_order() {
        let evidence: Vec<_> = [(1, "first call"), (4, "second call")]
            .map(|(line, detail)| SnapshotEvidence {
                kind: "semantic".into(),
                analyzer: "synthetic-semantic".into(),
                location: Location {
                    path: "a.ts".into(),
                    range: Range {
                        start: Position { line, character: 2 },
                        end: Position { line, character: 8 },
                    },
                },
                detail: Some(detail.into()),
            })
            .to_vec();
        assert_eq!(evidence[0].analyzer, evidence[1].analyzer);
        assert_ne!(evidence[0].location, evidence[1].location);
        let answer = GraphQueryResult {
            nodes: vec![],
            edges: vec![SnapshotEdge {
                id: "edge:calls:symbol:a.ts#f->?not_found:missing".into(),
                kind: "calls".into(),
                source: "symbol:a.ts#f".into(),
                target: None,
                resolution: "unresolved".into(),
                unresolved: Some(Unresolved {
                    specifier: "missing".into(),
                    reason: "not_found".into(),
                }),
                evidence: evidence.clone(),
            }],
            truncated: false,
        };
        let fake = fake(Ok(answer.clone()));
        let result = execute(&fake, "snap-1", &query_value("callees")).unwrap();
        assert_eq!(result.edges[0].evidence, evidence);
        assert_eq!(result, answer);
    }

    #[test]
    fn malformed_requests_do_not_reach_the_port() {
        let fake = fake(Ok(empty()));
        let base = query_value("neighbors");
        for id in ["".to_string(), "x".repeat(129)] {
            assert_eq!(
                execute(&fake, &id, &base),
                Err(QueryGraphError::InvalidSnapshotId)
            );
        }
        let invalid = |q: GraphQuery, reason| {
            assert_eq!(
                execute(&fake, "snap-1", &q),
                Err(QueryGraphError::InvalidQuery(reason))
            )
        };
        for kind in [
            "find_symbols",
            "neighbors",
            "callers",
            "callees",
            "dependencies",
            "dependents",
        ] {
            for names in [vec!["unknown".into()], vec!["calls".into(), "calls".into()]] {
                let mut q = query_value(kind);
                q.edge_kinds = Some(names);
                invalid(q, QueryValidationError::EdgeKinds);
            }
        }
        for text in [None, Some(String::new())] {
            let mut q = query_value("find_symbols");
            q.text = text;
            invalid(q, QueryValidationError::Text);
        }
        for kind in [
            "neighbors",
            "callers",
            "callees",
            "dependencies",
            "dependents",
        ] {
            for id in [None, Some(String::new()), Some("x".repeat(513))] {
                let mut q = query_value(kind);
                q.node_id = id;
                invalid(q, QueryValidationError::NodeId);
            }
        }
        for depth in [0, 6, 255] {
            let mut q = base.clone();
            q.depth = Some(depth);
            invalid(q, QueryValidationError::Depth);
        }
        for limit in [0, 1001, u32::MAX] {
            let mut q = base.clone();
            q.limit = Some(limit);
            invalid(q, QueryValidationError::Limit);
        }
        invalid(query_value("other"), QueryValidationError::Kind);
        assert!(fake.calls.lock().unwrap().is_empty());
    }
    #[test]
    fn forwards_valid_requests_context_and_every_response_field_unchanged() {
        let location = Location {
            path: "a.ts".into(),
            range: Range {
                start: Position {
                    line: 1,
                    character: 2,
                },
                end: Position {
                    line: 1,
                    character: 8,
                },
            },
        };
        let answer = GraphQueryResult {
            nodes: vec![SnapshotNode {
                id: "symbol:a.ts#f".into(),
                kind: "function".into(),
                name: "f".into(),
                qualified_name: None,
                language: Some("typescript".into()),
                location: Some(location.clone()),
                exported: Some(false),
                content_hash: None,
            }],
            edges: vec![SnapshotEdge {
                id: "legacy-edge-id".into(),
                kind: "calls".into(),
                source: "symbol:a.ts#f".into(),
                target: None,
                resolution: "unresolved".into(),
                unresolved: Some(Unresolved {
                    specifier: "missing".into(),
                    reason: "ambiguous".into(),
                }),
                evidence: vec![SnapshotEvidence {
                    kind: "inferred".into(),
                    analyzer: "synthetic".into(),
                    location,
                    detail: Some("Preserve this detail exactly.".into()),
                }],
            }],
            truncated: true,
        };
        let fake = fake(Ok(answer.clone()));
        for kind in [
            "find_symbols",
            "neighbors",
            "callers",
            "callees",
            "dependencies",
            "dependents",
        ] {
            for kinds in [None, Some(vec![]), Some(vec!["references".into()])] {
                let mut q = query_value(kind);
                q.edge_kinds = kinds;
                for workers in [1, 4, 64] {
                    let run = RunContext::detached()
                        .with_workers(std::num::NonZeroUsize::new(workers).unwrap());
                    assert_eq!(
                        QueryGraph::new(&fake).execute(
                            &QueryGraphRequest {
                                snapshot_id: "snap-1",
                                query: &q
                            },
                            &run
                        ),
                        Ok(answer.clone())
                    );
                    assert_eq!(
                        fake.calls.lock().unwrap().last(),
                        Some(&("snap-1".into(), q.clone(), workers))
                    );
                }
            }
        }
        for (depth, limit) in [(1, 1), (5, 1000)] {
            let mut q = query_value("neighbors");
            q.depth = Some(depth);
            q.limit = Some(limit);
            assert_eq!(execute(&fake, "snap-1", &q), Ok(answer.clone()));
        }
    }
    #[test]
    fn storage_failures_are_never_empty_successes() {
        for error in [
            StorageError::SnapshotNotFound,
            StorageError::SnapshotNotComplete,
            StorageError::NodeNotFound,
            StorageError::Busy,
            StorageError::Corrupt("bad digest".into()),
            StorageError::Unavailable("offline".into()),
            StorageError::Full,
        ] {
            assert_eq!(
                execute(
                    &fake(Err(error.clone())),
                    "snap-1",
                    &query_value("neighbors")
                ),
                Err(QueryGraphError::Storage(error))
            );
        }
        assert_eq!(
            execute(
                &fake(Err(StorageError::Cancelled)),
                "snap-1",
                &query_value("neighbors")
            ),
            Err(QueryGraphError::Cancelled)
        );
    }
    #[test]
    fn cancellation_before_during_and_after_the_port_returns_no_result() {
        let mut fake = fake(Ok(empty()));
        fake.cancel = Some(CancelFlag::new());
        let q = query_value("neighbors");
        let request = QueryGraphRequest {
            snapshot_id: "snap-1",
            query: &q,
        };
        let run = RunContext::new(fake.cancel.as_ref().unwrap(), &NoProgress);
        assert_eq!(
            QueryGraph::new(&fake).execute(&request, &run),
            Err(QueryGraphError::Cancelled)
        );
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        assert_eq!(
            QueryGraph::new(&fake).execute(&request, &run),
            Err(QueryGraphError::Cancelled)
        );
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
    }
}
