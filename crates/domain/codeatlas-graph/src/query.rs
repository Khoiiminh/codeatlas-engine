//! Bounded, deterministic queries over an already validated graph. No I/O.
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use codeatlas_core::{RelationKind, text::case_fold};

use crate::{Edge, EdgeTarget, Graph, Node};

pub const DEFAULT_QUERY_DEPTH: u8 = 1;
pub const MAX_QUERY_DEPTH: u8 = 5;
pub const DEFAULT_QUERY_LIMIT: u32 = 200;
pub const MAX_QUERY_LIMIT: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    FindSymbols,
    Callers,
    Callees,
    Dependencies,
    Dependents,
    Neighbors,
}

impl QueryKind {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "find_symbols" => Self::FindSymbols,
            "callers" => Self::Callers,
            "callees" => Self::Callees,
            "dependencies" => Self::Dependencies,
            "dependents" => Self::Dependents,
            "neighbors" => Self::Neighbors,
            _ => return None,
        })
    }
}

/// Optional values retain the contract's defaults. Valid edge filters are ignored outside
/// `Neighbors`; an explicit empty filter on `Neighbors` follows no edges.
#[derive(Debug, Clone, Copy)]
pub struct QuerySpec<'a> {
    pub kind: QueryKind,
    pub text: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub edge_kinds: Option<&'a [RelationKind]>,
    pub depth: Option<u8>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryValidationError {
    Kind,
    Text,
    NodeId,
    EdgeKinds,
    Depth,
    Limit,
}

impl QuerySpec<'_> {
    pub fn validate(&self) -> Result<(), QueryValidationError> {
        if self.text.is_some_and(str::is_empty)
            || (self.kind == QueryKind::FindSymbols && self.text.is_none())
        {
            return Err(QueryValidationError::Text);
        }
        if self
            .node_id
            .is_some_and(|id| id.is_empty() || id.chars().take(513).count() > 512)
            || (self.kind != QueryKind::FindSymbols && self.node_id.is_none())
        {
            return Err(QueryValidationError::NodeId);
        }
        if let Some(kinds) = self.edge_kinds {
            if kinds.len() > RelationKind::ALL.len() {
                return Err(QueryValidationError::EdgeKinds);
            }
            for (i, kind) in kinds.iter().enumerate() {
                if kinds[..i].contains(kind) {
                    return Err(QueryValidationError::EdgeKinds);
                }
            }
        }
        if !(1..=MAX_QUERY_DEPTH).contains(&self.depth.unwrap_or(DEFAULT_QUERY_DEPTH)) {
            return Err(QueryValidationError::Depth);
        }
        if !(1..=MAX_QUERY_LIMIT).contains(&self.limit.unwrap_or(DEFAULT_QUERY_LIMIT)) {
            return Err(QueryValidationError::Limit);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphQueryError {
    Invalid(QueryValidationError),
    NodeNotFound,
    Cancelled,
}

impl std::fmt::Display for GraphQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "graph query: {self:?}")
    }
}
impl std::error::Error for GraphQueryError {}

/// A selection, not a standalone invariant-checked graph: the start node is excluded.
/// All original sites, evidence and unresolved details remain on the borrowed edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuerySelection<'g> {
    pub nodes: Vec<&'g Node>,
    pub edges: Vec<&'g Edge>,
    pub truncated: bool,
}

fn check(cancelled: &mut impl FnMut() -> bool) -> Result<(), GraphQueryError> {
    if cancelled() {
        Err(GraphQueryError::Cancelled)
    } else {
        Ok(())
    }
}

// Full folding is context independent; chunking at scalar boundaries preserves its meaning
// and permits cancellation inside an arbitrarily long name or search text.
fn fold(text: &str, cancelled: &mut impl FnMut() -> bool) -> Result<String, GraphQueryError> {
    let mut output = String::new();
    let mut chunk = String::new();
    for (i, character) in text.chars().enumerate() {
        if i % 256 == 0 {
            check(cancelled)?;
            output.push_str(&case_fold(&chunk));
            chunk.clear();
        }
        chunk.push(character);
    }
    output.push_str(&case_fold(&chunk));
    check(cancelled)?;
    Ok(output)
}

/// Expand every node closer than `depth` hops, then retain the first `limit` reached nodes
/// by id. The node limit is not an edge cap or a total-work budget. The callback is checked
/// throughout indexing, expansion, search and result assembly, and before returning.
pub fn query<'g>(
    graph: &'g Graph,
    spec: &QuerySpec<'_>,
    mut is_cancelled: impl FnMut() -> bool,
) -> Result<QuerySelection<'g>, GraphQueryError> {
    check(&mut is_cancelled)?;
    spec.validate().map_err(GraphQueryError::Invalid)?;
    let limit = spec.limit.unwrap_or(DEFAULT_QUERY_LIMIT) as usize;
    if spec.kind == QueryKind::FindSymbols {
        let text = fold(spec.text.unwrap_or_default(), &mut is_cancelled)?;
        let mut nodes = Vec::new();
        let mut truncated = false;
        for node in graph.nodes() {
            check(&mut is_cancelled)?;
            if let Some(symbol) = node.as_symbol()
                && fold(symbol.name(), &mut is_cancelled)?.contains(&text)
            {
                if nodes.len() < limit {
                    nodes.push(node);
                } else {
                    truncated = true;
                }
            }
        }
        check(&mut is_cancelled)?;
        return Ok(QuerySelection {
            nodes,
            edges: vec![],
            truncated,
        });
    }
    let start = spec.node_id.unwrap_or_default();
    if graph.node(start).is_none() {
        return Err(GraphQueryError::NodeNotFound);
    }
    let depth = spec.depth.unwrap_or(DEFAULT_QUERY_DEPTH);
    let (outgoing, incoming, kind) = match spec.kind {
        QueryKind::Callers => (false, true, Some(RelationKind::Calls)),
        QueryKind::Callees => (true, false, Some(RelationKind::Calls)),
        QueryKind::Dependencies => (true, false, Some(RelationKind::Imports)),
        QueryKind::Dependents => (false, true, Some(RelationKind::Imports)),
        QueryKind::Neighbors => (true, true, None),
        QueryKind::FindSymbols => unreachable!(),
    };
    let mut adjacency: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, edge) in graph.edges().iter().enumerate() {
        check(&mut is_cancelled)?;
        if kind.is_some_and(|kind| edge.kind() != kind)
            || (kind.is_none() && spec.edge_kinds.is_some_and(|k| !k.contains(&edge.kind())))
        {
            continue;
        }
        if outgoing {
            adjacency.entry(edge.source().as_str()).or_default().push(i);
        }
        if incoming && let EdgeTarget::Node(target) = edge.target() {
            adjacency.entry(target.as_str()).or_default().push(i);
        }
    }
    let mut queue = VecDeque::from([(start, 0)]);
    let mut seen = BTreeSet::from([start]);
    let mut reached = BTreeSet::new();
    let mut selected = BTreeSet::new();
    while let Some((node, distance)) = queue.pop_front() {
        check(&mut is_cancelled)?;
        if distance >= depth {
            continue;
        }
        for &index in adjacency.get(node).into_iter().flatten() {
            check(&mut is_cancelled)?;
            selected.insert(index);
            let edge = &graph.edges()[index];
            let far = if outgoing && edge.source().as_str() == node {
                match edge.target() {
                    EdgeTarget::Node(id) => Some(id.as_str()),
                    _ => None,
                }
            } else {
                Some(edge.source().as_str())
            };
            if let Some(far) = far {
                if far != start {
                    reached.insert(far);
                }
                if seen.insert(far) {
                    queue.push_back((far, distance + 1));
                }
            }
        }
    }
    let truncated = reached.len() > limit;
    let kept: BTreeSet<_> = reached.into_iter().take(limit).collect();
    let mut nodes = Vec::new();
    for node in graph.nodes() {
        check(&mut is_cancelled)?;
        if kept.contains(node.id().as_str()) {
            nodes.push(node);
        }
    }
    let mut edges = Vec::new();
    for index in selected {
        check(&mut is_cancelled)?;
        let edge = &graph.edges()[index];
        let source_kept = edge.source().as_str() == start || kept.contains(edge.source().as_str());
        let target_kept = match edge.target() {
            EdgeTarget::Node(id) => id.as_str() == start || kept.contains(id.as_str()),
            EdgeTarget::Unresolved { .. } => true,
        };
        if source_kept && target_kept {
            edges.push(edge);
        }
    }
    check(&mut is_cancelled)?;
    Ok(QuerySelection {
        nodes,
        edges,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileNode, GraphBuilder};
    use codeatlas_core::{
        AnalyzerName, ContentHash, Declaration, DeclaredSymbol, Endpoint, Evidence, EvidenceKind,
        Language, Position, Range, RelationTarget, Relationship, RepoPath, SourceLocation,
        SymbolKind, UnresolvedReason, build_symbols,
    };

    fn path(p: &str) -> RepoPath {
        RepoPath::new(p).unwrap()
    }
    fn location(p: &str) -> SourceLocation {
        SourceLocation {
            path: path(p),
            range: Range::empty(Position::new(0, 0)),
        }
    }
    fn relationship(from: &str, to: Option<&str>) -> Relationship {
        Relationship {
            kind: RelationKind::Imports,
            from: Endpoint::File(path(from)),
            target: to.map_or_else(
                || RelationTarget::Unresolved {
                    specifier: "missing".into(),
                    reason: UnresolvedReason::NotFound,
                },
                |p| RelationTarget::Resolved(Endpoint::File(path(p))),
            ),
            location: location(from),
            type_only: true,
            evidence: vec![
                Evidence::new(
                    EvidenceKind::Semantic,
                    &AnalyzerName::new("synthetic-semantic").unwrap(),
                ),
                Evidence::new(
                    EvidenceKind::Syntactic,
                    &AnalyzerName::new("synthetic-parser").unwrap(),
                ),
            ],
        }
    }
    fn graph() -> Graph {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic-parser").unwrap());
        for p in ["a.ts", "b.ts", "c.ts", "d.ts", "e.ts", "z.ts"] {
            builder.add_file(FileNode {
                path: path(p),
                language: Language::TypeScript,
                size_bytes: 10,
                content_hash: ContentHash::from_bytes([1; 32]),
                end: Some(Position::new(10, 0)),
            });
        }
        builder.add_relationships(
            [
                ("a.ts", Some("z.ts")),
                ("a.ts", Some("d.ts")),
                ("z.ts", Some("b.ts")),
                ("d.ts", Some("b.ts")),
                ("b.ts", Some("c.ts")),
                ("c.ts", Some("e.ts")),
                ("b.ts", Some("a.ts")),
                ("a.ts", Some("a.ts")),
                ("a.ts", None),
                ("b.ts", None),
            ]
            .map(|(from, to)| relationship(from, to)),
        );
        let built = builder.finish().unwrap();
        assert!(built.dropped.is_empty());
        built.graph
    }
    fn spec(kind: QueryKind) -> QuerySpec<'static> {
        QuerySpec {
            kind,
            text: None,
            node_id: Some("file:a.ts"),
            edge_kinds: None,
            depth: None,
            limit: None,
        }
    }
    fn ids<'g>(result: &QuerySelection<'g>) -> Vec<&'g str> {
        result.nodes.iter().map(|n| n.id().as_str()).collect()
    }
    fn edge_ids<'g>(result: &QuerySelection<'g>) -> Vec<&'g str> {
        result.edges.iter().map(|e| e.id().as_str()).collect()
    }

    #[test]
    fn breadth_first_expands_asymmetric_diamond_in_both_label_orders() {
        for (short, long, expected_edges) in [
            (
                "a.ts",
                "z.ts",
                [
                    "edge:imports:file:a.ts->file:x.ts",
                    "edge:imports:file:s.ts->file:a.ts",
                    "edge:imports:file:s.ts->file:z.ts",
                    "edge:imports:file:x.ts->file:w.ts",
                    "edge:imports:file:y.ts->file:x.ts",
                    "edge:imports:file:z.ts->file:y.ts",
                ],
            ),
            (
                "z.ts",
                "a.ts",
                [
                    "edge:imports:file:a.ts->file:y.ts",
                    "edge:imports:file:s.ts->file:a.ts",
                    "edge:imports:file:s.ts->file:z.ts",
                    "edge:imports:file:x.ts->file:w.ts",
                    "edge:imports:file:y.ts->file:x.ts",
                    "edge:imports:file:z.ts->file:x.ts",
                ],
            ),
        ] {
            let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
            for p in ["s.ts", "a.ts", "z.ts", "x.ts", "y.ts", "w.ts"] {
                builder.add_file(FileNode {
                    path: path(p),
                    language: Language::TypeScript,
                    size_bytes: 0,
                    content_hash: ContentHash::from_bytes([0; 32]),
                    end: None,
                });
            }
            // X is two hops away through short, but three through long. A stack can
            // discover the longer route first and fail to expand X to reach W.
            builder.add_relationships(
                [
                    ("s.ts", short),
                    ("s.ts", long),
                    (short, "x.ts"),
                    ("x.ts", "w.ts"),
                    (long, "y.ts"),
                    ("y.ts", "x.ts"),
                ]
                .map(|(from, to)| relationship(from, Some(to))),
            );
            let built = builder.finish().unwrap();
            assert!(built.dropped.is_empty());
            let mut q = spec(QueryKind::Dependencies);
            q.node_id = Some("file:s.ts");
            q.depth = Some(3);
            let result = query(&built.graph, &q, || false).unwrap();
            assert_eq!(
                ids(&result),
                [
                    "file:a.ts",
                    "file:w.ts",
                    "file:x.ts",
                    "file:y.ts",
                    "file:z.ts",
                ],
                "the shortest three-hop path must reach W with short branch {short}"
            );
            assert_eq!(edge_ids(&result), expected_edges);
            assert!(!result.truncated);
        }
    }

    #[test]
    fn node_id_boundaries_count_unicode_scalars_in_every_query_kind() {
        for kind in [
            QueryKind::FindSymbols,
            QueryKind::Callers,
            QueryKind::Callees,
            QueryKind::Dependencies,
            QueryKind::Dependents,
            QueryKind::Neighbors,
        ] {
            for (scalars, bytes) in [(257, 514), (512, 1024)] {
                let id = "é".repeat(scalars);
                assert_eq!(id.len(), bytes);
                let mut q = spec(kind);
                q.text = Some("f");
                q.node_id = Some(&id);
                assert_eq!(q.validate(), Ok(()), "{kind:?}: {scalars} scalars");
            }
            let id = "é".repeat(513);
            let mut q = spec(kind);
            q.text = Some("f");
            q.node_id = Some(&id);
            assert_eq!(q.validate(), Err(QueryValidationError::NodeId));
        }
    }

    #[test]
    fn separated_duplicate_edge_kinds_are_rejected_for_every_query_kind() {
        let graph = graph();
        for kind in [
            QueryKind::FindSymbols,
            QueryKind::Callers,
            QueryKind::Callees,
            QueryKind::Dependencies,
            QueryKind::Dependents,
            QueryKind::Neighbors,
        ] {
            let mut q = spec(kind);
            q.text = Some("f");
            q.edge_kinds = Some(&[
                RelationKind::Calls,
                RelationKind::Imports,
                RelationKind::Calls,
            ]);
            assert_eq!(
                q.validate(),
                Err(QueryValidationError::EdgeKinds),
                "{kind:?}"
            );
            assert_eq!(
                query(&graph, &q, || false),
                Err(GraphQueryError::Invalid(QueryValidationError::EdgeKinds))
            );
        }
    }

    #[test]
    fn crate_root_query_constants_and_201_symbol_default_are_exact() {
        assert_eq!(crate::DEFAULT_QUERY_DEPTH, 1);
        assert_eq!(crate::MAX_QUERY_DEPTH, 5);
        assert_eq!(crate::DEFAULT_QUERY_LIMIT, 200);
        assert_eq!(crate::MAX_QUERY_LIMIT, 1000);

        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("a.ts"),
            language: Language::TypeScript,
            size_bytes: 0,
            content_hash: ContentHash::from_bytes([0; 32]),
            end: None,
        });
        builder.add_symbols(build_symbols(
            &path("a.ts"),
            (0..201)
                .rev()
                .map(|i| DeclaredSymbol {
                    qualified_name: vec![format!("f{i:04}")],
                    exported: false,
                    declaration: Declaration {
                        kind: SymbolKind::Function,
                        range: Range::empty(Position::new(0, 0)),
                        name_range: Range::empty(Position::new(0, 0)),
                    },
                })
                .collect(),
            &BTreeSet::new(),
        ));
        let graph = builder.finish().unwrap().graph;
        let mut q = spec(QueryKind::FindSymbols);
        q.text = Some("f");
        assert_eq!(q.limit, None);
        let result = query(&graph, &q, || false).unwrap();
        let expected: Vec<_> = (0..200).map(|i| format!("symbol:a.ts#f{i:04}")).collect();
        assert_eq!(ids(&result), expected);
        assert!(result.edges.is_empty());
        assert!(result.truncated);
    }

    #[test]
    fn breadth_first_expands_shortest_distances_and_keeps_boundary_edges() {
        let graph = graph();
        let mut q = spec(QueryKind::Dependencies);
        let one = query(&graph, &q, || false).unwrap();
        assert_eq!(ids(&one), ["file:d.ts", "file:z.ts"]);
        assert_eq!(
            edge_ids(&one),
            [
                "edge:imports:file:a.ts->?not_found:missing",
                "edge:imports:file:a.ts->file:a.ts",
                "edge:imports:file:a.ts->file:d.ts",
                "edge:imports:file:a.ts->file:z.ts",
            ]
        );
        q.depth = Some(2);
        let two = query(&graph, &q, || false).unwrap();
        assert_eq!(ids(&two), ["file:b.ts", "file:d.ts", "file:z.ts"]);
        assert_eq!(
            edge_ids(&two),
            [
                "edge:imports:file:a.ts->?not_found:missing",
                "edge:imports:file:a.ts->file:a.ts",
                "edge:imports:file:a.ts->file:d.ts",
                "edge:imports:file:a.ts->file:z.ts",
                "edge:imports:file:d.ts->file:b.ts",
                "edge:imports:file:z.ts->file:b.ts",
            ]
        );
        q.depth = Some(3);
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            ["file:b.ts", "file:c.ts", "file:d.ts", "file:z.ts"]
        );
        q.depth = Some(5);
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            [
                "file:b.ts",
                "file:c.ts",
                "file:d.ts",
                "file:e.ts",
                "file:z.ts"
            ]
        );
    }

    #[test]
    fn truncation_uses_id_order_after_reachability_and_filters_both_ends() {
        let graph = graph();
        let mut q = spec(QueryKind::Dependencies);
        q.depth = Some(3);
        q.limit = Some(1);
        let result = query(&graph, &q, || false).unwrap();
        // b is two hops away, yet precedes both immediate neighbors by id.
        assert_eq!(ids(&result), ["file:b.ts"]);
        assert!(result.truncated);
        assert_eq!(
            edge_ids(&result),
            [
                "edge:imports:file:a.ts->?not_found:missing",
                "edge:imports:file:a.ts->file:a.ts",
                "edge:imports:file:b.ts->?not_found:missing",
                "edge:imports:file:b.ts->file:a.ts",
            ]
        );
        q.limit = Some(4);
        assert!(!query(&graph, &q, || false).unwrap().truncated);
        q.limit = Some(1000);
        assert!(!query(&graph, &q, || false).unwrap().truncated);
    }

    #[test]
    fn directions_filters_and_evidence_are_preserved() {
        let graph = graph();
        let incoming = query(&graph, &spec(QueryKind::Dependents), || false).unwrap();
        assert_eq!(ids(&incoming), ["file:b.ts"]);
        assert_eq!(
            edge_ids(&incoming),
            [
                "edge:imports:file:a.ts->file:a.ts",
                "edge:imports:file:b.ts->file:a.ts"
            ]
        );
        let mut q = spec(QueryKind::Neighbors);
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            ["file:b.ts", "file:d.ts", "file:z.ts"]
        );
        q.edge_kinds = Some(&[]);
        assert_eq!(
            query(&graph, &q, || false).unwrap(),
            QuerySelection {
                nodes: vec![],
                edges: vec![],
                truncated: false
            }
        );
        q.edge_kinds = Some(&[RelationKind::Calls]);
        assert!(query(&graph, &q, || false).unwrap().edges.is_empty());
        q.edge_kinds = Some(&[RelationKind::Imports]);
        let neighbors = query(&graph, &q, || false).unwrap();
        for edge in neighbors.edges {
            assert_eq!(edge, graph.edge(edge.id().as_str()).unwrap());
            assert!(edge.sites()[0].type_only);
            assert_eq!(
                edge.sites()[0]
                    .evidence
                    .iter()
                    .map(|e| e.kind)
                    .collect::<Vec<_>>(),
                [EvidenceKind::Semantic, EvidenceKind::Syntactic]
            );
        }
        for kind in [
            QueryKind::Dependencies,
            QueryKind::Dependents,
            QueryKind::Callers,
            QueryKind::Callees,
        ] {
            let mut q = spec(kind);
            let expected = query(&graph, &q, || false).unwrap();
            q.edge_kinds = Some(&[]);
            assert_eq!(query(&graph, &q, || false).unwrap(), expected);
            q.edge_kinds = Some(&[RelationKind::References]);
            assert_eq!(query(&graph, &q, || false).unwrap(), expected);
        }
    }

    #[test]
    fn unresolved_only_returns_evidence_without_inventing_a_node() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("a.ts"),
            language: Language::TypeScript,
            size_bytes: 0,
            content_hash: ContentHash::from_bytes([0; 32]),
            end: None,
        });
        builder.add_relationships([relationship("a.ts", None)]);
        let graph = builder.finish().unwrap().graph;
        let result = query(&graph, &spec(QueryKind::Dependencies), || false).unwrap();
        assert!(result.nodes.is_empty());
        assert!(!result.truncated);
        assert_eq!(
            edge_ids(&result),
            ["edge:imports:file:a.ts->?not_found:missing"]
        );
    }

    #[test]
    fn search_is_full_unicode_folding_without_normalization_and_only_symbol_names() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("Straße.ts"),
            language: Language::TypeScript,
            size_bytes: 10,
            content_hash: ContentHash::from_bytes([0; 32]),
            end: Some(Position::new(10, 0)),
        });
        builder.add_symbols(build_symbols(
            &path("Straße.ts"),
            ["Straße", "ΟΣ", "loadUserById", "é", "é"]
                .map(|name| DeclaredSymbol {
                    qualified_name: vec![name.into()],
                    exported: false,
                    declaration: Declaration {
                        kind: SymbolKind::Function,
                        range: Range::empty(Position::new(0, 0)),
                        name_range: Range::empty(Position::new(0, 0)),
                    },
                })
                .to_vec(),
            &BTreeSet::new(),
        ));
        let graph = builder.finish().unwrap().graph;
        for (text, expected) in [
            ("STRASSE", "Straße"),
            ("ος", "ΟΣ"),
            ("USER", "loadUserById"),
            ("é", "é"),
            ("é", "é"),
        ] {
            let q = QuerySpec {
                kind: QueryKind::FindSymbols,
                text: Some(text),
                node_id: None,
                edge_kinds: None,
                depth: None,
                limit: None,
            };
            let result = query(&graph, &q, || false).unwrap();
            assert_eq!(
                result
                    .nodes
                    .iter()
                    .map(|n| n.as_symbol().unwrap().name())
                    .collect::<Vec<_>>(),
                [expected]
            );
            assert!(result.edges.is_empty());
            assert!(!result.truncated);
        }
    }

    #[test]
    fn validation_and_missing_nodes_are_explicit() {
        let graph = graph();
        for depth in [0, 6, 255] {
            let mut q = spec(QueryKind::Dependencies);
            q.depth = Some(depth);
            assert_eq!(
                query(&graph, &q, || false),
                Err(GraphQueryError::Invalid(QueryValidationError::Depth))
            );
        }
        for limit in [0, 1001, u32::MAX] {
            let mut q = spec(QueryKind::Dependencies);
            q.limit = Some(limit);
            assert_eq!(q.validate(), Err(QueryValidationError::Limit));
        }
        for text in [None, Some("")] {
            let mut q = spec(QueryKind::FindSymbols);
            q.text = text;
            assert_eq!(q.validate(), Err(QueryValidationError::Text));
        }
        for node in [None, Some("")] {
            let mut q = spec(QueryKind::Dependencies);
            q.node_id = node;
            assert_eq!(q.validate(), Err(QueryValidationError::NodeId));
        }
        let mut q = spec(QueryKind::Neighbors);
        q.node_id = Some("file:absent.ts");
        assert_eq!(
            query(&graph, &q, || false),
            Err(GraphQueryError::NodeNotFound)
        );
        q.edge_kinds = Some(&[RelationKind::Calls, RelationKind::Calls]);
        assert_eq!(q.validate(), Err(QueryValidationError::EdgeKinds));
        q.kind = QueryKind::Dependencies;
        assert_eq!(q.validate(), Err(QueryValidationError::EdgeKinds));
    }

    #[test]
    fn final_pre_return_cancellation_for_isolated_file_without_self_counting() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("a.ts"),
            language: Language::TypeScript,
            size_bytes: 10,
            content_hash: ContentHash::from_bytes([1; 32]),
            end: Some(Position::new(10, 0)),
        });
        let built = builder.finish().unwrap();
        assert!(built.dropped.is_empty());
        let graph = built.graph;
        assert_eq!(graph.nodes().len(), 1);
        assert!(graph.edges().is_empty());
        let mut q = spec(QueryKind::Dependencies);
        q.depth = Some(1);

        // Fixed trace: entry #1, BFS pop #2, file assembly #3, final return #4.
        // Do not derive the cancellation point from a successful query's count.
        let mut calls = 0;
        assert_eq!(
            query(&graph, &q, || {
                calls += 1;
                calls == 4
            }),
            Err(GraphQueryError::Cancelled),
            "final pre-return check #4 must cancel after isolated-file assembly"
        );
        assert_eq!(calls, 4);

        let expected = query(&graph, &q, || false).unwrap();
        assert!(expected.nodes.is_empty());
        assert!(expected.edges.is_empty());
        assert!(!expected.truncated);
        let mut calls = 0;
        let result = query(&graph, &q, || {
            calls += 1;
            false
        });
        assert_eq!(result, Ok(expected));
        assert_eq!(calls, 4);
    }

    #[test]
    fn final_pre_return_cancellation_for_dependency_edge_without_self_counting() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        for p in ["a.ts", "b.ts"] {
            builder.add_file(FileNode {
                path: path(p),
                language: Language::TypeScript,
                size_bytes: 10,
                content_hash: ContentHash::from_bytes([1; 32]),
                end: Some(Position::new(10, 0)),
            });
        }
        builder.add_relationships([relationship("a.ts", Some("b.ts"))]);
        let built = builder.finish().unwrap();
        assert!(built.dropped.is_empty());
        let graph = built.graph;
        assert_eq!(graph.nodes().len(), 2);
        assert_eq!(graph.edges().len(), 1);
        let mut q = spec(QueryKind::Dependencies);
        q.depth = Some(1);

        // Fixed trace: entry #1, index edge #2, pop a #3, adjacency #4,
        // boundary pop b #5, assemble files #6/#7, assemble edge #8, return #9.
        let mut calls = 0;
        assert_eq!(
            query(&graph, &q, || {
                calls += 1;
                calls == 9
            }),
            Err(GraphQueryError::Cancelled),
            "final pre-return check #9 must cancel after node and edge assembly"
        );
        assert_eq!(calls, 9);

        let expected = query(&graph, &q, || false).unwrap();
        assert_eq!(ids(&expected), ["file:b.ts"]);
        assert_eq!(edge_ids(&expected), ["edge:imports:file:a.ts->file:b.ts"]);
        assert!(!expected.truncated);
        let mut calls = 0;
        let result = query(&graph, &q, || {
            calls += 1;
            false
        });
        assert_eq!(result, Ok(expected));
        assert_eq!(calls, 9);
    }

    #[test]
    fn final_pre_return_cancellation_for_empty_symbol_search_without_self_counting() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("a.ts"),
            language: Language::TypeScript,
            size_bytes: 10,
            content_hash: ContentHash::from_bytes([1; 32]),
            end: Some(Position::new(10, 0)),
        });
        let built = builder.finish().unwrap();
        assert!(built.dropped.is_empty());
        let graph = built.graph;
        assert_eq!(graph.nodes().len(), 1);
        assert!(graph.nodes()[0].as_symbol().is_none());
        assert!(graph.edges().is_empty());
        let mut q = spec(QueryKind::FindSymbols);
        q.text = Some("x");

        // Fixed trace: entry #1, search-text fold checks #2/#3,
        // file (no symbol) visit #4, final search return #5.
        let mut calls = 0;
        assert_eq!(
            query(&graph, &q, || {
                calls += 1;
                calls == 5
            }),
            Err(GraphQueryError::Cancelled),
            "final pre-return check #5 must cancel after empty symbol search"
        );
        assert_eq!(calls, 5);

        let expected = query(&graph, &q, || false).unwrap();
        assert!(expected.nodes.is_empty());
        assert!(expected.edges.is_empty());
        assert!(!expected.truncated);
        let mut calls = 0;
        let result = query(&graph, &q, || {
            calls += 1;
            false
        });
        assert_eq!(result, Ok(expected));
        assert_eq!(calls, 5);
    }

    #[test]
    fn cancellation_at_every_checkpoint_returns_no_partial_selection() {
        let graph = graph();
        let mut q = spec(QueryKind::Dependencies);
        q.depth = Some(5);
        let mut count = 0;
        query(&graph, &q, || {
            count += 1;
            false
        })
        .unwrap();
        for stop in 1..=count {
            let mut calls = 0;
            assert_eq!(
                query(&graph, &q, || {
                    calls += 1;
                    calls == stop
                }),
                Err(GraphQueryError::Cancelled),
                "checkpoint {stop}"
            );
        }
        let text = "x".repeat(2000);
        q.kind = QueryKind::FindSymbols;
        q.text = Some(&text);
        let mut calls = 0;
        assert_eq!(
            query(&graph, &q, || {
                calls += 1;
                calls == 4
            }),
            Err(GraphQueryError::Cancelled)
        );
    }

    #[test]
    fn calls_follow_the_requested_direction_and_depth_with_all_sites() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("a.ts"),
            language: Language::TypeScript,
            size_bytes: 10,
            content_hash: ContentHash::from_bytes([0; 32]),
            end: Some(Position::new(10, 0)),
        });
        let symbols = build_symbols(
            &path("a.ts"),
            ["first", "middle", "last"]
                .map(|name| DeclaredSymbol {
                    qualified_name: vec![name.into()],
                    exported: false,
                    declaration: Declaration {
                        kind: SymbolKind::Function,
                        range: Range::empty(Position::new(0, 0)),
                        name_range: Range::empty(Position::new(0, 0)),
                    },
                })
                .to_vec(),
            &BTreeSet::new(),
        );
        let endpoint =
            |name: &str| Endpoint::Symbol(codeatlas_core::SymbolId::new(&path("a.ts"), name));
        builder.add_symbols(symbols);
        let call = |from, to: Option<&str>, line| Relationship {
            kind: RelationKind::Calls,
            from: endpoint(from),
            target: to.map_or_else(
                || RelationTarget::Unresolved {
                    specifier: "dynamic".into(),
                    reason: UnresolvedReason::Dynamic,
                },
                |name| RelationTarget::Resolved(endpoint(name)),
            ),
            location: SourceLocation {
                path: path("a.ts"),
                range: Range::empty(Position::new(line, 0)),
            },
            type_only: false,
            evidence: vec![Evidence::new(
                EvidenceKind::Semantic,
                &AnalyzerName::new("synthetic").unwrap(),
            )],
        };
        builder.add_relationships([
            call("first", Some("middle"), 0),
            call("first", Some("middle"), 1),
            call("middle", Some("last"), 2),
            call("middle", None, 3),
        ]);
        let built = builder.finish().unwrap();
        assert!(built.dropped.is_empty());
        let graph = built.graph;
        let mut q = spec(QueryKind::Callees);
        q.node_id = Some("symbol:a.ts#first");
        let one = query(&graph, &q, || false).unwrap();
        assert_eq!(ids(&one), ["symbol:a.ts#middle"]);
        assert_eq!(
            edge_ids(&one),
            ["edge:calls:symbol:a.ts#first->symbol:a.ts#middle"]
        );
        assert_eq!(
            one.edges[0]
                .sites()
                .iter()
                .map(|s| s.location.range.start().line)
                .collect::<Vec<_>>(),
            [0, 1]
        );
        q.depth = Some(2);
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            ["symbol:a.ts#last", "symbol:a.ts#middle"]
        );
        assert_eq!(
            edge_ids(&query(&graph, &q, || false).unwrap()),
            [
                "edge:calls:symbol:a.ts#first->symbol:a.ts#middle",
                "edge:calls:symbol:a.ts#middle->?dynamic:dynamic",
                "edge:calls:symbol:a.ts#middle->symbol:a.ts#last",
            ]
        );
        q.kind = QueryKind::Callers;
        q.node_id = Some("symbol:a.ts#last");
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            ["symbol:a.ts#first", "symbol:a.ts#middle"]
        );
        assert_eq!(
            edge_ids(&query(&graph, &q, || false).unwrap()),
            [
                "edge:calls:symbol:a.ts#first->symbol:a.ts#middle",
                "edge:calls:symbol:a.ts#middle->symbol:a.ts#last",
            ]
        );
    }

    #[test]
    fn symbol_search_defaults_and_limit_boundaries_are_exact_and_deterministic() {
        let mut builder = GraphBuilder::new(AnalyzerName::new("synthetic").unwrap());
        builder.add_file(FileNode {
            path: path("a.ts"),
            language: Language::TypeScript,
            size_bytes: 0,
            content_hash: ContentHash::from_bytes([0; 32]),
            end: None,
        });
        // Reversed insertion order must still yield ascending ids; no expected answer is
        // taken from the query implementation.
        builder.add_symbols(build_symbols(
            &path("a.ts"),
            (0..1001)
                .rev()
                .map(|i| DeclaredSymbol {
                    qualified_name: vec![format!("f{i:04}")],
                    exported: false,
                    declaration: Declaration {
                        kind: SymbolKind::Function,
                        range: Range::empty(Position::new(0, 0)),
                        name_range: Range::empty(Position::new(0, 0)),
                    },
                })
                .collect(),
            &BTreeSet::new(),
        ));
        let graph = builder.finish().unwrap().graph;
        let mut q = spec(QueryKind::FindSymbols);
        q.text = Some("f");
        let result = query(&graph, &q, || false).unwrap();
        assert_eq!(result.nodes.len(), 200);
        assert!(result.truncated);
        assert_eq!(result.nodes[0].id().as_str(), "symbol:a.ts#f0000");
        assert_eq!(result.nodes[199].id().as_str(), "symbol:a.ts#f0199");
        q.limit = Some(1);
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            ["symbol:a.ts#f0000"]
        );
        q.limit = Some(1000);
        let result = query(&graph, &q, || false).unwrap();
        assert_eq!(result.nodes.len(), 1000);
        assert!(result.truncated);
        assert_eq!(result.nodes[999].id().as_str(), "symbol:a.ts#f0999");
        q.text = Some("f1000");
        assert!(!query(&graph, &q, || false).unwrap().truncated);
        assert_eq!(
            ids(&query(&graph, &q, || false).unwrap()),
            ["symbol:a.ts#f1000"]
        );
    }
}
