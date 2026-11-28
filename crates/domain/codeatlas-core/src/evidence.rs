//! Evidence for relationships, and which analyser decides when several report the same place
//! (ENG-05, ADR-0004 decision 3, ADR-0016).
//!
//! Every relationship carries [`Evidence`]: which analyser reported it and how
//! ([`EvidenceKind`]). Two analysers can report the same place: the parser (Tree-sitter) sees
//! every module specifier in the syntax ([`ModuleSite`]), and a semantic resolver (the
//! TypeScript compiler) resolves the same specifiers with the project's configuration.
//! [`combine`] applies the precedence rules for one file:
//!
//! 1. **Semantic evidence decides.** When a semantic resolver analysed the file, its
//!    relationships are the file's relationships. A module site the parser found at the same
//!    place, with the same kind and type-only flag, adds syntactic evidence to it: two
//!    independent analysers agree on the site.
//! 2. **The compiler's "no" is kept as a "no".** A module site the semantic resolver analysed
//!    but did not report (for example a call of a local function named `require`) is not a
//!    relationship. It is returned in [`Combined::unconfirmed`], so a caller can count or report
//!    disagreements instead of losing them.
//! 3. **Without semantic results, the syntax decides what it can.** When no semantic resolver
//!    covered the file (it could not run, or failed on the file), the parser's module sites
//!    become the file's import and re-export relationships. A computed specifier is
//!    `dynamic` from the syntax alone (syntactic evidence). Every other target is inferred by
//!    the language-neutral rules of [`crate::resolution`], without the project's
//!    configuration (inferred evidence), so a reader can tell it from a resolved one. Calls,
//!    references and heritage clauses need a semantic resolver; without one they are not
//!    reported, and the resolver's `CA2001` diagnostic says so for the file.
//!
//! Within a relationship, evidence is ordered by precedence, strongest first
//! ([`EvidenceKind::precedence`]), then by analyser name.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::resolution::{SourcePaths, infer_module_target};
use crate::semantic::{
    Endpoint, ModuleReferenceKind, ModuleTarget, RelationKind, RelationTarget, Relationship,
    UnresolvedReason,
};
use crate::source::RepoPath;
use crate::syntax::ModuleSite;
use crate::text::{Position, SourceLocation};

/// How a piece of evidence was established. The wire values are the contract's
/// `EvidenceKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EvidenceKind {
    /// A compiler resolved it with the project's configuration.
    Semantic,
    /// The syntax alone shows it: a declaration and its owner, a module specifier, a specifier
    /// computed at run time.
    Syntactic,
    /// A rule derived it without the project's configuration, for example a module target
    /// from the specifier and the scanned files.
    Inferred,
}

impl EvidenceKind {
    pub const ALL: [EvidenceKind; 3] = [
        EvidenceKind::Semantic,
        EvidenceKind::Syntactic,
        EvidenceKind::Inferred,
    ];

    /// The contract's wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceKind::Semantic => "semantic",
            EvidenceKind::Syntactic => "syntactic",
            EvidenceKind::Inferred => "inferred",
        }
    }

    /// Higher outranks lower: semantic, then syntactic, then inferred.
    pub fn precedence(self) -> u8 {
        match self {
            EvidenceKind::Semantic => 3,
            EvidenceKind::Syntactic => 2,
            EvidenceKind::Inferred => 1,
        }
    }
}

impl fmt::Display for EvidenceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The name of an analyser, such as `tree-sitter` or `typescript`: lower-case ASCII letters
/// and digits, then also `.` and `-`, as the contract's `Evidence.analyzer` requires. Each
/// port implementation names itself, so inner layers never hard-code adapter names. Cloning
/// is cheap: the name is shared.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnalyzerName(Arc<str>);

/// The text is not a valid analyser name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidAnalyzerName(pub String);

impl fmt::Display for InvalidAnalyzerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not an analyser name (lower-case letters, digits, '.' and '-')",
            self.0
        )
    }
}

impl std::error::Error for InvalidAnalyzerName {}

impl AnalyzerName {
    pub fn new(name: &str) -> Result<Self, InvalidAnalyzerName> {
        let mut chars = name.chars();
        let first_ok = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let rest_ok =
            chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
        if first_ok && rest_ok {
            Ok(AnalyzerName(Arc::from(name)))
        } else {
            Err(InvalidAnalyzerName(name.to_string()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AnalyzerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One analyser's word for a relationship at its place.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Evidence {
    pub kind: EvidenceKind,
    pub analyzer: AnalyzerName,
}

impl Evidence {
    pub fn new(kind: EvidenceKind, analyzer: &AnalyzerName) -> Self {
        Evidence {
            kind,
            analyzer: analyzer.clone(),
        }
    }

    /// The order evidence is listed in: strongest first, then by analyser name.
    pub fn rank(&self) -> (std::cmp::Reverse<u8>, &str) {
        (
            std::cmp::Reverse(self.kind.precedence()),
            self.analyzer.as_str(),
        )
    }
}

/// Sorts `evidence` strongest first and removes duplicates.
pub fn normalize_evidence(evidence: &mut Vec<Evidence>) {
    evidence.sort_by(|a, b| a.rank().cmp(&b.rank()));
    evidence.dedup();
}

/// The relationships of one file after [`combine`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Combined {
    /// Sorted by position in the file.
    pub relationships: Vec<Relationship>,
    /// Module sites the parser found that semantic analysis of the file did not report (rule
    /// 2). Empty when no semantic results were given.
    pub unconfirmed: Vec<ModuleSite>,
}

/// The relationships of the file at `path`: its semantic relationships, if a semantic
/// resolver analysed the file, combined with the module sites `parser` found in it. See the
/// module documentation for the rules. `files` are the scanned files, for rule 3.
pub fn combine(
    path: &RepoPath,
    semantic: Option<Vec<Relationship>>,
    syntactic: &[ModuleSite],
    parser: &AnalyzerName,
    files: &SourcePaths,
) -> Combined {
    let mut combined = match semantic {
        Some(relationships) => corroborate(relationships, syntactic, parser),
        None => Combined {
            relationships: syntactic
                .iter()
                .map(|site| infer(path, site, parser, files))
                .collect(),
            unconfirmed: Vec::new(),
        },
    };
    combined.relationships.sort_by_key(|r| {
        (
            r.location.range.start(),
            r.location.range.end(),
            r.kind,
            r.type_only,
        )
    });
    combined
}

/// The relation kind of a module site.
fn module_kind(kind: ModuleReferenceKind) -> RelationKind {
    match kind {
        ModuleReferenceKind::Import => RelationKind::Imports,
        ModuleReferenceKind::ReExport => RelationKind::Exports,
    }
}

/// Rules 1 and 2.
fn corroborate(
    mut relationships: Vec<Relationship>,
    syntactic: &[ModuleSite],
    parser: &AnalyzerName,
) -> Combined {
    type Place = (RelationKind, Position, Position, bool);
    let mut sites: BTreeMap<Place, Vec<usize>> = BTreeMap::new();
    for (i, site) in syntactic.iter().enumerate() {
        let place = (
            module_kind(site.kind),
            site.range.start(),
            site.range.end(),
            site.type_only,
        );
        sites.entry(place).or_default().push(i);
    }
    for relationship in &mut relationships {
        if !matches!(
            relationship.kind,
            RelationKind::Imports | RelationKind::Exports
        ) {
            continue;
        }
        let place = (
            relationship.kind,
            relationship.location.range.start(),
            relationship.location.range.end(),
            relationship.type_only,
        );
        if let Some(waiting) = sites.get_mut(&place)
            && waiting.pop().is_some()
        {
            relationship
                .evidence
                .push(Evidence::new(EvidenceKind::Syntactic, parser));
            normalize_evidence(&mut relationship.evidence);
        }
    }
    let mut unconfirmed: Vec<usize> = sites.into_values().flatten().collect();
    unconfirmed.sort_unstable();
    Combined {
        relationships,
        unconfirmed: unconfirmed
            .into_iter()
            .map(|i| syntactic[i].clone())
            .collect(),
    }
}

/// Rule 3, for one module site.
fn infer(
    path: &RepoPath,
    site: &ModuleSite,
    parser: &AnalyzerName,
    files: &SourcePaths,
) -> Relationship {
    let (target, kind) = if site.computed {
        (
            RelationTarget::Unresolved {
                specifier: site.specifier.clone(),
                reason: UnresolvedReason::Dynamic,
            },
            EvidenceKind::Syntactic,
        )
    } else {
        let target = match infer_module_target(path, &site.specifier, files) {
            ModuleTarget::File(file) => RelationTarget::Resolved(Endpoint::File(file)),
            ModuleTarget::External => {
                RelationTarget::Resolved(Endpoint::External(site.specifier.clone()))
            }
            ModuleTarget::Unresolved(reason) => RelationTarget::Unresolved {
                specifier: site.specifier.clone(),
                reason,
            },
        };
        (target, EvidenceKind::Inferred)
    };
    Relationship {
        kind: module_kind(site.kind),
        from: Endpoint::File(path.clone()),
        target,
        location: SourceLocation {
            path: path.clone(),
            range: site.range,
        },
        type_only: site.type_only,
        evidence: vec![Evidence::new(kind, parser)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Range;

    fn path(p: &str) -> RepoPath {
        RepoPath::new(p).unwrap()
    }

    fn name(n: &str) -> AnalyzerName {
        AnalyzerName::new(n).unwrap()
    }

    fn range(line: u32, from: u32, to: u32) -> Range {
        Range::new(Position::new(line, from), Position::new(line, to)).unwrap()
    }

    fn site(kind: ModuleReferenceKind, specifier: &str, line: u32) -> ModuleSite {
        ModuleSite {
            kind,
            specifier: specifier.into(),
            computed: false,
            range: range(line, 20, 20 + specifier.len() as u32 + 2),
            type_only: false,
        }
    }

    fn semantic_import(specifier: &str, line: u32, target: RelationTarget) -> Relationship {
        Relationship {
            kind: RelationKind::Imports,
            from: Endpoint::File(path("src/a.ts")),
            target,
            location: SourceLocation {
                path: path("src/a.ts"),
                range: range(line, 20, 20 + specifier.len() as u32 + 2),
            },
            type_only: false,
            evidence: vec![Evidence::new(EvidenceKind::Semantic, &name("typescript"))],
        }
    }

    fn files() -> SourcePaths {
        let paths = ["src/a.ts", "src/b.ts", "src/lib/index.tsx"].map(path);
        SourcePaths::new(&paths)
    }

    #[test]
    fn analyser_names_follow_the_contract_pattern() {
        for good in ["tree-sitter", "typescript", "ts5.9", "a", "0x"] {
            assert_eq!(name(good).as_str(), good);
        }
        for bad in [
            "",
            "Tree-sitter",
            "-ts",
            ".ts",
            "tree sitter",
            "tree_sitter",
            "tŝ",
        ] {
            assert!(AnalyzerName::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn kinds_use_the_contract_values_and_rank_semantic_first() {
        assert_eq!(
            EvidenceKind::ALL.map(EvidenceKind::as_str),
            ["semantic", "syntactic", "inferred"]
        );
        let mut evidence = vec![
            Evidence::new(EvidenceKind::Inferred, &name("b")),
            Evidence::new(EvidenceKind::Syntactic, &name("tree-sitter")),
            Evidence::new(EvidenceKind::Semantic, &name("typescript")),
            Evidence::new(EvidenceKind::Syntactic, &name("tree-sitter")),
            Evidence::new(EvidenceKind::Syntactic, &name("a")),
        ];
        normalize_evidence(&mut evidence);
        let order: Vec<String> = evidence
            .iter()
            .map(|e| format!("{}/{}", e.kind, e.analyzer))
            .collect();
        assert_eq!(
            order,
            [
                "semantic/typescript",
                "syntactic/a",
                "syntactic/tree-sitter",
                "inferred/b"
            ]
        );
    }

    #[test]
    fn semantic_results_decide_and_matching_sites_corroborate_them() {
        let semantic = vec![
            semantic_import(
                "./b",
                0,
                RelationTarget::Resolved(Endpoint::File(path("src/b.ts"))),
            ),
            // The compiler resolved a site the parser did not see (it stays semantic only).
            semantic_import(
                "react",
                3,
                RelationTarget::Resolved(Endpoint::External("react".into())),
            ),
        ];
        let mut type_only = site(ModuleReferenceKind::Import, "./types", 2);
        type_only.type_only = true;
        let syntactic = vec![
            site(ModuleReferenceKind::Import, "./b", 0),
            // A `require` the compiler knows is a local function: not a relationship.
            site(ModuleReferenceKind::Import, "./local", 1),
            type_only,
        ];
        let combined = combine(
            &path("src/a.ts"),
            Some(semantic),
            &syntactic,
            &name("tree-sitter"),
            &files(),
        );
        let evidence: Vec<Vec<&str>> = combined
            .relationships
            .iter()
            .map(|r| r.evidence.iter().map(|e| e.kind.as_str()).collect())
            .collect();
        assert_eq!(evidence, [vec!["semantic", "syntactic"], vec!["semantic"]]);
        let unconfirmed: Vec<&str> = combined
            .unconfirmed
            .iter()
            .map(|s| s.specifier.as_str())
            .collect();
        assert_eq!(unconfirmed, ["./local", "./types"]);
    }

    #[test]
    fn a_site_only_corroborates_the_same_kind_and_type_only_flag() {
        let semantic = vec![semantic_import(
            "./b",
            0,
            RelationTarget::Resolved(Endpoint::File(path("src/b.ts"))),
        )];
        let mut type_only = site(ModuleReferenceKind::Import, "./b", 0);
        type_only.type_only = true;
        for other in [site(ModuleReferenceKind::ReExport, "./b", 0), type_only] {
            let combined = combine(
                &path("src/a.ts"),
                Some(semantic.clone()),
                std::slice::from_ref(&other),
                &name("tree-sitter"),
                &files(),
            );
            assert_eq!(combined.relationships[0].evidence.len(), 1);
            assert_eq!(combined.unconfirmed, [other]);
        }
    }

    #[test]
    fn without_semantic_results_the_syntax_decides_what_it_can() {
        let mut dynamic = site(ModuleReferenceKind::Import, "`./h/${x}`", 4);
        dynamic.computed = true;
        let syntactic = vec![
            site(ModuleReferenceKind::Import, "./b", 0),
            site(ModuleReferenceKind::ReExport, "./lib", 1),
            site(ModuleReferenceKind::Import, "@nestjs/common", 2),
            site(ModuleReferenceKind::Import, "./missing", 3),
            dynamic,
        ];
        let combined = combine(
            &path("src/a.ts"),
            None,
            &syntactic,
            &name("tree-sitter"),
            &files(),
        );
        let summary: Vec<String> = combined
            .relationships
            .iter()
            .map(|r| {
                let target = match &r.target {
                    RelationTarget::Resolved(e) => e.id(),
                    RelationTarget::Unresolved { specifier, reason } => {
                        format!("? {specifier} ({reason})")
                    }
                };
                format!("{} {target} [{}]", r.kind, r.evidence[0].kind)
            })
            .collect();
        assert_eq!(
            summary,
            [
                "imports file:src/b.ts [inferred]",
                "exports file:src/lib/index.tsx [inferred]",
                "imports external:@nestjs/common [inferred]",
                "imports ? ./missing (not_found) [inferred]",
                "imports ? `./h/${x}` (dynamic) [syntactic]",
            ]
        );
        assert!(combined.unconfirmed.is_empty());
        assert!(combined.relationships.iter().all(|r| r.evidence.len() == 1
            && r.evidence[0].analyzer.as_str() == "tree-sitter"
            && r.from == Endpoint::File(path("src/a.ts"))));
    }

    #[test]
    fn the_result_does_not_depend_on_the_order_of_sites() {
        let syntactic = vec![
            site(ModuleReferenceKind::Import, "./b", 2),
            site(ModuleReferenceKind::Import, "react", 0),
            site(ModuleReferenceKind::ReExport, "./lib", 1),
        ];
        let mut reversed = syntactic.clone();
        reversed.reverse();
        let run = |sites: &[ModuleSite]| {
            combine(
                &path("src/a.ts"),
                None,
                sites,
                &name("tree-sitter"),
                &files(),
            )
        };
        assert_eq!(run(&syntactic), run(&reversed));
        let lines: Vec<u32> = run(&syntactic)
            .relationships
            .iter()
            .map(|r| r.location.range.start().line)
            .collect();
        assert_eq!(lines, [0, 1, 2]);
    }
}
