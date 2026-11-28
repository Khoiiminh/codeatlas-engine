//! ENG-05: combine the evidence of every file and build the repository graph.
//!
//! [`BuildGraph`] walks the inventory once. For each file it adds the file and its symbols, and
//! decides its relationships with the precedence rules of `codeatlas_core::combine`: the
//! semantic resolver's relationships when it analysed the file (corroborated by the parser's
//! module sites), else the parser's module sites with inferred targets. `codeatlas_graph`
//! then merges relationships into edges and checks every invariant. Nothing is dropped
//! silently: a relationship that contradicts the graph becomes a `CA3001` diagnostic.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use codeatlas_core::{
    AnalyzerName, Diagnostic, EvidenceKind, Inventory, ParsedSource, RelationKind, Relationship,
    RepoPath, SourcePaths, combine,
};
use codeatlas_graph::{Dropped, FileNode, Graph, GraphBuilder, Violation};

use crate::parse::ParseReport;
use crate::run::{Cancelled, Phase, RunContext};
use crate::semantic::SemanticReport;

/// How the evidence of an analysis came together, for reports and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvidenceSummary {
    /// Files whose relationships semantic evidence decided.
    pub semantic_files: usize,
    /// Files without semantic results, whose import targets were inferred.
    pub inferred_files: usize,
    /// Imports and re-exports that both the semantic resolver and the parser reported.
    pub corroborated_sites: usize,
    /// Imports and re-exports that only the semantic resolver reported.
    pub semantic_only_sites: usize,
    /// Module sites the parser found in semantically analysed files that the resolver did not
    /// report (for example a call of a local function named `require`).
    pub unconfirmed_sites: usize,
}

/// The result of [`BuildGraph`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphReport {
    pub graph: Graph,
    pub dropped: Vec<Dropped>,
    pub evidence: EvidenceSummary,
}

impl GraphReport {
    /// One `CA3001` warning per dropped relationship.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.dropped.iter().map(Dropped::diagnostic).collect()
    }
}

/// Why no graph was built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    Cancelled,
    /// The files and symbols broke a graph invariant: a defect in the parse results (for
    /// example two results for one path), never in the analysed code.
    Inconsistent(Vec<Violation>),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::Cancelled => write!(f, "the run was cancelled"),
            BuildError::Inconsistent(violations) => {
                write!(f, "the analysis results break the graph's invariants:")?;
                for v in violations.iter().take(10) {
                    write!(f, " {v};")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for BuildError {}

impl From<Cancelled> for BuildError {
    fn from(_: Cancelled) -> Self {
        BuildError::Cancelled
    }
}

/// Files between two cancellation checks.
const CHECK_EVERY: usize = 256;

/// Use case: build the graph of an inventory from its parse report and its semantic report.
pub struct BuildGraph;

impl BuildGraph {
    /// `parser` names the analyser of `parsed`, for the syntactic evidence. Progress is
    /// `Phase::Graph` per file of the inventory.
    pub fn execute(
        inventory: &Inventory,
        parsed: ParseReport,
        semantic: SemanticReport,
        parser: &AnalyzerName,
        run: &RunContext<'_>,
    ) -> Result<GraphReport, BuildError> {
        run.check()?;
        let files = SourcePaths::new(inventory.files().iter().map(|f| &f.path));
        let covered: BTreeSet<RepoPath> = semantic.resolved.into_iter().collect();
        let mut semantic_by_file: BTreeMap<RepoPath, Vec<Relationship>> = BTreeMap::new();
        for relationship in semantic.relationships {
            semantic_by_file
                .entry(relationship.location.path.clone())
                .or_default()
                .push(relationship);
        }
        let mut parsed_by_file: BTreeMap<RepoPath, ParsedSource> = parsed
            .parsed
            .into_iter()
            .map(|p| (p.path().clone(), p))
            .collect();

        let mut builder = GraphBuilder::new(parser.clone());
        let mut evidence = EvidenceSummary::default();
        let total = inventory.files().len();
        for (i, file) in inventory.files().iter().enumerate() {
            if i % CHECK_EVERY == 0 {
                run.check()?;
            }
            let parsed = parsed_by_file.remove(&file.path);
            builder.add_file(FileNode {
                path: file.path.clone(),
                language: file.language,
                size_bytes: file.size_bytes,
                content_hash: file.content_hash,
                end: parsed.as_ref().and_then(ParsedSource::end),
            });
            let (symbols, sites) = parsed.map(ParsedSource::into_parts).unwrap_or_default();
            builder.add_symbols(symbols);
            let decided = covered
                .contains(&file.path)
                .then(|| semantic_by_file.remove(&file.path).unwrap_or_default());
            if decided.is_some() {
                evidence.semantic_files += 1;
            } else {
                evidence.inferred_files += 1;
            }
            let is_semantic = decided.is_some();
            let combined = combine(&file.path, decided, &sites, parser, &files);
            if is_semantic {
                for r in &combined.relationships {
                    if matches!(r.kind, RelationKind::Imports | RelationKind::Exports) {
                        if r.evidence.iter().any(|e| e.kind == EvidenceKind::Syntactic) {
                            evidence.corroborated_sites += 1;
                        } else {
                            evidence.semantic_only_sites += 1;
                        }
                    }
                }
            }
            evidence.unconfirmed_sites += combined.unconfirmed.len();
            builder.add_relationships(combined.relationships);
            run.report(Phase::Graph, i + 1, Some(total));
        }
        // Semantic results for a file outside the inventory cannot be placed; the builder
        // drops them, so they are reported rather than lost.
        builder.add_relationships(semantic_by_file.into_values().flatten());
        run.check()?;
        let built = builder.finish().map_err(BuildError::Inconsistent)?;
        Ok(GraphReport {
            graph: built.graph,
            dropped: built.dropped,
            evidence,
        })
    }
}

#[cfg(test)]
mod tests {
    use codeatlas_core::{
        ContentHash, Endpoint, Evidence, Language, Position, Range, RelationTarget, SourceFile,
        SourceLocation,
    };

    use super::*;

    fn path(p: &str) -> RepoPath {
        RepoPath::new(p).unwrap()
    }

    #[test]
    fn a_semantic_result_for_a_file_outside_the_inventory_is_reported_not_lost() {
        let inventory = Inventory::new(
            vec![SourceFile {
                path: path("a.ts"),
                language: Language::TypeScript,
                size_bytes: 1,
                content_hash: ContentHash::from_bytes([1; 32]),
            }],
            vec![],
        )
        .unwrap();
        let resolver = AnalyzerName::new("typescript").unwrap();
        let stray = Relationship {
            kind: RelationKind::Imports,
            from: Endpoint::File(path("elsewhere.ts")),
            target: RelationTarget::Resolved(Endpoint::File(path("a.ts"))),
            location: SourceLocation {
                path: path("elsewhere.ts"),
                range: Range::empty(Position::new(0, 0)),
            },
            type_only: false,
            evidence: vec![Evidence::new(EvidenceKind::Semantic, &resolver)],
        };
        let report = BuildGraph::execute(
            &inventory,
            ParseReport::default(),
            SemanticReport {
                relationships: vec![stray],
                resolved: vec![path("a.ts"), path("elsewhere.ts")],
                ..SemanticReport::default()
            },
            &AnalyzerName::new("tree-sitter").unwrap(),
            &RunContext::detached(),
        )
        .unwrap();
        let codes: Vec<String> = report
            .diagnostics()
            .iter()
            .map(|d| d.code.to_string())
            .collect();
        assert_eq!(codes, ["CA3001"]);
        assert_eq!(report.graph.nodes().len(), 1);
        assert_eq!(report.evidence.semantic_files, 1);
    }
}
