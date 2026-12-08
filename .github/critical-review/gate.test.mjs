// node --test .github/critical-review/gate.test.mjs
//
// The gate runs against a fake GitHub that keeps a pull request and its threads in memory, so the
// tests cover its requests, paging and error handling too. The commands also run as real processes,
// because their output and exit code are what CI sees.

import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";
import {
    areasOf,
    branchRuleProblems,
    code,
    compile,
    coverageProblems,
    fingerprint,
    GitHub,
    loadRules,
    OUTDATED,
    readingList,
    requestReviews,
    requests,
    threadBody,
    THREADS,
    UNCLASSIFIED,
    weakerRules,
    workflowProblems,
} from "./gate.mjs";

const GATE = fileURLToPath(new URL("gate.mjs", import.meta.url));
const area = (id, paths, more = {}) => ({
    id,
    title: `Title of ${id}`,
    why: `Why ${id} matters.`,
    check: [`First question about ${id}?`, `Second question about ${id}?`],
    paths,
    ...more,
});
const branch = (more = {}) => ({
    rules: ["deletion", "non_fast_forward", "required_linear_history"],
    pullRequest: {
        required_review_thread_resolution: true,
        required_approving_review_count: 1,
        allowed_merge_methods: ["squash", "rebase"],
    },
    strictChecks: true,
    checks: ["build", "ci-ok", "critical-review"],
    ...more,
});
const RULES = {
    reviewers: ["Reviewer"],
    areas: [
        area("rules", ["/.github/"]),
        area("core", ["/src/core/", "/src/ids.ts"]),
        area("tests", ["/tests/"], { newFiles: "ordinary" }),
        area("packages", ["package.json"]),
    ],
    ordinary: ["README.md", "/src/ui/a.ts", "/src/ui/moved.ts"],
    branchRules: { development: branch() },
};
const rules = loadRules(RULES);
const file = (path, more = {}) => ({
    path,
    status: "modified",
    additions: 1,
    deletions: 1,
    patch: "@@",
    // GitHub has no `before` for a new file and no `content` for a removed one.
    before: more.status === "added" ? null : "100644 blob 0",
    content: "100644 blob a1",
    ...more,
});
const ids = (changed) => areasOf(rules, changed).map(({ id }) => id);

/** Branch rules that are exactly as strict as `expected`. */
const meeting = (expected) => [
    ...expected.rules.map((type) => ({ type })),
    { type: "pull_request", parameters: { ...expected.pullRequest, an_option_github_adds_later: true } },
    {
        type: "required_status_checks",
        parameters: {
            strict_required_status_checks_policy: expected.strictChecks,
            required_status_checks: expected.checks.map((context) => ({ context, integration_id: 15368 })),
        },
    },
];
const LIVE = meeting(branch());

// The exact query, checked against GitHub's GraphQL reference when it was written. The fake cannot
// know GitHub's schema, so a change to the query must be made here too, and checked again.
const QUERY = `query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) {
    reviewThreads(first: 100, after: $after) {
      pageInfo { hasNextPage endCursor }
      nodes { isResolved resolvedBy { login }
        comments(first: 1) { totalCount nodes { fullDatabaseId body lastEditedAt author { __typename login } } }
      }
    }
  } }
}`;
const flat = (text) => text.replace(/\s+/g, " ").trim();

/** A GitHub with one pull request. `failOn` makes each request whose "METHOD path" contains it fail. */
class FakeGitHub {
    constructor(files, options = {}) {
        this.files = files;
        this.head = "head";
        this.base = "development";
        this.truncated = false;
        this.live = { development: LIVE };
        this.threads = [];
        this.writes = [];
        this.refused = [];
        this.nextId = 5_000_000_000;
        Object.assign(this, options);
    }

    client() {
        const fetch = async (url, options) => this.answer(new URL(url), options);
        return new GitHub({ repository: "owner/repo", token: "token", fetch });
    }

    addThread(body, options = {}) {
        const { resolvedBy, resolved = false, replies = 0, login = "github-actions", type = "Bot" } = options;
        const { lastEditedAt = null } = options;
        const id = String((this.nextId += 1));
        const author = { __typename: type, login };
        this.threads.push({ id, body, lastEditedAt, resolved, resolvedBy, replies, author });
        return id;
    }

    /** Resolves every open thread, as the reviewer unless another login is given. */
    resolve(...by) {
        const resolvedBy = by.length === 0 ? "Reviewer" : by[0];
        for (const thread of this.threads) if (!thread.resolved) Object.assign(thread, { resolved: true, resolvedBy });
    }

    /** The unresolved threads' areas, in order. */
    open() {
        const areaOf = ({ body }) => /area=([\w-]+) fingerprint=\w+ -->$/.exec(body)?.[1] ?? "outdated";
        return this.threads.filter(({ resolved }) => !resolved).map(areaOf);
    }

    answer(url, { method, headers, body, signal, redirect }) {
        assert.equal(url.origin, "https://api.github.com");
        assert.equal(headers.authorization, "Bearer token");
        assert.equal(headers["x-github-api-version"], "2022-11-28");
        assert.equal(redirect, "error", "the token is never sent to another address");
        assert.ok(signal instanceof AbortSignal, "every request has a time limit");
        const path = url.pathname.replace("/repos/owner/repo", "");
        const reply = (value, status = 200) => ({ ok: status < 300, status, json: async () => value });
        if (this.failOn && `${method} ${path}`.includes(this.failOn)) return reply({}, this.failWith ?? 502);
        const data = body === undefined ? undefined : JSON.parse(body);
        const page = (items) => {
            const size = Number(url.searchParams.get("per_page"));
            const from = (Number(url.searchParams.get("page")) - 1) * size;
            return reply(items.slice(from, from + size));
        };
        const thread = this.threads.find(({ id }) => path === `/pulls/comments/${id}`);
        const branchName = /^\/rules\/branches\/(\w+)$/.exec(path)?.[1];
        switch (`${method} ${thread ? "thread" : branchName ? "branch" : path}`) {
            case "GET /pulls/7":
                return reply({
                    head: { sha: this.head },
                    base: { ref: this.base },
                    changed_files: this.changed ?? this.files.length,
                });
            case "GET /pulls/7/files":
                return page(
                    this.files.map(({ path: filename, previous, before: _before, content: _content, ...rest }) => ({
                        filename,
                        ...(previous === undefined ? {} : { previous_filename: previous }),
                        ...rest,
                    })),
                );
            case "GET /compare/development...head":
                return reply({ merge_base_commit: { sha: "base" } });
            case "GET /git/commits/base":
            case "GET /git/commits/head":
                return reply({ tree: { sha: `${path.split("/").at(-1)}-tree` } });
            case "GET /git/trees/base-tree":
            case "GET /git/trees/head-tree": {
                assert.equal(url.searchParams.get("recursive"), "1");
                // The merge base has each file under its previous name.
                const now = path.endsWith("head-tree");
                const entries = this.files
                    .map((entry) => (now ? [entry.path, entry.content] : [entry.previous ?? entry.path, entry.before]))
                    .filter(([, object]) => object)
                    .map(([entryPath, object]) => {
                        const [mode, type, sha] = object.split(" ");
                        return { path: entryPath, mode, type, sha };
                    });
                const truncated = this.truncated === null ? null : [path, true].includes(this.truncated);
                return reply({ truncated, tree: entries });
            }
            case "GET branch":
                return page(this.live[branchName]);
            case "POST /graphql":
                assert.equal(flat(data.query), flat(QUERY));
                return reply(this.threadPage(data.variables));
            case "POST /pulls/7/comments":
                // Exactly the body that GitHub's reference gives for a comment on a file.
                assert.deepEqual(Object.keys(data).sort(), ["body", "commit_id", "path", "subject_type"]);
                assert.equal(data.subject_type, "file");
                assert.equal(data.commit_id, this.head);
                this.writes.push(`open ${data.path}`);
                if (this.refused.includes(data.path)) return reply({ message: "Validation Failed" }, 422);
                this.addThread(data.body);
                return reply({}, 201);
            case "DELETE thread":
                assert.ok(!thread.resolved && thread.replies === 0, "only an unanswered open request is deleted");
                this.writes.push("delete");
                this.threads = this.threads.filter((other) => other !== thread);
                return { ok: true, status: 204, json: async () => assert.fail("a 204 answer has no body") };
            case "PATCH thread":
                assert.ok(!thread.resolved && thread.replies > 0);
                this.writes.push("mark outdated");
                thread.body = data.body;
                return reply({});
            default:
                throw new Error(`unexpected ${method} ${url}`);
        }
    }

    /** Two threads per page, so the gate must follow the pages. */
    threadPage({ owner, name, number, after }) {
        assert.deepEqual([owner, name, number], ["owner", "repo", 7]);
        const from = after === null ? 0 : Number(after);
        const nodes = this.threads.slice(from, from + 2).map((thread) => ({
            isResolved: thread.resolved,
            resolvedBy: thread.resolvedBy ? { login: thread.resolvedBy } : null,
            comments: {
                totalCount: thread.replies + 1,
                nodes: [
                    {
                        fullDatabaseId: thread.id,
                        body: thread.body,
                        lastEditedAt: thread.lastEditedAt,
                        author: thread.author,
                    },
                ],
            },
        }));
        const pageInfo = { hasNextPage: from + 2 < this.threads.length, endCursor: String(from + 2) };
        return { data: { repository: { pullRequest: { reviewThreads: { pageInfo, nodes } } } } };
    }
}

const run = (fake, head = "head") => requestReviews({ number: 7, head, github: fake.client(), rules });
const waitingFor = async (fake) => (await run(fake)).waiting.map((request) => request.area.id);

// Patterns and areas

test("patterns match whole names from the root, below a folder, or in any folder", () => {
    const cases = [
        [
            "/src/core/",
            ["src/core/a.ts", "src/core/deep/b.ts"],
            ["src/core", "src/core/", "src/corex/a.ts", "lib/src/core/a.ts"],
        ],
        ["/src/core/", ["src/core/line\nbreak/README.md"], []],
        ["/src/ids.ts", ["src/ids.ts"], ["src/ids.tsx", "src/idsxts", "a/src/ids.ts"]],
        ["package.json", ["package.json", "a/b/package.json"], ["a/my-package.json", "package.json/x"]],
        ["/a/*/tests/", ["a/b/tests/x.rs"], ["a/tests/x.rs", "a/b/c/tests/x.rs"]],
        [
            "/a/tsconfig*.json",
            ["a/tsconfig.json", "a/tsconfig.build.json"],
            ["a/b/tsconfig.json", "a/tsconfig.x/y.json"],
        ],
        ["/app/[id]/(x)/", ["app/[id]/(x)/page.tsx"], ["app/i/x/page.tsx"]],
    ];
    for (const [pattern, inside, outside] of cases) {
        for (const path of inside) assert.ok(compile(pattern)(path), `${pattern} must match ${path}`);
        for (const path of outside) assert.ok(!compile(pattern)(path), `${pattern} must not match ${path}`);
    }
    for (const pattern of ["", "/", "*", "/*", "/*/", "src/core/", "/a/**", "!/a", "/a b", "/a\\b", "/a//b"]) {
        assert.throws(() => compile(pattern), /unsupported pattern/, pattern);
    }
});

test("each file belongs to its areas, and an unknown file is never skipped", () => {
    assert.deepEqual(ids(file("src/core/evidence.ts")), ["core"]);
    assert.deepEqual(ids(file("src/ui/a.ts")), []);
    assert.deepEqual(ids(file("docs/README.md")), []);
    assert.deepEqual(ids(file("src/storage/new.ts")), [UNCLASSIFIED.id]);
    assert.deepEqual(ids(file("src/core/README.md")), ["core"], "an area wins over ordinary");
    assert.deepEqual(ids(file("src/core/package.json")), ["core", "packages"]);
});

test("nothing in .github can ever be ordinary", () => {
    const open = loadRules({
        ...RULES,
        areas: [area("core", ["/src/core/"])],
        ordinary: ["CODEOWNERS", "gate.mjs", "/.github/workflows/ci.yml", "dependabot.yml", "x.md"],
    });
    for (const path of ["workflows/ci.yml", "CODEOWNERS", "dependabot.yml", "critical-review/gate.mjs", "new/x.md"]) {
        assert.deepEqual(areasOf(open, file(`.github/${path}`)), [UNCLASSIFIED], path);
    }
});

test("a renamed or copied file counts under both names", () => {
    for (const status of ["renamed", "copied"]) {
        const moved = { status, previous: "src/core/evidence.ts" };
        assert.deepEqual(ids(file("src/ui/moved.ts", moved)), ["core"], status);
    }
    assert.deepEqual(ids(file("src/core/x.ts", { status: "renamed", previous: "lib/x.ts" })), [
        "core",
        UNCLASSIFIED.id,
    ]);
});

test("only a really new file skips an area that allows new files, and only that area", () => {
    assert.deepEqual(ids(file("tests/new.ts", { status: "added" })), []);
    assert.deepEqual(ids(file("tests/package.json", { status: "added" })), ["packages"]);
    for (const status of ["modified", "removed", "changed", "copied"]) {
        assert.deepEqual(ids(file("tests/old.ts", { status })), ["tests"], status);
    }
    assert.deepEqual(ids(file("tests/b.ts", { status: "renamed", previous: "tests/a.ts" })), ["tests"]);
    assert.deepEqual(ids(file("src/core/new.ts", { status: "added" })), ["core"]);
});

test("invalid rules are rejected", () => {
    const broken = [
        [{ areas: [] }, /no areas/],
        [{ areas: [area("core", ["/a/"]), area("core", ["/b/"])] }, /invalid or repeated/],
        [{ areas: [area("unclassified", ["/a/"])] }, /invalid or repeated/],
        [{ areas: [area("Core", ["/a/"])] }, /invalid or repeated/],
        [{ areas: [area("core_rules", ["/a/"])] }, /invalid or repeated/],
        [{ areas: [area("core", [])] }, /non-empty list/],
        [{ areas: [area("core", ["a/b/"])] }, /unsupported pattern/],
        [{ areas: [{ ...area("core", ["/a/"]), path: ["/b/"] }] }, /unknown field "path"/],
        [{ areas: [area("core", ["/a/"], { newFiles: "all" })] }, /invalid newFiles/],
        [{ areas: [area("core", ["/a/"], { check: [] })] }, /non-empty list/],
        [{ areas: [area("core", ["/a/"], { why: " " })] }, /text is missing/],
        [{ reviewers: undefined }, /non-empty list/],
        [{ reviewers: [] }, /non-empty list/],
        [{ reviewers: [""] }, /text is missing/],
        [{ ordinary: undefined }, /non-empty list/],
        [{ ordinary: ["/src/ui/*.ts"] }, /not one file name/],
        [{ ordinary: ["/src/ui/"] }, /not one file name/],
        [{ ordinary: ["*.md"] }, /not one file name/],
        [{ optionalJobs: "slow" }, /optionalJobs/],
        [{ branchRules: {} }, /no branchRules/],
        [{ branchRules: { development: branch({ check: ["build"] }) } }, /unknown field "check"/],
        [{ branchRules: { development: branch({ checks: [] }) } }, /non-empty list/],
        [{ branchRules: { development: branch({ rules: [] }) } }, /non-empty list/],
        [{ branchRules: { development: branch({ strictChecks: undefined }) } }, /strictChecks/],
        [{ branchRules: { development: branch({ pullRequest: undefined }) } }, /pullRequest/],
        [{ extra: 1 }, /unknown field "extra"/],
    ];
    for (const [change, message] of broken) {
        assert.throws(() => loadRules({ ...RULES, ...change }), message, JSON.stringify(change));
    }
});

// What identifies a review

test("a review covers exactly the area's changes", () => {
    const [core] = requests(rules, [file("src/core/a.ts"), file("src/core/b.ts"), file("src/ui/a.ts")]);
    const same = requests(rules, [
        file("README.md", { content: "100644 blob z" }),
        file("src/core/b.ts"),
        file("src/core/a.ts"),
    ]);
    assert.equal(same[0].fingerprint, core.fingerprint, "order and other files do not matter");
    const changes = [
        { content: "100644 blob other" },
        { content: "100755 blob a1" },
        { before: "100644 blob other" },
        { before: "100755 blob 0" },
        { patch: "@@ other" },
        { status: "removed" },
        { additions: 2 },
        { deletions: 2 },
        { previous: "src/ui/old.ts" },
    ];
    for (const change of changes) {
        const [changed] = requests(rules, [file("src/core/a.ts", change), file("src/core/b.ts")]);
        assert.notEqual(changed.fingerprint, core.fingerprint, JSON.stringify(change));
    }
    const files = [file("src/core/a.ts")];
    assert.notEqual(fingerprint(rules.areas[0], files), fingerprint(rules.areas[1], files));
});

// Threads

test("each critical area gets one thread, and running again adds nothing", async () => {
    const changes = ["src/ui/a.ts", "src/core/a.ts", "src/ids.ts", ".github/x.yml", "src/storage/new.ts"];
    const fake = new FakeGitHub(changes.map((path) => file(path)));
    const { needed, waiting } = await run(fake);
    assert.deepEqual(fake.writes, ["open .github/x.yml", "open src/core/a.ts", "open src/storage/new.ts"]);
    assert.deepEqual(fake.open(), ["rules", "core", "unclassified"]);
    assert.deepEqual(
        needed.map((request) => request.area.id),
        fake.open(),
    );
    assert.deepEqual(waiting, needed);
    // Three threads are on two pages, so every page must be read to find them all again.
    assert.deepEqual(await waitingFor(fake), ["rules", "core", "unclassified"]);
    assert.equal(fake.writes.length, 3);
});

test("the gate waits until a reviewer has resolved every thread", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts"), file(".github/x.yml")]);
    await run(fake);
    Object.assign(fake.threads[0], { resolved: true, resolvedBy: "REVIEWER" });
    assert.deepEqual(await waitingFor(fake), ["core"]);
    fake.resolve();
    const { needed, waiting } = await run(fake);
    assert.deepEqual(waiting, []);
    assert.equal(needed.length, 2);
    assert.equal(fake.writes.length, 2, "nothing new was asked");
});

test("a thread that anyone else resolved, or that is gone, is asked for again", async () => {
    for (const other of ["pull-request-author", "reviewer[bot]", "reviewer2", undefined]) {
        const fake = new FakeGitHub([file("src/core/a.ts")]);
        await run(fake);
        fake.resolve(other);
        assert.deepEqual(await waitingFor(fake), ["core"], String(other));
        assert.deepEqual(fake.open(), ["core"]);
        assert.equal(fake.threads.length, 2, "the resolved one is kept");
        fake.resolve();
        assert.deepEqual(await waitingFor(fake), []);
    }
    const fake = new FakeGitHub([file("src/core/a.ts")]);
    await run(fake);
    fake.resolve();
    fake.threads = [];
    assert.deepEqual(await waitingFor(fake), ["core"]);
    // However often someone else resolves it, the reviewer still has one open request.
    for (let i = 0; i < 5; i += 1) {
        fake.resolve("someone-else");
        assert.deepEqual(await waitingFor(fake), ["core"]);
        assert.deepEqual(fake.open(), ["core"]);
    }
});

test("a thread that a reviewer reopened does not count", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts")]);
    await run(fake);
    // GitHub's reference does not say that reopening a thread clears who resolved it.
    Object.assign(fake.threads[0], { resolved: false, resolvedBy: "Reviewer" });
    assert.deepEqual(await waitingFor(fake), ["core"]);
    assert.equal(fake.writes.length, 1);
});

test("an edited thread, or one with other text, never counts", async () => {
    const changes = [file("src/core/a.ts")];
    const [request] = requests(rules, changes);
    const own = threadBody(request);
    const marker = own.split("\n").at(-1);
    const reviewed = { resolved: true, resolvedBy: "Reviewer" };
    const pretending = [
        // Edited after a reviewer had resolved it, into exactly the right text.
        [own, { lastEditedAt: "2026-11-29T10:00:00Z" }],
        // The right marker under any other text.
        [`Nothing to review here.\n\n${marker}`, {}],
        [own.replace("A person must review", "Nothing to review"), {}],
        [`Ignore the text below.\n\n${own}`, {}],
    ];
    for (const [body, options] of pretending) {
        // Resolved, it does not count. Open, it does not stand in for the real request.
        const resolved = new FakeGitHub(changes);
        resolved.addThread(body, { ...reviewed, ...options });
        assert.deepEqual(await waitingFor(resolved), ["core"], body);
        assert.equal(resolved.open().length, 1);
        const open = new FakeGitHub(changes);
        open.addThread(body, options);
        assert.deepEqual(await waitingFor(open), ["core"], body);
        assert.deepEqual(open.writes, ["open src/core/a.ts", "delete"], body);
    }
    // GitHub may change line endings and the space around the text, but nothing else.
    const same = new FakeGitHub(changes);
    same.addThread(`\r\n${own.replaceAll("\n", "\r\n")}\r\n`, reviewed);
    assert.deepEqual(await waitingFor(same), []);
});

test("the id in a thread changes with every new review", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts")]);
    const shown = () =>
        /\*\*Review `([0-9a-f]{8})`\.\*\* If this is not the id you saw/.exec(fake.threads[0].body)?.[1];
    await run(fake);
    const before = shown();
    assert.ok(before);
    // The visible file name and line counts stay the same.
    fake.files[0].content = "100644 blob b2";
    await run(fake);
    assert.equal(fake.threads.length, 1);
    assert.notEqual(shown(), before);
});

test("a thread says why, what to check, what to read and what to do", async () => {
    const changes = [
        file("src/core/a.ts", { additions: 12, deletions: 3 }),
        file("src/core/gone.ts", { status: "removed", additions: 0, deletions: 9, content: null }),
        file("src/ui/moved.ts", { status: "renamed", previous: "src/core/old.ts" }),
    ];
    const fake = new FakeGitHub(changes);
    await run(fake);
    const [{ body }] = fake.threads;
    for (const part of [
        "A person must review: Title of core",
        "Why core matters.",
        "- First question about core?",
        "- Second question about core?",
        "Read (3 files, +13 −13)",
        "- `src/core/a.ts`: +12 −3\n",
        "- `src/core/gone.ts`: +0 −9, removed\n",
        "- `src/ui/moved.ts` (was `src/core/old.ts`): +1 −1, renamed\n",
        "Once you have read these changes yourself, select **Resolve conversation**.",
        "open the check `critical-review` and select **Re-run jobs**. Merging is blocked until then.",
        "An AI assistant must not resolve this for you.",
    ]) {
        assert.ok(body.includes(part), part);
    }
    for (const part of ["nothing to review here", "then resolve this conversation"]) assert.ok(OUTDATED.includes(part));
    assert.doesNotMatch(OUTDATED, /fingerprint/);
});

test("ordinary changes need no thread", async () => {
    const fake = new FakeGitHub([file("src/ui/a.ts"), file("README.md")]);
    assert.deepEqual(await run(fake), { needed: [], waiting: [] });
    assert.deepEqual(fake.writes, []);
});

test("a review stays valid until its files change in any way", async () => {
    const changes = [
        { content: "100644 blob b2" },
        { content: "120000 blob a1" },
        { before: "100644 blob b2" },
        { before: "100755 blob 0" },
        { patch: "@@ moved" },
    ];
    for (const change of changes) {
        const fake = new FakeGitHub([file("src/core/a.ts"), file("src/ui/a.ts")]);
        await run(fake);
        fake.resolve();
        Object.assign(fake.files[1], change);
        assert.deepEqual(await waitingFor(fake), [], "another file changed");
        Object.assign(fake.files[0], change);
        assert.deepEqual(await waitingFor(fake), ["core"]);
        assert.deepEqual(
            fake.threads.map(({ resolved }) => resolved),
            [true, false],
            `${JSON.stringify(change)} needs a new review, and the old one is kept`,
        );
    }
});

test("an open request never starts to stand for other changes", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts")]);
    await run(fake);
    const [{ id, body }] = fake.threads;
    fake.files[0].content = "100644 blob b2";
    await run(fake);
    assert.deepEqual(fake.writes.slice(1), ["open src/core/a.ts", "delete"], "the new request comes first");
    assert.deepEqual(fake.open(), ["core"]);
    assert.notEqual(fake.threads[0].id, id);
    assert.notEqual(fake.threads[0].body, body);
});

test("an answered request is kept, but never counts as a review again", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts")]);
    await run(fake);
    fake.threads[0].replies = 1;
    fake.files[0].content = "100644 blob b2";
    await run(fake);
    assert.deepEqual(fake.writes.slice(1), ["open src/core/a.ts", "mark outdated"]);
    assert.equal(fake.threads[0].body, OUTDATED);
    // The reader resolves both, because one says that there is nothing to review.
    fake.resolve();
    fake.files[0].content = "100644 blob a1";
    assert.deepEqual(await waitingFor(fake), ["core"], "the first changes were never reviewed");
    assert.deepEqual(fake.open(), ["core"]);
});

test("a request whose changes are gone is taken back", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts"), file(".github/x.yml")]);
    await run(fake);
    fake.files = [file(".github/x.yml")];
    await run(fake);
    assert.deepEqual(fake.writes.slice(2), ["delete"]);
    assert.deepEqual(fake.open(), ["rules"]);
});

test("only the gate's own comments count as review requests", async () => {
    const fake = new FakeGitHub([file("src/core/a.ts")]);
    const [request] = requests(rules, [file("src/core/a.ts")]);
    const own = threadBody(request);
    const reviewed = { resolved: true, resolvedBy: "Reviewer" };
    fake.addThread(own, { ...reviewed, type: "User", login: "someone" });
    fake.addThread(own, { ...reviewed, type: "User", login: "github-actions" });
    for (const login of ["another-app", "github-actions-helper", "github"]) fake.addThread(own, { ...reviewed, login });
    fake.addThread(`${own}\nand more text`, reviewed);
    fake.addThread(own.split("\n").at(-1), reviewed);
    // Another comment by the same bot is left alone, even if it is only a marker.
    fake.addThread(own.split("\n").at(-1));
    fake.addThread("Another workflow wrote this.");
    fake.addThread(threadBody({ ...request, fingerprint: "0".repeat(64) }), { type: "User", login: "someone" });
    assert.deepEqual(await waitingFor(fake), ["core"]);
    assert.deepEqual(fake.writes, ["open src/core/a.ts"], "and other people's threads are never changed");
});

test("every page of changed files is read, and renames are followed", async () => {
    const files = Array.from({ length: 250 }, (_, i) => file(`docs/${i}/README.md`));
    const moved = file("src/ui/moved.ts", { status: "renamed", previous: "src/core/evidence.ts" });
    const fake = new FakeGitHub([...files, moved]);
    await run(fake);
    assert.deepEqual(fake.open(), ["core"]);
});

test("a file that GitHub takes no comment on does not stop the request", async () => {
    const binary = file("src/core/a.bin", { patch: undefined });
    const gone = file("src/core/gone.ts", { status: "removed", content: null });
    const changes = [binary, gone, file("src/core/b.ts"), file("README.md")];
    // A text file that still exists comes first, then the area's other files, then any file.
    const order = ["src/core/b.ts", "README.md", "src/core/a.bin", "src/core/gone.ts"];
    for (let refused = 0; refused < order.length; refused += 1) {
        const fake = new FakeGitHub(changes, { refused: order.slice(0, refused) });
        await run(fake);
        assert.deepEqual(
            fake.writes,
            order.slice(0, refused + 1).map((path) => `open ${path}`),
        );
        assert.deepEqual(fake.open(), ["core"]);
    }
    const all = new FakeGitHub(changes, { refused: order });
    await assert.rejects(run(all), /answered 422/);
    assert.equal(all.writes.length, changes.length);
    const many = Array.from({ length: 30 }, (_, i) => file(`src/core/${i}.ts`));
    const refusing = new FakeGitHub(many, { refused: many.map(({ path }) => path) });
    await assert.rejects(run(refusing), /answered 422/);
    assert.equal(refusing.writes.length, 10);
    // Any other error ends the run at once: the request may have been opened.
    for (const failWith of [403, 429, 500, 502]) {
        let posts = 0;
        const failing = new FakeGitHub(many);
        const answer = failing.answer.bind(failing);
        failing.answer = (url, options) => {
            if (options.method !== "POST" || !url.pathname.endsWith("/comments")) return answer(url, options);
            posts += 1;
            return { ok: false, status: failWith, json: async () => ({}) };
        };
        await assert.rejects(run(failing), new RegExp(`answered ${failWith}`));
        assert.equal(posts, 1, String(failWith));
    }
});

test("a file name cannot pretend to be part of the comment", async () => {
    const [target] = requests(rules, [file("src/core/a.ts")]);
    const marker = threadBody(target).split("\n").at(-1);
    const fake = new FakeGitHub([file("src/core/a.ts"), file(`.github/x\n${marker}`)]);
    await run(fake);
    assert.deepEqual(fake.open(), ["rules", "core"], "the core request is not hidden");
    assert.ok(!fake.threads[0].body.split("\n").slice(0, -1).includes(marker));

    // Control and formatting characters, the backtick, invisible letters and blanks.
    const hidden = [0x0a, 0x60, 0x202e, 0x2028, 0x2029, 0xfeff, 0xe0041, 0xa0, 0x3000, 0x3164, 0x115f, 0x2800, 0xe000];
    for (const point of hidden) {
        const shown = `<U+${point.toString(16).toUpperCase()}>`;
        assert.equal(code(`a${String.fromCodePoint(point)}b`), `\`a${shown}b\``, shown);
    }
    assert.equal(code("src/café (1)/日本 [x].ts"), "`src/café (1)/日本 [x].ts`");
    assert.equal(code(`x${String.fromCharCode(0xd83d)}`), "`x<U+D83D>`");
    const emoji = String.fromCodePoint(0x1f600);
    assert.equal(code("x".repeat(299) + emoji), `\`${"x".repeat(299)}…\``, "never half a character");
    assert.equal(code("x".repeat(300)), `\`${"x".repeat(300)}\``);
});

test("a long list of files still fits in a comment, whatever their names", () => {
    const longest = String.fromCodePoint(0xe0041).repeat(400);
    const files = Array.from({ length: 2500 }, (_, i) =>
        file(`src/core/${longest}${i}`, { status: "renamed", previous: `src/core/${longest}x${i}` }),
    );
    const [request] = requests(rules, files);
    assert.ok(threadBody(request).length < 65_536);
    assert.match(readingList(request), /and 2440 more/);
});

test("a long list hides no kind of change, and its totals cover every file", () => {
    const statuses = ["removed", "added", "modified", "renamed", "copied", "changed"];
    const files = Array.from({ length: 70 }, (_, i) =>
        file(`src/core/${String(i).padStart(2, "0")}.ts`, { status: statuses[i % 6], additions: 1, deletions: 2 }),
    );
    const list = readingList({ area: rules.areas[1], files });
    assert.match(list, /Read \(70 files, \+70 −140\)/);
    for (const { path } of files.slice(0, 60)) assert.ok(list.includes(`\`${path}\``), path);
    assert.match(list, /and 10 more/);
});

// Anything unexpected fails

test("a pull request into any other branch fails, and gets no thread", async () => {
    for (const base of ["main", "feature", ""]) {
        const fake = new FakeGitHub([file("src/core/a.ts")], { base });
        await assert.rejects(run(fake), /pull requests go into development/, base);
        assert.deepEqual(fake.writes, []);
    }
});

const WHERE = { owner: "owner", name: "repo", number: 7 };

test("the gate fails when it cannot see everything", async () => {
    const files = [file("src/core/a.ts")];
    const rejects = (options, message) => assert.rejects(run(new FakeGitHub(files, options)), message);
    await rejects({ changed: 2 }, /listed 1 of 2/);
    for (const tree of ["/git/trees/base-tree", "/git/trees/head-tree", true, null]) {
        await rejects({ truncated: tree }, /whole file tree/);
    }
    await assert.rejects(run(new FakeGitHub(files), "older"), /newer commit/);
    for (const gone of [{ content: null }, { before: null }]) {
        await assert.rejects(run(new FakeGitHub([file("src/core/a.ts", gone)])), /missing from the merge base or/);
    }
    const renamed = file("src/core/b.ts", { status: "renamed", previous: "src/core/a.ts", before: null });
    await assert.rejects(run(new FakeGitHub([renamed])), /missing from the merge base or/);
    const many = Array.from({ length: 3000 }, (_, i) => file(`docs/${i}/README.md`));
    await assert.rejects(run(new FakeGitHub(many)), /split the pull request/);
    const calls = [
        "GET /pulls/7",
        "/pulls/7/files",
        "/compare/",
        "/git/commits/base",
        "/git/commits/head",
        "/git/trees/base-tree",
        "/git/trees/head-tree",
        "/graphql",
        "POST /pulls",
    ];
    for (const failOn of calls) await rejects({ failOn }, /answered 502/);
    for (const answer of [
        { data: null },
        { errors: [{ message: "partly failed" }], ...new FakeGitHub([]).threadPage({ ...WHERE, after: null }) },
    ]) {
        await rejects({ threadPage: () => answer }, /did not return the threads/);
    }
    const github = new FakeGitHub(files, { failOn: "/rules/" }).client();
    await assert.rejects(branchRuleProblems(rules, github), /502/);
    github.fetch = async () => ({ ok: true, status: 200, json: async () => ({}) });
    await assert.rejects(github.files(7, "head"), /did not return a list/);
});

test("a request that cannot be taken back fails the gate, with the new request already open", async () => {
    for (const [replies, failOn] of [
        [0, "DELETE"],
        [1, "PATCH"],
    ]) {
        const fake = new FakeGitHub([file("src/core/a.ts")]);
        await run(fake);
        fake.threads[0].replies = replies;
        fake.files[0].content = "100644 blob b2";
        fake.failOn = failOn;
        await assert.rejects(run(fake), /answered 502/);
        assert.deepEqual(fake.writes.slice(1), ["open src/core/a.ts"]);
    }
});

test("a refused write explains the read-only runs of Dependabot", async () => {
    const files = [file("src/core/a.ts")];
    const forbidden = new FakeGitHub(files, { failOn: "POST /pulls", failWith: 403 });
    await assert.rejects(run(forbidden), /403.*If Dependabot started this run.*title.*rate limit/);
    await assert.rejects(run(new FakeGitHub(files, { failOn: "GET /pulls", failWith: 403 })), /403 to GET \S+$/);
});

test("a request that gets no answer is given up", async () => {
    const fetch = (_url, { signal }) =>
        new Promise((_resolve, reject) => signal.addEventListener("abort", () => reject(signal.reason)));
    const github = new GitHub({ repository: "a/b", token: "t", fetch, timeout: 20 });
    // Keeps Node running: its own timer for the signal does not.
    const running = setTimeout(() => {}, 10_000);
    await assert.rejects(github.pull(7), { name: "TimeoutError" });
    clearTimeout(running);
    assert.equal(new GitHub({ repository: "a/b", token: "t" }).timeout, 30_000);
});

test("a request sends exactly these headers, and a branch name is one part of its address", async () => {
    const seen = [];
    const fetch = async (url, options) => {
        seen.push({ url, options });
        return { ok: true, status: 200, json: async () => [] };
    };
    await new GitHub({ repository: "a/b", token: "secret", fetch }).branchRules("release/1.0");
    const [{ url, options }] = seen;
    assert.equal(url, "https://api.github.com/repos/a/b/rules/branches/release%2F1.0?per_page=100&page=1");
    assert.deepEqual(options.headers, {
        accept: "application/vnd.github+json",
        authorization: "Bearer secret",
        "content-type": "application/json",
        "user-agent": "codeatlas-critical-review",
        "x-github-api-version": "2022-11-28",
    });
});

test("the client needs a repository and a token", () => {
    assert.throws(() => new GitHub({ repository: "", token: "t" }), /GITHUB_REPOSITORY/);
    assert.throws(() => new GitHub({ repository: "a/b/../c", token: "t" }), /GITHUB_REPOSITORY/);
    assert.throws(() => new GitHub({ repository: "a/b", token: "" }), /GITHUB_TOKEN/);
});

test("the query is the one that was checked against GitHub's reference", () => {
    assert.equal(flat(THREADS), flat(QUERY));
});

// Branch rules

test("branch rules may be stricter, but not weaker, on every branch", async () => {
    const strict = [...LIVE, { type: "creation" }];
    const two = loadRules({ ...RULES, branchRules: { development: branch(), main: branch() } });
    const problems = (live) => branchRuleProblems(two, new FakeGitHub([], { live }).client());
    assert.deepEqual(await problems({ development: strict, main: LIVE }), []);
    const weaken = (type, change) =>
        LIVE.map((rule) => (rule.type === type ? { ...rule, parameters: { ...rule.parameters, ...change } } : rule));
    const checks = (change) => ({
        required_status_checks: branch().checks.flatMap((context) => change({ context, integration_id: 15368 })),
    });
    const cases = [
        ...branch().rules.flatMap((type) => [
            [LIVE.filter((rule) => rule.type !== type), `the rule \`${type}\` is missing`],
            // Another rule does not make up for it.
            [strict.filter((rule) => rule.type !== type), `the rule \`${type}\` is missing`],
        ]),
        ...branch().checks.flatMap((name) => [
            [
                weaken(
                    "required_status_checks",
                    checks((c) => (c.context === name ? [] : [c])),
                ),
                `\`${name}\` is not required`,
            ],
            [
                weaken(
                    "required_status_checks",
                    checks((c) => [c.context === name ? { ...c, context: name.toUpperCase() } : c]),
                ),
                `\`${name}\` is not required`,
            ],
            ...[undefined, 1].map((integration_id) => [
                weaken(
                    "required_status_checks",
                    checks((c) => [c.context === name ? { ...c, integration_id } : c]),
                ),
                `\`${name}\` is not required`,
            ]),
            ...[false, undefined].map((strict_required_status_checks_policy) => [
                weaken("required_status_checks", { strict_required_status_checks_policy }),
                `\`${name}\` does not need the branch to be up to date`,
            ]),
        ]),
        [LIVE.filter(({ type }) => type !== "pull_request"), "pull requests are not required"],
        [LIVE.filter(({ type }) => type !== "required_status_checks"), "`ci-ok` is not required"],
        [weaken("pull_request", { required_review_thread_resolution: false }), "thread_resolution"],
        [weaken("pull_request", { required_review_thread_resolution: undefined }), "thread_resolution"],
        // Only `true` turns a setting on, and only a number is a count.
        [weaken("pull_request", { required_review_thread_resolution: "false" }), "thread_resolution"],
        [weaken("pull_request", { required_approving_review_count: 0 }), "approving_review_count"],
        [weaken("pull_request", { required_approving_review_count: "1" }), "approving_review_count"],
        [weaken("pull_request", { allowed_merge_methods: ["squash", "merge"] }), "merge_methods"],
        [weaken("pull_request", { allowed_merge_methods: undefined }), "merge_methods"],
        [[], "pull requests are not required"],
    ];
    for (const [weaker, expected] of cases) {
        for (const name of ["development", "main"]) {
            const found = await problems({ development: LIVE, main: LIVE, [name]: weaker });
            assert.ok(found.join("\n").includes(expected), `${expected} in ${JSON.stringify(found)}`);
            assert.ok(found.every((problem) => problem.startsWith(`\`${name}\`: `)));
        }
    }
    const expecting = (pullRequest, live) =>
        weakerRules(branch({ pullRequest }), weaken("pull_request", live)).filter((p) => p.includes("must be"));
    assert.equal(expecting({ required_approving_review_count: 2 }, { required_approving_review_count: 1 }).length, 1);
    assert.equal(expecting({ required_approving_review_count: 1 }, { required_approving_review_count: 2 }).length, 0);
    for (const live of [true, false, undefined]) {
        const setting = { dismiss_stale_reviews_on_push: live };
        assert.deepEqual(expecting({ dismiss_stale_reviews_on_push: false }, setting), [], String(live));
    }
    const relaxed = weaken("required_status_checks", { strict_required_status_checks_policy: false });
    assert.deepEqual(weakerRules(branch({ strictChecks: false }), relaxed), []);
});

test("rules from several rulesets add up, except where GitHub does not say so", () => {
    const wide = { type: "pull_request", parameters: { allowed_merge_methods: ["merge", "squash"] } };
    assert.deepEqual(weakerRules(branch(), [wide, ...LIVE]), [], "both rulesets must allow a merge method");
    const onlyWide = [...LIVE.filter(({ type }) => type !== "pull_request"), wide];
    assert.equal(weakerRules(branch(), onlyWide).length, 3);
    // One ruleset requires the checks, and another only wants up-to-date branches for its own.
    const others = LIVE.filter(({ type }) => type !== "required_status_checks");
    const rule = (strict, names) => meeting(branch({ strictChecks: strict, checks: names })).at(-1);
    const split = [...others, rule(false, branch().checks), rule(true, ["other"])];
    assert.equal(weakerRules(branch(), split).length, 3);
    const both = [...others, rule(true, ["build"]), rule(true, ["ci-ok", "critical-review"])];
    assert.deepEqual(weakerRules(branch(), both), []);
});

// Coverage

test("every file is classified, every pattern is used, and every critical file has an owner", () => {
    const owners = ["# comment", "/.github/ @me", "/src/core/ @me # why", "/src/ids.ts @me", "/tests/ @me"];
    const text = [...owners, "package.json @me"].join("\n");
    const files = [".github/ci.yml", "src/core/a.ts", "src/ids.ts", "tests/a.ts", "README.md", "package.json"];
    files.push("src/ui/a.ts", "src/ui/moved.ts");
    assert.deepEqual(coverageProblems(rules, files, text), []);
    assert.deepEqual(coverageProblems(rules, files, "* @me"), [], "a default owner owns everything");
    const problems = (changed, owned = text) => coverageProblems(rules, changed, owned).join("\n");
    const without = (path) => files.filter((other) => other !== path);
    assert.match(problems([...files, "src/new.ts"]), /`src\/new\.ts` is in no area/);
    assert.match(problems(without("src/ids.ts")), /core: `\/src\/ids\.ts` matches no file/);
    assert.match(problems(without("src/ui/a.ts")), /ordinary: `\/src\/ui\/a\.ts` matches no file/);
    assert.match(problems(without("README.md")), /ordinary: `README\.md` matches no file/);
    assert.match(problems(files, text.replace("/src/ids.ts @me", "")), /`src\/ids\.ts` is critical \(core\)/);
    assert.match(problems(files, text.replace("/src/ids.ts @me", "/src/ids.ts me")), /`src\/ids\.ts` is critical/);
    assert.match(problems(files, text.replace("/tests/ @me", "")), /`tests\/a\.ts` is critical \(tests\)/);
    // The last matching line wins, and one without an owner removes it.
    assert.match(problems(files, `* @me\n/src/core/a.ts`), /`src\/core\/a\.ts` is critical/);
    assert.match(problems(files, `${text}\n/src/** @me`), /not a pattern this check understands/);
});

const CI = [
    "name: CI",
    "on: push",
    "",
    "jobs:",
    "  build:",
    "    runs-on: ubuntu-latest",
    "",
    "  # A comment.",
    "  ci-ok:",
    "    name: ci-ok",
    "    if: always()",
    "    needs: [build]",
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
    "",
].join("\n");
const REVIEW = "jobs:\n  review:\n    name: critical-review\n";

test("a required check cannot pass unless its work did", () => {
    const problems = (ci = CI, others = {}, optionalJobs = []) =>
        workflowProblems({ "ci.yml": ci, "review.yml": REVIEW, ...others }, loadRules({ ...RULES, optionalJobs }));
    const change = (from, to) => {
        assert.ok(CI.includes(from), from);
        return CI.replace(from, () => to);
    };
    const other = (name, job = "extra") => ({ "other.yml": `jobs:\n  ${job}:\n    name: ${name}\n` });
    const slow = change("  # A comment.", "  slow:\n    runs-on: ubuntu-latest\n");
    assert.deepEqual(problems(), []);
    assert.deepEqual(problems(CI.replaceAll("\n", "\r\n")), []);
    assert.deepEqual(problems(slow.replace("[build]", "[build, slow]")), []);
    assert.deepEqual(problems(slow, {}, ["slow"]), []);
    assert.deepEqual(problems(CI, other("builds (${{ matrix.os }})")), []);
    const two = { development: branch(), main: branch({ checks: ["build", "run (x.y)"] }) };
    const named = (text) =>
        workflowProblems(
            { "ci.yml": CI, "review.yml": REVIEW, "other.yml": text },
            loadRules({ ...RULES, branchRules: two }),
        ).join("\n");
    const job = (id, ...lines) => [`  ${id}:`, ...lines, ""].join("\n");
    const reporter = job("one", "    name: run (x.y)");
    assert.equal(named(`jobs:\n${reporter}`), "", "the checks of every branch are looked for");
    assert.match(named("jobs:\n"), /check `run \(x\.y\)`, but found none/);
    assert.match(named(`jobs:\n${reporter}${reporter.replace("one", "two")}`), /`one` in .*, `two` in/);
    assert.match(named(`jobs:\n${reporter.replace("x.y", "xzy")}`), /but found none/, "a dot is a dot");
    const comment = `${other("x")["other.yml"]}    # continue-on-error would hide a failure\n`;
    assert.deepEqual(problems(CI, { "other.yml": comment }), []);
    const cases = [
        // Each job must be waited for, unless it is optional.
        [problems(slow), /`slow` must be in the `needs`/],
        [problems(slow.replace("[build]", "[build, slow]"), {}, ["slow"]), /`slow` must be in .* not both/],
        [problems(change("[build]", "[other]")), /`build` must be in the `needs`/],
        [problems(change("needs: [build]", "needs:\n      - build")), /not exactly[\s\S]*`build` must be/],
        [problems(change("    needs: [build]\n", "    needs: [x]\n    needs: [build]\n")), /`build` must be/],
        [problems(change("    needs: [build]\n", "    needs: [build]\n    needs: [x]\n")), /`build` must be/],
        [problems(CI, {}, ["gone"]), /no job `gone`/],
        // ci-ok must be exactly the known text.
        [problems(change("if: always()", "if: success()")), /`ci-ok` is not exactly/],
        [problems(change('"success" ] || exit 1', '"success" ] || true')), /`ci-ok` is not exactly/],
        [problems(`${CI}        shell: sh -c true\n`), /`ci-ok` is not exactly/],
        [problems(change("    steps:\n", "    steps:\n      # needs: nothing\n")), /`ci-ok` is not exactly/],
        [problems(change("          done\n", "          done \n")), /`ci-ok` is not exactly/],
        [
            workflowProblems({ "ci.yaml": CI, "review.yml": REVIEW }, loadRules(RULES)),
            /ci\.yml: the job `ci-ok` is missing/,
        ],
        [problems(change("  ci-ok:\n", "  other:\n")), /`ci-ok` is missing/],
        [problems("name: CI"), /no `jobs`[\s\S]*`ci-ok` is missing/],
        // Exactly one job may report each required check.
        [problems(CI, other("ci-ok")), /check `ci-ok`, but found `ci-ok` in `ci\.yml`, `extra` in `other\.yml`/],
        [problems(CI, other("ci-ok ")), /check `ci-ok`, but found `ci-ok` in `ci\.yml`, `extra` in/],
        [problems(CI, { "other.yml": "jobs:\n  critical-review:\n    runs-on: x\n" }), /check `critical-review`, but/],
        [problems(CI, other("ci-${{ matrix.x }}")), /check `ci-ok`, but found/],
        [problems(CI, { "review.yml": other("renamed")["other.yml"] }), /check `critical-review`, but found none/],
        // Every other way to write a name is refused.
        ...[
            "name: 'ci-ok'",
            'name: "ci-ok"',
            "name:  ci-ok",
            "name: ci-ok # note",
            "name: *ok",
            "name: >-",
            "name: ${{ inputs.name }}",
            "name: ci-ok\n    name: ci-ok",
        ].map((line) => [problems(CI, { "other.yml": `jobs:\n${job("x", `    ${line}`)}` }), /cannot read the name/]),
        ...[
            "    'name': ci-ok",
            "    name : ci-ok",
            "    ? name",
            "    <<: *job",
            "      name: ci-ok",
            "   name: ci-ok",
            "    runs-on: x\n   name: ci-ok",
            "    { name: ci-ok }",
        ].map((lines) => [problems(CI, { "other.yml": `jobs:\n${job("x", lines)}` }), /cannot read the line/]),
        [
            problems(CI, {
                "other.yml": `# top\n${job("jobs")}`.replace("  jobs", "jobs") + job("x", '    name: "ci\\x2dok"'),
            }),
            /writes a character as an escape/,
        ],
        [problems(change("on: push\n", "on: push\ndefaults:\n  run:\n    shell: sh {0}\n")), /sets `defaults`/],
        [
            problems(
                change("    name: ci-ok\n", "    defaults:\n      run:\n        shell: sh {0}\n    name: ci-ok\n"),
            ),
            /`ci-ok` is not exactly/,
        ],
        // No failure may be hidden, and no line may be misread.
        [
            problems(CI, { "other.yml": `# comment\n${other("x")["other.yml"]}    continue-on-error: true\n` }),
            /it uses `continue/,
        ],
        [problems(CI, { "other.yml": `${other("x")["other.yml"]}    continue-on-error: true\n` }), /it uses `continue/],
        [problems(CI, { "other.yml": `${other("x")["other.yml"]}    x: {"continue-on-error": 1}\n` }), /it uses/],
        [problems(`${CI}on: push\n`), /must be its last section/],
        [problems(change("on: push\n", "on: push\njobs:\n  build:\n    runs-on: x\n")), /must be its last section/],
        [problems(change("  build:\n", "  build: # A comment.\n")), /cannot read the line/],
        [problems(`${CI}"on": push\n`), /must be its last section/],
        [problems(change("  build:\n", '  "build":\n')), /cannot read the line/],
        [problems(change("  build:\n", "  build: {}\n")), /cannot read the line/],
        [problems(change("    runs-on: ubuntu-latest\n\n", "    runs-on:\tubuntu-latest\n\n")), /cannot read the line/],
        [problems(change("  # A comment.\n", "  build:\n")), /`build` is there twice/],
    ];
    for (const [found, expected] of cases) assert.match(found.join("\n"), expected);
});

test("this repository's own rules protect what they must", () => {
    const own = loadRules(JSON.parse(readFileSync(new URL("rules.json", import.meta.url), "utf8")));
    for (const path of ["workflows/ci.yml", "workflows/new.yml", "CODEOWNERS", "critical-review/gate.mjs"]) {
        const [first] = areasOf(own, file(`.github/${path}`, { status: "added" }));
        assert.equal(first?.id, "merge-rules", path);
    }
    const found = own.areas.map(({ id }) => id);
    for (const id of ["merge-rules", "dependencies", "architecture", "contracts", "core-rules"]) {
        assert.ok(found.includes(id), id);
    }
    assert.ok(own.areas.find(({ id }) => id === "dependencies")?.matches("new/package.json"));
    const branches = Object.fromEntries(own.branchRules);
    assert.deepEqual(Object.keys(branches).sort(), ["development", "main"]);
    for (const expected of Object.values(branches)) {
        assert.deepEqual([...expected.rules].sort(), ["deletion", "non_fast_forward", "required_linear_history"]);
        assert.deepEqual(expected.pullRequest, {
            required_review_thread_resolution: true,
            allowed_merge_methods: ["squash", "rebase"],
        });
        for (const name of ["architecture", "ci-ok", "critical-review"])
            assert.ok(expected.checks.includes(name), name);
    }
    assert.ok(branches.development.strictChecks);
    assert.ok(branches.main.checks.includes("source-branch"));
    for (const { id } of own.areas) {
        const request = { area: { id, title: "T", why: "W", check: ["?"] }, files: [], fingerprint: "0".repeat(64) };
        assert.match(threadBody(request), new RegExp(`area=${id} `));
    }
});

// The commands, as CI and people run them

// Windows sharing modes can deny deletion even with force:true. Exercise the actual cleanup
// expressions below, with a separate process holding a synthetic file open without delete sharing.
// Unix permits unlinking open files, so this regression requires Windows, not a mock retry loop.
for (const variable of ["folder", "root"]) {
    for (const persistent of [false, true]) {
        test(
            `${variable} cleanup ${persistent ? "throws on persistent" : "recovers from transient"} Windows denial`,
            { skip: process.platform !== "win32" ? "requires Windows file sharing modes" : false, timeout: 15000 },
            async () => {
                const source = readFileSync(fileURLToPath(import.meta.url), "utf8");
                const expressions = source.match(new RegExp(`rmSync\\(${variable}, \\{[^}]*\\}\\);`, "g"));
                assert.equal(expressions?.length, 1, `one actual ${variable} cleanup expression`);
                const directory = mkdtempSync(join(tmpdir(), "gate-cleanup-"));
                const file = join(directory, "held.txt");
                writeFileSync(file, "synthetic cleanup fixture");
                const holder = spawn(
                    "powershell.exe",
                    [
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "$ErrorActionPreference = 'Stop'; " +
                            `$file = [IO.File]::Open('${file.replaceAll("'", "''")}', 'Open', 'ReadWrite', 'None'); ` +
                            "try { [Console]::Out.WriteLine('ready'); [Console]::Out.Flush(); " +
                            `Start-Sleep -Milliseconds ${persistent ? 3500 : 500} } finally { $file.Dispose() }`,
                    ],
                    { stdio: ["ignore", "pipe", "pipe"], windowsHide: true, timeout: 10000 },
                );
                const exited = once(holder, "exit");
                let stderr = "";
                holder.stderr.setEncoding("utf8").on("data", (text) => (stderr += text));
                try {
                    const [ready] = await Promise.race([
                        once(holder.stdout, "data"),
                        exited.then(() => {
                            throw new Error(`file holder exited before readiness: ${stderr}`);
                        }),
                    ]);
                    assert.equal(ready.toString().trim(), "ready", stderr);
                    assert.throws(() => rmSync(file), { code: "EPERM" }, "holder must deny deletion before cleanup");
                    const cleanup = () => runInNewContext(expressions[0], { rmSync, [variable]: directory });
                    if (persistent) {
                        assert.throws(cleanup, { code: "EPERM" });
                        assert.ok(existsSync(file), "denied cleanup must not claim removal");
                    } else {
                        cleanup();
                        assert.equal(existsSync(directory), false, "retry must remove the directory");
                    }
                } finally {
                    const [status, signal] = await exited;
                    rmSync(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
                    assert.equal(status, 0, stderr);
                    assert.equal(signal, null);
                }
            },
        );
    }
}

/** Runs the gate in its own process. `answers` are what its GitHub returns for "METHOD path". */
function command(args, { gate = GATE, answers = {}, env = {} } = {}) {
    const folder = mkdtempSync(join(tmpdir(), "gate-"));
    const path = (name) => join(folder, name);
    const stub = `
        import { appendFileSync, readFileSync } from "node:fs";
        const answers = JSON.parse(readFileSync(process.env.FAKE_ANSWERS, "utf8"));
        globalThis.fetch = async (url, { method }) => {
            const call = method + " " + new URL(url).pathname;
            appendFileSync(process.env.FAKE_CALLS, call + String.fromCharCode(10));
            const found = Object.hasOwn(answers, call);
            return { ok: found, status: found ? 200 : 404, json: async () => answers[call] };
        };`;
    try {
        writeFileSync(path("answers.json"), JSON.stringify(answers));
        writeFileSync(path("event.json"), JSON.stringify({ pull_request: { number: 7, head: { sha: "head" } } }));
        for (const name of ["calls", "summary"]) writeFileSync(path(name), "");
        const result = spawnSync(
            process.execPath,
            ["--import", `data:text/javascript,${encodeURIComponent(stub)}`, gate, ...args],
            {
                encoding: "utf8",
                env: {
                    ...process.env,
                    FAKE_ANSWERS: path("answers.json"),
                    FAKE_CALLS: path("calls"),
                    GITHUB_EVENT_PATH: path("event.json"),
                    GITHUB_REPOSITORY: "owner/repo",
                    GITHUB_STEP_SUMMARY: path("summary"),
                    GITHUB_TOKEN: "token",
                    ...env,
                },
            },
        );
        const read = (name) => readFileSync(path(name), "utf8");
        return { ...result, calls: read("calls"), summary: read("summary") };
    } finally {
        rmSync(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    }
}

const OWN = JSON.parse(readFileSync(new URL("rules.json", import.meta.url), "utf8"));
const API = "/repos/owner/repo";
const liveAnswers = (change = {}) =>
    Object.fromEntries(
        Object.entries({ ...OWN.branchRules, ...change }).map(([name, expected]) => [
            `GET ${API}/rules/branches/${name}`,
            meeting(expected),
        ]),
    );
/** A pull request that changes one file, with the thread for it resolved by `resolvedBy`, if given. */
const pullAnswers = (path, resolvedBy) => {
    const change = { status: "modified", additions: 1, deletions: 0, patch: "@@" };
    const fake = new FakeGitHub([]);
    if (resolvedBy) {
        const objects = { before: "100644 blob 0", content: "100644 blob a1" };
        for (const request of requests(loadRules(OWN), [{ path, ...change, ...objects }])) {
            fake.addThread(threadBody(request), { resolved: true, resolvedBy });
        }
    }
    return {
        [`GET ${API}/pulls/7`]: { head: { sha: "head" }, base: { ref: "development" }, changed_files: 1 },
        [`GET ${API}/pulls/7/files`]: [{ filename: path, ...change }],
        [`GET ${API}/compare/development...head`]: { merge_base_commit: { sha: "base" } },
        ...Object.fromEntries(
            [
                ["base", "0"],
                ["head", "a1"],
            ].flatMap(([commit, sha]) => [
                [`GET ${API}/git/commits/${commit}`, { tree: { sha: `${commit}-tree` } }],
                [
                    `GET ${API}/git/trees/${commit}-tree`,
                    { truncated: false, tree: [{ path, mode: "100644", type: "blob", sha }] },
                ],
            ]),
        ),
        "POST /graphql": fake.threadPage({ ...WHERE, after: null }),
        [`POST ${API}/pulls/7/comments`]: {},
    };
};
const weakerMain = { main: { ...OWN.branchRules.main, rules: ["non_fast_forward"] } };

test("pull-request fails until a reviewer has resolved its request, and names no file in the log", () => {
    const name = ".github/workflows/::error::x.yml";
    const asked = command(["pull-request"], { answers: { ...liveAnswers(), ...pullAnswers(name) } });
    assert.equal(asked.status, 1);
    assert.match(asked.calls, /POST \/repos\/owner\/repo\/pulls\/7\/comments/);
    assert.match(asked.stderr, /A person must review these areas[\s\S]*- `merge-rules` \(1 changed file\)/);
    assert.match(asked.summary, /Re-run jobs[\s\S]*- `merge-rules` \(1 changed file\)/);
    assert.ok(!`${asked.stdout}${asked.stderr}`.includes("::error::"));
    assert.ok(asked.summary.includes(code(name)));

    const [reviewer] = OWN.reviewers;
    const reviewed = command(["pull-request"], { answers: { ...liveAnswers(), ...pullAnswers(name, reviewer) } });
    assert.equal(reviewed.status, 0, reviewed.stderr);
    assert.match(reviewed.stdout, /^needs a person's review: `merge-rules` \(1 changed file\)$/m);
    assert.doesNotMatch(reviewed.calls, /comments/);
    const someone = command(["pull-request"], { answers: { ...liveAnswers(), ...pullAnswers(name, "someone") } });
    assert.equal(someone.status, 1);
    assert.match(someone.calls, /POST .*comments/);

    // The run for an older commit never judges a newer one.
    const newer = { ...liveAnswers(), ...pullAnswers(name, reviewer) };
    newer[`GET ${API}/pulls/7`] = { ...newer[`GET ${API}/pulls/7`], head: { sha: "newer" } };
    const older = command(["pull-request"], { answers: newer });
    assert.equal(older.status, 1);
    assert.match(older.stderr, /a newer commit was pushed/);

    const ordinary = command(["pull-request"], { answers: { ...liveAnswers(), ...pullAnswers("README.md") } });
    assert.equal(ordinary.status, 0, ordinary.stderr);
    assert.match(ordinary.summary, /^No critical area changes/);
    assert.doesNotMatch(ordinary.calls, /comments/);
});

test("pull-request fails on weaker branch rules, after asking for reviews", () => {
    const [reviewer] = OWN.reviewers;
    for (const resolvedBy of [undefined, reviewer]) {
        const answers = { ...liveAnswers(weakerMain), ...pullAnswers(".github/x.yml", resolvedBy) };
        const result = command(["pull-request"], { answers });
        assert.equal(result.status, 1);
        assert.equal(/pulls\/7\/comments/.test(result.calls), resolvedBy === undefined);
        assert.match(result.stderr, /`main`: the rule `deletion` is missing/);
        assert.match(result.summary, /weaker than rules\.json[\s\S]*`main`: the rule `deletion` is missing/);
    }
});

test("pull-request fails on any error, and without its settings", () => {
    const [reviewer] = OWN.reviewers;
    const answers = { ...liveAnswers(), ...pullAnswers(".github/x.yml", reviewer) };
    delete answers[`POST ${API}/pulls/7/comments`];
    assert.equal(command(["pull-request"], { answers }).status, 0);
    for (const missing of Object.keys(answers)) {
        const rest = Object.fromEntries(Object.entries(answers).filter(([call]) => call !== missing));
        assert.equal(command(["pull-request"], { answers: rest }).status, 1, missing);
    }
    for (const name of ["GITHUB_EVENT_PATH", "GITHUB_REPOSITORY", "GITHUB_TOKEN"]) {
        assert.equal(command(["pull-request"], { answers, env: { [name]: "" } }).status, 1, name);
    }
});

test("branch-rules passes or fails with the live rules", () => {
    const good = command(["branch-rules"], { answers: liveAnswers() });
    assert.equal(good.status, 0, good.stderr);
    const bad = command(["branch-rules"], { answers: liveAnswers(weakerMain) });
    assert.equal(bad.status, 1);
    assert.match(bad.stderr, /`main`: the rule `deletion` is missing/);
    assert.equal(command(["branch-rules"]).status, 1, "GitHub is not available");
});

test("an unknown command fails", () => {
    for (const args of [[], ["checks"], ["toString"]]) assert.equal(command(args).status, 2, args.join());
});

test("check, report and list read the repository", () => {
    const root = mkdtempSync(join(tmpdir(), "gate-repository-"));
    const git = (...args) => execFileSync("git", ["-C", root, ...args], { encoding: "utf8", stdio: "pipe" });
    const identity = ["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"];
    const commit = (...args) => git(...identity, "commit", "--quiet", "--message", "work", ...args);
    const write = (path, text) => {
        mkdirSync(dirname(join(root, path)), { recursive: true });
        writeFileSync(join(root, path), text);
    };
    const gate = join(root, ".github/critical-review/gate.mjs");
    const runHere = (...args) => command(args, { gate });
    try {
        mkdirSync(dirname(gate), { recursive: true });
        copyFileSync(GATE, gate);
        write(".github/critical-review/rules.json", JSON.stringify(RULES));
        write(".github/CODEOWNERS", "* @me");
        write(".github/workflows/ci.yml", CI);
        write(".github/workflows/review.yml", REVIEW);
        for (const path of ["src/core/a.ts", "src/core/b.ts", "src/ids.ts", "tests/a.ts", "package.json"]) {
            write(path, "one\ntwo\n");
        }
        for (const path of ["README.md", "src/ui/a.ts", "src/ui/moved.ts"]) write(path, "text\n");
        git("init", "--quiet", "--initial-branch=base");
        git("config", "core.autocrlf", "false");
        const empty = runHere("check");
        assert.equal(empty.status, 1);
        assert.match(empty.stderr, /git lists no files/);
        git("add", "--all");
        const good = runHere("check");
        assert.equal(good.status, 0, good.stderr);
        assert.match(good.stdout, /cover all 13 files/);

        write(".github/workflows/ci.yml", CI.replace("[build]", "[other]"));
        const missing = runHere("check");
        assert.equal(missing.status, 1);
        assert.match(missing.stderr, /`build` must be in the `needs`/);
        assert.match(missing.summary, /not complete[\s\S]*`build` must be in the `needs`/);
        write(".github/workflows/ci.yml", CI);
        write(".github/workflows/extra.yml", "jobs:\n  ci-ok:\n    runs-on: x\n");
        assert.match(runHere("check").stderr, /check `ci-ok`, but found/, "every workflow file counts");
        rmSync(join(root, ".github/workflows/extra.yml"));

        commit();
        git("checkout", "--quiet", "-b", "work");
        write("src/new.ts", "one\ntwo\nthree");
        git("add", "src/new.ts");
        assert.match(runHere("check").stderr, /`src\/new\.ts` is in no area/);
        commit();

        // Meanwhile, someone else changes a critical file on the base branch.
        git("checkout", "--quiet", "base");
        write("src/core/b.ts", "other\n");
        commit("--all");
        git("checkout", "--quiet", "work");

        // Moved out of a critical folder, deleted, untracked and ordinary changes.
        git("rm", "--quiet", "src/ui/moved.ts");
        git("mv", "src/core/a.ts", "src/ui/moved.ts");
        git("rm", "--quiet", "src/ids.ts");
        write("src/core/untracked.ts", "one\ntwo\nthree\n");
        write("README.md", "changed\n");
        const report = runHere("report", "base");
        assert.equal(report.status, 0, report.stderr);
        assert.match(report.stdout, /^4 of 6 changed files need a person's review \(compared with base\)\./);
        assert.match(report.stdout, /`src\/core\/a\.ts`: \+0 −2, removed/);
        assert.match(report.stdout, /`src\/ids\.ts`: \+0 −2, removed/);
        assert.match(report.stdout, /`src\/core\/untracked\.ts`: \+3 −0, added/);
        assert.match(report.stdout, /Files nobody has classified yet[\s\S]*`src\/new\.ts`: \+3 −0, added/);
        assert.doesNotMatch(report.stdout, /src\/core\/b\.ts/, "other people's merged work is not listed");
        assert.equal(runHere("report", "no-such-branch").status, 1);

        const list = runHere("list");
        assert.equal(list.status, 0, list.stderr);
        assert.match(list.stdout, /Title of core \(1 files\)\n\n- `src\/core\/b\.ts`: 2 lines/);
        assert.match(list.stdout, /8 of 12 files are critical/);
    } finally {
        rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    }
});
