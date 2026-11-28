//! Domain graph to contract wire types (ENG-05).
//!
//! - **Nodes.** A file is located as a whole and carries its language and content hash; a
//!   symbol has its name, qualified name, kind, file language, primary declaration and export
//!   flag; an external module is named by its specifier.
//! - **Edges.** The contract lists evidence with its location, so each site of an edge gives
//!   one wire `Evidence` per analyser, in site order and strongest first. `detail` says what
//!   the kind alone does not: that a site is type-only, or that a target was inferred without
//!   the project's configuration.
//!
//! Every graph satisfies the invariants of `codeatlas-graph`, so every mapped edge has at
//! least one piece of evidence, a target exactly when it is resolved, and ids within the
//! contract's 512 characters.

use codeatlas_application::{
    Edge as GraphEdge, EdgeTarget, Graph, Node as GraphNode, NodeId, NodeKind as GraphNodeKind,
};
use codeatlas_core::{
    Diagnostic as CoreDiagnostic, EvidenceKind as CoreEvidenceKind, Language as CoreLanguage,
    Range as CoreRange, RelationKind, Severity, SourceLocation as CoreLocation, SymbolKind,
    UnresolvedReason as CoreReason,
};

use crate::analysis::{
    Diagnostic, DiagnosticSeverity, Edge, EdgeKind, Evidence, EvidenceKind, Language, Node,
    NodeKind, Position, Range, SourceLocation, UnresolvedReason, UnresolvedTarget,
};

/// The detail of evidence at a type-only site.
pub const TYPE_ONLY_DETAIL: &str = "Type-only: erased at run time.";
/// The detail of inferred evidence.
pub const INFERRED_DETAIL: &str =
    "Target inferred from the specifier and the scanned files, without the project configuration.";

/// The graph's nodes and edges as wire types, in the graph's (id) order.
pub fn graph(graph: &Graph) -> (Vec<Node>, Vec<Edge>) {
    let nodes = graph.nodes().iter().map(|n| node(graph, n)).collect();
    let edges = graph.edges().iter().map(edge).collect();
    (nodes, edges)
}

pub fn node(graph: &Graph, node: &GraphNode) -> Node {
    let id = node.id().to_string();
    match node.kind() {
        GraphNodeKind::File(file) => Node {
            id,
            kind: NodeKind::File,
            name: file.path.file_name().to_string(),
            qualified_name: None,
            language: Some(language(file.language)),
            location: Some(location(&file.location())),
            exported: None,
            content_hash: Some(file.content_hash.to_hex()),
        },
        GraphNodeKind::Symbol(symbol) => {
            let file_language = graph
                .node(NodeId::file(symbol.path()).as_str())
                .and_then(|n| match n.kind() {
                    GraphNodeKind::File(f) => Some(language(f.language)),
                    _ => None,
                });
            Node {
                id,
                kind: symbol_kind(symbol.kind()),
                name: symbol.name().to_string(),
                qualified_name: Some(symbol.qualified_name().to_string()),
                language: file_language,
                location: Some(location(&symbol.location())),
                exported: Some(symbol.exported()),
                content_hash: None,
            }
        }
        GraphNodeKind::External(external) => Node {
            id,
            kind: NodeKind::ExternalModule,
            name: external.specifier.clone(),
            qualified_name: None,
            language: None,
            location: None,
            exported: None,
            content_hash: None,
        },
    }
}

pub fn edge(edge: &GraphEdge) -> Edge {
    let evidence = edge
        .sites()
        .iter()
        .flat_map(|site| {
            site.evidence.iter().map(move |e| {
                let mut detail = Vec::new();
                if site.type_only {
                    detail.push(TYPE_ONLY_DETAIL);
                }
                if e.kind == CoreEvidenceKind::Inferred {
                    detail.push(INFERRED_DETAIL);
                }
                Evidence {
                    kind: evidence_kind(e.kind),
                    analyzer: e.analyzer.to_string(),
                    location: location(&site.location),
                    detail: (!detail.is_empty()).then(|| detail.join(" ")),
                }
            })
        })
        .collect();
    let id = edge.id().to_string();
    let kind = edge_kind(edge.kind());
    let source = edge.source().to_string();
    match edge.target() {
        EdgeTarget::Node(target) => Edge::resolved(id, kind, source, target.to_string(), evidence),
        EdgeTarget::Unresolved { specifier, reason } => Edge::unresolved(
            id,
            kind,
            source,
            UnresolvedTarget {
                specifier: specifier.clone(),
                reason: unresolved_reason(*reason),
            },
            evidence,
        ),
    }
}

pub fn diagnostic(diagnostic: &CoreDiagnostic) -> Diagnostic {
    Diagnostic {
        severity: match diagnostic.severity {
            Severity::Error => DiagnosticSeverity::Error,
            Severity::Warning => DiagnosticSeverity::Warning,
            Severity::Info => DiagnosticSeverity::Info,
        },
        code: diagnostic.code.to_string(),
        message: diagnostic.message.clone(),
        location: diagnostic.location.as_ref().map(location),
    }
}

pub fn location(location: &CoreLocation) -> SourceLocation {
    SourceLocation {
        path: location.path.to_string(),
        range: range(location.range),
    }
}

fn range(range: CoreRange) -> Range {
    let position = |p: codeatlas_core::Position| Position {
        line: p.line,
        character: p.character,
    };
    Range {
        start: position(range.start()),
        end: position(range.end()),
    }
}

fn language(language: CoreLanguage) -> Language {
    match language {
        CoreLanguage::TypeScript => Language::Typescript,
        CoreLanguage::Tsx => Language::Tsx,
        CoreLanguage::JavaScript => Language::Javascript,
        CoreLanguage::Jsx => Language::Jsx,
    }
}

fn symbol_kind(kind: SymbolKind) -> NodeKind {
    match kind {
        SymbolKind::Namespace => NodeKind::Namespace,
        SymbolKind::Class => NodeKind::Class,
        SymbolKind::Interface => NodeKind::Interface,
        SymbolKind::TypeAlias => NodeKind::TypeAlias,
        SymbolKind::Enum => NodeKind::Enum,
        SymbolKind::Function => NodeKind::Function,
        SymbolKind::Method => NodeKind::Method,
        SymbolKind::Property => NodeKind::Property,
        SymbolKind::Variable => NodeKind::Variable,
    }
}

fn edge_kind(kind: RelationKind) -> EdgeKind {
    match kind {
        RelationKind::Contains => EdgeKind::Contains,
        RelationKind::Imports => EdgeKind::Imports,
        RelationKind::Exports => EdgeKind::Exports,
        RelationKind::Calls => EdgeKind::Calls,
        RelationKind::References => EdgeKind::References,
        RelationKind::Extends => EdgeKind::Extends,
        RelationKind::Implements => EdgeKind::Implements,
    }
}

fn evidence_kind(kind: CoreEvidenceKind) -> EvidenceKind {
    match kind {
        CoreEvidenceKind::Semantic => EvidenceKind::Semantic,
        CoreEvidenceKind::Syntactic => EvidenceKind::Syntactic,
        CoreEvidenceKind::Inferred => EvidenceKind::Inferred,
    }
}

fn unresolved_reason(reason: CoreReason) -> UnresolvedReason {
    match reason {
        CoreReason::NotFound => UnresolvedReason::NotFound,
        CoreReason::Ambiguous => UnresolvedReason::Ambiguous,
        CoreReason::Dynamic => UnresolvedReason::Dynamic,
        CoreReason::Unsupported => UnresolvedReason::Unsupported,
    }
}
