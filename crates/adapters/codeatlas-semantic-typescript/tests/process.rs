//! ADR-0015: how the adapter handles the analyzer process, with small fake analyzers written in
//! JavaScript: version checks, crashes, invalid output, a stuck analyzer, cancellation and
//! progress. The real analyzer is tested in `analyzer.rs`.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use codeatlas_application::{
    CancelFlag, NeverCancelled, NoProgress, Phase, Progress, ProgressReporter, RunContext,
    SemanticError, SemanticFailureReason, SemanticOutput, SemanticResolver,
};
use codeatlas_semantic_typescript::{AnalyzerCommand, AnalyzerSettings, TypeScriptResolver};
use support::{node, sources};
use tempfile::TempDir;

const HASH: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// A fake analyzer: `body` runs after it has read the request into `request`.
fn fake(dir: &TempDir, body: &str) -> PathBuf {
    let script = dir.path().join("fake.mjs");
    let text = format!(
        "const send = (m) => process.stdout.write(JSON.stringify(m) + \"\\n\");\n\
         const file = (path) => send({{ type: \"file\", path, sha256: \"{HASH}\", modules: [], references: [] }});\n\
         const chunks = [];\n\
         for await (const c of process.stdin) chunks.push(c);\n\
         const request = JSON.parse(Buffer.concat(chunks).toString());\n\
         {body}\n"
    );
    fs::write(&script, text).unwrap();
    script
}

fn resolver(node: &Path, script: &Path) -> TypeScriptResolver {
    TypeScriptResolver::new(AnalyzerCommand::node(node, script))
}

fn resolve(resolver: &TypeScriptResolver) -> Result<SemanticOutput, SemanticError> {
    resolver.resolve(
        Path::new("."),
        &sources(&["a.ts", "b.ts", "c.ts"]),
        &RunContext::detached(),
    )
}

const HELLO: &str = "send({ type: \"hello\", protocol: 2 });";

#[cfg(unix)]
#[test]
fn bare_runtime_uses_parent_path_without_passing_it_to_the_analyzer() {
    use std::os::unix::fs::symlink;
    use std::process::Command;

    // Give just this test a private PATH without racing other tests in the process.
    const CHILD: &str = "CODEATLAS_TEST_PATH_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let dir = tempfile::tempdir().unwrap();
        let script = fake(
            &dir,
            r#"if ("PATH" in process.env || "NODE_OPTIONS" in process.env) process.exit(20);
               send({ type: "hello", protocol: 2 });
               for (const entry of request.files) file(entry.path);
               send({ type: "done", peakRssBytes: 1 });"#,
        );
        let output = resolve(&resolver(Path::new("fixture-node"), &script)).unwrap();
        assert_eq!(output.files.len(), 3);
        assert_eq!(output.failure, None);
        return;
    }

    let Some(node) = node() else { return };
    let executable = Command::new(node)
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(executable.status.success());
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    symlink("/bin/false", repo.join("fixture-node")).unwrap();
    let runtime = String::from_utf8(executable.stdout).unwrap();
    symlink(runtime.trim_end(), dir.path().join("fixture-node")).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bare_runtime_uses_parent_path_without_passing_it_to_the_analyzer",
        ])
        .current_dir(&repo)
        .env(CHILD, "1")
        .env(
            "PATH",
            std::env::join_paths([repo.as_path(), dir.path()]).unwrap(),
        )
        .env("NODE_OPTIONS", "--no-warnings")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
}

#[test]
fn n03_large_fatal_and_stderr_keep_detail_once_for_many_unreported_files() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<_> = (0..1000).map(|i| format!("file{i}.ts")).collect();
    let files = sources(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for body in [
        format!("{HELLO} send({{type:'fatal', message:'RAW_PAYLOAD'.repeat(16000)}});"),
        format!("{HELLO} process.stderr.write('RAW_PAYLOAD'.repeat(16000)); process.exitCode=1;"),
    ] {
        let script = fake(&dir, &body);
        let output = resolver(&node, &script)
            .resolve(dir.path(), &files, &RunContext::detached())
            .unwrap();
        assert_eq!(output.failed.len(), 1000);
        let detail = output
            .failure
            .as_ref()
            .expect("premature stop remains a run-level failure");
        assert!(detail.len() <= 1024);
        assert!(output.failed.iter().all(|file| matches!(&file.reason, SemanticFailureReason::AnalyzerFailed(message) if message.len() <= 192 && !message.contains("RAW_PAYLOAD"))));
    }
}

/// A stall timeout for tests. It also covers starting Node, so it must be long enough for a busy
/// machine: with 0.5 s, this test failed in some parallel runs (ADR-0017).
const STALL: Duration = Duration::from_secs(4);

fn impatient(resolver: TypeScriptResolver) -> TypeScriptResolver {
    resolver.with_settings(AnalyzerSettings {
        stall_timeout: STALL,
        ..AnalyzerSettings::default()
    })
}

fn failed_with(output: &SemanticOutput, needle: &str) -> Vec<String> {
    output
        .failed
        .iter()
        .map(|f| {
            let SemanticFailureReason::AnalyzerFailed(message) = &f.reason else {
                panic!("{f:?}");
            };
            assert!(message.contains(needle), "{message:?} lacks {needle:?}");
            f.path.to_string()
        })
        .collect()
}

#[test]
fn a_missing_runtime_is_unavailable() {
    let resolver = TypeScriptResolver::new(AnalyzerCommand::node(
        "codeatlas-no-such-runtime",
        "main.ts",
    ));
    let Err(SemanticError::Unavailable(message)) = resolve(&resolver) else {
        panic!("expected Unavailable");
    };
    assert!(message.contains("could not start"), "{message}");
}

#[test]
fn another_protocol_version_is_unavailable() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(&dir, "send({ type: \"hello\", protocol: 99 });");
    let Err(SemanticError::Unavailable(message)) = resolve(&resolver(&node, &script)) else {
        panic!("expected Unavailable");
    };
    assert!(message.contains("protocol 99"), "{message}");
}

#[test]
fn an_analyzer_that_fails_to_start_is_unavailable_with_its_stderr() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("broken.mjs");
    fs::write(
        &script,
        "console.error('Cannot find package typescript'); process.exit(3);",
    )
    .unwrap();
    let Err(SemanticError::Unavailable(message)) = resolve(&resolver(&node, &script)) else {
        panic!("expected Unavailable");
    };
    assert!(
        message.contains("exited before it started") && message.contains("typescript"),
        "{message}"
    );
}

#[test]
fn a_crash_keeps_what_was_reported_and_fails_the_rest() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!(
            "{HELLO} file(\"a.ts\"); console.error(\"heap out of memory\"); process.exit(134);"
        ),
    );
    let output = resolve(&resolver(&node, &script)).unwrap();
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.files[0].path.as_str(), "a.ts");
    assert_eq!(failed_with(&output, "heap out of memory"), ["b.ts", "c.ts"]);
    assert!(output.failed.iter().all(|f| matches!(
        &f.reason,
        SemanticFailureReason::AnalyzerFailed(m) if m.contains("exited before it finished")
    )));
}

#[test]
fn a_fatal_message_fails_the_rest() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!(
            "{HELLO} file(\"b.ts\"); send({{ type: \"failed\", path: \"a.ts\", reason: \"unreadable\", message: \"EACCES\" }}); send({{ type: \"fatal\", message: \"worker ran out of memory\" }});"
        ),
    );
    let output = resolve(&resolver(&node, &script)).unwrap();
    assert_eq!(output.files[0].path.as_str(), "b.ts");
    assert_eq!(
        output.failed[0].reason,
        SemanticFailureReason::Unreadable("EACCES".into())
    );
    let rest = SemanticOutput {
        failed: output.failed[1..].to_vec(),
        ..SemanticOutput::default()
    };
    assert_eq!(
        failed_with(&rest, "the analyzer stopped: worker ran out of memory"),
        ["c.ts"]
    );
}

#[test]
fn an_invalid_message_stops_the_analyzer() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!("{HELLO} process.stdout.write(\"not json\\n\"); setInterval(() => {{}}, 1000);"),
    );
    let started = Instant::now();
    let output = resolve(&resolver(&node, &script)).unwrap();
    assert_eq!(
        failed_with(&output, "invalid message"),
        ["a.ts", "b.ts", "c.ts"]
    );
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_stuck_analyzer_is_stopped_after_the_stall_timeout() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!("{HELLO} file(\"a.ts\"); setInterval(() => {{}}, 1000);"),
    );
    let resolver = impatient(resolver(&node, &script));
    let started = Instant::now();
    let output = resolve(&resolver).unwrap();
    assert_eq!(
        failed_with(&output, "made no progress for 4 s"),
        ["b.ts", "c.ts"]
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= STALL && elapsed < STALL + Duration::from_secs(20),
        "{elapsed:?}"
    );
}

#[test]
fn an_analyzer_that_keeps_reporting_is_never_stalled() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    // It works for longer than the stall timeout, but is never silent for that long.
    let script = fake(
        &dir,
        &format!(
            "{HELLO}
             for (const {{path}} of request.files) {{
                 file(path);
                 await new Promise((resolve) => setTimeout(resolve, 400));
             }}
             send({{ type: \"done\", peakRssBytes: 1 }});"
        ),
    );
    let started = Instant::now();
    let paths: Vec<_> = (0..14).map(|i| format!("file{i}.ts")).collect();
    let names: Vec<_> = paths.iter().map(String::as_str).collect();
    let output = impatient(resolver(&node, &script))
        .resolve(dir.path(), &sources(&names), &RunContext::detached())
        .unwrap();
    assert!(started.elapsed() > STALL, "{:?}", started.elapsed());
    assert!(output.failed.is_empty(), "{:?}", output.failed);
    assert_eq!(output.files.len(), 14);
}

#[test]
fn a_run_cancelled_before_it_starts_starts_no_process() {
    // Starting this runtime would fail, and the error would be `Unavailable`.
    let resolver = TypeScriptResolver::new(AnalyzerCommand::node(
        "codeatlas-no-such-runtime",
        "main.ts",
    ));
    let flag = CancelFlag::new();
    flag.cancel();
    let run = RunContext::new(&flag, &NoProgress);
    let result = resolver.resolve(Path::new("."), &sources(&["a.ts"]), &run);
    assert_eq!(result, Err(SemanticError::Cancelled));
}

#[test]
fn cancellation_kills_a_silent_analyzer_within_the_budget() {
    cancellation_kills("setInterval(beat, 20);");
}

#[test]
fn cancellation_kills_an_analyzer_that_keeps_reporting_within_the_budget() {
    // A message every few milliseconds, so the adapter never waits for one.
    cancellation_kills("setInterval(() => { beat(); file(\"a.ts\"); }, 5);");
}

/// Cancels a fake analyzer that runs `body`. It calls `beat` for as long as it lives, which
/// appends to a file. It ends by itself after 20 s, so if cancelling does not work, the test
/// fails instead of waiting for ever.
fn cancellation_kills(body: &str) {
    cancellation_kills_reporting(body, &NoProgress);
}

fn cancellation_kills_reporting(body: &str, progress: &dyn ProgressReporter) {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let beat = dir.path().join("beat.txt");
    let script = fake(
        &dir,
        &format!(
            "{HELLO}
             const fs = await import(\"node:fs\");
             const beat = () => fs.appendFileSync({:?}, \"x\");
             setTimeout(() => process.exit(0), 20000);
             {body}",
            beat.to_str().unwrap()
        ),
    );
    let resolver = resolver(&node, &script);
    let flag = CancelFlag::new();
    let run = RunContext::new(&flag, progress);
    let (result, latency) = thread::scope(|s| {
        let worker = s.spawn(|| {
            let result = resolver.resolve(Path::new("."), &sources(&["a.ts"]), &run);
            (result, Instant::now())
        });
        // Wait until the fake is running, then cancel.
        let deadline = Instant::now() + Duration::from_secs(20);
        while fs::metadata(&beat).map_or(0, |m| m.len()) < 3 {
            assert!(Instant::now() < deadline, "the fake never started");
            thread::sleep(Duration::from_millis(10));
        }
        let cancelled_at = Instant::now();
        flag.cancel();
        let (result, returned_at) = worker.join().unwrap();
        (result, returned_at - cancelled_at)
    });
    // Only the number of files: an uncancelled run can report thousands of them.
    let outcome = result.map(|output| output.files.len());
    assert_eq!(outcome, Err(SemanticError::Cancelled), "after {latency:?}");
    // ADR-0014: cancellation takes effect within 1 s.
    assert!(latency < Duration::from_secs(1), "{latency:?}");
    // The process is gone: the heartbeat stops.
    thread::sleep(Duration::from_millis(200));
    let before = fs::metadata(&beat).unwrap().len();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(fs::metadata(&beat).unwrap().len(), before);
}

#[test]
fn progress_counts_each_reported_file_and_extra_output_is_ignored() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let request_copy = dir.path().join("request.json");
    let script = fake(
        &dir,
        &format!(
            "(await import(\"node:fs\")).writeFileSync({:?}, JSON.stringify(request));\n\
             console.error(\"some warning for people\");\n\
             send({{ type: \"hello\", protocol: 2, analyzer: \"9.9.9\", typescript: \"9.9\", extra: true }});\n\
             send({{ type: \"project\", config: \"tsconfig.json\", files: 3 }});\n\
             process.stdout.write(\"\\n\");\n\
             file(\"a.ts\"); file(\"b.ts\");\n\
             send({{ type: \"failed\", path: \"c.ts\", reason: \"analyzer_failed\", message: \"x\" }});\n\
             send({{ type: \"done\", peakRssBytes: 1234 }});",
            request_copy.to_str().unwrap()
        ),
    );
    struct Events(Mutex<Vec<Progress>>);
    impl ProgressReporter for Events {
        fn report(&self, progress: Progress) {
            self.0.lock().unwrap().push(progress);
        }
    }
    let events = Events(Mutex::new(Vec::new()));
    let resolver = resolver(&node, &script).with_settings(AnalyzerSettings {
        stack_size_mb: Some(64),
        ..AnalyzerSettings::default()
    });
    let output = resolver
        .resolve(
            dir.path(),
            &sources(&["a.ts", "b.ts", "c.ts"]),
            &RunContext::new(&NeverCancelled, &events),
        )
        .unwrap();
    assert_eq!(output.files.len(), 2);
    assert_eq!(output.failed.len(), 1);
    assert_eq!(output.peak_memory_bytes, Some(1234));
    let seen: Vec<(Phase, usize, Option<usize>)> = events
        .0
        .into_inner()
        .unwrap()
        .iter()
        .map(|p| (p.phase, p.done, p.total))
        .collect();
    assert_eq!(
        seen,
        (1..=3)
            .map(|n| (Phase::Resolve, n, Some(3)))
            .collect::<Vec<_>>()
    );
    // The request names an absolute root, the files and the settings.
    let request: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&request_copy).unwrap()).unwrap();
    assert_eq!(request["protocol"], 2);
    assert_eq!(
        request["files"],
        serde_json::json!([
            {"path": "a.ts", "sizeBytes": 0},
            {"path": "b.ts", "sizeBytes": 0},
            {"path": "c.ts", "sizeBytes": 0}
        ])
    );
    assert_eq!(request["stackSizeMb"], 64);
    assert!(Path::new(request["root"].as_str().unwrap()).is_absolute());
}

#[test]
fn a1_s02_premature_stop_is_retained_after_all_files_and_with_no_files() {
    let Some(node) = node() else { return };
    for empty in [false, true] {
        for terminal in [
            "process.exit(0);",
            "send({type:'fatal',message:'synthetic stop'});",
            "process.stdout.write('invalid protocol' + String.fromCharCode(10));",
            "setInterval(() => {}, 1000); setTimeout(() => process.exit(0), 12000);",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("repo");
            fs::create_dir(&root).unwrap();
            let body = format!(
                "{HELLO} {} {terminal}",
                if empty { "" } else { "file('a.ts');" }
            );
            let script = fake(&dir, &body);
            let files = if empty { vec![] } else { sources(&["a.ts"]) };
            let output = impatient(resolver(&node, &script))
                .resolve(&root, &files, &RunContext::detached())
                .unwrap();
            assert_eq!(
                output.files.len(),
                usize::from(!empty),
                "retain valid per-file data"
            );
            assert!(output.failed.is_empty(), "no reported file becomes missing");
            assert!(
                output.failure.is_some(),
                "run interruption disappeared: empty={empty}, terminal={terminal}"
            );
        }
    }
}

#[test]
fn a1_s08_oversized_unterminated_line_is_stopped_by_output_limit() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!(
            "{HELLO} process.stdout.write('x'.repeat(9 * 1024 * 1024)); setInterval(() => {{}}, 1000); setTimeout(() => process.exit(0), 20000);"
        ),
    );
    let output = resolve(&impatient(resolver(&node, &script))).unwrap();
    assert_eq!(
        failed_with(&output, "protocol output limit"),
        ["a.ts", "b.ts", "c.ts"]
    );
}

#[test]
fn a1_s08_message_flood_has_a_finite_budget() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!(
            "{HELLO} for (let i=0; i<50000; i++) file('a.ts'); setInterval(() => {{}}, 1000); setTimeout(() => process.exit(0), 20000);"
        ),
    );
    let output = resolve(&impatient(resolver(&node, &script))).unwrap();
    assert_eq!(
        failed_with(&output, "protocol output limit"),
        ["b.ts", "c.ts"]
    );
}

#[test]
fn a1_s09_continuous_blanks_do_not_renew_progress() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!(
            "{HELLO} setInterval(() => process.stdout.write(' ' + String.fromCharCode(10)), 5); setTimeout(() => process.exit(0), 8000);"
        ),
    );
    let started = Instant::now();
    let output = resolve(&impatient(resolver(&node, &script))).unwrap();
    assert_eq!(
        failed_with(&output, "made no progress"),
        ["a.ts", "b.ts", "c.ts"]
    );
    assert!(started.elapsed() < Duration::from_secs(7));
}

#[test]
fn a1_s09_repeated_project_traffic_does_not_renew_progress() {
    let Some(node) = node() else { return };
    let dir = tempfile::tempdir().unwrap();
    let script = fake(
        &dir,
        &format!(
            "{HELLO} setInterval(() => send({{type:'project'}}), 5); setTimeout(() => process.exit(0), 8000);"
        ),
    );
    let output = resolve(&impatient(resolver(&node, &script))).unwrap();
    assert_eq!(
        failed_with(&output, "made no progress"),
        ["a.ts", "b.ts", "c.ts"]
    );
}

#[test]
fn a1_s08_cancellation_closes_the_full_output_queue() {
    struct SlowProgress;
    impl ProgressReporter for SlowProgress {
        fn report(&self, _: Progress) {
            thread::sleep(Duration::from_millis(200));
        }
    }
    cancellation_kills_reporting(
        "setInterval(() => { beat(); for (let i=0; i<128; i++) file('a.ts'); }, 20);",
        &SlowProgress,
    );
}
