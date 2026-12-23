//! End-to-end CLI checks use synthetic source only. Each test cleans up its own temporary directory.
use codeatlas_application::{
    RunContext,
    storage::{GraphQuery, GraphReader, Snapshot, SnapshotStore},
};
use codeatlas_storage_sqlite::SqliteStore;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn work() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("cli01-").tempdir().unwrap()
}

#[test]
fn n01_intermediate_target_hop_is_rejected_without_execution() {
    let temp = work();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let marker = temp.path().join("executed");
    let script = temp.path().join("outside.mjs");
    std::fs::write(
        &script,
        format!(
            "import {{writeFileSync}} from 'node:fs'; writeFileSync({}, 'unsafe');",
            serde_json::to_string(marker.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    let inside = root.join("hop.mjs");
    let entry = temp.path().join("entry.mjs");
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(&script, &inside).unwrap();
        std::os::windows::fs::symlink_file(&inside, &entry).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&script, &inside).unwrap();
        std::os::unix::fs::symlink(&inside, &entry).unwrap();
    }
    for selector in ["--typescript-analyzer", "--node"] {
        let output = call(&root, &[selector, entry.to_str().unwrap(), "--json"]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{selector}: intermediate target hop must be rejected"
        );
        assert!(!marker.exists(), "no analyzer execution through target hop");
    }
}

fn s01_cli_case(kind: &str) {
    let mut locate = Command::new("node");
    locate.args(["-p", "process.execPath"]);
    let located = capture(locate);
    assert!(
        located.status.success(),
        "Node is required for S01 regressions"
    );
    let node = PathBuf::from(String::from_utf8(located.stdout).unwrap().trim());
    let mut failures = 0;
    for selector in ["--node", "--typescript-analyzer"] {
        for environment in [false, true] {
            let result = std::panic::catch_unwind(|| {
                let temp = work();
                let root = temp.path().join("repo");
                let outside = temp.path().join("outside");
                std::fs::create_dir(&root).unwrap();
                std::fs::create_dir(&outside).unwrap();
                std::fs::write(root.join("entry.ts"), "export const value = 1;").unwrap();
                std::fs::create_dir(outside.join("existing")).unwrap();
                std::fs::write(outside.join("regular"), "synthetic").unwrap();
                let marker = outside.join("executed");
                let script = outside.join("script.mjs");
                let analyzer = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../packages/typescript-analyzer/src/main.ts")
                    .canonicalize()
                    .unwrap();
                std::fs::write(&script, format!(
                "import {{writeFileSync}} from 'node:fs'; import {{pathToFileURL}} from 'node:url'; writeFileSync({}, 'ran'); await import(pathToFileURL({}).href);",
                serde_json::to_string(marker.to_str().unwrap()).unwrap(),
                serde_json::to_string(analyzer.to_str().unwrap()).unwrap(),
            )).unwrap();
                let node_copy = outside.join(if cfg!(windows) { "node.exe" } else { "node" });
                std::fs::copy(&node, &node_copy).unwrap();
                let filename = if selector == "--node" {
                    node_copy.file_name().unwrap()
                } else {
                    script.file_name().unwrap()
                };
                let prefix = match kind {
                    "missing" | "link_missing" | "inside" => "missing",
                    "regular" | "link_regular" | "child" => "regular",
                    "valid" => "existing",
                    _ => unreachable!(),
                };
                let target = if kind == "inside" {
                    PathBuf::from(prefix)
                        .join("..")
                        .join("..")
                        .join("repo")
                        .join("evil.mjs")
                } else if kind == "child" {
                    PathBuf::from(prefix).join("child")
                } else {
                    PathBuf::from(prefix).join("..").join(filename)
                };
                let candidate = if kind.starts_with("link_") {
                    let entry = outside.join("entry-link");
                    #[cfg(windows)]
                    std::os::windows::fs::symlink_file(&target, &entry).unwrap();
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&target, &entry).unwrap();
                    entry
                } else {
                    outside.join(target)
                };
                let mut args = vec![
                    "analyze".into(),
                    root.as_os_str().to_owned(),
                    "--json".into(),
                ];
                for (flag, safe, _variable) in [
                    ("--node", &node_copy, "CODEATLAS_NODE"),
                    (
                        "--typescript-analyzer",
                        &script,
                        "CODEATLAS_TYPESCRIPT_ANALYZER",
                    ),
                ] {
                    if flag == selector && environment {
                        continue;
                    } else {
                        args.push(flag.into());
                        args.push(
                            if flag == selector { &candidate } else { safe }
                                .as_os_str()
                                .to_owned(),
                        );
                    }
                }
                // Each child receives only the selected override and the safe other tool.
                let mut actual = binary();
                actual
                    .args(args)
                    .env_remove("CODEATLAS_NODE")
                    .env_remove("CODEATLAS_TYPESCRIPT_ANALYZER");
                if environment {
                    actual.env(
                        if selector == "--node" {
                            "CODEATLAS_NODE"
                        } else {
                            "CODEATLAS_TYPESCRIPT_ANALYZER"
                        },
                        &candidate,
                    );
                }
                let output = capture(actual);
                if kind == "inside" {
                    assert_eq!(
                        output.status.code(),
                        Some(2),
                        "{selector} env={environment}: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    assert!(!marker.exists());
                } else if kind == "valid" {
                    let value = json(&output, 0);
                    assert!(marker.exists(), "positive canary control must execute");
                    assert!(
                        !value["diagnostics"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|d| d["code"] == "CA2001")
                    );
                } else {
                    assert!(
                        !marker.exists(),
                        "{kind}/{selector}/env={environment}: collapsed executable ran"
                    );
                    let value = json(&output, 1);
                    assert!(
                        value["diagnostics"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|d| d["code"] == "CA2001")
                    );
                }
            });
            if result.is_err() {
                failures += 1;
            }
        }
    }
    assert_eq!(failures, 0, "all S01 flag/environment variants must pass");
}
#[test]
fn s01_missing_parent_cli() {
    s01_cli_case("missing");
}
#[test]
fn s01_regular_parent_cli() {
    s01_cli_case("regular");
}
#[test]
fn s01_link_missing_parent_cli() {
    s01_cli_case("link_missing");
}
#[test]
fn s01_link_regular_parent_cli() {
    s01_cli_case("link_regular");
}
#[test]
fn s01_regular_child_cli() {
    s01_cli_case("child");
}
#[test]
fn s01_broken_path_entering_repo_cli() {
    s01_cli_case("inside");
}
#[test]
fn s01_valid_parent_cli() {
    s01_cli_case("valid");
}

fn f1_f2_cli_case(kind: &str) {
    let mut locate = Command::new("node");
    locate.args(["-p", "process.execPath"]);
    let located = capture(locate);
    assert!(
        located.status.success(),
        "Node is required for F1/F2 regressions"
    );
    let node = PathBuf::from(String::from_utf8(located.stdout).unwrap().trim());
    let mut failures = 0;
    for selector in ["--node", "--typescript-analyzer"] {
        for environment in [false, true] {
            let result = std::panic::catch_unwind(|| {
                let temp = work();
                let root = temp.path().join("repo");
                let outside = temp.path().join("outside");
                let directory = outside.join("existing_dir");
                for path in [&root, &outside, &directory] {
                    std::fs::create_dir(path).unwrap();
                }
                std::fs::write(root.join("entry.ts"), "export const value = 1;").unwrap();
                let marker = outside.join("executed");
                let script = if kind == "valid_dot" {
                    directory.join("canary.mjs")
                } else {
                    outside.join("canary.mjs")
                };
                let analyzer = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../packages/typescript-analyzer/src/main.ts")
                    .canonicalize()
                    .unwrap();
                let source = format!(
                    "import {{writeFileSync}} from 'node:fs'; import {{pathToFileURL}} from 'node:url'; writeFileSync({}, 'ran', {{flag:'wx'}}); await import(pathToFileURL({}).href);",
                    serde_json::to_string(marker.to_str().unwrap()).unwrap(),
                    serde_json::to_string(analyzer.to_str().unwrap()).unwrap(),
                );
                std::fs::write(&script, &source).unwrap();
                std::fs::write(root.join("canary.mjs"), &source).unwrap();
                let node_copy =
                    script
                        .parent()
                        .unwrap()
                        .join(if cfg!(windows) { "node.exe" } else { "node" });
                std::fs::copy(&node, &node_copy).unwrap();
                let program = if selector == "--node" {
                    &node_copy
                } else {
                    &script
                };
                let suffix = if kind.ends_with("slash") { "/" } else { "/." };
                let candidate = if kind == "valid_dot" {
                    directory.join(".").join(program.file_name().unwrap())
                } else if kind == "no_search" {
                    std::fs::create_dir(outside.join("no-search")).unwrap();
                    outside
                        .join("no-search/..")
                        .join(program.file_name().unwrap())
                } else if kind.starts_with("inside_") {
                    let mut spelling = root.join("canary.mjs").into_os_string();
                    spelling.push(suffix);
                    PathBuf::from(spelling)
                } else if kind.starts_with("link_") {
                    let link = outside.join("terminal-link");
                    let mut target = program.file_name().unwrap().to_owned();
                    target.push(suffix);
                    #[cfg(windows)]
                    std::os::windows::fs::symlink_file(&target, &link).unwrap();
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&target, &link).unwrap();
                    assert_eq!(std::fs::read_link(&link).unwrap().as_os_str(), target);
                    link
                } else {
                    let mut spelling = program.as_os_str().to_owned();
                    spelling.push(suffix);
                    PathBuf::from(spelling)
                };
                let mut actual = binary();
                actual
                    .arg("analyze")
                    .arg(&root)
                    .arg("--json")
                    .env_remove("CODEATLAS_NODE")
                    .env_remove("CODEATLAS_TYPESCRIPT_ANALYZER");
                for (flag, variable, safe) in [
                    ("--node", "CODEATLAS_NODE", &node_copy),
                    (
                        "--typescript-analyzer",
                        "CODEATLAS_TYPESCRIPT_ANALYZER",
                        &script,
                    ),
                ] {
                    if flag == selector && environment {
                        actual.env(variable, &candidate);
                    } else {
                        actual
                            .arg(flag)
                            .arg(if flag == selector { &candidate } else { safe });
                    }
                }
                #[cfg(unix)]
                let permissions = if kind == "no_search" {
                    use std::os::unix::fs::PermissionsExt;
                    let blocked = outside.join("no-search");
                    let original = std::fs::metadata(&blocked).unwrap().permissions();
                    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o600))
                        .unwrap();
                    Some((blocked, original))
                } else {
                    None
                };
                let output = capture(actual);
                #[cfg(unix)]
                if let Some((blocked, original)) = permissions {
                    let probe = std::fs::symlink_metadata(blocked.join("."));
                    std::fs::set_permissions(blocked, original).unwrap();
                    assert_eq!(
                        probe.unwrap_err().kind(),
                        std::io::ErrorKind::PermissionDenied
                    );
                }
                if kind == "valid_dot" {
                    let value = json(&output, 0);
                    assert!(
                        marker.exists(),
                        "non-terminal dot must run the positive canary"
                    );
                    assert!(
                        !value["diagnostics"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|d| d["code"] == "CA2001")
                    );
                } else {
                    assert!(
                        !marker.exists(),
                        "{kind}/{selector}/env={environment}: canary executed"
                    );
                    if kind.starts_with("inside_") || kind == "no_search" {
                        assert_eq!(
                            output.status.code(),
                            Some(2),
                            "{kind}/{selector}/env={environment}: {}",
                            String::from_utf8_lossy(&output.stderr)
                        );
                    } else {
                        let value = json(&output, 1);
                        assert!(
                            value["diagnostics"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|d| d["code"] == "CA2001")
                        );
                    }
                }
            });
            if result.is_err() {
                failures += 1;
            }
        }
    }
    assert_eq!(
        failures, 0,
        "all F1/F2 selector and environment variants must pass"
    );
}

#[test]
fn f1_terminal_slash_cli() {
    f1_f2_cli_case("slash");
}

#[test]
fn f1_terminal_dot_cli() {
    f1_f2_cli_case("dot");
}

#[test]
fn f1_link_terminal_slash_cli() {
    f1_f2_cli_case("link_slash");
}

#[test]
fn f1_link_terminal_dot_cli() {
    f1_f2_cli_case("link_dot");
}

#[test]
fn f1_inside_terminal_slash_cli() {
    f1_f2_cli_case("inside_slash");
}

#[test]
fn f1_inside_terminal_dot_cli() {
    f1_f2_cli_case("inside_dot");
}

#[test]
fn f1_non_terminal_dot_cli() {
    f1_f2_cli_case("valid_dot");
}

#[cfg(unix)]
#[test]
fn f2_native_search_permission_cli() {
    f1_f2_cli_case("no_search");
}

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_codeatlas"))
}
fn capture(mut command: Command) -> Output {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut v = Vec::new();
        stdout.read_to_end(&mut v).unwrap();
        v
    });
    let err = std::thread::spawn(move || {
        let mut v = Vec::new();
        stderr.read_to_end(&mut v).unwrap();
        v
    });
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("synthetic CLI test exceeded 45 seconds");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}
fn call(root: &Path, args: &[&str]) -> Output {
    let mut command = binary();
    command.arg("analyze").arg(root).args(args);
    capture(command)
}
fn json(output: &Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("stdout is one JSON result")
}
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/synchrostream/repo")
        .canonicalize()
        .unwrap()
}

// Both fixtures own the persisted file inventory. The TypeScript analyzer's
// scripts/check-fixtures.ts (npm run check:fixtures) compares facts that the
// snapshot does not store: exact name lines (symbolKey), local import
// spelling (moduleKey), and raw TypeScript codes (diagnosticKeys).
fn check_file_inventory(root: &Path, snapshot: &Snapshot) -> Value {
    let golden: Value = serde_json::from_slice(
        &std::fs::read(root.parent().unwrap().join("expected.json")).unwrap(),
    )
    .unwrap();
    let mut expected: Vec<_> = golden["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    let mut saved: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|node| node.kind == "file")
        .map(|node| {
            let path = node.location.as_ref().unwrap().path.as_str();
            assert_eq!(node.id, format!("file:{path}"));
            path
        })
        .collect();
    expected.sort_unstable();
    saved.sort_unstable();
    assert_eq!(
        saved, expected,
        "saved file identities for {}",
        golden["fixture"]
    );
    assert_eq!(snapshot.info.stats.files, expected.len() as u64);
    golden
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
struct SemanticSite<'a> {
    kind: &'a str,
    source: &'a str,
    target: Option<&'a str>,
    unresolved: Option<(&'a str, &'a str)>,
    path: &'a str,
    line: u64,
    type_only: bool,
}

// The fixture checker derives exact spans from source using independent
// compiler rules. Compare both analyzers against it, including repeated sites.
fn check_published_locations(root: &Path, snapshot: &Snapshot) {
    let package =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/typescript-analyzer");
    let mut command =
        Command::new(std::env::var_os("CODEATLAS_NODE").unwrap_or_else(|| "node".into()));
    command
        .current_dir(package)
        .args(["scripts/check-fixtures.ts", "--locations"])
        .arg(root.parent().unwrap().file_name().unwrap());
    let output = capture(command);
    let expected = json(&output, 0);
    let mut expected: Vec<_> = expected
        .as_array()
        .unwrap()
        .iter()
        .map(Value::to_string)
        .collect();
    let mut saved = Vec::new();
    for edge in &snapshot.edges {
        let to = edge
            .target
            .as_deref()
            .unwrap_or_else(|| &edge.unresolved.as_ref().unwrap().specifier);
        for item in &edge.evidence {
            let loc = &item.location;
            let range = &loc.range;
            saved.push(
                serde_json::json!([
                    item.kind,
                    edge.kind,
                    edge.source,
                    to,
                    item.detail.as_deref() == Some("Type-only: erased at run time."),
                    loc.path,
                    range.start.line,
                    range.start.character,
                    range.end.line,
                    range.end.character
                ])
                .to_string(),
            );
        }
    }
    expected.sort_unstable();
    saved.sort_unstable();
    for i in 0..saved.len().max(expected.len()) {
        assert_eq!(
            saved.get(i),
            expected.get(i),
            "published evidence range at index {i}"
        );
    }
}

fn check_semantic_sites(root: &Path, snapshot: &Snapshot, golden: &Value) {
    let mut expected = Vec::new();
    for entry in golden["edges"]
        .as_array()
        .unwrap()
        .iter()
        .chain(golden["unresolved"].as_array().unwrap())
    {
        let target = entry["to"].as_str();
        // A local target stores the resolved file. External modules keep the
        // original specifier as the target node's name.
        if let Some(id) = target.filter(|id| id.starts_with("external:")) {
            let module = snapshot
                .nodes
                .iter()
                .find(|node| node.id == id && node.kind == "external_module")
                .expect("saved external module");
            assert_eq!(
                module.name,
                entry["specifier"].as_str().unwrap(),
                "saved external module specifier for {id}"
            );
        }
        expected.push(SemanticSite {
            kind: entry["kind"].as_str().unwrap(),
            source: entry["from"].as_str().unwrap(),
            target,
            unresolved: target.is_none().then(|| {
                (
                    entry["specifier"].as_str().unwrap(),
                    entry["reason"].as_str().unwrap(),
                )
            }),
            path: entry["path"].as_str().unwrap(),
            line: entry["line"].as_u64().unwrap(),
            type_only: entry["typeOnly"] == true,
        });
    }

    // Containment comes from the declaration owner, independently of the
    // production publisher. Compare every occurrence, including file scope.
    let mut owners = Vec::new();
    for symbol in golden["symbols"].as_array().unwrap() {
        let path = symbol["path"].as_str().unwrap();
        let parent = symbol["parent"]
            .as_str()
            .map_or_else(|| format!("file:{path}"), str::to_owned);
        owners.push((parent, symbol["id"].as_str().unwrap(), path));
    }
    let mut contains = Vec::new();
    let mut saved = Vec::new();
    for edge in &snapshot.edges {
        if edge.kind == "contains" {
            let [site] = edge.evidence.as_slice() else {
                panic!("expected one containment record for {}", edge.id);
            };
            assert_eq!(
                (site.kind.as_str(), site.analyzer.as_str()),
                ("syntactic", "tree-sitter")
            );
            contains.push((
                edge.source.clone(),
                edge.target.as_deref().unwrap(),
                site.location.path.as_str(),
            ));
            continue;
        }
        let module = matches!(edge.kind.as_str(), "imports" | "exports");
        let mut corroboration = Vec::new();
        let mut compiler = Vec::new();
        for evidence in &edge.evidence {
            let key = (&evidence.location, &evidence.detail);
            match (evidence.kind.as_str(), evidence.analyzer.as_str()) {
                ("semantic", "typescript") => compiler.push(key),
                ("syntactic", "tree-sitter") if module => corroboration.push(key),
                _ => panic!("unexpected evidence on {}", edge.id),
            }
        }
        if module {
            assert_eq!(
                corroboration, compiler,
                "parser corroboration for {}",
                edge.id
            );
        }
        let before = saved.len();
        for site in edge.evidence.iter().filter(|ev| ev.kind == "semantic") {
            saved.push(SemanticSite {
                kind: &edge.kind,
                source: &edge.source,
                target: edge.target.as_deref(),
                unresolved: edge
                    .unresolved
                    .as_ref()
                    .map(|u| (u.specifier.as_str(), u.reason.as_str())),
                path: &site.location.path,
                line: u64::from(site.location.range.start.line) + 1,
                type_only: site.detail.as_deref() == Some("Type-only: erased at run time."),
            });
        }
        assert!(saved.len() > before, "no semantic evidence for {}", edge.id);
    }
    owners.sort_unstable();
    contains.sort_unstable();
    assert_eq!(contains, owners, "published containment");
    // An edge can have several sites, even repeated uses on the same line.
    // Sorting keeps those repetitions and exposes both missing and extra sites.
    expected.sort_unstable();
    saved.sort_unstable();
    for i in 0..saved.len().max(expected.len()) {
        assert_eq!(
            saved.get(i),
            expected.get(i),
            "saved semantic evidence sites at index {i}"
        );
    }
    check_published_locations(root, snapshot);
}

#[test]
fn real_analysis_roundtrip_counts_evidence_and_worker_determinism() {
    let temp = work();
    let dir = temp.path();
    let db = dir.join("store.sqlite");
    let root = fixture();
    let run = RunContext::detached();
    let mut snapshots = Vec::new();
    for workers in ["1", "4"] {
        let output = call(
            &root,
            &["--db", db.to_str().unwrap(), "--json", "--workers", workers],
        );
        let value = json(&output, 0);
        assert_eq!(value["snapshot"]["status"], "complete");
        assert_eq!(value["diagnosticsTruncated"], false);
        let store = SqliteStore::open(&db).unwrap();
        let s = store
            .get(value["snapshot"]["snapshotId"].as_str().unwrap(), &run)
            .unwrap();
        assert_eq!(s.info.repository.remote_url, None);
        assert_eq!(s.info.source.commit, None);
        assert_eq!(s.info.source.dirty, None);
        assert_eq!(s.info.stats.nodes, s.nodes.len() as u64);
        assert_eq!(s.info.stats.edges, s.edges.len() as u64);
        assert_eq!(value["snapshot"]["stats"]["files"], s.info.stats.files);
        assert_eq!(value["snapshot"]["stats"]["nodes"], s.nodes.len() as u64);
        assert_eq!(value["snapshot"]["stats"]["edges"], s.edges.len() as u64);
        let unresolved = s.edges.iter().filter(|e| e.unresolved.is_some()).count() as u64;
        assert!(
            unresolved > 0 && unresolved < s.info.stats.edges,
            "fixture has distinct nonzero resolved and unresolved edge counts"
        );
        assert_eq!(
            value["snapshot"]["stats"]["unresolvedEdges"], unresolved,
            "public unresolved count"
        );
        assert_eq!(
            value["snapshot"]["stats"]["diagnostics"],
            s.diagnostics.len() as u64
        );
        let golden = check_file_inventory(&root, &s);
        assert_eq!(
            s.nodes.len(),
            golden["files"].as_array().unwrap().len()
                + golden["symbols"].as_array().unwrap().len()
                + golden["externalModules"].as_array().unwrap().len()
        );
        for symbol in golden["symbols"].as_array().unwrap() {
            let found = s
                .nodes
                .iter()
                .find(|n| n.id == symbol["id"].as_str().unwrap())
                .expect("golden symbol retained");
            assert_eq!(found.kind, symbol["kind"].as_str().unwrap());
            assert_eq!(found.name, symbol["name"].as_str().unwrap());
            assert_eq!(found.exported, symbol["exported"].as_bool());
            assert_eq!(
                found.location.as_ref().unwrap().path,
                symbol["path"].as_str().unwrap()
            );
            // The oracle names the declaration's name line. Stored locations span
            // the whole declaration, including decorators before a class name.
            let range = &found.location.as_ref().unwrap().range;
            let name_line = symbol["line"].as_u64().unwrap() - 1;
            assert!(
                u64::from(range.start.line) <= name_line && name_line <= u64::from(range.end.line),
                "golden name line belongs to its declaration"
            );
        }
        check_semantic_sites(&root, &s, &golden);
        assert!(!s.nodes.is_empty());
        assert!(s.edges.iter().all(|e| !e.evidence.is_empty()));
        assert!(
            s.edges
                .iter()
                .any(|e| e.evidence.iter().any(|p| p.kind == "semantic"))
        );
        let query = GraphQuery {
            kind: "find_symbols".into(),
            text: Some(String::new()),
            node_id: None,
            edge_kinds: None,
            depth: None,
            limit: None,
        };
        let result = store.query(&s.info.snapshot_id, &query, &run).unwrap();
        assert!(!result.nodes.is_empty());
        snapshots.push(s);
    }
    assert_eq!(snapshots[0].nodes, snapshots[1].nodes);
    assert_eq!(snapshots[0].edges, snapshots[1].edges);
    assert_eq!(snapshots[0].diagnostics, snapshots[1].diagnostics);
    assert_eq!(snapshots[0].info.source, snapshots[1].info.source);
    assert_eq!(
        snapshots[0].info.config_fingerprint,
        snapshots[1].info.config_fingerprint
    );
    assert_eq!(snapshots[0].info.repository, snapshots[1].info.repository);
    assert_ne!(snapshots[0].info.snapshot_id, snapshots[1].info.snapshot_id);
    assert!(
        !root.join(".codeatlas").exists(),
        "explicit DB must not create target default directory"
    );
}

#[test]
fn defaults_ignore_policy_human_output_and_missing_node_degradation() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.ts"), "export function hello() {}\n").unwrap();
    std::fs::create_dir(root.join("generated")).unwrap();
    std::fs::write(root.join("generated/b.ts"), "export const hidden = 1;\n").unwrap();
    let missing = dir.join("missing-node");
    let output = call(
        &root,
        &[
            "--node",
            missing.to_str().unwrap(),
            "--ignore-dir",
            "generated",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Saved complete snapshot"));
    assert!(text.contains("Engine degradation: YES"));
    let store = SqliteStore::open(root.join(".codeatlas/snapshots.sqlite")).unwrap();
    let all = store.list(None, None, &RunContext::detached()).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].stats.files, 1);
    let s = store
        .get(&all[0].snapshot_id, &RunContext::detached())
        .unwrap();
    assert!(s.diagnostics.iter().any(|d| d.code == "CA2001"));
    assert_eq!(
        std::fs::read_to_string(root.join("a.ts")).unwrap(),
        "export function hello() {}\n"
    );
    assert!(!root.join(".gitignore").exists());
}

#[test]
fn invalid_input_and_storage_failure_do_not_expose_arguments() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    for args in [
        vec!["--workers", "0"],
        vec!["--ignore-path", "../SECRET-host"],
        vec!["--ignore-dir", "../SECRET-host"],
    ] {
        let output = call(&root, &args);
        assert_eq!(output.status.code(), Some(2));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("SECRET-host"));
    }
    let missing = dir.join("SECRET-host");
    let output = call(&missing, &["--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("SECRET-host"));
    let file = dir.join("not-directory");
    std::fs::write(&file, "occupied").unwrap();
    let output = call(
        &root,
        &["--db", file.join("store.sqlite").to_str().unwrap()],
    );
    assert_eq!(output.status.code(), Some(3));
    assert!(!root.join(".codeatlas").exists());
    for flag in ["--help", "--version"] {
        assert!(binary().arg(flag).output().unwrap().status.success());
    }
}

#[test]
fn raw_analyzer_payloads_never_reach_console_json_or_sqlite() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.ts"), "export const value = 1;\n").unwrap();
    let script = dir.join("fake.mjs");
    std::fs::write(
        &script,
        r#"import { writeFileSync, writeSync } from 'node:fs';
const bytes = Buffer.from('SECRET-PAYLOAD /private/host/source.ts');
if (writeSync(2, bytes) === bytes.length) {
    writeFileSync(new URL('./emitted', import.meta.url), 'sent', {flag:'wx'});
}
process.exit(1);
"#,
    )
    .unwrap();
    let db = dir.join("store.sqlite");
    let output = call(
        &root,
        &[
            "--db",
            db.to_str().unwrap(),
            "--json",
            "--typescript-analyzer",
            script.to_str().unwrap(),
        ],
    );
    let value = json(&output, 1);
    assert_eq!(
        std::fs::read(dir.join("emitted")).expect("fake analyzer wrote the payload to stderr"),
        b"sent"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("SECRET-PAYLOAD"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("SECRET-PAYLOAD"));
    assert!(!String::from_utf8_lossy(&std::fs::read(&db).unwrap()).contains("SECRET-PAYLOAD"));
    let store = SqliteStore::open(&db).unwrap();
    let s = store
        .get(
            value["snapshot"]["snapshotId"].as_str().unwrap(),
            &RunContext::detached(),
        )
        .unwrap();
    assert_eq!(s.diagnostics[0].code, "CA2001");
    assert!(s.diagnostics[0].message.contains("Raw detail withheld"));
    // An explicitly selected executable inside the target is rejected without execution.
    let target_script = root.join("untrusted.mjs");
    std::fs::write(&target_script, "throw new Error('NEVER-RUN');").unwrap();
    let output = call(
        &root,
        &[
            "--db",
            db.to_str().unwrap(),
            "--typescript-analyzer",
            target_script.to_str().unwrap(),
        ],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        store
            .list(None, None, &RunContext::detached())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn project_diagnostics_exit_zero_are_capped_only_in_output_and_all_are_stored() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    let script = dir.join("problems.mjs");
    std::fs::write(
        &script,
        r#"
for await (const chunk of process.stdin) { /* consume request */ }
const send = x => process.stdout.write(JSON.stringify(x) + '\n');
send({type:'hello', protocol:2});
for (let i=0; i<1005; i++) send({type:'problem', message:'SECRET-CONFIG /private/source.ts'});
send({type:'done', peakRssBytes:0});
"#,
    )
    .unwrap();
    let db = dir.join("all.sqlite");
    let output = call(
        &root,
        &[
            "--db",
            db.to_str().unwrap(),
            "--json",
            "--typescript-analyzer",
            script.to_str().unwrap(),
        ],
    );
    let value = json(&output, 0);
    assert_eq!(value["diagnostics"].as_array().unwrap().len(), 1000);
    assert_eq!(value["diagnosticsTruncated"], true);
    assert_eq!(value["snapshot"]["stats"]["diagnostics"], 1005);
    assert!(!String::from_utf8_lossy(&output.stderr).contains("SECRET-CONFIG"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("SECRET-CONFIG"));
    let store = SqliteStore::open(&db).unwrap();
    let s = store
        .get(
            value["snapshot"]["snapshotId"].as_str().unwrap(),
            &RunContext::detached(),
        )
        .unwrap();
    assert_eq!(s.diagnostics.len(), 1005);
    assert!(
        s.diagnostics
            .iter()
            .all(|d| d.code == "CA2002" && !d.message.contains("SECRET-CONFIG"))
    );
    assert!(!String::from_utf8_lossy(&std::fs::read(&db).unwrap()).contains("SECRET-CONFIG"));
}

#[test]
fn monorepo_and_source_diagnostics_remain_successful_and_repository_override_is_stable() {
    let temp = work();
    let dir = temp.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/monorepo/repo")
        .canonicalize()
        .unwrap();
    let db = dir.join("mono.sqlite");
    let output = call(
        &root,
        &[
            "--db",
            db.to_str().unwrap(),
            "--json",
            "--repository",
            "synthetic-monorepo",
        ],
    );
    let value = json(&output, 0);
    assert_eq!(
        value["snapshot"]["repository"]["name"],
        "synthetic-monorepo"
    );
    let snapshot = SqliteStore::open(&db)
        .unwrap()
        .get(
            value["snapshot"]["snapshotId"].as_str().unwrap(),
            &RunContext::detached(),
        )
        .unwrap();
    let golden = check_file_inventory(&root, &snapshot);
    check_semantic_sites(&root, &snapshot, &golden);
    let root = dir.join("broken");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.ts"), "export function broken( {\n").unwrap();
    let output = call(&root, &["--json"]);
    let value = json(&output, 0);
    assert!(
        value["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "CA1001")
    );
}

#[test]
fn default_database_does_not_follow_a_repository_supplied_directory_link() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("repo");
    let outside = dir.join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&outside, root.join(".codeatlas")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join(".codeatlas")).unwrap();
    let output = call(&root, &[]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "default DB must reject target-supplied links"
    );
    assert!(
        !outside.join("snapshots.sqlite").exists(),
        "no write through target's link"
    );
}

#[test]
fn target_local_analyzer_alias_is_rejected_before_execution() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    let marker = dir.join("executed");
    let outside = dir.join("outside.mjs");
    std::fs::write(
        &outside,
        format!(
            "import {{writeFileSync}} from 'node:fs'; writeFileSync({}, 'unsafe');\n",
            serde_json::to_string(marker.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    let link = root.join("analyzer.mjs");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&outside, &link).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let output = call(&root, &["--typescript-analyzer", link.to_str().unwrap()]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "target-local aliases are not trusted installations"
    );
    assert!(!marker.exists(), "target-local selection must not execute");
}

#[test]
fn a1_s01_memory_database_is_invalid_and_file_backed_publication_persists() {
    let temp = work();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    for selector in [":memory:", "", "  ", "file:synthetic?mode=memory"] {
        let output = call(&root, &["--db", selector, "--json"]);
        assert_eq!(output.status.code(), Some(2), "selector {selector:?}");
        assert!(
            output.stdout.is_empty(),
            "invalid selector publishes no result"
        );
    }
    let db = temp.path().join("persist.sqlite");
    let value = json(&call(&root, &["--db", db.to_str().unwrap(), "--json"]), 0);
    let store = SqliteStore::open(&db).unwrap();
    assert_eq!(
        store
            .get(
                value["snapshot"]["snapshotId"].as_str().unwrap(),
                &RunContext::detached()
            )
            .unwrap()
            .info
            .status,
        "complete"
    );
}

#[test]
fn a1_p04_environment_overrides_discovery_without_flags() {
    let temp = work();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    for variable in ["CODEATLAS_TYPESCRIPT_ANALYZER", "CODEATLAS_NODE"] {
        let mut command = binary();
        command
            .arg("analyze")
            .arg(&root)
            .arg("--json")
            .env(variable, temp.path().join("missing-trusted-tool"));
        let value = json(&capture(command), 1);
        assert!(
            value["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "CA2001"),
            "{variable}"
        );
    }
}

#[test]
fn a1_s10_aliased_root_rejects_target_local_aliases_without_execution() {
    let temp = work();
    let dir = temp.path();
    let root = dir.join("real");
    let outside = dir.join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let alias = dir.join("root-alias");
    let target_local = root.join("tool-alias");
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(&root, &alias).unwrap();
        std::os::windows::fs::symlink_dir(&outside, &target_local).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        std::os::unix::fs::symlink(&outside, &target_local).unwrap();
    }
    let marker = outside.join("executed");
    std::fs::write(
        outside.join("analyzer.mjs"),
        format!(
            "(await import('node:fs')).writeFileSync({}, 'unsafe');\n",
            serde_json::to_string(marker.to_str().unwrap()).unwrap(),
        ),
    )
    .unwrap();
    let candidate = alias.join("tool-alias/analyzer.mjs");
    for (option, environment) in [
        ("--typescript-analyzer", "CODEATLAS_TYPESCRIPT_ANALYZER"),
        ("--node", "CODEATLAS_NODE"),
    ] {
        for use_environment in [false, true] {
            let mut command = binary();
            command.arg("analyze").arg(&alias);
            if use_environment {
                command.env(environment, &candidate);
            } else {
                command.arg(option).arg(&candidate);
            }
            assert_eq!(
                capture(command).status.code(),
                Some(2),
                "{option}, env={use_environment}"
            );
            assert!(!marker.exists(), "a rejected analyzer must never execute");
        }
    }
}

#[test]
fn a1_s05_broken_output_preserves_committed_exit_and_snapshot() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let temp = work();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let db = temp.path().join("saved.sqlite");
    let mut child = binary()
        .arg("analyze")
        .arg(&root)
        .arg("--db")
        .arg(&db)
        .arg("--node")
        .arg(temp.path().join("missing-node"))
        .arg("--json")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    drop(child.stderr.take());
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("closed-output synthetic CLI exceeded deadline");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let store = SqliteStore::open(&db).unwrap();
    assert_eq!(
        store
            .list(None, None, &RunContext::detached())
            .unwrap()
            .len(),
        1,
        "publication committed"
    );
    assert_eq!(
        status.code(),
        Some(1),
        "output failure must preserve committed degradation exit"
    );
}

fn closed_streams(mut command: Command) -> std::process::ExitStatus {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    drop(child.stderr.take());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("closed-stream CLI timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a1_s05_clean_commit_help_version_and_errors_tolerate_closed_streams() {
    let temp = work();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let db = temp.path().join("saved.sqlite");
    let mut command = binary();
    command
        .arg("analyze")
        .arg(&root)
        .arg("--db")
        .arg(&db)
        .arg("--json");
    assert_eq!(closed_streams(command).code(), Some(0));
    let store = SqliteStore::open(&db).unwrap();
    assert_eq!(
        store
            .list(None, None, &RunContext::detached())
            .unwrap()
            .len(),
        1
    );
    drop(store);
    for (argument, code) in [
        ("--help", 0),
        ("--version", 0),
        ("--invalid-synthetic-option", 2),
    ] {
        let mut command = binary();
        command.arg(argument);
        assert_eq!(closed_streams(command).code(), Some(code), "{argument}");
    }
}

#[test]
fn a1_s02_premature_analyzer_exit_always_publishes_degradation() {
    let temp = work();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let script = temp.path().join("premature.mjs");
    std::fs::write(
        &script,
        r#"
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {createHash} from 'node:crypto';
const chunks=[];
for await (const c of process.stdin) chunks.push(c);
const request=JSON.parse(Buffer.concat(chunks).toString());
const send=m=>process.stdout.write(JSON.stringify(m)+String.fromCharCode(10));
send({type:'hello',protocol:2});
for (const {path} of request.files) send({type:'file',path,
    sha256:createHash('sha256').update(readFileSync(join(request.root,path))).digest('hex'),
    modules:[],references:[]});
// Deliberately no Done: even a zero exit status is premature.
"#,
    )
    .unwrap();
    for with_source in [false, true] {
        if with_source {
            std::fs::write(root.join("a.ts"), "export const x = 1;\n").unwrap();
        }
        let value = json(
            &call(
                &root,
                &["--typescript-analyzer", script.to_str().unwrap(), "--json"],
            ),
            1,
        );
        assert!(
            value["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "CA2001")
        );
        assert_eq!(value["snapshot"]["status"], "complete");
        assert_eq!(value["snapshot"]["stats"]["files"], u64::from(with_source));
    }
}

#[test]
fn analyzer_directory_is_never_a_script() {
    let tmp = work();
    let root = tmp.path().join("repo");
    let dir = tmp.path().join("package");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(root.join("a.ts"), "export const value = 1;").unwrap();
    for suffix in ["", "/", "/."] {
        let arg = format!("{}{suffix}", dir.display());
        let output = call(&root, &["--typescript-analyzer", &arg]);
        assert_eq!(output.status.code(), Some(2), "{arg}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("directory"));
    }
}

#[test]
fn omitted_syntax_errors_keep_the_file_and_limitation_on_reopen() {
    let tmp = work();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("broken.ts"), "const = ;\n".repeat(150)).unwrap();
    let db = tmp.path().join("syntax.sqlite");
    let output = call(&root, &["--json", "--db", db.to_str().unwrap()]);
    let result = json(&output, 0);
    let diagnostics = result["diagnostics"].as_array().unwrap();
    assert!(diagnostics.iter().any(|d| d["code"] == "CA1001"
        && d["location"]["path"] == "broken.ts"
        && d["message"].as_str().unwrap().contains("omitted")));
    let saved = SqliteStore::open(&db)
        .unwrap()
        .get(
            result["snapshot"]["snapshotId"].as_str().unwrap(),
            &RunContext::detached(),
        )
        .unwrap();
    assert!(saved.diagnostics.iter().any(|d| d.code == "CA1001"
        && d.location.as_ref().unwrap().path == "broken.ts"
        && d.message.contains("omitted")));
}
