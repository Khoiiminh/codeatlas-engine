//! Shared by the ENG-04 and ENG-05 golden tests: the FND-04 fixtures, and their `edges` and
//! `unresolved` lists as one line per relationship.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

const NOT_FIXTURES: &[&str] = &["src", "tests", "target"];

/// Every fixture: its name, its `expected.json` and its repository root, sorted by name.
pub fn fixtures() -> Vec<(String, Value, PathBuf)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found: Vec<(String, Value, PathBuf)> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !NOT_FIXTURES.contains(&n.as_str()))
        .map(|name| {
            let expected: Value = serde_json::from_str(
                &fs::read_to_string(dir.join(&name).join("expected.json")).unwrap(),
            )
            .unwrap();
            let root = dir.join(&name).join(expected["root"].as_str().unwrap());
            (name, expected, root)
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    // These must exist. A new fixture is compared without a change here.
    for name in ["monorepo", "synchrostream"] {
        assert!(
            found.iter().any(|f| f.0 == name),
            "the fixture {name} is gone"
        );
    }
    found
}

/// A resolved relationship as one line: `kind from -> to at path:line`, with ` (type only)`.
pub fn resolved_key(
    kind: &str,
    from: &str,
    to: &str,
    path: &str,
    line: u32,
    type_only: bool,
) -> String {
    format!(
        "{kind} {from} -> {to} at {path}:{line}{}",
        if type_only { " (type only)" } else { "" }
    )
}

/// An unresolved relationship as one line: `kind from -> ? specifier (reason) at path:line`.
pub fn unresolved_key(
    kind: &str,
    from: &str,
    specifier: &str,
    reason: &str,
    path: &str,
    line: u32,
) -> String {
    format!("{kind} {from} -> ? {specifier} ({reason}) at {path}:{line}")
}

/// Every golden relationship as a line, with its golden `text`.
pub fn golden_keys(expected: &Value) -> Vec<(String, String)> {
    let line = |v: &Value| v["line"].as_u64().unwrap() as u32;
    let s = |v: &Value, k: &str| v[k].as_str().unwrap().to_string();
    let mut keys = Vec::new();
    for e in expected["edges"].as_array().unwrap() {
        let type_only = e.get("typeOnly").is_some_and(|t| t == true);
        keys.push((
            resolved_key(
                &s(e, "kind"),
                &s(e, "from"),
                &s(e, "to"),
                &s(e, "path"),
                line(e),
                type_only,
            ),
            s(e, "text"),
        ));
    }
    for u in expected["unresolved"].as_array().unwrap() {
        keys.push((
            unresolved_key(
                &s(u, "kind"),
                &s(u, "from"),
                &s(u, "specifier"),
                &s(u, "reason"),
                &s(u, "path"),
                line(u),
            ),
            s(u, "text"),
        ));
    }
    keys
}

/// The UTF-16 span of `text` on the given zero-based line of a fixture file, if it is there.
pub fn span_on_line(root: &Path, path: &str, line: u32, text: &str) -> Option<(u32, u32)> {
    let source = fs::read_to_string(root.join(path)).unwrap();
    let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
    let line_text = source
        .split("\r\n")
        .flat_map(|l| l.split(['\n', '\r']))
        .nth(line as usize)?;
    let at = line_text.find(text)?;
    let start = line_text[..at].encode_utf16().count() as u32;
    Some((start, start + text.encode_utf16().count() as u32))
}

/// Differences between two multisets of lines: what `want` has more of, and what `got` has
/// more of.
pub fn differences(want: &[String], got: &[String]) -> (Vec<String>, Vec<String>) {
    use std::collections::BTreeMap;
    let count = |items: &[String]| {
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for i in items {
            *m.entry(i.clone()).or_default() += 1;
        }
        m
    };
    let (w, g) = (count(want), count(got));
    let missing = w
        .iter()
        .filter(|(k, n)| g.get(*k).copied().unwrap_or(0) < **n)
        .map(|(k, n)| format!("{k} [{}x]", n - g.get(k).copied().unwrap_or(0)))
        .collect();
    let extra = g
        .iter()
        .filter(|(k, n)| w.get(*k).copied().unwrap_or(0) < **n)
        .map(|(k, n)| format!("{k} [{}x]", n - w.get(k).copied().unwrap_or(0)))
        .collect();
    (missing, extra)
}
