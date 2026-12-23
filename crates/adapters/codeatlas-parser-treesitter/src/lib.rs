//! codeatlas-parser-treesitter: Adapter (driven): Tree-sitter LanguageParser (ENG-02, ENG-03).
//!
//! Parses TypeScript, TSX, JavaScript and JSX with the official Tree-sitter grammars, reports
//! where the parser recovered from syntax errors, extracts the symbols each file declares
//! (see [`symbols`]), and records every module the file names (`modules`, ENG-05). Tree-sitter
//! types never leave this crate: the result is a `codeatlas_core::ParsedSource`.
//!
//! Grammar per language:
//!
//! | Language | Grammar |
//! |---|---|
//! | TypeScript (`.ts`, `.mts`, `.cts`) | `typescript`: no JSX, as in `tsc` |
//! | TSX (`.tsx`) | `tsx` |
//! | JavaScript (`.js`, `.mjs`, `.cjs`), JSX (`.jsx`) | `javascript`, which accepts JSX in `.js` files as bundlers do |
//!
//! Allowed workspace dependencies are listed in crates/README.md (ADR-0010).

use std::ops::ControlFlow;
use std::time::Instant;

use codeatlas_application::{
    CancellationToken, LanguageParser, ParseError, ParseInput, ParseLimits,
};
use codeatlas_core::{
    AnalyzerName, Language, LineIndex, ModuleSite, ParsedSource, Position, SyntaxProblem,
    SyntaxProblemKind, symbol::try_build_symbols,
};
use tree_sitter::{Node, ParseOptions, Parser, Tree};

mod modules;
pub mod symbols;

const BOM: &str = "\u{feff}";

/// The analyser name on the parser's evidence (ENG-05).
pub const ANALYZER: &str = "tree-sitter";

/// Tree-sitter addresses text with 32-bit byte offsets.
const MAX_TEXT_BYTES: u64 = u32::MAX as u64;

/// [`LanguageParser`] backed by Tree-sitter. It holds no state, so one value can serve any
/// number of threads; each call creates its own Tree-sitter parser.
#[derive(Debug, Default, Clone, Copy)]
pub struct TreeSitterParser;

// A single budget spans the native parse and every subsequent traversal.
struct Budget<'a> {
    start: Instant,
    limits: &'a ParseLimits,
    cancel: &'a dyn CancellationToken,
}

impl Budget<'_> {
    fn check(&self) -> Result<(), ParseError> {
        if self.cancel.is_cancelled() {
            return Err(ParseError::Cancelled);
        }
        if let Some(after) = self.limits.timeout
            && self.start.elapsed() >= after
        {
            return Err(ParseError::TimedOut { after });
        }
        Ok(())
    }
}

impl TreeSitterParser {
    /// The Tree-sitter grammar used for `language`.
    pub fn grammar(language: Language) -> tree_sitter::Language {
        match language {
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Language::JavaScript | Language::Jsx => tree_sitter_javascript::LANGUAGE.into(),
        }
    }

    /// Parses `text` (without a leading byte order mark) into a Tree-sitter tree. Tree-sitter
    /// calls the progress callback while it works; that is where the time limit and
    /// cancellation stop it, so even one slow file stops promptly.
    fn tree(text: &str, language: Language, budget: &Budget<'_>) -> Result<Tree, ParseError> {
        let bytes = text.len() as u64;
        if bytes > MAX_TEXT_BYTES {
            return Err(ParseError::TooLarge {
                bytes,
                limit_bytes: MAX_TEXT_BYTES,
            });
        }
        let mut parser = Parser::new();
        parser
            .set_language(&Self::grammar(language))
            .map_err(|e| ParseError::Failed(e.to_string()))?;

        let source = text.as_bytes();
        let mut read = |offset: usize, _| source.get(offset..).unwrap_or_default();
        let mut stopped = None;
        let mut progress = |_: &tree_sitter::ParseState| match budget.check() {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                stopped = Some(error);
                ControlFlow::Break(())
            }
        };
        let options = ParseOptions::new().progress_callback(&mut progress);
        let tree = parser.parse_with_options(&mut read, None, Some(options));
        tree.ok_or_else(|| {
            stopped
                .unwrap_or_else(|| ParseError::Failed("Tree-sitter returned no tree".to_string()))
        })
    }
}

impl LanguageParser for TreeSitterParser {
    fn analyzer(&self) -> AnalyzerName {
        AnalyzerName::new(ANALYZER).expect("a valid analyser name")
    }

    fn parse(
        &self,
        input: &ParseInput<'_>,
        limits: &ParseLimits,
        cancel: &dyn CancellationToken,
    ) -> Result<ParsedSource, ParseError> {
        let budget = Budget {
            start: Instant::now(),
            limits,
            cancel,
        };
        budget.check()?;
        // Editors drop a byte order mark from the document text, so positions do too.
        let text = input.text.strip_prefix(BOM).unwrap_or(input.text);
        let tree = Self::tree(text, input.language, &budget)?;
        budget.check()?;
        let index = LineIndex::try_new(text, || budget.check())?;
        let (problems, truncated) = syntax_problems(tree.root_node(), &index, &budget)?;
        let extracted = symbols::extract(tree.root_node(), text, input.language, &index, &budget)?;
        let symbols = try_build_symbols(
            input.path,
            extracted.declared,
            &extracted.exported_names,
            || budget.check(),
        )?;
        let modules = modules::sites(tree.root_node(), text, &index, input.language, &budget)?;
        drop(tree);
        budget.check()?;
        let parsed = ParsedSource::try_new(
            input.path.clone(),
            input.language,
            problems,
            truncated,
            || budget.check(),
        )?
        .with_symbols(symbols, extracted.truncated);
        finish(parsed, modules, index.position(text.len()), &budget)
    }
}

fn finish(
    parsed: ParsedSource,
    modules: Vec<ModuleSite>,
    end: Position,
    budget: &Budget<'_>,
) -> Result<ParsedSource, ParseError> {
    let parsed = parsed
        .try_with_modules(modules, || budget.check())?
        .with_end(end);
    // A sort or deduplication may have consumed the remaining time.
    budget.check()?;
    Ok(parsed)
}

/// Every recovery point under `root`, in document order, up to `max`. Returns whether there
/// were more.
///
/// An `ERROR` node covers text the parser skipped; it is reported once, without looking
/// inside it. A missing node is a zero-width token the parser assumed. Only subtrees that
/// contain an error are visited, so a clean file costs one check of the root.
fn syntax_problems(
    root: Node<'_>,
    index: &LineIndex<'_>,
    budget: &Budget<'_>,
) -> Result<(Vec<SyntaxProblem>, bool), ParseError> {
    budget.check()?;
    let mut problems = Vec::new();
    if !root.has_error() {
        return Ok((problems, false));
    }
    let mut cursor = root.walk();
    loop {
        budget.check()?;
        let node = cursor.node();
        let problem = if node.is_error() {
            Some(SyntaxProblemKind::Unexpected)
        } else if node.is_missing() {
            Some(SyntaxProblemKind::Missing {
                expected: node.kind().to_string(),
            })
        } else {
            None
        };
        let found = problem.is_some();
        if let Some(kind) = problem {
            if problems.len() == budget.limits.max_problems {
                return Ok((problems, true));
            }
            problems.push(SyntaxProblem {
                range: index.range(node.start_byte(), node.end_byte()),
                kind,
            });
        }
        // Descend only into clean-looking nodes that contain an error somewhere below.
        let descend = !found && node.has_error() && cursor.goto_first_child();
        if descend {
            continue;
        }
        // Move to the next sibling, climbing up as needed; stop when back at the root.
        loop {
            budget.check()?;
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Ok((problems, false));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_after_module_normalization_cannot_return_success() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct StopAfterNormalization(AtomicUsize);
        impl CancellationToken for StopAfterNormalization {
            fn is_cancelled(&self) -> bool {
                // Allow both checks inside try_with_modules, cancel at return.
                self.0.fetch_add(1, Ordering::Relaxed) >= 2
            }
        }
        let limits = ParseLimits {
            timeout: None,
            ..ParseLimits::default()
        };
        let cancel = StopAfterNormalization(0.into());
        let budget = Budget {
            start: Instant::now(),
            limits: &limits,
            cancel: &cancel,
        };
        let parsed = ParsedSource::new(
            codeatlas_core::RepoPath::new("a.ts").unwrap(),
            Language::TypeScript,
            vec![],
            false,
        );
        assert!(matches!(
            finish(parsed, vec![], Position::new(0, 0), &budget),
            Err(ParseError::Cancelled)
        ));
    }

    #[test]
    fn each_post_tree_walk_can_stop_mid_pass() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct StopAfterOne(AtomicUsize);
        impl CancellationToken for StopAfterOne {
            fn is_cancelled(&self) -> bool {
                self.0.fetch_add(1, Ordering::Relaxed) >= 1
            }
        }
        let text = "import { x } from './x'; const = ;\n".repeat(600);
        let language = Language::TypeScript;
        let mut parser = Parser::new();
        parser
            .set_language(&TreeSitterParser::grammar(language))
            .unwrap();
        let tree = parser.parse(&text, None).unwrap();
        let root = tree.root_node();
        assert!(root.has_error());
        let index = LineIndex::new(&text);
        let limits = ParseLimits {
            timeout: None,
            ..ParseLimits::default()
        };
        let cancel = StopAfterOne(0.into());
        let budget = Budget {
            start: Instant::now(),
            limits: &limits,
            cancel: &cancel,
        };
        assert!(matches!(
            LineIndex::try_new(&text, || budget.check()),
            Err(ParseError::Cancelled)
        ));
        cancel.0.store(0, Ordering::Relaxed);
        assert!(matches!(
            syntax_problems(root, &index, &budget),
            Err(ParseError::Cancelled)
        ));
        cancel.0.store(0, Ordering::Relaxed);
        assert!(matches!(
            symbols::extract(root, &text, language, &index, &budget),
            Err(ParseError::Cancelled)
        ));
        cancel.0.store(0, Ordering::Relaxed);
        assert!(matches!(
            modules::sites(root, &text, &index, language, &budget),
            Err(ParseError::Cancelled)
        ));
    }

    #[test]
    fn every_language_has_a_compatible_grammar() {
        for language in [
            Language::TypeScript,
            Language::Tsx,
            Language::JavaScript,
            Language::Jsx,
        ] {
            Parser::new()
                .set_language(&TreeSitterParser::grammar(language))
                .unwrap_or_else(|e| panic!("{}: {e}", language.as_str()));
        }
    }
}
