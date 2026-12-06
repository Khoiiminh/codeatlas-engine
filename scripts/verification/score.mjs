// Scores planted mistakes: makes one change at a time in a copy of the code, and reports whether
// the checks notice it. README.md explains how to use it and what each result means.
//
// node scripts/verification/score.mjs prepare --work <folder> --minutes <limit> [--change-minutes 3]
// node scripts/verification/score.mjs run     --work <folder> --list <file> --minutes <limit> [--change-minutes 3]
//                                              [--skip <id>,<id>]
// node scripts/verification/score.mjs totals  --work <folder>
//
// It ends with 0 if every change has a result, 1 if the time was up before that, 2 if it refused
// to start, and 3 after a harness error.

import { resolve } from "node:path";
import { parseArgs } from "node:util";
import { HarnessError, Refused } from "./changes.mjs";
import { ENGINE } from "./engine.mjs";
import { changedEvidence, countResults, prepare, run } from "./runner.mjs";

const OPTIONS = {
    prepare: ["work", "minutes", "change-minutes"],
    run: ["work", "list", "minutes", "change-minutes", "skip"],
    totals: ["work"],
};

function readOptions([command, ...args]) {
    if (!Object.hasOwn(OPTIONS, command ?? "")) throw new Refused("use one of the commands prepare, run and totals");
    const options = Object.fromEntries(OPTIONS[command].map((name) => [name, { type: "string" }]));
    let values;
    try {
        ({ values } = parseArgs({ args, options, strict: true, allowPositionals: false }));
    } catch (error) {
        throw new Refused(error.message);
    }
    values["change-minutes"] ??= "3";
    const skip = values.skip === undefined ? [] : values.skip.split(",").map((id) => id.trim());
    const missing = OPTIONS[command].filter((name) => name !== "skip" && !values[name]);
    if (missing.length > 0) throw new Refused(`${command} also needs --${missing.join(" and --")}`);
    const minutes = (name) => {
        const value = Number(values[name]);
        if (!(value > 0 && value <= 60)) throw new Refused(`--${name} must be a number of minutes, at most 60`);
        return value;
    };
    const limits =
        command === "totals" ? {} : { minutes: minutes("minutes"), changeMinutes: minutes("change-minutes") };
    return { command, work: resolve(values.work), list: values.list && resolve(values.list), skip, ...limits };
}

function report({ changes, totals, ids, onlyLint, notCompiled, skipped, missing, seconds }) {
    const lines = Object.entries(totals).map(
        ([result, count]) => `${String(count).padStart(4)} ${result}${count > 0 ? `: ${ids[result].join(", ")}` : ""}`,
    );
    const extra = [];
    if (onlyLint.length > 0) {
        extra.push(`Caught only by Clippy, so look at them as you would at survivors: ${onlyLint.join(", ")}`);
    }
    if (notCompiled.length > 0) {
        const what = "SURVIVED, BUT THE COMPILER NEVER READ THE CHANGED FILE, so they say nothing about the tests";
        extra.push(`${what}: ${notCompiled.join(", ")}`);
    }
    if (skipped.length > 0) extra.push(`SKIPPED with --skip, so they are unchecked: ${skipped.join(", ")}`);
    if (missing.length > 0) extra.push(`WITHOUT A RESULT, because the run is not complete: ${missing.join(", ")}`);
    if (totals["not run"] > skipped.length) {
        extra.push("THE TIME LIMIT WAS REACHED: the changes that were not run are unchecked.");
    }
    return [`${changes} changes, ${seconds} s of scoring`, ...lines, ...extra].join("\n");
}

async function main(args) {
    const { command, ...options } = readOptions(args);
    const print = (line) => console.log(line);
    if (command === "totals") {
        const counted = countResults(options.work);
        print(report(counted));
        const changed = changedEvidence(options.work);
        if (changed === undefined) print("There is no SHA256SUMS yet, because the run is not complete.");
        else if (changed.length === 0) print("Every file still matches SHA256SUMS.");
        else throw new Refused(`these files changed after the run was complete: ${changed.join(", ")}`);
        return counted.missing.length > 0 || counted.totals["not run"] > 0 ? 1 : 0;
    }
    // The programs run without a console of their own, so Ctrl+C reaches only this tool. It stops
    // them, puts the file back and ends without a result for the change.
    const interrupt = new AbortController();
    for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => interrupt.abort());
    const all = { ...options, print, interrupt: interrupt.signal };
    if (command === "prepare") {
        const { seconds } = await prepare(ENGINE, all);
        print(`prepared in ${seconds} s: the unchanged code and every control case gave the expected result`);
        return 0;
    }
    const counted = await run(ENGINE, all);
    print(`${report(counted)}\n${counted.usedSeconds} s of ${counted.limitSeconds} s used. Results: ${options.work}`);
    return counted.totals["not run"] > 0 ? 1 : 0;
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
