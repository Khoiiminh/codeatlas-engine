//! Module sites: every module a file names, from the Tree-sitter tree (ENG-05).
//!
//! The sites are the ones the TypeScript analyzer reports (`packages/typescript-analyzer`,
//! `FileWalker.visit`), so that both analysers can be compared site by site:
//!
//! | Syntax | Site |
//! |---|---|
//! | `import … from "x"`, `import "x"` | import; type-only for `import type` |
//! | `import x = require("x")` | import; type-only for `import type x = require(…)` |
//! | `export … from "x"`, `export * from "x"` | re-export; type-only for `export type` |
//! | `require("x")` with exactly one argument | import |
//! | `import("x")`, `import("x", options)` | import; type-only in a type (`typeof import("x")`, `import("x").T`) |
//!
//! A string or a template without substitutions is a literal specifier, with its escapes
//! decoded; anything else (`import(name)`, a template with `${…}`) is computed, and the
//! specifier is the expression's text. Nothing inside `declare module "x" { … }` is a site: it
//! describes another module. The analyzer does not look inside the arguments of `import(…)`
//! and `require(…)` either.
//!
//! Unlike the analyzer, the parser cannot tell the CommonJS `require` from a local function
//! of that name; where a semantic resolver ran, its answer decides (`codeatlas_core::combine`).
//! The walk is one pass of a tree cursor, without recursion, so deeply nested code cannot
//! overflow the thread's stack. It only enters nodes whose text holds the word `import` or
//! `require` (found by one scan of the text), and export statements: every other subtree, such
//! as almost every function body, cannot hold a site. Each node is classified by its kind id
//! through a table built once per grammar.

use std::sync::OnceLock;

use codeatlas_core::{Language, LineIndex, ModuleReferenceKind, ModuleSite};
use tree_sitter::Node;

use crate::TreeSitterParser;

/// Node kinds whose whole subtree is a type.
const TYPE_CONTEXTS: &[&str] = &[
    "type_annotation",
    "type_arguments",
    "type_parameters",
    "type_query",
    "type_alias_declaration",
    "interface_declaration",
    "extends_type_clause",
    "implements_clause",
    "object_type",
    "asserts_annotation",
    "type_predicate_annotation",
    "opting_type_annotation",
    "omitting_type_annotation",
    "adding_type_annotation",
];

/// What a node kind means for the walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Other,
    Import,
    Export,
    Call,
    Module,
    /// Its whole subtree is a type.
    Type,
    /// `x as T`, `x satisfies T`: every named child after the first is a type.
    TypedTail,
}

/// The class of every node kind of one grammar, by kind id.
struct Classes(Vec<Class>);

impl Classes {
    fn of(grammar: &tree_sitter::Language) -> Classes {
        let count = grammar.node_kind_count();
        let mut table = vec![Class::Other; count];
        for (id, slot) in table.iter_mut().enumerate() {
            let Ok(id) = u16::try_from(id) else { break };
            if !grammar.node_kind_is_named(id) {
                continue;
            }
            *slot = match grammar.node_kind_for_id(id) {
                Some("import_statement") => Class::Import,
                Some("export_statement") => Class::Export,
                Some("call_expression") => Class::Call,
                Some("module") => Class::Module,
                Some("as_expression" | "satisfies_expression") => Class::TypedTail,
                Some(kind) if TYPE_CONTEXTS.contains(&kind) => Class::Type,
                _ => Class::Other,
            };
        }
        Classes(table)
    }

    /// Built once per grammar and shared by every thread.
    fn of_language(language: Language) -> &'static Classes {
        static TABLES: OnceLock<[Classes; 3]> = OnceLock::new();
        let tables = TABLES.get_or_init(|| {
            [Language::TypeScript, Language::Tsx, Language::JavaScript]
                .map(|l| Classes::of(&TreeSitterParser::grammar(l)))
        });
        match language {
            Language::TypeScript => &tables[0],
            Language::Tsx => &tables[1],
            Language::JavaScript | Language::Jsx => &tables[2],
        }
    }

    fn get(&self, node: Node<'_>) -> Class {
        // `ERROR` and other ids past the table are plain nodes.
        self.0
            .get(usize::from(node.kind_id()))
            .copied()
            .unwrap_or(Class::Other)
    }
}

/// Where the words `import` and `require` start in the text, sorted.
struct Keywords(Vec<usize>);

impl Keywords {
    fn in_text(text: &str, budget: &super::Budget<'_>) -> Result<Keywords, super::ParseError> {
        let mut at = Vec::new();
        for word in ["import", "require"] {
            budget.check()?;
            for (i, _) in text.match_indices(word) {
                if at.len().is_multiple_of(1024) {
                    budget.check()?;
                }
                at.push(i);
            }
        }
        budget.check()?;
        at.sort_unstable();
        budget.check()?;
        Ok(Keywords(at))
    }

    /// Whether one of the words starts within `start..end`.
    fn within(&self, start: usize, end: usize) -> bool {
        let first = self.0.partition_point(|&at| at < start);
        self.0.get(first).is_some_and(|&at| at < end)
    }
}

/// The children of one open node, while the walk is among them.
struct Frame {
    in_type: bool,
    typed_tail: bool,
    seen_named: bool,
}

/// Every module site under `root`, a tree of `language`, in document order.
pub(crate) fn sites(
    root: Node<'_>,
    text: &str,
    index: &LineIndex<'_>,
    language: Language,
    budget: &super::Budget<'_>,
) -> Result<Vec<ModuleSite>, super::ParseError> {
    budget.check()?;
    let classes = Classes::of_language(language);
    let keywords = Keywords::in_text(text, budget)?;
    let finder = Finder { text, index };
    let mut out = Vec::new();
    let mut frames: Vec<Frame> = Vec::new();
    let mut cursor = root.walk();
    'walk: loop {
        budget.check()?;
        let node = cursor.node();
        let in_type = match frames.last_mut() {
            None => false,
            Some(frame) => {
                let in_type = frame.in_type || (frame.typed_tail && frame.seen_named);
                frame.seen_named |= node.is_named();
                in_type
            }
        };
        let class = classes.get(node);
        // Every site but a re-export holds the word `import` or `require`, so a subtree
        // without either cannot hold one, and is not walked. Re-exports are statements of the
        // module, so the root is always entered (a barrel file may import nothing).
        let root = frames.is_empty();
        if node.is_named()
            && (root
                || class == Class::Export
                || keywords.within(node.start_byte(), node.end_byte()))
            && finder.visit(node, class, in_type, &mut out)
            && cursor.goto_first_child()
        {
            frames.push(Frame {
                in_type: in_type || class == Class::Type,
                typed_tail: class == Class::TypedTail,
                seen_named: false,
            });
            continue;
        }
        loop {
            budget.check()?;
            if cursor.goto_next_sibling() {
                continue 'walk;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
            frames.pop();
        }
    }
    Ok(out)
}

struct Finder<'a> {
    text: &'a str,
    index: &'a LineIndex<'a>,
}

impl Finder<'_> {
    /// Records the site `node` is, if any. Returns whether its children may hold more.
    fn visit(
        &self,
        node: Node<'_>,
        class: Class,
        in_type: bool,
        out: &mut Vec<ModuleSite>,
    ) -> bool {
        match class {
            Class::Import => {
                let source = node.child_by_field_name("source").or_else(|| {
                    first_of_kind(node, "import_require_clause")
                        .and_then(|clause| clause.child_by_field_name("source"))
                });
                if let Some(source) = source {
                    out.push(self.site(
                        ModuleReferenceKind::Import,
                        source,
                        has_token(node, "type"),
                    ));
                }
                false
            }
            Class::Export => match node.child_by_field_name("source") {
                Some(source) => {
                    out.push(self.site(
                        ModuleReferenceKind::ReExport,
                        source,
                        has_token(node, "type"),
                    ));
                    false
                }
                None => true,
            },
            Class::Call => {
                let Some(function) = node.child_by_field_name("function") else {
                    return true;
                };
                let import = function.kind() == "import";
                let require = !import
                    && !in_type
                    && function.kind() == "identifier"
                    && &self.text[function.byte_range()] == "require";
                if !import && !require {
                    return true;
                }
                let arguments = node
                    .child_by_field_name("arguments")
                    .map(arguments_of)
                    .unwrap_or_default();
                if import {
                    // In a type, TypeScript accepts only a string: `import("x").T`.
                    if let Some(first) = arguments.first()
                        && (!in_type || first.kind() == "string")
                    {
                        out.push(self.site(ModuleReferenceKind::Import, *first, in_type));
                    }
                    return false;
                }
                if arguments.len() == 1 {
                    out.push(self.site(ModuleReferenceKind::Import, arguments[0], false));
                    return false;
                }
                true
            }
            // `declare module "x" { … }` describes another module.
            Class::Module => node
                .child_by_field_name("name")
                .is_none_or(|name| name.kind() != "string"),
            Class::Other | Class::Type | Class::TypedTail => true,
        }
    }

    fn site(&self, kind: ModuleReferenceKind, node: Node<'_>, type_only: bool) -> ModuleSite {
        let raw = &self.text[node.byte_range()];
        let literal = match node.kind() {
            "string" => Some(between_quotes(raw)),
            "template_string" if first_of_kind(node, "template_substitution").is_none() => {
                Some(between_quotes(raw))
            }
            _ => None,
        };
        ModuleSite {
            range: self.index.range(node.start_byte(), node.end_byte()),
            kind,
            specifier: literal.map_or_else(|| raw.to_string(), unescape),
            computed: literal.is_none(),
            type_only,
        }
    }
}

/// The text inside a literal's quotes; an unterminated literal (in broken code) keeps its end.
fn between_quotes(raw: &str) -> &str {
    let Some(quote) = raw.chars().next() else {
        return raw;
    };
    let body = &raw[quote.len_utf8()..];
    body.strip_suffix(quote).unwrap_or(body)
}

/// The argument expressions of a call, without comments.
fn arguments_of(arguments: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn first_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).find(|n| n.kind() == kind)
}

/// Whether `node` has an anonymous token `token` as a direct child (`type` in `import type`).
fn has_token(node: Node<'_>, token: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|n| !n.is_named() && n.kind() == token)
}

/// The value of a JavaScript string or template literal body: escapes decoded and line
/// continuations removed, as the compiler reads it.
fn unescape(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(escaped) = chars.next() else {
            out.push('\\');
            break;
        };
        match escaped {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            '0' => out.push('\0'),
            'x' => {
                let hex: String = (0..2).filter_map(|_| chars.next()).collect();
                push_code(&mut out, u32::from_str_radix(&hex, 16).ok());
            }
            'u' => {
                let code = if chars.peek() == Some(&'{') {
                    chars.next();
                    let hex: String = chars.by_ref().take_while(|&c| c != '}').collect();
                    u32::from_str_radix(&hex, 16).ok()
                } else {
                    let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                    let unit = u32::from_str_radix(&hex, 16).ok();
                    // A surrogate pair written as two escapes.
                    match unit {
                        Some(high @ 0xD800..=0xDBFF) => {
                            let mut look = chars.clone();
                            let low = (look.next() == Some('\\') && look.next() == Some('u'))
                                .then(|| (0..4).filter_map(|_| look.next()).collect::<String>())
                                .and_then(|h| u32::from_str_radix(&h, 16).ok())
                                .filter(|l| (0xDC00..=0xDFFF).contains(l));
                            match low {
                                Some(low) => {
                                    chars = look;
                                    Some(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00))
                                }
                                None => unit,
                            }
                        }
                        other => other,
                    }
                };
                push_code(&mut out, code);
            }
            // A line continuation.
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\n' | '\u{2028}' | '\u{2029}' => {}
            other => out.push(other),
        }
    }
    out
}

fn push_code(out: &mut String, code: Option<u32>) {
    out.push(code.and_then(char::from_u32).unwrap_or('\u{fffd}'));
}

#[cfg(test)]
mod tests {
    use super::unescape;

    /// A backslash and `rest`. An editing tool once decoded the four-digit escapes in these
    /// tests, which left nothing to decode, so the tests could not fail (ADR-0017). Such
    /// escapes are put together here instead.
    fn escape(rest: &str) -> String {
        format!("\\{rest}")
    }

    #[test]
    fn escapes_are_decoded_as_the_compiler_reads_them() {
        assert_eq!(unescape("./plain"), "./plain");
        assert_eq!(unescape(r"./o\x2Ets"), "./o.ts");
        assert_eq!(unescape(r"./g\u{2e}js"), "./g.js");
        assert_eq!(unescape(r"\uD83D"), "\u{fffd}");
        assert_eq!(unescape(r#"a\"b\'c\\d\/"#), "a\"b'c\\d/");
        assert_eq!(unescape("a\\\nb\\\r\nc"), "abc");
        assert_eq!(unescape(r"\n\t\0"), "\n\t\0");
        assert_eq!(unescape("end\\"), "end\\");
    }

    #[test]
    fn every_simple_escape_gives_its_character() {
        for (letter, code) in [
            ("n", 10),
            ("r", 13),
            ("t", 9),
            ("b", 8),
            ("f", 12),
            ("v", 11),
            ("0", 0),
        ] {
            let text = escape(letter);
            assert_eq!(unescape(&text), char::from(code).to_string(), "{text}");
        }
    }

    #[test]
    fn four_digit_escapes_are_code_units_and_pairs_are_one_character() {
        let decoded = |escapes: &[&str]| {
            let text: String = escapes.iter().map(|rest| escape(rest)).collect();
            unescape(&text)
        };
        assert_eq!(decoded(&["u0061", "u00e9"]), "a\u{e9}");
        assert_eq!(decoded(&["uD83D", "uDE00"]), "\u{1F600}");
        // The first and the last character that need a pair.
        assert_eq!(decoded(&["uD800", "uDC00"]), "\u{10000}");
        assert_eq!(decoded(&["uDBFF", "uDFFF"]), "\u{10FFFF}");
        // Half a pair is no character, and what follows it is read on its own.
        assert_eq!(decoded(&["uD83D", "u0061"]), "\u{FFFD}a");
        assert_eq!(decoded(&["uDE00", "uD83D"]), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn every_line_break_continues_the_string() {
        for line_break in ["\n", "\r", "\r\n", "\u{2028}", "\u{2029}"] {
            let text = format!("a{}b", escape(line_break));
            assert_eq!(unescape(&text), "ab", "{line_break:?}");
        }
    }
}
