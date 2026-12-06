//! Language-neutral module resolution (ENG-05, ADR-0016): where a module specifier leads when
//! no compiler with the project's configuration has said so. Blueprint v1.3 §1.1 places these
//! rules in the domain. A semantic resolver's answer always outranks them
//! ([`crate::evidence`]), so they only decide for files that no semantic resolver analysed,
//! and their answers are labelled `inferred`.
//!
//! The rules follow how Node.js and TypeScript resolve specifiers, but read nothing except the
//! list of scanned source files: no `tsconfig.json`, no `package.json`, no `node_modules`.
//!
//! - **Packages.** `node:` specifiers and package names (`react`, `@scope/name/sub`; the same
//!   test as the TypeScript analyzer's) are external modules. Without the configuration, a
//!   workspace package or a `paths` alias that looks like a package name cannot be told apart
//!   from an installed package; that is why these answers are only inferred.
//! - **Relative specifiers** (`./x`, `../x`, `.`, `..`) are joined to the importing file's
//!   folder and matched against the scanned files in TypeScript's order:
//!   - `x.js`, `x.jsx`, `x.mjs` and `x.cjs` first stand for their TypeScript sources (`x.ts`
//!     then `x.tsx`; `x.tsx`; `x.mts`; `x.cts`), then for themselves;
//!   - another source extension (`x.ts`, `x.tsx`, `x.mts`, `x.cts`) stands for that file;
//!   - otherwise `x.ts`, `x.tsx`, `x.js`, `x.jsx`, then `x/index` with the same extensions.
//!
//!   A relative specifier that matches nothing is `not_found`, unless it names a kind of file
//!   that is never source (`.json`, `.css`, images, declaration files, ...), which is
//!   `unsupported`. One that climbs above the repository root is `not_found`.
//! - **Anything else** (`@/x`, `~/x`, `#x`, absolute paths) can only be resolved with the
//!   configuration, so it is `not_found`.

use std::collections::HashSet;

use crate::semantic::{ModuleTarget, UnresolvedReason};
use crate::source::RepoPath;

/// The scanned source files, for looking up candidate paths.
#[derive(Debug, Clone, Default)]
pub struct SourcePaths {
    paths: HashSet<String>,
}

impl SourcePaths {
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a RepoPath>) -> Self {
        SourcePaths {
            paths: paths.into_iter().map(|p| p.as_str().to_string()).collect(),
        }
    }

    pub fn contains(&self, path: &str) -> bool {
        self.paths.contains(path)
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// Extensions tried after an extensionless relative specifier, in TypeScript's order.
const PROBED: [&str; 4] = [".ts", ".tsx", ".js", ".jsx"];

/// Source extensions a specifier can end in.
const SOURCE: [&str; 8] = [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// File kinds that are never scanned source, so a missing match is `unsupported`. Declaration
/// files come first because they also end in a source extension.
const NEVER_SOURCE: &[&str] = &[
    ".d.ts", ".d.mts", ".d.cts", ".json", ".json5", ".css", ".scss", ".sass", ".less", ".styl",
    ".svg", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".ico", ".bmp", ".woff", ".woff2",
    ".ttf", ".otf", ".eot", ".mp3", ".mp4", ".webm", ".wav", ".wasm", ".node", ".html", ".htm",
    ".md", ".mdx", ".txt", ".csv", ".xml", ".yaml", ".yml", ".toml", ".graphql", ".gql", ".vue",
    ".svelte", ".astro",
];

/// Where `specifier`, written in the file at `importer`, leads by the rules in the module
/// documentation.
pub fn infer_module_target(
    importer: &RepoPath,
    specifier: &str,
    files: &SourcePaths,
) -> ModuleTarget {
    if specifier.starts_with("node:") {
        return ModuleTarget::External;
    }
    if is_relative(specifier) {
        return match join(importer, specifier) {
            Some((base, directory)) => probe(&base, directory, files).unwrap_or_else(|| {
                ModuleTarget::Unresolved(if never_source(specifier) {
                    UnresolvedReason::Unsupported
                } else {
                    UnresolvedReason::NotFound
                })
            }),
            None => ModuleTarget::Unresolved(UnresolvedReason::NotFound),
        };
    }
    if is_package_name(specifier) {
        ModuleTarget::External
    } else {
        ModuleTarget::Unresolved(UnresolvedReason::NotFound)
    }
}

/// A specifier a package could answer to: `name` or `@scope/name`, then any subpath. Names
/// are ASCII letters and digits, then also `.`, `_` and `-`. `@/x`, `~/x` and `#x` are not
/// package names: they are aliases that only a configuration defines.
pub fn is_package_name(specifier: &str) -> bool {
    let rest = match specifier.strip_prefix('@') {
        Some(scoped) => match scoped.split_once('/') {
            Some((scope, rest)) if is_name(scope) => rest,
            _ => return false,
        },
        None => specifier,
    };
    let name = rest.split_once('/').map_or(rest, |(name, _)| name);
    is_name(name)
}

fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// `.`, `..`, or a path starting with `./` or `../` (either slash), as TypeScript decides.
fn is_relative(specifier: &str) -> bool {
    let rest = specifier
        .strip_prefix("..")
        .or_else(|| specifier.strip_prefix('.'));
    rest.is_some_and(|r| r.is_empty() || r.starts_with(['/', '\\']))
}

/// The repository path `specifier` names from `importer`'s folder, and whether it can only be
/// a folder (it ends in a slash, `.` or `..`). `None` when it climbs above the root.
fn join(importer: &RepoPath, specifier: &str) -> Option<(String, bool)> {
    let mut segments: Vec<&str> = importer.as_str().split('/').collect();
    segments.pop();
    let mut directory = false;
    for part in specifier.split(['/', '\\']) {
        directory = matches!(part, "" | "." | "..");
        match part {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            name => segments.push(name),
        }
    }
    Some((segments.join("/"), directory))
}

fn probe(base: &str, directory: bool, files: &SourcePaths) -> Option<ModuleTarget> {
    let mut candidates: Vec<String> = Vec::new();
    let extension = SOURCE
        .iter()
        .copied()
        .filter(|e| base.ends_with(e) && base.len() > e.len())
        .max_by_key(|e| e.len());
    if !directory {
        match extension {
            Some(js @ (".js" | ".jsx" | ".mjs" | ".cjs")) => {
                let stem = &base[..base.len() - js.len()];
                let substitutes: &[&str] = match js {
                    ".js" => &[".ts", ".tsx"],
                    ".jsx" => &[".tsx"],
                    ".mjs" => &[".mts"],
                    _ => &[".cts"],
                };
                candidates.extend(substitutes.iter().map(|s| format!("{stem}{s}")));
                candidates.push(base.to_string());
            }
            Some(_) => candidates.push(base.to_string()),
            None => candidates.extend(PROBED.iter().map(|e| format!("{base}{e}"))),
        }
    }
    if directory || extension.is_none() {
        let index = if base.is_empty() {
            "index".to_string()
        } else {
            format!("{base}/index")
        };
        candidates.extend(PROBED.iter().map(|e| format!("{index}{e}")));
    }
    candidates
        .into_iter()
        .find(|c| files.contains(c))
        .and_then(|c| RepoPath::new(c).ok())
        .map(ModuleTarget::File)
}

fn never_source(specifier: &str) -> bool {
    let last = specifier.rsplit(['/', '\\']).next().unwrap_or(specifier);
    let last = last.to_ascii_lowercase();
    NEVER_SOURCE
        .iter()
        .any(|e| last.ends_with(e) && last.len() > e.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> RepoPath {
        RepoPath::new(p).unwrap()
    }

    fn files() -> SourcePaths {
        let paths = [
            "index.ts",
            "src/app.ts",
            "src/view.tsx",
            "src/legacy.js",
            "src/esm.mts",
            "src/cjs.cts",
            "src/both.ts",
            "src/both.tsx",
            "src/lib/index.ts",
            "src/ui/index.jsx",
            "src/x.service.ts",
            "src/a/b/deep.ts",
        ]
        .map(path);
        SourcePaths::new(&paths)
    }

    fn target(importer: &str, specifier: &str) -> String {
        match infer_module_target(&path(importer), specifier, &files()) {
            ModuleTarget::File(p) => p.to_string(),
            ModuleTarget::External => format!("external:{specifier}"),
            ModuleTarget::Unresolved(reason) => format!("? {reason}"),
        }
    }

    #[test]
    fn relative_specifiers_follow_typescripts_order() {
        let cases = [
            ("./app", "src/app.ts"),
            ("./view", "src/view.tsx"),
            ("./legacy", "src/legacy.js"),
            // `.js` stands for the TypeScript source first, `.ts` before `.tsx`.
            ("./app.js", "src/app.ts"),
            ("./both.js", "src/both.ts"),
            ("./view.js", "src/view.tsx"),
            ("./view.jsx", "src/view.tsx"),
            ("./legacy.js", "src/legacy.js"),
            ("./esm.mjs", "src/esm.mts"),
            ("./cjs.cjs", "src/cjs.cts"),
            ("./esm.mts", "src/esm.mts"),
            ("./both", "src/both.ts"),
            // A dot in the name is not an extension.
            ("./x.service", "src/x.service.ts"),
            ("./lib", "src/lib/index.ts"),
            ("./lib/", "src/lib/index.ts"),
            ("./ui", "src/ui/index.jsx"),
            ("./a/b/../../app", "src/app.ts"),
            (".\\app", "src/app.ts"),
            ("./a/./b/deep", "src/a/b/deep.ts"),
            ("..", "index.ts"),
            ("../index", "index.ts"),
        ];
        for (specifier, want) in cases {
            assert_eq!(target("src/main.ts", specifier), want, "{specifier}");
        }
        assert_eq!(target("src/a/b/deep.ts", "../../app"), "src/app.ts");
        assert_eq!(target("src/lib/index.ts", "."), "src/lib/index.ts");
        assert_eq!(target("src/lib/index.ts", ".."), "? not_found");
        assert_eq!(target("main.ts", "."), "index.ts");
    }

    #[test]
    fn extensions_and_index_files_are_tried_in_one_order() {
        // With all four files present the first one wins, without it the second, and so on.
        let order = ["ts", "tsx", "js", "jsx"];
        for base in ["src/x", "src/x/index"] {
            for first in 0..order.len() {
                let present: Vec<RepoPath> = order[first..]
                    .iter()
                    .map(|extension| path(&format!("{base}.{extension}")))
                    .collect();
                assert_eq!(
                    infer_module_target(&path("src/main.ts"), "./x", &SourcePaths::new(&present)),
                    ModuleTarget::File(present[0].clone()),
                    "{base}"
                );
            }
        }
        // A file wins over a folder of the same name.
        let both = [path("src/x.jsx"), path("src/x/index.ts")];
        assert_eq!(
            infer_module_target(&path("src/main.ts"), "./x", &SourcePaths::new(&both)),
            ModuleTarget::File(both[0].clone())
        );
        // In the root folder, `.ts` is a whole name, so it can be a folder.
        let hidden = [path(".ts/index.ts")];
        assert_eq!(
            infer_module_target(&path("main.ts"), "./.ts", &SourcePaths::new(&hidden)),
            ModuleTarget::File(hidden[0].clone())
        );
    }

    #[test]
    fn a_relative_specifier_that_matches_nothing_is_not_found_or_unsupported() {
        let cases = [
            ("./missing", "? not_found"),
            ("./missing.ts", "? not_found"),
            ("./app.ts/", "? not_found"),
            ("./lib/index.js/x", "? not_found"),
            ("../../../outside", "? not_found"),
            // One level above the root, where `index.ts` would match if the climb were ignored.
            ("../../index", "? not_found"),
            ("./data.json", "? unsupported"),
            ("./styles.module.CSS", "? unsupported"),
            ("./types.d.ts", "? unsupported"),
            ("./logo.svg", "? unsupported"),
            // `.json` alone is a hidden file name, not an extension.
            ("./.json", "? not_found"),
        ];
        for (specifier, want) in cases {
            assert_eq!(target("src/main.ts", specifier), want, "{specifier}");
        }
    }

    #[test]
    fn exactly_these_kinds_of_file_are_never_source() {
        // Written out, so that none can be lost or added unnoticed.
        let kinds = [
            "d.ts", "d.mts", "d.cts", "json", "json5", "css", "scss", "sass", "less", "styl",
            "svg", "png", "jpg", "jpeg", "gif", "webp", "avif", "ico", "bmp", "woff", "woff2",
            "ttf", "otf", "eot", "mp3", "mp4", "webm", "wav", "wasm", "node", "html", "htm", "md",
            "mdx", "txt", "csv", "xml", "yaml", "yml", "toml", "graphql", "gql", "vue", "svelte",
            "astro",
        ];
        assert_eq!(NEVER_SOURCE.len(), kinds.len());
        for kind in kinds {
            for specifier in [
                format!("./x.{kind}"),
                format!("./x.{}", kind.to_uppercase()),
            ] {
                assert_eq!(target("src/main.ts", &specifier), "? unsupported");
            }
            // On its own, it is the name of a hidden file.
            let hidden = format!("./.{kind}");
            assert_eq!(target("src/main.ts", &hidden), "? not_found", "{hidden}");
        }
    }

    #[test]
    fn packages_are_external_and_aliases_need_the_configuration() {
        for external in [
            "react",
            "react/jsx-runtime",
            "react/",
            "@nestjs/common",
            "@scope/name/sub/path",
            "lodash.debounce",
            "Upper_Case",
            "node:http",
            "node:fs/promises",
        ] {
            assert_eq!(
                target("src/main.ts", external),
                format!("external:{external}"),
                "{external}"
            );
        }
        for alias in [
            "@/lib/format",
            "~/lib",
            "~lib/format",
            "#internal",
            "@scope",
            "@scope/",
            "@/",
            "/abs/path",
            "C:/abs",
            "file:./x",
            "-dash",
            "",
        ] {
            assert_eq!(target("src/main.ts", alias), "? not_found", "{alias:?}");
        }
    }

    #[test]
    fn package_names_match_the_analyzers_pattern() {
        assert!(is_package_name("a"));
        assert!(is_package_name("@a/b"));
        assert!(is_package_name("a.b-c_d/e/f"));
        assert!(!is_package_name("@a"));
        assert!(!is_package_name(".a"));
        assert!(!is_package_name("_a"));
        assert!(!is_package_name("a b"));
        assert!(!is_package_name("ä"));
    }
}
