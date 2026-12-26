//! Analyse and atomically publish an application snapshot. No infrastructure or wire types.
use std::path::Path;

use crate::storage::*;
use crate::{
    Analysis, AnalyzeError, AnalyzeOptions, AnalyzeRepository, EdgeTarget, NodeKind, RunContext,
};

/// Infrastructure supplies identity, timestamps and input fingerprints, never graph rules.
pub trait SnapshotMetadata: Send + Sync {
    fn info(
        &self,
        analysis: &Analysis,
        options: &AnalyzeOptions,
        run: &RunContext<'_>,
    ) -> Result<SnapshotInfo, StorageError>;
}

#[derive(Debug)]
pub enum PublishError {
    Analyze(AnalyzeError),
    Storage(StorageError),
    /// The engine assembled values that violate the snapshot invariants.
    Inconsistent(StorageError),
}

#[derive(Debug)]
pub struct PublishedAnalysis {
    pub info: SnapshotInfo,
    pub diagnostics: Vec<SnapshotDiagnostic>,
    pub degraded: bool,
}

/// The one publication workflow, shared by CLI and future runtime hosts.
pub struct AnalyzeAndSave<'a> {
    pub analyze: AnalyzeRepository<'a>,
    pub metadata: &'a dyn SnapshotMetadata,
    pub store: &'a dyn SnapshotStore,
}

impl AnalyzeAndSave<'_> {
    pub fn execute(
        &self,
        root: &Path,
        options: &AnalyzeOptions,
        run: &RunContext<'_>,
    ) -> Result<PublishedAnalysis, PublishError> {
        let mut effective = options.clone();
        effective.scan.ignore_dir_names.push(".codeatlas".into());
        effective.scan.ignore_dir_names.sort();
        effective.scan.ignore_dir_names.dedup();
        let analysis = self
            .analyze
            .execute(root, &effective, run)
            .map_err(PublishError::Analyze)?;
        let info = self
            .metadata
            .info(&analysis, &effective, run)
            .map_err(PublishError::Storage)?;
        let snapshot = assemble(&analysis, info, run).map_err(assembled_error)?;
        snapshot.validate(run).map_err(assembled_error)?;
        let degraded = degraded(&snapshot.diagnostics);
        self.store
            .save(&snapshot, run)
            .map_err(PublishError::Storage)?;
        // No cancellation check after the store acknowledges commit.
        Ok(PublishedAnalysis {
            info: snapshot.info,
            diagnostics: snapshot.diagnostics,
            degraded,
        })
    }
}

fn assembled_error(error: StorageError) -> PublishError {
    match error {
        StorageError::Cancelled => PublishError::Storage(error),
        _ => PublishError::Inconsistent(error),
    }
}

fn degraded(diagnostics: &[SnapshotDiagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|d| matches!(d.code.as_str(), "CA2001" | "CA3001"))
}

fn location(v: &codeatlas_core::SourceLocation) -> Location {
    let p = |p: codeatlas_core::Position| Position {
        line: p.line,
        character: p.character,
    };
    Location {
        path: v.path.to_string(),
        range: Range {
            start: p(v.range.start()),
            end: p(v.range.end()),
        },
    }
}

/// Free-form infrastructure/analyzer text is untrusted, even when embedded in a diagnostic.
/// Preserve the limitation and its location without persisting raw payloads or host paths.
pub fn safe_diagnostic_message(code: &str) -> &'static str {
    match code {
        "CA0001" => {
            "Source was skipped (size, encoding, link, name or read limitation). Raw detail withheld for privacy."
        }
        "CA1001" => {
            "Syntax recovery was required; the parsed result may be incomplete. Raw detail withheld for privacy."
        }
        "CA1002" => {
            "Source could not be parsed (read, change, limit, timeout or parser failure). Raw detail withheld for privacy."
        }
        "CA1003" => {
            "Symbol extraction reached a limit; some symbols are missing. Raw detail withheld for privacy."
        }
        "CA2001" => {
            "Semantic analysis was unavailable or failed; calls, references and heritage may be missing, and import targets may be inferred. Raw detail withheld for privacy."
        }
        "CA2002" => {
            "Project configuration has errors; analysis used only the readable configuration. Raw detail withheld for privacy."
        }
        "CA3001" => {
            "An analyzer relationship contradicted the graph and was dropped. Raw detail withheld for privacy."
        }
        _ => "An analysis limitation was reported. Raw detail withheld for privacy.",
    }
}

pub fn assemble(
    analysis: &Analysis,
    mut info: SnapshotInfo,
    run: &RunContext<'_>,
) -> Result<Snapshot, StorageError> {
    let mut nodes = Vec::new();
    for n in analysis.graph.nodes() {
        check_cancel(run)?;
        let mut value = SnapshotNode {
            id: n.id().to_string(),
            kind: String::new(),
            name: String::new(),
            qualified_name: None,
            language: None,
            location: None,
            exported: None,
            content_hash: None,
        };
        match n.kind() {
            NodeKind::File(f) => {
                value.kind = "file".into();
                value.name = f.path.file_name().into();
                value.language = Some(f.language.as_str().into());
                value.location = Some(location(&f.location()));
                value.content_hash = Some(f.content_hash.to_hex());
            }
            NodeKind::Symbol(s) => {
                value.kind = s.kind().as_str().into();
                value.name = s.name().into();
                value.qualified_name = Some(s.qualified_name().into());
                value.exported = Some(s.exported());
                value.location = Some(location(&s.location()));
                value.language = analysis
                    .graph
                    .node(crate::NodeId::file(s.path()).as_str())
                    .and_then(|n| match n.kind() {
                        NodeKind::File(f) => Some(f.language.as_str().into()),
                        _ => None,
                    });
            }
            NodeKind::External(e) => {
                value.kind = "external_module".into();
                value.name = e.specifier.clone();
            }
        }
        nodes.push(value);
    }
    let mut edges = Vec::new();
    for e in analysis.graph.edges() {
        check_cancel(run)?;
        let mut evidence = Vec::new();
        for site in e.sites() {
            for item in &site.evidence {
                check_cancel(run)?;
                let mut details = Vec::new();
                if site.type_only {
                    details.push("Type-only: erased at run time.");
                }
                if item.kind == codeatlas_core::EvidenceKind::Inferred {
                    details.push("Target inferred from the specifier and the scanned files, without the project configuration.");
                }
                evidence.push(SnapshotEvidence {
                    kind: item.kind.as_str().into(),
                    analyzer: item.analyzer.to_string(),
                    location: location(&site.location),
                    detail: (!details.is_empty()).then(|| details.join(" ")),
                });
            }
        }
        let (target, unresolved) = match e.target() {
            EdgeTarget::Node(id) => (Some(id.to_string()), None),
            EdgeTarget::Unresolved { specifier, reason } => (
                None,
                Some(Unresolved {
                    specifier: specifier.clone(),
                    reason: reason.as_str().into(),
                }),
            ),
        };
        edges.push(SnapshotEdge {
            id: e.id().to_string(),
            kind: e.kind().as_str().into(),
            source: e.source().to_string(),
            resolution: if target.is_some() {
                "resolved"
            } else {
                "unresolved"
            }
            .into(),
            target,
            unresolved,
            evidence,
        });
    }
    let mut diagnostics = Vec::new();
    for d in &analysis.diagnostics {
        check_cancel(run)?;
        diagnostics.push(SnapshotDiagnostic {
            severity: d.severity.as_str().into(),
            code: d.code.to_string(),
            // Only the fixed limit notice is safe to retain. Never forward free-form text.
            message: if d.code.as_str() == "CA1001"
                && d.message == codeatlas_core::syntax::OMITTED_SYNTAX
            {
                codeatlas_core::syntax::OMITTED_SYNTAX.into()
            } else {
                safe_diagnostic_message(d.code.as_str()).into()
            },
            location: d.location.as_ref().map(location),
        });
    }
    info.status = "complete".into();
    info.stats = Stats {
        files: analysis.inventory.files().len() as u64,
        nodes: nodes.len() as u64,
        edges: edges.len() as u64,
        unresolved_edges: edges.iter().filter(|e| e.unresolved.is_some()).count() as u64,
        diagnostics: diagnostics.len() as u64,
    };
    check_cancel(run)?;
    Ok(Snapshot {
        info,
        nodes,
        edges,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CancelFlag, CancellationToken, FileNode, Graph, NoProgress, Node};
    use codeatlas_core::{
        ContentHash, Diagnostic, DiagnosticCode, Inventory, Position, RepoPath, Severity,
        SourceFile, SourceLocation,
    };

    fn analysis() -> Analysis {
        let path = RepoPath::new("a.ts").unwrap();
        let file = SourceFile {
            path: path.clone(),
            language: codeatlas_core::Language::TypeScript,
            size_bytes: 0,
            content_hash: ContentHash::from_bytes([0; 32]),
        };
        let graph = Graph::from_parts(
            vec![Node::file(FileNode {
                path,
                language: file.language,
                size_bytes: 0,
                content_hash: file.content_hash,
                end: Some(Position::new(0, 0)),
            })],
            vec![],
        )
        .unwrap();
        Analysis {
            inventory: Inventory::new(vec![file], vec![]).unwrap(),
            graph,
            diagnostics: vec![],
            evidence: Default::default(),
            semantic_peak_memory_bytes: None,
        }
    }
    fn info() -> SnapshotInfo {
        SnapshotInfo {
            snapshot_id: "synthetic".into(),
            repository: Repository {
                name: "synthetic".into(),
                remote_url: None,
            },
            source: Source {
                commit: None,
                dirty: None,
                content_fingerprint: "00".repeat(32),
            },
            contract_version: "0.1.0".into(),
            engine_version: "test".into(),
            config_fingerprint: "00".repeat(32),
            created_at: "2026-12-21T00:00:00Z".into(),
            completed_at: Some("2026-12-21T00:00:01Z".into()),
            status: "in_progress".into(),
            stats: Stats {
                files: 999,
                nodes: 999,
                edges: 999,
                unresolved_edges: 999,
                diagnostics: 999,
            },
        }
    }
    #[test]
    fn assembly_sanitizes_every_code_retains_location_severity_and_counts() {
        let mut a = analysis();
        for code in [
            "CA0001", "CA1001", "CA1002", "CA1003", "CA2001", "CA2002", "CA3001",
        ] {
            a.diagnostics.push(Diagnostic {
                code: DiagnosticCode::new(code).unwrap(),
                severity: Severity::Warning,
                message: "SECRET /private/source.ts source snippet".into(),
                location: Some(SourceLocation {
                    path: RepoPath::new("a.ts").unwrap(),
                    range: codeatlas_core::Range::empty(Position::new(0, 0)),
                }),
            });
        }
        let snapshot = assemble(&a, info(), &RunContext::detached()).unwrap();
        snapshot.validate(&RunContext::detached()).unwrap();
        assert_eq!(snapshot.info.status, "complete");
        assert_eq!(
            snapshot.info.stats,
            Stats {
                files: 1,
                nodes: 1,
                edges: 0,
                unresolved_edges: 0,
                diagnostics: 7
            }
        );
        for (original, safe) in a.diagnostics.iter().zip(&snapshot.diagnostics) {
            assert_eq!(safe.code, original.code.as_str());
            assert_eq!(safe.severity, "warning");
            assert_eq!(safe.location.as_ref().unwrap().path, "a.ts");
            assert!(!safe.message.contains("SECRET"));
            assert!(!safe.message.contains("/private"));
            assert!(safe.message.contains("Raw detail withheld"));
        }
    }
    #[test]
    fn only_engine_degradation_changes_success_exit_class() {
        for (code, expected) in [
            ("CA0001", false),
            ("CA1001", false),
            ("CA1002", false),
            ("CA1003", false),
            ("CA2002", false),
            ("CA2001", true),
            ("CA3001", true),
        ] {
            assert_eq!(
                degraded(&[SnapshotDiagnostic {
                    severity: "warning".into(),
                    code: code.into(),
                    message: "test".into(),
                    location: None
                }]),
                expected,
                "{code}"
            );
        }
    }
    #[test]
    fn cancelled_assembly_returns_no_partial_snapshot() {
        let cancel = CancelFlag::new();
        cancel.cancel();
        let run = RunContext::new(&cancel, &NoProgress);
        assert_eq!(
            assemble(&analysis(), info(), &run),
            Err(StorageError::Cancelled)
        );
    }

    struct EmptyPorts;
    impl crate::SourceScanner for EmptyPorts {
        fn scan(
            &self,
            _: &crate::ScanRequest,
            _: &RunContext<'_>,
        ) -> Result<Inventory, crate::ScanError> {
            Ok(Inventory::new(vec![], vec![]).unwrap())
        }
    }
    impl crate::SourceReader for EmptyPorts {
        fn read(&self, _: &Path, _: &SourceFile) -> Result<String, crate::ReadError> {
            unreachable!("empty inventory")
        }
    }
    impl crate::LanguageParser for EmptyPorts {
        fn analyzer(&self) -> codeatlas_core::AnalyzerName {
            codeatlas_core::AnalyzerName::new("synthetic").unwrap()
        }
        fn parse(
            &self,
            _: &crate::ParseInput<'_>,
            _: &crate::ParseLimits,
            _: &dyn crate::CancellationToken,
        ) -> Result<codeatlas_core::ParsedSource, crate::ParseError> {
            unreachable!("empty inventory")
        }
    }
    impl crate::SemanticResolver for EmptyPorts {
        fn analyzer(&self) -> codeatlas_core::AnalyzerName {
            codeatlas_core::AnalyzerName::new("synthetic").unwrap()
        }
        fn resolve(
            &self,
            _: &Path,
            _: &[SourceFile],
            _: &RunContext<'_>,
        ) -> Result<crate::SemanticOutput, crate::SemanticError> {
            Ok(crate::SemanticOutput::default())
        }
    }
    struct Metadata(bool);
    impl SnapshotMetadata for Metadata {
        fn info(
            &self,
            _: &Analysis,
            _: &AnalyzeOptions,
            _: &RunContext<'_>,
        ) -> Result<SnapshotInfo, StorageError> {
            let mut info = info();
            if self.0 {
                info.created_at = "invalid timestamp".into();
            }
            Ok(info)
        }
    }
    struct CommitStore<'a> {
        cancel: Option<&'a CancelFlag>,
        commits: std::sync::atomic::AtomicUsize,
    }
    impl SnapshotStore for CommitStore<'_> {
        fn save(&self, snapshot: &Snapshot, run: &RunContext<'_>) -> Result<(), StorageError> {
            snapshot.validate(run)?;
            self.commits
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(cancel) = self.cancel {
                cancel.cancel();
            }
            Ok(())
        }
        fn get(&self, _: &str, _: &RunContext<'_>) -> Result<Snapshot, StorageError> {
            Err(StorageError::NotFound)
        }
        fn list(
            &self,
            _: Option<&str>,
            _: Option<usize>,
            _: &RunContext<'_>,
        ) -> Result<Vec<SnapshotInfo>, StorageError> {
            Ok(vec![])
        }
        fn latest(&self, _: &str, _: &RunContext<'_>) -> Result<SnapshotInfo, StorageError> {
            Err(StorageError::NotFound)
        }
        fn delete(&self, _: &str, _: &RunContext<'_>) -> Result<(), StorageError> {
            Err(StorageError::NotFound)
        }
    }
    #[test]
    fn a1_p02_acknowledged_commit_succeeds_even_when_store_cancels() {
        let cancel = CancelFlag::new();
        let store = CommitStore {
            cancel: Some(&cancel),
            commits: Default::default(),
        };
        let result = AnalyzeAndSave {
            analyze: AnalyzeRepository::new(&EmptyPorts, &EmptyPorts, &EmptyPorts, &EmptyPorts),
            metadata: &Metadata(false),
            store: &store,
        }
        .execute(
            Path::new("synthetic"),
            &AnalyzeOptions::default(),
            &RunContext::new(&cancel, &NoProgress),
        );
        assert!(
            result.is_ok(),
            "acknowledged publication must remain successful: {result:?}"
        );
        assert!(cancel.is_cancelled());
        assert_eq!(store.commits.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    #[test]
    fn a1_s11_assembled_snapshot_invariant_failure_precedes_save() {
        let store = CommitStore {
            cancel: None,
            commits: Default::default(),
        };
        let error = AnalyzeAndSave {
            analyze: AnalyzeRepository::new(&EmptyPorts, &EmptyPorts, &EmptyPorts, &EmptyPorts),
            metadata: &Metadata(true),
            store: &store,
        }
        .execute(
            Path::new("synthetic"),
            &AnalyzeOptions::default(),
            &RunContext::detached(),
        )
        .unwrap_err();
        assert!(matches!(error, PublishError::Inconsistent(_)), "{error:?}");
        assert_eq!(store.commits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
