// Which values in this repository are expected results, and how each of them is changed.
//
// A changed value is wrong, but it looks like a value that could be right: another listed file, the
// line above, or another kind. A check must compare it to notice it. It must also be a value that
// the checks can read. With a line number after the end of its file, for example, the compiler
// check would crash without naming a case. That says nothing, and it would stop the whole run.
//
// A field or value that this file does not know is refused, so nothing new is left out unnoticed.

import { isDeepStrictEqual } from "node:util";
import { HarnessError, Refused } from "../verification/changes.mjs";

// These lists are written out here. A test compares them with the schemas.
export const LANGUAGES = ["typescript", "tsx", "javascript", "jsx"];
export const SYMBOL_KINDS = [
    ...["namespace", "class", "interface", "type_alias", "enum"],
    ...["function", "method", "property", "variable"],
];
/** An edge of one of these kinds names a module. The compiler check reads its `specifier`. */
export const MODULE_KINDS = ["imports", "exports"];
/** An edge of one of these kinds leads to a symbol. */
export const USE_KINDS = ["calls", "references", "extends", "implements"];
export const UNRESOLVED_KINDS = ["imports", "calls", "references"];
export const REASONS = ["not_found", "ambiguous", "dynamic", "unsupported"];
export const PROBLEM_KINDS = ["unexpected", "missing"];
export const ERRORS = {
    SnapshotStore: ["already_exists", "invalid_status", "not_found"],
    GraphReader: ["snapshot_not_found", "snapshot_not_complete", "node_not_found"],
};

/** What a golden file says about itself. None of it is something that an analysis must find. */
export const GOLDEN_SETTINGS = {
    $schema: "names the schema of the file",
    fixture: "the name of the fixture's folder",
    revision: "counts how often the fixture has changed",
    root: "where the source code of the fixture is",
    typescriptProjects: "tells the compiler check how to compile the fixture",
};

/** What a scenario is given or does. Only `expect` says what must come out. */
export const SCENARIO_INPUTS = ["$schema", "port", "title", "given"];
export const STEP_INPUTS = ["op", "seed", "snapshotId", "params", "repository", "query"];

// ---------------------------------------------------------------------------------------------
// How one value is changed

/**
 * One change to a file. `at` leads to the value, for example `["symbols", 3, "line"]`.
 *
 * @typedef {{ at: (string | number)[], action: "change" | "remove" | "add", before?: unknown,
 *     after?: unknown }} Change
 */

/** `["symbols", 3, "line"]` as `/symbols/3/line`. */
export const pointer = (at) => at.map((part) => `/${part}`).join("");

/** Another value of a short list, which must have the old one. */
const oneOf = (values) => (value) => {
    if (!values.includes(value)) throw new Refused(`${JSON.stringify(value)} is none of ${values.join(", ")}`);
    return values[(values.indexOf(value) + 1) % values.length];
};

const flip = (value) => {
    if (typeof value !== "boolean") throw new Refused(`${JSON.stringify(value)} is neither true nor false`);
    return !value;
};

/** A name that nothing has. A folder keeps the `/` at its end. */
const renamed = (value) => {
    if (typeof value !== "string" || value === "") throw new Refused(`${JSON.stringify(value)} is not a name`);
    return value.endsWith("/") ? `${value.slice(0, -1)}Changed/` : `${value}Changed`;
};

const plusOne = (value) => {
    if (!Number.isSafeInteger(value)) throw new Refused(`${JSON.stringify(value)} is not a whole number`);
    return value + 1;
};

/** A position like `3:13-3:20` that ends one character later. */
const longerRange = (value) => {
    if (!/^\d+:\d+(?:-\d+:\d+)?$/.test(value)) throw new Refused(`${JSON.stringify(value)} is not a position`);
    return value.replace(/\d+$/, (end) => String(Number(end) + 1));
};

/** Another one of the values that occur, or a new name if there is no other. */
const another = (values) => (value) => {
    const sorted = [...new Set(values)].sort();
    const at = sorted.indexOf(value);
    return at === -1 || sorted.length < 2 ? renamed(value) : sorted[(at + 1) % sorted.length];
};

/** The changes to one file. */
class Found {
    /** @type {Change[]} */
    list = [];

    change(at, before, after) {
        if (isDeepStrictEqual(before, after)) throw new HarnessError(`${pointer(at)} would not change`);
        this.list.push({ at, action: "change", before, after });
    }

    remove(at, before) {
        this.list.push({ at, action: "remove", before });
    }

    add(at, after) {
        this.list.push({ at, action: "add", after });
    }

    /**
     * Removes each entry of a list, and calls `each` for the changes inside it. An empty list is an
     * expected result too: it says that there is nothing. So a made-up entry is added to it.
     */
    entries(at, list, madeUp, each) {
        if (!Array.isArray(list)) throw new Refused(`${pointer(at)} is not a list`);
        if (list.length === 0) this.add([...at, 0], madeUp);
        for (const [index, entry] of list.entries()) {
            this.remove([...at, index], entry);
            each(entry, [...at, index]);
        }
    }

    /** Each entry of a list of texts. */
    texts(at, list, madeUp) {
        this.entries(at, list, madeUp, (text, place) => this.change(place, text, renamed(text)));
    }

    /**
     * Changes each value of an entry by the rule for its field. A field in `optional` means
     * something even when it is missing, so it is also removed, or added if it is not there.
     *
     * @param {Record<string, ((value: any) => unknown) | "done elsewhere">} rules
     * @param {Record<string, { change?: (value: any) => unknown, add: unknown }>} optional
     */
    fields(at, entry, rules, optional = {}) {
        refuseUnknown(at, entry, [...Object.keys(rules), ...Object.keys(optional)]);
        for (const [name, rule] of Object.entries(rules)) {
            if (Object.hasOwn(entry, name) && rule !== "done elsewhere") {
                this.change([...at, name], entry[name], rule(entry[name]));
            }
        }
        for (const [name, { change, add }] of Object.entries(optional)) {
            const place = [...at, name];
            if (!Object.hasOwn(entry, name)) {
                this.add(place, add);
                continue;
            }
            if (change) this.change(place, entry[name], change(entry[name]));
            this.remove(place, entry[name]);
        }
    }
}

function refuseUnknown(at, entry, known) {
    if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
        throw new Refused(`${pointer(at) || "the file"} is not an object`);
    }
    const unknown = Object.keys(entry).filter((name) => !known.includes(name));
    if (unknown.length > 0) {
        throw new Refused(
            `${pointer(at) || "the file"} has fields that this tool does not know: ${unknown.join(", ")}`,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The four kinds of files

/** `tests/fixtures/<name>/expected.json` */
function golden(data, file, read) {
    const lists = [
        "files",
        "ignoredPaths",
        "externalModules",
        "symbols",
        "edges",
        "unresolved",
        "typescriptDiagnostics",
    ];
    refuseUnknown([], data, [...lists, ...Object.keys(GOLDEN_SETTINGS)]);
    const root = `${file.slice(0, file.lastIndexOf("/"))}/${data.root}`;
    const lines = new Map(data.files.map(({ path }) => [path, read(`${root}/${path}`).split("\n")]));
    if (lines.size === 0) throw new Refused("it lists no files");
    const paths = [...lines.keys()].sort();
    const ids = [
        ...paths.map((path) => `file:${path}`),
        ...data.symbols.map(({ id }) => id),
        ...data.externalModules.map((name) => `external:${name}`),
    ];
    const sort = (id) => id.slice(0, id.indexOf(":"));
    /** Another id of the same sort. The compiler check looks for a symbol's name after the `#`. */
    const otherId = (id) => another(ids.filter((other) => sort(other) === sort(id)))(id);
    const symbolId = another(data.symbols.map(({ id }) => id));
    const found = new Found();

    const lineAt = ({ path, line }) => {
        const text = lines.get(path)?.[line - 1];
        if (text === undefined) throw new Refused(`${path}:${line} is not a line of a listed file`);
        return text;
    };
    /** The line above, or the second line. The compiler check cannot read a line that is not there. */
    const otherLine = (entry) => {
        const line = entry.line > 1 ? entry.line - 1 : 2;
        lineAt({ path: entry.path, line });
        return line;
    };
    /** A text of another entry that is not on this entry's line. */
    const otherText = (entry) => {
        const texts = [...data.edges, ...data.unresolved].map(({ text }) => text);
        const text = another([entry.text, ...texts.filter((other) => !lineAt(entry).includes(other))])(entry.text);
        if (lineAt(entry).includes(text))
            throw new Refused(`no text can be found that is not on the line ${entry.line}`);
        return text;
    };
    /** Another listed file. If none has this line, the entry moves to the last line of one. */
    const move = (at, entry) => {
        const others = paths.filter((path) => path !== entry.path);
        if (others.length === 0) throw new Refused("it lists only one file, so no entry can move to another one");
        const longEnough = others.filter((path) => lines.get(path).length >= entry.line);
        if (longEnough.length > 0) {
            found.change([...at, "path"], entry.path, another([entry.path, ...longEnough])(entry.path));
        } else {
            const path = another([entry.path, ...others])(entry.path);
            found.change(at, entry, { ...entry, path, line: lines.get(path).length });
        }
    };
    /** The changes to an entry that has a place. */
    const placed = (rules, optional) => (entry, at) => {
        lineAt(entry);
        found.fields(at, entry, { path: "done elsewhere", line: () => otherLine(entry), ...rules(entry) }, optional);
        move(at, entry);
    };

    const path = paths[0];
    const place = { path, line: 1 };
    const site = { kind: "imports", from: `file:${path}`, ...place, text: '"./made-up"', specifier: "./made-up" };

    found.entries(["files"], data.files, undefined, (entry, at) =>
        found.fields(at, entry, { path: another(paths), language: oneOf(LANGUAGES) }),
    );
    found.texts(["ignoredPaths"], data.ignoredPaths, "made-up/");
    found.texts(["externalModules"], data.externalModules, "made-up");
    found.entries(
        ["symbols"],
        data.symbols,
        { id: `symbol:${path}#madeUp`, kind: "function", name: "madeUp", ...place, exported: false },
        placed(() => ({ id: renamed, kind: oneOf(SYMBOL_KINDS), name: renamed, exported: flip }), {
            // A symbol without a parent belongs to its file.
            parent: { change: symbolId, add: `symbol:${path}#MadeUp` },
        }),
    );
    found.entries(
        ["edges"],
        data.edges,
        { ...site, to: "external:./made-up" },
        placed(
            (entry) => ({
                // The compiler check reads the two sorts of edges in different ways.
                kind: oneOf(MODULE_KINDS.includes(entry.kind) ? MODULE_KINDS : USE_KINDS),
                from: otherId,
                to: otherId,
                text: () => otherText(entry),
                specifier: renamed,
            }),
            // It can only be true. Without it, the edge is not type-only.
            { typeOnly: { add: true } },
        ),
    );
    found.entries(
        ["unresolved"],
        data.unresolved,
        { ...site, reason: "not_found" },
        placed((entry) => ({
            kind: oneOf(UNRESOLVED_KINDS),
            from: otherId,
            text: () => otherText(entry),
            specifier: renamed,
            reason: oneOf(REASONS),
        })),
    );
    const diagnostic = { ...place, code: 1 };
    const diagnostics = placed(() => ({ code: plusOne }));
    found.entries(["typescriptDiagnostics"], data.typescriptDiagnostics, diagnostic, diagnostics);
    return found.list;
}

/** `<case>.expected.json` of the parser: the syntax problems of one file */
function parserCase(data) {
    const found = new Found();
    found.fields([], data, { problems: "done elsewhere", truncated: flip });
    const rules = { kind: oneOf(PROBLEM_KINDS), expected: renamed, range: longerRange };
    found.entries(["problems"], data.problems, { kind: "unexpected", range: "0:0-0:1" }, (entry, at) =>
        found.fields(at, entry, rules),
    );
    return found.list;
}

/** `<case>.symbols.json` of the parser: the symbols of one file */
function symbolCase(data) {
    const found = new Found();
    refuseUnknown([], data, ["symbols", "truncated"]);
    const declaration = { kind: "function", range: "0:0-0:1", name: "0:0-0:1" };
    const madeUp = { declarations: [declaration], exported: false, id: "symbol:made-up.ts#madeUp", name: "madeUp" };
    const rules = {
        id: renamed,
        name: renamed,
        kind: oneOf(SYMBOL_KINDS),
        exported: flip,
        declarations: "done elsewhere",
    };
    found.entries(["symbols"], data.symbols, { ...madeUp, kind: "function" }, (entry, at) => {
        // A symbol without a parent belongs to its file.
        found.fields(at, entry, rules, { parent: { change: renamed, add: "symbol:made-up.ts#MadeUp" } });
        found.entries([...at, "declarations"], entry.declarations, declaration, (one, place) =>
            found.fields(place, one, { kind: oneOf(SYMBOL_KINDS), range: longerRange, name: longerRange }),
        );
    });
    if (data.truncated === null) {
        found.change(["truncated"], null, { at: "0:0", limit: "count:1" });
    } else {
        found.change(["truncated"], data.truncated, null);
        found.fields(["truncated"], data.truncated, { at: longerRange, limit: renamed });
    }
    return found.list;
}

/** The same place in every scenario, whatever the number of its step or entry is. */
const anyIndex = (at) => pointer(at.map((part) => (typeof part === "number" ? "*" : part)));

/** Calls `visit` for each text in `value`. */
function eachText(value, at, visit) {
    if (typeof value === "string") visit(value, at);
    else if (Array.isArray(value)) value.forEach((item, index) => eachText(item, [...at, index], visit));
    else if (value !== null && typeof value === "object") {
        for (const [name, item] of Object.entries(value)) eachText(item, [...at, name], visit);
    }
}

/**
 * A scenario of the storage ports: what each of its steps must give
 *
 * @param {{ seeds: string[], texts: Map<string, string[]> }} shared `texts` has the texts that
 *     occur in the same place of any scenario
 */
function scenario(data, file, read, { seeds, texts }) {
    const found = new Found();
    refuseUnknown([], data, [...SCENARIO_INPUTS, "steps"]);
    if (!Object.hasOwn(ERRORS, data.port)) throw new Refused(`${JSON.stringify(data.port)} is not a port it knows`);
    const errors = oneOf(ERRORS[data.port]);

    /** Changes every value of a query's result. Its fields belong to the public contract. */
    const result = (value, at) => {
        if (Array.isArray(value)) found.entries(at, value, "made-up", result);
        else if (typeof value === "string") found.change(at, value, another(texts.get(anyIndex(at)) ?? [])(value));
        else if (typeof value === "number") found.change(at, value, plusOne(value));
        else if (typeof value === "boolean") found.change(at, value, flip(value));
        else if (value === null) found.change(at, value, "made-up");
        else for (const [name, item] of Object.entries(value)) result(item, [...at, name]);
    };
    for (const [index, step] of data.steps.entries()) {
        const at = ["steps", index, "expect"];
        refuseUnknown(["steps", index], step, [...STEP_INPUTS, "expect"]);
        const { expect } = step;
        refuseUnknown(at, expect, ["ok", "error", "snapshot", "snapshotId", "snapshotIds", "result"]);
        if (Object.keys(expect).length !== 1) throw new Refused(`${pointer(at)} must have exactly one field`);
        if ("ok" in expect) {
            found.change(at, expect, { error: ERRORS[data.port][0] });
            found.change([...at, "ok"], expect.ok, flip(expect.ok));
        }
        if ("error" in expect) found.change([...at, "error"], expect.error, errors(expect.error));
        if ("snapshot" in expect) found.change([...at, "snapshot"], expect.snapshot, another(seeds)(expect.snapshot));
        if ("snapshotId" in expect) found.change([...at, "snapshotId"], expect.snapshotId, renamed(expect.snapshotId));
        if ("snapshotIds" in expect) found.texts([...at, "snapshotIds"], expect.snapshotIds, "made-up");
        if ("result" in expect) result(expect.result, [...at, "result"]);
    }
    return found.list;
}

// ---------------------------------------------------------------------------------------------
// The list

const CASES = "crates/adapters/codeatlas-parser-treesitter/tests";
const PORTS = "contracts/fixtures/ports";
const SEED = new RegExp(`^${PORTS}/seeds/([^/]+)\\.json$`);

/** Every kind of file with expected results. If the time is up, the last ones are unchecked. */
export const KINDS = [
    {
        id: "golden files",
        matches: (file) => /^tests\/fixtures\/(?!(?:src|tests|target)\/)[^/]+\/expected\.json$/.test(file),
        changes: golden,
    },
    {
        id: "port scenarios",
        matches: (file) => new RegExp(`^${PORTS}/(?:snapshot-store|graph-reader)/[^/]+\\.json$`).test(file),
        changes: scenario,
    },
    {
        id: "symbol cases",
        matches: (file) => new RegExp(`^${CASES}/symbols/[^/]+\\.symbols\\.json$`).test(file),
        changes: symbolCase,
    },
    {
        id: "parser cases",
        matches: (file) => new RegExp(`^${CASES}/cases/[^/]+\\.expected\\.json$`).test(file),
        changes: parserCase,
    },
];

/** Whether a file looks like one with expected results, by its name or folder. */
function looksExpected(file) {
    // Files in the source code of a fixture are what is analysed, whatever they are called.
    if (/^tests\/fixtures\/[^/]+\/repo\//.test(file) || file.startsWith("docs/")) return false;
    if (file.startsWith(`${PORTS}/`)) {
        return file.endsWith(".json") && file !== `${PORTS}/scenario.schema.json` && !SEED.test(file);
    }
    return /(?:^|\/|\.)expected\.json$|\.symbols\.json$/.test(file);
}

const parse = (file, read) => {
    try {
        return JSON.parse(read(file));
    } catch (error) {
        throw new Refused(`${file} cannot be read: ${error.message}`);
    }
};

/**
 * Every change, in the order in which they are checked. Each one has an id, and is the only
 * change in the copy when it is checked.
 *
 * @param {string[]} files every file in the copy, from its root, with `/`
 * @param {(file: string) => string} read
 * @returns {{ id: string, kind: string, file: string, at: (string | number)[], action: string,
 *     before?: unknown, after?: unknown }[]}
 */
export function listChanges(files, read) {
    const sorted = [...files].sort();
    const unknown = sorted.filter((file) => looksExpected(file) && !KINDS.some(({ matches }) => matches(file)));
    if (unknown.length > 0) {
        throw new Refused(`these look like expected results, but this tool does not know them: ${unknown.join(", ")}`);
    }
    const seeds = sorted.flatMap((file) => SEED.exec(file)?.[1] ?? []);
    const texts = new Map();
    for (const file of sorted.filter(KINDS.find(({ id }) => id === "port scenarios").matches)) {
        eachText(parse(file, read), [], (text, at) => {
            texts.set(anyIndex(at), [...(texts.get(anyIndex(at)) ?? []), text]);
        });
    }
    const list = [];
    for (const { id: kind, matches, changes } of KINDS) {
        const own = sorted.filter(matches);
        if (own.length === 0) throw new Refused(`there are no ${kind}`);
        for (const file of own) {
            try {
                const found = changes(parse(file, read), file, read, { seeds, texts });
                list.push(...found.map((change) => ({ kind, file, ...change })));
            } catch (error) {
                if (error instanceof Refused || error instanceof HarnessError)
                    error.message = `${file}: ${error.message}`;
                throw error;
            }
        }
    }
    return list.map((change, index) => ({ id: String(index + 1).padStart(5, "0"), ...change }));
}

const format = (data) => `${JSON.stringify(data, null, 2)}\n`;

/** The same data, written as a changed file is. The checks must pass on it. */
export const rewrite = (text) => format(JSON.parse(text));

/** The text of a file with one change. */
export function applyChange(text, { at, action, before, after }) {
    const data = JSON.parse(text);
    const name = at.at(-1);
    const parent = at.slice(0, -1).reduce((value, part) => value[part], data);
    const old = action === "add" ? undefined : before;
    if (!isDeepStrictEqual(parent[name], old)) throw new HarnessError(`${pointer(at)} is not what the list says`);
    // An entry is only ever added to an empty list, so this overwrites nothing.
    if (action !== "remove") parent[name] = after;
    else if (Array.isArray(parent)) parent.splice(name, 1);
    else delete parent[name];
    const changed = format(data);
    if (changed === rewrite(text)) throw new HarnessError(`${pointer(at)} did not change`);
    return changed;
}
