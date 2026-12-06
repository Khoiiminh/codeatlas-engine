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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use codeatlas_application::{FileNode, Site};
    use codeatlas_core::{
        AnalyzerName, ContentHash, Declaration, DeclaredSymbol, DiagnosticCode, EvidenceKind as E,
        Position as P, RelationKind as R, RepoPath, SymbolKind as S, build_symbols,
    };
    use serde_json::{Value, json};

    use super::*;

    fn wire<T: serde::Serialize>(value: T) -> Value {
        serde_json::to_value(value).unwrap()
    }

    // Every value, written out: a wrong one is still valid contract data, so only these tables
    // and the golden comparison in tests/fixtures can notice it.

    #[test]
    fn every_kind_of_node_keeps_its_meaning() {
        let kinds = [
            (S::Namespace, "namespace"),
            (S::Class, "class"),
            (S::Interface, "interface"),
            (S::TypeAlias, "type_alias"),
            (S::Enum, "enum"),
            (S::Function, "function"),
            (S::Method, "method"),
            (S::Property, "property"),
            (S::Variable, "variable"),
        ];
        assert_eq!(kinds.map(|(kind, _)| kind), S::ALL);
        for (kind, name) in kinds {
            assert_eq!(wire(symbol_kind(kind)), name);
        }
        let languages = [
            (CoreLanguage::TypeScript, "typescript"),
            (CoreLanguage::Tsx, "tsx"),
            (CoreLanguage::JavaScript, "javascript"),
            (CoreLanguage::Jsx, "jsx"),
        ];
        for (core, name) in languages {
            assert_eq!(wire(language(core)), name);
        }
    }

    #[test]
    fn every_kind_of_edge_evidence_and_reason_keeps_its_meaning() {
        let edges = [
            (R::Contains, "contains"),
            (R::Imports, "imports"),
            (R::Exports, "exports"),
            (R::Calls, "calls"),
            (R::References, "references"),
            (R::Extends, "extends"),
            (R::Implements, "implements"),
        ];
        assert_eq!(edges.map(|(kind, _)| kind), R::ALL);
        for (kind, name) in edges {
            assert_eq!(wire(edge_kind(kind)), name);
        }
        let evidence = [
            (E::Semantic, "semantic"),
            (E::Syntactic, "syntactic"),
            (E::Inferred, "inferred"),
        ];
        assert_eq!(evidence.map(|(kind, _)| kind), E::ALL);
        for (kind, name) in evidence {
            assert_eq!(wire(evidence_kind(kind)), name);
        }
        let reasons = [
            (CoreReason::NotFound, "not_found"),
            (CoreReason::Ambiguous, "ambiguous"),
            (CoreReason::Dynamic, "dynamic"),
            (CoreReason::Unsupported, "unsupported"),
        ];
        assert_eq!(reasons.map(|(reason, _)| reason), CoreReason::ALL);
        for (reason, name) in reasons {
            assert_eq!(wire(unresolved_reason(reason)), name);
        }
    }

    fn path() -> RepoPath {
        RepoPath::new("src/app/room.tsx").unwrap()
    }

    fn range(from: (u32, u32), to: (u32, u32)) -> CoreRange {
        CoreRange::new(P::new(from.0, from.1), P::new(to.0, to.1)).unwrap()
    }

    fn at(line: u32) -> CoreLocation {
        CoreLocation {
            path: path(),
            range: range((line, 4), (line, 9)),
        }
    }

    fn site(line: u32, type_only: bool, evidence: &[(E, &str)]) -> Site {
        Site {
            location: at(line),
            type_only,
            evidence: evidence
                .iter()
                .map(|(kind, analyzer)| {
                    codeatlas_core::Evidence::new(*kind, &AnalyzerName::new(analyzer).unwrap())
                })
                .collect(),
        }
    }

    /// `room.tsx` contains the exported class `Room` with the member `open`, and imports `react`.
    fn room() -> Graph {
        let declared = |name: &str, kind, from, to| DeclaredSymbol {
            qualified_name: name.split('.').map(str::to_string).collect(),
            declaration: Declaration {
                range: range((from, 0), (to, 1)),
                name_range: range((from, 13), (from, 17)),
                kind,
            },
            exported: name == "Room",
        };
        let symbols = build_symbols(
            &path(),
            vec![
                declared("Room", S::Class, 1, 9),
                declared("Room.open", S::Method, 3, 5),
            ],
            &BTreeSet::new(),
        );
        let file = FileNode {
            path: path(),
            language: CoreLanguage::Tsx,
            size_bytes: 120,
            content_hash: ContentHash::from_bytes([0xab; 32]),
            end: Some(P::new(10, 0)),
        };
        let (file_id, external) = (NodeId::file(&path()), NodeId::external("react"));
        let ids: Vec<NodeId> = symbols.iter().map(|s| NodeId::symbol(s.id())).collect();
        let syntactic = [(E::Syntactic, "tree-sitter")];
        let contains = |from: &NodeId, to: &NodeId, line| {
            GraphEdge::new(
                R::Contains,
                from.clone(),
                EdgeTarget::Node(to.clone()),
                vec![site(line, false, &syntactic)],
            )
        };
        let edges = vec![
            contains(&file_id, &ids[0], 1),
            contains(&ids[0], &ids[1], 3),
            GraphEdge::new(
                R::Imports,
                file_id.clone(),
                EdgeTarget::Node(external),
                vec![site(0, false, &syntactic)],
            ),
        ];
        let mut nodes = vec![GraphNode::file(file), GraphNode::external("react".into())];
        nodes.extend(symbols.into_iter().map(GraphNode::symbol));
        Graph::from_parts(nodes, edges).unwrap()
    }

    #[test]
    fn nodes_carry_exactly_their_own_fields() {
        let (nodes, edges) = graph(&room());
        let span = |from: [u32; 2], to: [u32; 2]| {
            json!({ "path": "src/app/room.tsx", "range": {
                "start": { "line": from[0], "character": from[1] },
                "end": { "line": to[0], "character": to[1] }
            } })
        };
        assert_eq!(
            wire(&nodes),
            json!([
                { "id": "external:react", "kind": "external_module", "name": "react" },
                {
                    "id": "file:src/app/room.tsx",
                    "kind": "file",
                    "name": "room.tsx",
                    "language": "tsx",
                    "location": span([0, 0], [10, 0]),
                    "contentHash": "ab".repeat(32)
                },
                {
                    "id": "symbol:src/app/room.tsx#Room",
                    "kind": "class",
                    "name": "Room",
                    "qualifiedName": "Room",
                    "language": "tsx",
                    "location": span([1, 0], [9, 1]),
                    "exported": true
                },
                {
                    "id": "symbol:src/app/room.tsx#Room.open",
                    "kind": "method",
                    "name": "open",
                    "qualifiedName": "Room.open",
                    "language": "tsx",
                    "location": span([3, 0], [5, 1]),
                    "exported": false
                }
            ])
        );
        let ids: Vec<&str> = edges.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "edge:contains:file:src/app/room.tsx->symbol:src/app/room.tsx#Room",
                "edge:contains:symbol:src/app/room.tsx#Room->symbol:src/app/room.tsx#Room.open",
                "edge:imports:file:src/app/room.tsx->external:react",
            ]
        );
    }

    #[test]
    fn each_site_gives_one_evidence_per_analyser_with_its_own_detail() {
        let source = NodeId::file(&path());
        let both = [(E::Syntactic, "tree-sitter"), (E::Semantic, "typescript")];
        let imports = edge(&GraphEdge::new(
            R::Imports,
            source.clone(),
            EdgeTarget::Node(NodeId::external("react")),
            vec![
                site(8, true, &[(E::Inferred, "tree-sitter")]),
                site(6, false, &[(E::Inferred, "tree-sitter")]),
                site(4, true, &both),
                site(2, false, &both),
            ],
        ));
        assert_eq!(wire(imports.resolution), "resolved");
        assert_eq!(imports.source, "file:src/app/room.tsx");
        assert_eq!(imports.target.as_deref(), Some("external:react"));
        assert_eq!(imports.unresolved, None);
        let found: Vec<(Value, &str, u32, Option<&str>)> = imports
            .evidence
            .iter()
            .map(|e| {
                assert_eq!(e.location, location(&at(e.location.range.start.line)));
                let line = e.location.range.start.line;
                (wire(e.kind), e.analyzer.as_str(), line, e.detail.as_deref())
            })
            .collect();
        let type_only = "Type-only: erased at run time.";
        let inferred = "Target inferred from the specifier and the scanned files, without the project configuration.";
        assert_eq!(
            found,
            [
                (json!("semantic"), "typescript", 2, None),
                (json!("syntactic"), "tree-sitter", 2, None),
                (json!("semantic"), "typescript", 4, Some(type_only)),
                (json!("syntactic"), "tree-sitter", 4, Some(type_only)),
                (json!("inferred"), "tree-sitter", 6, Some(inferred)),
                (
                    json!("inferred"),
                    "tree-sitter",
                    8,
                    Some(format!("{type_only} {inferred}").as_str())
                ),
            ]
        );

        let unresolved = edge(&GraphEdge::new(
            R::Calls,
            source,
            EdgeTarget::Unresolved {
                specifier: "both".into(),
                reason: CoreReason::Ambiguous,
            },
            vec![site(1, false, &[(E::Semantic, "typescript")])],
        ));
        assert_eq!(wire(unresolved.resolution), "unresolved");
        assert_eq!(unresolved.target, None);
        assert_eq!(
            wire(unresolved.unresolved),
            json!({ "specifier": "both", "reason": "ambiguous" })
        );
    }

    #[test]
    fn diagnostics_keep_their_severity_code_message_and_place() {
        for (severity, name) in [
            (Severity::Error, "error"),
            (Severity::Warning, "warning"),
            (Severity::Info, "info"),
        ] {
            let mapped = diagnostic(&CoreDiagnostic {
                severity,
                code: DiagnosticCode::PARSE_FAILED,
                message: "It failed.".into(),
                location: Some(at(7)),
            });
            assert_eq!(
                wire(mapped),
                json!({
                    "severity": name,
                    "code": "CA1002",
                    "message": "It failed.",
                    "location": { "path": "src/app/room.tsx", "range": {
                        "start": { "line": 7, "character": 4 },
                        "end": { "line": 7, "character": 9 }
                    } }
                })
            );
        }
        let nowhere = diagnostic(&CoreDiagnostic {
            severity: Severity::Info,
            code: DiagnosticCode::SEMANTICS_UNAVAILABLE,
            message: "x".into(),
            location: None,
        });
        assert_eq!(nowhere.location, None);
    }
}
