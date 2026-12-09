import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { pathToFileURL, fileURLToPath } from "node:url";
import { check, classify, environment, execute, hash, validateChanges } from "./checker.mjs";

const reporter = fileURLToPath(new URL("reporter.mjs", import.meta.url));
const gate = "export const answer = 7;\n";
const suite = `import assert from "node:assert/strict";
import { test } from "node:test";
import { answer } from "./gate.mjs";
test("synthetic answer is seven", () => assert.equal(answer, 7));
`;
function fixture() {
    assert.match(tmpdir(), /^D:[\\/]/i, "Set TEMP, TMP and TMPDIR to D: before testing");
    const evidence = join(dirname(tmpdir()), "gate-checker-unit-evidence");
    mkdirSync(evidence, { recursive: true });
    const root = mkdtempSync(join(evidence, "case-"));
    const source = join(root, "source");
    mkdirSync(source);
    writeFileSync(join(source, "gate.mjs"), gate);
    writeFileSync(join(source, "gate.test.mjs"), suite);
    writeFileSync(join(source, "rules.json"), "{}\n");
    return {
        root,
        source,
        changesFile: join(root, "input.json"),
        output: join(root, "evidence"),
        timeoutMs: 5000,
        limitMs: 20000,
    };
}
async function changed(replacement, more = {}) {
    const config = { ...fixture(), ...more };
    writeFileSync(
        config.changesFile,
        JSON.stringify([
            { id: "synthetic", find: gate.trim(), replace: replacement },
            { id: "after", find: "7", replace: "8" },
        ]),
    );
    return { config, report: await check(config) };
}

test("assertion catch, survivor and unmatched change retain exact evidence and restore hashes", async () => {
    const config = fixture();
    writeFileSync(
        config.changesFile,
        JSON.stringify([
            { id: "catch", find: "7", replace: "8" },
            { id: "survivor", find: "7", replace: "(3 + 4)" },
            { id: "missing", find: "not present", replace: "8" },
        ]),
    );
    const report = await check(config);
    assert.equal(report.stopped, null);
    assert.equal(report.baseline.status, "passed");
    assert.deepEqual(
        report.rows.map((row) => row.status),
        ["caught", "survived", "not-applied"],
    );
    assert.deepEqual(report.rows[0].failedTests, ["synthetic answer is seven"]);
    for (const row of report.rows) assert.equal(row.restoredHashes["gate.mjs"], hash(gate));
    assert.equal(report.sourceUnchanged, true);
    assert.equal(readFileSync(join(config.source, "gate.mjs"), "utf8"), gate);
    assert.equal(JSON.parse(readFileSync(join(config.output, "report.json"))).rows.length, 3);
    await assert.rejects(check(config), /EEXIST/);
});

for (const [name, replacement, reason] of [
    ["syntax", "export const answer = ;", /syntax/],
    ["import", 'import "./missing.mjs"; export const answer = 7;', /inventory|runtime/],
    ["runtime", 'throw new Error("synthetic crash"); export const answer = 7;', /inventory|runtime/],
    ["no tests", "export const answer = 7; process.exit(0);", /summary|incomplete|inventory/],
]) {
    test(`${name} error is never caught and leaves following change not-run`, async () => {
        const { report } = await changed(replacement);
        assert.equal(report.rows[0].status, "harness-error");
        assert.match(report.rows[0].reason, reason);
        assert.equal(report.rows[0].restored, true);
        assert.equal(report.rows[1].status, "not-run");
        assert.ok(report.stopped);
    });
}

test("timeout is a harness error, restores and stops", async () => {
    const { report } = await changed("await new Promise(() => setInterval(() => {}, 100)); export const answer = 7;", {
        timeoutMs: 1500,
    });
    assert.equal(report.baseline.status, "passed");
    assert.equal(report.rows[0].status, "harness-error");
    assert.equal(report.rows[0].reason, "timeout");
    assert.equal(report.rows[0].restored, true);
    assert.equal(report.rows[1].status, "not-run");
});

test("start failure and output overflow are never catches", async () => {
    const { root } = fixture();
    const options = { cwd: root, env: environment(root), timeoutMs: 2000 };
    const absent = await execute(join(root, "absent.exe"), [], options);
    assert.match(classify(absent).reason, /start-error/);
    const overflow = await execute(process.execPath, ["-e", 'console.log("x".repeat(10000))'], {
        ...options,
        maxBytes: 128,
    });
    assert.equal(classify(overflow).reason, "output-limit");
    assert.ok(Buffer.byteLength(overflow.stdout) <= 128);
});

test("nonzero alone, malformed events, cancelled and skipped runs are harness errors", async () => {
    for (const stdout of ["", "not ok 1 - fake", '{"type":"test:fail","data":{"name":"fake"}}']) {
        assert.equal(classify({ code: 1, stdout }).status, "harness-error");
    }
    const { root } = fixture();
    for (const body of [
        'test.skip("synthetic skipped", () => {});',
        'test("synthetic pending", { timeout: 30 }, async () => await new Promise(() => {}));',
        'test("synthetic runtime", () => { throw new SyntaxError("synthetic"); });',
    ]) {
        const file = join(root, `control-${hash(body)}.mjs`);
        writeFileSync(file, 'import { test } from "node:test";\n' + body);
        const run = await execute(process.execPath, ["--test", "--test-reporter", pathToFileURL(reporter).href, file], {
            cwd: root,
            env: environment(root),
            timeoutMs: 3000,
        });
        const result = classify(run);
        assert.equal(result.status, "harness-error");
        assert.match(result.reason, /incomplete|runtime/);
    }
});

test("baseline failure stops before any mutation", async () => {
    const config = fixture();
    writeFileSync(join(config.source, "gate.mjs"), "export const answer = 6;\n");
    writeFileSync(config.changesFile, JSON.stringify([{ id: "unused", find: "6", replace: "7" }]));
    const report = await check(config);
    assert.match(report.stopped, /baseline/);
    assert.equal(report.rows[0].status, "not-run");
});

test("test-file tampering is retained as a harness error", async () => {
    const { report } = await changed(
        'import { appendFileSync } from "node:fs"; ' +
            'appendFileSync(new URL("gate.test.mjs", import.meta.url), "// tamper"); export const answer = 7;',
    );
    assert.equal(report.rows[0].status, "harness-error");
    assert.equal(report.rows[0].reason, "restore hash mismatch");
    assert.equal(report.rows[0].restored, false);
    assert.equal(report.rows[1].status, "not-run");
});

test("input rejects duplicate ids, no-op changes and empty find strings", () => {
    const row = { id: "a", find: "x", replace: "y" };
    for (const input of [[], [row, row], [{ ...row, find: "" }], [{ ...row, replace: "x" }]]) {
        assert.throws(() => validateChanges(input));
    }
});

test("a named assertion caused by a nested process start failure is a harness error", async () => {
    const { report } = await changed(
        'import { spawnSync } from "node:child_process"; ' +
            'const result = spawnSync("synthetic-missing-program.exe"); ' +
            "export const answer = result.status;",
    );
    assert.equal(report.baseline.status, "passed");
    assert.equal(report.rows[0].status, "harness-error");
    assert.match(report.rows[0].reason, /nested process/);
    assert.equal(report.rows[1].status, "not-run");
});

test("nested synchronous exec start and child loader errors override named assertions", async () => {
    for (const code of [
        'import { execFileSync } from "node:child_process"; ' +
            'try { execFileSync("synthetic-missing-program.exe"); } catch {} export const answer = 0;',
        'import { spawnSync } from "node:child_process"; ' +
            'spawnSync(process.execPath, ["-e", "const x = ;"]); export const answer = 0;',
    ]) {
        const { report } = await changed(code);
        assert.equal(report.baseline.status, "passed");
        assert.equal(report.rows[0].status, "harness-error");
        assert.match(report.rows[0].reason, /nested process/);
        assert.equal(report.rows[1].status, "not-run");
    }
});

test("expired overall budget records baseline error and all changes not-run", async () => {
    const config = { ...fixture(), limitMs: 1 };
    writeFileSync(config.changesFile, JSON.stringify([{ id: "unrun", find: "7", replace: "8" }]));
    const report = await check(config);
    assert.ok(report.stopped);
    assert.equal(report.baseline.status, "harness-error");
    assert.equal(report.rows[0].status, "not-run");
});

test("literal replacement preserves dollar patterns and special characters", async () => {
    const config = fixture();
    const replacement = "export const answer = 7; // $& $` $' " + String.fromCharCode(92) + "u{0041}";
    writeFileSync(config.changesFile, JSON.stringify([{ id: "literal", find: gate.trim(), replace: replacement }]));
    const report = await check(config);
    assert.equal(report.rows[0].status, "survived");
    assert.equal(report.rows[0].changedHash, hash(replacement + "\n"));
});
