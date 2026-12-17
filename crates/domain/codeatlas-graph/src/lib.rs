//! codeatlas-graph: Domain layer: the repository graph and its invariants (ENG-05). No I/O.
//!
//! A [`Graph`] holds every scanned file, every symbol and every external module as a
//! [`Node`], and every relationship between them as an [`Edge`]. Each edge records where it
//! occurs ([`Site`]) and every analyser's [`codeatlas_core::Evidence`] there, or that its
//! target could not be resolved and why (ADR-0004). [`GraphBuilder`] makes a graph from an
//! analysis; [`Graph::from_parts`] accepts nodes and edges from anywhere else (a storage
//! adapter reloading a snapshot). Both run [`check`], so no graph breaks an [`Invariant`].
//!
//! | Module | Holds |
//! |---|---|
//! | `id` | [`NodeId`] and [`EdgeId`]: stable, readable, at most 512 characters |
//! | `model` | [`Node`], [`Edge`], [`Site`], [`EdgeTarget`] |
//! | `build` | [`GraphBuilder`]: nodes, `contains` edges, merging relationships into edges |
//! | `check` | The invariants and [`check`] |
//! | `graph` | [`Graph`] and [`GraphStats`] |
//!
//! Bounded traversal and symbol search live in [`query`] (LOC-02). Allowed workspace
//! dependencies are listed in crates/README.md (ADR-0010).

mod build;
mod check;
mod graph;
mod id;
mod model;
pub mod query;

pub use build::{DropReason, Dropped, GraphBuild, GraphBuilder};
pub use check::{Invariant, Violation, check};
pub use graph::{Graph, GraphStats};
pub use id::{EdgeId, NodeId};
pub use model::{Edge, EdgeTarget, ExternalModule, FileNode, Node, NodeKind, Site};
pub use query::{
    DEFAULT_QUERY_DEPTH, DEFAULT_QUERY_LIMIT, GraphQueryError, MAX_QUERY_DEPTH, MAX_QUERY_LIMIT,
    QueryKind, QuerySelection, QuerySpec, QueryValidationError,
};
