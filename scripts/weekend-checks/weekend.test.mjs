// node --test scripts/weekend-checks/weekend.test.mjs
//
// These tests never run the weekend checks. They use small made-up projects: the checks of one are
// Node scripts that can fail, hang, crash, or leave programs behind, and the other is a real Cargo
// workspace without any dependencies. They also read the repository's own expected results, but run
// no check on them. Nothing needs the network. Every program that is meant to hang ends by itself
// after a minute, so a broken tool cannot leave one running for ever.

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import {
    appendFileSync,
    cpSync,
    existsSync,
    mkdirSync,
    mkdtempSync,
    readdirSync,
    readFileSync,
    realpathSync,
    rmSync,
    writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { after, it, suite } from "node:test";
import { setImmediate as otherTests } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { HarnessError, Refused } from "../verification/changes.mjs";
import { ENGINE } from "../verification/engine.mjs";
import { hashFolder, sha256 } from "../verification/files.mjs";
import * as results from "./expected-results.mjs";
import { COMPILER, ENGINE_TESTS, OTHER_TESTS, PROJECT, READERS, tests as testProgram } from "./project.mjs";
import { checkPart, judgeStrictly, partOf, resultOf } from "./runner.mjs";
import { countResults, isClear, report } from "./totals.mjs";

const { applyChange, KINDS, listChanges, pointer, rewrite } = results;
const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "../..");

// Most of the tests wait for programs, so several of them run at once, at the end of this file.
// Their limits leave enough time for a slow computer.
const tests = [];
const test = (name, run) => tests.push({ name, run });

const LABORATORY = realpathSync.native(mkdtempSync(join(tmpdir(), "weekend-checks-")));
let folders = 0;
const newFolder = () => {
    const folder = join(LABORATORY, String(++folders));
    mkdirSync(folder);
    return folder;
};
after(() => rmSync(LABORATORY, { recursive: true, force: true, maxRetries: 10 }));

const lines = (...parts) => parts.join("\n");
const read = (...path) => readFileSync(join(...path), "utf8");
const readJson = (...path) => JSON.parse(read(...path));

// ---------------------------------------------------------------------------------------------
// Made-up expected results

const GOLDEN = "tests/fixtures/tiny/expected.json";
const SCENARIO = "contracts/fixtures/ports/snapshot-store/one.json";
const SYMBOLS = "crates/adapters/codeatlas-parser-treesitter/tests/symbols/one.ts.symbols.json";
const CASE = "crates/adapters/codeatlas-parser-treesitter/tests/cases/one.ts.expected.json";

const FILES = {
    // It has five lines. The last one is empty.
    "tests/fixtures/tiny/repo/a.ts": lines(
        "export function first() {}",
        "export const second = first();",
        "// three",
        "fourth;",
        "",
    ),
    // It has two lines, so nothing on line 3 or later can move here without a new line number.
    "tests/fixtures/tiny/repo/b.ts": lines('import { first } from "./a";', ""),
    [GOLDEN]: {
        fixture: "tiny",
        revision: 1,
        root: "repo",
        files: [
            { path: "a.ts", language: "typescript" },
            { path: "b.ts", language: "jsx" },
        ],
        ignoredPaths: ["dist/"],
        externalModules: [],
        symbols: [
            { id: "symbol:a.ts#first", kind: "function", name: "first", path: "a.ts", line: 1, exported: true },
            {
                ...{ id: "symbol:a.ts#second", kind: "variable", name: "second", path: "a.ts", line: 2 },
                ...{ parent: "symbol:a.ts#first", exported: false },
            },
        ],
        edges: [
            {
                ...{ kind: "imports", from: "file:b.ts", to: "file:a.ts", path: "b.ts", line: 1 },
                ...{ text: '"./a"', specifier: "./a", typeOnly: true },
            },
            {
                ...{ kind: "calls", from: "symbol:a.ts#second", to: "symbol:a.ts#first", path: "a.ts", line: 2 },
                text: "first()",
            },
        ],
        unresolved: [
            {
                ...{ kind: "calls", from: "file:a.ts", path: "a.ts", line: 4, text: "fourth" },
                ...{ specifier: "fourth", reason: "not_found" },
            },
        ],
        typescriptDiagnostics: [],
    },
    "contracts/fixtures/ports/seeds/seed-1.json": {},
    "contracts/fixtures/ports/seeds/seed-2.json": {},
    "contracts/fixtures/ports/scenario.schema.json": {},
    [SCENARIO]: {
        port: "SnapshotStore",
        title: "an example",
        given: ["seed-1"],
        steps: [
            { op: "save", seed: "seed-1", expect: { ok: true } },
            { op: "get", snapshotId: "s", expect: { snapshot: "seed-1" } },
            { op: "list", params: {}, expect: { snapshotIds: ["s"] } },
            { op: "list", params: {}, expect: { snapshotIds: [] } },
            { op: "latest", repository: "r", expect: { snapshotId: "s" } },
            { op: "delete", snapshotId: "x", expect: { error: "not_found" } },
        ],
    },
    "contracts/fixtures/ports/graph-reader/two.json": {
        port: "GraphReader",
        title: "another example",
        given: [],
        steps: [
            {
                ...{ op: "query", snapshotId: "s", query: {} },
                expect: {
                    result: {
                        nodes: [
                            { kind: "class", line: 3, exported: true },
                            { kind: "method", line: 0, exported: false },
                        ],
                        edges: [],
                    },
                },
            },
            { op: "query", snapshotId: "s", query: {}, expect: { error: "node_not_found" } },
        ],
    },
    [SYMBOLS]: {
        symbols: [
            {
                declarations: [{ kind: "class", name: "0:6-0:7", range: "0:0-1:1" }],
                ...{ exported: true, id: "symbol:one.ts#A", kind: "class", name: "A" },
            },
            {
                declarations: [],
                ...{ exported: false, id: "symbol:one.ts#A.b", kind: "method", name: "b", parent: "symbol:one.ts#A" },
            },
        ],
        truncated: null,
    },
    [CASE]: { problems: [{ kind: "missing", expected: "}", range: "1:2-1:2" }], truncated: false },
};

const textOf = (content) => (typeof content === "string" ? content : JSON.stringify(content));

/** Lists the changes to the made-up files. `edit` may change them first. */
function listed(edit = () => {}) {
    const files = structuredClone(FILES);
    edit(files);
    return listChanges(Object.keys(files), (file) => textOf(files[file]));
}

/** The changes to one file, each as a short line. */
const shown = (changes, file) =>
    changes
        .filter((change) => change.file === file)
        .map(({ at, action, after: value }) =>
            action === "remove" ? `remove ${pointer(at)}` : `${action} ${pointer(at)} ${JSON.stringify(value)}`,
        );

test("every value of a golden file is changed, and every entry is removed", () => {
    // Worked out by hand from the rules, not copied from what the tool prints.
    assert.deepEqual(shown(listed(), GOLDEN), [
        "remove /files/0",
        'change /files/0/path "b.ts"',
        'change /files/0/language "tsx"',
        "remove /files/1",
        'change /files/1/path "a.ts"',
        'change /files/1/language "typescript"',
        "remove /ignoredPaths/0",
        'change /ignoredPaths/0 "distChanged/"',
        'add /externalModules/0 "made-up"',
        "remove /symbols/0",
        "change /symbols/0/line 2",
        'change /symbols/0/id "symbol:a.ts#firstChanged"',
        'change /symbols/0/kind "method"',
        'change /symbols/0/name "firstChanged"',
        "change /symbols/0/exported false",
        'add /symbols/0/parent "symbol:a.ts#MadeUp"',
        'change /symbols/0/path "b.ts"',
        "remove /symbols/1",
        "change /symbols/1/line 1",
        'change /symbols/1/id "symbol:a.ts#secondChanged"',
        'change /symbols/1/kind "namespace"',
        'change /symbols/1/name "secondChanged"',
        "change /symbols/1/exported true",
        'change /symbols/1/parent "symbol:a.ts#second"',
        "remove /symbols/1/parent",
        'change /symbols/1/path "b.ts"',
        "remove /edges/0",
        "change /edges/0/line 2",
        'change /edges/0/kind "exports"',
        'change /edges/0/from "file:a.ts"',
        'change /edges/0/to "file:b.ts"',
        'change /edges/0/text "first()"',
        'change /edges/0/specifier "./aChanged"',
        "remove /edges/0/typeOnly",
        'change /edges/0/path "a.ts"',
        "remove /edges/1",
        "change /edges/1/line 1",
        'change /edges/1/kind "references"',
        'change /edges/1/from "symbol:a.ts#first"',
        'change /edges/1/to "symbol:a.ts#second"',
        'change /edges/1/text "fourth"',
        "add /edges/1/typeOnly true",
        'change /edges/1/path "b.ts"',
        "remove /unresolved/0",
        "change /unresolved/0/line 3",
        'change /unresolved/0/kind "references"',
        'change /unresolved/0/from "file:b.ts"',
        'change /unresolved/0/text "\\"./a\\""',
        'change /unresolved/0/specifier "fourthChanged"',
        'change /unresolved/0/reason "ambiguous"',
        // b.ts has no line 4, so the entry moves to its last line.
        `change /unresolved/0 ${JSON.stringify({ ...FILES[GOLDEN].unresolved[0], path: "b.ts", line: 2 })}`,
        'add /typescriptDiagnostics/0 {"path":"a.ts","line":1,"code":1}',
    ]);
});

test("a diagnostic, and a symbol without a parent, are changed too", () => {
    const changes = listed((files) => {
        files[GOLDEN].typescriptDiagnostics = [{ path: "a.ts", line: 1, code: 2307 }];
        files[GOLDEN].symbols = [];
        files[GOLDEN].edges = [];
        files[GOLDEN].unresolved = [];
    });
    const wanted = [
        "remove /typescriptDiagnostics/0",
        "change /typescriptDiagnostics/0/line 2",
        "change /typescriptDiagnostics/0/code 2308",
        'change /typescriptDiagnostics/0/path "b.ts"',
    ];
    assert.deepEqual(
        shown(changes, GOLDEN).filter((line) => line.includes("/typescriptDiagnostics")),
        wanted,
    );
    const site = { kind: "imports", from: "file:a.ts", path: "a.ts", line: 1, text: '"./made-up"' };
    const madeUp = {
        "/symbols/0": {
            ...{ id: "symbol:a.ts#madeUp", kind: "function", name: "madeUp", path: "a.ts", line: 1 },
            exported: false,
        },
        "/edges/0": { ...site, specifier: "./made-up", to: "external:./made-up" },
        "/unresolved/0": { ...site, specifier: "./made-up", reason: "not_found" },
    };
    for (const [place, entry] of Object.entries(madeUp)) {
        const added = changes.filter(({ at, file }) => file === GOLDEN && pointer(at) === place);
        assert.deepEqual(
            added.map(({ action, after: value }) => [action, value]),
            [["add", entry]],
        );
    }
});

test("the new text of an entry is never on its line", () => {
    const changes = listed((files) => {
        files[GOLDEN].edges[0].text = "const";
        files[GOLDEN].edges[0] = { ...files[GOLDEN].edges[0], path: "a.ts", line: 2 };
    });
    // After "const", the next text would be "first()", but that is on line 2 too.
    const text = changes.find(({ at, file }) => file === GOLDEN && pointer(at) === "/edges/0/text");
    assert.deepEqual([text.before, text.after], ["const", "fourth"]);
});

test("every value of the parser's cases is changed", () => {
    assert.deepEqual(shown(listed(), CASE), [
        "change /truncated true",
        "remove /problems/0",
        'change /problems/0/kind "unexpected"',
        'change /problems/0/expected "}Changed"',
        'change /problems/0/range "1:2-1:3"',
    ]);
    const clean = listed((files) => (files[CASE] = { problems: [], truncated: true }));
    assert.deepEqual(shown(clean, CASE), [
        "change /truncated false",
        'add /problems/0 {"kind":"unexpected","range":"0:0-0:1"}',
    ]);
});

test("every value of the symbol cases is changed", () => {
    const declaration = '{"kind":"function","range":"0:0-0:1","name":"0:0-0:1"}';
    assert.deepEqual(shown(listed(), SYMBOLS), [
        "remove /symbols/0",
        'change /symbols/0/id "symbol:one.ts#AChanged"',
        'change /symbols/0/name "AChanged"',
        'change /symbols/0/kind "interface"',
        "change /symbols/0/exported false",
        'add /symbols/0/parent "symbol:made-up.ts#MadeUp"',
        "remove /symbols/0/declarations/0",
        'change /symbols/0/declarations/0/kind "interface"',
        'change /symbols/0/declarations/0/range "0:0-1:2"',
        'change /symbols/0/declarations/0/name "0:6-0:8"',
        "remove /symbols/1",
        'change /symbols/1/id "symbol:one.ts#A.bChanged"',
        'change /symbols/1/name "bChanged"',
        'change /symbols/1/kind "property"',
        "change /symbols/1/exported true",
        'change /symbols/1/parent "symbol:one.ts#AChanged"',
        "remove /symbols/1/parent",
        `add /symbols/1/declarations/0 ${declaration}`,
        'change /truncated {"at":"0:0","limit":"count:1"}',
    ]);
    const cut = listed((files) => (files[SYMBOLS] = { symbols: [], truncated: { at: "3:9", limit: "count:5" } }));
    assert.deepEqual(shown(cut, SYMBOLS).slice(1), [
        "change /truncated null",
        'change /truncated/at "3:10"',
        'change /truncated/limit "count:5Changed"',
    ]);
    assert.match(shown(cut, SYMBOLS)[0], /^add \/symbols\/0 \{"declarations":\[\{/);
});

test("every value that a scenario expects is changed, but nothing that it is given", () => {
    assert.deepEqual(shown(listed(), SCENARIO), [
        'change /steps/0/expect {"error":"already_exists"}',
        "change /steps/0/expect/ok false",
        'change /steps/1/expect/snapshot "seed-2"',
        "remove /steps/2/expect/snapshotIds/0",
        'change /steps/2/expect/snapshotIds/0 "sChanged"',
        'add /steps/3/expect/snapshotIds/0 "made-up"',
        'change /steps/4/expect/snapshotId "sChanged"',
        'change /steps/5/expect/error "already_exists"',
    ]);
    assert.deepEqual(shown(listed(), "contracts/fixtures/ports/graph-reader/two.json"), [
        "remove /steps/0/expect/result/nodes/0",
        // Another value that occurs in the same place, so that the schema does not refuse it.
        'change /steps/0/expect/result/nodes/0/kind "method"',
        "change /steps/0/expect/result/nodes/0/line 4",
        "change /steps/0/expect/result/nodes/0/exported false",
        "remove /steps/0/expect/result/nodes/1",
        'change /steps/0/expect/result/nodes/1/kind "class"',
        "change /steps/0/expect/result/nodes/1/line 1",
        "change /steps/0/expect/result/nodes/1/exported true",
        'add /steps/0/expect/result/edges/0 "made-up"',
        'change /steps/1/expect/error "snapshot_not_found"',
    ]);
});

test("the list has the golden files first, and one id for each change", () => {
    const changes = listed();
    assert.deepEqual([...new Set(changes.map(({ kind }) => kind))], KINDS_IN_ORDER);
    assert.deepEqual(
        changes.map(({ id }) => Number(id)),
        changes.map((_, index) => index + 1),
    );
    assert.deepEqual(listed(), changes);
});
const KINDS_IN_ORDER = ["golden files", "port scenarios", "symbol cases", "parser cases"];

test("anything that the tool does not know is refused, with its file and place", () => {
    const refused = [
        [(files) => (files[GOLDEN].edges[0].weight = 1), /tiny\/expected\.json: \/edges\/0 .* know: weight/],
        [(files) => (files[GOLDEN].symbols[1].visibility = "x"), /\/symbols\/1 .*: visibility/],
        [(files) => (files[GOLDEN].packages = []), /the file has fields .*: packages/],
        [(files) => (files[GOLDEN].files[0].language = "python"), /"python" is none of/],
        [(files) => (files[GOLDEN].edges[1].kind = "imports2"), /"imports2" is none of/],
        [(files) => (files[GOLDEN].unresolved[0].reason = "lost"), /"lost" is none of/],
        [(files) => (files[GOLDEN].edges[0].line = 9), /b\.ts:9 is not a line of a listed file/],
        [(files) => (files[GOLDEN].edges[0].path = "c.ts"), /c\.ts:1 is not a line of a listed file/],
        [(files) => (files[CASE].more = 1), /one\.ts\.expected\.json: the file has fields .*: more/],
        [(files) => (files[CASE].problems[0].range = "1:2"), undefined],
        [(files) => (files[CASE].problems[0].range = "somewhere"), /"somewhere" is not a position/],
        [(files) => (files[CASE].truncated = null), /null is neither true nor false/],
        [(files) => (files[SYMBOLS].symbols[0].doc = ""), /\/symbols\/0 .*: doc/],
        [(files) => (files[SYMBOLS].symbols[0].declarations[0].doc = ""), /\/symbols\/0\/declarations\/0 .*: doc/],
        [(files) => (files[SCENARIO].steps[0].after = {}), /\/steps\/0 .*: after/],
        [(files) => (files[SCENARIO].steps[0].expect.count = 1), /\/steps\/0\/expect .*: count/],
        [(files) => (files[SCENARIO].steps[0].expect.error = "x"), /must have exactly one field/],
        [(files) => (files[SCENARIO].steps[5].expect.error = "odd"), /"odd" is none of/],
        [(files) => (files[SCENARIO].port = "Cache"), /"Cache" is not a port/],
        [(files) => (files[SCENARIO] = "{"), /one\.json cannot be read/],
        // Another file that looks like it has expected results
        [(files) => (files["crates/domain/x/tests/y.expected.json"] = {}), /does not know them: crates\/domain/],
        [(files) => (files["crates/domain/x/tests/y.symbols.json"] = {}), /does not know them: crates\/domain/],
        [(files) => (files["tests/other/expected.json"] = {}), /does not know them: tests\/other/],
        [(files) => (files["contracts/fixtures/ports/new-port/z.json"] = {}), /does not know them: contracts/],
        // These look like one, but are not.
        [(files) => (files["tests/fixtures/tiny/repo/expected.json"] = "x"), undefined],
        [(files) => (files["docs/verification/x/expected.json"] = "x"), undefined],
        [(files) => (files["contracts/fixtures/ports/README.md"] = "x"), undefined],
        ...[GOLDEN, SYMBOLS, CASE].map((file) => [(files) => delete files[file], /there are no /]),
    ];
    for (const [edit, message] of refused) {
        if (message === undefined) listed(edit);
        else
            assert.throws(
                () => listed(edit),
                (error) => error instanceof Refused && message.test(error.message),
                edit,
            );
    }
    const noScenarios = (files) => {
        for (const file of Object.keys(files)) if (/ports\/(?:snap|graph)/.test(file)) delete files[file];
    };
    assert.throws(() => listed(noScenarios), /there are no port scenarios/);
});

test("a change is made exactly where the list says, and nowhere else", () => {
    const changes = listed();
    for (const change of changes) {
        const before = FILES[change.file];
        const data = JSON.parse(applyChange(textOf(before), change));
        assert.notDeepEqual(data, before, pointer(change.at));
        // Undoing it by hand gives the old data.
        const name = change.at.at(-1);
        const parent = change.at.slice(0, -1).reduce((value, part) => value[part], data);
        const old = change.before;
        if (change.action === "change") parent[name] = old;
        else if (change.action === "remove" && Array.isArray(parent)) parent.splice(name, 0, old);
        else if (change.action === "remove") parent[name] = old;
        else if (Array.isArray(parent)) parent.splice(name, 1);
        else delete parent[name];
        assert.deepEqual(data, before, pointer(change.at));
    }
    const [, change] = changes;
    const text = textOf(FILES[GOLDEN]);
    const harnessError = (message) => (error) => error instanceof HarnessError && message.test(error.message);
    assert.throws(() => applyChange(text, { ...change, before: "z.ts" }), harnessError(/is not what the list says/));
    assert.throws(() => applyChange(text, { ...change, after: "a.ts" }), harnessError(/did not change/));
    const there = { at: ["files", 0, "path"], action: "add", after: "x" };
    // Adding to an object must not overwrite what is already there.
    assert.throws(() => applyChange(text, there), harnessError(/is not what the list says/));
});

test("rewriting keeps the data, but not the layout", () => {
    const text = '{ "b": [1, {"a": "\\u00e9"}],\r\n"a": null }';
    assert.ok(text.includes(String.fromCharCode(92) + "u00e9"), "the test must use an escape");
    assert.equal(
        rewrite(text),
        lines("{", '  "b": [', "    1,", "    {", '      "a": "é"', "    }", "  ],", '  "a": null', "}", ""),
    );
});

// ---------------------------------------------------------------------------------------------
// The real repository. These tests only read its files.

const realFiles = () => {
    const args = ["-C", ROOT, "--no-optional-locks", "ls-files", "-z", "--cached", "--others", "--exclude-standard"];
    const listing = execFileSync("git", args, { encoding: "utf8", maxBuffer: 2 ** 26 });
    return [...new Set(listing.split("\0").filter((file) => file && existsSync(join(ROOT, file))))];
};

test("every expected value in the repository is changed at least once", () => {
    const files = realFiles();
    const changes = listChanges(files, (file) => read(ROOT, file));
    const settings = ["$schema", "fixture", "revision", "root", "typescriptProjects"];
    const places = [
        [/^tests\/fixtures\/(?:monorepo|synchrostream)\/expected\.json$/, 2, (at) => !settings.includes(at[0])],
        [/^contracts\/fixtures\/ports\/(?:snapshot-store|graph-reader)\/.+\.json$/, 13, (at) => at[2] === "expect"],
        [/^crates\/adapters\/codeatlas-parser-treesitter\/tests\/symbols\/.+\.symbols\.json$/, 20, () => true],
        [/^crates\/adapters\/codeatlas-parser-treesitter\/tests\/cases\/.+\.expected\.json$/, 17, () => true],
    ];
    let values = 0;
    for (const [pattern, atLeast, isExpected] of places) {
        const own = files.filter((file) => pattern.test(file));
        assert.ok(own.length >= atLeast, `${pattern}: ${own.length} files`);
        for (const file of own) {
            const mine = new Map();
            for (const change of changes.filter((other) => other.file === file)) {
                const place = pointer(change.at);
                mine.set(place, [...(mine.get(place) ?? []), change]);
            }
            const has = (at, ...actions) =>
                (mine.get(pointer(at)) ?? []).some(({ action }) => actions.includes(action));
            // A larger change counts for a value inside it only if that value becomes another one.
            const replaced = (at) =>
                at.some((_, length) =>
                    (mine.get(pointer(at.slice(0, length))) ?? []).some(({ action, before, after: value }) => {
                        const inside = (data) => at.slice(length).reduce((part, name) => part?.[name], data);
                        return action === "change" && !isDeepStrictEqual(inside(before), inside(value));
                    }),
                );
            const visit = (value, at) => {
                if (Array.isArray(value)) {
                    if (value.length === 0 && isExpected(at))
                        assert.ok(has([...at, 0], "add"), `${file} ${pointer(at)}`);
                    value.forEach((item, index) => {
                        const place = [...at, index];
                        // The steps of a scenario are what it does.
                        if (isExpected(place))
                            assert.ok(has(place, "remove"), `${file} ${pointer(place)} is never removed`);
                        visit(item, place);
                    });
                } else if (typeof value === "object" && value !== null) {
                    for (const [name, item] of Object.entries(value)) visit(item, [...at, name]);
                } else if (isExpected(at)) {
                    values++;
                    // The only value of `typeOnly` is true, so it can only be removed.
                    const changed =
                        has(at, "change") || replaced(at) || (at.at(-1) === "typeOnly" && has(at, "remove"));
                    assert.ok(changed, `${file} ${pointer(at)} is never changed`);
                }
            };
            visit(readJson(ROOT, file), []);
        }
    }
    assert.ok(values > 3000, `only ${values} values`);
});

test("a changed place always exists, so the compiler check can read it", () => {
    const changes = listChanges(realFiles(), (file) => read(ROOT, file));
    const golden = changes.filter(({ kind, action }) => kind === "golden files" && action !== "remove");
    let compared = 0;
    for (const change of golden.filter(({ at }) => ["symbols", "edges", "unresolved"].includes(at[0]))) {
        const before = readJson(ROOT, change.file);
        const entry = JSON.parse(applyChange(JSON.stringify(before), change))[change.at[0]][change.at[1]];
        const listedFile = before.files.some(({ path }) => path === entry.path);
        assert.ok(listedFile, `${change.id}: ${entry.path} is not listed`);
        const source = read(ROOT, dirname(change.file), before.root, entry.path);
        assert.ok(entry.line >= 1 && entry.line <= source.split("\n").length, `${change.id}: no line ${entry.line}`);
        // The compiler check reads `specifier` of these, and the `#` in `to` of the others.
        if (change.at[0] !== "edges") continue;
        if (["imports", "exports"].includes(entry.kind)) assert.equal(typeof entry.specifier, "string", change.id);
        else assert.match(entry.to, /^symbol:.+#.+/, change.id);
        compared++;
    }
    assert.ok(compared > 500, `only ${compared} changed edges`);
});

test("the tool knows exactly the fields and values of the schemas", () => {
    const schema = readJson(ROOT, "tests/fixtures/expected.schema.json");
    const { properties } = schema;
    const entry = (list) => properties[list].items.properties;
    assert.deepEqual(Object.keys(properties), [
        ...["$schema", "fixture", "revision", "root", "typescriptProjects", "files", "ignoredPaths"],
        ...["externalModules", "symbols", "edges", "unresolved", "typescriptDiagnostics"],
    ]);
    assert.deepEqual(entry("files").language.enum, results.LANGUAGES);
    assert.deepEqual(entry("symbols").kind.enum, results.SYMBOL_KINDS);
    assert.deepEqual([...entry("edges").kind.enum].sort(), [...results.MODULE_KINDS, ...results.USE_KINDS].sort());
    assert.deepEqual(entry("unresolved").kind.enum, results.UNRESOLVED_KINDS);
    assert.deepEqual(entry("unresolved").reason.enum, results.REASONS);

    // With every field that the schema allows, a golden file is still accepted.
    const all = listed((files) => {
        files[GOLDEN].$schema = "";
        files[GOLDEN].typescriptProjects = [];
        files[GOLDEN].typescriptDiagnostics = [{ path: "a.ts", line: 1, code: 1 }];
        const [filled] = files[GOLDEN].edges;
        for (const [list, have] of [
            ["files", files[GOLDEN].files[0]],
            ["symbols", files[GOLDEN].symbols[1]],
            ["edges", filled],
            ["unresolved", files[GOLDEN].unresolved[0]],
            ["typescriptDiagnostics", files[GOLDEN].typescriptDiagnostics[0]],
        ]) {
            assert.deepEqual(Object.keys(have).sort(), Object.keys(entry(list)).sort(), list);
        }
    });
    assert.ok(all.length > 0);

    const { $defs, properties: scenario } = readJson(ROOT, "contracts/fixtures/ports/scenario.schema.json");
    assert.deepEqual(Object.keys(scenario), [...results.SCENARIO_INPUTS, "steps"]);
    assert.deepEqual($defs.storeError.properties.error.enum, results.ERRORS.SnapshotStore);
    assert.deepEqual($defs.queryError.properties.error.enum, results.ERRORS.GraphReader);
    const steps = new Set($defs.step.oneOf.flatMap((step) => Object.keys(step.properties)));
    assert.deepEqual([...steps].sort(), [...results.STEP_INPUTS, "expect"].sort());
});

test("every Rust test that reads expected results is started", () => {
    const started = new Set(
        Object.values(READERS)
            .flatMap((checks) => Object.values(checks).flat())
            .filter(({ folder }) => folder)
            .map(({ folder, target }) => `${folder}/tests/${target}.rs`),
    );
    const notReaders = {
        // It only reads where the source code of a fixture is.
        "tests/fixtures/tests/parse_sources.rs": true,
    };
    const reads = /expected\.json|symbols\.json|golden_support|run_scenario|scenario_files/;
    const found = realFiles().filter((file) => {
        const own = /^(?:crates\/.+|tests\/[^/]+)\/(?:src|tests)\/.+\.rs$/.test(file) && !file.includes("/repo/");
        // Comments may say where something is tested.
        const code = own ? read(ROOT, file).replace(/^\s*\/\/.*$/gm, "") : "";
        return reads.test(code);
    });
    // These files are parts of the tests that start them.
    const parts = ["tests/fixtures/tests/golden_support/mod.rs", "tests/fixtures/src/lib.rs"];
    const programs = found.filter((file) => !parts.includes(file) && !notReaders[file]);
    assert.deepEqual(programs.sort(), [...started].sort());
});

test("each kind of file has its checks, and they are the ones that CI runs", () => {
    assert.deepEqual(
        Object.entries(READERS).map(([kind, checks]) => [kind, Object.keys(checks)]),
        [
            ["golden files", ["engine tests", "other Rust tests", "compiler check"]],
            ["port scenarios", ["engine tests", "other Rust tests"]],
            ["symbol cases", ["engine tests", "compiler check"]],
            ["parser cases", ["engine tests", "compiler check"]],
        ],
    );
    const scripts = Object.values(READERS).flatMap((checks) => checks[COMPILER] ?? []);
    assert.deepEqual(
        scripts.map(({ name, kind, args, cwd }) => [name, kind, args, cwd]),
        ["fixtures", "symbol-cases", "parser-cases"].map((name) => [
            ...[`check:${name}`, "script", [`./scripts/check-${name}.ts`], "packages/typescript-analyzer"],
        ]),
    );
    assert.equal(PROJECT.build.kind, "build");
    assert.deepEqual(PROJECT.build.args.slice(0, 2), ["test", "--workspace"]);
    assert.equal(PROJECT.problems, ENGINE.problems);
    assert.equal(PROJECT.environment, ENGINE.environment);
    assert.deepEqual(
        PROJECT.kinds.map(({ id }) => id),
        KINDS_IN_ORDER,
    );
    assert.deepEqual(
        READERS["golden files"][ENGINE_TESTS].map(({ folder, target }) => `${folder} ${target}`),
        [
            "crates/adapters/codeatlas-scanner-fs fixtures",
            ...["symbols", "fallback", "semantics", "graph"].map((target) => `tests/fixtures ${target}`),
            "crates/entrypoints/codeatlas-cli analyze",
        ],
    );
    assert.deepEqual(
        READERS["golden files"][OTHER_TESTS].map(({ target }) => target),
        ["source_fixtures"],
    );
    assert.deepEqual(
        READERS["port scenarios"][ENGINE_TESTS].map(({ folder, target }) => `${folder} ${target}`),
        ["tests/fixtures sqlite_ports", "tests/fixtures query_graph"],
    );
    assert.deepEqual(
        READERS["port scenarios"][OTHER_TESTS].map(({ folder, target }) => `${folder} ${target}`),
        ["tests/fixtures port_behaviour"],
    );
});

// ---------------------------------------------------------------------------------------------
// The workflows

const WORKFLOWS = join(ROOT, ".github/workflows");
/** Without comments, which may name a trigger or another file. */
const workflow = (name) =>
    read(WORKFLOWS, name)
        .split(/\r?\n/)
        .map((line) => line.replace(/(^|\s)#.*$/, "").trimEnd())
        .filter(Boolean);

test("only a person can start the weekend checks, by hand", () => {
    const own = workflow("weekend-checks.yml");
    const on = own.slice(own.indexOf("on:"), own.indexOf("permissions:"));
    assert.deepEqual(on, ["on:", "  workflow_dispatch:"]);
    assert.deepEqual(
        own.filter((line) => /^[a-z"'-]+:/i.test(line)),
        [...["name: Weekend checks", "on:", "permissions:", "concurrency:", "jobs:"]],
    );
    assert.ok(!/schedule|repository_dispatch|workflow_run|workflow_call|pull_request|push:/.test(own.join("\n")));

    // The first job fails for anyone else, and all others need it.
    const text = own.join("\n");
    const jobs = text
        .slice(text.indexOf("\njobs:"))
        .split(/\n(?= {2}[\w-]+:\n)/)
        .slice(1);
    assert.deepEqual(
        jobs.map((job) => /^ {2}([\w-]+):/.exec(job)[1]),
        ["start", "change", "count"],
    );
    const [start, change, count] = jobs;
    const guard = lines(
        '          for account in "$GITHUB_ACTOR" "$GITHUB_TRIGGERING_ACTOR"; do',
        '            if [ "$account" != "$GITHUB_REPOSITORY_OWNER" ]; then',
        '              echo "::error title=Not allowed::Only the owner can start the weekend checks."',
        ...["              exit 1", "            fi", "          done", ""],
    );
    assert.ok(start.includes(guard), "the first job must stop everyone else");
    assert.ok(start.indexOf("exit 1") < start.indexOf("stop-at="), "nobody else gets a time");
    assert.match(change, /\n {4}needs: start\n/);
    assert.ok(!/\n {4}if:/.test(change), "a job with `if` could run although the first one failed");
    assert.match(count, /\n {4}needs: \[start, change\]\n {4}if: always\(\) && needs\.start\.result == 'success'\n/);

    // No other workflow starts them.
    for (const name of readdirSync(WORKFLOWS).filter((other) => other !== "weekend-checks.yml")) {
        const other = workflow(name).join("\n");
        assert.ok(!/weekend\.mjs|weekend-checks\.yml|actions: write/.test(other), name);
    }
});

test("the workflows have few rights, no secrets, and pinned actions", () => {
    for (const name of ["weekend-checks.yml", "weekend-checks-tests.yml"]) {
        const own = workflow(name);
        const text = own.join("\n");
        const rights = own.slice(own.indexOf("permissions:") + 1);
        assert.deepEqual(
            rights.slice(0, 2).map((line) => line.startsWith(" ")),
            [true, false],
            `${name}: one right`,
        );
        assert.equal(rights[0], "  contents: read");
        assert.equal(text.match(/permissions:/g).length, 1, name);
        assert.ok(!/secrets|github\.token|GITHUB_TOKEN|continue-on-error|\|\| true/.test(text), name);
        // Text from outside must not become part of a script, so it can only be the value of one of
        // these. None of them can be a line of a script.
        for (const line of own.filter((other) => other.includes("${{"))) {
            assert.match(line, /^ +(?:group|stop-at|name|STOP_AT|PART|path|pattern): [^ ]/, name);
        }
        for (const action of own.filter((line) => line.includes("uses:"))) {
            assert.match(action, /uses: actions\/[a-z-]+@[0-9a-f]{40}$/, name);
        }
        const checkouts = text.match(/actions\/checkout@/g).length;
        assert.equal(text.match(/persist-credentials: false/g).length, checkouts, name);
        assert.ok(!/npm (?:ci|install)(?! --ignore-scripts)/.test(text), name);
        const jobs = text.match(/^ {4}runs-on:/gm).length;
        assert.equal(text.match(/^ {4}timeout-minutes:/gm).length, jobs, `${name}: every job has a limit`);
    }
});

test("the limits fit into one hour, and every part is started", () => {
    const text = workflow("weekend-checks.yml").join("\n");
    const limits = [...text.matchAll(/^ {4}timeout-minutes: (\d+)$/gm)].map(([, minutes]) => Number(minutes));
    assert.equal(limits.length, 3);
    assert.ok(limits[0] + limits[1] + limits[2] <= 60, `${limits} minutes`);
    const checking = Number(/date -u -d '\+(\d+) minutes'/.exec(text)[1]);
    assert.ok(limits[0] + checking < limits[1], "a part must be able to save its results");
    const parts = /^ {8}part: \[(.+)\]$/m.exec(text)[1].split(",").map(Number);
    const total = Number(/^ {10}PARTS: (\d+)$/m.exec(text)[1]);
    assert.deepEqual(
        parts,
        Array.from({ length: total }, (_, index) => index + 1),
    );
    // Changes are shared out fairly, and each one belongs to exactly one part.
    const owners = Array.from({ length: 30 }, (_, index) => partOf(index, 4));
    assert.deepEqual(owners.slice(0, 5), [1, 2, 3, 4, 1]);
    assert.deepEqual([...new Set(owners)].sort(), [1, 2, 3, 4]);
    assert.match(
        workflow("weekend-checks-tests.yml").join("\n"),
        /node --test scripts\/weekend-checks\/weekend\.test\.mjs/,
    );
});

test("weekend-checks-tests is required on both branches in rules.json and runs on every PR", () => {
    const rules = readJson(ROOT, ".github/critical-review/rules.json");
    for (const branch of ["development", "main"]) {
        assert.ok(
            rules.branchRules?.[branch]?.checks?.includes("weekend-checks-tests"),
            `rules.json branchRules.${branch}.checks must include weekend-checks-tests`,
        );
    }
    const text = workflow("weekend-checks-tests.yml").join("\n");
    assert.match(text, /^on:\n  push:\n    branches: \[main, development\]\n  pull_request:\npermissions:/m);
    assert.ok(!/^ +paths(?:-ignore)?:/m.test(text), "weekend-checks-tests.yml must not filter by paths");
});

// ---------------------------------------------------------------------------------------------
// What the end of a program means

const PASSED = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
const failing = (name, message) =>
    lines(
        ...[`---- ${name} stdout ----`, message, "", "failures:", `    ${name}`, ""],
        ...["test result: FAILED. 1 passed; 1 failed; 0 ignored", ""],
    );

test("a catch has the name of every failing test, and the message of the first", () => {
    const step = { name: "a program", kind: "tests" };
    const run = (code, stdout, stderr = "") => judgeStrictly(step, { code, signal: null, stdout, stderr });
    assert.deepEqual(run(101, failing("golden::compares", "thread panicked: line 3 instead of 4")), {
        passed: false,
        result: "caught",
        test: "golden::compares",
        message: "thread panicked: line 3 instead of 4",
        failed: ["golden::compares"],
    });
    assert.equal(run(0, PASSED).passed, true);
    // A changed path can lead to a missing file or folder.
    assert.equal(run(101, failing("reads", "No such file or directory (os error 2)")).result, "caught");
    assert.equal(run(101, failing("reads", "cannot find the path (os error 3)")).result, "caught");
});

test("a problem with the computer is never a catch, even if a test fails because of it", () => {
    const problems = [
        "the analyzer exited before it started (signal: 9 (SIGKILL))",
        "the analyzer exited before it finished (exit status: 134)",
        "the analyzer stopped: out of handles",
        "the analyzer sent an invalid message (EOF)",
        "the analyzer made no progress for 60 s and was stopped",
        "the analyzer did not start within 30 s",
        "left: Some(could not start node)",
        "Semantic analysis is not available (node is missing)",
        "Semantic analysis failed for this file",
        "reason: AnalyzerFailed(x)",
        "Install Node and run npm ci in packages/typescript-analyzer first",
        "Resource temporarily unavailable (os error 11)",
        "Too many open files (os error 24)",
        "Cannot allocate memory (os error 12)",
        "a program ended with exit code 0xc0000142",
        "ENOSPC: no space left on device",
        "memory allocation of 16 bytes failed",
    ];
    for (const message of problems) {
        for (const [stdout, stderr] of [
            [failing("golden::compares", message), ""],
            [failing("golden::compares", "it failed"), message],
        ]) {
            const run = { code: 101, signal: null, stdout, stderr };
            const isError = (error) => error instanceof HarnessError;
            assert.throws(() => judgeStrictly({ name: "a program", kind: "tests" }, run), isError, message);
        }
    }
});

test("a crash, or a failure without a name, is never a catch", () => {
    const overflow = "thread 'golden::compares' has overflowed its stack";
    const compilerError = JSON.stringify({
        reason: "compiler-message",
        message: { level: "error", code: { code: "E0308" }, spans: [], message: "mismatched types" },
    });
    const runs = [
        ["tests", 101, "", ""],
        ["tests", 1, failing("golden::compares", "x"), ""],
        ["tests", 134, "", overflow],
        ["tests", null, "", ""],
        ["tests", 0, "", ""],
        ["script", 1, "", "TypeError: Cannot read properties of undefined"],
        ["script", 3, "", "  FAIL a case"],
        ["script", null, "", "  FAIL a case"],
        ["script", 134, "", "FATAL ERROR: JavaScript heap out of memory"],
        ["build", 101, compilerError, ""],
        ["build", 101, "", "error: linking failed"],
    ];
    for (const [kind, code, stdout, stderr] of runs) {
        const run = { code, signal: null, stdout, stderr };
        const isError = (error) => error instanceof HarnessError;
        assert.throws(() => judgeStrictly({ name: "a program", kind }, run), isError, `${kind} ${code} ${stderr}`);
    }
});

test("one check is enough to notice a change, and a hang is not a catch", () => {
    const check = (...found) => resultOf(Object.fromEntries(found.map((result, index) => [index, { result }])));
    assert.equal(check("survived", "caught", "timeout"), "caught");
    assert.equal(check("survived", "timeout"), "timeout");
    assert.equal(check("survived", "survived"), "survived");
    assert.throws(() => check(), HarnessError);
});

// ---------------------------------------------------------------------------------------------
// A made-up project, whose checks are Node scripts

/**
 * Compares a file with the one in docs/right/, and prints what a Rust test program or a script prints.
 * The variable FAKE says how each check behaves:
 * - `blind`: it never notices anything
 * - `layout`: it also notices another layout
 * - `always`, `changed`: what it does, always or when it notices something, instead of failing
 */
const CHECK_PROGRAM = `
import { spawn } from "node:child_process";
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";

const [name, output, file] = process.argv.slice(2);
const { blind, layout, always, changed = "fail" } = JSON.parse(process.env.FAKE)[name] ?? {};
const text = readFileSync(file, "utf8");
const right = readFileSync(join("docs/right", file), "utf8");
const differs = layout ? text !== right : !isDeepStrictEqual(JSON.parse(text), JSON.parse(right));
appendFileSync(join(process.env.TMP, "started.txt"), name + " ");

let message = file + " is not right";
let passed = 2;
let action = always ?? (differs && !blind ? changed : "pass");
const note = (pid) => appendFileSync(join(process.env.TMP, "pids.txt"), pid + " ");
const start = () => {
    const options = { detached: true, stdio: "ignore" };
    const child = spawn(process.execPath, [join(process.cwd(), "stay.mjs")], options);
    note(child.pid);
    child.unref();
};
if (action.startsWith("fail with ")) {
    message = action.slice("fail with ".length);
    action = "fail";
}
if (action === "crash") {
    process.exitCode = 1;
} else if (action === "hang") {
    note(process.pid);
    start();
    setTimeout(() => {}, 60_000);
} else if (action === "fail" && output === "script") {
    console.error("  FAIL " + message);
    process.exitCode = 1;
} else if (action === "fail") {
    const list = ["failures:", "    " + name + "::compares", ""];
    const lines = ["---- " + name + "::compares stdout ----", message, "", ...list, "test result: FAILED. 1 passed;"];
    for (const line of lines) console.log(line);
    process.exitCode = 101;
} else {
    if (action === "leave a program") start();
    if (action === "write") writeFileSync("new.txt", "a check must not write here");
    if (action === "run fewer tests") passed = 1;
    if (output === "tests") console.log("test result: ok. " + passed + " passed; 0 failed; 0 ignored; 0 measured");
}
`;

const BUILD_PROGRAM = `
const action = JSON.parse(process.env.FAKE).build?.always;
if (action === "hang") setTimeout(() => {}, 60_000);
else if (action === "fail") process.exitCode = 101;
else console.log(JSON.stringify({ reason: "build-finished", success: true }));
`;

const quiet = { stdio: "ignore", windowsHide: true };

/** A new Git repository with these files. */
function newRepository(files) {
    const root = newFolder();
    for (const [file, content] of Object.entries(files)) {
        mkdirSync(dirname(join(root, file)), { recursive: true });
        writeFileSync(join(root, file), textOf(content));
    }
    execFileSync("git", ["init", "-q", root], quiet);
    return root;
}

function fakeProject(behaviour = {}, more = {}) {
    const right = Object.entries(FILES)
        .filter(([, content]) => typeof content !== "string")
        .map(([file, content]) => [`docs/right/${file}`, content]);
    const programs = {
        "check.mjs": CHECK_PROGRAM,
        "build.mjs": BUILD_PROGRAM,
        "stay.mjs": "setTimeout(() => {}, 60_000);",
        "packages/dependency.txt": "Git ignores it, but the checks need it",
        // docs/ is where files that look like expected results may be.
        ".gitignore": lines("packages/", ""),
    };
    const root = newRepository({ ...FILES, ...programs, ...Object.fromEntries(right) });
    const step = (name, kind, file) => ({
        name,
        kind,
        program: process.execPath,
        args: ["check.mjs", name, kind, file],
    });
    const both = (file, label) => ({
        engine: [step(`${label}-quick`, "tests", file), step(`${label}-slow`, "tests", file)],
        compiler: [step(`${label}-script`, "script", file)],
    });
    return {
        ...{ name: "fake", root, ignored: ["packages"], programs: ["node"], space: 1, spaceForOne: 1 },
        problems: () => [],
        versions: () => ({ node: process.version }),
        environment: (bench) => ({ ...ENGINE.environment(bench), FAKE: JSON.stringify(behaviour) }),
        build: { name: "build", kind: "build", program: process.execPath, args: ["build.mjs"] },
        kinds: [
            { id: "golden files", checks: both(GOLDEN, "golden") },
            { id: "port scenarios", checks: { store: [step("store", "tests", SCENARIO)] } },
            { id: "symbol cases", checks: both(SYMBOLS, "symbols") },
            { id: "parser cases", checks: both(CASE, "parser") },
        ],
        ...more,
    };
}

/** A made-up project with fewer programs, so its preparation is quicker. */
function smallProject(behaviour) {
    const project = fakeProject(behaviour);
    const { engine } = project.kinds[0].checks;
    for (const kind of project.kinds) kind.checks = { store: project.kinds[1].checks.store };
    project.kinds[0].checks = { engine };
    return project;
}

const CHANGES = listed();
const COUNT = CHANGES.length;
const inMinutes = (minutes) => new Date(Date.now() + minutes * 60_000);
/** The change to this place, and the part that checks only this one if every part has one. */
function only(file, place, action = "change") {
    const found = CHANGES.findIndex(
        (other) => other.file === file && pointer(other.at) === place && other.action === action,
    );
    assert.notEqual(found, -1, place);
    return { change: CHANGES[found], options: { part: found + 1, parts: COUNT, stopAt: inMinutes(10) } };
}

/** Checks one part. If it throws, `error` is what it threw. */
async function check(project, options) {
    const work = newFolder();
    const evidence = join(work, "evidence");
    const printed = [];
    const run = { work, evidence, printed };
    try {
        run.how = await checkPart(project, { ...options, work, print: (line) => printed.push(line) });
    } catch (error) {
        run.error = error;
    }
    run.ended = existsSync(join(evidence, "ended.json")) ? readJson(evidence, "ended.json") : undefined;
    run.results = existsSync(join(evidence, "results")) ? readdirSync(join(evidence, "results")) : [];
    return run;
}

const isRunning = (pid) => {
    try {
        process.kill(pid, 0);
        return true;
    } catch (error) {
        return error.code !== "ESRCH";
    }
};

test("a whole run records every change, and can be counted again", async () => {
    // The quick engine test never notices anything, so the slow one must run after it.
    const project = fakeProject({ "parser-quick": { blind: true }, "parser-script": { blind: true } });
    const before = hashFolder(project.root);
    const parts = newFolder();
    const stopAt = inMinutes(10); // GitHub gives every part the same time.
    const runs = await Promise.all([1, 2, 3].map((part) => check(project, { part, parts: 3, stopAt })));
    for (const [index, run] of runs.entries()) {
        assert.equal(run.error, undefined);
        assert.equal(run.how, "complete");
        cpSync(run.evidence, join(parts, `part-${index + 1}`), { recursive: true });
        const copy = readJson(run.evidence, "copy.json");
        assert.deepEqual(hashFolder(join(run.work, "copy")), copy, "the copy is as it was");
        assert.ok(copy["packages/dependency.txt"], "the ignored folders are copied");
        const { files } = readJson(run.evidence, "rewritten.json");
        assert.deepEqual(files.sort(), [...new Set(CHANGES.map(({ file }) => file))].sort());
        assert.deepEqual(readJson(run.evidence, "unchanged.json").files, []);
    }
    assert.deepEqual(hashFolder(project.root), before, "the repository is as it was");

    const counted = countResults(parts);
    assert.equal(counted.changes, COUNT);
    // two.json is in the repository, but no check reads it.
    const unread = CHANGES.filter(({ file }) => file.endsWith("two.json"));
    assert.deepEqual(counted.totals, {
        ...{ caught: COUNT - unread.length, survived: unread.length, timeout: 0, "not checked": 0 },
    });
    assert.deepEqual(
        counted.look.map(({ id, result }) => [id, result]),
        unread.map(({ id }) => [id, "survived"]),
    );
    const numberOf = (kind) => CHANGES.filter((change) => change.kind === kind).length;
    const golden = numberOf("golden files");
    assert.deepEqual(counted.kinds["golden files"], {
        changes: golden,
        results: { caught: golden },
        checks: { engine: { caught: golden }, compiler: { caught: golden } },
        noticedBy: { "engine + compiler": golden },
    });
    const parser = numberOf("parser cases");
    assert.deepEqual(counted.kinds["parser cases"], {
        changes: parser,
        results: { caught: parser },
        checks: { engine: { caught: parser }, compiler: { survived: parser } },
        noticedBy: { engine: parser },
    });
    assert.deepEqual(counted.kinds["port scenarios"].noticedBy, {
        store: numberOf("port scenarios") - unread.length,
        nothing: unread.length,
    });
    assert.ok(!isClear(counted), "a survivor must be looked at");
    const text = report(counted);
    assert.match(
        text,
        new RegExp(`\\*\\*${COUNT} changes:\\*\\* ${COUNT - unread.length} caught, ${unread.length} survived,`),
    );
    assert.match(text, /This is not a verification outcome/);
    assert.ok(text.includes(`survived: change ${unread[0].id}`));
    assert.ok(!text.includes("NOT COMPLETE"));
    for (const outcome of ["Verified", "Failed", "Inconclusive"]) assert.ok(!text.includes(outcome), outcome);

    // A catch keeps the name and the message of each check, and all of its output.
    const { change } = only(CASE, "/truncated");
    const record = readJson(parts, `part-${partOf(Number(change.id) - 1, 3)}`, "results", `${change.id}.json`);
    assert.deepEqual(
        { id: record.id, file: record.file, at: record.at, action: record.action, result: record.result },
        { id: change.id, file: CASE, at: ["truncated"], action: "change", result: "caught" },
    );
    const [quick, slow] = record.checks.engine.programs;
    assert.deepEqual([quick.name, quick.result, quick.tests.passed], ["parser-quick", "passed", 2]);
    assert.deepEqual(
        [slow.name, slow.result, slow.test, slow.failed, slow.message],
        ["parser-slow", "caught", "parser-slow::compares", ["parser-slow::compares"], `${CASE} is not right`],
    );
    assert.match(
        read(parts, `part-${partOf(Number(change.id) - 1, 3)}`, `${slow.logs}.out.txt`),
        /parser-slow::compares/,
    );
    assert.deepEqual(record.checks.compiler.result, "survived");

    const identity = readJson(parts, "part-1", "identity.json");
    assert.deepEqual(Object.keys(identity), [
        ...["project", "commit", "uncommitted", "copy", "tool", "changes", "versions", "stopAt", "parts", "part"],
    ]);
    assert.equal(identity.commit, "none", "the fake repository has no commits");
    assert.ok(identity.uncommitted > 5);
    assert.equal(identity.changes, sha256(readFileSync(join(parts, "part-1", "changes.json"))));
    assert.deepEqual(readJson(parts, "part-1", "changes.json"), JSON.parse(JSON.stringify(CHANGES)));

    await refusesWhatIsWrong(parts, counted);
});

/** Changes a complete run in many ways. Each of them must be noticed. */
async function refusesWhatIsWrong(parts, before) {
    const resign = (folder) => {
        rmSync(join(folder, "SHA256SUMS"), { force: true });
        const sums = Object.entries(hashFolder(folder)).map(([path, hash]) => `${hash} *${path}\n`);
        writeFileSync(join(folder, "SHA256SUMS"), sums.join(""));
    };
    const edit = (path, change) => {
        const data = readJson(path);
        change(data);
        writeFileSync(path, JSON.stringify(data));
    };
    /** With `sign`, someone has made the hashes fit again. */
    const counts = async (change, sign = true) => {
        // Copying takes long, and the tests share one process. Without a pause, a program in
        // another test would reach its limit although it had ended long ago.
        await otherTests();
        const copy = newFolder();
        cpSync(parts, copy, { recursive: true });
        const signed = change(copy, join(copy, "part-1"), join(copy, "part-2"));
        if (sign) for (const name of signed ?? ["part-1"]) resign(join(copy, name));
        return countResults(copy);
    };
    const refuses = (message, change, sign) =>
        assert.rejects(
            counts(change, sign),
            (error) => error instanceof Refused && message.test(error.message),
            String(message),
        );
    const first = "00001.json";

    await refuses(
        /have changed: results\/00001\.json/,
        (_, one) => appendFileSync(join(one, "results", first), " "),
        false,
    );
    await refuses(/have changed: results\/00001\.json/, (_, one) => void rmSync(join(one, "results", first)), false);
    await refuses(/have changed: new\.txt/, (_, one) => writeFileSync(join(one, "new.txt"), ""), false);
    await refuses(/says "survived", but its checks do not/, (_, one) =>
        edit(join(one, "results", first), (record) => void (record.result = "survived")),
    );
    await refuses(/says "caught", but its checks do not/, (_, one) =>
        edit(join(one, "results", first), ({ checks }) => {
            for (const name of Object.keys(checks)) checks[name].result = "survived";
        }),
    );
    await refuses(/is not a result of the change 00001/, (_, one) =>
        edit(join(one, "results", first), (record) => void (record.result = "passed")),
    );
    await refuses(/is not a result of the change 00001/, (_, one) =>
        edit(join(one, "results", first), (record) => void record.at.push("x")),
    );
    await refuses(/00001\.json cannot be read/, (_, one) => writeFileSync(join(one, "results", first), "{"));
    await refuses(/belong to no change of their part: part-2\/00001\.json/, (_, one, two) => {
        cpSync(join(one, "results", first), join(two, "results", first));
        return ["part-2"];
    });
    await refuses(/another list of changes than it says/, (_, one) => appendFileSync(join(one, "changes.json"), " "));
    await refuses(/part-1 and part-2 differ: copy/, (_, one, two) => {
        edit(join(two, "identity.json"), (identity) => void (identity.copy = "another"));
        return ["part-2"];
    });
    await refuses(/part-1 and part-2 differ: versions/, (_, one, two) => {
        edit(join(two, "identity.json"), ({ versions }) => void (versions.node = "v1"));
        return ["part-2"];
    });
    await refuses(
        /there twice, or do not exist: 1/,
        (copy, one) => cpSync(one, join(copy, "again"), { recursive: true }),
        false,
    );
    for (const name of ["unchanged.json", "rewritten.json"]) {
        await refuses(/had not passed on the unchanged data/, (_, one) => void rmSync(join(one, name)));
    }
    await refuses(/has results, but no list of changes/, (_, one) => void rmSync(join(one, "changes.json")));
    await refuses(/no part in .* has a list of changes/, (copy) => {
        for (const name of readdirSync(copy)) rmSync(join(copy, name), { recursive: true });
        return [];
    });

    // A part that is missing, or that did not end, leaves its changes unchecked.
    const missing = await counts((copy, one) => void rmSync(one, { recursive: true }), false);
    const own = Array.from({ length: COUNT }, (_, index) => partOf(index, 3)).filter((part) => part === 1).length;
    assert.equal(missing.totals["not checked"], own);
    assert.equal(missing.totals.caught + missing.totals.survived + own, COUNT);
    assert.deepEqual(missing.parts[0], { part: 1, how: "it has no list of changes", results: 0 });
    assert.ok(!isClear(missing));
    assert.match(report(missing), new RegExp(`NOT COMPLETE: ${own} changes were not checked`));
    // If only one part was uploaded, its files may be in the folder itself.
    const alone = countResults(join(parts, "part-1"));
    assert.equal(alone.totals["not checked"], COUNT - own);
    assert.deepEqual(alone.parts[0], { part: 1, how: "complete", results: own });
    const cancelled = await counts((_, one) => {
        rmSync(join(one, "SHA256SUMS"));
        rmSync(join(one, "ended.json"));
        rmSync(join(one, "results", first));
    }, false);
    assert.match(cancelled.parts[0].how, /did not end normally/);
    assert.equal(cancelled.totals["not checked"], 1);
    const early = await counts((copy) => {
        mkdirSync(join(copy, "early"));
        writeFileSync(
            join(copy, "early", "ended.json"),
            JSON.stringify({ how: "refused", message: "no | `x`\n::error::" }),
        );
        return ["early"];
    });
    assert.deepEqual(early.unnamed, [{ name: "early", how: "refused", message: "no | `x`\n::error::" }]);
    assert.match(report(early), /`early` ended before it had a list of changes: refused, `no x ::error::`/);

    // A total that was saved before makes no difference.
    const again = await counts((copy) => {
        writeFileSync(join(copy, "totals.json"), JSON.stringify({ totals: { caught: 1 } }));
        return [];
    });
    assert.deepEqual(again, before);
    const clear = { changes: 1, totals: { caught: 1 }, parts: [{ how: "complete" }], unnamed: [] };
    assert.ok(isClear(clear));
    assert.ok(!isClear({ ...clear, changes: 2 }));
    assert.ok(!isClear({ ...clear, parts: [{ how: "complete" }, { how: "harness error" }] }));
    assert.ok(!isClear({ ...clear, unnamed: [{ how: "refused" }] }));

    countCommand(parts);
}

const weekend = (args, env = {}) =>
    spawnSync(process.execPath, [join(HERE, "weekend.mjs"), ...args], {
        encoding: "utf8",
        env: { ...process.env, GITHUB_EVENT_NAME: "", ...env },
        windowsHide: true,
        timeout: 60_000,
    });

function countCommand(parts) {
    const out = join(newFolder(), "out");
    const run = weekend(["count", "--parts-in", parts, "--out", out]);
    assert.equal(run.status, 1, run.stderr);
    assert.deepEqual(readJson(out, "totals.json"), JSON.parse(JSON.stringify(countResults(parts))));
    assert.equal(read(out, "report.md"), report(countResults(parts)));
    // Nothing is overwritten.
    assert.equal(weekend(["count", "--parts-in", parts, "--out", out]).status, 3);
    // Without the files that no check reads, everything was noticed.
    assert.equal(weekend(["count", "--parts-in", newFolder(), "--out", join(newFolder(), "out")]).status, 2);
}

test("all checks run on a change, and one that misses it is recorded", async () => {
    const { change, options } = only(GOLDEN, "/files/0/language");
    const run = await check(fakeProject({ "golden-quick": { blind: true }, "golden-slow": { blind: true } }), options);
    assert.equal(run.error, undefined);
    assert.deepEqual(run.results, [`${change.id}.json`]);
    const { result, checks } = readJson(run.evidence, "results", `${change.id}.json`);
    assert.deepEqual([result, checks.engine.result, checks.compiler.result], ["caught", "survived", "caught"]);
    assert.deepEqual(
        checks.engine.programs.map(({ name, result: one }) => [name, one]),
        [
            ["golden-quick", "passed"],
            ["golden-slow", "passed"],
        ],
    );
    const { test: name, message } = checks.compiler.programs[0];
    assert.deepEqual([name, message], ["golden-script", `FAIL ${GOLDEN} is not right`]);
});

test("a change that no check notices survives", async () => {
    const { change, options } = only(CASE, "/problems/0/kind");
    const blind = { blind: true };
    const behaviour = { "parser-quick": blind, "parser-slow": blind, "parser-script": blind };
    const run = await check(fakeProject(behaviour), options);
    assert.equal(readJson(run.evidence, "results", `${change.id}.json`).result, "survived");
    assert.ok(run.printed.some((line) => line.endsWith(`${change.id} survived`)));
});

for (const [what, behaviour, message] of [
    ["fails", { "symbols-slow": { always: "fail" } }, /the unchanged symbol cases did not pass the engine/],
    [
        "fails on another layout",
        { "parser-script": { layout: true } },
        /the rewritten parser cases did not pass the comp/,
    ],
    [
        "hangs",
        { store: { always: "hang" } },
        /the unchanged port scenarios did not pass the store \(store\): it had not/,
    ],
    ["crashes", { "golden-script": { always: "crash" } }, /golden-script: it failed without naming a failing case/],
    ["cannot be built", { build: { always: "fail" } }, /build: it failed without an error in the code/],
]) {
    test(`nothing is checked if a check of the unchanged data ${what}`, async () => {
        const seconds = what === "hangs" ? 20 : 60;
        const run = await check(fakeProject(behaviour), {
            ...only(CASE, "/truncated").options,
            commandSeconds: seconds,
        });
        assert.ok(run.error instanceof HarnessError, run.error?.stack);
        assert.match(run.error.message, message);
        assert.equal(run.ended.how, "harness error");
        assert.equal(run.ended.message, run.error.message);
        assert.deepEqual(run.results, []);
        assert.ok(existsSync(join(run.evidence, "changes.json")), "the list is there before the checks start");
        assert.ok(existsSync(join(run.evidence, "SHA256SUMS")));
        assert.deepEqual(hashFolder(join(run.work, "copy")), readJson(run.evidence, "copy.json"));
    });
}

test("a program that cannot start stops the run", async () => {
    const project = fakeProject();
    project.kinds[1].checks.store[0].program = join(project.root, "no-such-program");
    const run = await check(project, only(SCENARIO, "/steps/0/expect").options);
    assert.ok(run.error instanceof HarnessError, run.error?.stack);
    assert.match(run.error.message, /no-such-program did not start/);
    assert.deepEqual(run.results, []);
});

for (const [changed, message] of [
    ["crash", /without naming a failing/],
    ["fail with exit code 0xc0000142", /Windows could not start a program/],
    ["fail with ENOSPC: no space left on device", /the disk is full/],
    ["fail with memory allocation of 8 bytes failed", /memory ran out/],
    ["fail with the analyzer exited before it started", /a problem with the computer: the analyzer exited/],
    ["write", /the copy has changed: new\.txt/],
    ["run fewer tests", /ran other tests than for the unchanged data/],
]) {
    test(`a harness error stops the run and has no result: ${changed}`, async () => {
        const { change } = only(GOLDEN, "/files/0", "remove");
        // Each part has several changes. This one is the first of them.
        const options = { part: Number(change.id), parts: 20, stopAt: inMinutes(10) };
        const run = await check(smallProject({ "golden-quick": { changed } }), options);
        assert.ok(run.error instanceof HarnessError, run.error?.stack);
        assert.match(run.error.message, message);
        assert.deepEqual(run.results, [], "neither this change nor a later one has a result");
        assert.deepEqual(
            { how: run.ended.how, doing: run.ended.doing },
            { how: "harness error", doing: `checking the change ${change.id}` },
        );
        // The copy is put back, whatever happened. Only what the check wrote is still there.
        const { "new.txt": _, ...copy } = hashFolder(join(run.work, "copy"));
        assert.deepEqual(copy, readJson(run.evidence, "copy.json"));

        const parts = newFolder();
        cpSync(run.evidence, join(parts, "part"), { recursive: true });
        const counted = countResults(parts);
        assert.equal(counted.totals["not checked"], COUNT);
        assert.match(report(counted), /Part 1: harness error, with 0 results, `checking the change 00001`/);
    });
}

test("a check that hangs is a timeout, and everything it started is stopped", async () => {
    const { change, options } = only(CASE, "/truncated");
    const behaviour = { "parser-quick": { changed: "hang" }, "parser-script": { blind: true } };
    const run = await check(fakeProject(behaviour), { ...options, commandSeconds: 20 });
    assert.equal(run.error, undefined, run.error?.stack);
    const { result, checks } = readJson(run.evidence, "results", `${change.id}.json`);
    assert.deepEqual([result, checks.engine.result, checks.compiler.result], ["timeout", "timeout", "survived"]);
    assert.equal(checks.engine.programs.length, 1, "the check ends there");
    const pids = read(run.work, "tmp", "pids.txt").trim().split(" ").map(Number);
    assert.equal(pids.length, 2);
    assert.deepEqual(pids.filter(isRunning), []);
});

test("a program that a check leaves behind is stopped, and recorded", async () => {
    const { change, options } = only(CASE, "/truncated");
    const run = await check(fakeProject({ "parser-quick": { changed: "leave a program" } }), options);
    assert.equal(run.error, undefined, run.error?.stack);
    const { result, stopped } = readJson(run.evidence, "results", `${change.id}.json`);
    assert.equal(result, "caught", "the other checks still noticed the change");
    assert.equal(stopped.length, 1);
    assert.match(stopped[0], /stay\.mjs/);
    assert.deepEqual(read(run.work, "tmp", "pids.txt").trim().split(" ").map(Number).filter(isRunning), []);
});

test("when the time is up, every change that is left is not checked", async () => {
    // The first change hangs until the time is up. The others of this part are never started.
    const options = { part: 1, parts: 20, stopAt: inMinutes(1) };
    const run = await check(
        smallProject({ "golden-slow": { changed: "hang" }, "golden-quick": { blind: true } }),
        options,
    );
    assert.equal(run.error, undefined, run.error?.stack);
    assert.equal(run.how, "time is up");
    const own = CHANGES.filter((_, index) => partOf(index, 20) === 1);
    assert.deepEqual(
        run.results,
        own.map(({ id }) => `${id}.json`),
    );
    const messages = own.map(({ id }) => {
        const record = readJson(run.evidence, "results", `${id}.json`);
        assert.equal(record.result, "not checked");
        assert.equal(record.checks, undefined, "part of its checks must not count");
        return record.message;
    });
    assert.equal(messages[0], "the time was up while it was checked");
    assert.deepEqual([...new Set(messages.slice(1))], ["the time was up before it started"]);
    assert.deepEqual(hashFolder(join(run.work, "copy")), readJson(run.evidence, "copy.json"));

    const parts = newFolder();
    cpSync(run.evidence, join(parts, "part"), { recursive: true });
    assert.deepEqual(countResults(parts).totals, { caught: 0, survived: 0, timeout: 0, "not checked": COUNT });
});

test("if the time is up during the preparation, nothing has a result", async () => {
    const past = await check(fakeProject(), { part: 1, parts: 1, stopAt: inMinutes(-1) });
    assert.deepEqual([past.error, past.how, past.results], [undefined, "time is up", []]);
    assert.equal(past.ended.doing, "copying the repository");
    const building = { part: 1, parts: 1, stopAt: inMinutes(0.1) };
    const run = await check(fakeProject({ build: { always: "hang" } }), building);
    assert.deepEqual([run.error, run.how, run.results], [undefined, "time is up", []]);
    assert.ok(existsSync(join(run.evidence, "SHA256SUMS")));
});

test("an interrupted run stops, and the change has no result", async () => {
    const { options } = only(CASE, "/truncated");
    const interrupt = new AbortController();
    const project = fakeProject({ "parser-quick": { changed: "hang" } });
    const work = newFolder();
    const waiting = setInterval(() => {
        if (existsSync(join(work, "tmp", "pids.txt"))) interrupt.abort();
    }, 100);
    try {
        const run = checkPart(project, { ...options, work, interrupt: interrupt.signal });
        await assert.rejects(
            run,
            (error) => error instanceof HarnessError && /was stopped: interrupted/.test(error.message),
        );
    } finally {
        clearInterval(waiting);
    }
    assert.deepEqual(readdirSync(join(work, "evidence", "results")), []);
    assert.deepEqual(hashFolder(join(work, "copy")), readJson(work, "evidence", "copy.json"));
    assert.deepEqual(read(work, "tmp", "pids.txt").trim().split(" ").map(Number).filter(isRunning), []);
});

test("a run is refused before it checks anything", async () => {
    const { options } = only(CASE, "/truncated");
    const inside = fakeProject();
    const refused = (message) => (error) => error instanceof Refused && message.test(error.message);
    await assert.rejects(
        checkPart(inside, { ...options, work: join(inside.root, "work") }),
        refused(/it is inside the repository/),
    );
    assert.ok(!existsSync(join(inside.root, "work")));
    const used = newFolder();
    writeFileSync(join(used, "a.txt"), "");
    await assert.rejects(checkPart(inside, { ...options, work: used }), refused(/it is not empty/));

    const other = await check(fakeProject({}, { problems: () => ["ci.yml runs a new command"] }), options);
    assert.ok(refused(/not the ones that CI runs:\n {2}ci\.yml runs a new command/)(other.error), other.error?.stack);
    assert.equal(other.ended.how, "refused");
    const full = await check(fakeProject({}, { spaceForOne: 2 ** 60 }), options);
    assert.ok(full.error instanceof HarnessError && /the disk is almost full/.test(full.error.message));
    assert.deepEqual([...other.results, ...full.results], []);
});

// ---------------------------------------------------------------------------------------------
// Real programs

test("real Rust test programs are built once, started directly, and judged", async () => {
    // It reads the file at run time, from its own folder, so nothing has to be built again.
    const golden = lines(
        "#[test]",
        "fn compares_the_first_path() {",
        '    let text = std::fs::read_to_string("tiny/expected.json").unwrap();',
        "    let data: String = text.split_whitespace().collect();",
        '    let wanted = r#""files":[{"path":"a.ts","language":"typescript"}"#;',
        '    assert!(data.contains(wanted), "the first file is not right");',
        "}",
        "#[test]",
        "fn another_test() {}",
        "",
    );
    const manifest = (name) => lines("[package]", `name = "${name}"`, 'version = "0.0.0"', 'edition = "2024"', "");
    const root = newRepository({
        ...FILES,
        "Cargo.toml": lines("[workspace]", 'members = ["tests/fixtures", "crates/other"]', 'resolver = "3"', ""),
        "tests/fixtures/Cargo.toml": manifest("golden-tests"),
        "tests/fixtures/src/lib.rs": "",
        "tests/fixtures/tests/golden.rs": golden,
        // Another program with the same name, in another package
        "crates/other/Cargo.toml": manifest("other"),
        "crates/other/src/lib.rs": "",
        "crates/other/tests/golden.rs": lines("#[test]", "fn passes() {}", ""),
    });
    // Without it, the build would write one into the copy, and the copy must not change.
    execFileSync("cargo", ["generate-lockfile", "--offline"], { ...quiet, cwd: root });
    const passes = testProgram("crates/other", "golden");
    const project = {
        ...{ name: "real", root, ignored: [], space: 1, spaceForOne: 1, programs: ENGINE.programs },
        problems: () => [],
        versions: ENGINE.versions,
        environment: ENGINE.environment,
        build: {
            ...{ name: "build", kind: "build", program: "cargo" },
            args: ["test", "--workspace", "--locked", "--no-run", "--message-format=json"],
        },
        kinds: KINDS.map(({ id }) => ({ id, checks: { rust: [passes] } })),
    };
    project.kinds[0].checks = { other: [passes], rust: [testProgram("tests/fixtures", "golden")] };

    const { change, options } = only(GOLDEN, "/files/0/path");
    const run = await check(project, options);
    assert.equal(run.error, undefined, run.error?.stack);
    const { result, checks } = readJson(run.evidence, "results", `${change.id}.json`);
    assert.deepEqual([result, checks.other.result, checks.rust.result], ["caught", "survived", "caught"]);
    const [program] = checks.rust.programs;
    assert.deepEqual([program.name, program.test], ["fixtures golden", "compares_the_first_path"]);
    assert.match(program.message, /the first file is not right/);
    assert.deepEqual(checks.other.programs[0].tests, { programs: 1, passed: 1, ignored: 0 });

    // A program that is not there can never count as passed.
    project.kinds[0].checks = { rust: [testProgram("tests/fixtures", "gone")] };
    const gone = await check(project, options);
    assert.match(gone.error?.message ?? "", /0 test programs were built for "fixtures gone"/);
    assert.deepEqual(gone.results, []);
});

test("the command refuses everything that is not a run on GitHub", async () => {
    const soon = `${inMinutes(30).toISOString().slice(0, 19)}Z`;
    const late = `${inMinutes(90).toISOString().slice(0, 19)}Z`;
    const work = join(newFolder(), "work");
    const good = ["check", "--work", work, "--part", "1", "--parts", "2", "--stop-at", soon];
    const replace = (from, to) => good.map((part) => (part === from ? to : part));
    const refusals = [
        [good, {}, /only on GitHub, after the owner has started them by hand/],
        [good, { GITHUB_EVENT_NAME: "schedule" }, /only on GitHub/],
        [good, { GITHUB_EVENT_NAME: "push" }, /only on GitHub/],
        [[], {}, /use one of the commands list, check and count/],
        [["constructor"], {}, /use one of the commands/],
        [["check", "--work", work], {}, /check also needs --part and --parts and --stop-at/],
        [["list", "--work", work], {}, /'--work'/],
        [replace("1", "3"), {}, /--part must not be greater than --parts/],
        [replace("1", "0"), {}, /--part must be a whole number/],
        [replace("2", "x"), {}, /--parts must be a whole number/],
        [replace(soon, late), {}, /not be more than 60 minutes from now/],
        [replace(soon, "soon"), {}, /--stop-at must be a time like/],
        [replace(soon, "2026-13-45T00:00:00Z"), {}, /--stop-at must be a time like/],
    ];
    for (const [args, env, message] of refusals) {
        await otherTests();
        const run = weekend(args, env);
        assert.match(run.stderr, /^REFUSED: /, args.join(" "));
        assert.match(run.stderr, message, args.join(" "));
        assert.equal(run.status, 2);
    }
    assert.ok(!existsSync(work));
});

test("the list command only counts", () => {
    const before = execFileSync("git", ["-C", ROOT, "--no-optional-locks", "status", "--porcelain"], {
        encoding: "utf8",
    });
    const run = weekend(["list"]);
    assert.equal(run.status, 0, run.stderr);
    for (const kind of KINDS_IN_ORDER)
        assert.match(run.stdout, new RegExp(`^\\d+ changes to \\d+ files: ${kind}$`, "m"));
    const changes = listChanges(realFiles(), (file) => read(ROOT, file));
    assert.match(run.stdout, new RegExp(`^${changes.length} changes in all\\. No check was run\\.$`, "m"));
    const now = execFileSync("git", ["-C", ROOT, "--no-optional-locks", "status", "--porcelain"], { encoding: "utf8" });
    assert.equal(now, before);
});

test("the hash of the tool covers its own code and the scoring tool's, but no tests or README", () => {
    const copy = newFolder();
    cpSync(join(ROOT, "scripts"), join(copy, "scripts"), { recursive: true });
    const program = "import('./scripts/weekend-checks/runner.mjs').then((tool) => console.log(tool.toolHash()))";
    const hash = () => {
        const run = spawnSync(process.execPath, ["-e", program], { cwd: copy, encoding: "utf8", windowsHide: true });
        assert.match(run.stdout, /^[0-9a-f]{64}\n$/, run.stderr);
        return run.stdout;
    };
    const before = hash();
    for (const [file, counts] of [
        ["weekend-checks/expected-results.mjs", true],
        ["weekend-checks/totals.mjs", true],
        ["verification/verdicts.mjs", true],
        ["weekend-checks/weekend.test.mjs", false],
        ["weekend-checks/README.md", false],
        ["verification/score.test.mjs", false],
    ]) {
        const path = join(copy, "scripts", file);
        const original = readFileSync(path);
        appendFileSync(path, "// changed\n");
        assert.equal(hash() !== before, counts, file);
        writeFileSync(path, original);
    }
    assert.equal(hash(), before);
});

test("none of these files is in the scoring tool's folder, so its hash stays the same", () => {
    assert.ok(relative(join(ROOT, "scripts/verification"), HERE).startsWith(".."));
});

suite("weekend checks", { concurrency: 4, timeout: 300_000 }, () => {
    for (const { name, run } of tests) it(name, run);
});
