//! ENG-05 module sites: every file in `tests/modules` is parsed, and the modules it names must
//! be exactly the sites listed here, with the specifier's text on its line, its decoded value,
//! and its kind and flags. `codeatlas-fixture-tests` (`tests/module_sites.rs`) runs the
//! TypeScript analyzer on the same files and checks that it reports the same sites.

use std::fs;
use std::path::{Path, PathBuf};

use codeatlas_application::{LanguageParser, NeverCancelled, ParseInput, ParseLimits};
use codeatlas_core::{Language, ModuleReferenceKind, ModuleSite, RepoPath};
use codeatlas_parser_treesitter::TreeSitterParser;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/modules")
}

fn sites(name: &str) -> (String, Vec<ModuleSite>) {
    let path = RepoPath::new(name).unwrap();
    let text = fs::read_to_string(dir().join(name)).unwrap();
    let parsed = TreeSitterParser
        .parse(
            &ParseInput {
                path: &path,
                language: Language::detect(&path).unwrap(),
                text: &text,
            },
            &ParseLimits::default(),
            &NeverCancelled,
        )
        .unwrap();
    assert!(parsed.is_clean(), "{name}: {:?}", parsed.problems());
    (text, parsed.modules().to_vec())
}

/// `line raw [= specifier] [re-export] [type] [computed]`, one per site, in document order.
/// `raw` is the source text of the specifier, quotes included; the range must cover exactly
/// its first occurrence on the line.
fn check(name: &str, want: &[&str]) {
    let (text, found) = sites(name);
    let lines: Vec<&str> = text.lines().collect();
    let got: Vec<String> = found
        .iter()
        .map(|site| {
            let (start, end) = (site.range.start(), site.range.end());
            assert_eq!(start.line, end.line, "{name}: {site:?}");
            let line = lines[start.line as usize];
            let units: Vec<u16> = line.encode_utf16().collect();
            let raw = String::from_utf16(&units[start.character as usize..end.character as usize])
                .unwrap();
            let mut row = format!("{} {raw}", start.line);
            if raw.trim_matches(['"', '\'', '`']) != site.specifier && !site.computed {
                row.push_str(&format!(" = {}", site.specifier));
            }
            if site.computed {
                assert_eq!(
                    raw, site.specifier,
                    "{name}: a computed specifier is its text"
                );
            }
            if site.kind == ModuleReferenceKind::ReExport {
                row.push_str(" re-export");
            }
            if site.type_only {
                row.push_str(" type");
            }
            if site.computed {
                row.push_str(" computed");
            }
            // The range is the first occurrence of the text on its line.
            let at = line.find(&raw).unwrap();
            assert_eq!(
                line[..at].encode_utf16().count() as u32,
                start.character,
                "{name}: {row}"
            );
            row
        })
        .collect();
    assert_eq!(got, want, "{name}");
}

#[test]
fn typescript_statements_and_calls() {
    check(
        "forms.ts",
        &[
            "0 \"./a\" type",
            "1 \"./b\"",
            "2 \"./d\"",
            "3 \"./e\" type",
            "4 \"./f\" re-export type",
            "5 \"./g\" re-export",
            "6 \"./star\" re-export",
            "7 './p' re-export",
            "8 \"./side\\x2Deffect\" = ./side-effect",
            // A default import named `type`, not `import type`.
            "9 \"./named-type\"",
            "10 \"./h\"",
            "11 `./i`",
            "12 `./j/${c}` computed",
            "14 name computed",
            "16 \"./later\"",
            "16 \"./inner\"",
            // Namespaces are code; `declare module "ambient"` is not.
            "19 \"./in-namespace\"",
        ],
    );
}

#[test]
fn imports_in_types_are_type_only_and_values_are_not() {
    check(
        "types.ts",
        &[
            "0 \"./k\" type",
            "1 \"./l\" type",
            "2 \"./a\" type",
            "3 \"./b\" type",
            "4 \"./arg\" type",
            "4 \"./c\" type",
            "7 \"./d\" type",
            "8 \"./f\" type",
            "9 \"./member\" type",
            "11 \"./h\" type",
            "12 \"./value\"",
            "13 \"./as-value\"",
            "13 \"./as-type\" type",
            "14 \"./default\" type",
            "15 \"./ambient\" type",
            "16 \"./alias\" type",
            "17 \"./predicate\" type",
            "20 \"./asserts\" type",
        ],
    );
}

#[test]
fn commonjs_require_takes_exactly_one_argument() {
    check(
        "commonjs.js",
        &[
            "1 './b'",
            "2 \"./c\"",
            "3 `./d`",
            "6 \"./g\\u{2e}js\" = ./g.js",
            "6 (\"./h\") computed",
            "7 name computed",
            // The analyzer does not look inside the arguments of `require(…)`.
            "10 require(\"./outer\") computed",
            "12 \"./in-function\"",
        ],
    );
}

#[test]
fn tsx_files_name_modules_like_typescript() {
    check(
        "component.tsx",
        &[
            "0 \"react\"",
            "1 \"@/ui/badge\"",
            "2 \"./types\" type",
            "5 \"./lazy\"",
        ],
    );
}

#[test]
fn every_case_file_is_checked() {
    let mut names: Vec<String> = fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "README.md")
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["commonjs.js", "component.tsx", "forms.ts", "types.ts"]
    );
}

#[test]
fn a_barrel_that_imports_nothing_still_has_its_re_exports() {
    // The walk skips subtrees without the word `import` or `require`; re-exports have neither.
    let text =
        "export * from \"./a\";\nexport { b } from \"./b\";\nexport type { C } from \"./c\";\n";
    let path = RepoPath::new("index.ts").unwrap();
    let parsed = TreeSitterParser
        .parse(
            &ParseInput {
                path: &path,
                language: Language::TypeScript,
                text,
            },
            &ParseLimits::default(),
            &NeverCancelled,
        )
        .unwrap();
    let found: Vec<(&str, ModuleReferenceKind, bool)> = parsed
        .modules()
        .iter()
        .map(|m| (m.specifier.as_str(), m.kind, m.type_only))
        .collect();
    assert_eq!(
        found,
        [
            ("./a", ModuleReferenceKind::ReExport, false),
            ("./b", ModuleReferenceKind::ReExport, false),
            ("./c", ModuleReferenceKind::ReExport, true),
        ]
    );
}

#[test]
fn an_import_in_a_mapped_type_stays_type_only_in_a_broken_file() {
    // Each line misses its closing brace, so the parser recovers, and the modifier's annotation
    // (`?:`, `-?:`, `+?:`) can be the only type around the import. The module table above still
    // says type-only, and the analyzer says so too for these lines. These are errors, so they
    // cannot be case files.
    for line in [
        "type A = { [K in \"a\"]?: import(\"./b\").T\n",
        "type A = { [K in \"a\"]-?: import(\"./b\").T\n",
        "type A = { [K in \"a\"]+?: import(\"./b\").T\n",
        "const q = <{ [K in \"a\"]-?: import(\"./b\").T\n",
    ] {
        let path = RepoPath::new("broken.ts").unwrap();
        let parsed = TreeSitterParser
            .parse(
                &ParseInput {
                    path: &path,
                    language: Language::TypeScript,
                    text: line,
                },
                &ParseLimits::default(),
                &NeverCancelled,
            )
            .unwrap();
        assert!(!parsed.is_clean(), "{line}: this line should be broken");
        let found: Vec<(&str, bool)> = parsed
            .modules()
            .iter()
            .map(|m| (m.specifier.as_str(), m.type_only))
            .collect();
        assert_eq!(found, [("./b", true)], "{line}");
    }
}

#[test]
fn an_import_type_that_is_not_a_string_names_no_module() {
    // TypeScript accepts only a string there. This one is an error, so it cannot be a case file.
    let text = "declare const name: string;
let a: import(name).A;
let b: import(\"./b\").B;
";
    let path = RepoPath::new("types.ts").unwrap();
    let parsed = TreeSitterParser
        .parse(
            &ParseInput {
                path: &path,
                language: Language::TypeScript,
                text,
            },
            &ParseLimits::default(),
            &NeverCancelled,
        )
        .unwrap();
    let found: Vec<(&str, bool)> = parsed
        .modules()
        .iter()
        .map(|m| (m.specifier.as_str(), m.type_only))
        .collect();
    assert_eq!(found, [("./b", true)]);
}

#[test]
fn deeply_nested_calls_do_not_overflow_the_stack() {
    let depth = 50_000;
    let text = format!(
        "{}require(\"./deep\"){};\n",
        "f(".repeat(depth),
        ")".repeat(depth)
    );
    let path = RepoPath::new("deep.js").unwrap();
    let parsed = TreeSitterParser
        .parse(
            &ParseInput {
                path: &path,
                language: Language::JavaScript,
                text: &text,
            },
            &ParseLimits::default(),
            &NeverCancelled,
        )
        .unwrap();
    let specifiers: Vec<&str> = parsed
        .modules()
        .iter()
        .map(|m| m.specifier.as_str())
        .collect();
    assert_eq!(specifiers, ["./deep"]);
}
