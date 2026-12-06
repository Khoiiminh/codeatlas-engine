// The weekend checks: changes every expected result, one at a time, and records which checks
// notice it. README.md explains how to start them on GitHub, and what each result means.
//
// node scripts/weekend-checks/weekend.mjs list
// node scripts/weekend-checks/weekend.mjs check --work <folder> --part 1 --parts 12 --stop-at <time>
// node scripts/weekend-checks/weekend.mjs count --parts-in <folder> --out <new folder>
//
// `list` only counts the changes. It runs no checks. `check` works only on GitHub, in a run that
// was started by hand.
//
// `list` and `check` end with 0 if they worked. A part whose time is up ended as planned, and
// `count` reports what it did not check. `count` ends with 0 only if every change was checked and
// noticed, and with 1 if a person must look at something. This says nothing about what it means.
// All of them end with 2 if they refused to start, and with 3 after a harness error.

import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { HarnessError, Refused } from "../verification/changes.mjs";
import { writeNew } from "../verification/files.mjs";
import { listChanges } from "./expected-results.mjs";
import { PROJECT } from "./project.mjs";
import { checkPart } from "./runner.mjs";
import { countResults, isClear, report } from "./totals.mjs";

const OPTIONS = { list: [], check: ["work", "part", "parts", "stop-at"], count: ["parts-in", "out"] };

function readOptions([command, ...args]) {
    if (!Object.hasOwn(OPTIONS, command ?? "")) throw new Refused("use one of the commands list, check and count");
    const options = Object.fromEntries(OPTIONS[command].map((name) => [name, { type: "string" }]));
    let values;
    try {
        ({ values } = parseArgs({ args, options, strict: true, allowPositionals: false }));
    } catch (error) {
        throw new Refused(error.message);
    }
    const missing = OPTIONS[command].filter((name) => !values[name]);
    if (missing.length > 0) throw new Refused(`${command} also needs --${missing.join(" and --")}`);
    return { command, values };
}

/** The longest time between the start of a part and the end of the checks. */
const MAX_MINUTES = 60;

function partOptions(values) {
    const number = (name) => {
        const value = Number(values[name]);
        if (!Number.isSafeInteger(value) || value < 1) throw new Refused(`--${name} must be a whole number from 1 on`);
        return value;
    };
    const [part, parts] = [number("part"), number("parts")];
    if (part > parts) throw new Refused("--part must not be greater than --parts");
    const text = values["stop-at"];
    const stopAt = new Date(text);
    if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(text) || Number.isNaN(stopAt.getTime())) {
        throw new Refused("--stop-at must be a time like 2026-12-12T08:45:00Z");
    }
    if (stopAt.getTime() - Date.now() > MAX_MINUTES * 60_000) {
        throw new Refused(`--stop-at must not be more than ${MAX_MINUTES} minutes from now`);
    }
    return { part, parts, stopAt, work: resolve(values.work) };
}

/** Every file that Git lists, also new ones. It only reads the repository. */
function listFiles(root) {
    const args = ["-C", root, "--no-optional-locks", "ls-files", "-z", "--cached", "--others", "--exclude-standard"];
    const listed = execFileSync("git", args, { encoding: "utf8", maxBuffer: 2 ** 26, windowsHide: true });
    return [...new Set(listed.split("\0").filter(Boolean))];
}

async function main(args) {
    const { command, values } = readOptions(args);
    if (command === "list") {
        const changes = listChanges(listFiles(PROJECT.root), (file) => readFileSync(join(PROJECT.root, file), "utf8"));
        for (const { id } of PROJECT.kinds) {
            const own = changes.filter(({ kind }) => kind === id);
            console.log(`${own.length} changes to ${new Set(own.map(({ file }) => file)).size} files: ${id}`);
        }
        console.log(`${changes.length} changes in all. No check was run.`);
        return 0;
    }
    if (command === "count") {
        const counted = countResults(resolve(values["parts-in"]));
        const out = resolve(values.out);
        mkdirSync(out);
        writeNew(join(out, "totals.json"), `${JSON.stringify(counted, null, 2)}\n`);
        writeNew(join(out, "report.md"), report(counted));
        console.log(report(counted));
        return isClear(counted) ? 0 : 1;
    }
    const options = partOptions(values);
    // This does not prove who started the run. It stops a run that something started automatically.
    if (process.env.GITHUB_EVENT_NAME !== "workflow_dispatch") {
        throw new Refused("the weekend checks run only on GitHub, after the owner has started them by hand");
    }
    const interrupt = new AbortController();
    for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => interrupt.abort());
    const how = await checkPart(PROJECT, {
        ...options,
        interrupt: interrupt.signal,
        print: (line) => console.log(line),
    });
    console.log(`part ${options.part} of ${options.parts}: ${how}`);
    return 0;
}

try {
    process.exitCode = await main(process.argv.slice(2));
} catch (error) {
    // Anything unexpected counts as a harness error, so it can never look like a result.
    const refused = error instanceof Refused;
    const text = error instanceof HarnessError || refused ? error.message : error.stack;
    console.error(refused ? `REFUSED: ${text}` : `HARNESS ERROR, so the run has stopped: ${text}`);
    process.exitCode = refused ? 2 : 3;
}
