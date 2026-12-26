//! codeatlas-application: Application layer: use cases and port traits.
//!
//! Adapters may depend only on this crate and `codeatlas-core` (ADR-0010), so the graph types
//! that use cases return are re-exported here from `codeatlas-graph`.
//!
//! Allowed workspace dependencies are listed in crates/README.md (ADR-0010).

pub mod analyze;
pub mod graph;
pub mod parse;
pub mod publish;
pub mod query;
pub mod run;
pub mod scan;
pub mod semantic;
pub mod storage;

pub use analyze::{Analysis, AnalyzeError, AnalyzeOptions, AnalyzeRepository};
pub use codeatlas_graph::query::query as query_graph;
pub use codeatlas_graph::{
    DEFAULT_QUERY_DEPTH, DEFAULT_QUERY_LIMIT, GraphQueryError, MAX_QUERY_DEPTH, MAX_QUERY_LIMIT,
    QueryKind, QuerySelection, QuerySpec, QueryValidationError,
};
pub use codeatlas_graph::{
    DropReason, Dropped, Edge, EdgeId, EdgeTarget, ExternalModule, FileNode, Graph, GraphStats,
    Invariant, Node, NodeId, NodeKind, Site, Violation,
};
pub use graph::{BuildError, BuildGraph, EvidenceSummary, GraphReport};
pub use parse::{
    DEFAULT_MAX_PROBLEMS_PER_FILE, DEFAULT_MAX_SYMBOLS_PER_FILE, DEFAULT_PARSE_TIMEOUT,
    LanguageParser, ParseError, ParseFailure, ParseFailureReason, ParseInput, ParseLimits,
    ParseReport, ParseSources, ReadError, SourceReader,
};
pub use query::{QueryGraph, QueryGraphError, QueryGraphRequest, QueryGraphResponse};
pub use run::{
    CancelFlag, CancellationToken, Cancelled, NeverCancelled, NoProgress, Phase, Progress,
    ProgressReporter, RunContext,
};
pub use scan::{
    DEFAULT_MAX_FILE_BYTES, ScanError, ScanOptions, ScanRepository, ScanRequest, SourceScanner,
};
pub use semantic::{
    ProjectProblem, ResolveSemantics, ResolvedFile, SemanticError, SemanticFailure,
    SemanticFailureReason, SemanticOutput, SemanticReport, SemanticResolver,
};
