// Critical review (ADR-0017): shows people the changes they must read themselves.
//
// node .github/critical-review/gate.mjs <command>
//   pull-request   CI, on pull_request_target: opens one review thread per critical area that a
//                  pull request changes, and fails until a reviewer named in rules.json has
//                  resolved each of them. The branch rules also require them to be resolved.
//   branch-rules   CI: the live branch rules are at least as strict as rules.json says.
//   check          CI: rules.json covers every file, CODEOWNERS every critical file, and the
//                  workflows cannot pass a required check that did not run.
//   report [base]  Local: the reading list for the current work, compared with a base branch
//                  (origin/development by default), uncommitted and new files included.
//   list           Local: every critical file in the repository, with its length.
//
// This file, its test, its README and the three workflows it works with (critical-review.yml,
// branch-rules.yml and branch-policy.yml) are identical in the three CodeAtlas repositories; only
// rules.json differs. `pull-request` runs the default branch's copy of everything here, never the
// pull request's, and reads the pull request only as data, through GitHub's API. Anything
// unexpected fails the check, so a broken gate blocks merging instead of letting a change pass.

// gate test 2

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFileSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "../..");

/** The only branch that pull requests may be merged into (ADR-0013 decision 2). */
const TARGET = "development";

/** The files that guard everything else. They are never ordinary, whatever rules.json says. */
const GUARDED = ".github/";

/** Where files that no pattern matches go, so a new component is never skipped. */
export const UNCLASSIFIED = Object.freeze({
    id: "unclassified",
    title: "Files nobody has classified yet",
    why: "No pattern in `.github/critical-review/rules.json` matches these files, so nobody has decided how carefully changes to them must be read.",
    check: [
        "Read these files as if they were critical.",
        "Add them to a critical area, or to `ordinary` if a mistake in them would be caught or harmless. If `development` already classifies them, move `main` forward: the gate uses its copy of the rules.",
    ],
});

/** GitHub lists at most this many of a pull request's files. */
const MAX_FILES = 3000;
/** The most files one thread names; the rest are counted. */
const MAX_LISTED = 60;
/** The longest file name that is shown in full, so a thread always fits in a GitHub comment. */
const MAX_NAME = 300;
/** How many files to try when GitHub refuses a comment on one of them. */
const MAX_ANCHORS = 10;

/**
 * @typedef {{ id: string, title: string, why: string, check: readonly string[],
 *     matches?: (path: string) => boolean, skipNewFiles?: boolean }} Area
 * @typedef {{ path: string, previous?: string, status: string, additions: number,
 *     deletions: number, patch?: string | null, before?: string | null,
 *     content?: string | null }} ChangedFile
 *     `before` and `content` are Git's mode, type and object id of the file in the merge base
 *     (under its previous name) and in the head commit. They are null if it was added or
 *     was removed. Only the gate in CI sets it.
 * @typedef {{ area: Area, files: ChangedFile[], fingerprint: string }} Request
 * @typedef {{ id: string, body: string, edited: boolean, resolved: boolean, resolvedBy?: string,
 *     replies: number }} Thread
 * @typedef {{ log?: string[], summary?: string,
 *     failures?: { title: string, problems: string[] }[] }} Outcome
 *     What a command found. Any problem makes it fail.
 */

// ---------------------------------------------------------------------------------------------
// Rules

/**
 * Compiles a path pattern. Its three forms mean the same in CODEOWNERS:
 * `/dir/` is a folder and everything below it, `/dir/file.ext` is one path from the root, and
 * `file.ext` is a file of that name in any folder. `*` stands for any text within one name.
 *
 * @param {string} pattern
 * @returns {(path: string) => boolean}
 */
export function compile(pattern) {
    const rooted = /^(?:\/[\w.@*()[\]-]+)+\/?$/.test(pattern);
    if ((!rooted && !/^[\w.@*-]+$/.test(pattern)) || pattern.includes("**") || /^\/?\*\/?$/.test(pattern)) {
        throw new Error(`unsupported pattern ${JSON.stringify(pattern)}`);
    }
    const body = pattern
        .replace(/^\/|\/$/g, "")
        .replace(/[.+^${}()|[\]\\]/g, "\\$&")
        .replaceAll("*", "[^/]*");
    const expression = rooted ? `^${body}${pattern.endsWith("/") ? "/.+" : ""}$` : `(?:^|/)${body}$`;
    const compiled = new RegExp(expression, "s");
    return (path) => compiled.test(path);
}

/**
 * Validates rules.json. Unknown fields are errors, so a misspelled one cannot drop a protection.
 *
 * @param {any} json
 */
export function loadRules(json) {
    const fields = (value, allowed, where) => {
        for (const key of Object.keys(value)) {
            if (!allowed.includes(key)) throw new Error(`${where}: unknown field ${JSON.stringify(key)}`);
        }
    };
    const text = (value, where) => {
        if (typeof value !== "string" || value.trim() === "") throw new Error(`${where}: text is missing`);
        return value;
    };
    const list = (value, where) => {
        if (!Array.isArray(value) || value.length === 0) throw new Error(`${where}: a non-empty list is missing`);
        return value.map((item) => text(item, where));
    };
    fields(json, ["$comment", "reviewers", "areas", "ordinary", "optionalJobs", "branchRules"], "rules.json");
    // GitHub logins do not depend on case.
    const reviewers = list(json.reviewers, "reviewers").map((login) => login.toLowerCase());
    if (!Array.isArray(json.areas) || json.areas.length === 0) throw new Error("rules.json: no areas");
    const ids = new Set([UNCLASSIFIED.id]);
    const areas = json.areas.map((area) => {
        const id = text(area.id, "area id");
        if (!/^[a-z][a-z0-9-]*$/.test(id) || ids.has(id)) throw new Error(`area id ${id} is invalid or repeated`);
        ids.add(id);
        fields(area, ["id", "title", "why", "check", "paths", "newFiles"], id);
        if (area.newFiles !== undefined && area.newFiles !== "ordinary") throw new Error(`${id}: invalid newFiles`);
        const paths = list(area.paths, `${id}: paths`);
        const matchers = paths.map(compile);
        return {
            id,
            title: text(area.title, `${id}: title`),
            why: text(area.why, `${id}: why`),
            check: list(area.check, `${id}: check`),
            paths,
            skipNewFiles: area.newFiles === "ordinary",
            matches: (path) => matchers.some((matches) => matches(path)),
        };
    });
    const ordinary = list(json.ordinary, "ordinary").map((pattern) => {
        // A folder or wildcard would make new files ordinary before anyone has looked at them.
        if (/\*|\/$/.test(pattern)) throw new Error(`ordinary: ${pattern} is not one file name; list each file`);
        return { pattern, matches: compile(pattern) };
    });
    const optionalJobs = json.optionalJobs ?? [];
    if (!Array.isArray(optionalJobs)) throw new Error("rules.json: optionalJobs must be a list");
    const branchRules = Object.entries(json.branchRules ?? {});
    if (branchRules.length === 0) throw new Error("rules.json: no branchRules");
    for (const [branch, expected] of branchRules) {
        fields(expected, ["rules", "pullRequest", "strictChecks", "checks"], branch);
        list(expected.rules, `${branch}: rules`);
        list(expected.checks, `${branch}: checks`);
        if (typeof expected.strictChecks !== "boolean") throw new Error(`${branch}: strictChecks is missing`);
        if (typeof expected.pullRequest !== "object") throw new Error(`${branch}: pullRequest is missing`);
    }
    return { reviewers, areas, ordinary, optionalJobs, branchRules };
}

/** @returns {Area[]} */
function areasOfPath(rules, path, isNew) {
    const found = rules.areas.filter((area) => area.matches(path));
    if (found.length > 0) return found.filter((area) => !(isNew && area.skipNewFiles));
    const ordinary = !path.startsWith(GUARDED) && rules.ordinary.some(({ matches }) => matches(path));
    return ordinary ? [] : [UNCLASSIFIED];
}

/**
 * The critical areas a changed file belongs to. A renamed file counts under both names, so moving
 * a critical file away does not hide the change.
 *
 * @param {ChangedFile} file
 * @returns {Area[]}
 */
export function areasOf(rules, file) {
    const names = file.previous === undefined ? [file.path] : [file.path, file.previous];
    return [...new Set(names.flatMap((name) => areasOfPath(rules, name, file.status === "added")))];
}

/**
 * Identifies exactly what a reviewer saw of an area: its files with their mode and content before
 * and after, and their differences. It changes when one of them does, and not when the pull
 * request changes elsewhere. If another pull request changed one of these files, its content
 * changes here too, so it needs a new review: the merged file is new (ADR-0017).
 *
 * @param {Area} area
 * @param {ChangedFile[]} files
 */
export function fingerprint(area, files) {
    const seen = files
        .map((f) =>
            [f.path, f.previous, f.status, f.additions, f.deletions, f.patch, f.before, f.content].map(
                (value) => value ?? null,
            ),
        )
        .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
    return createHash("sha256")
        .update(JSON.stringify([area.id, seen]))
        .digest("hex");
}

/**
 * Groups the changed files by critical area, in the order of rules.json.
 *
 * @param {ChangedFile[]} files
 * @returns {Request[]}
 */
export function requests(rules, files) {
    /** @type {Map<Area, ChangedFile[]>} */
    const groups = new Map([...rules.areas, UNCLASSIFIED].map((area) => [area, []]));
    for (const file of files) {
        for (const area of areasOf(rules, file)) groups.get(area)?.push(file);
    }
    return [...groups]
        .filter(([, changed]) => changed.length > 0)
        .map(([area, changed]) => ({ area, files: changed, fingerprint: fingerprint(area, changed) }));
}

// ---------------------------------------------------------------------------------------------
// Text

/**
 * A file name as Markdown code. Names come from the pull request, so anything that is not a visible
 * character (control and formatting characters, blanks other than a space, half characters), and
 * the backtick that would end the code, is shown as its code point, for example <U+202E>.
 *
 * @param {string} name
 */
export function code(name) {
    const blankBraille = String.fromCodePoint(0x2800);
    let shown = "";
    for (const c of name) {
        const visible = /[\p{L}\p{M}\p{N}\p{P}\p{S} ]/u.test(c) && !/\p{Default_Ignorable_Code_Point}/u.test(c);
        const next =
            visible && c !== "`" && c !== blankBraille ? c : `<U+${c.codePointAt(0)?.toString(16).toUpperCase()}>`;
        if (shown.length + next.length > MAX_NAME) return `\`${shown}…\``;
        shown += next;
    }
    return `\`${shown}\``;
}

/** @param {ChangedFile} file */
function fileLine(file) {
    const from = file.previous === undefined ? "" : ` (was ${code(file.previous)})`;
    const status = file.status === "modified" ? "" : `, ${file.status.replace(/[^a-z]/g, "")}`;
    return `- ${code(file.path)}${from}: +${file.additions} −${file.deletions}${status}`;
}

/**
 * An area's reading list, as Markdown.
 *
 * @param {{ area: Area, files: ChangedFile[] }} request
 */
export function readingList({ area, files }) {
    const total = (field) => files.reduce((sum, file) => sum + file[field], 0);
    const rest = files.length - MAX_LISTED;
    return [
        `**Why it matters:** ${area.why}`,
        "",
        "**Check:**",
        ...area.check.map((question) => `- ${question}`),
        "",
        `**Read (${files.length} ${files.length === 1 ? "file" : "files"}, +${total("additions")} −${total("deletions")}):**`,
        ...files.slice(0, MAX_LISTED).map(fileLine),
        ...(rest > 0 ? [`- and ${rest} more; see the Files changed tab`] : []),
    ].join("\n");
}

// The marker is the last line of a thread's first comment. File names are printed above it, so one
// that contains a marker cannot be read as one.
const MARKER = /\n<!-- critical-review area=[a-z][a-z0-9-]* fingerprint=[0-9a-f]{64} -->\s*$/;

/** @param {Request} request */
export function threadBody(request) {
    return [
        `### A person must review: ${request.area.title}`,
        "",
        `**Review \`${request.fingerprint.slice(0, 8)}\`.** If this is not the id you saw when you read these ` +
            "changes, they have changed since, so read them again.",
        "",
        readingList(request),
        "",
        "Once you have read these changes yourself, select **Resolve conversation**. After the last one, open the " +
            "check `critical-review` and select **Re-run jobs**. Merging is blocked until then. If these files " +
            "change again, they need a new review. An AI assistant must not resolve this for you.",
        "",
        `<!-- critical-review area=${request.area.id} fingerprint=${request.fingerprint} -->`,
    ].join("\n");
}

/**
 * Replaces the text of an outdated request that people have replied to. It has no marker, so the
 * gate never counts it as a review: if its changes come back, they get a new request.
 */
export const OUTDATED = [
    "### Out of date: nothing to review here",
    "",
    "The changes this request was about are no longer in the pull request. A newer request covers any new ones. " +
        "Finish the discussion below, then resolve this conversation.",
].join("\n");

// ---------------------------------------------------------------------------------------------
// GitHub

export const THREADS = `query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          isResolved
          resolvedBy { login }
          comments(first: 1) {
            totalCount
            nodes { fullDatabaseId body lastEditedAt author { __typename login } }
          }
        }
      }
    }
  }
}`;

/** The few GitHub API calls the gate makes. Any error or unexpected answer is thrown. */
export class GitHub {
    /**
     * @param {{ repository: string, token: string, fetch?: typeof globalThis.fetch,
     *     timeout?: number }} options `timeout` is the limit for each request, in milliseconds
     */
    constructor({ repository, token, fetch = globalThis.fetch, timeout = 30_000 }) {
        if (!/^[\w.-]+\/[\w.-]+$/.test(repository ?? "")) throw new Error("GITHUB_REPOSITORY is not set");
        if (!token) throw new Error("GITHUB_TOKEN is not set");
        [this.owner, this.name] = repository.split("/");
        this.token = token;
        this.fetch = fetch;
        this.timeout = timeout;
    }

    /** @returns {Promise<any>} */
    async send(method, path, body) {
        const response = await this.fetch(`https://api.github.com${path}`, {
            method,
            headers: {
                accept: "application/vnd.github+json",
                authorization: `Bearer ${this.token}`,
                "content-type": "application/json",
                "user-agent": "codeatlas-critical-review",
                "x-github-api-version": "2022-11-28",
            },
            body: body === undefined ? undefined : JSON.stringify(body),
            redirect: "error",
            signal: AbortSignal.timeout(this.timeout),
        });
        if (!response.ok) {
            const hint =
                response.status === 403 && method !== "GET"
                    ? ". If Dependabot started this run, it may only read: edit the pull request's title to start a run " +
                      "as yourself. Otherwise this may be a rate limit: try again later"
                    : "";
            const message = `GitHub answered ${response.status} to ${method} ${path}${hint}`;
            throw Object.assign(new Error(message), { status: response.status });
        }
        return response.status === 204 ? null : response.json();
    }

    repositoryCall(method, path, body) {
        return this.send(method, `/repos/${this.owner}/${this.name}${path}`, body);
    }

    async all(path) {
        const items = [];
        for (let page = 1; ; page += 1) {
            const batch = await this.repositoryCall("GET", `${path}?per_page=100&page=${page}`);
            if (!Array.isArray(batch)) throw new Error(`GitHub did not return a list for ${path}`);
            items.push(...batch);
            if (batch.length < 100) return items;
        }
    }

    pull(number) {
        return this.repositoryCall("GET", `/pulls/${number}`);
    }

    /**
     * A pull request's files. Its list of changes has no file modes, can lack the object id, and
     * says nothing about the content of a binary or very large file. So what each file was before
     * and is now comes from the trees of the merge base and the head commit.
     *
     * @returns {Promise<ChangedFile[]>}
     */
    async files(number, head) {
        const changes = await this.all(`/pulls/${number}/files`);
        const comparison = await this.repositoryCall("GET", `/compare/${TARGET}...${head}?per_page=1`);
        const [base, now] = [await this.tree(comparison.merge_base_commit.sha), await this.tree(head)];
        return changes.map((change) => {
            const before = change.status === "added" ? null : base.get(change.previous_filename ?? change.filename);
            const content = change.status === "removed" ? null : now.get(change.filename);
            if (before === undefined || content === undefined) {
                throw new Error("a changed file is missing from the merge base or the head commit");
            }
            return {
                path: change.filename,
                previous: change.previous_filename,
                status: change.status,
                additions: change.additions,
                deletions: change.deletions,
                patch: change.patch,
                before,
                content,
            };
        });
    }

    /** Every path of a commit, with its mode, type and object id. */
    async tree(commit) {
        const { tree } = await this.repositoryCall("GET", `/git/commits/${commit}`);
        const listed = await this.repositoryCall("GET", `/git/trees/${tree.sha}?recursive=1`);
        if (listed.truncated !== false) throw new Error("GitHub did not return the whole file tree");
        return new Map(listed.tree.map(({ path, mode, type, sha }) => [path, `${mode} ${type} ${sha}`]));
    }

    branchRules(branch) {
        return this.all(`/rules/branches/${encodeURIComponent(branch)}`);
    }

    /**
     * The gate's own threads. Anyone can write a comment that contains a marker, so only comments
     * by GitHub Actions count.
     *
     * @returns {Promise<Thread[]>}
     */
    async threads(number) {
        const threads = [];
        for (let after = null; ;) {
            const variables = { owner: this.owner, name: this.name, number, after };
            const answer = await this.send("POST", "/graphql", { query: THREADS, variables });
            const page = answer?.data?.repository?.pullRequest?.reviewThreads;
            if (answer?.errors || !Array.isArray(page?.nodes)) throw new Error("GitHub did not return the threads");
            for (const { isResolved, resolvedBy, comments } of page.nodes) {
                const first = comments.nodes[0];
                const ours = first?.author?.__typename === "Bot" && first.author.login === "github-actions";
                if (ours && MARKER.test(first.body)) {
                    threads.push({
                        id: String(first.fullDatabaseId),
                        body: first.body,
                        edited: first.lastEditedAt !== null,
                        resolved: isResolved,
                        resolvedBy: resolvedBy?.login.toLowerCase(),
                        replies: comments.totalCount - 1,
                    });
                }
            }
            if (!page.pageInfo.hasNextPage) return threads;
            after = page.pageInfo.endCursor;
        }
    }

    /**
     * Opens a thread on one of the files. GitHub does not say which files it takes a comment on,
     * so if it answers 422 ("validation failed"), the next file is tried.
     */
    async openThread(number, commit, files, body) {
        const commentable = (file) => Number(typeof file.patch === "string" && file.status !== "removed");
        const anchors = [...files].sort((a, b) => commentable(b) - commentable(a)).slice(0, MAX_ANCHORS);
        for (const [tried, { path }] of anchors.entries()) {
            const comment = { body, commit_id: commit, path, subject_type: "file" };
            try {
                return await this.repositoryCall("POST", `/pulls/${number}/comments`, comment);
            } catch (error) {
                if (error.status !== 422 || tried === anchors.length - 1) throw error;
            }
        }
    }

    /**
     * Takes back a request that no longer applies. It is deleted, so nobody learns to resolve
     * requests without reading, unless people have replied: then their discussion stays.
     *
     * @param {Thread} thread
     */
    retireThread({ id, replies }) {
        const path = `/pulls/comments/${id}`;
        return replies === 0
            ? this.repositoryCall("DELETE", path)
            : this.repositoryCall("PATCH", path, { body: OUTDATED });
    }
}

// ---------------------------------------------------------------------------------------------
// Branch rules

/**
 * Where the live rules of a branch are weaker than expected. Stricter rules and settings that
 * rules.json does not name are fine, so a new GitHub option does not block every pull request.
 *
 * @param {any} expected one entry of `branchRules` in rules.json
 * @param {any[]} live the active rules of the branch; several rulesets may each contribute some
 */
export function weakerRules(expected, live) {
    const problems = [];
    const of = (type) => live.filter((rule) => rule.type === type).map((rule) => rule.parameters ?? {});
    for (const type of expected.rules) {
        if (!live.some((rule) => rule.type === type)) problems.push(`the rule \`${type}\` is missing`);
    }
    const pulls = of("pull_request");
    if (pulls.length === 0) problems.push("pull requests are not required");
    for (const [setting, wanted] of Object.entries(expected.pullRequest)) {
        const found = pulls.map((parameters) => parameters[setting]);
        let met;
        if (Array.isArray(wanted)) {
            // A list of what is allowed: each ruleset must be met, so the intersection applies.
            const lists = found.filter((value) => Array.isArray(value));
            const allowed = lists.length === 0 ? null : lists[0].filter((v) => lists.every((l) => l.includes(v)));
            met = allowed !== null && allowed.every((value) => wanted.includes(value));
        } else if (typeof wanted === "number") {
            met = found.some((value) => typeof value === "number" && value >= wanted);
        } else {
            met = wanted === false || found.includes(true);
        }
        if (!met) {
            problems.push(`\`${setting}\` must be ${JSON.stringify(wanted)}, but is ${JSON.stringify(found)}`);
        }
    }
    const checks = of("required_status_checks");
    for (const name of expected.checks) {
        // 15368 is GitHub Actions: without it, any app could report the check.
        const requiring = checks.filter((parameters) =>
            parameters.required_status_checks?.some(
                (check) => check.context === name && check.integration_id === 15368,
            ),
        );
        if (requiring.length === 0) {
            problems.push(`the check \`${name}\` is not required from GitHub Actions`);
        } else if (expected.strictChecks && !requiring.some((c) => c.strict_required_status_checks_policy === true)) {
            // Where one ruleset requires the check and another requires up-to-date branches,
            // GitHub does not say that they combine, so one ruleset must do both.
            problems.push(`the check \`${name}\` does not need the branch to be up to date`);
        }
    }
    return problems;
}

/** @param {GitHub} github */
export async function branchRuleProblems(rules, github) {
    const problems = [];
    for (const [branch, expected] of rules.branchRules) {
        const found = weakerRules(expected, await github.branchRules(branch));
        problems.push(...found.map((problem) => `\`${branch}\`: ${problem}`));
    }
    return problems;
}

// ---------------------------------------------------------------------------------------------
// Commands

/**
 * Makes sure each critical area the pull request changes has a thread for exactly these changes.
 *
 * A thread counts only if nobody edited it, and it never changes what it stands for. Someone may
 * still have the old text open, and
 * resolving it must not approve changes that it did not show. New changes get a new thread, and
 * an unresolved thread about older ones is taken back. Resolved threads are left alone, and count
 * only if a reviewer resolved them: GitHub lets others, such as the author, resolve them too.
 *
 * @param {{ number: number, head: string, github: GitHub, rules: ReturnType<typeof loadRules> }} input
 * @returns {Promise<{ needed: Request[], waiting: Request[] }>} every request, and those that no
 *     reviewer has resolved yet
 */
export async function requestReviews({ number, head, github, rules }) {
    const pull = await github.pull(number);
    if (pull.base.ref !== TARGET) {
        throw new Error(`pull requests go into ${TARGET}, not ${code(pull.base.ref)}: change the base branch`);
    }
    if (pull.head.sha !== head) throw new Error("a newer commit was pushed; the run for that commit decides");
    const files = await github.files(number, head);
    if (files.length !== pull.changed_files || files.length >= MAX_FILES) {
        throw new Error(
            `GitHub listed ${files.length} of ${pull.changed_files} files, so a critical one could be missing; ` +
                `split the pull request into parts of fewer than ${MAX_FILES} files`,
        );
    }
    const needed = requests(rules, files);
    const threads = await github.threads(number);
    // People with write access can edit any comment, and other workflows can write as the same bot.
    // So the whole text must be the one that this gate writes for exactly these changes.
    const plain = (text) => text.replaceAll("\r\n", "\n").trim();
    const covers = (thread, request) => !thread.edited && plain(thread.body) === plain(threadBody(request));
    const waiting = [];
    // New requests first: if taking back an old one fails, nothing is left without a request.
    for (const request of needed) {
        const own = threads.filter((thread) => covers(thread, request));
        if (own.some(({ resolved, resolvedBy }) => resolved && rules.reviewers.includes(resolvedBy))) continue;
        waiting.push(request);
        if (own.every(({ resolved }) => resolved)) {
            const others = files.filter((file) => !request.files.includes(file));
            await github.openThread(number, head, [...request.files, ...others], threadBody(request));
        }
    }
    for (const thread of threads) {
        if (!thread.resolved && !needed.some((request) => covers(thread, request))) await github.retireThread(thread);
    }
    return { needed, waiting };
}

/**
 * Prints what a command found, adds it to the job summary, and fails the command on any problem.
 *
 * @param {Outcome} outcome
 */
function finish({ log = [], summary = "", failures = [] }) {
    const texts = failures
        .filter(({ problems }) => problems.length > 0)
        .map(({ title, problems }) => `### ${title}\n\n${problems.map((problem) => `- ${problem}`).join("\n")}`);
    for (const line of log) console.log(line);
    for (const text of texts) console.error(text);
    const file = process.env.GITHUB_STEP_SUMMARY;
    if (file) appendFileSync(file, `${[...texts, summary].filter((text) => text !== "").join("\n\n")}\n`);
    process.exitCode = texts.length > 0 ? 1 : 0;
}

const readRules = () => loadRules(JSON.parse(readFileSync(join(HERE, "rules.json"), "utf8")));
const connect = () =>
    new GitHub({ repository: process.env.GITHUB_REPOSITORY ?? "", token: process.env.GITHUB_TOKEN ?? "" });

const git = (...args) =>
    execFileSync("git", ["-c", "core.quotepath=off", ...args], {
        cwd: ROOT,
        encoding: "utf8",
        maxBuffer: 256 * 1024 * 1024,
    });
const names = (output) => output.split("\0").filter((name) => name !== "");

/** @returns {Promise<Outcome>} */
async function pullRequest() {
    const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH ?? "", "utf8"));
    const { number, head } = event.pull_request;
    const rules = readRules();
    const github = connect();
    const { needed, waiting } = await requestReviews({ number, head: head.sha, github, rules });
    const { failures = [] } = await branchRules(rules, github);
    const none = "No critical area changes, so no extra review is needed.";
    // Only ids and counts: a file name in the log could be read as a workflow command.
    const line = ({ area, files }) =>
        `\`${area.id}\` (${files.length} changed ${files.length === 1 ? "file" : "files"})`;
    return {
        log: needed.length === 0 ? [none] : needed.map((request) => `needs a person's review: ${line(request)}`),
        summary:
            needed.length === 0
                ? none
                : needed.map((request) => `## ${request.area.title}\n\n${readingList(request)}`).join("\n\n"),
        failures: [
            {
                title:
                    "A person must review these areas. Read the changes in each thread and resolve it, then select " +
                    "Re-run jobs. Only threads resolved by a reviewer named in rules.json count.",
                problems: waiting.map(line),
            },
            ...failures,
        ],
    };
}

/** @returns {Promise<Outcome>} */
async function branchRules(rules = readRules(), github = connect()) {
    const problems = await branchRuleProblems(rules, github);
    const title =
        "The live branch rules are weaker than rules.json. Restore them in the repository settings. " +
        "To relax a rule on purpose, change rules.json first, in its own pull request.";
    return {
        log: problems.length === 0 ? ["The live branch rules are at least as strict as rules.json."] : [],
        failures: [{ title, problems }],
    };
}

/**
 * Finds gaps in rules.json and CODEOWNERS for the given tracked files.
 *
 * @param {ReturnType<typeof loadRules>} rules
 * @param {string[]} files
 * @param {string} owners the text of CODEOWNERS
 */
export function coverageProblems(rules, files, owners) {
    const problems = [];
    for (const { id, paths } of rules.areas) {
        for (const pattern of paths) {
            if (!files.some(compile(pattern))) problems.push(`${id}: ${code(pattern)} matches no file`);
        }
    }
    for (const { pattern, matches } of rules.ordinary) {
        if (!files.some(matches)) problems.push(`ordinary: ${code(pattern)} matches no file`);
    }
    /** @type {{ matches: (path: string) => boolean, owned: boolean }[]} */
    const entries = [];
    for (const line of owners.split(/\r?\n/)) {
        const [pattern, ...who] = line
            .replace(/(^|\s)#.*$/, "")
            .trim()
            .split(/\s+/);
        if (!pattern) continue;
        try {
            // `*` is CODEOWNERS' usual default owner. rules.json has no such pattern.
            const matches = pattern === "*" ? () => true : compile(pattern);
            entries.push({ matches, owned: who.some((owner) => owner.startsWith("@")) });
        } catch {
            problems.push(`CODEOWNERS: ${code(pattern)} is not a pattern this check understands`);
        }
    }
    for (const path of files) {
        const areas = areasOfPath(rules, path, false);
        if (areas.includes(UNCLASSIFIED)) {
            problems.push(`${code(path)} is in no area and not ordinary; classify it in rules.json`);
        } else if (areas.length > 0 && !entries.findLast(({ matches }) => matches(path))?.owned) {
            problems.push(`${code(path)} is critical (${areas[0].id}) but has no owner in CODEOWNERS`);
        }
    }
    return problems;
}

/** The job `ci-ok` without its `needs`. With any other text it could pass when a job had not. */
const CI_OK = [
    "    name: ci-ok",
    "    if: always()",
    "    runs-on: ubuntu-latest",
    "    timeout-minutes: 5",
    "    steps:",
    "      - name: Every required job succeeded",
    "        env:",
    "          RESULTS: ${{ join(needs.*.result, ' ') }}",
    "        run: |",
    '          echo "Results: $RESULTS"',
    '          [ -n "$RESULTS" ] || exit 1',
    "          for result in $RESULTS; do",
    '            [ "$result" = "success" ] || exit 1',
    "          done",
].join("\n");

/**
 * The jobs of a workflow and their lines. It reads the plain layout our workflows use, and throws
 * on a line it does not understand.
 *
 * @param {string} workflow
 * @returns {Map<string, string[]>}
 */
function jobsOf(workflow) {
    const lines = workflow.split(/\r?\n/);
    const jobs = new Map();
    if (!lines.includes("jobs:")) throw new Error("it has no `jobs`");
    let current;
    for (const line of lines.slice(lines.indexOf("jobs:") + 1)) {
        if (/^[^\s#]/.test(line)) throw new Error("`jobs` must be its last section");
        const id = /^ {2}([\w-]+):\s*$/.exec(line)?.[1];
        if (id && jobs.has(id)) throw new Error(`the job ${code(id)} is there twice`);
        if (id) {
            jobs.set((current = id), []);
            continue;
        }
        if (line.trim() === "" || /^ *#/.test(line)) {
            if (current) jobs.get(current).push(line);
            continue;
        }
        // The keys of a job are plain words, indented by four spaces, and a job starts with one.
        const key = /^ {4}[a-z][a-z-]*:( |$)/.test(line);
        const first = current && jobs.get(current).every((other) => other.trim() === "" || /^ *#/.test(other));
        if (!current || line.includes("\t") || !(key || (!first && /^ {5}/.test(line)))) {
            throw new Error(`cannot read the line ${code(line)}`);
        }
        jobs.get(current).push(line);
    }
    return jobs;
}

/**
 * The name that a job reports its check under, with expressions such as `${{ matrix.os }}`. It
 * must be plain text: YAML has many ways to write the same name, and one of them could be missed.
 *
 * @param {string} id
 * @param {string[]} lines
 */
function nameOf(id, lines) {
    const named = lines.filter((line) => line.startsWith("    name:"));
    if (named.length === 0) return id;
    const name = /^ {4}name: ([\w(][\w ()./-]*(?:\$\{\{ [\w.]+ \}\}[\w ()./-]*)*)$/.exec(named[0])?.[1];
    if (named.length > 1 || !name) throw new Error(`cannot read the name of the job ${code(id)}`);
    return name.trim();
}

/**
 * Ways in which a required check could pass although its work failed or never ran:
 * - exactly one job may report each required check, because GitHub knows a check only by name;
 * - `ci-ok` must be exactly as written above, and wait for every job that is not optional;
 * - no step or job may hide its own failure with `continue-on-error`, and no workflow may
 *   change the shell of every step with `defaults`;
 * - names must be plain, so none can be written in a way that this check misreads.
 *
 * @param {Record<string, string>} workflows the text of each workflow file
 * @param {ReturnType<typeof loadRules>} rules
 */
export function workflowProblems(workflows, rules) {
    const problems = [];
    const reported = [];
    const jobs = new Map();
    for (const [file, text] of Object.entries(workflows)) {
        try {
            const found = jobsOf(text);
            for (const [id, lines] of found) {
                // An expression, such as a matrix entry, can become any text.
                const parts = nameOf(id, lines).split(/\$\{\{.*?\}\}/);
                const pattern = parts.map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join(".*");
                reported.push({ job: `${code(id)} in ${code(file)}`, reports: new RegExp(`^${pattern}$`) });
            }
            jobs.set(file, found);
        } catch (error) {
            problems.push(`${code(file)}: ${error.message}`);
        }
        const forbidden = [
            [/^[^#]*\bcontinue-on-error\b/m, "uses `continue-on-error`"],
            // With another shell, a step can succeed without running its script.
            [/^["']?defaults["']?\s*:/m, "sets `defaults` for every job"],
            [/^[^#]*\\[xuU][0-9a-fA-F]{2}/m, "writes a character as an escape, which can hide a name"],
        ];
        for (const [pattern, what] of forbidden) {
            if (pattern.test(text)) problems.push(`${code(file)}: it ${what}`);
        }
    }
    for (const name of new Set(rules.branchRules.flatMap(([, { checks }]) => checks))) {
        const by = reported.filter(({ reports }) => reports.test(name)).map(({ job }) => job);
        if (by.length !== 1) {
            problems.push(`one job must report the required check \`${name}\`, but found ${by.join(", ") || "none"}`);
        }
    }
    const ci = jobs.get("ci.yml");
    const gate = ci?.get("ci-ok");
    if (!ci || !gate) return [...problems, "ci.yml: the job `ci-ok` is missing"];
    const needs = gate.filter((line) => line.startsWith("    needs:"));
    if (gate.filter((line) => line !== "" && !needs.includes(line)).join("\n") !== CI_OK) {
        problems.push("ci.yml: `ci-ok` is not exactly as gate.mjs expects it");
    }
    const list = needs.length === 1 ? /^ {4}needs: \[(.+)\]$/.exec(needs[0])?.[1] : undefined;
    const guarded = new Set(list?.split(",").map((id) => id.trim()));
    for (const id of ci.keys()) {
        if (id !== "ci-ok" && guarded.has(id) === rules.optionalJobs.includes(id)) {
            problems.push(`ci.yml: ${code(id)} must be in the \`needs\` of \`ci-ok\`, or in optionalJobs, not both`);
        }
    }
    for (const id of rules.optionalJobs) {
        if (!ci.has(id)) problems.push(`optionalJobs: ci.yml has no job ${code(id)}`);
    }
    return problems;
}

/** @returns {Outcome} */
function check() {
    const files = names(git("ls-files", "-z"));
    const read = (path) => readFileSync(join(ROOT, ".github", path), "utf8");
    if (files.length === 0) throw new Error("git lists no files");
    const rules = readRules();
    const workflows = readdirSync(join(ROOT, ".github/workflows")).map((name) => [name, read(`workflows/${name}`)]);
    const problems = [
        ...coverageProblems(rules, files, read("CODEOWNERS")),
        ...workflowProblems(Object.fromEntries(workflows), rules),
    ];
    return {
        log:
            problems.length === 0
                ? [`rules.json and CODEOWNERS cover all ${files.length} files, and the workflows report every check.`]
                : [],
        failures: [{ title: "rules.json, CODEOWNERS or a workflow is not complete.", problems }],
    };
}

function lineCount(path) {
    const content = readFileSync(join(ROOT, path), "utf8");
    return content.split("\n").length - (content.endsWith("\n") ? 1 : 0);
}

/** @returns {Outcome} */
function report(base = "origin/development") {
    const from = git("merge-base", base, "HEAD").trim();
    /** @type {Map<string, ChangedFile>} */
    const files = new Map();
    // Renames are listed as a removed and an added file, so both names count.
    const statuses = names(git("diff", "--name-status", "--no-renames", "-z", from));
    for (let i = 0; i < statuses.length; i += 2) {
        const status = { A: "added", D: "removed" }[statuses[i]] ?? "modified";
        files.set(statuses[i + 1], { path: statuses[i + 1], status, additions: 0, deletions: 0 });
    }
    for (const line of names(git("diff", "--numstat", "--no-renames", "-z", from))) {
        const [additions, deletions, path] = line.split("\t");
        // Binary files have "-" instead of counts.
        Object.assign(files.get(path) ?? {}, {
            additions: Number(additions) || 0,
            deletions: Number(deletions) || 0,
        });
    }
    for (const path of names(git("ls-files", "--others", "--exclude-standard", "-z"))) {
        files.set(path, { path, status: "added", additions: lineCount(path), deletions: 0 });
    }
    const needed = requests(readRules(), [...files.values()]);
    const total = new Set(needed.flatMap((request) => request.files.map((file) => file.path))).size;
    return {
        log: [
            `${total} of ${files.size} changed files need a person's review (compared with ${base}).`,
            ...needed.map((request) => `\n## ${request.area.title}\n\n${readingList(request)}`),
        ],
    };
}

/** @returns {Outcome} */
function listCritical() {
    const files = names(git("ls-files", "-z"));
    const areas = readRules().areas.map((area) => ({ area, own: files.filter((path) => area.matches(path)) }));
    const critical = new Set(areas.flatMap(({ own }) => own));
    return {
        log: [
            ...areas.flatMap(({ area, own }) => [
                `\n## ${area.title} (${own.length} files)\n`,
                ...own.map((path) => `- ${code(path)}: ${lineCount(path)} lines`),
            ]),
            `\n${critical.size} of ${files.length} files are critical.`,
        ],
    };
}

const COMMANDS = {
    "pull-request": pullRequest,
    "branch-rules": () => branchRules(),
    check,
    report,
    list: listCritical,
};

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
    const [command, argument] = process.argv.slice(2);
    if (!Object.hasOwn(COMMANDS, command ?? "")) {
        console.error(`usage: gate.mjs ${Object.keys(COMMANDS).join(" | ")}`);
        process.exitCode = 2;
    } else {
        // An error that is thrown here fails the command too, with exit code 1.
        finish(await COMMANDS[command](argument));
    }
}
