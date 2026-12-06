// The list of planted mistakes ("changes"): reading it, and making one change in a file's text.

/** What the tool was given is wrong or not supported. It stops before anything is scored. */
export class Refused extends Error {}

/**
 * The tool or the computer failed, not the code that is being checked. It stops the run, and it is
 * never a score.
 */
export class HarnessError extends Error {}

/** Why `file` is not a plain path inside the repository, or undefined if it is one. */
export function pathProblem(file) {
    if (/[\\:]|\p{Cc}/u.test(file)) return "it contains a backslash, a colon or a control character";
    if (file.split("/").some((part) => part === "" || part === "." || part === "..")) {
        return "it is not a plain path inside the repository";
    }
    return undefined;
}

/**
 * Reads the list: a JSON array of objects with the texts `id`, `file`, `find` and `replace`. Other
 * fields, such as the reason for a change, are ignored. Every problem is reported at once, because
 * a sealed list cannot be repaired bit by bit.
 *
 * @param {Uint8Array} bytes the file, exactly as it was sealed
 * @param {(file: string) => string | undefined} unsupported why the tool cannot check a file
 */
export function readChanges(bytes, unsupported) {
    let list;
    try {
        list = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
    } catch (error) {
        throw new Refused(`the list is not valid JSON in UTF-8: ${error.message}`);
    }
    if (!Array.isArray(list) || list.length === 0) throw new Refused("the list must be a JSON array that is not empty");
    const problems = [];
    const ids = new Set();
    const changes = list.map((item, index) => {
        const fields = ["id", "file", "find", "replace"].map((name) => item?.[name]);
        const where = `change ${index + 1} (${JSON.stringify(item?.id)})`;
        if (!fields.every((value) => typeof value === "string" && value.isWellFormed())) {
            problems.push(`${where}: id, file, find and replace must all be valid texts`);
            return undefined;
        }
        const [id, file, find, replace] = fields;
        // The id becomes part of a file name, and Windows ignores case in those.
        if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(id)) problems.push(`${where}: the id cannot be a file name`);
        if (ids.has(id.toLowerCase())) problems.push(`${where}: the id is used twice`);
        ids.add(id.toLowerCase());
        const problem = pathProblem(file) ?? unsupported(file);
        if (problem) problems.push(`${where}: ${JSON.stringify(file)} is refused: ${problem}`);
        return { id, file, find, replace };
    });
    if (problems.length > 0) throw new Refused(`the list cannot be used:\n  ${problems.join("\n  ")}`);
    return changes;
}

/** How often `wanted` occurs in `text`, counting places that overlap, and where it occurs first. */
function occurrences(text, wanted) {
    const first = text.indexOf(wanted);
    let count = 0;
    for (let at = first; at !== -1 && wanted !== ""; at = text.indexOf(wanted, at + 1)) count++;
    return { count, first };
}

/**
 * Makes one change. Line endings are compared as LF, because Git gives the same file CRLF on some
 * computers, but every other line of the file keeps its own.
 *
 * @param {Buffer} original
 * @param {{ find: string, replace: string }} change
 * @returns {{ content: Buffer } | { invalid: string }}
 */
export function applyChange(original, { find, replace }) {
    const text = original.toString("utf8");
    if (!Buffer.from(text, "utf8").equals(original)) throw new Refused("the file to change is not valid UTF-8");
    const toLf = (value) => value.replaceAll("\r\n", "\n");
    const [plain, wanted, replacement] = [text, find, replace].map(toLf);
    const { count, first } = occurrences(plain, wanted);
    if (count !== 1) return { invalid: `the text to replace occurs ${count} times` };
    if (wanted === replacement) return { invalid: "the replacement is the same text" };

    // From a position in `plain` to the same place in `text`, where a line ending can be longer.
    const inText = (position) => {
        let at = 0;
        for (let seen = 0; seen < position; seen++) at += text.startsWith("\r\n", at) ? 2 : 1;
        return at;
    };
    const [start, end] = [inText(first), inText(first + wanted.length)];
    const crlf = /\r\n|\n/.exec(text.slice(start) + text)?.[0] === "\r\n";
    const inserted = crlf ? replacement.replaceAll("\n", "\r\n") : replacement;
    return { content: Buffer.from(text.slice(0, start) + inserted + text.slice(end), "utf8") };
}
