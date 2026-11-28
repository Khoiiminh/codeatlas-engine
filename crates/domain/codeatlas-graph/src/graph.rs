//! The graph: nodes and edges that satisfy every invariant of [`crate::check`].

use codeatlas_core::EvidenceKind;

use crate::check::{Violation, check};
use crate::model::{Edge, Node, NodeKind};

/// A repository's graph. Nodes and edges are sorted by id, so equal analyses give equal
/// graphs, whatever order the analysers worked in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

/// Counts for the contract's `SnapshotStats` and for reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GraphStats {
    pub files: usize,
    pub symbols: usize,
    pub external_modules: usize,
    pub edges: usize,
    pub unresolved_edges: usize,
    /// Places where edges occur.
    pub sites: usize,
    /// Edges by their strongest evidence: semantic, syntactic, inferred.
    pub edges_by_evidence: [usize; 3],
}

impl GraphStats {
    pub fn nodes(&self) -> usize {
        self.files + self.symbols + self.external_modules
    }
}

impl Graph {
    /// A graph of `nodes` and `edges`, in any order, if together they satisfy every invariant.
    pub fn from_parts(mut nodes: Vec<Node>, mut edges: Vec<Edge>) -> Result<Graph, Vec<Violation>> {
        nodes.sort_by(|a, b| a.id().cmp(b.id()));
        edges.sort_by(|a, b| a.id().cmp(b.id()));
        let violations = check(&nodes, &edges);
        if violations.is_empty() {
            Ok(Graph { nodes, edges })
        } else {
            Err(violations)
        }
    }

    /// Sorted by id.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Sorted by id.
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes
            .binary_search_by(|n| n.id().as_str().cmp(id))
            .ok()
            .map(|i| &self.nodes[i])
    }

    pub fn edge(&self, id: &str) -> Option<&Edge> {
        self.edges
            .binary_search_by(|e| e.id().as_str().cmp(id))
            .ok()
            .map(|i| &self.edges[i])
    }

    pub fn stats(&self) -> GraphStats {
        let mut stats = GraphStats::default();
        for node in &self.nodes {
            match node.kind() {
                NodeKind::File(_) => stats.files += 1,
                NodeKind::Symbol(_) => stats.symbols += 1,
                NodeKind::External(_) => stats.external_modules += 1,
            }
        }
        stats.edges = self.edges.len();
        for edge in &self.edges {
            if !edge.is_resolved() {
                stats.unresolved_edges += 1;
            }
            stats.sites += edge.sites().len();
            let slot = match edge.strongest() {
                Some(EvidenceKind::Semantic) => 0,
                Some(EvidenceKind::Syntactic) => 1,
                Some(EvidenceKind::Inferred) | None => 2,
            };
            stats.edges_by_evidence[slot] += 1;
        }
        stats
    }

    pub fn into_parts(self) -> (Vec<Node>, Vec<Edge>) {
        (self.nodes, self.edges)
    }
}
