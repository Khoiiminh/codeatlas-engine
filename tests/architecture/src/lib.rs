//! Architecture boundary checks for the engine workspace (FND-05, ADR-0010).
//!
//! `MATRIX` is a copy of the normative dependency matrix in `crates/README.md`.
//! Change both together, and amend ADR-0010 for any new adapter-to-adapter edge.

use std::collections::{BTreeMap, BTreeSet};

/// Clean Architecture layer, derived from the crate's folder under `crates/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Domain,
    Application,
    Adapters,
    Entrypoints,
}

impl Layer {
    pub fn from_dir(dir: &str) -> Option<Layer> {
        match dir {
            "domain" => Some(Layer::Domain),
            "application" => Some(Layer::Application),
            "adapters" => Some(Layer::Adapters),
            "entrypoints" => Some(Layer::Entrypoints),
            _ => None,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Layer::Domain => "domain",
            Layer::Application => "application",
            Layer::Adapters => "adapters",
            Layer::Entrypoints => "entrypoints",
        }
    }
}

/// Workspace crates each crate may depend on (any dependency kind).
/// `"*"` marks the composition root, which may depend on every product crate.
pub const MATRIX: &[(&str, Layer, &[&str])] = &[
    ("codeatlas-core", Layer::Domain, &[]),
    ("codeatlas-graph", Layer::Domain, &["codeatlas-core"]),
    (
        "codeatlas-impact",
        Layer::Domain,
        &["codeatlas-core", "codeatlas-graph"],
    ),
    (
        "codeatlas-application",
        Layer::Application,
        &["codeatlas-core", "codeatlas-graph", "codeatlas-impact"],
    ),
    (
        "codeatlas-protocol",
        Layer::Adapters,
        &["codeatlas-core", "codeatlas-application"],
    ),
    (
        "codeatlas-runtime",
        Layer::Adapters,
        &[
            "codeatlas-core",
            "codeatlas-application",
            "codeatlas-protocol",
        ],
    ),
    (
        "codeatlas-scanner-fs",
        Layer::Adapters,
        &["codeatlas-core", "codeatlas-application"],
    ),
    (
        "codeatlas-parser-treesitter",
        Layer::Adapters,
        &["codeatlas-core", "codeatlas-application"],
    ),
    (
        "codeatlas-semantic-typescript",
        Layer::Adapters,
        &["codeatlas-core", "codeatlas-application"],
    ),
    (
        "codeatlas-storage-sqlite",
        Layer::Adapters,
        &["codeatlas-core", "codeatlas-application"],
    ),
    ("codeatlas-cli", Layer::Entrypoints, &["*"]),
];

/// External crates that must not reach domain or application crates, directly or
/// transitively, through normal or build dependencies. A trailing `*` is a prefix match.
pub const FORBIDDEN_IN_INNER_LAYERS: &[&str] = &[
    "rusqlite",
    "libsqlite3-sys",
    "tree-sitter*",
    "serde_json",
    "tokio*",
    "async-std",
    "smol",
    "interprocess",
    "ipc-channel",
];

/// The only parts of `std` that domain and application crates may use. Everything else needs a
/// port: files, processes, the network, the environment and the console are I/O (ADR-0010).
pub const STD_IN_INNER_LAYERS: &[&str] = &[
    // `any` and `panic` contain a parser that panics (ENG-02).
    "any",
    "array",
    "borrow",
    "cell",
    "cmp",
    "collections",
    "convert",
    "error",
    "fmt",
    "hash",
    "iter",
    "marker",
    "mem",
    "num",
    "ops",
    "option",
    "panic",
    // A path is only a value; reading what it names needs `fs`.
    "path",
    "result",
    "slice",
    "str",
    "string",
    "sync",
    // Parsing uses a thread pool (ADR-0014). A clock measures time limits.
    "thread",
    "time",
    "vec",
];

/// Macros that write to the console or read files at compile time.
pub const FORBIDDEN_MACROS: &[&str] = &[
    "print",
    "println",
    "eprint",
    "eprintln",
    "dbg",
    "include",
    "include_str",
    "include_bytes",
    "env",
    "option_env",
];

/// Workspace members that are tools, not product crates.
pub const TOOLING_CRATES: &[&str] = &["codeatlas-architecture-tests", "codeatlas-fixture-tests"];

/// A workspace crate as seen by the checker.
#[derive(Clone, Debug)]
pub struct Crate {
    pub name: String,
    /// Crate directory relative to the workspace root, with `/` separators.
    pub rel_dir: String,
    /// Workspace crates it depends on directly (all dependency kinds).
    pub workspace_deps: BTreeSet<String>,
    /// External crate names reachable through normal/build dependencies.
    pub transitive_external: BTreeSet<String>,
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern == name,
    }
}

/// Returns one message per violation; an empty result means the graph is valid.
pub fn check(crates: &[Crate]) -> Vec<String> {
    let rules: BTreeMap<&str, (Layer, &[&str])> =
        MATRIX.iter().map(|(n, l, d)| (*n, (*l, *d))).collect();
    let mut out = Vec::new();

    for c in crates
        .iter()
        .filter(|c| !TOOLING_CRATES.contains(&c.name.as_str()))
    {
        let Some((layer, allowed)) = rules.get(c.name.as_str()) else {
            out.push(format!(
                "{} is not in the dependency matrix; add it to crates/README.md and tests/architecture/src/lib.rs",
                c.name
            ));
            continue;
        };

        let parts: Vec<&str> = c.rel_dir.split('/').collect();
        let dir_layer = match parts.as_slice() {
            ["crates", dir, _] => Layer::from_dir(dir),
            _ => None,
        };
        if dir_layer != Some(*layer) {
            out.push(format!(
                "{} is at {} but belongs in crates/{}/{}",
                c.name,
                c.rel_dir,
                layer.dir(),
                c.name
            ));
        }

        for dep in &c.workspace_deps {
            if TOOLING_CRATES.contains(&dep.as_str()) {
                out.push(format!("{} depends on tooling crate {}", c.name, dep));
            } else if !allowed.contains(&"*") && !allowed.contains(&dep.as_str()) {
                let allowed = if allowed.is_empty() {
                    "none".to_string()
                } else {
                    allowed.join(", ")
                };
                out.push(format!(
                    "{} -> {} is forbidden by the dependency matrix (allowed: {})",
                    c.name, dep, allowed
                ));
            }
        }

        if *layer <= Layer::Application {
            for ext in &c.transitive_external {
                if FORBIDDEN_IN_INNER_LAYERS.iter().any(|p| matches(p, ext)) {
                    out.push(format!(
                        "{} ({} layer) reaches forbidden external crate {}",
                        c.name,
                        layer.dir(),
                        ext
                    ));
                }
            }
        }
    }
    out
}

/// Rust source as tokens: names and single symbols, without comments, strings or characters.
/// `'a` is a lifetime, not a character.
fn tokens(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let rest = &chars[i..];
        if rest.starts_with(&['/', '/']) {
            i += rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
        } else if rest.starts_with(&['/', '*']) {
            // Block comments nest.
            let mut depth = 0;
            while i < chars.len() {
                let open = chars[i..].starts_with(&['/', '*']);
                let close = chars[i..].starts_with(&['*', '/']);
                depth += i32::from(open) - i32::from(close);
                i += if open || close { 2 } else { 1 };
                if depth == 0 {
                    break;
                }
            }
        } else if let Some(hashes) = raw_string(rest) {
            let end: Vec<char> = format!("\"{}", "#".repeat(hashes)).chars().collect();
            let body = i + rest.iter().position(|c| *c == '"').unwrap_or(0) + 1;
            let length = chars[body..]
                .windows(end.len())
                .position(|w| w == end.as_slice());
            i = length.map_or(chars.len(), |n| body + n + end.len());
        } else if rest[0] == '"' {
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                i += if chars[i] == '\\' { 2 } else { 1 };
            }
            i += 1;
        } else if rest[0] == '\'' && rest.get(1) == Some(&'\\') {
            let close = rest[3.min(rest.len())..].iter().position(|c| *c == '\'');
            i += close.map_or(rest.len(), |n| n + 4);
        } else if rest[0] == '\'' && rest.get(2) == Some(&'\'') {
            i += 3;
        } else if is_name(rest[0]) {
            let length = rest.iter().take_while(|c| is_name(**c)).count();
            out.push(rest[..length].iter().collect());
            i += length;
        } else {
            if !rest[0].is_whitespace() {
                out.push(rest[0].to_string());
            }
            i += 1;
        }
    }
    out
}

/// The number of `#` before the quote of a raw string that starts here, such as `br#"`.
fn raw_string(rest: &[char]) -> Option<usize> {
    let prefix = [&['b', 'r'][..], &['c', 'r'], &['r']]
        .into_iter()
        .find(|p| rest.starts_with(p))?;
    let after = &rest[prefix.len()..];
    let hashes = after.iter().take_while(|c| **c == '#').count();
    (after.get(hashes) == Some(&'"')).then_some(hashes)
}

/// The first names of the `use` tree that starts at `at`: `fs` and `path` for
/// `{fs, path::Path}`, or the one name that stands there. `*` is a name too.
fn first_names(tokens: &[String], at: usize) -> Vec<String> {
    if tokens.get(at).map(String::as_str) != Some("{") {
        return tokens.get(at).cloned().into_iter().collect();
    }
    let mut names = Vec::new();
    let mut depth = 0;
    let mut first = false;
    for token in &tokens[at..] {
        match token.as_str() {
            "{" => {
                depth += 1;
                first |= depth == 1;
            }
            "}" => depth -= 1,
            "," if depth == 1 => first = true,
            name if first && depth == 1 => {
                names.push(name.to_string());
                first = false;
            }
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    names
}

/// One message for each way in which a source file of an inner layer reaches the outside world.
/// It reads tokens, so it also sees `use std::{fs, path::Path}`. It is there to stop mistakes; it
/// does not expand macros.
pub fn check_source(path: &str, source: &str) -> Vec<String> {
    let tokens = tokens(source);
    let token = |i: usize| tokens.get(i).map(String::as_str);
    let mut out = Vec::new();
    for (i, name) in tokens.iter().enumerate() {
        if name == "std" {
            // `std::…`, but not `other::std`, and not the name of a field or a variable.
            let inside = i >= 2 && token(i - 1) == Some(":") && token(i - 2) == Some(":");
            let absolute = inside && (i == 2 || !is_path_end(&tokens[i - 3]));
            if (token(i + 1), token(i + 2)) == (Some(":"), Some(":")) && (!inside || absolute) {
                for module in first_names(&tokens, i + 3) {
                    if !STD_IN_INNER_LAYERS.contains(&module.as_str()) {
                        out.push(format!(
                            "{path}: std::{module} is not allowed in this layer"
                        ));
                    }
                }
            } else if token(i + 1) == Some("as") {
                out.push(format!(
                    "{path}: std is renamed, which hides what it is used for"
                ));
            }
        }
        if token(i + 1) == Some("!")
            && token(i + 2) != Some("=")
            && FORBIDDEN_MACROS.contains(&name.as_str())
        {
            out.push(format!("{path}: {name}! is not allowed in this layer"));
        }
    }
    out
}

/// Whether `::` after this token continues a path, as in `other::std`.
fn is_path_end(token: &str) -> bool {
    let keyword = [
        "use", "pub", "in", "return", "as", "mut", "let", "ref", "dyn", "impl",
    ];
    token.chars().all(|c| c.is_alphanumeric() || c == '_') && !keyword.contains(&token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_way_to_reach_the_outside_world() {
        let cases = [
            ("use std::fs;", "std::fs"),
            ("use ::std::net::TcpStream;", "std::net"),
            ("pub use std::process::Command as Run;", "std::process"),
            (
                "use std::{collections::BTreeMap, fs, path::Path};",
                "std::fs",
            ),
            (
                "use std::{path::{Path, PathBuf}, env::{self, vars}};",
                "std::env",
            ),
            (
                "use std::{\n    // why\n    io::{self, Write},\n};",
                "std::io",
            ),
            ("use std::*;", "std::*"),
            ("use std::prelude::v1::*;", "std::prelude"),
            ("fn f() { let _ = std :: fs :: read(\"x\"); }", "std::fs"),
            ("fn f() -> ::std::io::Result<()> { Ok(()) }", "std::io"),
            ("fn f() { let a = b'\\''; std::env::args(); }", "std::env"),
            ("fn f<'a>(x: &'a str) { std::os::id(); }", "std::os"),
            (
                "let s = r#\"a \"quoted\" text\"#; std::fs::read(s);",
                "std::fs",
            ),
            ("/* a /* nested */ comment */ use std::fs;", "std::fs"),
            ("use std as s;", "std is renamed"),
            ("extern crate std as s;", "std is renamed"),
            ("fn f() { println!(\"hello\"); }", "println!"),
            ("fn f() { std::dbg!(1); }", "std::dbg"),
            ("const X: &str = include_str!(\"x\");", "include_str!"),
            ("const X: &str = env! (\"HOME\");", "env!"),
        ];
        for (source, expected) in cases {
            let found = check_source("a.rs", source);
            assert!(
                found.iter().any(|v| v.contains(expected)),
                "{source}: {found:?}"
            );
        }
        let two = check_source("a.rs", "use std::{fs, env};");
        assert_eq!(two.len(), 2, "{two:?}");
    }

    #[test]
    fn allows_values_and_ignores_text() {
        for source in [
            "use std::collections::{BTreeMap, HashMap};\nuse std::{fmt, path::Path, sync::Arc};",
            "// use std::fs;\n/// Reads no `std::fs`.\n/* std::net */",
            "let a = \"std::fs \\\" std::env\"; let b = r\"std::io\"; let c = br##\"std::fs\"#\"##;",
            "let quote = '\"'; let x = other::std::fs; let y = self::std::fs;",
            "let std = 1; let z = s.std; if std != 2 {}",
            "let print = 1; if print != 2 {} assert!(true); write!(f, \"x\");",
            "fn f() -> std::time::Duration { std::time::Duration::ZERO }",
        ] {
            let found = check_source("a.rs", source);
            assert!(found.is_empty(), "{source}: {found:?}");
        }
    }

    fn krate(name: &str, rel_dir: &str, deps: &[&str], ext: &[&str]) -> Crate {
        Crate {
            name: name.into(),
            rel_dir: rel_dir.into(),
            workspace_deps: deps.iter().map(|s| s.to_string()).collect(),
            transitive_external: ext.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn accepts_allowed_edges() {
        let v = check(&[
            krate(
                "codeatlas-graph",
                "crates/domain/codeatlas-graph",
                &["codeatlas-core"],
                &[],
            ),
            krate(
                "codeatlas-runtime",
                "crates/adapters/codeatlas-runtime",
                &["codeatlas-protocol"],
                &["tokio"],
            ),
            krate(
                "codeatlas-cli",
                "crates/entrypoints/codeatlas-cli",
                &["codeatlas-storage-sqlite"],
                &[],
            ),
        ]);
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn rejects_outward_dependency() {
        let v = check(&[krate(
            "codeatlas-core",
            "crates/domain/codeatlas-core",
            &["codeatlas-storage-sqlite"],
            &[],
        )]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("codeatlas-core -> codeatlas-storage-sqlite"));
    }

    #[test]
    fn rejects_unlisted_adapter_to_adapter_edge() {
        let v = check(&[krate(
            "codeatlas-scanner-fs",
            "crates/adapters/codeatlas-scanner-fs",
            &["codeatlas-storage-sqlite"],
            &[],
        )]);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    #[test]
    fn rejects_forbidden_external_in_inner_layers() {
        let v = check(&[krate(
            "codeatlas-application",
            "crates/application/codeatlas-application",
            &[],
            &["serde", "tree-sitter-typescript"],
        )]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("tree-sitter-typescript"));
    }

    #[test]
    fn rejects_unknown_and_misplaced_crates() {
        let v = check(&[
            krate("codeatlas-mcp", "crates/adapters/codeatlas-mcp", &[], &[]),
            krate(
                "codeatlas-graph",
                "crates/adapters/codeatlas-graph",
                &["codeatlas-core"],
                &[],
            ),
        ]);
        assert_eq!(v.len(), 2, "{v:?}");
    }
}
