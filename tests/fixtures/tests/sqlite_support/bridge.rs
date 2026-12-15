//! Test-tooling-only contract conversion; no production adapter dependency.
use codeatlas_application::storage as app;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Position {
    pub line: u32,
    pub character: u32,
}

impl From<app::Position> for Position {
    fn from(v: app::Position) -> Self {
        Self {
            line: v.line,
            character: v.character,
        }
    }
}

impl From<Position> for app::Position {
    fn from(v: Position) -> Self {
        Self {
            line: v.line,
            character: v.character,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Range {
    pub start: Position,
    pub end: Position,
}

impl From<app::Range> for Range {
    fn from(v: app::Range) -> Self {
        Self {
            start: v.start.into(),
            end: v.end.into(),
        }
    }
}

impl From<Range> for app::Range {
    fn from(v: Range) -> Self {
        Self {
            start: v.start.into(),
            end: v.end.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Location {
    pub path: String,
    pub range: Range,
}

impl From<app::Location> for Location {
    fn from(v: app::Location) -> Self {
        Self {
            path: v.path,
            range: v.range.into(),
        }
    }
}

impl From<Location> for app::Location {
    fn from(v: Location) -> Self {
        Self {
            path: v.path,
            range: v.range.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Repository {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
}

impl From<app::Repository> for Repository {
    fn from(v: app::Repository) -> Self {
        Self {
            name: v.name,
            remote_url: v.remote_url,
        }
    }
}

impl From<Repository> for app::Repository {
    fn from(v: Repository) -> Self {
        Self {
            name: v.name,
            remote_url: v.remote_url,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Source {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub content_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty: Option<bool>,
}

impl From<app::Source> for Source {
    fn from(v: app::Source) -> Self {
        Self {
            commit: v.commit,
            content_fingerprint: v.content_fingerprint,
            dirty: v.dirty,
        }
    }
}

impl From<Source> for app::Source {
    fn from(v: Source) -> Self {
        Self {
            commit: v.commit,
            content_fingerprint: v.content_fingerprint,
            dirty: v.dirty,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Stats {
    pub files: u64,
    pub nodes: u64,
    pub edges: u64,
    pub unresolved_edges: u64,
    pub diagnostics: u64,
}

impl From<app::Stats> for Stats {
    fn from(v: app::Stats) -> Self {
        Self {
            files: v.files,
            nodes: v.nodes,
            edges: v.edges,
            unresolved_edges: v.unresolved_edges,
            diagnostics: v.diagnostics,
        }
    }
}

impl From<Stats> for app::Stats {
    fn from(v: Stats) -> Self {
        Self {
            files: v.files,
            nodes: v.nodes,
            edges: v.edges,
            unresolved_edges: v.unresolved_edges,
            diagnostics: v.diagnostics,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotInfo {
    pub snapshot_id: String,
    pub repository: Repository,
    pub source: Source,
    pub contract_version: String,
    pub engine_version: String,
    pub config_fingerprint: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub status: String,
    pub stats: Stats,
}

impl From<app::SnapshotInfo> for SnapshotInfo {
    fn from(v: app::SnapshotInfo) -> Self {
        Self {
            snapshot_id: v.snapshot_id,
            repository: v.repository.into(),
            source: v.source.into(),
            contract_version: v.contract_version,
            engine_version: v.engine_version,
            config_fingerprint: v.config_fingerprint,
            created_at: v.created_at,
            completed_at: v.completed_at,
            status: v.status,
            stats: v.stats.into(),
        }
    }
}

impl From<SnapshotInfo> for app::SnapshotInfo {
    fn from(v: SnapshotInfo) -> Self {
        Self {
            snapshot_id: v.snapshot_id,
            repository: v.repository.into(),
            source: v.source.into(),
            contract_version: v.contract_version,
            engine_version: v.engine_version,
            config_fingerprint: v.config_fingerprint,
            created_at: v.created_at,
            completed_at: v.completed_at,
            status: v.status,
            stats: v.stats.into(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotNode {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualified_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

impl From<app::SnapshotNode> for SnapshotNode {
    fn from(v: app::SnapshotNode) -> Self {
        Self {
            id: v.id,
            kind: v.kind,
            name: v.name,
            qualified_name: v.qualified_name,
            language: v.language,
            location: v.location.map(Into::into),
            exported: v.exported,
            content_hash: v.content_hash,
        }
    }
}

impl From<SnapshotNode> for app::SnapshotNode {
    fn from(v: SnapshotNode) -> Self {
        Self {
            id: v.id,
            kind: v.kind,
            name: v.name,
            qualified_name: v.qualified_name,
            language: v.language,
            location: v.location.map(Into::into),
            exported: v.exported,
            content_hash: v.content_hash,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotEvidence {
    pub kind: String,
    pub analyzer: String,
    pub location: Location,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl From<app::SnapshotEvidence> for SnapshotEvidence {
    fn from(v: app::SnapshotEvidence) -> Self {
        Self {
            kind: v.kind,
            analyzer: v.analyzer,
            location: v.location.into(),
            detail: v.detail,
        }
    }
}

impl From<SnapshotEvidence> for app::SnapshotEvidence {
    fn from(v: SnapshotEvidence) -> Self {
        Self {
            kind: v.kind,
            analyzer: v.analyzer,
            location: v.location.into(),
            detail: v.detail,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Unresolved {
    pub specifier: String,
    pub reason: String,
}

impl From<app::Unresolved> for Unresolved {
    fn from(v: app::Unresolved) -> Self {
        Self {
            specifier: v.specifier,
            reason: v.reason,
        }
    }
}

impl From<Unresolved> for app::Unresolved {
    fn from(v: Unresolved) -> Self {
        Self {
            specifier: v.specifier,
            reason: v.reason,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotEdge {
    pub id: String,
    pub kind: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub resolution: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<Unresolved>,
    pub evidence: Vec<SnapshotEvidence>,
}

impl From<app::SnapshotEdge> for SnapshotEdge {
    fn from(v: app::SnapshotEdge) -> Self {
        Self {
            id: v.id,
            kind: v.kind,
            source: v.source,
            target: v.target,
            resolution: v.resolution,
            unresolved: v.unresolved.map(Into::into),
            evidence: v.evidence.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<SnapshotEdge> for app::SnapshotEdge {
    fn from(v: SnapshotEdge) -> Self {
        Self {
            id: v.id,
            kind: v.kind,
            source: v.source,
            target: v.target,
            resolution: v.resolution,
            unresolved: v.unresolved.map(Into::into),
            evidence: v.evidence.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapshotDiagnostic {
    pub severity: String,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
}

impl From<app::SnapshotDiagnostic> for SnapshotDiagnostic {
    fn from(v: app::SnapshotDiagnostic) -> Self {
        Self {
            severity: v.severity,
            code: v.code,
            message: v.message,
            location: v.location.map(Into::into),
        }
    }
}

impl From<SnapshotDiagnostic> for app::SnapshotDiagnostic {
    fn from(v: SnapshotDiagnostic) -> Self {
        Self {
            severity: v.severity,
            code: v.code,
            message: v.message,
            location: v.location.map(Into::into),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub info: SnapshotInfo,
    pub nodes: Vec<SnapshotNode>,
    pub edges: Vec<SnapshotEdge>,
    pub diagnostics: Vec<SnapshotDiagnostic>,
}

impl From<app::Snapshot> for Snapshot {
    fn from(v: app::Snapshot) -> Self {
        Self {
            info: v.info.into(),
            nodes: v.nodes.into_iter().map(Into::into).collect(),
            edges: v.edges.into_iter().map(Into::into).collect(),
            diagnostics: v.diagnostics.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<Snapshot> for app::Snapshot {
    fn from(v: Snapshot) -> Self {
        Self {
            info: v.info.into(),
            nodes: v.nodes.into_iter().map(Into::into).collect(),
            edges: v.edges.into_iter().map(Into::into).collect(),
            diagnostics: v.diagnostics.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GraphQuery {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_kinds: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl From<app::GraphQuery> for GraphQuery {
    fn from(v: app::GraphQuery) -> Self {
        Self {
            kind: v.kind,
            text: v.text,
            node_id: v.node_id,
            edge_kinds: v.edge_kinds,
            depth: v.depth,
            limit: v.limit,
        }
    }
}

impl From<GraphQuery> for app::GraphQuery {
    fn from(v: GraphQuery) -> Self {
        Self {
            kind: v.kind,
            text: v.text,
            node_id: v.node_id,
            edge_kinds: v.edge_kinds,
            depth: v.depth,
            limit: v.limit,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GraphQueryResult {
    pub nodes: Vec<SnapshotNode>,
    pub edges: Vec<SnapshotEdge>,
    pub truncated: bool,
}

impl From<app::GraphQueryResult> for GraphQueryResult {
    fn from(v: app::GraphQueryResult) -> Self {
        Self {
            nodes: v.nodes.into_iter().map(Into::into).collect(),
            edges: v.edges.into_iter().map(Into::into).collect(),
            truncated: v.truncated,
        }
    }
}

impl From<GraphQueryResult> for app::GraphQueryResult {
    fn from(v: GraphQueryResult) -> Self {
        Self {
            nodes: v.nodes.into_iter().map(Into::into).collect(),
            edges: v.edges.into_iter().map(Into::into).collect(),
            truncated: v.truncated,
        }
    }
}
