//! Node and edge identifiers.

use std::borrow::Borrow;
use std::fmt;

use codeatlas_core::{Endpoint, RelationKind, RepoPath, SymbolId, bounded_id};

use crate::model::EdgeTarget;

/// A node id: `file:<path>`, `symbol:<path>#<qualifiedName>` or `external:<specifier>`, as
/// in the contract examples and the FND-04 golden files, at most 512 characters
/// (`codeatlas_core::Endpoint::id`). Identical source gives identical ids on every run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(String);

impl NodeId {
    pub fn of(endpoint: &Endpoint) -> NodeId {
        NodeId(endpoint.id())
    }

    pub fn file(path: &RepoPath) -> NodeId {
        NodeId::of(&Endpoint::File(path.clone()))
    }

    pub fn symbol(id: &SymbolId) -> NodeId {
        NodeId(id.as_str().to_string())
    }

    pub fn external(specifier: &str) -> NodeId {
        NodeId::of(&Endpoint::External(specifier.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for NodeId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An edge id: `edge:<kind>:<source>-><target>`, where the target is a node id, or
/// `?<reason>:<specifier>` for an unresolved edge. `%` and `>` inside the source and the target
/// are written `%25` and `%3E`, so the only `>` is the one in `->` and two different edges
/// never share an id; ids longer than 512 characters end in a hash of the full id
/// (`codeatlas_core::bounded_id`). An edge's id depends only on its kind and its two ends, so
/// it stays the same while the code between them changes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EdgeId(String);

impl EdgeId {
    pub fn new(kind: RelationKind, source: &NodeId, target: &EdgeTarget) -> EdgeId {
        let mut id = String::with_capacity(source.as_str().len() + 48);
        id.push_str("edge:");
        id.push_str(kind.as_str());
        id.push(':');
        escape_into(&mut id, source.as_str());
        id.push_str("->");
        match target {
            EdgeTarget::Node(node) => escape_into(&mut id, node.as_str()),
            EdgeTarget::Unresolved { specifier, reason } => {
                id.push('?');
                id.push_str(reason.as_str());
                id.push(':');
                escape_into(&mut id, specifier);
            }
        }
        EdgeId(bounded_id(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for EdgeId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EdgeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn escape_into(out: &mut String, text: &str) {
    if !text.contains(['%', '>']) {
        out.push_str(text);
        return;
    }
    for c in text.chars() {
        match c {
            '%' => out.push_str("%25"),
            '>' => out.push_str("%3E"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use codeatlas_core::UnresolvedReason;

    use super::*;

    fn file(p: &str) -> NodeId {
        NodeId::file(&RepoPath::new(p).unwrap())
    }

    #[test]
    fn ids_read_like_the_contract_examples() {
        let id = EdgeId::new(
            RelationKind::Calls,
            &NodeId::symbol(&SymbolId::new(
                &RepoPath::new("src/app.ts").unwrap(),
                "start",
            )),
            &EdgeTarget::Node(NodeId::external("react")),
        );
        assert_eq!(
            id.as_str(),
            "edge:calls:symbol:src/app.ts#start->external:react"
        );
        let unresolved = EdgeId::new(
            RelationKind::Imports,
            &file("src/app.ts"),
            &EdgeTarget::Unresolved {
                specifier: "./missing".into(),
                reason: UnresolvedReason::NotFound,
            },
        );
        assert_eq!(
            unresolved.as_str(),
            "edge:imports:file:src/app.ts->?not_found:./missing"
        );
    }

    #[test]
    fn a_separator_inside_a_path_cannot_make_two_edges_share_an_id() {
        // Without escaping both would be `edge:imports:file:a->file:b->file:c`.
        let one = EdgeId::new(
            RelationKind::Imports,
            &file("a->file:b"),
            &EdgeTarget::Node(file("c")),
        );
        let two = EdgeId::new(
            RelationKind::Imports,
            &file("a"),
            &EdgeTarget::Node(file("b->file:c")),
        );
        assert_ne!(one, two);
        assert_eq!(one.as_str(), "edge:imports:file:a-%3Efile:b->file:c");
        assert_eq!(
            EdgeId::new(
                RelationKind::Imports,
                &file("100%.ts"),
                &EdgeTarget::Node(file("b")),
            )
            .as_str(),
            "edge:imports:file:100%25.ts->file:b"
        );
    }

    #[test]
    fn long_ids_are_bounded_and_stay_distinct() {
        // The two ids differ only in their last character, beyond the 512 kept.
        let long = |end: &str| file(&format!("{}{end}", "a/".repeat(200)));
        let a = EdgeId::new(
            RelationKind::Imports,
            &long("x.ts"),
            &EdgeTarget::Node(long("x.ts")),
        );
        let b = EdgeId::new(
            RelationKind::Imports,
            &long("x.ts"),
            &EdgeTarget::Node(long("y.ts")),
        );
        assert_eq!(a.as_str().chars().count(), 512);
        assert_eq!(a.as_str()[..495], b.as_str()[..495]);
        assert_ne!(a, b);
    }
}
