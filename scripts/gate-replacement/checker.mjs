import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const FILES = ["gate.mjs", "gate.test.mjs", "rules.json"];
const REPORTER = fileURLToPath(new URL("reporter.mjs", import.meta.url));
const OBSERVER = fileURLToPath(new URL("process-observer.mjs", import.meta.url));
export const hash = (value) => createHash("sha256").update(value).digest("hex");
const save = (path, value) => writeFileSync(path, JSON.stringify(value, null, 2) + "\n", { flag: "wx" });

function onD(path) {
    if (!isAbsolute(path) || !/^D:[\\/]/i.test(path)) throw new Error("Use an absolute D: path");
    return path;
}

export function environment(folder) {
    onD(realpathSync(folder));
    const env = {};
    for (const name of ["PATH", "Path", "SystemRoot", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT"]) {
        if (process.env[name] !== undefined) env[name] = process.env[name];
    }
    return {
        ...env,
        TEMP: folder,
        TMP: folder,
        TMPDIR: folder,
        HOME: folder,
        USERPROFILE: folder,
        XDG_CACHE_HOME: folder,
        GIT_CONFIG_NOSYSTEM: "1",
        GIT_CONFIG_GLOBAL: process.platform === "win32" ? "NUL" : "/dev/null",
    };
}

// Output is bounded in memory and retained verbatim. No shell interprets arguments.
export async function execute(executable, args, { cwd, env, timeoutMs, maxBytes = 8 * 1024 * 1024 }) {
    const started = Date.now();
    return await new Promise((done) => {
        let child;
        let problem;
        let bytes = 0;
        const stdout = [];
        const stderr = [];
        let settled = false;
        let timer;
        let cleanupTimer;
        const finish = (code, signal) => {
            if (settled) return;
            settled = true;
            clearTimeout(timer);
            clearTimeout(cleanupTimer);
            done({
                code,
                signal,
                problem,
                stdout: Buffer.concat(stdout).toString("utf8"),
                stderr: Buffer.concat(stderr).toString("utf8"),
                durationMs: Date.now() - started,
            });
        };
        const stop = (reason) => {
            if (problem) return;
            problem = reason;
            if (child?.pid) {
                if (process.platform === "win32") {
                    const killer = spawn(
                        join(process.env.SystemRoot, "System32", "taskkill.exe"),
                        ["/PID", String(child.pid), "/T", "/F"],
                        { env, windowsHide: true, stdio: "ignore" },
                    );
                    killer.on("error", () => child.kill("SIGKILL"));
                    killer.on("exit", (code) => {
                        if (code !== 0) child.kill("SIGKILL");
                    });
                } else {
                    try {
                        process.kill(-child.pid, "SIGKILL");
                    } catch {
                        child.kill("SIGKILL");
                    }
                }
            }
            cleanupTimer = setTimeout(() => finish(null, "cleanup-unconfirmed"), 3000);
        };
        try {
            child = spawn(executable, args, {
                cwd,
                env,
                windowsHide: true,
                detached: process.platform !== "win32",
                stdio: ["ignore", "pipe", "pipe"],
            });
            const collect = (target) => (chunk) => {
                const room = Math.max(0, maxBytes - bytes);
                bytes += chunk.length;
                const kept = chunk.subarray(0, room);
                if (target === "stdout") stdout.push(kept);
                else stderr.push(kept);
                if (bytes > maxBytes) stop("output-limit");
            };
            child.stdout.on("data", collect("stdout"));
            child.stderr.on("data", collect("stderr"));
            child.on("error", (error) => {
                problem = `start-error: ${error.code ?? error.message}`;
            });
            child.on("close", finish);
            timer = setTimeout(() => stop("timeout"), timeoutMs);
        } catch (error) {
            problem = `start-error: ${error.message}`;
            finish(null, null);
        }
    });
}

// Only completed, named assertion failures count. File-loader wrappers and arbitrary errors do not.
export function classify(run, baselineNames) {
    const error = (reason) => ({ status: "harness-error", reason, failedTests: [] });
    if (run.problem) return error(run.problem);
    if (run.signal || !Number.isInteger(run.code)) return error("abnormal process exit");
    let events;
    try {
        events = run.stdout
            .trim()
            .split("\n")
            .map((line) => JSON.parse(line));
        if (!events.every((event) => typeof event.type === "string" && event.data)) throw new Error();
    } catch {
        return error("missing or malformed reporter events");
    }
    const leaves = events.filter(
        ({ type, data }) =>
            ["test:pass", "test:fail"].includes(type) && data.details?.error?.failureType !== "subtestsFailed",
    );
    const summary = events.filter(({ type, data }) => type === "test:summary" && data.file === undefined);
    if (summary.length !== 1) return error("missing or duplicate final summary");
    const totals = summary[0].data.counts;
    if (
        !totals ||
        totals.cancelled ||
        totals.skipped ||
        totals.todo ||
        totals.tests !== leaves.length ||
        !leaves.length
    ) {
        return error("incomplete, skipped or inconsistent test run");
    }
    const names = leaves.map(({ data }) => data.name);
    if (names.some((name) => typeof name !== "string" || !name) || new Set(names).size !== names.length) {
        return error("unnamed or duplicate tests");
    }
    if (baselineNames && JSON.stringify([...names].sort()) !== JSON.stringify([...baselineNames].sort())) {
        return error("test inventory differs from unchanged baseline");
    }
    const failures = leaves.filter(({ type }) => type === "test:fail");
    if (
        failures.some(({ data }) => {
            const error = data.details?.error;
            return (
                error?.code !== "ERR_TEST_FAILURE" ||
                error.failureType !== "testCodeFailure" ||
                error.cause?.code !== "ERR_ASSERTION"
            );
        })
    ) {
        return error("syntax/import/runtime error, not a named assertion failure");
    }
    if (totals.failed !== failures.length || totals.passed !== leaves.length - failures.length) {
        return error("test totals disagree with events");
    }
    if (run.code === 0 && failures.length === 0 && summary[0].data.success === true) {
        return { status: "survived", names, failedTests: [] };
    }
    if (run.code === 1 && failures.length && summary[0].data.success === false) {
        return { status: "caught", names, failedTests: failures.map(({ data }) => data.name) };
    }
    return error("exit status disagrees with test events");
}

export function validateChanges(changes) {
    if (!Array.isArray(changes) || !changes.length) throw new Error("Changes must be a nonempty array");
    const ids = new Set();
    for (const row of changes) {
        if (
            !row ||
            typeof row.id !== "string" ||
            !row.id ||
            ids.has(row.id) ||
            typeof row.find !== "string" ||
            !row.find ||
            typeof row.replace !== "string" ||
            row.find === row.replace
        ) {
            throw new Error("Each change needs a unique id, a nonempty find and a different string replace");
        }
        ids.add(row.id);
    }
}

export async function check({ source, changesFile, output, timeoutMs = 30000, limitMs }) {
    const started = Date.now();
    for (const path of [source, changesFile, output]) onD(path);
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || !Number.isSafeInteger(limitMs) || limitMs < 1) {
        throw new Error("Positive integer timeoutMs and limitMs are required");
    }
    const sourcePath = realpathSync(source);
    onD(sourcePath);
    const input = readFileSync(changesFile);
    const changes = JSON.parse(input);
    validateChanges(changes);
    const originals = Object.fromEntries(FILES.map((name) => [name, readFileSync(join(sourcePath, name))]));
    const expected = Object.fromEntries(FILES.map((name) => [name, hash(originals[name])]));
    // Never reuse a folder, even after an interrupted attempt. No files are removed.
    onD(realpathSync(dirname(output)));
    mkdirSync(output);
    onD(realpathSync(output));
    const copy = join(output, "copy");
    const temp = join(output, "temp");
    mkdirSync(copy);
    mkdirSync(temp);
    for (const name of FILES) writeFileSync(join(copy, name), originals[name], { flag: "wx" });
    writeFileSync(join(output, "changes.json"), input, { flag: "wx" });
    save(join(output, "manifest.json"), {
        source: sourcePath,
        files: expected,
        changesHash: hash(input),
        node: process.version,
        checkerHash: hash(readFileSync(fileURLToPath(import.meta.url))),
        reporterHash: hash(readFileSync(REPORTER)),
        observerHash: hash(readFileSync(OBSERVER)),
        timeoutMs,
        limitMs,
        started: new Date().toISOString(),
    });
    const deadline = started + limitMs;
    const env = environment(temp);
    const rows = changes.map(({ id }) => ({ id, status: "not-run" }));
    const report = { baseline: null, rows, stopped: null };
    const snapshot = () => Object.fromEntries(FILES.map((name) => [name, hash(readFileSync(join(copy, name)))]));
    const intact = () => JSON.stringify(snapshot()) === JSON.stringify(expected);
    const run = async (label, args) => {
        const remaining = deadline - Date.now();
        const result =
            remaining <= 0
                ? { problem: "overall time limit", stdout: "", stderr: "", code: null }
                : await execute(process.execPath, args, { cwd: copy, env, timeoutMs: Math.min(timeoutMs, remaining) });
        writeFileSync(join(output, `${label}.stdout`), result.stdout, { flag: "wx" });
        writeFileSync(join(output, `${label}.stderr`), result.stderr, { flag: "wx" });
        save(join(output, `${label}.process.json`), { ...result, stdout: undefined, stderr: undefined });
        return result;
    };
    const tests = async (label) => {
        const observerLog = join(output, `${label}.nested-processes.ndjson`);
        writeFileSync(observerLog, "", { flag: "wx" });
        env.GATE_REPLACEMENT_OBSERVER = observerLog;
        const result = await run(label, [
            "--import",
            pathToFileURL(OBSERVER).href,
            "--test",
            "--test-concurrency=1",
            "--test-reporter",
            pathToFileURL(REPORTER).href,
            "gate.test.mjs",
        ]);
        if (readFileSync(observerLog).length !== 0) result.problem = "nested process start, signal or loader failure";
        return result;
    };
    try {
        report.baseline = classify(await tests("baseline"));
        if (report.baseline.status !== "survived" || !intact())
            throw new Error("Unchanged baseline did not pass intact");
        report.baseline.status = "passed";
        save(join(output, "baseline.json"), report.baseline);
        for (const [index, change] of changes.entries()) {
            if (Date.now() >= deadline) throw new Error("overall time limit");
            if (!intact()) throw new Error("copy hash mismatch before change");
            const row = rows[index];
            const label = `change-${String(index + 1).padStart(3, "0")}`;
            const text = originals["gate.mjs"].toString("utf8");
            const matches = text.split(change.find).length - 1;
            row.matches = matches;
            if (matches !== 1) {
                row.status = "not-applied";
                row.reason = "find must match exactly once; no automatic rewriting";
                row.restoredHashes = snapshot();
                save(join(output, `${label}.json`), row);
                continue;
            }
            row.status = "attempted";
            save(join(output, `${label}.attempt.json`), change);
            try {
                const changed = text.replace(change.find, () => change.replace);
                row.changedHash = hash(changed);
                writeFileSync(join(copy, "gate.mjs"), changed);
                const syntax = await run(`${label}-syntax`, ["--check", "gate.mjs"]);
                if (syntax.problem || syntax.code !== 0 || syntax.signal) {
                    Object.assign(row, {
                        status: "harness-error",
                        reason: syntax.problem ?? "gate syntax check failed",
                    });
                } else {
                    Object.assign(row, classify(await tests(label), report.baseline.names));
                }
            } catch (error) {
                Object.assign(row, { status: "harness-error", reason: error.message });
            } finally {
                writeFileSync(join(copy, "gate.mjs"), originals["gate.mjs"]);
                row.restoredHashes = snapshot();
                row.restored = intact();
                if (!row.restored) Object.assign(row, { status: "harness-error", reason: "restore hash mismatch" });
                save(join(output, `${label}.json`), row);
            }
            if (row.status === "harness-error") throw new Error(`${change.id}: ${row.reason}`);
        }
    } catch (error) {
        report.stopped = error.message;
    } finally {
        report.finalHashes = snapshot();
        report.sourceUnchanged = FILES.every((name) => hash(readFileSync(join(sourcePath, name))) === expected[name]);
        if (!report.sourceUnchanged) report.stopped = "source changed during run";
        save(join(output, "report.json"), report);
    }
    return report;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
    try {
        if (process.argv.length !== 3) throw new Error("Usage: node checker.mjs <config.json>");
        const config = JSON.parse(readFileSync(onD(resolve(process.argv[2])), "utf8"));
        const report = await check(config);
        console.log(JSON.stringify(report, null, 2));
        process.exitCode = report.stopped ? 2 : 0;
    } catch (error) {
        console.error(error.message);
        process.exitCode = 2;
    }
}
