//! Graph invariants (ADR-0004: every edge has provenance and a status; ADR-0016).
//!
//! [`check`] verifies them on any set of nodes and edges. [`crate::Graph::from_parts`] runs it,
//! so every [`crate::Graph`] satisfies them, whether the builder made it or a storage adapter
//! reloaded it.

use std::collections::HashMap;
use std::fmt;

use codeatlas_core::RelationKind;

use crate::id::NodeId;
use crate::model::{Edge, EdgeTarget, Node, NodeKind};

/// A rule every graph satisfies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Invariant {
    /// No two nodes share an id.
    UniqueNodeIds,
    /// No two edges share an id (which also means no two edges share a kind and both ends).
    UniqueEdgeIds,
    /// An edge's source is a node of the graph.
    SourceExists,
    /// A resolved edge's target is a node of the graph.
    TargetExists,
    /// The kinds of an edge's ends fit its kind: `contains` from a file or symbol to a symbol;
    /// `imports` and `exports` from a file to a file or an external module; `calls`,
    /// `references`, `extends` and `implements` from a file or symbol to a symbol. Only
    /// `contains` is never unresolved.
    EndpointKinds,
    /// An unresolved edge names what it pointed at.
    UnresolvedSpecifier,
    /// An edge occurs somewhere, and each place has at least one piece of evidence.
    Evidence,
    /// Every site of an edge is in the file of the edge's source.
    SitesInSourceFile,
    /// Every symbol has exactly one `contains` edge into it: from its owner when the graph has
    /// the owner, else from its file.
    OneContainer,
    /// Every external module is the target of an edge.
    ExternalUsed,
}

/// One broken rule, about the node or edge `subject`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub invariant: Invariant,
    pub subject: String,
    pub detail: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}: {}", self.invariant, self.subject, self.detail)
    }
}

/// The kind of node at one end of an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    File,
    Symbol,
    External,
}

impl End {
    pub(crate) fn of(kind: &NodeKind) -> End {
        match kind {
            NodeKind::File(_) => End::File,
            NodeKind::Symbol(_) => End::Symbol,
            NodeKind::External(_) => End::External,
        }
    }
}

/// Whether an edge of `kind` may go from `source` to `target` (`None`: unresolved).
pub(crate) fn endpoints_fit(kind: RelationKind, source: End, target: Option<End>) -> bool {
    let from_code = matches!(source, End::File | End::Symbol);
    match kind {
        RelationKind::Contains => from_code && target == Some(End::Symbol),
        RelationKind::Imports | RelationKind::Exports => {
            source == End::File && matches!(target, None | Some(End::File | End::External))
        }
        RelationKind::Calls
        | RelationKind::References
        | RelationKind::Extends
        | RelationKind::Implements => from_code && matches!(target, None | Some(End::Symbol)),
    }
}

/// Every violation in `nodes` and `edges`, which must be sorted by id.
pub fn check(nodes: &[Node], edges: &[Edge]) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut violation = |invariant, subject: &str, detail: String| {
        out.push(Violation {
            invariant,
            subject: subject.to_string(),
            detail,
        })
    };
    for pair in nodes.windows(2) {
        if pair[0].id() == pair[1].id() {
            violation(
                Invariant::UniqueNodeIds,
                pair[0].id().as_str(),
                "two nodes".into(),
            );
        }
    }
    for pair in edges.windows(2) {
        if pair[0].id() == pair[1].id() {
            violation(
                Invariant::UniqueEdgeIds,
                pair[0].id().as_str(),
                "two edges".into(),
            );
        }
    }
    let index: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id().as_str(), i))
        .collect();
    let find = |id: &str| index.get(id).copied();

    // By node index: the sources of the `contains` edges into it, and whether an edge leads to it.
    let mut containers: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut used = vec![false; nodes.len()];
    for edge in edges {
        let subject = edge.id().as_str();
        let Some(source_index) = find(edge.source().as_str()) else {
            violation(
                Invariant::SourceExists,
                subject,
                format!("no node {}", edge.source()),
            );
            continue;
        };
        let source = &nodes[source_index];
        let target = match edge.target() {
            EdgeTarget::Node(id) => match find(id.as_str()) {
                Some(target_index) => {
                    used[target_index] = true;
                    if edge.kind() == RelationKind::Contains {
                        containers[target_index].push(source_index);
                    }
                    Some(&nodes[target_index])
                }
                None => {
                    violation(Invariant::TargetExists, subject, format!("no node {id}"));
                    continue;
                }
            },
            EdgeTarget::Unresolved { specifier, .. } => {
                if !codeatlas_core::semantic::valid_module_specifier(specifier) {
                    violation(
                        Invariant::UnresolvedSpecifier,
                        subject,
                        "empty specifier".into(),
                    );
                }
                None
            }
        };
        if !endpoints_fit(
            edge.kind(),
            End::of(source.kind()),
            target.map(|t| End::of(t.kind())),
        ) {
            violation(
                Invariant::EndpointKinds,
                subject,
                format!(
                    "{} from {} to {}",
                    edge.kind(),
                    source.kind_name(),
                    target.map_or("an unresolved target", Node::kind_name)
                ),
            );
        }
        if edge.sites().is_empty() || edge.sites().iter().any(|s| s.evidence.is_empty()) {
            violation(
                Invariant::Evidence,
                subject,
                "a site without evidence, or no site".into(),
            );
        }
        let file = source.path();
        if let Some(site) = edge.sites().iter().find(|s| Some(&s.location.path) != file) {
            violation(
                Invariant::SitesInSourceFile,
                subject,
                format!("a site in {}", site.location.path),
            );
        }
    }

    for (i, n) in nodes.iter().enumerate() {
        match n.kind() {
            NodeKind::Symbol(symbol) => {
                // The owner when the graph has it, else the file.
                let owner = symbol.parent().and_then(|p| find(p.as_str()));
                let expected = owner.or_else(|| find(NodeId::file(symbol.path()).as_str()));
                let found = containers[i].as_slice();
                if expected.is_none_or(|e| found != [e]) {
                    let names: Vec<&str> = found.iter().map(|&f| nodes[f].id().as_str()).collect();
                    let expected = expected.map_or_else(
                        || NodeId::file(symbol.path()).to_string(),
                        |e| nodes[e].id().to_string(),
                    );
                    violation(
                        Invariant::OneContainer,
                        n.id().as_str(),
                        format!("contained by {names:?}, expected {expected}"),
                    );
                }
            }
            NodeKind::External(_) if !used[i] => {
                violation(
                    Invariant::ExternalUsed,
                    n.id().as_str(),
                    "no edge leads here".into(),
                );
            }
            _ => {}
        }
    }
    out
}
