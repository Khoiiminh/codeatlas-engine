// node --test scripts/verification/score.test.mjs
//
// The tool runs on two small projects. The checks of the first are Node scripts that can fail,
// hang, crash, or leave programs behind. The second is a real Cargo workspace without any
// dependencies. Nothing needs the network. Every program that is meant to hang ends by itself
// after a minute, so a broken tool cannot leave one running for ever.

import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import {
    appendFileSync,
    closeSync,
    existsSync,
    mkdirSync,
    mkdtempSync,
    openSync,
    readdirSync,
    readFileSync,
    realpathSync,
    rmSync,
    statSync,
    symlinkSync,
    writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, parse } from "node:path";
import { after, it, suite } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";
import { applyChange, HarnessError, pathProblem, readChanges, Refused } from "./changes.mjs";
import { ANALYZER_TESTS, ENGINE, workflowCommands } from "./engine.mjs";
import { differences, hashFolder, makeCopy, version, workFolderProblem, writeNew } from "./files.mjs";
import { elapsedSeconds, finalEnd, findStrays, runProgram, stopStrays } from "./programs.mjs";
import { changedEvidence, Clock, countResults, prepare, reachesFor, run, timeUpResult } from "./runner.mjs";
import { BuildMemory, failedTests, judge, reachedBy, readersOf, wasCompiled } from "./verdicts.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "../..");
const SECOND = 1 / 60; // The tool's limits are in minutes.

// Most of the tests wait for programs, so several of them run at once, at the end of this file.
// Their limits leave enough time for a slow computer.
const tests = [];
const test = (name, run) => tests.push({ name, run });

// ---------------------------------------------------------------------------------------------
// The fake project

const FAKE_FILES = {
    ".gitignore": "packages/\n",
    "packages/dependency.txt": "ignored by Git, but needed\n",
    "src/code.txt": "first line\nGOOD\nlast line\n",
    "src/other.txt": "other\n",
    // Fails, hangs or leaves a program behind, depending on the words in src/code.txt.
    "check.mjs": `
import { spawn } from "node:child_process";
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const code = readFileSync("src/code.txt", "utf8");
// Each check has a temporary folder of its own. Its parent is shared, so the tests can see them all.
const pids = join(process.env.TMP, "..", "pids.txt");
if (existsSync(join(process.env.TMP, "left.txt"))) {
    console.error("  FAIL a file that another check left in the temporary folder");
    process.exit(1);
}
if (code.includes("LEAVES")) writeFileSync(join(process.env.TMP, "left.txt"), "");
const start = (detached, ...args) => {
    const child = spawn(process.execPath, [join(process.cwd(), "stay.mjs"), ...args], { detached, stdio: "ignore" });
    appendFileSync(pids, child.pid + "\\n");
    return child;
};
if (existsSync(join(process.env.TMP, "..", "computer-trouble"))) {
    console.error("FAIL a case, because its program ended with exit code 0xc0000142");
    process.exit(1);
}
if (code.includes("BUG")) {
    console.error("  FAIL the case that BUG breaks");
    process.exit(1);
}
if (code.includes("CRASH")) process.exit(3);
if (code.includes("WRITES")) writeFileSync("src/new.txt", "a check must not write here");
if (code.includes("ORPHAN")) start(true).unref();
if (code.includes("HANGS")) {
    appendFileSync(pids, process.pid + "\\n");
    start(false, "parent");
    start(true).unref();
    setTimeout(() => {}, 60_000);
}
`,
    // Runs for a minute. With "parent", it first starts another one.
    "stay.mjs": `
import { spawn } from "node:child_process";
import { appendFileSync } from "node:fs";
import { join } from "node:path";

if (process.argv[2] === "parent") {
    // On Windows, Node's children usually end when Node is killed. Those that Rust starts go on,
    // and so does a detached one.
    const options = { stdio: "ignore", detached: process.platform === "win32" };
    const child = spawn(process.execPath, [process.argv[1]], options);
    appendFileSync(join(process.env.TMP, "..", "pids.txt"), child.pid + "\\n");
}
setTimeout(() => {}, 60_000);
`,
    // Prints what Rust's test programs print.
    "tests.mjs": `
import { readFileSync } from "node:fs";
const passed = readFileSync("src/code.txt", "utf8").includes("FEWER") ? 1 : 2;
console.log("test result: ok. " + passed + " passed; 0 failed; 1 ignored; 0 measured; 0 filtered out");
`,
    // Prints what "cargo test --no-run --message-format=json" prints.
    "build.mjs": `
import { readFileSync } from "node:fs";
import { join } from "node:path";
const fresh = readFileSync("src/code.txt", "utf8").includes("STALE");
const part = { manifest_path: join(process.cwd(), "src", "Cargo.toml"), target: { name: "code" } };
console.log(JSON.stringify({ reason: "compiler-artifact", ...part, profile: { test: true }, executable: null, fresh }));
console.log(JSON.stringify({ reason: "build-finished", success: true }));
`,
};

const script = (name, kind, file) => ({ name, kind, program: process.execPath, args: [file] });
const CHECK = script("check", "script", "check.mjs");
const TESTS = script("all tests", "tests", "tests.mjs");
const BUILD = script("build", "build", "build.mjs");

const fakeProject = (root, more = {}) => ({
    name: "fake",
    root,
    ignored: ["packages"],
    space: 1,
    spaceForOne: 1,
    programs: ["node"],
    steps: [CHECK],
    controls: [],
    firstSteps: () => [],
    unsupported: (file) => (file.startsWith("src/") ? undefined : "only src/ is supported"),
    problems: () => [],
    environment: ENGINE.environment,
    versions: () => ({ node: process.version }),
    ...more,
});

// This file is also the program that a test starts, and then kills in the middle of a run.
if (process.env.SCORE_TEST_RUN) {
    const { root, ...options } = JSON.parse(process.env.SCORE_TEST_RUN);
    await run(fakeProject(root), options);
    process.exit();
}

const TEMP = realpathSync.native(mkdtempSync(join(tmpdir(), "codeatlas-score-")));
after(() => rmSync(TEMP, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }));

let folders = 0;
const newFolder = () => {
    const folder = join(TEMP, String(++folders));
    mkdirSync(folder);
    return folder;
};

function write(folder, files) {
    for (const [name, content] of Object.entries(files)) {
        mkdirSync(dirname(join(folder, name)), { recursive: true });
        writeFileSync(join(folder, name), content);
    }
}

function makeRepository(files) {
    const root = newFolder();
    execFileSync("git", ["init", "--quiet", root]);
    write(root, files);
    return root;
}

/** A change of the word GOOD in src/code.txt. */
const change = (id, replace) => ({ id, file: "src/code.txt", find: "GOOD", replace });

/** A prepared work folder, and what `run` needs to score `changes` in it. */
async function prepared(changes, more = {}, root = makeRepository(FAKE_FILES)) {
    const project = fakeProject(root, more);
    const [work, list] = [join(newFolder(), "work"), join(newFolder(), "list.json")];
    writeFileSync(list, JSON.stringify(changes));
    await prepare(project, { work, minutes: 1, changeMinutes: 1 });
    return { project, options: { work, list, minutes: 1, changeMinutes: 1 } };
}

function resultsOf(work) {
    const names = readdirSync(join(work, "results")).sort();
    return names.map((name) => JSON.parse(readFileSync(join(work, "results", name), "utf8")));
}

const readText = (...path) => readFileSync(join(...path), "utf8");
const isRunning = (pid) => {
    try {
        process.kill(pid, 0);
        return true;
    } catch (error) {
        if (error.code === "ESRCH") return false;
        throw error;
    }
};
const startedPrograms = (work) => readText(work, "tmp/pids.txt").trim().split("\n").map(Number);

/** Waits until `condition` holds. */
async function until(condition, seconds = 40, what = condition) {
    for (let tries = 0; tries < seconds * 10; tries++) {
        if (await condition()) return;
        await sleep(100);
    }
    assert.fail(`this never happened: ${what}`);
}

/** Every program has ended. A stopped one can be listed a little longer, but not for a minute. */
async function allEnded(work) {
    for (const pid of startedPrograms(work)) await until(() => !isRunning(pid), 5, `program ${pid} ended`);
}

const refuses = (action, message) =>
    assert.rejects(action, (error) => {
        assert.ok(error instanceof Refused, `${error.stack}`);
        assert.match(error.message, message);
        return true;
    });
const harnessError = (action, message) =>
    assert.rejects(action, (error) => {
        assert.ok(error instanceof HarnessError, `${error.stack}`);
        assert.match(error.message, message);
        return true;
    });

// ---------------------------------------------------------------------------------------------
// The list, and making one change

const read = (value) =>
    readChanges(Buffer.from(typeof value === "string" ? value : JSON.stringify(value)), () => undefined);

test("a list needs valid JSON, texts, and ids that can be file names", () => {
    assert.deepEqual(read([{ ...change("A-1.x_2", "b"), severity: "high" }]), [change("A-1.x_2", "b")]);
    for (const [value, problem] of [
        ["{", /not valid JSON/],
        [{}, /JSON array/],
        [[], /JSON array/],
        [[null], /must all be valid texts/],
        [[{ ...change("A", "b"), find: 1 }], /must all be valid texts/],
        [[change("../A", "b")], /cannot be a file name/],
        [[change("", "b")], /cannot be a file name/],
        [[change("a", "b"), change("A", "c")], /change 2 \("A"\): the id is used twice/],
    ]) {
        assert.throws(
            () => read(value),
            (error) => error instanceof Refused && problem.test(error.message),
            String(problem),
        );
    }
    // A lone surrogate, which no UTF-8 file can contain.
    assert.throws(() => read([change("A", String.fromCharCode(0xd800))]), /must all be valid texts/);
    assert.throws(() => readChanges(Buffer.from([0x22, 0xff, 0x22]), () => undefined), /not valid JSON in UTF-8/);
});

test("every path that leaves the repository or is not supported is refused, all at once", () => {
    const outside = ["../x", "src/../../x", "/etc/passwd", "C:/x", "src\\x", "src//x", "./src/x", "src/x/", "x\0y", ""];
    for (const file of outside) assert.ok(pathProblem(file), file);
    for (const file of ["src/x", "a/b.c/d-e.ts", "..x/y..", "ü/x"]) assert.equal(pathProblem(file), undefined, file);

    const list = [...outside, "tests/x"].map((file, index) => ({ ...change(`A${index}`, "b"), file }));
    const unsupported = (file) => (file.startsWith("src/") ? undefined : "only src/ is supported");
    assert.throws(
        () => readChanges(Buffer.from(JSON.stringify(list)), unsupported),
        (error) => {
            assert.ok(error instanceof Refused);
            assert.equal(error.message.match(/ is refused: /g).length, list.length);
            return /"tests\/x" is refused: only src\/ is supported/.test(error.message);
        },
    );
});

test("a change is made only if its text occurs exactly once", () => {
    const apply = (text, find, replace) => {
        const { content, invalid } = applyChange(Buffer.from(text), { find, replace });
        return content?.toString() ?? invalid;
    };
    assert.equal(apply("one two three", "two", "2"), "one 2 three");
    assert.equal(apply("one two", "three", "3"), "the text to replace occurs 0 times");
    assert.equal(apply("one one", "one", "1"), "the text to replace occurs 2 times");
    assert.equal(apply("aaa", "aa", "b"), "the text to replace occurs 2 times", "places can overlap");
    assert.equal(apply("aaa", "", "b"), "the text to replace occurs 0 times");
    assert.equal(apply("one", "one", "one"), "the replacement is the same text");
    assert.equal(apply("a b c", "b", "$&$1$$"), "a $&$1$$ c", "the replacement is plain text");
    assert.equal(apply("😀 b 😀", "b", "é"), "😀 é 😀");
    assert.throws(() => applyChange(Buffer.from([0x61, 0xff]), { find: "a", replace: "b" }), /not valid UTF-8/);
});

test("line endings are compared as LF, and each line keeps its own", () => {
    const apply = (text, find, replace) => applyChange(Buffer.from(text), { find, replace }).content?.toString();
    assert.equal(apply("a\r\nb\r\nc\r\n", "a\nb\n", "x\ny\nz\n"), "x\r\ny\r\nz\r\nc\r\n");
    assert.equal(apply("a\nb\nc\n", "a\r\nb", "x\r\ny"), "x\ny\nc\n");
    assert.equal(apply("a\nb\r\nc\r\nd\n", "b\nc", "x\ny"), "a\nx\r\ny\r\nd\n", "mixed line endings");
    assert.equal(apply("a\r\nb", "b", "x\ny"), "a\r\nx\r\ny", "a change on the last line");
    assert.equal(apply("a\r\n", "a\n", "a\r\n"), undefined, "only the line ending differs");
});

test("a lone CR is an ordinary character, in every short text", () => {
    // The rule, written apart from the code: a CR before an LF is part of one line ending, and every
    // other character is itself. A change applies only if its text occurs once in these units.
    const units = (text) => {
        const found = [];
        for (let at = 0; at < text.length;) {
            const length = text.startsWith("\r\n", at) ? 2 : 1;
            found.push(text.slice(at, at + length));
            at += length;
        }
        return found;
    };
    const kind = (unit) => (unit === "\r\n" ? "\n" : unit);
    const texts = [""];
    for (const one of texts) if (one.length < 6) texts.push(...["x", "\r", "\n"].map((next) => one + next));
    for (const text of texts) {
        const inText = units(text);
        for (const find of texts.filter(({ length }) => length > 0 && length <= 3)) {
            const wanted = units(find).map(kind);
            const at = [];
            for (let start = 0; start + wanted.length <= inText.length; start++) {
                if (wanted.every((unit, index) => kind(inText[start + index]) === unit)) at.push(start);
            }
            const result = applyChange(Buffer.from(text), { find, replace: "Z" });
            const shown = JSON.stringify({ text, find });
            if (at.length !== 1) {
                assert.ok(result.invalid, shown);
                continue;
            }
            const expected = [...inText.slice(0, at[0]), "Z", ...inText.slice(at[0] + wanted.length)].join("");
            assert.equal(result.content?.toString(), expected, shown);
        }
    }
});

// ---------------------------------------------------------------------------------------------
// The copy and the work folder

test("the copy holds tracked, new and needed ignored files, and the repository stays as it was", () => {
    const root = makeRepository({ ...FAKE_FILES, "deleted.txt": "", "packages/deep/x.txt": "x", "other/y": "y" });
    write(root, { ".gitignore": "packages/\nother/\n" });
    execFileSync("git", ["-C", root, "add", "src/code.txt", "deleted.txt"]);
    rmSync(join(root, "deleted.txt"));
    write(root, { "src/code.txt": "changed after it was staged\n" });
    const before = hashFolder(root);

    const copy = join(newFolder(), "copy");
    const hashes = makeCopy(root, ["packages"], copy);
    const expected = [".gitignore", "build.mjs", "check.mjs", "packages/deep/x.txt", "packages/dependency.txt"];
    expected.push("src/code.txt", "src/other.txt", "stay.mjs", "tests.mjs");
    assert.deepEqual(Object.keys(hashes), expected);
    assert.equal(readText(copy, "src/code.txt"), "changed after it was staged\n");
    assert.deepEqual(hashes, hashFolder(copy));
    // Only new files count here, plus the file that was staged and the one that was deleted.
    assert.deepEqual(version(root), { commit: "none", uncommitted: 8 });
    assert.deepEqual(hashFolder(root), before, "the files and Git's own files are unchanged");

    assert.throws(() => makeCopy(root, ["missing"], join(newFolder(), "copy")), /missing is missing/);
});

test("a link is never followed out of the repository", (t) => {
    const outside = newFolder();
    write(outside, { "secret.txt": "secret" });
    const link = (target, path) => {
        try {
            // Windows needs no special rights for a junction, and only this kind is tested there.
            symlinkSync(target, path, "junction");
            return true;
        } catch (error) {
            if (error.code !== "EPERM") throw error;
            assert.equal(process.env.CI, undefined, "CI must be able to make links");
            t.diagnostic("links cannot be made here");
            return false;
        }
    };
    const root = makeRepository(FAKE_FILES);
    if (!link(outside, join(root, "packages", "link"))) return;
    assert.throws(() => makeCopy(root, ["packages"], join(newFolder(), "copy")), /leaves its folder/);

    const hashes = hashFolder(join(root, "packages"));
    assert.match(hashes.link, /^link to /);
    assert.ok(!Object.keys(hashes).some((path) => path.includes("secret")));

    const other = makeRepository(FAKE_FILES);
    link(outside, join(other, "src", "link"));
    assert.throws(
        () => makeCopy(other, ["packages"], join(newFolder(), "copy")),
        /src\/link.* cannot be copied safely/,
    );
});

test("every difference between two folders is found", () => {
    const [before, now] = [
        { same: "1", changed: "1", removed: "1" },
        { added: "1", changed: "2", same: "1" },
    ];
    assert.deepEqual(differences(before, now), ["added", "changed", "removed"]);
    assert.deepEqual(differences(before, { ...before }), []);
});

test("a work folder must be new, outside every repository, off the avoided drive, and have space", () => {
    const root = makeRepository(FAKE_FILES);
    const [empty, full] = [newFolder(), newFolder()];
    write(full, { x: "x" });
    const problem = (folder, more) => workFolderProblem(folder, root, { space: 1, ...more });
    assert.equal(problem(join(empty, "not", "there")), undefined);
    assert.equal(problem(empty), undefined);
    assert.match(problem("relative"), /must be absolute/);
    assert.match(problem(full), /not empty/);
    assert.match(problem(join(root, "work")), /inside the repository/);
    assert.match(problem(join(makeRepository({ x: "x" }), "work")), /inside the Git repository/);
    assert.match(problem(empty, { avoidDrive: parse(empty).root }), /much slower/);
    assert.equal(problem(empty, { avoidDrive: "?:" }), undefined);
    assert.match(problem(empty, { space: Number.MAX_VALUE }), /are needed/);

    // A junction or link must not hide that the folder is really inside a repository.
    const link = join(newFolder(), "link");
    symlinkSync(root, link, "junction");
    assert.match(problem(join(link, "work")), /inside the repository/);
});

test("a recorded file is never overwritten", () => {
    const path = join(newFolder(), "result.json");
    writeNew(path, "first");
    assert.throws(() => writeNew(path, "second"), { code: "EEXIST" });
    assert.equal(readFileSync(path, "utf8"), "first");
});

// ---------------------------------------------------------------------------------------------
// Running and stopping programs

const runHere = (folder, args, more = {}) =>
    runProgram({
        ...{ program: process.execPath, args, cwd: folder, seconds: 30 },
        ...{ stdout: join(folder, "out.txt"), stderr: join(folder, "err.txt") },
        env: ENGINE.environment({ target: folder, tmp: join(folder, "tmp") }),
        ...more,
    });

test("a program's output and the way it ended are kept", async () => {
    const folder = newFolder();
    const args = ["-e", "console.log('out'); console.error('err'); process.exit(7)"];
    assert.deepEqual(await runHere(folder, args), { end: "exit", code: 7, signal: null });
    assert.equal(readText(folder, "out.txt"), "out\n");
    assert.equal(readText(folder, "err.txt"), "err\n");
});

test("a program that cannot start is a harness error", async () => {
    const folder = newFolder();
    await harnessError(runHere(folder, [], { program: join(folder, "missing") }), /did not start/);
});

test("a program is stopped when its time is up, it writes too much, or the user interrupts", async () => {
    const hang = ["-e", "setTimeout(() => {}, 60_000)"];
    const started = performance.now();
    assert.deepEqual(await runHere(newFolder(), hang, { seconds: 1 }), { end: "time is up" });
    const write = ["-e", "const text = 'x'.repeat(10_000); setInterval(() => console.log(text), 10)"];
    assert.deepEqual(await runHere(newFolder(), write, { maxOutput: 100_000 }), { end: "too much output" });
    assert.deepEqual(await runHere(newFolder(), hang, { interrupt: AbortSignal.timeout(1000) }), {
        end: "interrupted",
    });
    assert.deepEqual(await runHere(newFolder(), hang, { interrupt: AbortSignal.abort() }), { end: "interrupted" });
    assert.ok(performance.now() - started < 50_000, "none of them ran for its full minute");
});

test("a program that writes too much is stopped at the limit, even while this thread is busy", async () => {
    const folder = newFolder();
    // Writes 300 MB as fast as it can, then waits.
    const flood = [
        "-e",
        "const { writeSync } = require('node:fs'); const block = Buffer.alloc(2 ** 20, 120); " +
            "for (let i = 0; i < 300; i++) writeSync(1, block); setTimeout(() => {}, 60_000)",
    ];
    const running = runHere(folder, flood, { maxOutput: 2 ** 20 });
    // Like long synchronous work somewhere else in the tool, which delays every timer of this thread.
    const busyUntil = performance.now() + 2000;
    while (performance.now() < busyUntil);
    assert.deepEqual(await running, { end: "too much output" });
    const size = statSync(join(folder, "out.txt")).size;
    assert.ok(size <= 2 ** 20, `${size} bytes were written, but the limit is ${2 ** 20}`);
});

test("everything that a program writes just before it ends is kept", async () => {
    const folder = newFolder();
    const burst = [
        "-e",
        "const { writeSync } = require('node:fs'); const block = Buffer.alloc(2 ** 20, 120); " +
            "for (let i = 0; i < 8; i++) { writeSync(1, block); writeSync(2, block); } process.exit(3)",
    ];
    assert.deepEqual(await runHere(folder, burst), { end: "exit", code: 3, signal: null });
    for (const name of ["out.txt", "err.txt"]) assert.equal(statSync(join(folder, name)).size, 8 * 2 ** 20, name);

    // A program that it started writes a little later, as the files kept it before.
    const later = newFolder();
    try {
        assert.deepEqual(await runHere(later, lateWriter(later, "late")), { end: "exit", code: 0, signal: null });
        assert.equal(readText(later, "out.txt"), "early\nlate\n");
    } finally {
        stopLateWriter(later);
    }
});

/**
 * A program that starts another one, waits until that one runs, and ends. The other one writes
 * `what` 300 ms later: "late", or 2 MB with "big". So a slow start can't make it miss the 1 s for
 * the rest of the output. On Windows, it must be detached, or it ends with the program that started it.
 */
function lateWriter(folder, what) {
    write(folder, {
        "child.cjs":
            'require("node:fs").writeFileSync("ready.txt", String(process.pid));\n' +
            'const text = process.argv[2] === "big" ? Buffer.alloc(2 ** 21, 120) : "late\\n";\n' +
            "setTimeout(() => process.stdout.write(text), 300);\n",
        "parent.cjs":
            'const { existsSync } = require("node:fs");\n' +
            'const child = require("node:path").join(__dirname, "child.cjs");\n' +
            'require("node:child_process").spawn(process.execPath, [child, process.argv[2]], { stdio: "inherit", detached: true }).unref();\n' +
            'console.log("early");\n' +
            "const wait = new Int32Array(new SharedArrayBuffer(4));\n" +
            'for (let i = 0; i < 600 && !existsSync("ready.txt"); i++) Atomics.wait(wait, 0, 0, 50);\n' +
            "process.exit(0);\n",
    });
    return [join(folder, "parent.cjs"), what];
}

function stopLateWriter(folder) {
    const pid = existsSync(join(folder, "ready.txt")) ? Number(readText(folder, "ready.txt")) : 0;
    if (pid && isRunning(pid)) process.kill(pid);
}

test("a program ends at once, even if a program that it started keeps its output open", async () => {
    const folder = newFolder();
    const leave = [
        "-e",
        "const { spawn } = require('node:child_process'); " +
            "const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 60_000)'], " +
            "{ stdio: 'inherit', detached: true }); " +
            "require('node:fs').writeFileSync('child.txt', String(child.pid)); child.unref(); console.log('bye')",
    ];
    const started = performance.now();
    try {
        assert.deepEqual(await runHere(folder, leave), { end: "exit", code: 0, signal: null });
        assert.ok(performance.now() - started < 10_000, "it did not wait for the program that it left behind");
        assert.equal(readText(folder, "out.txt"), "bye\n");
    } finally {
        const pid = Number(readText(folder, "child.txt"));
        if (isRunning(pid)) process.kill(pid);
    }
});

test("stopping a program stops what it started too, even before strays are looked for", async () => {
    const folder = newFolder();
    write(folder, { "stay.mjs": FAKE_FILES["stay.mjs"] });
    const pids = join(folder, "pids.txt");
    const interrupt = new AbortController();
    const running = runHere(folder, [join(folder, "stay.mjs"), "parent"], { interrupt: interrupt.signal });
    await until(() => existsSync(pids) && readFileSync(pids, "utf8").endsWith("\n"));
    interrupt.abort();
    assert.deepEqual(await running, { end: "interrupted" });
    await until(() => !isRunning(Number(readFileSync(pids, "utf8"))), 5);
});

test("output past the limit is too much output, also if it arrives after the program has ended", async () => {
    const folder = newFolder();
    try {
        const late = lateWriter(folder, "big");
        assert.deepEqual(await runHere(folder, late, { maxOutput: 2 ** 20 }), { end: "too much output" });
        assert.equal(statSync(join(folder, "out.txt")).size, 2 ** 20, "the output arrived, and was cut at the limit");
    } finally {
        stopLateWriter(folder);
    }
});

test("output past the limit doesn't hide that the time was up or the user interrupted", () => {
    const exit = { end: "exit", code: 0, signal: null };
    assert.deepEqual(finalEnd(exit, false), exit);
    assert.deepEqual(finalEnd(exit, true), { end: "too much output" });
    for (const end of ["time is up", "interrupted", "too much output"]) {
        assert.deepEqual(finalEnd({ end }, true), { end }, end);
        assert.deepEqual(finalEnd({ end }, false), { end }, end);
    }
});

test("if the output can't be written, the run has a harness error and the program is stopped", async () => {
    const folder = newFolder();
    write(folder, { "read-only.txt": "" });
    const file = openSync(join(folder, "read-only.txt"), "r"); // Every write to it fails.
    const pidFile = join(folder, "pid.txt");
    const program = [
        "-e",
        `require('node:fs').writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); ` +
            "console.log('x'); setTimeout(() => {}, 60_000)",
    ];
    const started = performance.now();
    const thread = new Worker(new URL("./program-thread.mjs", import.meta.url), {
        workerData: {
            ...{ program: process.execPath, args: program, cwd: folder, seconds: 30 },
            ...{ env: ENGINE.environment({ target: folder, tmp: folder }), output: [file, file], maxOutput: 2 ** 20 },
        },
    });
    try {
        const answer = await new Promise((resolve) => {
            thread.once("message", resolve);
            thread.once("error", (error) => resolve({ uncaught: error.message }));
        });
        assert.match(answer.error ?? "", /could not be written/, JSON.stringify(answer));
        assert.ok(performance.now() - started < 10_000, "it was stopped at once, not by its time limit of 30 s");
        await until(() => existsSync(pidFile));
        await until(() => !isRunning(Number(readText(folder, "pid.txt"))), 5, "the program was stopped");
    } finally {
        await thread.terminate();
        closeSync(file);
        const pid = existsSync(pidFile) ? Number(readText(folder, "pid.txt")) : 0;
        if (pid && isRunning(pid)) process.kill(pid);
    }
});

test("looking for leftover programs doesn't stop this thread", async () => {
    // The list of programs once took 60 s, and nothing else in the tool could run meanwhile.
    let ticks = 0;
    const timer = setInterval(() => ticks++, 10);
    try {
        const started = performance.now();
        assert.deepEqual(await findStrays([newFolder()], ["node"]), []);
        const took = Math.round(performance.now() - started);
        assert.ok(ticks > 0, `no timer of this thread ran during the ${took} ms that the list took`);
    } finally {
        clearInterval(timer);
    }
});

test("the time since a program started is read as ps gives it", () => {
    assert.equal(elapsedSeconds("00:07"), 7);
    assert.equal(elapsedSeconds("12:34"), 754);
    assert.equal(elapsedSeconds("01:02:03"), 3723);
    assert.equal(elapsedSeconds("2-01:02:03"), 2 * 86400 + 3723);
    assert.equal(elapsedSeconds("-"), undefined);
});

test("strays are found by the folder they use, and nothing else is stopped", async () => {
    const [ours, elsewhere] = [newFolder(), newFolder()];
    for (const folder of [ours, elsewhere]) write(folder, { "stay.mjs": FAKE_FILES["stay.mjs"] });
    const start = (folder) => spawn(process.execPath, [join(folder, "stay.mjs")], { stdio: "ignore" });
    const [stray, other] = [start(ours), start(elsewhere)];
    const ended = new Promise((resolve) => stray.once("exit", resolve));
    try {
        await until(async () => (await findStrays([ours], ["node"])).length > 0);
        const found = (await findStrays([ours], ["node"])).map(({ pid }) => pid);
        assert.deepEqual(found, [stray.pid]);
        const otherName = "a program with another name is not ours, like an editor";
        assert.deepEqual(await findStrays([ours], ["cargo"]), [], otherName);
        assert.deepEqual(await findStrays([ours.slice(0, -1)], ["node"]), [], "only whole folder names count");
        const later = Date.now() + 60_000;
        assert.deepEqual(
            await stopStrays([ours], ["node"], later),
            [],
            "it started before the run, like a person's own",
        );
        assert.ok(isRunning(stray.pid), "a program that started before the run is not stopped");

        const stopped = await stopStrays([ours], ["node"], 0);
        assert.equal(stopped.length, 1);
        assert.ok(stopped[0].startsWith(`${stray.pid} `));
        await ended;
        assert.ok(isRunning(other.pid), "a program that uses another folder still runs");
        assert.deepEqual(await stopStrays([ours], ["node"], 0), []);
    } finally {
        other.kill();
        stray.kill();
    }
});

// ---------------------------------------------------------------------------------------------
// What the end of a check means

const ended = (more) => ({ code: 0, signal: null, stdout: "", stderr: "", ...more });
const text = (...lines) => `${lines.join("\n")}\n`;

// What cargo and Rust's test programs really print, from a small project.
const TWO_FAILED = text(
    "running 3 tests",
    "test tests::fits ... ok",
    "test tests::overflows - should panic ... FAILED",
    "test tests::adds ... FAILED",
    "",
    "failures:",
    "",
    "---- tests::overflows stdout ----",
    "note: test did not panic as expected at a/src/lib.rs:17:8",
    "---- tests::adds stdout ----",
    "",
    "thread 'tests::adds' (31064) panicked at a/src/lib.rs:7:5:",
    "attempt to subtract with overflow",
    "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace",
    "",
    "",
    "failures:",
    "    tests::adds",
    "    tests::overflows",
    "",
    "test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
);
const PASSED = text(
    "running 2 tests",
    "test tests::adds ... ok",
    "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
    "",
    "running 1 test",
    "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s",
);
const RERUN = "error: test failed, to rerun pass `-p a --lib`";
const crashed = (how) =>
    text(
        RERUN,
        "",
        "Caused by:",
        `  process didn't exit successfully: \`a.exe\` (${how})`,
        "note: test exited abnormally",
    );
const json = (...messages) => text(...messages.map((message) => JSON.stringify(message)));
const compilerError = (code, text, spans) => ({
    reason: "compiler-message",
    message: { level: "error", code, message: text, rendered: `error: ${text}`, spans },
});
const FAILED_BUILD = { reason: "build-finished", success: false };
const PLACE = [{ is_primary: true, file_name: "a/src/lib.rs" }];

test("failing tests keep their names and messages", () => {
    assert.deepEqual(failedTests(PASSED), []);
    const [adds, overflows] = failedTests(TWO_FAILED);
    assert.equal(adds.test, "tests::adds");
    assert.match(adds.message, /^thread 'tests::adds' .* panicked at a\/src\/lib\.rs:7:5:\nattempt to subtract/);
    assert.ok(!adds.message.includes("failures:"));
    assert.equal(overflows.test, "tests::overflows");
    assert.equal(overflows.message, "note: test did not panic as expected at a/src/lib.rs:17:8");
    assert.deepEqual(
        failedTests(TWO_FAILED.replaceAll("\n", "\r\n")).map(({ test: name }) => name),
        ["tests::adds", "tests::overflows"],
    );
});

test("tests are caught only with a failing test, and pass only if they ran", () => {
    const step = { name: "all tests", kind: "tests" };
    const result = judge(step, ended({ code: 101, stdout: PASSED + TWO_FAILED, stderr: RERUN }));
    assert.equal(result.result, "caught");
    assert.equal(result.test, "tests::adds");
    assert.match(result.message, /attempt to subtract with overflow/);
    assert.deepEqual(judge(step, ended({ stdout: PASSED })), {
        passed: true,
        tests: { programs: 2, passed: 3, ignored: 1 },
    });

    const overflow = "\nthread 'tests::adds' (32068) has overflowed its stack\n";
    const stack = { code: 0xc00000fd, stderr: overflow + crashed("exit code: 0xc00000fd, STATUS_STACK_OVERFLOW") };
    assert.deepEqual(judge(step, ended(stack)), {
        ...{ passed: false, result: "caught", test: "tests::adds" },
        message: "thread 'tests::adds' (32068) has overflowed its stack",
    });

    const unexplained = [
        { stdout: "" },
        { stdout: PASSED + TWO_FAILED },
        { code: 101, stdout: PASSED, stderr: "error: something else" },
        { code: 101, stdout: TWO_FAILED, stderr: crashed("exit code: 3") },
        { code: 3, stderr: crashed("exit code: 3") },
        { code: 0xc0000409, stderr: crashed("exit code: 0xc0000409, STATUS_STACK_BUFFER_OVERRUN") },
        { code: null, signal: "SIGKILL", stdout: PASSED },
        { code: 1, stdout: TWO_FAILED },
    ];
    for (const run of unexplained) assert.throws(() => judge(step, ended(run)), HarnessError, JSON.stringify(run));
});

test("a build is invalid only with an error in the code", () => {
    const step = { name: "build", kind: "build" };
    const part = (name, more) => ({
        ...{ reason: "compiler-artifact", manifest_path: join(TEMP, name, "Cargo.toml"), target: { name } },
        ...{ profile: { test: true }, executable: `${name}.exe`, fresh: false, ...more },
    });
    const built = [part("a"), part("b", { profile: { test: false }, fresh: true })];
    const finished = { reason: "build-finished", success: true };
    assert.deepEqual(judge(step, ended({ stdout: json(...built, finished) })), {
        passed: true,
        built: [
            { folder: join(TEMP, "a"), target: "a", fresh: false, program: "a.exe" },
            { folder: join(TEMP, "b"), target: "b", fresh: true },
        ],
    });

    for (const error of [
        compilerError({ code: "E0277" }, "cannot add", []),
        compilerError(null, "expected `}`", PLACE),
    ]) {
        const result = judge(step, ended({ code: 101, stdout: json(error, FAILED_BUILD) }));
        assert.equal(result.result, "invalid");
        assert.equal(result.message, `it does not compile\nerror: ${error.message.message}`);
    }

    const warning = compilerError(null, "unused", PLACE);
    warning.message.level = "warning";
    const unexplained = [
        {
            code: 101,
            stdout: json(compilerError(null, "linking with `link.exe` failed: exit code: 1181", []), FAILED_BUILD),
        },
        { code: 101, stdout: json(warning, FAILED_BUILD) },
        { code: 101, stderr: "error: could not execute process `rustc -vV` (never executed)" },
        { code: 101, stderr: "error: package ID specification `nothing` did not match any packages" },
        { code: 0, stdout: json(...built) },
        { code: null, signal: "SIGKILL" },
    ];
    for (const run of unexplained) assert.throws(() => judge(step, ended(run)), HarnessError, JSON.stringify(run));
});

test("a change that only Clippy notices names the lint", () => {
    const error = compilerError({ code: "clippy::identity_op" }, "this operation has no effect", PLACE);
    const step = { name: "clippy", kind: "lint" };
    assert.deepEqual(judge(step, ended({ code: 101, stdout: json(error, FAILED_BUILD) })), {
        ...{ passed: false, result: "caught", test: "clippy::identity_op" },
        message: "error: this operation has no effect",
    });
});

test("a change that Clippy cannot compile, for example in a bench, is invalid", () => {
    const step = { name: "clippy", kind: "lint" };
    const lint = compilerError({ code: "clippy::identity_op" }, "this operation has no effect", PLACE);
    for (const error of [
        compilerError({ code: "E0061" }, "this function takes 2 arguments but 1 argument was supplied", PLACE),
        compilerError(null, "expected `}`", PLACE),
    ]) {
        for (const messages of [[error], [lint, error]]) {
            assert.deepEqual(judge(step, ended({ code: 101, stdout: json(...messages, FAILED_BUILD) })), {
                ...{ passed: false, result: "invalid" },
                message: `it does not compile\nerror: ${error.message.message}`,
            });
        }
    }
});

test("an error about the build files or the compiler is a harness error, never a result", () => {
    // rustc --explain: crates that other code or another compiler made, or damaged metadata files.
    // E0152 is a second copy of the standard library, and E0602 an unknown lint on the command line.
    const codes = ["E0152", "E0460", "E0461", "E0462", "E0463", "E0464", "E0514", "E0519", "E0523", "E0602", "E0786"];
    const inCode = compilerError({ code: "E0277" }, "cannot add", PLACE);
    for (const kind of ["build", "lint"]) {
        const step = { name: kind, kind };
        for (const code of codes) {
            const outside = compilerError({ code }, "found invalid metadata files for crate `a`", PLACE);
            for (const messages of [[outside], [inCode, outside]]) {
                const run = ended({ code: 101, stdout: json(...messages, FAILED_BUILD) });
                assert.throws(() => judge(step, run), HarnessError, `${kind} ${code}`);
            }
        }
    }
    // Errors that the code itself causes stay results, including a wrong #[link] attribute.
    for (const code of ["E0277", "E0425", "E0455", "E0459"]) {
        const run = ended({ code: 101, stdout: json(compilerError({ code }, "x", PLACE), FAILED_BUILD) });
        assert.equal(judge({ name: "build", kind: "build" }, run).result, "invalid", code);
    }
});

test("the analyzer's type check and scripts must name an error in the code or a failing case", () => {
    const types = { name: "typecheck", kind: "types" };
    assert.deepEqual(judge(types, ended()), { passed: true });
    const error = "src/analysis/host.ts(3,7): error TS2322: Type 'string' is not assignable to type 'number'.";
    const result = judge(types, ended({ code: 2, stdout: text(error) }));
    assert.deepEqual([result.result, result.message], ["invalid", `it does not type-check\n${error}`]);
    const global = "error TS2688: Cannot find type definition file for 'node'.";
    assert.throws(() => judge(types, ended({ code: 2, stdout: text(global) })), HarnessError);

    const scriptStep = { name: "check:fixtures", kind: "script" };
    assert.deepEqual(judge(scriptStep, ended()), { passed: true });
    const cases = ["  ✗ calls a -> b is missing", "FAIL case.ts: compiler clean, Tree-sitter syntax errors"];
    for (const line of cases) {
        for (const output of [{ stdout: text("fixture x", line) }, { stderr: text(line) }]) {
            assert.deepEqual(judge(scriptStep, ended({ code: 1, ...output })), {
                ...{ passed: false, result: "caught", test: "check:fixtures", message: line.trim() },
            });
        }
    }
    const unexplained = [
        { code: 1, stderr: "Error: Cannot find module 'typescript'" },
        { code: 1, stderr: "no fixtures under tests/fixtures" },
        { code: 3, stderr: text(cases[1]) },
        { code: null, signal: "SIGKILL", stderr: text(cases[1]) },
    ];
    for (const run of unexplained)
        assert.throws(() => judge(scriptStep, ended(run)), HarnessError, JSON.stringify(run));
});

test("a problem of the computer is a harness error in every step, even if a test failed because of it", () => {
    const failures = {
        tests: { code: 101, stdout: TWO_FAILED, stderr: RERUN },
        build: { code: 101, stdout: json(compilerError({ code: "E0277" }, "cannot add", PLACE), FAILED_BUILD) },
        lint: { code: 101, stdout: json(compilerError({ code: "dead_code" }, "unused", PLACE), FAILED_BUILD) },
        types: { code: 2, stdout: "src/x.ts(3,7): error TS2322: wrong\n" },
        script: { code: 1, stderr: "FAIL case.ts\n" },
    };
    const messages = [
        "the analyzer ended with exit code: 0xc0000142",
        "the analyzer ended with exit code 0xC0000142, STATUS_DLL_INIT_FAILED",
        "Error: Command failed with exit code 3221225794",
        "exit status -1073741502",
        "(exit code: 0xc000013a, STATUS_CONTROL_C_EXIT)",
        "ENOSPC: no space left on device, write",
        "There is not enough space on the disk. (os error 112)",
        "No space left on device (os error 28)",
        "The paging file is too small for this operation to complete. (os error 1455)",
        "memory allocation of 1024 bytes failed",
        "Access is denied. (os error 5)",
        "The process cannot access the file because it is being used by another process. (os error 32)",
        "The process cannot access the file because another process has locked a portion of the file. (os error 33)",
        "Error: listen EADDRINUSE: address already in use 127.0.0.1:3000",
        "Address already in use (os error 98)",
        "Only one usage of each socket address is normally permitted. (os error 10048)",
        "Error: EBUSY: resource busy or locked, rename 'a' -> 'b'",
    ];
    for (const [kind, failure] of Object.entries(failures)) {
        const step = { name: `the ${kind} step`, kind };
        assert.notEqual(judge(step, ended(failure)).passed, true, kind);
        for (const message of messages) {
            for (const output of ["stdout", "stderr"]) {
                const run = ended({ ...failure, [output]: `${failure[output] ?? ""}${message}\n` });
                assert.throws(() => judge(step, run), HarnessError, `${kind}: ${message}`);
            }
        }
        for (const code of [0xc0000142, 0xc0000135, 0xc000013a]) {
            assert.throws(() => judge(step, ended({ ...failure, code })), HarnessError, `${kind}: ${code}`);
        }
    }
    const digits = ended({ ...failures.tests, stdout: `${TWO_FAILED}id 13221225794, 0xc0000142f, x-1073741502\n` });
    assert.equal(judge({ name: "x", kind: "tests" }, digits).result, "caught", "longer numbers are something else");
    // A test of the semantic analyzer uses EACCES as a made-up reason, so it is not a problem here.
    for (const other of ["(os error 50)", "(os error 328)", 'Unreadable("EACCES")', "EPERM"]) {
        const run = ended({ ...failures.tests, stdout: `${TWO_FAILED}${other}\n` });
        assert.equal(judge({ name: "x", kind: "tests" }, run).result, "caught", other);
    }
});

test("a build that was made from other code than the copy has now is noticed", () => {
    // `current` is the code in the copy now, and `changed` the package that holds the changed file.
    const state = (current, folder) => ({ current, changed: (found) => found === folder });
    const unchanged = state("unchanged");
    const inA = state("change X", "a");
    const fresh = [{ folder: "a", fresh: true }];
    const compiled = [{ folder: "a", fresh: false }];
    const memory = new BuildMemory();
    memory.check("build", [...compiled, { folder: "b", fresh: false }], unchanged);
    memory.check("build", [...fresh, { folder: "b", fresh: true }], unchanged);

    assert.throws(() => memory.check("build", fresh, inA), /reused a built from unchanged, but the code is change X/);
    memory.check("build", [...compiled, ...fresh], inA);
    memory.check("build", [{ folder: "b", fresh: true }], inA);
    assert.throws(() => memory.check("lint", fresh, inA), HarnessError, "other settings are another build");
    assert.throws(() => new BuildMemory().check("build", fresh, inA), HarnessError, "nothing is known yet");

    assert.throws(
        () => memory.check("build", fresh, unchanged),
        /reused a built from change X, but the code is unchanged/,
    );
    memory.check("build", compiled, unchanged);
    memory.check("build", fresh, unchanged);
});

test("a changed file counts as compiled only if a new dep-info file lists it", () => {
    const [target, copy] = [newFolder(), newFolder()];
    const file = join(copy, "crates", "a b", "src", "lib.rs");
    const since = Date.now();
    // rustc's own file lists paths from the workspace's folder, and escapes spaces.
    const relative = `${join(target, "debug/build/a/1/out/a-1.d")}: crates/a\\ b/src/lib.rs crates/a\\ b/src/x.rs\n`;
    write(target, { "debug/build/a/1/out/a-1.d": relative });
    assert.ok(wasCompiled(target, copy, file, since));
    assert.ok(!wasCompiled(target, copy, join(copy, "crates", "a b", "src", "unused.rs"), since), "not listed");
    assert.ok(!wasCompiled(target, copy, file, since + 60_000), "listed only before the change");
    // Cargo's file beside the program has whole paths.
    const [other, second] = [newFolder(), newFolder()];
    write(other, { "debug/liba.d": `${join(other, "debug/liba.rlib")}: ${file.replaceAll(" ", "\\ ")}\n` });
    assert.ok(wasCompiled(other, second, file, since));
    write(other, { "incremental/a/x.d": `x: ${join(second, "y.rs")}\n` });
    assert.ok(!wasCompiled(other, second, join(second, "y.rs"), since), "incremental/ is not a build's list");

    // The crate roots that read a file: rustc lists the crate root first, then what it includes.
    const [built, workspace] = [newFolder(), newFolder()];
    const shared = join(workspace, "crates", "b", "src", "x.rs");
    write(built, {
        "debug/build/c/1/out/c-1.d":
            "c-1.d: crates/c/src/lib.rs crates/b/src/x.rs\n\ncrates/c/src/lib.rs:\ncrates/b/src/x.rs:\n",
        "debug/build/b/1/out/b-1.d": "b-1.d: crates/b/src/lib.rs crates/b/src/x.rs\n",
        "debug/build/a/1/out/a-1.d": "a-1.d: crates/a/src/lib.rs\n",
    });
    const roots = readersOf(built, workspace, shared, since).map((path) => parse(path).dir.split(/[\\/]/).at(-2));
    assert.deepEqual(roots.sort(), ["b", "c"]);
    assert.deepEqual(readersOf(built, workspace, shared, since + 60_000), [], "only lists written since the change");

    // The runner asks the build folder which packages read the changed file.
    const pkg = (name) => ({ manifest_path: join(workspace, "crates", name, "Cargo.toml"), dependencies: [] });
    const packages = ["a", "b", "c"].map(pkg);
    const folder = (name) => join(workspace, "crates", name);
    const reaches = reachesFor(packages, built, workspace, { file: "crates/b/src/x.rs", changedAt: since });
    assert.deepEqual(
        ["a", "b", "c"].filter((name) => reaches(folder(name))),
        ["b", "c"],
    );
    const later = reachesFor(packages, built, workspace, { file: "crates/b/src/x.rs", changedAt: since + 60_000 });
    assert.deepEqual(
        ["a", "b", "c"].filter((name) => later(folder(name))),
        ["b"],
    );
});

test("a package that was built again while a change was in the copy is not reused for other code", () => {
    const state = (current, folder) => ({ current, changed: (found) => found === folder });
    const memory = new BuildMemory();
    const all = (fresh) => ["a", "b", "c"].map((folder) => ({ folder, fresh }));
    memory.check("build", all(false), state("unchanged"));

    // b depends on a, so it is built again with the change in a. c doesn't depend on a.
    const withChange = [
        { folder: "a", fresh: false },
        { folder: "b", fresh: false },
        { folder: "c", fresh: true },
    ];
    memory.check("build", withChange, state("change X", "a"));
    assert.throws(
        () => memory.check("build", [{ folder: "a", fresh: false }, ...all(true).slice(1)], state("unchanged")),
        /reused b built from change X, but the code is unchanged/,
    );
    assert.throws(
        () => memory.check("build", [{ folder: "a", fresh: false }, ...all(true).slice(1)], state("change Y", "a")),
        /reused b built from change X, but the code is change Y/,
    );

    // A change in TypeScript is in no package, but a package that embeds it is built again.
    const analyzer = new BuildMemory();
    analyzer.check("build", all(false), state("unchanged"));
    analyzer.check(
        "build",
        [
            { folder: "b", fresh: false },
            { folder: "a", fresh: true },
        ],
        state("change T"),
    );
    assert.throws(
        () => analyzer.check("build", [{ folder: "b", fresh: true }], state("unchanged")),
        /reused b built from change T/,
    );
    analyzer.check("build", [{ folder: "a", fresh: true }], state("unchanged"));
});

test("a package built again only because an earlier change was put back is built from unchanged code", () => {
    const root = parse(process.cwd()).root;
    const at = (name) => join(root, "w", name);
    const pkg = (name, ...uses) => ({
        manifest_path: join(at(name), "Cargo.toml"),
        dependencies: [{ name: "outside" }, ...uses.map((used) => ({ name: used, path: at(used) }))],
    });
    // b uses a, and d uses b. c uses nothing. e is inside c's folder, but is a package of its own.
    const packages = [pkg("a"), pkg("b", "a"), pkg("c"), pkg("d", "b"), pkg(join("c", "e"))];
    const names = ["a", "b", "c", "d", join("c", "e")];
    // `readers` are the crate roots whose compiler read the changed file (from dep-info files).
    const reachedFrom = (file, readers = []) => {
        const reaches = reachedBy(packages, join(root, "w", file), () => readers.map((name) => join(root, "w", name)));
        return names.filter((name) => reaches(at(name)));
    };
    assert.deepEqual(reachedFrom("b/src/lib.rs", ["b/src/lib.rs"]), ["b", "d"]);
    assert.deepEqual(reachedFrom("a/src/x/y.rs"), ["a", "b", "d"]);
    assert.deepEqual(reachedFrom("c/e/src/lib.rs"), [join("c", "e")], "the nearest package holds the file");
    assert.deepEqual(reachedFrom("c/src/lib.rs"), ["c"]);
    // c doesn't use b, but reads b's file with include! or #[path].
    assert.deepEqual(reachedFrom("b/src/x.rs", ["b/src/lib.rs", "c/src/lib.rs"]), ["b", "c", "d"]);
    assert.deepEqual(reachedFrom("b/src/x.rs", ["c/e/tests/t.rs"]), ["b", "d", join("c", "e")], "a test's root");
    // A file in no package reaches the packages whose compiler read it, and their users.
    assert.deepEqual(reachedFrom("ts/x.ts"), []);
    assert.deepEqual(reachedFrom("ts/x.ts", ["a/src/lib.rs"]), ["a", "b", "d"]);
    // A crate root in no package of the list: where its build goes isn't known, so all count.
    assert.deepEqual(reachedFrom("ts/x.ts", ["elsewhere/src/lib.rs"]), names);
    assert.deepEqual(reachedFrom("c/src/lib.rs", ["c/src/lib.rs", "elsewhere/src/lib.rs"]), names);
    let questions = 0;
    const counted = reachedBy(packages, at("a/src/lib.rs"), () => (questions++, []));
    assert.equal(questions, 0, "not asked before a package is looked at");
    assert.ok(counted(at("a")) && counted(at("b")) && !counted(at("c")));
    assert.equal(questions, 1, "asked once for each change");

    // The trial of 3 December: X changes a; Y changes b, and a is built again because X was put
    // back; Z changes d, and Cargo reuses the build of a from Y's time.
    const state = (current, name) => {
        const file = join(at(name), "src", "lib.rs");
        return { current, changed: (folder) => folder === at(name), reaches: reachedBy(packages, file, () => [file]) };
    };
    const built = (fresh, ...names) => names.map((name) => ({ folder: at(name), fresh }));
    const memory = new BuildMemory();
    memory.check("build", built(false, "a", "b", "c", "d"), { current: "unchanged", changed: () => false });
    memory.check("build", [...built(false, "a", "b", "d"), ...built(true, "c")], state("change X", "a"));
    memory.check("build", [...built(false, "a", "b", "d"), ...built(true, "c")], state("change Y", "b"));
    memory.check("build", [...built(true, "a", "c"), ...built(false, "b", "d")], state("change Z", "d"));
    // A package that the change reached is still not reused for other code.
    assert.throws(
        () => memory.check("build", built(true, "a", "b", "c", "d"), { current: "unchanged", changed: () => false }),
        /reused .*d built from change Z, but the code is unchanged/,
    );
    // Without `reaches`, every package that was built again counts as built from the change.
    const strict = new BuildMemory();
    strict.check("build", built(false, "a"), { current: "change Y", changed: () => false });
    assert.throws(
        () => strict.check("build", built(true, "a"), { current: "change Z", changed: () => false }),
        /a built from change Y, but the code is change Z/,
    );
});

// ---------------------------------------------------------------------------------------------
// Preparing a work folder

const control = (id, replace, expect) => ({ ...change(id, replace), expect });

test("a folder is prepared only if the unchanged code passes and every control case is as expected", async () => {
    const root = makeRepository(FAKE_FILES);
    const controls = [
        control("caught", "BUG", { result: "caught", test: "check" }),
        { ...control("missing", "x", { result: "invalid", message: "the text to replace occurs 0 times" }), find: "?" },
        control("comment", "GOOD # comment", { result: "survived" }),
    ];
    const attempt = async (more, change_ = (files) => files) => {
        const work = join(newFolder(), "work");
        const lines = [];
        write(root, change_({ ...FAKE_FILES }));
        const options = { work, minutes: 1, changeMinutes: 1, print: (line) => lines.push(line) };
        await prepare(fakeProject(root, { steps: [CHECK, TESTS], controls, ...more }), options);
        return { work, lines };
    };
    const { work, lines } = await attempt({});
    const result = JSON.parse(readText(work, "prepared.json"));
    assert.deepEqual(result.tests, { "all tests": { programs: 1, passed: 2, ignored: 1 } });
    assert.deepEqual(
        result.controls.map(({ id, result: got }) => [id, got]),
        [
            ["caught", "caught"],
            ["missing", "invalid"],
            ["comment", "survived"],
        ],
    );
    assert.equal(result.commit, "none");
    assert.ok(lines.includes("running every check on the unchanged code"));
    assert.deepEqual(hashFolder(join(work, "copy")), JSON.parse(readText(work, "copy.json")));
    assert.ok(!existsSync(join(work, "lock")));
    await refuses(prepare(fakeProject(root), { work, minutes: 1, changeMinutes: 1 }), /not empty/);

    const { work: orphaned } = await attempt({ controls: [] }, (files) => ({ ...files, "src/code.txt": "ORPHAN" }));
    const { stopped } = JSON.parse(readText(orphaned, "unchanged.json"));
    assert.equal(stopped?.length, 1, "the program that the check left behind was stopped");
    await allEnded(orphaned);

    const broken = (files) => ({ ...files, "src/code.txt": "BUG\n" });
    await harnessError(attempt({}, broken), /unchanged code did not pass every check.*check: FAIL the case/);
    const wrongTests = [{ ...controls[0], expect: { result: "caught", test: "another test" } }];
    await harnessError(attempt({ controls: wrongTests }), /control case caught should have given/);
    const survives = [control("broken-check", "harmless", { result: "caught" })];
    await harnessError(attempt({ controls: survives }), /control case broken-check should have given.*"survived"/);
    const wrongReason = [{ ...controls[1], expect: { result: "invalid", message: "it does not compile" } }];
    await harnessError(attempt({ controls: wrongReason }), /control case missing should have given/);
    await refuses(attempt({ problems: () => ["ci.yml runs a new command"] }), /ci\.yml runs a new command/);
});

test("without a finished preparation, nothing is scored", async () => {
    const root = makeRepository({ ...FAKE_FILES, "src/code.txt": "BUG\n" });
    const [work, list] = [join(newFolder(), "work"), join(newFolder(), "list.json")];
    writeFileSync(list, JSON.stringify([change("A", "x")]));
    const options = { work, list, minutes: 1, changeMinutes: 1 };
    await refuses(run(fakeProject(root), options), /was not prepared/);
    await assert.rejects(prepare(fakeProject(root), options), HarnessError);
    await refuses(run(fakeProject(root), options), /was not prepared/);
    const slow = fakeProject(makeRepository({ ...FAKE_FILES, "src/code.txt": "HANGS\n" }));
    const limits = { work: join(newFolder(), "work"), minutes: 8 * SECOND, changeMinutes: 1 };
    await harnessError(prepare(slow, limits), /the time for the whole run was up/);
    await allEnded(limits.work);
});

// ---------------------------------------------------------------------------------------------
// Scoring

test("every kind of result is recorded, counted, and protected by hashes", async () => {
    const list = [
        change("bug", "BUG"),
        change("harmless", "harmless"),
        { ...change("twice", "x"), find: "line" },
        { ...change("no-file", "x"), file: "src/missing.txt" },
        change("hangs", "HANGS"),
        change("orphan", "ORPHAN"),
    ];
    const { project, options } = await prepared(list);
    const { work } = options;
    const before = JSON.parse(readText(work, "copy.json"));
    const lines = [];
    const all = { ...options, changeMinutes: 10 * SECOND, print: (line) => lines.push(line) };
    const totals = await run(project, all);

    const results = resultsOf(work);
    assert.deepEqual(
        results.map(({ id, result }) => [id, result]),
        [
            ["bug", "caught"],
            ["harmless", "survived"],
            ["twice", "invalid"],
            ["no-file", "invalid"],
            ["hangs", "timeout"],
            ["orphan", "survived"],
        ],
    );
    const [bug, , twice, noFile, hangs, orphan] = results;
    assert.deepEqual([bug.step, bug.test, bug.message], ["check", "check", "FAIL the case that BUG breaks"]);
    assert.ok(readdirSync(join(work, bug.logs)).includes("01-check.err.txt"));
    assert.equal(twice.message, "the text to replace occurs 2 times");
    assert.equal(noFile.message, "the copy has no such file");
    assert.equal(hangs.message, '"check" had not ended when the time was up');

    // The check, its child, its grandchild, the detached one, and the orphan.
    const programs = startedPrograms(work);
    assert.equal(programs.length, 5);
    await allEnded(work);
    assert.equal(orphan.stopped.length, 1, "the program that the check left behind was stopped");
    assert.ok(orphan.stopped[0].startsWith(`${programs.at(-1)} `));

    assert.deepEqual(hashFolder(join(work, "copy")), before);
    assert.deepEqual(totals.totals, { caught: 1, survived: 2, timeout: 1, invalid: 2, "not run": 0 });
    assert.deepEqual(totals.ids.survived, ["harmless", "orphan"]);
    assert.deepEqual(countResults(work).totals, totals.totals);
    assert.deepEqual(JSON.parse(readText(work, "totals.json")).totals, totals.totals);
    assert.match(lines[0], /^1\/6 bug: caught by "check": check, /);

    // A complete run is final, and refusing it changes nothing.
    assert.deepEqual(changedEvidence(work), []);
    const evidence = hashFolder(work);
    await refuses(run(project, all), /this run is complete/);
    assert.deepEqual(hashFolder(work), evidence);
    const path = join(work, "results", "002-harmless.json");
    writeFileSync(path, readFileSync(path, "utf8").replace("survived", "caught"));
    assert.deepEqual(changedEvidence(work), ["results/002-harmless.json"]);
});

test("the limit for the whole run stops the current change, and no other one starts", async () => {
    const { project, options } = await prepared([change("a", "x"), change("hangs", "HANGS"), change("b", "BUG")]);
    const started = performance.now();
    const totals = await run(project, { ...options, minutes: 20 * SECOND });
    assert.ok(performance.now() - started < 50_000, "the limit is hard");
    assert.deepEqual(totals.totals, { caught: 0, survived: 1, timeout: 0, invalid: 0, "not run": 2 });
    const [, hangs, b] = resultsOf(options.work);
    assert.match(hangs.message, /was up while it was checked/);
    assert.match(b.message, /was up before it started/);
    assert.equal(b.logs, undefined);
    await allEnded(options.work);
});

test("a harness error stops the run without a score, and a resumed run keeps every earlier result", async () => {
    const { project, options } = await prepared([change("a", "x"), change("b", "BUG"), change("c", "y")]);
    const { work } = options;
    const trouble = join(work, "tmp", "computer-trouble");
    const print = (line) => line.includes("1/3 a") && writeFileSync(trouble, "");
    await harnessError(run(project, { ...options, print }), /Windows could not start a program.*0xc0000142/s);
    assert.deepEqual(
        resultsOf(work).map(({ id, result }) => [id, result]),
        [["a", "survived"]],
    );
    assert.deepEqual(hashFolder(join(work, "copy")), JSON.parse(readText(work, "copy.json")), "the file is back");
    assert.deepEqual(countResults(work).missing, ["b", "c"]);
    assert.equal(changedEvidence(work), undefined, "the run is not complete");
    const first = readText(work, "results/001-a.json");

    // As long as the problem lasts, resuming gives no score either.
    await harnessError(run(project, options), /Windows could not start a program/);
    rmSync(trouble);
    const totals = await run(project, options);
    assert.deepEqual(totals.ids, { caught: ["b"], survived: ["a", "c"], timeout: [], invalid: [], "not run": [] });
    assert.equal(readText(work, "results/001-a.json"), first);
    const logs = readdirSync(join(work, "logs")).sort();
    assert.deepEqual(logs, ["001-a", "002-b", "002-b.2", "002-b.3", "003-c", "unchanged"]);
    const events = readText(work, "events.jsonl")
        .trim()
        .split("\n")
        .map((line) => JSON.parse(line));
    assert.equal(events.filter(({ event }) => event === "run stopped").length, 2);
    assert.deepEqual(changedEvidence(work), []);
});

test("no change is started when the disk is almost full", async () => {
    const { project, options } = await prepared([change("a", "x")]);
    const full = { ...project, spaceForOne: Number.MAX_VALUE };
    await harnessError(run(full, options), /the disk is almost full/);
    assert.deepEqual(resultsOf(options.work), []);
    assert.ok(!existsSync(join(options.work, "logs", "001-a")));
    assert.deepEqual((await run(project, options)).ids.survived, ["a"]);
});

test("a failure that nothing explains, or a check that writes into the copy, is a harness error", async () => {
    for (const [word, message] of [
        ["CRASH", /without naming a failing case.*exit code 3/s],
        ["WRITES", /the copy has changed: src\/new\.txt/],
    ]) {
        const { project, options } = await prepared([change("a", word)]);
        await harnessError(run(project, options), message);
        assert.deepEqual(resultsOf(options.work), []);
        assert.equal(readText(options.work, "copy/src/code.txt"), FAKE_FILES["src/code.txt"]);
    }
});

test("a stale build, or a change in which tests ran, is a harness error", async () => {
    const fewer = await prepared([change("a", "FEWER")], { steps: [TESTS] });
    const counts = /ran other tests than for the unchanged code.*"passed":1.*instead of.*"passed":2/;
    await harnessError(run(fewer.project, fewer.options), counts);
    const stale = await prepared([change("a", "STALE")], { steps: [BUILD] });
    await harnessError(run(stale.project, stale.options), /Cargo reused .* but the code is change a/);
});

test("the first steps come first, and no step runs twice", async () => {
    const first = { ...TESTS, name: "own tests" };
    const more = { firstSteps: () => [first, CHECK], steps: [BUILD, CHECK, TESTS] };
    const { project, options } = await prepared([change("a", "x")], more);
    await run(project, options);
    const names = resultsOf(options.work)[0].steps.map(({ name }) => name);
    assert.deepEqual(names, ["own tests", "check", "build", "all tests"]);
});

test("when the whole run's time is up too, the change is not run, not a timeout", () => {
    // The arguments are the seconds that were left for the change and for the whole run.
    assert.equal(timeUpResult(-1, 5), "timeout");
    assert.equal(timeUpResult(0, 5), "timeout");
    assert.equal(timeUpResult(5, -1), "not run");
    assert.equal(timeUpResult(3, 3), "not run");
    assert.equal(timeUpResult(-2, -1), "not run");
    assert.equal(timeUpResult(-1, -2), "not run");
    assert.equal(timeUpResult(-1, 0), "not run");
});

test("the clock counts the longer of its two times, so time while the computer sleeps counts too", () => {
    // The steady clock can stop while the computer sleeps. Then the computer's clock is ahead.
    const asleep = new Clock(join(newFolder(), "clock.jsonl"), 60, {
        steady: performance.now(),
        wall: Date.now() - 5000,
    });
    // The computer's clock can be set back. Then the steady clock is ahead.
    const setBack = new Clock(join(newFolder(), "clock.jsonl"), 60, {
        steady: performance.now() - 5000,
        wall: Date.now(),
    });
    try {
        for (const clock of [asleep, setBack]) assert.ok(clock.used >= 5 && clock.used < 10, `${clock.used} s`);
        assert.ok(asleep.left <= 55);
    } finally {
        asleep.stop();
        setBack.stop();
    }
});

test("time used before the clock file is written counts too, and the totals give the limit", async () => {
    const { project, options } = await prepared([change("a", "x")]);
    const slow = {
        ...project,
        versions: () => {
            const until = performance.now() + 1500;
            while (performance.now() < until);
            return project.versions();
        },
    };
    const totals = await run(slow, options);
    const first = JSON.parse(readText(options.work, "run-clock.jsonl").split("\n")[0]);
    assert.ok(first.used >= 1.4, `only ${first.used} s were noted at the start`);
    assert.equal(totals.limitSeconds, 60);
});

test("after a harness error, the owner can skip that change, and it is counted as not run", async () => {
    const { project, options } = await prepared([change("a", "x"), change("b", "CRASH"), change("c", "BUG")]);
    await harnessError(run(project, options), /without naming a failing case/);
    await refuses(run(project, { ...options, skip: ["a"] }), /a already has a result/);
    await refuses(run(project, { ...options, skip: ["z"] }), /the list has no change z/);
    const totals = await run(project, { ...options, skip: ["b"] });
    assert.deepEqual(totals.ids, { caught: ["c"], survived: ["a"], timeout: [], invalid: [], "not run": ["b"] });
    assert.deepEqual(totals.skipped, ["b"]);
    const b = resultsOf(options.work)[1];
    assert.equal(b.skipped, true);
    assert.match(b.message, /skipped/);
    assert.deepEqual(countResults(options.work).skipped, ["b"]);
});

test("each check has a temporary folder of its own", async () => {
    const { project, options } = await prepared([change("leaves", "LEAVES"), change("next", "x")]);
    const totals = await run(project, options);
    assert.deepEqual(totals.ids.survived, ["leaves", "next"], "the next change didn't see the file");
    assert.ok(existsSync(join(options.work, "tmp", "001-leaves", "left.txt")));
});

test("a run is resumed only with the same list, copy, tool and settings", async () => {
    const list = [change("a", "x"), change("b", "BUG")];
    const { project, options } = await prepared(list);
    const { work } = options;
    const trouble = join(work, "tmp", "computer-trouble");
    const print = (line) => line.includes("1/2 a") && writeFileSync(trouble, "");
    await assert.rejects(run(project, { ...options, print }), HarnessError);
    rmSync(trouble);

    /** Changes a file, expects a refusal that changes nothing else, and puts the file back. */
    const refusesWith = async (file, edit, message, more = {}, otherProject = project) => {
        const original = file && readFileSync(file);
        if (file) writeFileSync(file, edit(original.toString()));
        const before = hashFolder(work);
        await refuses(run(otherProject, { ...options, ...more }), message);
        assert.deepEqual(hashFolder(work), before, "a refused run changes nothing");
        if (file) writeFileSync(file, original);
    };
    const otherList = join(newFolder(), "list.json");
    writeFileSync(otherList, JSON.stringify([list[0], change("b", "HARMLESS")]));
    await refusesWith(undefined, undefined, /another run. Different: list$/, { list: otherList });
    await refusesWith(undefined, undefined, /Different: settings$/, { minutes: 2 });
    await refusesWith(undefined, undefined, /Different: settings$/, { changeMinutes: 2 });
    const otherVersions = fakeProject(project.root, { versions: () => ({ node: "another" }) });
    await refusesWith(undefined, undefined, /Different: settings$/, {}, otherVersions);
    const otherHash = (key) => (content) => {
        const value = JSON.parse(content);
        (value.identity ?? value)[key] = "0".repeat(64);
        return JSON.stringify(value);
    };
    await refusesWith(join(work, "run.json"), otherHash("tool"), /Different: tool$/);
    await refusesWith(join(work, "prepared.json"), otherHash("tool"), /different from the preparation: tool/);
    const otherFile = (content) => content.replace(/"src\/other\.txt": "\w/, '"src/other.txt": "?');
    await refusesWith(join(work, "copy.json"), otherFile, /Different: copy$/);

    // A damaged result is neither counted nor replaced.
    const result = join(work, "results", "001-a.json");
    await refusesWith(result, (content) => content.slice(0, 40), /cannot be read/);
    await refusesWith(result, (content) => content.replace('"a"', '"z"'), /not a result of a/);
    write(work, { "results/003-z.json": "{}" });
    assert.throws(() => countResults(work), /belong to no change: 003-z\.json/);
    rmSync(join(work, "results/003-z.json"));

    // The files in the copy are compared too, not only their recorded hashes.
    writeFileSync(join(work, "copy/src/other.txt"), "changed");
    await refuses(run(project, options), /the copy is not the one that was prepared. Different: src\/other\.txt/);
    writeFileSync(join(work, "copy/src/other.txt"), FAKE_FILES["src/other.txt"]);

    assert.deepEqual((await run(project, options)).ids.caught, ["b"]);
});

test("resuming gives a run no more time, and a run that ended without warning loses a little", async () => {
    const { project, options } = await prepared([change("a", "x")]);
    const { work } = options;
    const trouble = join(work, "tmp", "computer-trouble");
    writeFileSync(trouble, "");
    await assert.rejects(run(project, options), HarnessError);
    rmSync(trouble);
    const clock = join(work, "run-clock.jsonl");
    const last = JSON.parse(readFileSync(clock, "utf8").trim().split("\n").at(-1));
    assert.ok(last.used > 0 && last.ended);

    // 56 s were used when the tool ended without warning, so the 5 s after that count too. The
    // last line is cut off.
    appendFileSync(clock, `${JSON.stringify({ used: 56, ended: false })}\n{"used": 5`);
    const totals = await run(project, options);
    assert.deepEqual(totals.ids["not run"], ["a"]);
    assert.ok(totals.usedSeconds > 60);
});

test("only one run at a time uses a work folder", async () => {
    const { project, options } = await prepared([change("a", "x")]);
    const lock = join(options.work, "lock");
    writeFileSync(lock, String(process.ppid));
    await refuses(run(project, options), new RegExp(`process ${process.ppid} is using this work folder`));
    assert.equal(readFileSync(lock, "utf8"), String(process.ppid), "the lock of the other run stays");

    const ended = spawnSync(process.execPath, ["--version"]).pid;
    writeFileSync(lock, String(ended));
    assert.deepEqual((await run(project, options)).ids.survived, ["a"]);
    assert.ok(!existsSync(lock));
});

test("Ctrl+C stops every program, puts the file back and records no result", async () => {
    const { project, options } = await prepared([change("a", "HANGS")]);
    const { work } = options;
    const interrupt = new AbortController();
    const running = run(project, { ...options, interrupt: interrupt.signal });
    await until(() => existsSync(join(work, "tmp/pids.txt")) && startedPrograms(work).length === 4);
    interrupt.abort();
    await harnessError(running, /was stopped: interrupted/);
    await allEnded(work);
    assert.deepEqual(resultsOf(work), []);
    assert.equal(readText(work, "copy/src/code.txt"), FAKE_FILES["src/code.txt"]);
});

test("after the tool itself is killed, a resumed run repairs the copy and goes on", async () => {
    const { project, options } = await prepared([change("a", "x"), change("b", "HANGS"), change("c", "BUG")]);
    const { work } = options;
    const all = { ...options, changeMinutes: 15 * SECOND };
    const env = { ...process.env, SCORE_TEST_RUN: JSON.stringify({ root: project.root, ...all }) };
    const tool = spawn(process.execPath, [fileURLToPath(import.meta.url)], { env, stdio: "ignore" });
    const ended = new Promise((resolve) => tool.once("exit", resolve));
    await until(() => existsSync(join(work, "tmp/pids.txt")) && startedPrograms(work).length === 4);
    tool.kill("SIGKILL");
    await ended;
    assert.match(readText(work, "copy/src/code.txt"), /HANGS/, "the change is still in the copy");
    assert.equal(Number(readText(work, "lock")), tool.pid);

    // Its programs may still use the copy. The new run does not know who started them.
    await refuses(run(project, all), /still running. End them first:\n {2}\d+ /);
    for (const pid of startedPrograms(work)) if (isRunning(pid)) process.kill(pid, "SIGKILL");
    await until(() => !startedPrograms(work).some(isRunning));
    rmSync(join(work, "tmp/pids.txt"));

    const totals = await run(project, all);
    assert.deepEqual(totals.ids, { caught: ["c"], survived: ["a"], timeout: ["b"], invalid: [], "not run": [] });
    assert.match(readText(work, "events.jsonl"), /put back a file.*"file":"src\/code\.txt"/);
    assert.deepEqual(hashFolder(join(work, "copy")), JSON.parse(readText(work, "copy.json")));
});

// ---------------------------------------------------------------------------------------------
// A real Cargo workspace

const CARGO_FILES = {
    "rust-toolchain.toml": readFileSync(join(ROOT, "rust-toolchain.toml")),
    "Cargo.toml": '[workspace]\nresolver = "3"\nmembers = ["crates/a", "crates/b"]\n',
    "Cargo.lock": text(
        ...["version = 4", "", "[[package]]", 'name = "a"', 'version = "0.0.0"', ""],
        ...["[[package]]", 'name = "b"', 'version = "0.0.0"', "dependencies = [", ' "a",', "]"],
    ),
    "crates/a/Cargo.toml":
        '[package]\nname = "a"\nversion = "0.0.0"\nedition = "2024"\n\n[lib]\ndoctest = false\n\n' +
        '[[bench]]\nname = "speed"\nharness = false\n',
    // Only Clippy builds a bench, because of --all-targets. "cargo test" doesn't.
    "crates/a/benches/speed.rs": "fn main() {\n    assert_eq!(a::quadruple(1), 4);\n}\n",
    "crates/b/Cargo.toml":
        '[package]\nname = "b"\nversion = "0.0.0"\nedition = "2024"\n\n[dependencies]\na = { path = "../a" }\n',
    "crates/a/src/lib.rs": `pub fn double(x: u32) -> u32 {
    x * 2
}

/// Only the crate b tests this.
pub fn triple(x: u32) -> u32 {
    x * 3
}

/// Nothing tests this.
pub fn quadruple(x: u32) -> u32 {
    x * 4
}

#[cfg(test)]
mod tests {
    #[test]
    fn doubles() {
        assert_eq!(super::double(2), 4, "two times two");
    }
}
`,
    // No module includes this file, so it is never compiled.
    "crates/a/src/unused.rs": "pub fn unused() -> u32 {\n    1\n}\n",
    "crates/b/src/lib.rs": `pub fn six_times(x: u32) -> u32 {
    a::triple(a::double(x))
}

#[cfg(test)]
mod tests {
    #[test]
    fn multiplies() {
        assert_eq!(super::six_times(1), 6);
    }
}
`,
};

const cargo = (name, kind, ...args) => ({ name, kind, program: "cargo", args: [...args, "--workspace", "--locked"] });
const CARGO_BUILD = cargo("build", "build", "test", "--no-run", "--message-format=json");
const CARGO_CLIPPY = cargo("clippy", "lint", "clippy", "--all-targets", "--message-format=json");
const CARGO_STEPS = [
    CARGO_BUILD,
    cargo("all tests", "tests", "test"),
    { ...CARGO_CLIPPY, args: [...CARGO_CLIPPY.args, "--", "-D", "warnings"] },
];

test("a real Cargo workspace gives every result", async () => {
    const more = {
        ignored: [],
        programs: ENGINE.programs,
        packages: ENGINE.packages,
        steps: CARGO_STEPS,
        unsupported: () => undefined,
        firstSteps: () => [CARGO_BUILD, { name: "own tests", kind: "tests", wanted: [{ folder: "crates/a" }] }],
    };
    const inA = (id, find, replace) => ({ id, file: "crates/a/src/lib.rs", find, replace });
    const inB = (id, find, replace) => ({ id, file: "crates/b/src/lib.rs", find, replace });
    const list = [
        inA("own", "x * 2", "x + 3"),
        inA("all", "x * 3", "x * 5"),
        inA("compile", "x * 2", 'x * "2"'),
        inA("recursion", "x * 2", "if x == 0 { 0 } else { double(x) }"),
        inA("hangs", "x * 2", "loop { if x == 0 { return 0; } std::hint::spin_loop() }"),
        inA("survives", "x * 4", "x * 5"),
        { id: "unused", file: "crates/a/src/unused.rs", find: "    1", replace: "    2" },
        inA("lint", "x * 4", "x * 4 * 1"),
        inA("bench", "pub fn quadruple(x: u32) -> u32 {", "pub fn quadruple(x: u32, y: u32) -> u32 {\n    let _ = y;"),
        // As in the trial of 3 December: after a change in a, the first change in b builds a again,
        // only because a was put back. The second change in b reuses that build of a.
        inB("b-adds", "a::triple(a::double(x))", "a::triple(a::double(x)) + 1"),
        inB("b-swaps", "a::triple(a::double(x))", "a::double(a::triple(x))"),
        inA("exits", "x * 2", "{ std::process::exit(x as i32) }"),
    ];
    const { project, options } = await prepared(list, more, makeRepository(CARGO_FILES));
    const { work } = options;
    const expected = { programs: 3, passed: 2, ignored: 0 };
    assert.deepEqual(JSON.parse(readText(work, "prepared.json")).tests, { "all tests": expected });

    // The last change ends the test program with code 2, and no test says why.
    const all = { ...options, minutes: 4, changeMinutes: 20 * SECOND };
    await harnessError(run(project, all), /"own tests"|without naming a failing test/);
    const results = Object.fromEntries(resultsOf(work).map((result) => [result.id, result]));
    const short = ({ result, step, test: name }) => [result, step, name];
    assert.deepEqual(short(results.own), ["caught", "own tests", "tests::doubles"]);
    assert.match(results.own.message, /two times two\n {2}left: 5\n {1}right: 4/);
    assert.deepEqual(short(results.all), ["caught", "all tests", "tests::multiplies"]);
    assert.deepEqual(short(results.compile), ["invalid", "build", undefined]);
    assert.match(results.compile.message, /^it does not compile\nerror\[E0277\]/);
    assert.deepEqual(short(results.recursion), ["caught", "own tests", "tests::doubles"]);
    assert.match(results.recursion.message, /has overflowed its stack/);
    assert.deepEqual(short(results.hangs), ["timeout", "own tests", undefined]);
    assert.deepEqual(short(results.survives), ["survived", undefined, undefined]);
    assert.equal(results.survives.notCompiled, undefined, "the compiler read the changed file");
    assert.deepEqual(short(results.unused), ["survived", undefined, undefined]);
    assert.equal(results.unused.notCompiled, true, "nothing compiled the changed file");
    assert.deepEqual(countResults(work).notCompiled, ["unused"]);
    assert.deepEqual(short(results.lint), ["caught", "clippy", "clippy::identity_op"]);
    assert.deepEqual(short(results.bench), ["invalid", "clippy", undefined]);
    assert.match(results.bench.message, /^it does not compile\nerror\[E0061\]/);
    assert.equal(results.bench.onlyLint, undefined, "a change that doesn't compile is not a catch by Clippy");
    assert.deepEqual(short(results["b-adds"]), ["caught", "all tests", "tests::multiplies"]);
    assert.deepEqual(short(results["b-swaps"]), ["survived", undefined, undefined]);
    assert.equal(results["b-swaps"].notCompiled, undefined, "the compiler read the changed file");
    assert.equal(results.exits, undefined);
    assert.deepEqual(countResults(work).onlyLint, ["lint"]);
    assert.deepEqual(countResults(work).missing, ["exits"]);
    assert.deepEqual(await findStrays([join(work, "target")], []), [], "the test program that hung is gone");
    assert.deepEqual(hashFolder(join(work, "copy")), JSON.parse(readText(work, "copy.json")));
});

// ---------------------------------------------------------------------------------------------
// This repository, and the command line

test("the checks are the ones that CI runs", () => {
    assert.deepEqual(ENGINE.problems(ROOT), []);
    const command = "cargo test --workspace --locked --exclude codeatlas-architecture-tests";
    const edits = [
        [
            ".github/workflows/ci.yml",
            `- run: ${command}`,
            `- run: ${command} --lib`,
            /runs a new command: rust: .*--lib/,
        ],
        [".github/workflows/ci.yml", `- run: ${command}`, `- run: ${command} --lib`, /no longer runs: rust: /],
        [".github/workflows/ci.yml", "run: npm run check:fixtures", "run:\n          npm run other", /new command: /],
        ["packages/typescript-analyzer/package.json", "tsc --noEmit", "tsc --version", /npm run typecheck starts/],
        // Settings that change how a command runs, or whether its failure counts.
        [
            ".github/workflows/ci.yml",
            "      RUSTFLAGS: -D warnings",
            "      RUSTFLAGS: -D warnings\n      RUST_TEST_THREADS: 1",
            /ci\.yml sets something new: portability: env RUST_TEST_THREADS: 1/,
        ],
        [
            ".github/workflows/ci.yml",
            "RUSTFLAGS: -D warnings",
            "RUSTFLAGS: -A warnings",
            /ci\.yml no longer sets: portability: env RUSTFLAGS: -D warnings/,
        ],
        [
            ".github/workflows/ci.yml",
            "  CARGO_TERM_COLOR: always",
            "  CARGO_TERM_COLOR: always\n  CODEATLAS_BLESS: 1",
            /sets something new: \(every job\): env CODEATLAS_BLESS: 1/,
        ],
        [
            ".github/workflows/ci.yml",
            "      - run: cargo test -p codeatlas-architecture-tests --locked",
            "      - run: cargo test -p codeatlas-architecture-tests --locked\n        continue-on-error: true",
            /sets something new: architecture: continue-on-error: true/,
        ],
        [
            ".github/workflows/ci.yml",
            "      - run: npm run typecheck",
            "      - if: false\n        run: npm run typecheck",
            /sets something new: typescript-analyzer: if: false/,
        ],
        [".node-version", readFileSync(join(ROOT, ".node-version"), "utf8").trim(), "1.2.3", /CI uses Node 1\.2\.3/],
    ];
    for (const [file, find, replace, problem] of edits) {
        const copy = newFolder();
        for (const [name] of edits) write(copy, { [name]: readFileSync(join(ROOT, name)) });
        for (const name of [".github/workflows/ci.yml", "packages/typescript-analyzer/package.json", ".node-version"]) {
            write(copy, { [name]: readFileSync(join(ROOT, name)) });
        }
        const before = readText(copy, file);
        assert.ok(before.includes(find), `${file} no longer contains ${find}`);
        writeFileSync(
            join(copy, file),
            before.replaceAll("\r\n", "\n").replace(find, () => replace),
        );
        assert.match(ENGINE.problems(copy).join("\n"), problem);
    }
});

test("every form of a workflow command is read", () => {
    const workflow = text(
        ...["on: push", "jobs:", "  first:", "    defaults:", "      run:", "        shell: bash", "    steps:"],
        ...["      - run: one --flag", "      - name: Two", "        run: |", "          two", "", "            three"],
        ...["      - run: |", "          four", "  second-job:", "    steps:", "      - name: x", "        run: >-"],
        ...["          five", "      - run:", "          six"],
    );
    assert.deepEqual(workflowCommands(workflow), [
        ...["first: one --flag", "first: two\nthree", "first: four", "second-job: >-", "second-job: "],
    ]);
});

test("each control case still fits this repository", () => {
    const occurs = { "text-is-missing": 0, "text-occurs-twice": 2 };
    for (const { id, file, find, replace } of ENGINE.controls) {
        const { content, invalid } = applyChange(readFileSync(join(ROOT, file)), { find, replace });
        if (id in occurs) assert.equal(invalid, `the text to replace occurs ${occurs[id]} times`, id);
        else assert.ok(content, `${id}: ${invalid}`);
        assert.equal(ENGINE.unsupported(file), undefined, id);
    }
    const results = ENGINE.controls.map(({ expect }) => expect.result);
    for (const result of ["caught", "survived", "invalid"]) assert.ok(results.includes(result), result);
});

test("only Rust source in a crate and the analyzer's TypeScript are supported", () => {
    const firstOf = (file) => ENGINE.firstSteps(file).map(({ name }) => name);
    const core = "crates/domain/codeatlas-core";
    assert.deepEqual(firstOf(`${core}/src/a/text.rs`), ["build", "own tests"]);
    assert.deepEqual(ENGINE.firstSteps(`${core}/src/text.rs`)[1].wanted, [{ folder: core }]);
    assert.deepEqual(firstOf("tests/architecture/src/lib.rs"), ["build the architecture test", "architecture test"]);
    const analyzer = "packages/typescript-analyzer";
    assert.deepEqual(firstOf(`${analyzer}/src/main.ts`), ["typecheck", "build", "own tests"]);
    assert.deepEqual(ENGINE.firstSteps(`${analyzer}/src/main.ts`)[2].wanted, ANALYZER_TESTS);
    const scripts = ["typecheck", "check:fixtures", "check:parser-cases", "check:symbol-cases"];
    assert.deepEqual(firstOf(`${analyzer}/scripts/symbol-rules.ts`), scripts);
    for (const file of [
        ...[`${core}/Cargo.toml`, `${core}/build.rs`, `${core}/tests/x.rs`, "crates/README.md", "Cargo.lock"],
        ...["tests/fixtures/monorepo/expected.json", "tests/fixtures/tests/graph.rs", "contracts/README.md"],
        ...["packages/contracts/src/index.ts", `${analyzer}/package.json`, `${analyzer}/node_modules/x/src/y.ts`],
        ...[".github/workflows/ci.yml", "scripts/verification/score.mjs", "src/lib.rs"],
    ]) {
        assert.match(ENGINE.unsupported(file) ?? "supported", /^only \.rs files/, file);
    }
});

test("the first tests for the analyzer are all the tests that run it", () => {
    const found = [];
    for (const folder of ["tests/fixtures", "crates/adapters/codeatlas-semantic-typescript"]) {
        for (const name of readdirSync(join(ROOT, folder, "tests")).filter((file) => file.endsWith(".rs"))) {
            // `analyzer()` finds the real analyzer. The benchmark is ignored unless it is asked for.
            const uses = /\banalyzer\(\)/.test(readText(ROOT, folder, "tests", name));
            if (uses && name !== "benchmark.rs") found.push({ folder, target: name.slice(0, -3) });
        }
    }
    const sorted = (list) => list.map(({ folder, target }) => `${folder} ${target}`).sort();
    assert.deepEqual(sorted(found), sorted(ANALYZER_TESTS));
});

test("the checks get CI=true and their own folders, but no variable that changes results", () => {
    const dangerous = { CODEATLAS_BLESS: "1", CODEATLAS_SKIP_NODE_TESTS: "1", RUSTFLAGS: "-A warnings" };
    Object.assign(dangerous, { NODE_OPTIONS: "--no-warnings", RUST_TEST_THREADS: "1", CARGO_BUILD_TARGET: "x" });
    const before = { ...process.env };
    Object.assign(process.env, dangerous, { CI: "" });
    try {
        const env = ENGINE.environment({ target: "/work/target", tmp: "/work/tmp" });
        for (const name of Object.keys(dangerous)) assert.equal(env[name], undefined, name);
        const folders = [env.CARGO_TARGET_DIR, env.TEMP, env.TMP, env.TMPDIR];
        assert.deepEqual(folders, ["/work/target", "/work/tmp", "/work/tmp", "/work/tmp"]);
        // A test can't write into the real profile, or leave something there for the next change.
        const profile = ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME", "XDG_CACHE_HOME"];
        for (const name of profile)
            assert.ok(env[name]?.startsWith(join("/work/tmp", "profile")), `${name}: ${env[name]}`);
        for (const name of ["HOMEDRIVE", "HOMEPATH"]) assert.equal(env[name], undefined, name);
        // But Cargo and rustup still find the toolchain.
        const home = homedir();
        assert.equal(env.CARGO_HOME, before.CARGO_HOME ?? join(home, ".cargo"));
        assert.equal(env.RUSTUP_HOME, before.RUSTUP_HOME ?? join(home, ".rustup"));
        assert.equal(env.CI, "true");
        assert.equal(env.CARGO_NET_OFFLINE, "true");
        const path = Object.keys(env).filter((name) => name.toUpperCase() === "PATH");
        assert.equal(path.length, 1);
    } finally {
        for (const name of [...Object.keys(dangerous), "CI"]) {
            if (before[name] === undefined) delete process.env[name];
            else process.env[name] = before[name];
        }
    }
});

test("the command line refuses wrong options, and says how a run ended", async () => {
    const score = (...args) => {
        const { status, stdout, stderr } = spawnSync(process.execPath, [join(HERE, "score.mjs"), ...args], {
            encoding: "utf8",
        });
        return { status, output: stdout + stderr };
    };
    const folder = newFolder();
    for (const [args, message] of [
        [[], /use one of the commands/],
        [["toString"], /use one of the commands/],
        [["run", "--work", folder, "--minutes", "1"], /run also needs --list/],
        [["prepare", "--work", folder], /prepare also needs --minutes/],
        [["prepare", "--work", folder, "--minutes", "0"], /at most 60/],
        [["prepare", "--work", folder, "--minutes", "61"], /at most 60/],
        [["prepare", "--work", folder, "--minutes", "x"], /at most 60/],
        [["prepare", "--work", folder, "--minutes", "1", "--retry"], /Unknown option '--retry'/],
        [["prepare", "--work", join(ROOT, "work"), "--minutes", "1"], /work folder .* cannot be used/],
        [["run", "--work", folder, "--list", "x", "--minutes", "1"], /was not prepared/],
    ]) {
        const { status, output } = score(...args);
        assert.equal(status, 2, `${args.join(" ")}: ${output}`);
        assert.match(output, /^REFUSED: /);
        assert.match(output, message);
    }
    assert.ok(!existsSync(join(ROOT, "work")));

    const { project, options } = await prepared([change("a", "x"), change("b", "BUG"), change("c", "HANGS")]);
    await run(project, { ...options, minutes: 20 * SECOND });
    const { status, output } = score("totals", "--work", options.work);
    assert.equal(status, 1);
    assert.match(output, /1 caught: b\n +1 survived: a\n +0 timeout\n +0 invalid\n +1 not run: c\nTHE TIME LIMIT WAS/);
    assert.match(output, /Every file still matches SHA256SUMS/);
    appendFileSync(join(options.work, "events.jsonl"), "\n");
    const changed = score("totals", "--work", options.work);
    assert.equal(changed.status, 2);
    assert.match(changed.output, /these files changed after the run was complete: events\.jsonl/);
});

suite("the scoring tool", { concurrency: 4 }, () => {
    for (const { name, run: body } of tests) it(name, body);
});
