// Counts the results of all parts, only from the lists of changes and the single results. It never
// uses a total that was saved before. A change without a result is always "not checked".

import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { Refused } from "../verification/changes.mjs";
import { differences, hashFolder, hashOf, sha256 } from "../verification/files.mjs";
import { pointer } from "./expected-results.mjs";
import { partOf, RESULTS, resultOf } from "./runner.mjs";

function readJson(path) {
    try {
        return JSON.parse(readFileSync(path, "utf8"));
    } catch (error) {
        throw new Refused(`${path} cannot be read: ${error.message}`);
    }
}

/** Refuses a part whose files have changed since it ended. */
function checkSums(folder) {
    const lines = readFileSync(join(folder, "SHA256SUMS"), "utf8").trim().split("\n");
    const before = Object.fromEntries(lines.map((line) => [line.slice(66), line.slice(0, 64)]));
    const { SHA256SUMS: _, ...now } = hashFolder(folder);
    const changed = differences(before, now);
    if (changed.length > 0)
        throw new Refused(`these files of ${folder} have changed: ${changed.slice(0, 20).join(", ")}`);
}

/**
 * Reads the evidence of one part.
 *
 * @returns {{ identity?: Record<string, any>, changes?: object[], results: Map<string, object>,
 *     ended: { how: string, message?: string } }}
 */
function readPart(folder) {
    const has = (name) => existsSync(join(folder, name));
    const results = new Map();
    let ended = { how: "it did not end normally, for example because it was cancelled" };
    if (has("SHA256SUMS")) {
        checkSums(folder);
        ended = readJson(join(folder, "ended.json"));
    }
    const names = has("results") ? readdirSync(join(folder, "results")).sort() : [];
    if (!has("identity.json") || !has("changes.json")) {
        if (names.length > 0) throw new Refused(`${folder} has results, but no list of changes`);
        return { results, ended };
    }
    const identity = readJson(join(folder, "identity.json"));
    const bytes = readFileSync(join(folder, "changes.json"));
    if (sha256(bytes) !== identity.changes) throw new Refused(`${folder} has another list of changes than it says`);
    if (names.length > 0 && !(has("unchanged.json") && has("rewritten.json"))) {
        throw new Refused(`${folder} has results, but the checks had not passed on the unchanged data`);
    }
    for (const name of names) results.set(name, readJson(join(folder, "results", name)));
    return { identity, changes: JSON.parse(bytes), results, ended };
}

/** The result of one change. Anything that does not fit to the change is refused. */
function resultFor(change, record, path) {
    const same = ["id", "file", "at", "action"].every((field) => hashOf(record[field]) === hashOf(change[field]));
    if (!same || !RESULTS.includes(record.result))
        throw new Refused(`${path} is not a result of the change ${change.id}`);
    if (record.result !== "not checked" && record.result !== resultOf(record.checks ?? {})) {
        throw new Refused(`${path} says "${record.result}", but its checks do not`);
    }
    return record;
}

const count = (counts, name) => (counts[name] = (counts[name] ?? 0) + 1);

/**
 * @param {string} folder has one folder for each part, with that part's evidence. If there is only
 *     one part, the evidence can be in `folder` itself. GitHub's documentation does not say which.
 */
export function countResults(folder) {
    const entries = readdirSync(folder, { withFileTypes: true });
    const names = entries.filter((entry) => entry.isDirectory()).map(({ name }) => name);
    const alone = entries.some(({ name }) => name === "events.jsonl");
    const read = (alone ? ["."] : names).map((name) => ({ name, ...readPart(join(folder, name)) }));
    const [first, ...others] = read.filter(({ identity }) => identity);
    if (!first) throw new Refused(`no part in ${folder} has a list of changes, so nothing was checked`);
    const { part: _, ...run } = first.identity;
    for (const { name, identity } of others) {
        const different = [...new Set([...Object.keys(run), ...Object.keys(identity)])].filter(
            (key) => key !== "part" && hashOf(identity[key]) !== hashOf(run[key]),
        );
        if (different.length > 0) throw new Refused(`${first.name} and ${name} differ: ${different.join(", ")}`);
    }
    const numbers = [first, ...others].map(({ identity }) => identity.part);
    const wrong = numbers.filter((part, index) => numbers.indexOf(part) !== index || !(part >= 1 && part <= run.parts));
    if (wrong.length > 0) throw new Refused(`these parts are there twice, or do not exist: ${wrong.join(", ")}`);

    const totals = Object.fromEntries(RESULTS.map((name) => [name, 0]));
    const kinds = {};
    const look = [];
    const used = new Set();
    for (const [index, change] of first.changes.entries()) {
        const part = partOf(index, run.parts);
        const owner = [first, ...others].find(({ identity }) => identity.part === part);
        const file = `${change.id}.json`;
        const saved = owner?.results.get(file);
        if (saved) used.add(`${owner.name}/${file}`);
        const record = saved
            ? resultFor(change, saved, `${owner.name}/${file}`)
            : { result: "not checked", message: `part ${part} ended before it reached this change` };
        const kind = (kinds[change.kind] ??= { changes: 0, results: {}, checks: {}, noticedBy: {} });
        kind.changes++;
        totals[record.result]++;
        count(kind.results, record.result);
        if (record.result === "survived" || record.result === "timeout") {
            look.push({ result: record.result, id: change.id, place: `${change.file}#${pointer(change.at)}`, part });
        }
        // Without all of its checks, nothing is known about what noticed a change.
        if (record.result === "not checked") continue;
        for (const [check, { result }] of Object.entries(record.checks)) count((kind.checks[check] ??= {}), result);
        const noticed = Object.keys(record.checks).filter((check) => record.checks[check].result === "caught");
        count(kind.noticedBy, noticed.join(" + ") || "nothing");
    }
    const extra = read.flatMap(({ name, results }) => [...results.keys()].map((file) => `${name}/${file}`));
    const unused = extra.filter((file) => !used.has(file));
    if (unused.length > 0) throw new Refused(`these results belong to no change of their part: ${unused.join(", ")}`);

    const parts = Array.from({ length: run.parts }, (_, index) => {
        const own = read.find(({ identity }) => identity?.part === index + 1);
        if (!own) return { part: index + 1, how: "it has no list of changes", results: 0 };
        return { part: index + 1, ...own.ended, results: own.results.size };
    });
    const unnamed = read.filter(({ identity }) => !identity).map(({ name, ended }) => ({ name, ...ended }));
    return { run, changes: first.changes.length, totals, kinds, look, parts, unnamed };
}

/** Whether everything was checked and noticed, so there is nothing to look at. */
export const isClear = ({ changes, totals, parts, unnamed }) =>
    totals.caught === changes && unnamed.length === 0 && parts.every(({ how }) => how === "complete");

/** Plain text in a table or a list. It can neither start a command of GitHub nor a new line. */
const plain = (text) =>
    `\`${String(text)
        .replace(/[\s`|]+/g, " ")
        .trim()}\``;

/** The report for a person, in Markdown. It says what was found, but never decides what it means. */
export function report({ run, changes, totals, kinds, look, parts, unnamed }) {
    const lines = [
        "# Weekend checks: every expected result changed, one at a time",
        "",
        "**This is not a verification outcome.** README.md in `scripts/weekend-checks` explains each result.",
        "",
        `Checked: commit ${plain(run.commit)}, with ${run.uncommitted} uncommitted files. Copy ${plain(run.copy)},`,
        `tool ${plain(run.tool)}, list of changes ${plain(run.changes)}.`,
        "",
        `**${changes} changes:** ${RESULTS.map((name) => `${totals[name]} ${name}`).join(", ")}.`,
        "",
    ];
    if (totals["not checked"] > 0) {
        lines.push(
            `**NOT COMPLETE: ${totals["not checked"]} changes were not checked.** Nothing is known about them.`,
            "",
        );
    }
    lines.push(`| Files | Changes | ${RESULTS.join(" | ")} |`, `|---|---:|${RESULTS.map(() => "---:|").join("")}`);
    for (const [kind, { changes: all, results }] of Object.entries(kinds)) {
        lines.push(`| ${kind} | ${all} | ${RESULTS.map((name) => results[name] ?? 0).join(" | ")} |`);
    }
    lines.push(
        "",
        "Which checks noticed the checked changes:",
        "",
        "| Files | Noticed by | Changes |",
        "|---|---|---:|",
    );
    for (const [kind, { noticedBy }] of Object.entries(kinds)) {
        for (const [by, number] of Object.entries(noticedBy).sort()) lines.push(`| ${kind} | ${by} | ${number} |`);
    }
    lines.push("", "What each check did with the changes to the files that it reads:", "");
    lines.push("| Files | Check | caught | survived | timeout |", "|---|---|---:|---:|---:|");
    for (const [kind, { checks }] of Object.entries(kinds)) {
        for (const [check, results] of Object.entries(checks)) {
            const numbers = ["caught", "survived", "timeout"].map((name) => results[name] ?? 0);
            lines.push(`| ${kind} | ${check} | ${numbers.join(" | ")} |`);
        }
    }
    if (look.length > 0) {
        lines.push("", "## No check noticed these, or a check took too long", "");
        for (const { result, id, place, part } of look.slice(0, 200)) {
            lines.push(`- ${result}: change ${id} (part ${part}), ${plain(place)}`);
        }
        if (look.length > 200) lines.push(`- and ${look.length - 200} more, which are in totals.json`);
    }
    lines.push("", "## How each part ended", "");
    for (const { part, how, doing, message, results } of parts) {
        const why = [doing, message].filter(Boolean).map((text) => `, ${plain(text.slice(0, 500))}`);
        lines.push(`- Part ${part}: ${how}, with ${results} results${why.join("")}`);
    }
    for (const { name, how, doing, message } of unnamed) {
        const why = [doing, message].filter(Boolean).map((text) => `, ${plain(text.slice(0, 500))}`);
        lines.push(`- ${plain(name)} ended before it had a list of changes: ${how}${why.join("")}`);
    }
    return `${lines.join("\n")}\n`;
}
