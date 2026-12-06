//! Nodes and edges.

use codeatlas_core::{
    ContentHash, Evidence, EvidenceKind, Language, Position, Range, RelationKind, RepoPath,
    SourceLocation, Symbol, UnresolvedReason, normalize_evidence,
};

use crate::id::{EdgeId, NodeId};

/// A scanned source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNode {
    pub path: RepoPath,
    pub language: Language,
    pub size_bytes: u64,
    pub content_hash: ContentHash,
    /// Where the text ends, when the file was parsed; unknown for a file the parser could not
    /// read.
    pub end: Option<Position>,
}

impl FileNode {
    /// The whole file, or its start when its end is unknown: where a client opens it.
    pub fn location(&self) -> SourceLocation {
        let start = Position::new(0, 0);
        SourceLocation {
            path: self.path.clone(),
            range: Range::new(start, self.end.unwrap_or(start)).unwrap_or(Range::empty(start)),
        }
    }
}

/// A module outside the repository: a package or a runtime built-in, by its specifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalModule {
    pub specifier: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    File(FileNode),
    Symbol(Symbol),
    External(ExternalModule),
}

/// A graph node. Its id is derived from what it is, so it always matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    id: NodeId,
    kind: NodeKind,
}

impl Node {
    pub fn file(file: FileNode) -> Node {
        Node {
            id: NodeId::file(&file.path),
            kind: NodeKind::File(file),
        }
    }

    pub fn symbol(symbol: Symbol) -> Node {
        Node {
            id: NodeId::symbol(symbol.id()),
            kind: NodeKind::Symbol(symbol),
        }
    }

    pub fn external(specifier: String) -> Node {
        Node {
            id: NodeId::external(&specifier),
            kind: NodeKind::External(ExternalModule { specifier }),
        }
    }

    pub fn id(&self) -> &NodeId {
        &self.id
    }

    pub fn kind(&self) -> &NodeKind {
        &self.kind
    }

    pub fn into_kind(self) -> NodeKind {
        self.kind
    }

    /// The contract's `NodeKind` wire value: `file`, `external_module`, or the symbol's kind.
    pub fn kind_name(&self) -> &'static str {
        match &self.kind {
            NodeKind::File(_) => "file",
            NodeKind::Symbol(symbol) => symbol.kind().as_str(),
            NodeKind::External(_) => "external_module",
        }
    }

    /// The file the node is or is declared in; none for an external module.
    pub fn path(&self) -> Option<&RepoPath> {
        match &self.kind {
            NodeKind::File(file) => Some(&file.path),
            NodeKind::Symbol(symbol) => Some(symbol.path()),
            NodeKind::External(_) => None,
        }
    }

    pub fn as_symbol(&self) -> Option<&Symbol> {
        match &self.kind {
            NodeKind::Symbol(symbol) => Some(symbol),
            _ => None,
        }
    }
}

/// Where an edge leads: a node, or nothing, with what the source named and why it could not
/// be resolved (ADR-0004 decision 4).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EdgeTarget {
    Node(NodeId),
    Unresolved {
        specifier: String,
        reason: UnresolvedReason,
    },
}

/// One place in the source file where an edge's relationship occurs, with every analyser's
/// evidence for it there. The contract lists each piece of evidence with its location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub location: SourceLocation,
    /// The relationship is erased at run time here (`import type`).
    pub type_only: bool,
    /// Strongest first; never empty in a graph.
    pub evidence: Vec<Evidence>,
}

/// A directed relationship between two nodes, or from a node to an unresolved target. All
/// relationships of one kind between the same two ends are one edge with one site each, so
/// "who calls `f`" has one answer per caller, and every call is still cited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    id: EdgeId,
    kind: RelationKind,
    source: NodeId,
    target: EdgeTarget,
    sites: Vec<Site>,
}

impl Edge {
    /// Sorts the sites by location, merges the evidence of sites at the same place, and
    /// orders each site's evidence strongest first. The id follows from the kind and the
    /// two ends.
    pub fn new(
        kind: RelationKind,
        source: NodeId,
        target: EdgeTarget,
        mut sites: Vec<Site>,
    ) -> Edge {
        sites.sort_by(|a, b| (&a.location, a.type_only).cmp(&(&b.location, b.type_only)));
        let mut merged: Vec<Site> = Vec::with_capacity(sites.len());
        for site in sites {
            match merged.last_mut() {
                Some(last)
                    if last.location == site.location && last.type_only == site.type_only =>
                {
                    last.evidence.extend(site.evidence);
                }
                _ => merged.push(site),
            }
        }
        for site in &mut merged {
            normalize_evidence(&mut site.evidence);
        }
        Edge {
            id: EdgeId::new(kind, &source, &target),
            kind,
            source,
            target,
            sites: merged,
        }
    }

    pub fn id(&self) -> &EdgeId {
        &self.id
    }

    pub fn kind(&self) -> RelationKind {
        self.kind
    }

    pub fn source(&self) -> &NodeId {
        &self.source
    }

    pub fn target(&self) -> &EdgeTarget {
        &self.target
    }

    /// Sorted by location.
    pub fn sites(&self) -> &[Site] {
        &self.sites
    }

    pub fn is_resolved(&self) -> bool {
        matches!(self.target, EdgeTarget::Node(_))
    }

    /// Every site is type-only, so the dependency disappears at run time.
    pub fn is_type_only(&self) -> bool {
        self.sites.iter().all(|s| s.type_only)
    }

    /// The strongest evidence at any site: how well the edge is established.
    pub fn strongest(&self) -> Option<EvidenceKind> {
        self.sites
            .iter()
            .flat_map(|s| s.evidence.first())
            .map(|e| e.kind)
            .max_by_key(|k| k.precedence())
    }
}

#[cfg(test)]
mod tests {
    use codeatlas_core::{AnalyzerName, Position, Range};

    use super::*;

    fn at(line: u32) -> SourceLocation {
        SourceLocation {
            path: RepoPath::new("a.ts").unwrap(),
            range: Range::empty(Position::new(line, 0)),
        }
    }

    fn evidence(kind: EvidenceKind, analyzer: &str) -> Evidence {
        Evidence::new(kind, &AnalyzerName::new(analyzer).unwrap())
    }

    #[test]
    fn a_file_node_is_located_as_the_whole_file() {
        let file = |end| FileNode {
            path: RepoPath::new("a.ts").unwrap(),
            language: Language::TypeScript,
            size_bytes: 10,
            content_hash: ContentHash::from_bytes([1; 32]),
            end,
        };
        let start = Position::new(0, 0);
        let end = Position::new(12, 3);
        let location = file(Some(end)).location();
        assert_eq!(location.path.as_str(), "a.ts");
        assert_eq!(location.range, Range::new(start, end).unwrap());
        // When the end is unknown, only the start.
        assert_eq!(file(None).location().range, Range::empty(start));
    }

    #[test]
    fn sites_that_only_start_together_stay_apart() {
        let start = Position::new(1, 0);
        let site = |end, type_only| Site {
            location: SourceLocation {
                path: RepoPath::new("a.ts").unwrap(),
                range: Range::new(start, Position::new(1, end)).unwrap(),
            },
            type_only,
            evidence: vec![evidence(EvidenceKind::Semantic, "typescript")],
        };
        let sites = vec![site(5, false), site(9, false), site(9, true)];
        let edge = Edge::new(
            RelationKind::Imports,
            NodeId::file(&RepoPath::new("a.ts").unwrap()),
            EdgeTarget::Node(NodeId::external("react")),
            sites.clone(),
        );
        assert_eq!(edge.sites(), sites);
    }

    #[test]
    fn sites_are_sorted_and_evidence_at_one_place_is_merged() {
        let edge = Edge::new(
            RelationKind::Imports,
            NodeId::file(&RepoPath::new("a.ts").unwrap()),
            EdgeTarget::Node(NodeId::external("react")),
            vec![
                Site {
                    location: at(3),
                    type_only: true,
                    evidence: vec![evidence(EvidenceKind::Syntactic, "tree-sitter")],
                },
                Site {
                    location: at(1),
                    type_only: false,
                    evidence: vec![evidence(EvidenceKind::Syntactic, "tree-sitter")],
                },
                Site {
                    location: at(1),
                    type_only: false,
                    evidence: vec![evidence(EvidenceKind::Semantic, "typescript")],
                },
            ],
        );
        let sites: Vec<(u32, bool, Vec<&str>)> = edge
            .sites()
            .iter()
            .map(|s| {
                (
                    s.location.range.start().line,
                    s.type_only,
                    s.evidence.iter().map(|e| e.kind.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            sites,
            [
                (1, false, vec!["semantic", "syntactic"]),
                (3, true, vec!["syntactic"])
            ]
        );
        assert!(!edge.is_type_only());
        assert_eq!(edge.strongest(), Some(EvidenceKind::Semantic));
        assert_eq!(edge.id().as_str(), "edge:imports:file:a.ts->external:react");
    }
}
