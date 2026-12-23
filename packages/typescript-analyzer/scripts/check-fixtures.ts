// FND-04: cross-checks tests/fixtures/<name>/expected.json with the pinned TypeScript compiler.
//
//   node scripts/check-fixtures.ts
//
// The Rust tests in tests/fixtures check that every expectation points at real source text.
// This script checks what only a compiler can: the file inventory, the exact diagnostics, where
// every import resolves, which declaration every call, reference and heritage edge reaches,
// that the symbol list is exactly right (scripts/symbol-rules.ts, ENG-03), and that the edges and
// unresolved references are complete, with their type-only flags and reasons
// (scripts/relationship-rules.ts, ADR-0017). Every folder under tests/fixtures except src, tests
// and target is a fixture and must have expected.json. Exits non-zero if any fixture disagrees.
//
// TypeScript projects: expected.json may list "typescriptProjects", tsconfig paths relative to
// the fixture folder (for a monorepo, one per package; for a plain JavaScript project, a
// checker-only tsconfig placed next to expected.json, outside the analysed repository). The
// default is <root>/tsconfig.json. A file belongs to the first project that includes it.
// Programs are built as the analyzer builds them (ADR-0015): a jsconfig.json starts from the
// defaults tsserver gives it, and project references are not passed to the compiler, so imports
// resolve to the referenced project's source rather than to build output.

import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import ts from "typescript";
import { moduleSitesOf, usesOf } from "./relationship-rules.ts";
import { primary, symbolsOf } from "./symbol-rules.ts";

/** What tsserver assumes for a jsconfig.json before reading it (as src/analysis/projects.ts). */
const JSCONFIG_DEFAULTS: ts.CompilerOptions = {
    allowJs: true,
    maxNodeModuleJsDepth: 2,
    allowSyntheticDefaultImports: true,
    skipLibCheck: true,
    noEmit: true,
};

interface Expected {
    root: string;
    typescriptProjects?: string[];
    files: { path: string; language: string }[];
    externalModules: string[];
    symbols: ExpectedSymbol[];
    edges: {
        kind: string;
        from: string;
        to: string;
        path: string;
        line: number;
        text: string;
        specifier?: string;
        typeOnly?: boolean;
    }[];
    unresolved: {
        kind: string;
        from: string;
        path: string;
        line: number;
        text: string;
        specifier: string;
        reason: string;
    }[];
    typescriptDiagnostics: { path: string; line: number; code: number }[];
}

interface ExpectedSymbol {
    id: string;
    kind: string;
    name: string;
    line: number;
    parent?: string;
    exported: boolean;
}

function symbolKey(s: ExpectedSymbol): string {
    return `${s.id} ${s.kind} name=${s.name} @${s.line} parent=${s.parent ?? "-"} ${s.exported ? "exported" : "local"}`;
}

interface Decl {
    id: string;
    kind: string;
    node: ts.Node;
    path: string;
    /** Where its name starts: a line can hold other declarations, such as parameters. */
    nameStart: number;
}

const engineRoot = resolve(import.meta.dirname, "../../..");
const fixturesDir = join(engineRoot, "tests", "fixtures");
const SOURCE = /\.(ts|mts|cts|tsx|js|jsx|mjs|cjs)$/;
const DECLARATION = /\.d\.(m|c)?ts$/;
const NOT_FIXTURES = new Set(["src", "tests", "target"]);

interface Owner {
    diagnostics: FixtureDiagnostics;
    sf: ts.SourceFile;
    checker: ts.TypeChecker;
    options: ts.CompilerOptions;
}

let problems = 0;
function fail(message: string): void {
    problems++;
    console.error(`  ✗ ${message}`);
}

function sameSet(label: string, actual: string[], expected: string[]): void {
    const a = new Set(actual);
    const e = new Set(expected);
    for (const x of [...a].filter((x) => !e.has(x)).sort()) fail(`${label}: unexpected ${x}`);
    for (const x of [...e].filter((x) => !a.has(x)).sort()) fail(`${label}: missing ${x}`);
}

/** Like `sameSet`, but every repetition counts: two calls on one line are two edges. */
function sameList(label: string, actual: string[], expected: string[]): void {
    const numbered = (items: string[]): string[] => {
        const seen = new Map<string, number>();
        return items.map((item) => {
            const n = (seen.get(item) ?? 0) + 1;
            seen.set(item, n);
            return n === 1 ? item : `${item} (number ${n})`;
        });
    };
    sameSet(label, numbered(actual), numbered(expected));
}

// A file may appear in several programs. Collapse only the same diagnostic
// site, then compare the resulting list with the line-based golden entries.
class FixtureDiagnostics {
    readonly sites = new Map<string, string>();
    private readonly ambiguous = new Map<string, Set<string>>();

    record(path: string, line: number, start: number, code: number, message: string): void {
        const key = `${path}:${line} TS${code}`;
        this.sites.set(`${key}@${start}`, key);
        const name = code === 2308 ? /named '([^']+)'/.exec(message)?.[1] : undefined;
        if (name) {
            const names = this.ambiguous.get(path) ?? new Set<string>();
            names.add(name);
            this.ambiguous.set(path, names);
        }
    }

    isAmbiguous(path: string, name: string): boolean {
        return this.ambiguous.get(path)?.has(name) ?? false;
    }
}

function registerProgram(program: ts.Program, owners: Map<string, Owner>, rel: (file: string) => string) {
    const checker = program.getTypeChecker();
    // Only diagnostic sites are shared across projects. Ambiguity follows the owning program.
    const diagnostics = new FixtureDiagnostics();
    const own = program
        .getSourceFiles()
        .filter((f) => !program.isSourceFileDefaultLibrary(f) && !f.fileName.includes("/node_modules/"))
        .filter((f) => SOURCE.test(f.fileName) && !DECLARATION.test(f.fileName))
        .filter((f) => !rel(f.fileName).startsWith(".."));
    for (const sf of own) {
        if (!owners.has(rel(sf.fileName)))
            owners.set(rel(sf.fileName), { sf, checker, diagnostics, options: program.getCompilerOptions() });
    }
    for (const d of ts.getPreEmitDiagnostics(program)) {
        if (d.file && own.includes(d.file)) {
            const start = d.start ?? 0;
            diagnostics.record(
                rel(d.file.fileName),
                d.file.getLineAndCharacterOfPosition(start).line + 1,
                start,
                d.code,
                ts.flattenDiagnosticMessageText(d.messageText, " "),
            );
        }
    }
    return diagnostics;
}

function checkFixture(name: string) {
    // Independently derive the CLI reopen oracle from compiler nodes. Both endpoints
    // are zero-based UTF-16 positions and the end is exclusive.
    const locations: (string | number | boolean)[][] = [];
    function record(node: ts.Node, kind: string, from: string, to: string, typeOnly = false): void {
        const sf = node.getSourceFile();
        const start = sf.getLineAndCharacterOfPosition(node.getStart(sf));
        const end = sf.getLineAndCharacterOfPosition(node.getEnd());
        const fields = [
            kind,
            from,
            to,
            typeOnly,
            rel(sf.fileName),
            start.line,
            start.character,
            end.line,
            end.character,
        ];
        if (kind !== "contains") locations.push(["semantic", ...fields]);
        if (kind === "contains" || kind === "imports" || kind === "exports") locations.push(["syntactic", ...fields]);
    }

    const fixtureDir = join(fixturesDir, name);
    const expected = JSON.parse(readFileSync(join(fixtureDir, "expected.json"), "utf8")) as Expected;
    const root = join(fixtureDir, expected.root);
    const rel = (file: string) => relative(root, file).split(sep).join("/");

    // One program per TypeScript project; each file is owned by the first project that has it.
    const owners = new Map<string, Owner>();
    const sites = new Map<string, string>();
    const lineOf = (sf: ts.SourceFile, pos: number) => sf.getLineAndCharacterOfPosition(pos).line + 1;
    for (const project of expected.typescriptProjects ?? [join(expected.root, "tsconfig.json")]) {
        const configPath = join(fixtureDir, project);
        if (!existsSync(configPath)) {
            fail(`TypeScript project ${project} not found (add a tsconfig or list "typescriptProjects")`);
            continue;
        }
        const config = ts.readConfigFile(configPath, (p) => ts.sys.readFile(p));
        const defaults = configPath.endsWith("jsconfig.json") ? JSCONFIG_DEFAULTS : {};
        const parsed = ts.parseJsonConfigFileContent(config.config, ts.sys, dirname(configPath), defaults, configPath);
        for (const d of [config.error, ...parsed.errors].filter((d) => d !== undefined)) {
            fail(`${project}: ${ts.flattenDiagnosticMessageText(d.messageText, " ")}`);
        }
        const program = ts.createProgram({ rootNames: parsed.fileNames, options: parsed.options });
        const diagnostics = registerProgram(program, owners, rel);
        for (const [key, value] of diagnostics.sites) sites.set(key, value);
    }
    const byPath = new Map([...owners].map(([path, o]) => [path, o.sf]));
    const owner = (path: string): Owner => owners.get(path)!;

    // 1. Inventory: the compiler sees exactly the listed files.
    sameSet(
        "files",
        [...byPath.keys()],
        expected.files.map((f) => f.path),
    );

    // 2. Diagnostics: exactly the listed ones.
    sameList(
        "diagnostics",
        [...sites.values()],
        expected.typescriptDiagnostics.map((d) => `${d.path}:${d.line} TS${d.code}`),
    );

    // 3. Symbols, by the rules in symbol-rules.ts (shared with check-symbol-cases.ts): exactly
    //    the expected list, with the same ids, kinds, names, name lines, parents and export flags.
    const decls: Decl[] = [];
    const symbolKeys: string[] = [];
    for (const [path, sf] of byPath) {
        for (const s of symbolsOf(path, sf, owner(path).checker)) {
            for (const d of s.declarations) {
                record(d.node, "contains", s.parent ?? "file:" + path, s.id);
                decls.push({ id: s.id, kind: s.kind, node: d.node, path, nameStart: d.nameNode.getStart(sf) });
            }
            const line = lineOf(sf, primary(s).nameNode.getStart(sf));
            symbolKeys.push(symbolKey({ ...s, line }));
        }
    }
    const declById = new Map(decls.map((d) => [d.id, d]));
    sameSet("symbols", symbolKeys, expected.symbols.map(symbolKey));

    // Innermost listed symbol whose declaration contains a position, else the file.
    const enclosing = (path: string, pos: number): string => {
        let best: Decl | undefined;
        for (const d of decls) {
            if (d.path !== path || pos < d.node.getFullStart() || pos >= d.node.getEnd()) continue;
            if (!best || d.node.getEnd() - d.node.getFullStart() < best.node.getEnd() - best.node.getFullStart())
                best = d;
        }
        return best ? best.id : `file:${path}`;
    };

    // Declaration a name resolves to, following import aliases and CommonJS shorthand exports.
    const target = (node: ts.Node, path: string): string | undefined => {
        const { checker } = owner(path);
        let symbol = checker.getSymbolAtLocation(node);
        for (let i = 0; symbol && i < 10; i++) {
            if (symbol.flags & ts.SymbolFlags.Alias) {
                symbol = checker.getAliasedSymbol(symbol);
                continue;
            }
            const decl = symbol.declarations?.[0];
            if (decl && ts.isShorthandPropertyAssignment(decl)) {
                symbol = checker.getShorthandAssignmentValueSymbol(decl);
                continue;
            }
            break;
        }
        for (const decl of symbol?.declarations ?? []) {
            const sf = decl.getSourceFile();
            const nameNode = ts.getNameOfDeclaration(decl as ts.Declaration) ?? anonymousName(decl, sf);
            const start = nameNode.getStart(sf);
            const hit = decls.find((d) => d.path === rel(sf.fileName) && d.nameStart === start);
            if (hit) return hit.id;
        }
        return undefined;
    };

    const identifierAt = (sf: ts.SourceFile, pos: number): ts.Node | undefined => {
        const visit = (n: ts.Node): ts.Node | undefined =>
            n.getStart(sf) <= pos && pos < n.getEnd()
                ? ts.isIdentifier(n) || n.kind === ts.SyntaxKind.SuperKeyword
                    ? n
                    : ts.forEachChild(n, visit)
                : undefined;
        return visit(sf);
    };

    const positionOf = (path: string, line: number, text: string, needle: string): number | undefined => {
        const sf = byPath.get(path)!;
        const lineStart = sf.getPositionOfLineAndCharacter(line - 1, 0);
        const lineText = sf.text.slice(lineStart).split("\n")[0]!;
        const at = lineText.indexOf(text);
        if (at < 0) return undefined;
        const inner = text.lastIndexOf(needle);
        return inner < 0 ? undefined : lineStart + at + inner;
    };

    // 4. Imports and re-exports resolve where expected.
    for (const e of expected.edges.filter((e) => e.kind === "imports" || e.kind === "exports")) {
        const sf = byPath.get(e.path)!;
        const resolved = ts.resolveModuleName(e.specifier!, sf.fileName, owner(e.path).options, ts.sys).resolvedModule;
        const label = `${e.kind} ${e.path} "${e.specifier}"`;
        if (e.to.startsWith("external:")) {
            if (e.specifier!.startsWith("node:")) continue; // built-in; the fixture has no @types/node
            if (!resolved?.isExternalLibraryImport) fail(`${label}: expected an external package`);
        } else if (!resolved || `file:${rel(resolved.resolvedFileName)}` !== e.to) {
            fail(`${label}: resolves to ${resolved ? rel(resolved.resolvedFileName) : "nothing"}, expected ${e.to}`);
        }
    }
    for (const u of expected.unresolved.filter((u) => u.kind === "imports" && u.reason !== "dynamic")) {
        const sf = byPath.get(u.path)!;
        const resolved = ts.resolveModuleName(u.specifier, sf.fileName, owner(u.path).options, ts.sys).resolvedModule;
        // A module that exists but is not source is unsupported; one that does not exist is not found.
        const exists = resolved !== undefined || existsSync(resolve(dirname(sf.fileName), u.specifier));
        const source = resolved !== undefined && SOURCE.test(resolved.resolvedFileName);
        const ok = !source && u.reason === (exists ? "unsupported" : "not_found");
        if (!ok)
            fail(
                `unresolved import ${u.path} "${u.specifier}" (${u.reason}) resolves to ${resolved?.resolvedFileName}`,
            );
    }

    // 5. Calls, references and heritage reach the expected declaration from the expected symbol.
    for (const e of expected.edges.filter((e) => !["imports", "exports"].includes(e.kind))) {
        const sf = byPath.get(e.path)!;
        const label = `${e.kind} ${e.from} -> ${e.to} (${e.path}:${e.line})`;
        const isSuper = e.text.startsWith("super(");
        const needle = isSuper ? "super" : e.to.split("#")[1]!.split(".").pop()!;
        const pos = positionOf(e.path, e.line, e.text, needle);
        if (pos === undefined) {
            fail(`${label}: cannot find "${needle}" in "${e.text}"`);
            continue;
        }
        if (enclosing(e.path, pos) !== e.from) fail(`${label}: enclosing symbol is ${enclosing(e.path, pos)}`);
        if (isSuper) {
            const heritage = expected.edges.some((h) => h.kind === "extends" && h.from === e.from && h.to === e.to);
            if (!heritage) fail(`${label}: super call without a matching extends edge`);
            continue;
        }
        const id = identifierAt(sf, pos);
        const got = id && target(id, e.path);
        if (got !== e.to) fail(`${label}: compiler resolves it to ${got ?? "nothing"}`);
        if (!declById.has(e.to)) fail(`${label}: target is not a listed symbol`);
    }

    // 6. Unresolved calls really do not resolve to a project declaration (ambiguity is checked
    //    through its TS2308 diagnostic instead: the compiler silently picks one export).
    for (const u of expected.unresolved.filter((u) => u.kind === "calls" && u.reason !== "ambiguous")) {
        const sf = byPath.get(u.path)!;
        const pos = positionOf(u.path, u.line, u.text, u.specifier);
        const id = pos === undefined ? undefined : identifierAt(sf, pos);
        const got = id && target(id, u.path);
        if (!id) fail(`unresolved call ${u.specifier}: not found on ${u.path}:${u.line}`);
        else if (got) fail(`unresolved call ${u.specifier} resolves to ${got}`);
        if (pos !== undefined && enclosing(u.path, pos) !== u.from)
            fail(`unresolved call ${u.specifier}: enclosing symbol is ${enclosing(u.path, pos)}`);
    }

    // 7. The lists are complete: nothing that a file refers to is missing from them, and they list
    //    nothing else. Both sides are worked out apart from the analyzer (relationship-rules.ts).
    const modules: string[] = [];
    const resolvedUses: string[] = [];
    const unresolvedUses: string[] = [];
    for (const [path, sf] of byPath) {
        const { checker, diagnostics, options } = owner(path);
        const at = (node: ts.Node) => `${path}:${lineOf(sf, node.getStart(sf))}`;
        for (const site of moduleSitesOf(sf, checker)) {
            modules.push(moduleKey({ ...site, at: at(site.node) }));
            const edge = [...expected.edges, ...expected.unresolved].find(
                (e) => e.kind === site.kind && e.specifier === site.specifier && placeOf(e) === at(site.node),
            );
            if (edge) record(site.node, site.kind, edge.from, "to" in edge ? edge.to : edge.specifier, site.typeOnly);
        }
        for (const use of usesOf(sf, checker)) {
            const from = enclosing(path, use.node.getStart(sf));
            const name = use.node.kind === ts.SyntaxKind.SuperKeyword ? baseClass(use.node) : use.node;
            const imported = importOf(use.node, checker);
            const to = name && target(name, path);
            if (imported?.moduleFile && diagnostics.isAmbiguous(rel(imported.moduleFile), imported.name)) {
                record(use.node, use.kind, from, nameWithObjects(use.node).getText(sf));
                unresolvedUses.push(
                    `${use.kind} ${from} -> ? ${nameWithObjects(use.node).getText(sf)} (ambiguous) at ${at(use.node)}`,
                );
            } else if (to) {
                record(use.node, use.kind, from, to);
                resolvedUses.push(`${use.kind} ${from} -> ${to} at ${at(use.node)}`);
            } else if (use.kind === "calls" || use.kind === "references") {
                // Not declared anywhere, or used through an import of a module that does not exist.
                const root = leftmost(use.node);
                const missing = importOf(root, checker)?.specifier;
                const found =
                    missing === undefined
                        ? checker.getSymbolAtLocation(root) !== undefined || !ts.isIdentifier(root)
                        : missing.startsWith("node:") ||
                          existsSync(resolve(dirname(sf.fileName), missing)) ||
                          ts.resolveModuleName(missing, sf.fileName, options, ts.sys).resolvedModule !== undefined;
                if (!found && (use.kind === "calls" || missing === undefined)) {
                    const text = nameWithObjects(use.node).getText(sf);
                    record(use.node, use.kind, from, text);
                    unresolvedUses.push(`${use.kind} ${from} -> ? ${text} (not_found) at ${at(use.node)}`);
                }
            }
        }
    }
    const isModule = (e: { kind: string }) => e.kind === "imports" || e.kind === "exports";
    sameList("module references", modules, [
        ...expected.edges.filter(isModule).map((e) => moduleKey({ ...e, specifier: e.specifier!, at: placeOf(e) })),
        ...expected.unresolved
            .filter(isModule)
            .map((u) => moduleKey({ ...u, computed: u.reason === "dynamic", at: placeOf(u) })),
    ]);
    sameSet(
        "external modules",
        expected.edges.filter((e) => e.to.startsWith("external:")).map((e) => e.to.slice("external:".length)),
        expected.externalModules,
    );
    sameList(
        "calls, references and heritage",
        resolvedUses,
        expected.edges.filter((e) => !isModule(e)).map((e) => `${e.kind} ${e.from} -> ${e.to} at ${placeOf(e)}`),
    );
    sameList(
        "unresolved calls and references",
        unresolvedUses,
        expected.unresolved
            .filter((u) => !isModule(u))
            .map((u) => `${u.kind} ${u.from} -> ? ${u.specifier} (${u.reason}) at ${placeOf(u)}`),
    );
    // Every module reference comes from its file, whatever is around it.
    for (const e of [...expected.edges, ...expected.unresolved].filter(isModule)) {
        if (e.from !== `file:${e.path}`) fail(`${e.kind} at ${placeOf(e)}: it comes from ${e.from}, not its file`);
    }
    return locations;
}

/** An anonymous default export is named by its `default` keyword. */
function anonymousName(decl: ts.Node, sf: ts.SourceFile): ts.Node {
    return (
        decl
            .getChildren(sf)
            .flatMap((c) => [c, ...c.getChildren(sf)])
            .find((c) => c.kind === ts.SyntaxKind.DefaultKeyword) ?? decl
    );
}

function placeOf(entry: { path: string; line: number }): string {
    return `${entry.path}:${entry.line}`;
}

function moduleKey(site: {
    kind: string;
    specifier: string;
    at: string;
    typeOnly?: boolean;
    computed?: boolean;
}): string {
    const flags = `${site.typeOnly ? " (type only)" : ""}${site.computed ? " (computed)" : ""}`;
    return `${site.kind} "${site.specifier}" at ${site.at}${flags}`;
}

/** The base class that `super(…)` calls. */
function baseClass(node: ts.Node): ts.Node | undefined {
    const owner = ts.findAncestor(node, ts.isClassLike);
    const base = owner?.heritageClauses?.find((h) => h.token === ts.SyntaxKind.ExtendsKeyword)?.types[0]?.expression;
    return base && ts.isPropertyAccessExpression(base) ? base.name : base;
}

/** `a.b` for the name `b` in `a.b.c`, and the name itself if nothing is in front of it. */
function nameWithObjects(node: ts.Node): ts.Node {
    return ts.isPropertyAccessExpression(node.parent) && node.parent.name === node ? node.parent : node;
}

/** The name that `a.b.c` starts with. */
function leftmost(node: ts.Node): ts.Node {
    let current = nameWithObjects(node);
    while (ts.isPropertyAccessExpression(current)) current = current.expression;
    return current;
}

/** The module and the exported name that an imported name stands for. */
function importOf(node: ts.Node, checker: ts.TypeChecker) {
    const access = nameWithObjects(node);
    const member = ts.isPropertyAccessExpression(access) && access.name === node ? access : undefined;
    const declared = checker.getSymbolAtLocation(member?.expression ?? node)?.declarations?.[0];
    if (member && (!declared || !ts.isNamespaceImport(declared))) return undefined;
    const declaration = declared && ts.findAncestor(declared, ts.isImportDeclaration);
    if (!declared || !declaration || !ts.isStringLiteral(declaration.moduleSpecifier)) return undefined;
    const name =
        member?.name.text ?? (ts.isImportSpecifier(declared) ? (declared.propertyName ?? declared.name).text : "");
    const target = checker.getSymbolAtLocation(declaration.moduleSpecifier);
    const moduleFile = target?.declarations?.find(ts.isSourceFile)?.fileName;
    return { specifier: declaration.moduleSpecifier.text, name, moduleFile };
}

// Guard the checker itself against two otherwise silent comparison errors.
function checkDiagnosticIdentity(): void {
    const sample = new FixtureDiagnostics();
    sample.record("a.ts", 1, 2, 2304, "");
    sample.record("a.ts", 1, 2, 2304, ""); // same site from a second project
    sample.record("a.ts", 1, 9, 2304, "");
    sameList("diagnostic identity", [...sample.sites.values()], ["a.ts:1 TS2304", "a.ts:1 TS2304"]);
    sample.record("index.ts", 2, 12, 2308, "already exported a member named 'format'");
    if (!sample.isAmbiguous("index.ts", "format") || sample.isAmbiguous("other.ts", "format"))
        fail("ambiguous export must be scoped to its declaring module");
}

// Two programs use the same paths, but only one barrel has conflicting exports.
function checkProgramAmbiguity(): void {
    const owners = new Map<string, Owner>();
    for (const conflict of [false, true]) {
        const entry = conflict ? "/conflict.ts" : "/clean.ts";
        const sources = new Map([
            [entry, 'import * as ns from "./index"; ns.format();'],
            ["/index.ts", 'export * from "./a"; export * from "./b";'],
            ["/a.ts", "export function format() {}"],
            ["/b.ts", conflict ? "export function format() {}" : "export const other = 1;"],
        ]);
        const options = {
            noLib: true,
            types: [],
            module: ts.ModuleKind.ESNext,
            moduleResolution: ts.ModuleResolutionKind.Bundler,
        };
        const host = ts.createCompilerHost(options);
        host.getCurrentDirectory = () => "/";
        host.directoryExists = (path) => path === "/";
        host.fileExists = (path) => sources.has(path);
        host.readFile = (path) => sources.get(path);
        registerProgram(ts.createProgram([entry], options, host), owners, (path) => path);
    }
    for (const path of ["/clean.ts", "/conflict.ts"]) {
        const { sf, checker, diagnostics } = owners.get(path)!;
        const call = usesOf(sf, checker).find((use) => use.kind === "calls");
        const imported = call && importOf(call.node, checker);
        if (
            imported?.moduleFile !== "/index.ts" ||
            imported.name !== "format" ||
            diagnostics.isAmbiguous(imported.moduleFile, imported.name) !== (path === "/conflict.ts")
        )
            fail("namespace ambiguity must follow the module in its own program");
    }
}

checkDiagnosticIdentity();
checkProgramAmbiguity();
const fixtures = readdirSync(fixturesDir, { withFileTypes: true })
    .filter((d) => d.isDirectory() && !NOT_FIXTURES.has(d.name))
    .map((d) => d.name)
    .sort();
if (fixtures.length === 0) {
    console.error(`no fixtures under ${fixturesDir}`);
    process.exit(1);
}
const incomplete = fixtures.filter((name) => !existsSync(join(fixturesDir, name, "expected.json")));
if (incomplete.length > 0) {
    console.error(`every folder under tests/fixtures is a fixture and needs expected.json: ${incomplete.join(", ")}`);
    process.exit(1);
}
if (process.argv[2] === "--locations") {
    const name = process.argv[3];
    if (!name || !fixtures.includes(name)) throw new Error("Expected a known fixture name");
    console.log(JSON.stringify(checkFixture(name)));
} else {
    for (const name of fixtures) {
        const before = problems;
        console.log(`fixture ${name}`);
        checkFixture(name);
        console.log(
            problems === before ? "  ✓ agrees with TypeScript " + ts.version : `  ${problems - before} problem(s)`,
        );
    }
}
process.exitCode = problems === 0 ? 0 : 1;
