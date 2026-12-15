//! Building a graph from scanned files, their symbols and their relationships (ENG-05).
//!
//! - **Nodes**: every scanned file, every symbol, and every external module an edge leads to.
//! - **`contains` edges** come from the symbols: from a symbol's owner (a class, interface or
//!   namespace), or from its file at module scope, with one site per declaration and syntactic
//!   evidence from the parser.
//! - **Other edges** come from relationships ([`codeatlas_core::combine`] decides them per
//!   file). Relationships of one kind between the same two ends become one edge with a site
//!   each.
//! - A relationship that contradicts the graph (an end that is not a node, a site outside its
//!   source's file, ends whose kinds do not fit, no evidence) is **dropped and returned**, so
//!   the caller reports it (`CA3001`) instead of the graph holding an edge nobody can trust.
//!
//! The result does not depend on the order things are added in.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use codeatlas_core::{
    AnalyzerName, Diagnostic, DiagnosticCode, Endpoint, Evidence, EvidenceKind, RelationKind,
    RelationTarget, Relationship, Severity, SourceLocation, Symbol,
};

use crate::check::{End, Violation, endpoints_fit};
use crate::graph::Graph;
use crate::id::NodeId;
use crate::model::{Edge, EdgeTarget, FileNode, Node, NodeKind, Site};

/// Why a relationship was left out of the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason {
    /// Its source is not a node of the graph.
    UnknownSource(NodeId),
    /// It leads to a file or symbol that is not a node of the graph.
    UnknownTarget(NodeId),
    /// It is reported at a place outside the file of its source.
    OutsideSourceFile,
    /// Its kind does not fit the kinds of its ends (`codeatlas_graph::Invariant::EndpointKinds`).
    EndpointKinds,
    /// It has no evidence.
    NoEvidence,
    /// Its target is an external module or unresolved, with an empty specifier.
    EmptySpecifier,
}

impl fmt::Display for DropReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DropReason::UnknownSource(id) => write!(f, "its source {id} is not in the graph"),
            DropReason::UnknownTarget(id) => write!(f, "its target {id} is not in the graph"),
            DropReason::OutsideSourceFile => {
                write!(f, "it is reported outside the file of its source")
            }
            DropReason::EndpointKinds => write!(f, "its kind does not fit the kinds of its ends"),
            DropReason::NoEvidence => write!(f, "it has no evidence"),
            DropReason::EmptySpecifier => write!(f, "its target has an empty specifier"),
        }
    }
}

/// A relationship the builder left out, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub relationship: Relationship,
    pub reason: DropReason,
}

impl Dropped {
    /// A `CA3001` warning at the relationship's place.
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic {
            severity: Severity::Warning,
            code: DiagnosticCode::RELATIONSHIP_DROPPED,
            message: format!(
                "The '{}' relationship here was left out of the graph because {}. This is an analyser defect.",
                self.relationship.kind, self.reason
            ),
            location: Some(self.relationship.location.clone()),
        }
    }
}

/// The result of [`GraphBuilder::finish`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphBuild {
    pub graph: Graph,
    /// In the order the relationships were added.
    pub dropped: Vec<Dropped>,
}

/// Collects files, symbols and relationships, then builds the graph.
#[derive(Debug)]
pub struct GraphBuilder {
    parser: AnalyzerName,
    nodes: Vec<Node>,
    relationships: Vec<Relationship>,
}

type EdgeKey = (RelationKind, NodeId, EdgeTarget);

impl GraphBuilder {
    /// `parser` is the analyser that found the symbols; it is the evidence for `contains`.
    pub fn new(parser: AnalyzerName) -> Self {
        GraphBuilder {
            parser,
            nodes: Vec::new(),
            relationships: Vec::new(),
        }
    }

    pub fn add_file(&mut self, file: FileNode) {
        self.nodes.push(Node::file(file));
    }

    /// The symbols of files added with [`GraphBuilder::add_file`].
    pub fn add_symbols(&mut self, symbols: impl IntoIterator<Item = Symbol>) {
        self.nodes.extend(symbols.into_iter().map(Node::symbol));
    }

    pub fn add_relationships(&mut self, relationships: impl IntoIterator<Item = Relationship>) {
        self.relationships.extend(relationships);
    }

    /// The graph, and the relationships that did not fit it. Fails only if the files and
    /// symbols themselves break an invariant (two files with one path, a symbol of a file that
    /// was not added): a defect in the caller, never in the analysed code.
    pub fn finish(self) -> Result<GraphBuild, Vec<Violation>> {
        let GraphBuilder {
            parser,
            mut nodes,
            relationships,
        } = self;
        let index: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id().as_str(), i))
            .collect();
        let find = |id: &NodeId| index.get(id.as_str()).copied();

        let mut edges: HashMap<EdgeKey, Vec<Site>> = HashMap::new();
        for node in &nodes {
            let NodeKind::Symbol(symbol) = node.kind() else {
                continue;
            };
            let owner = symbol
                .parent()
                .map(NodeId::symbol)
                .filter(|owner| find(owner).is_some())
                .unwrap_or_else(|| NodeId::file(symbol.path()));
            let sites = symbol.declarations().iter().map(|d| Site {
                location: SourceLocation {
                    path: symbol.path().clone(),
                    range: d.range,
                },
                type_only: false,
                evidence: vec![Evidence::new(EvidenceKind::Syntactic, &parser)],
            });
            edges
                .entry((
                    RelationKind::Contains,
                    owner,
                    EdgeTarget::Node(node.id().clone()),
                ))
                .or_default()
                .extend(sites);
        }

        let mut externals: BTreeSet<String> = BTreeSet::new();
        let mut dropped = Vec::new();
        for relationship in relationships {
            match place(&nodes, &relationship, &find) {
                Err(reason) => dropped.push(Dropped {
                    relationship,
                    reason,
                }),
                Ok((source, target)) => {
                    if let RelationTarget::Resolved(Endpoint::External(specifier)) =
                        &relationship.target
                    {
                        externals.insert(specifier.clone());
                    }
                    edges
                        .entry((relationship.kind, source, target))
                        .or_default()
                        .push(Site {
                            location: relationship.location,
                            type_only: relationship.type_only,
                            evidence: relationship.evidence,
                        });
                }
            }
        }

        drop(index);
        nodes.extend(externals.into_iter().map(Node::external));
        let edges: Vec<Edge> = edges
            .into_iter()
            .map(|((kind, source, target), sites)| Edge::new(kind, source, target, sites))
            .collect();
        Ok(GraphBuild {
            graph: Graph::from_parts(nodes, edges)?,
            dropped,
        })
    }
}

/// The ends of `relationship` among `nodes` (`find` gives a node's index), or why it does not
/// fit.
fn place(
    nodes: &[Node],
    relationship: &Relationship,
    find: &impl Fn(&NodeId) -> Option<usize>,
) -> Result<(NodeId, EdgeTarget), DropReason> {
    let source_id = NodeId::of(&relationship.from);
    let source = find(&source_id)
        .map(|i| &nodes[i])
        .ok_or_else(|| DropReason::UnknownSource(source_id.clone()))?;
    if source.path() != Some(&relationship.location.path) {
        return Err(DropReason::OutsideSourceFile);
    }
    if relationship.evidence.is_empty() {
        return Err(DropReason::NoEvidence);
    }
    let (target, end) = match &relationship.target {
        RelationTarget::Resolved(Endpoint::External(specifier))
        | RelationTarget::Unresolved { specifier, .. }
            if !codeatlas_core::semantic::valid_module_specifier(specifier) =>
        {
            return Err(DropReason::EmptySpecifier);
        }
        RelationTarget::Resolved(endpoint @ Endpoint::External(_)) => {
            (EdgeTarget::Node(NodeId::of(endpoint)), Some(End::External))
        }
        RelationTarget::Resolved(endpoint) => {
            let id = NodeId::of(endpoint);
            let target = find(&id)
                .map(|i| &nodes[i])
                .ok_or_else(|| DropReason::UnknownTarget(id.clone()))?;
            (EdgeTarget::Node(id), Some(End::of(target.kind())))
        }
        RelationTarget::Unresolved { specifier, reason } => (
            EdgeTarget::Unresolved {
                specifier: specifier.clone(),
                reason: *reason,
            },
            None,
        ),
    };
    if !endpoints_fit(relationship.kind, End::of(source.kind()), end) {
        return Err(DropReason::EndpointKinds);
    }
    Ok((source_id, target))
}
