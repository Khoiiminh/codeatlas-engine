//! ENG-05: analyse a repository end to end, from its files to its graph.
//!
//! [`AnalyzeRepository`] runs the phases in order on the same [`RunContext`]: scan
//! ([`ScanRepository`]), parse and extract symbols ([`ParseSources`]), resolve with a compiler
//! ([`ResolveSemantics`]) and build the graph ([`BuildGraph`]). One file's problems never stop
//! the run; they become diagnostics, collected in phase order: `CA0001` for source the scan
//! could not use, `CA1001` to `CA1003` from parsing, `CA2001` and `CA2002` from semantic
//! analysis, and `CA3001` from the graph build. Only a repository that cannot be scanned, a
//! cancelled run, or a defect that breaks the graph's invariants ends without a graph.

use std::fmt;
use std::path::Path;

use codeatlas_core::{Diagnostic, Inventory};
use codeatlas_graph::{Graph, Violation};

use crate::graph::{BuildError, BuildGraph, EvidenceSummary};
use crate::parse::{LanguageParser, ParseLimits, ParseSources, SourceReader};
use crate::run::RunContext;
use crate::scan::{ScanError, ScanOptions, ScanRepository, SourceScanner};
use crate::semantic::{ResolveSemantics, SemanticResolver};

/// Caller's choices for one analysis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnalyzeOptions {
    pub scan: ScanOptions,
    pub parse: ParseLimits,
}

/// The result of [`AnalyzeRepository`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub inventory: Inventory,
    pub graph: Graph,
    /// In phase order, then in path order within a phase.
    pub diagnostics: Vec<Diagnostic>,
    pub evidence: EvidenceSummary,
    /// The semantic analyser's peak memory, when it reports one (ADR-0014 budgets).
    pub semantic_peak_memory_bytes: Option<u64>,
}

/// Why an analysis produced no graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyzeError {
    /// The repository could not be scanned at all (missing root, for example).
    Scan(ScanError),
    /// The run was cancelled (ADR-0014). Nothing is returned.
    Cancelled,
    /// The results broke a graph invariant: an engine defect, not a problem of the code.
    Inconsistent(Vec<Violation>),
}

impl fmt::Display for AnalyzeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AnalyzeError::Scan(e) => e.fmt(f),
            AnalyzeError::Cancelled => write!(f, "the analysis was cancelled"),
            AnalyzeError::Inconsistent(v) => BuildError::Inconsistent(v.clone()).fmt(f),
        }
    }
}

impl std::error::Error for AnalyzeError {}

/// Use case: analyse the repository at a root into a graph.
pub struct AnalyzeRepository<'a> {
    scanner: &'a dyn SourceScanner,
    reader: &'a dyn SourceReader,
    parser: &'a dyn LanguageParser,
    resolver: &'a dyn SemanticResolver,
}

impl<'a> AnalyzeRepository<'a> {
    pub fn new(
        scanner: &'a dyn SourceScanner,
        reader: &'a dyn SourceReader,
        parser: &'a dyn LanguageParser,
        resolver: &'a dyn SemanticResolver,
    ) -> Self {
        AnalyzeRepository {
            scanner,
            reader,
            parser,
            resolver,
        }
    }

    pub fn execute(
        &self,
        root: &Path,
        options: &AnalyzeOptions,
        run: &RunContext<'_>,
    ) -> Result<Analysis, AnalyzeError> {
        let inventory = ScanRepository::new(self.scanner)
            .execute(root.to_path_buf(), &options.scan, run)
            .map_err(|e| match e {
                ScanError::Cancelled => AnalyzeError::Cancelled,
                e => AnalyzeError::Scan(e),
            })?;
        let parsed = ParseSources::new(self.reader, self.parser)
            .execute(root, &inventory, &options.parse, run)
            .map_err(|_| AnalyzeError::Cancelled)?;
        let semantic = ResolveSemantics::new(self.resolver)
            .execute(root, &inventory, &parsed, run)
            .map_err(|_| AnalyzeError::Cancelled)?;

        let mut diagnostics = inventory.diagnostics();
        diagnostics.extend(parsed.diagnostics());
        diagnostics.extend(semantic.diagnostics());
        let semantic_peak_memory_bytes = semantic.peak_memory_bytes;
        let report =
            BuildGraph::execute(&inventory, parsed, semantic, &self.parser.analyzer(), run)
                .map_err(|e| match e {
                    BuildError::Cancelled => AnalyzeError::Cancelled,
                    BuildError::Inconsistent(v) => AnalyzeError::Inconsistent(v),
                })?;
        diagnostics.extend(report.diagnostics());
        Ok(Analysis {
            inventory,
            graph: report.graph,
            diagnostics,
            evidence: report.evidence,
            semantic_peak_memory_bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;
    use std::sync::Mutex;

    use codeatlas_core::{
        AnalyzerName, ContentHash, Declaration, DeclarationSite, DeclaredSymbol, Language,
        ModuleReference, ModuleReferenceKind, ModuleSite, ModuleTarget, ParsedSource, Position,
        Range, ReferenceKind, ReferenceTarget, RepoPath, SemanticFacts, SkipReason, SkippedEntry,
        SourceFile, SymbolKind, SymbolReference, SyntaxProblem, SyntaxProblemKind, build_symbols,
    };

    use super::*;
    use crate::graph::EvidenceSummary;
    use crate::parse::{ParseError, ParseInput, ReadError};
    use crate::run::{
        CancelFlag, CancellationToken, NoProgress, Phase, Progress, ProgressReporter,
    };
    use crate::scan::ScanRequest;
    use crate::semantic::{
        ResolvedFile, SemanticError, SemanticFailure, SemanticFailureReason, SemanticOutput,
    };

    fn path(p: &str) -> RepoPath {
        RepoPath::new(p).unwrap()
    }

    fn range(line: u32, from: u32, to: u32) -> Range {
        Range::new(Position::new(line, from), Position::new(line, to)).unwrap()
    }

    fn hash(p: &str) -> ContentHash {
        ContentHash::from_bytes([p.len() as u8; 32])
    }

    /// `a.ts` imports `./b` (line 0), calls `helper` at top level (line 2), and calls
    /// `require("./local")` (line 3), a local function, so the resolver does not report it.
    /// `b.ts` declares `helper` (lines 0-2) and imports `react` (line 4).
    struct Repo {
        skipped: Vec<SkippedEntry>,
    }

    impl SourceScanner for Repo {
        fn scan(&self, request: &ScanRequest, _: &RunContext<'_>) -> Result<Inventory, ScanError> {
            if !request.root.ends_with("repo") {
                return Err(ScanError::RootNotFound(request.root.clone()));
            }
            let files = ["a.ts", "b.ts"]
                .map(|p| SourceFile {
                    path: path(p),
                    language: Language::TypeScript,
                    size_bytes: 10,
                    content_hash: hash(p),
                })
                .to_vec();
            Ok(Inventory::new(files, self.skipped.clone()).unwrap())
        }
    }

    impl SourceReader for Repo {
        fn read(&self, _: &Path, file: &SourceFile) -> Result<String, ReadError> {
            Ok(file.path.to_string())
        }
    }

    struct Parser;

    fn site(specifier: &str, line: u32) -> ModuleSite {
        ModuleSite {
            range: range(line, 20, 20 + specifier.len() as u32 + 2),
            kind: ModuleReferenceKind::Import,
            specifier: specifier.into(),
            computed: false,
            type_only: false,
        }
    }

    impl LanguageParser for Parser {
        fn analyzer(&self) -> AnalyzerName {
            AnalyzerName::new("fake-parser").unwrap()
        }

        fn parse(
            &self,
            input: &ParseInput<'_>,
            _: &ParseLimits,
            _: &dyn CancellationToken,
        ) -> Result<ParsedSource, ParseError> {
            let parsed = ParsedSource::new(input.path.clone(), input.language, vec![], false);
            Ok(match input.path.as_str() {
                "a.ts" => parsed.with_modules(vec![site("./b", 0), site("./local", 3)]),
                _ => parsed
                    .with_symbols(
                        build_symbols(
                            input.path,
                            vec![DeclaredSymbol {
                                qualified_name: vec!["helper".into()],
                                declaration: Declaration {
                                    range: Range::new(Position::new(0, 0), Position::new(2, 1))
                                        .unwrap(),
                                    name_range: range(0, 9, 15),
                                    kind: SymbolKind::Function,
                                },
                                exported: true,
                            }],
                            &BTreeSet::new(),
                        ),
                        None,
                    )
                    .with_modules(vec![site("react", 4)]),
            })
        }
    }

    /// `a.ts` has a syntax error, and `b.ts` cannot be parsed at all.
    struct BrokenParser;

    impl LanguageParser for BrokenParser {
        fn analyzer(&self) -> AnalyzerName {
            Parser.analyzer()
        }

        fn parse(
            &self,
            input: &ParseInput<'_>,
            _: &ParseLimits,
            _: &dyn CancellationToken,
        ) -> Result<ParsedSource, ParseError> {
            if input.path.as_str() == "b.ts" {
                return Err(ParseError::Failed("broken grammar".into()));
            }
            let problem = SyntaxProblem {
                range: range(7, 0, 1),
                kind: SyntaxProblemKind::Unexpected,
            };
            Ok(ParsedSource::new(
                input.path.clone(),
                input.language,
                vec![problem],
                false,
            ))
        }
    }

    fn module(specifier: &str, line: u32, target: ModuleTarget) -> ModuleReference {
        ModuleReference {
            kind: ModuleReferenceKind::Import,
            specifier: specifier.into(),
            range: range(line, 20, 20 + specifier.len() as u32 + 2),
            type_only: false,
            target,
        }
    }

    fn facts_of(p: &str) -> SemanticFacts {
        match p {
            "a.ts" => SemanticFacts {
                modules: vec![module("./b", 0, ModuleTarget::File(path("b.ts")))],
                references: vec![SymbolReference {
                    kind: ReferenceKind::Call,
                    range: range(2, 0, 6),
                    target: ReferenceTarget::Declarations(vec![DeclarationSite {
                        path: path("b.ts"),
                        name_start: Position::new(0, 9),
                    }]),
                }],
            },
            _ => SemanticFacts {
                modules: vec![module("react", 4, ModuleTarget::External)],
                references: vec![],
            },
        }
    }

    enum Resolver {
        Everything,
        Unavailable,
        FailsOn(&'static str),
        /// `a.ts` imports a file the inventory does not have.
        Inconsistent,
        /// The same, and `b.ts` fails.
        InconsistentAndFailsOnB,
    }

    impl SemanticResolver for Resolver {
        fn analyzer(&self) -> AnalyzerName {
            AnalyzerName::new("fake-resolver").unwrap()
        }

        fn resolve(
            &self,
            _: &Path,
            files: &[SourceFile],
            _: &RunContext<'_>,
        ) -> Result<SemanticOutput, SemanticError> {
            let mut output = SemanticOutput::default();
            for file in files {
                let p = file.path.as_str();
                let fails = match self {
                    Resolver::FailsOn(failing) => p == *failing,
                    Resolver::InconsistentAndFailsOnB => p == "b.ts",
                    _ => false,
                };
                match self {
                    Resolver::Unavailable => {
                        return Err(SemanticError::Unavailable("no runtime".into()));
                    }
                    _ if fails => {
                        output.failed.push(SemanticFailure {
                            path: file.path.clone(),
                            reason: SemanticFailureReason::AnalyzerFailed("crashed".into()),
                        });
                        continue;
                    }
                    _ => {}
                }
                let mut facts = facts_of(p);
                let inconsistent = matches!(
                    self,
                    Resolver::Inconsistent | Resolver::InconsistentAndFailsOnB
                );
                if inconsistent && p == "a.ts" {
                    facts.modules[0].target = ModuleTarget::File(path("gone.ts"));
                }
                output.files.push(ResolvedFile {
                    path: file.path.clone(),
                    content_hash: file.content_hash,
                    facts,
                });
            }
            Ok(output)
        }
    }

    fn analyse(
        resolver: &Resolver,
        skipped: Vec<SkippedEntry>,
        run: &RunContext<'_>,
    ) -> Result<Analysis, AnalyzeError> {
        let repo = Repo { skipped };
        AnalyzeRepository::new(&repo, &repo, &Parser, resolver).execute(
            Path::new("repo"),
            &AnalyzeOptions::default(),
            run,
        )
    }

    fn edges(analysis: &Analysis) -> Vec<String> {
        analysis
            .graph
            .edges()
            .iter()
            .map(|e| {
                let evidence: BTreeSet<String> = e
                    .sites()
                    .iter()
                    .flat_map(|s| {
                        s.evidence
                            .iter()
                            .map(|e| format!("{}/{}", e.kind, e.analyzer))
                    })
                    .collect();
                let evidence: Vec<String> = evidence.into_iter().collect();
                format!("{} [{}]", e.id(), evidence.join(" "))
            })
            .collect()
    }

    fn diagnostics(analysis: &Analysis) -> Vec<String> {
        analysis
            .diagnostics
            .iter()
            .map(|d| {
                let at = d
                    .location
                    .as_ref()
                    .map_or(String::new(), |l| format!(" at {}", l.path));
                format!("{}{at}: {}", d.code, d.message)
            })
            .collect()
    }

    #[test]
    fn semantic_evidence_decides_and_the_parser_corroborates_it() {
        let analysis = analyse(&Resolver::Everything, vec![], &RunContext::detached()).unwrap();
        assert_eq!(
            edges(&analysis),
            [
                "edge:calls:file:a.ts->symbol:b.ts#helper [semantic/fake-resolver]",
                "edge:contains:file:b.ts->symbol:b.ts#helper [syntactic/fake-parser]",
                "edge:imports:file:a.ts->file:b.ts [semantic/fake-resolver syntactic/fake-parser]",
                "edge:imports:file:b.ts->external:react [semantic/fake-resolver syntactic/fake-parser]",
            ]
        );
        assert_eq!(
            analysis.evidence,
            EvidenceSummary {
                semantic_files: 2,
                inferred_files: 0,
                corroborated_sites: 2,
                semantic_only_sites: 0,
                unconfirmed_sites: 1,
            }
        );
        assert!(
            analysis.diagnostics.is_empty(),
            "{:?}",
            analysis.diagnostics
        );
        assert_eq!(analysis.inventory.files().len(), 2);
    }

    #[test]
    fn without_a_resolver_imports_are_inferred_and_ca2001_says_what_is_missing() {
        let analysis = analyse(&Resolver::Unavailable, vec![], &RunContext::detached()).unwrap();
        assert_eq!(
            edges(&analysis),
            [
                "edge:contains:file:b.ts->symbol:b.ts#helper [syntactic/fake-parser]",
                "edge:imports:file:a.ts->?not_found:./local [inferred/fake-parser]",
                "edge:imports:file:a.ts->file:b.ts [inferred/fake-parser]",
                "edge:imports:file:b.ts->external:react [inferred/fake-parser]",
            ]
        );
        assert_eq!(analysis.evidence.inferred_files, 2);
        assert_eq!(
            diagnostics(&analysis),
            [
                "CA2001: Semantic analysis is not available (no runtime): calls, references and heritage clauses are missing, and import targets are only inferred from the specifiers."
            ]
        );
    }

    #[test]
    fn a_file_the_resolver_failed_on_falls_back_alone() {
        let analysis =
            analyse(&Resolver::FailsOn("b.ts"), vec![], &RunContext::detached()).unwrap();
        assert_eq!(
            edges(&analysis),
            [
                "edge:calls:file:a.ts->symbol:b.ts#helper [semantic/fake-resolver]",
                "edge:contains:file:b.ts->symbol:b.ts#helper [syntactic/fake-parser]",
                "edge:imports:file:a.ts->file:b.ts [semantic/fake-resolver syntactic/fake-parser]",
                "edge:imports:file:b.ts->external:react [inferred/fake-parser]",
            ]
        );
        assert_eq!(
            diagnostics(&analysis),
            [
                "CA2001 at b.ts: Semantic analysis failed for this file (crashed): its calls, references and heritage clauses are missing, and its import targets are only inferred from the specifiers."
            ]
        );
        assert_eq!(
            (
                analysis.evidence.semantic_files,
                analysis.evidence.inferred_files
            ),
            (1, 1)
        );
    }

    #[test]
    fn unusable_sources_and_contradicting_relationships_become_diagnostics_in_phase_order() {
        let skipped = vec![SkippedEntry {
            path: path("big.ts"),
            reason: SkipReason::TooLarge {
                size_bytes: 9,
                limit_bytes: 8,
            },
        }];
        let analysis = analyse(&Resolver::Inconsistent, skipped, &RunContext::detached()).unwrap();
        let codes: Vec<String> = analysis
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect();
        assert_eq!(codes, ["CA0001", "CA3001"]);
        assert_eq!(
            analysis.diagnostics[1].message,
            "The 'imports' relationship here was left out of the graph because its target file:gone.ts is not in the graph. This is an analyser defect."
        );
        // The rest of the graph is intact.
        assert!(
            analysis
                .graph
                .edge("edge:calls:file:a.ts->symbol:b.ts#helper")
                .is_some()
        );
    }

    #[test]
    fn the_diagnostics_of_every_phase_are_kept_in_phase_order() {
        let repo = Repo {
            skipped: vec![SkippedEntry {
                path: path("big.ts"),
                reason: SkipReason::NotUtf8,
            }],
        };
        let resolver = Resolver::InconsistentAndFailsOnB;
        let analysis = AnalyzeRepository::new(&repo, &repo, &BrokenParser, &resolver)
            .execute(
                Path::new("repo"),
                &AnalyzeOptions::default(),
                &RunContext::detached(),
            )
            .unwrap();
        let found: Vec<(String, String)> = analysis
            .diagnostics
            .iter()
            .map(|d| {
                let location = d.location.as_ref().unwrap();
                (d.code.to_string(), location.path.to_string())
            })
            .collect();
        let expected = [
            ("CA0001", "big.ts"),
            ("CA1001", "a.ts"),
            ("CA1002", "b.ts"),
            ("CA2001", "b.ts"),
            ("CA3001", "a.ts"),
        ]
        .map(|(code, path)| (code.to_string(), path.to_string()));
        assert_eq!(found, expected);
    }

    #[test]
    fn a_missing_root_is_a_scan_error() {
        let repo = Repo { skipped: vec![] };
        let error = AnalyzeRepository::new(&repo, &repo, &Parser, &Resolver::Everything)
            .execute(
                Path::new("elsewhere"),
                &AnalyzeOptions::default(),
                &RunContext::detached(),
            )
            .unwrap_err();
        assert_eq!(
            error,
            AnalyzeError::Scan(ScanError::RootNotFound(PathBuf::from("elsewhere")))
        );
    }

    /// Progress seen per phase: `(done, total)` in arrival order.
    type Seen = BTreeMap<Phase, Vec<(usize, Option<usize>)>>;

    /// Cancels the run when the first progress of `phase` arrives, and records progress.
    struct CancelAt<'a> {
        phase: Phase,
        flag: &'a CancelFlag,
        seen: Mutex<Seen>,
    }

    impl ProgressReporter for CancelAt<'_> {
        fn report(&self, progress: Progress) {
            self.seen
                .lock()
                .unwrap()
                .entry(progress.phase)
                .or_default()
                .push((progress.done, progress.total));
            if progress.phase == self.phase {
                self.flag.cancel();
            }
        }
    }

    #[test]
    fn a_run_cancelled_in_any_phase_returns_nothing() {
        let flag = CancelFlag::new();
        flag.cancel();
        let run = RunContext::new(&flag, &NoProgress);
        assert_eq!(
            analyse(&Resolver::Everything, vec![], &run),
            Err(AnalyzeError::Cancelled)
        );

        for phase in [Phase::Parse, Phase::Graph] {
            let flag = CancelFlag::new();
            let progress = CancelAt {
                phase,
                flag: &flag,
                seen: Mutex::new(BTreeMap::new()),
            };
            let run = RunContext::new(&flag, &progress);
            assert_eq!(
                analyse(&Resolver::Everything, vec![], &run),
                Err(AnalyzeError::Cancelled),
                "{phase:?}"
            );
        }
    }

    #[test]
    fn graph_progress_counts_every_file_once() {
        let flag = CancelFlag::new();
        let progress = CancelAt {
            // Never reported, so the run completes.
            phase: Phase::Scan,
            flag: &flag,
            seen: Mutex::new(BTreeMap::new()),
        };
        analyse(
            &Resolver::Everything,
            vec![],
            &RunContext::new(&flag, &progress),
        )
        .unwrap();
        let seen = progress.seen.into_inner().unwrap();
        assert_eq!(seen[&Phase::Graph], [(1, Some(2)), (2, Some(2))]);
    }
}
