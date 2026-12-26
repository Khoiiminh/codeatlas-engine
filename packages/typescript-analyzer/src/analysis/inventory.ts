// The files the engine scanned, and how compiler file names map back to repository paths.

import { createHash } from "node:crypto";
import { closeSync, fstatSync, lstatSync, openSync, readSync, realpathSync } from "node:fs";
import ts from "typescript";
import type { Request } from "../protocol/messages.ts";

export interface InventoryFile {
    /** Repository-relative, "/" separators. */
    path: string;
    /** Absolute, "/" separators, as the compiler names it. */
    fileName: string;
    /** Physical filename passed to open, even when the compiler needs a virtual root. */
    nativeName: string;
    /** Byte ceiling recorded by the scanner, including a possible BOM. */
    sizeBytes: number;
}

export interface FileContent {
    text: string;
    sha256: string;
}

const canonical = (fileName: string): string => (ts.sys.useCaseSensitiveFileNames ? fileName : fileName.toLowerCase());

export const toSlashes = (p: string, platform = process.platform): string =>
    platform === "win32" ? p.replace(/\\/g, "/") : p;

// TypeScript treats every backslash as a separator, even on POSIX. Give a
// literal-backslash root a private compiler spelling. Never map its slash-
// substituted sibling to the inventory. No directories or links are created.
function compilerPaths(real: string) {
    if (!real.includes("\\")) return { root: real, system: ts.sys };
    const parent = real.slice(0, real.lastIndexOf("/", real.indexOf("\\")));
    const last = real.indexOf("/", real.lastIndexOf("\\"));
    const physical = last < 0 ? real : real.slice(0, last);
    const alias = parent + "/.codeatlas-" + createHash("sha256").update(physical).digest("hex");
    if (lstatSync(alias, { throwIfNoEntry: false })) throw new Error("Compiler path already exists");
    const root = alias + real.slice(physical.length);
    const replaceRoot = (name: string, from: string, to: string) =>
        name === from || name.startsWith(from + "/") ? to + name.slice(from.length) : name;
    const disk = (name: string) => replaceRoot(name, alias, physical);
    const realpath = (name: string) => replaceRoot(ts.sys.realpath!(disk(name)), physical, alias);

    // The pinned compiler's directory matcher normalizes before enumeration.
    // Translate at its filesystem callback so include/exclude globs still use
    // TypeScript's own rules, even for a tsconfig with implicit root names.
    type Entries = (path: string) => { files: string[]; directories: string[] };
    const { matchFiles } = ts as typeof ts & {
        matchFiles(
            path: string,
            extensions: readonly string[] | undefined,
            excludes: readonly string[] | undefined,
            includes: readonly string[] | undefined,
            sensitive: boolean,
            cwd: string,
            depth: number | undefined,
            entries: Entries,
            realpath: (path: string) => string,
        ): string[];
    };
    const { getAccessibleFileSystemEntries } = ts.sys as ts.System & { getAccessibleFileSystemEntries: Entries };
    const system: ts.System = {
        ...ts.sys,
        fileExists: (path) => ts.sys.fileExists(disk(path)),
        directoryExists: (path) => ts.sys.directoryExists(disk(path)),
        getDirectories: (path) => ts.sys.getDirectories(disk(path)),
        readFile: (path, encoding) => ts.sys.readFile(disk(path), encoding),
        realpath,
        readDirectory: (path, extensions, excludes, includes, depth) =>
            matchFiles(
                path,
                extensions,
                excludes,
                includes,
                ts.sys.useCaseSensitiveFileNames,
                ts.sys.getCurrentDirectory(),
                depth,
                (dir) => getAccessibleFileSystemEntries(disk(dir)),
                realpath,
            ),
    };
    return { root, system };
}

export class Inventory {
    readonly system: ts.System;
    /** Absolute compiler path of the root, "/" separators, no trailing "/". */
    readonly root: string;
    readonly files: InventoryFile[];
    private readonly byKey = new Map<string, InventoryFile>();
    private readonly rootPrefix: string;
    private readonly nativePrefix: string;

    constructor(root: string, paths: Request["files"]) {
        // The real path: TypeScript resolves symbolic links in what it reports (macOS temporary
        // folders are under a link, for example), so every name is compared in real form.
        const real = toSlashes(realpathSync.native(root));
        const compiler = compilerPaths(real);
        this.system = compiler.system;
        const prefix = compiler.root.endsWith("/") ? compiler.root : compiler.root + "/";
        const nativePrefix = real.endsWith("/") ? real : real + "/";
        this.root = prefix.length > 1 && !/^[A-Za-z]:\/$/.test(prefix) ? prefix.slice(0, -1) : prefix;
        this.rootPrefix = canonical(prefix);
        this.nativePrefix = canonical(nativePrefix);
        this.files = paths.map(({ path, sizeBytes }) => {
            if (!Number.isSafeInteger(sizeBytes) || sizeBytes < 0) throw new Error("Invalid scanned size");
            return { path, sizeBytes, fileName: prefix + path, nativeName: nativePrefix + path };
        });
        this.files.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
        for (const file of this.files) {
            this.byKey.set(canonical(file.fileName), file);
            if (file.nativeName !== file.fileName) this.byKey.set(canonical(file.nativeName), file);
        }
    }

    /** The inventory file a compiler file name refers to. */
    get(fileName: string): InventoryFile | undefined {
        return this.byKey.get(canonical(toSlashes(fileName)));
    }

    /** The repository-relative path of any file under the root, inventory or not. */
    relative(fileName: string): string | undefined {
        const name = toSlashes(fileName);
        const key = canonical(name);
        if (key.startsWith(this.rootPrefix)) return name.slice(this.rootPrefix.length);
        if (key.startsWith(this.nativePrefix)) return name.slice(this.nativePrefix.length);
        return undefined;
    }

    /** Reads a file as the scanner did: its SHA-256 is of the bytes on disk; the text has no BOM. */
    static read(file: InventoryFile): FileContent {
        const fd = openSync(file.nativeName, "r");
        let bytes: Buffer;
        try {
            const stat = fstatSync(fd);
            if (!stat.isFile() || stat.size > file.sizeBytes) throw new Error("Source exceeds scanned size");
            // A stat alone cannot bound a concurrent append. Never read more
            // than the observed size plus a one-byte growth probe.
            bytes = Buffer.alloc(stat.size);
            let used = 0;
            while (used < bytes.length) {
                const count = readSync(fd, bytes, used, bytes.length - used, null);
                if (!count) throw new Error("Source shrank during read");
                used += count;
            }
            if (readSync(fd, Buffer.alloc(1), 0, 1, null)) throw new Error("Source grew beyond scanned size");
        } finally {
            closeSync(fd);
        }
        const sha256 = createHash("sha256").update(bytes).digest("hex");
        let text = bytes.toString("utf8");
        if (text.charCodeAt(0) === 0xfeff) text = text.slice(1);
        return { text, sha256 };
    }
}

export { canonical };
