//! Application-owned storage values. No database, wire types or serialization dependencies.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: String,
    pub range: Range,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub name: String,
    pub remote_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub commit: Option<String>,
    pub content_fingerprint: String,
    pub dirty: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub nodes: u64,
    pub edges: u64,
    pub unresolved_edges: u64,
    pub diagnostics: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub snapshot_id: String,
    pub repository: Repository,
    pub source: Source,
    pub contract_version: String,
    pub engine_version: String,
    pub config_fingerprint: String,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub status: String,
    pub stats: Stats,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotNode {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub qualified_name: Option<String>,
    pub language: Option<String>,
    pub location: Option<Location>,
    pub exported: Option<bool>,
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEvidence {
    pub kind: String,
    pub analyzer: String,
    pub location: Location,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved {
    pub specifier: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEdge {
    pub id: String,
    pub kind: String,
    pub source: String,
    pub target: Option<String>,
    pub resolution: String,
    pub unresolved: Option<Unresolved>,
    pub evidence: Vec<SnapshotEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDiagnostic {
    pub severity: String,
    pub code: String,
    pub message: String,
    pub location: Option<Location>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub info: SnapshotInfo,
    pub nodes: Vec<SnapshotNode>,
    pub edges: Vec<SnapshotEdge>,
    pub diagnostics: Vec<SnapshotDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQuery {
    pub kind: String,
    pub text: Option<String>,
    pub node_id: Option<String>,
    pub edge_kinds: Option<Vec<String>>,
    pub depth: Option<u8>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQueryResult {
    pub nodes: Vec<SnapshotNode>,
    pub edges: Vec<SnapshotEdge>,
    pub truncated: bool,
}
