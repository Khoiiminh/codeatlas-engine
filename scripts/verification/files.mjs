// The copy of the code that the checks run on, its hashes, and the files that must never be
// overwritten. Nothing here changes the repository or its Git state.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
    closeSync,
    copyFileSync,
    existsSync,
    fsyncSync,
    lstatSync,
    mkdirSync,
    openSync,
    readdirSync,
    readFileSync,
    readlinkSync,
    realpathSync,
    statfsSync,
    symlinkSync,
    writeSync,
} from "node:fs";
import { dirname, isAbsolute, join, parse, relative, resolve, sep } from "node:path";
import { HarnessError, Refused } from "./changes.mjs";

export const sha256 = (data) => createHash("sha256").update(data).digest("hex");

/** The hash of a value's JSON text. */
export const hashOf = (value) => sha256(JSON.stringify(value));

export const freeSpace = (folder) => {
    const { bavail, bsize } = statfsSync(folder);
    return bavail * bsize;
};

/** Whether `path` is `folder` itself or something below it. */
export function isInside(path, folder) {
    const way = relative(folder, path);
    return way === "" || (way !== ".." && !way.startsWith(`..${sep}`) && !isAbsolute(way));
}

/**
 * Every file below `folder` and its SHA-256, sorted by path. A link is recorded by what it points
 * to, because following it could lead out of the folder.
 *
 * @returns {Record<string, string>}
 */
export function hashFolder(folder) {
    const found = [];
    const visit = (path) => {
        for (const entry of readdirSync(join(folder, path), { withFileTypes: true })) {
            const below = path === "" ? entry.name : `${path}/${entry.name}`;
            if (entry.isDirectory()) visit(below);
            else if (entry.isFile()) found.push([below, sha256(readFileSync(join(folder, below)))]);
            else if (entry.isSymbolicLink()) found.push([below, `link to ${readlinkSync(join(folder, below))}`]);
            else throw new HarnessError(`${below} is neither a file, a folder nor a link`);
        }
    };
    visit("");
    return Object.fromEntries(found.sort(([a], [b]) => (a < b ? -1 : 1)));
}

/** The paths whose hash is not the same in both, or that only one of them has. */
export function differences(expected, actual) {
    const paths = new Set([...Object.keys(expected), ...Object.keys(actual)]);
    return [...paths].filter((path) => expected[path] !== actual[path]).sort();
}

function git(root, ...args) {
    // Variables such as GIT_DIR could point Git at another repository. Without optional locks, a
    // command that only reads never writes to the index.
    const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^GIT_/i.test(name)));
    const options = ["-C", root, "-c", "core.fsmonitor=false", "--no-optional-locks"];
    return execFileSync("git", [...options, ...args], { encoding: "utf8", env, maxBuffer: 2 ** 26, windowsHide: true });
}

/** The files Git lists: tracked and new ones, but no ignored or deleted ones. */
function listFiles(root) {
    const listed = git(root, "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate");
    return listed.split("\0").filter((file) => file !== "" && lstatSync(join(root, file), { throwIfNoEntry: false }));
}

/** What the copy was made from. `uncommitted` counts the changed, deleted and new files. */
export function version(root) {
    const status = git(root, "status", "--porcelain", "-z", "--no-renames", "--untracked-files=all");
    // `--ignore-missing` gives nothing, instead of an error, in a repository without commits.
    const commit = git(root, "rev-list", "--ignore-missing", "--max-count=1", "HEAD", "--").trim();
    return { commit: commit || "none", uncommitted: status.split("\0").filter(Boolean).length };
}

/**
 * Refuses a path that is a link, or that leads through one. On Windows, Git looks inside junctions
 * (links to folders) and lists files that are really somewhere else.
 */
function refuseLinks(root, path) {
    for (let part = path; part !== "."; part = dirname(part)) {
        if (lstatSync(join(root, part)).isSymbolicLink()) {
            throw new Refused(`${part} is a link, so it cannot be copied safely`);
        }
    }
}

/** Copies a folder that Git ignores, with the links that stay inside it. */
function copyIgnored(from, to, top = from) {
    mkdirSync(to, { recursive: true });
    for (const entry of readdirSync(from, { withFileTypes: true })) {
        const [source, target] = [join(from, entry.name), join(to, entry.name)];
        if (entry.isDirectory()) {
            copyIgnored(source, target, top);
        } else if (entry.isFile()) {
            copyFileSync(source, target);
        } else if (entry.isSymbolicLink()) {
            const link = readlinkSync(source);
            if (isAbsolute(link) || !isInside(resolve(from, link), top)) {
                throw new Refused(`${source} is a link that leaves its folder, so it cannot be copied safely`);
            }
            symlinkSync(link, target);
        } else {
            throw new Refused(`${source} is neither a file, a folder nor a link`);
        }
    }
}

/**
 * Copies the repository's files, and the folders in `ignored` that the checks need.
 *
 * @returns {Record<string, string>} the copy's hashes
 */
export function makeCopy(root, ignored, copy) {
    const files = listFiles(root);
    for (const file of files) {
        refuseLinks(root, file);
        if (!lstatSync(join(root, file)).isFile()) throw new Refused(`${file} is a repository of its own`);
        mkdirSync(dirname(join(copy, file)), { recursive: true });
        copyFileSync(join(root, file), join(copy, file));
    }
    for (const folder of ignored) {
        if (!existsSync(join(root, folder))) throw new Refused(`${folder} is missing; install its packages first`);
        refuseLinks(root, folder);
        copyIgnored(join(root, folder), join(copy, folder));
    }
    const hashes = hashFolder(copy);
    const changed = files.filter((file) => sha256(readFileSync(join(root, file))) !== hashes[file]);
    const now = listFiles(root);
    changed.push(...files.filter((file) => !now.includes(file)), ...now.filter((file) => !files.includes(file)));
    if (changed.length > 0) throw new Refused(`the repository changed while it was copied: ${changed.join(", ")}`);
    return hashes;
}

/**
 * Why the results and builds cannot be kept in `folder`, or undefined if they can. The folder
 * does not have to exist yet.
 *
 * @param {{ avoidDrive?: string, space: number }} options `avoidDrive` is like "C:"
 */
export function workFolderProblem(folder, root, { avoidDrive, space }) {
    if (!isAbsolute(folder)) return "its path must be absolute";
    if (existsSync(folder) && readdirSync(folder).length > 0) return "it is not empty; use a new folder for each run";
    // A link or junction can lead to another drive, or into a repository.
    let existing = folder;
    while (!existsSync(existing) && dirname(existing) !== existing) existing = dirname(existing);
    if (!existsSync(existing)) return "its drive does not exist";
    const real = join(realpathSync.native(existing), relative(existing, folder));
    if (avoidDrive && parse(real).root.toLowerCase().startsWith(avoidDrive.toLowerCase())) {
        return `it is on ${avoidDrive}, where builds and tests are much slower`;
    }
    if (isInside(real, realpathSync.native(root))) return "it is inside the repository";
    for (let parent = real; ; parent = dirname(parent)) {
        if (existsSync(join(parent, ".git"))) return `it is inside the Git repository ${parent}`;
        if (dirname(parent) === parent) break;
    }
    const free = freeSpace(realpathSync.native(existing));
    const gigabytes = (bytes) => `${(bytes / 2 ** 30).toFixed(1)} GB`;
    if (free < space) return `its drive has only ${gigabytes(free)} free, and ${gigabytes(space)} are needed`;
    return undefined;
}

/**
 * Writes a new file, and waits until it is on the disk. It fails if the file exists, so nothing
 * that was recorded can be overwritten.
 */
export function writeNew(path, content) {
    const file = openSync(path, "wx");
    try {
        const bytes = Buffer.from(content);
        for (let written = 0; written < bytes.length;) written += writeSync(file, bytes, written);
        fsyncSync(file);
    } finally {
        closeSync(file);
    }
}
