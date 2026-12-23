//! Application publication result to the existing canonical AnalysisResult.
use crate::analysis as wire;
use codeatlas_application::publish::PublishedAnalysis;
use codeatlas_application::storage as app;

pub fn result(value: &PublishedAnalysis) -> wire::AnalysisResult {
    let info = &value.info;
    wire::AnalysisResult {
        snapshot: wire::SnapshotInfo {
            snapshot_id: info.snapshot_id.clone(),
            repository: wire::RepositoryIdentity {
                name: info.repository.name.clone(),
                remote_url: info.repository.remote_url.clone(),
            },
            source: wire::SourceFingerprint {
                commit: info.source.commit.clone(),
                content_fingerprint: info.source.content_fingerprint.clone(),
                dirty: info.source.dirty,
            },
            contract_version: info.contract_version.clone(),
            engine_version: info.engine_version.clone(),
            config_fingerprint: info.config_fingerprint.clone(),
            created_at: info.created_at.clone(),
            completed_at: info.completed_at.clone(),
            status: wire::SnapshotStatus::Complete,
            stats: wire::SnapshotStats {
                files: info.stats.files,
                nodes: info.stats.nodes,
                edges: info.stats.edges,
                unresolved_edges: info.stats.unresolved_edges,
                diagnostics: info.stats.diagnostics,
            },
        },
        diagnostics: value
            .diagnostics
            .iter()
            .take(1000)
            .map(diagnostic)
            .collect(),
        diagnostics_truncated: value.diagnostics.len() > 1000,
        artifacts: None,
    }
}

fn diagnostic(d: &app::SnapshotDiagnostic) -> wire::Diagnostic {
    wire::Diagnostic {
        severity: match d.severity.as_str() {
            "error" => wire::DiagnosticSeverity::Error,
            "info" => wire::DiagnosticSeverity::Info,
            _ => wire::DiagnosticSeverity::Warning,
        },
        code: d.code.clone(),
        message: d.message.clone(),
        location: d.location.as_ref().map(|loc| wire::SourceLocation {
            path: loc.path.clone(),
            range: wire::Range {
                start: wire::Position {
                    line: loc.range.start.line,
                    character: loc.range.start.character,
                },
                end: wire::Position {
                    line: loc.range.end.line,
                    character: loc.range.end.character,
                },
            },
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn published(count: usize) -> PublishedAnalysis {
        PublishedAnalysis {
            info: app::SnapshotInfo {
                snapshot_id: "synthetic".into(),
                repository: app::Repository {
                    name: "synthetic".into(),
                    remote_url: None,
                },
                source: app::Source {
                    commit: None,
                    dirty: None,
                    content_fingerprint: "00".repeat(32),
                },
                contract_version: "0.1.0".into(),
                engine_version: "test".into(),
                config_fingerprint: "00".repeat(32),
                created_at: "2026-12-21T00:00:00Z".into(),
                completed_at: Some("2026-12-21T00:00:01Z".into()),
                status: "complete".into(),
                stats: app::Stats {
                    files: 11,
                    nodes: 17,
                    edges: 7,
                    unresolved_edges: 3,
                    diagnostics: count as u64,
                },
            },
            diagnostics: (0..count)
                .map(|i| app::SnapshotDiagnostic {
                    severity: "warning".into(),
                    code: "CA2002".into(),
                    message: format!("synthetic {i}"),
                    location: None,
                })
                .collect(),
            degraded: false,
        }
    }
    #[test]
    fn a1_p09_inline_diagnostics_have_exact_999_1000_1001_boundaries() {
        for (count, length, truncated) in
            [(999, 999, false), (1000, 1000, false), (1001, 1000, true)]
        {
            let result = result(&published(count));
            assert_eq!(result.diagnostics.len(), length, "count {count}");
            assert_eq!(result.diagnostics_truncated, truncated, "count {count}");
            assert_eq!(result.snapshot.stats.diagnostics, count as u64);
        }
    }
    #[test]
    fn a1_p10_every_stat_preserves_distinct_resolved_and_unresolved_counts() {
        let result = result(&published(9));
        let s = result.snapshot.stats;
        assert_eq!(
            (s.files, s.nodes, s.edges, s.unresolved_edges, s.diagnostics),
            (11, 17, 7, 3, 9)
        );
        assert_eq!(
            s.edges - s.unresolved_edges,
            4,
            "resolved count differs from three unresolved edges"
        );
    }
}
