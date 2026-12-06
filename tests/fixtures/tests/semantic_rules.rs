//! ENG-04 rules that the FND-04 fixtures do not contain, end to end (scan, parse, resolve,
//! link). Each case is a small repository; its relationships are listed exhaustively, as
//! `kind from -> to @line`, with `symbol:` dropped from ids. The conventions are in
//! `tests/fixtures/README.md` and `packages/typescript-analyzer/src/analysis/references.ts`.

mod semantic_support;

use std::fs;

use codeatlas_core::RelationTarget;
use semantic_support::{analyse, analyzer};

/// Every relationship of the repository `root` in a folder that holds `files`, sorted; `None`
/// if the analyzer cannot run here (outside CI).
fn relationships_of(root: &str, files: &[(&str, &str)]) -> Option<Vec<String>> {
    let resolver = analyzer()?;
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    }
    let report = analyse(&dir.path().join(root), &resolver);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let short = |id: String| id.trim_start_matches("symbol:").to_string();
    let mut out: Vec<String> = report
        .relationships
        .iter()
        .map(|r| {
            let line = r.location.range.start().line + 1;
            let target = match &r.target {
                RelationTarget::Resolved(to) => short(to.id()),
                RelationTarget::Unresolved { specifier, reason } => {
                    format!("? {specifier} ({reason})")
                }
            };
            let type_only = if r.type_only { " (type only)" } else { "" };
            format!(
                "{} {} -> {target} @{line}{type_only}",
                r.kind,
                short(r.from.id())
            )
        })
        .collect();
    out.sort();
    Some(out)
}

fn assert_relationships(files: &[(&str, &str)], expected: &[&str]) {
    assert_relationships_in("", files, expected);
}

fn assert_relationships_in(root: &str, files: &[(&str, &str)], expected: &[&str]) {
    let Some(got) = relationships_of(root, files) else {
        return;
    };
    let mut want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn member_reads_and_export_lists_are_not_references() {
    assert_relationships(
        &[(
            "a.ts",
            r#"export const LIMIT = 3;
export class Box {
    size = 1;
    static make() { return new Box(); }
}
export function useBox(b: Box) {
    return b.size + LIMIT + Box.make().size;
}
export default useBox;
export { LIMIT as MAX };
"#,
        )],
        &[
            "calls a.ts#Box.make -> a.ts#Box @4",
            "references a.ts#useBox -> a.ts#LIMIT @7",
            "calls a.ts#useBox -> a.ts#Box.make @7",
        ],
    );
}

#[test]
fn calls_and_references_inside_the_arguments_of_new_are_found() {
    assert_relationships(
        &[(
            "a.ts",
            r#"export function helper() { return 1; }
export class Other {}
export class Box { constructor(a: unknown, b?: unknown) {} }
export const box = new Box(helper(), Other);
export const nested = new Box(new Box(helper()));
"#,
        )],
        &[
            "calls a.ts#box -> a.ts#Box @4",
            "calls a.ts#box -> a.ts#helper @4",
            "references a.ts#box -> a.ts#Other @4",
            "calls a.ts#nested -> a.ts#Box @5",
            "calls a.ts#nested -> a.ts#Box @5",
            "calls a.ts#nested -> a.ts#helper @5",
        ],
    );
}

#[test]
fn tagged_templates_are_calls_and_labels_are_nothing() {
    assert_relationships(
        &[(
            "a.ts",
            r#"export function tag(strings: TemplateStringsArray, value?: unknown) { return value; }
export function helper() { return 1; }
export const text = tag`a ${helper()} b`;
export function loop() {
    outer: for (;;) {
        for (;;) {
            if (text) continue outer;
            break outer;
        }
    }
}
"#,
        )],
        &[
            "calls a.ts#text -> a.ts#tag @3",
            "calls a.ts#text -> a.ts#helper @3",
            "references a.ts#loop -> a.ts#text @7",
        ],
    );
}

#[test]
fn a_jsx_element_is_one_reference_however_it_is_closed() {
    assert_relationships(
        &[(
            "a.tsx",
            r#"export function Badge(props: { children?: unknown }) { return null; }
export const paired = <Badge>new</Badge>;
export const closed = <Badge />;
"#,
        )],
        &[
            "references a.tsx#paired -> a.tsx#Badge @2",
            "references a.tsx#closed -> a.tsx#Badge @3",
        ],
    );
}

#[test]
fn a_tag_with_a_hyphen_is_a_custom_element_not_a_reference() {
    assert_relationships(
        &[(
            "a.tsx",
            "export const a = <My-Element />;
export const b = <my-element />;
",
        )],
        &[],
    );
}

#[test]
fn a_property_with_only_a_setter_can_be_called() {
    assert_relationships(
        &[(
            "a.ts",
            r#"export class Box {
    set handler(next: () => void) {}
    run() { this.handler(); }
}
"#,
        )],
        &["calls a.ts#Box.run -> a.ts#Box.handler @3"],
    );
}

#[test]
fn a_reference_tries_each_declaration_until_one_is_a_symbol() {
    // The first `run` belongs to a block, so it is no symbol. The second one is.
    assert_relationships(
        &[(
            "a.ts",
            "for (var run = () => {}; false; ) {}
var run = () => {};
run();
",
        )],
        &["calls file:a.ts -> a.ts#run @3"],
    );
}

#[test]
fn a_parameter_property_is_a_symbol_and_a_plain_parameter_is_not() {
    // `z` is a constructor parameter property, so a symbol (`C.z`); `x` is a plain parameter,
    // so passing it is no reference. A constructor is no symbol, so its body belongs to `C`.
    assert_relationships(
        &[(
            "a.ts",
            "export function keep(n: number) { return n; }
export class C {
    constructor(x: number, public z: number) {
        keep(x);
        keep(z);
    }
}
",
        )],
        &[
            "calls a.ts#C -> a.ts#keep @4",
            "calls a.ts#C -> a.ts#keep @5",
            "references a.ts#C -> a.ts#C.z @5",
        ],
    );
}

#[test]
fn a_project_function_named_require_is_an_ordinary_function() {
    assert_relationships(
        &[(
            "a.js",
            "function require(name) { return name; }\nrequire(\"./not-a-module\");\n",
        )],
        &["calls file:a.js -> a.js#require @2"],
    );
}

#[test]
fn every_call_through_an_import_of_a_missing_module_is_not_found() {
    assert_relationships(
        &[(
            "a.ts",
            r#"import * as lib from "./missing";
import def, { named } from "./gone";
export function run() {
    lib.start();
    def.stop();
    def();
    named();
}
"#,
        )],
        &[
            "imports file:a.ts -> ? ./missing (not_found) @1",
            "imports file:a.ts -> ? ./gone (not_found) @2",
            "calls a.ts#run -> ? lib.start (not_found) @4",
            "calls a.ts#run -> ? def.stop (not_found) @5",
            "calls a.ts#run -> ? def (not_found) @6",
            "calls a.ts#run -> ? named (not_found) @7",
        ],
    );
}

#[test]
fn a_name_that_exists_without_a_declaration_is_not_missing() {
    // A property of a mapped type exists, but nothing declares it, so it is no symbol. It must
    // not be reported as not found, as it was before ADR-0017. `nope` really does not exist.
    assert_relationships(
        &[
            (
                "tsconfig.json",
                r#"{ "compilerOptions": { "module": "commonjs", "esModuleInterop": true, "jsx": "preserve" } }"#,
            ),
            (
                "api.ts",
                "declare const api: Record<'run' | 'Box', () => null>;
export = api;
",
            ),
            (
                "mid.ts",
                "export { run } from \"./api\";
",
            ),
            (
                "a.tsx",
                r#"import { run, run as renamed, Box } from "./api";
import { run as reexported } from "./mid";
import { nope } from "./api";
run(); renamed(); reexported();
export const read = run;
export const element = <Box />;
nope();
"#,
            ),
        ],
        &[
            "exports file:mid.ts -> file:api.ts @1",
            "imports file:a.tsx -> file:api.ts @1",
            "imports file:a.tsx -> file:mid.ts @2",
            "imports file:a.tsx -> file:api.ts @3",
            "calls file:a.tsx -> ? nope (not_found) @7",
        ],
    );
}

#[test]
fn heritage_edges_join_project_symbols_only() {
    assert_relationships(
        &[(
            "a.ts",
            r#"import { Base, type Named } from "./missing";
import { Other } from "some-package";
export class A extends Base implements Named {}
export class B extends Other {}
export class C extends Error {}
export interface D extends Named {}
"#,
        )],
        &[
            "imports file:a.ts -> ? ./missing (not_found) @1",
            "imports file:a.ts -> external:some-package @2",
        ],
    );
}

#[test]
fn a_named_member_of_an_object_literal_is_not_called_through_it() {
    // Only a shorthand member (`{ handler }`) reaches the function; see `routes` below.
    assert_relationships(
        &[(
            "a.ts",
            r#"export function realRun() {}
const handlers = { run: realRun };
handlers.run();
"#,
        )],
        &["references a.ts#handlers -> a.ts#realRun @2"],
    );
}

#[test]
fn declaration_files_stand_for_the_javascript_module_of_their_own_kind() {
    assert_relationships(
        &[
            ("esm.mjs", "export function f() {}\n"),
            ("esm.d.mts", "export declare function f(): void;\n"),
            ("common.cjs", "exports.g = function () {};\n"),
            ("common.d.cts", "export declare function g(): void;\n"),
            // Neither file of this pair may be taken for the other kind of module.
            ("esm.js", "export function other() {}\n"),
            (
                "main.mts",
                "import { f } from \"./esm.mjs\";\nimport { g } from \"./common.cjs\";\nf(); g();\n",
            ),
        ],
        &[
            "imports file:main.mts -> file:esm.mjs @1",
            "imports file:main.mts -> file:common.cjs @2",
        ],
    );
}

#[test]
fn a_declaration_file_stands_for_its_js_file_and_otherwise_for_its_jsx_file() {
    let declaration = "export declare function f(): void;
";
    let source = "export function f() {}
";
    assert_relationships(
        &[
            ("only-jsx.jsx", source),
            ("only-jsx.d.ts", declaration),
            ("both.js", source),
            ("both.jsx", source),
            ("both.d.ts", declaration),
            (
                "main.ts",
                "import { f } from \"./only-jsx\";
import { f as g } from \"./both\";
",
            ),
        ],
        &[
            "imports file:main.ts -> file:only-jsx.jsx @1",
            "imports file:main.ts -> file:both.js @2",
        ],
    );
}

// The project model (ADR-0015).

#[test]
fn an_alias_that_leads_nowhere_is_not_found_and_other_names_are_packages() {
    assert_relationships(
        &[
            (
                "tsconfig.json",
                r##"{ "compilerOptions": { "paths": {
    "lib/*": ["./src/lib/*"],
    "exact": ["./src/nothing"],
    "pre/*/post": ["./src/*"]
} }, "include": ["src"] }"##,
            ),
            ("src/lib/found.ts", "export const found = 1;\n"),
            (
                "src/a.ts",
                r#"import "lib/found";
import "lib/missing";
import "exact";
import "pre/x/post";
import "pre/x/other";
import "library";
"#,
            ),
        ],
        &[
            "imports file:src/a.ts -> file:src/lib/found.ts @1",
            "imports file:src/a.ts -> ? lib/missing (not_found) @2",
            "imports file:src/a.ts -> ? exact (not_found) @3",
            "imports file:src/a.ts -> ? pre/x/post (not_found) @4",
            "imports file:src/a.ts -> external:pre/x/other @5",
            "imports file:src/a.ts -> external:library @6",
        ],
    );
}

#[test]
fn a_file_specifier_is_never_looked_up() {
    // `file:` specifiers are not_found, whatever exists (tests/fixtures/README.md, "Unresolved").
    // A file is written at `file:x.json`: on Linux and macOS a file of that name, on Windows a
    // stream of a file called `file`. Neither is source, and both exist for a lookup by path.
    assert_relationships(
        &[
            ("file:x.json", "{}\n"),
            ("b.ts", "export {};\n"),
            ("a.ts", "import \"file:x.json\";\nimport \"file:./b.ts\";\n"),
        ],
        &[
            "imports file:a.ts -> ? file:x.json (not_found) @1",
            "imports file:a.ts -> ? file:./b.ts (not_found) @2",
        ],
    );
}

#[test]
fn a_file_belongs_to_the_nearest_configuration_that_includes_it() {
    let alias = |folder: &str, include: &str| {
        format!(
            r#"{{ "compilerOptions": {{ "paths": {{ "@x/*": ["./{folder}/*"] }} }}, "include": ["{include}"] }}"#
        )
    };
    let (root, package) = (alias("shared", "**/scripts"), alias("src", "src"));
    let import = "import \"@x/util\";\n";
    assert_relationships(
        &[
            ("tsconfig.json", &root),
            ("pkg/tsconfig.json", &package),
            ("shared/util.ts", "export {};\n"),
            ("pkg/src/util.ts", "export {};\n"),
            // The package's configuration includes this one,
            ("pkg/src/a.ts", import),
            // but not this one, so the search goes on to the root.
            ("pkg/scripts/run.ts", import),
        ],
        &[
            "imports file:pkg/src/a.ts -> file:pkg/src/util.ts @1",
            "imports file:pkg/scripts/run.ts -> file:shared/util.ts @1",
        ],
    );
}

#[test]
fn a_configuration_above_the_repository_is_never_used() {
    assert_relationships_in(
        "repo",
        &[
            (
                "tsconfig.json",
                r#"{ "compilerOptions": { "paths": { "@lib/*": ["./repo/src/*"] } }, "include": ["repo"] }"#,
            ),
            ("repo/src/lib.ts", "export const lib = 1;\n"),
            ("repo/src/a.ts", "import \"@lib/lib\";\n"),
        ],
        &["imports file:src/a.ts -> external:@lib/lib @1"],
    );
}

#[test]
fn configurations_that_reference_each_other_are_followed_once() {
    let project = |other: &str| {
        format!(
            r#"{{ "compilerOptions": {{ "composite": true }}, "include": ["."], "references": [{{ "path": "../{other}" }}] }}"#
        )
    };
    let (a, b) = (project("b"), project("a"));
    assert_relationships(
        &[
            (
                "tsconfig.json",
                r#"{ "files": [], "references": [{ "path": "./a" }, { "path": "./b" }] }"#,
            ),
            ("a/tsconfig.json", &a),
            ("b/tsconfig.json", &b),
            ("a/a.ts", "import \"./other\";\n"),
            ("a/other.ts", "export {};\n"),
            ("b/b.ts", "export {};\n"),
            // Neither includes this file, so the search follows the whole cycle.
            ("c.ts", "import \"./a/other\";\n"),
        ],
        &[
            "imports file:a/a.ts -> file:a/other.ts @1",
            "imports file:c.ts -> file:a/other.ts @1",
        ],
    );
}

#[test]
fn a_configuration_that_includes_nothing_is_not_a_problem() {
    // The helper checks that there are no problems.
    assert_relationships(
        &[
            ("tsconfig.json", r#"{ "include": ["src"] }"#),
            ("k.ts", "import \"./l\";\n"),
            ("l.ts", "export {};\n"),
        ],
        &["imports file:k.ts -> file:l.ts @1"],
    );
}

#[test]
fn qualified_names_reach_namespace_members_and_enum_reads_reach_the_enum() {
    assert_relationships(
        &[
            (
                "shapes.ts",
                r#"export namespace Geometry {
    export function area(r: number) { return r * r; }
    export const PI = 3.14;
}
export enum Color { Red, Green }
"#,
            ),
            (
                "use.ts",
                r#"import * as shapes from "./shapes";
import { Geometry, Color } from "./shapes";
export function paint() {
    shapes.Geometry.area(2);
    const c = Color.Red;
    return Geometry.PI + c;
}
"#,
            ),
        ],
        &[
            "imports file:use.ts -> file:shapes.ts @1",
            "imports file:use.ts -> file:shapes.ts @2",
            "calls use.ts#paint -> shapes.ts#Geometry.area @4",
            "references use.ts#paint -> shapes.ts#Color @5",
            "references use.ts#paint -> shapes.ts#Geometry.PI @6",
        ],
    );
}

#[test]
fn every_kind_of_module_target() {
    assert_relationships(
        &[
            ("types.ts", "export type T = number;\n"),
            ("side.ts", "console.log(1);\n"),
            ("data.json", "{ \"a\": 1 }\n"),
            ("legacy.js", "export function helper() {}\n"),
            ("legacy.d.ts", "export declare function helper(): void;\n"),
            ("utils.ts", "export const u = 1;\n"),
            ("lazy.ts", "export const l = 1;\n"),
            (
                "a.ts",
                r#"import type { T } from "./types";
import "./side";
import data from "./data.json";
import { x } from "./missing";
import React, { useState } from "react";
import fs from "node:fs";
import { y } from "@/missing-alias";
import { helper } from "./legacy";
export * as utils from "./utils";
export const lazy = () => import("./lazy");
export const page = (n: string) => import(`./pages/${n}`);
export type U = typeof import("./types");
x(); helper(); React.createElement("div"); fs.readFileSync(data); useState(0);
"#,
            ),
        ],
        &[
            "imports file:a.ts -> file:types.ts @1 (type only)",
            "imports file:a.ts -> file:side.ts @2",
            "imports file:a.ts -> ? ./data.json (unsupported) @3",
            "imports file:a.ts -> ? ./missing (not_found) @4",
            "imports file:a.ts -> external:react @5",
            "imports file:a.ts -> external:node:fs @6",
            "imports file:a.ts -> ? @/missing-alias (not_found) @7",
            // The declaration file stands for its JavaScript source. A call reaches the
            // declaration file, which is not scanned, so `helper()` is not a relationship.
            "imports file:a.ts -> file:legacy.js @8",
            "exports file:a.ts -> file:utils.ts @9",
            "imports file:a.ts -> file:lazy.ts @10",
            "imports file:a.ts -> ? `./pages/${n}` (dynamic) @11",
            "imports file:a.ts -> file:types.ts @12 (type only)",
            // A name imported from a missing module is not found; names from packages and
            // JSON modules are not project symbols.
            "calls file:a.ts -> ? x (not_found) @13",
        ],
    );
}

#[test]
fn commonjs_exports_reach_their_functions() {
    assert_relationships(
        &[
            (
                "lib.cjs",
                r#"function parse(t) { return t; }
function format(v) { return String(v); }
exports.parse = parse;
module.exports.format = format;
"#,
            ),
            (
                "single.cjs",
                "function start() {}\nmodule.exports = start;\n",
            ),
            (
                "use.mjs",
                r#"import { parse, format } from "./lib.cjs";
import start from "./single.cjs";
parse("x");
format(1);
start();
"#,
            ),
        ],
        &[
            "imports file:use.mjs -> file:lib.cjs @1",
            "imports file:use.mjs -> file:single.cjs @2",
            "calls file:use.mjs -> lib.cjs#parse @3",
            "calls file:use.mjs -> lib.cjs#format @4",
            "calls file:use.mjs -> single.cjs#start @5",
        ],
    );
}

#[test]
fn export_star_ambiguity_needs_two_different_declarations() {
    assert_relationships(
        &[
            ("a.ts", "export function same() {}\n"),
            (
                "b.ts",
                "export function same() {}\nexport function other() {}\n",
            ),
            ("c.ts", "export { same } from \"./a\";\n"),
            (
                "both.ts",
                "export * from \"./a\";\nexport * from \"./b\";\n",
            ),
            (
                "diamond.ts",
                "export * from \"./a\";\nexport * from \"./c\";\n",
            ),
            (
                "local.ts",
                "export * from \"./a\";\nexport * from \"./b\";\nexport function same() {}\n",
            ),
            (
                "use.ts",
                r#"import { same as s1, other } from "./both";
import { same as s2 } from "./diamond";
import { same as s3 } from "./local";
import * as all from "./both";
s1(); other(); s2(); s3(); all.same(); all.other();
"#,
            ),
        ],
        &[
            "exports file:both.ts -> file:a.ts @1",
            "exports file:both.ts -> file:b.ts @2",
            "exports file:c.ts -> file:a.ts @1",
            "exports file:diamond.ts -> file:a.ts @1",
            "exports file:diamond.ts -> file:c.ts @2",
            "exports file:local.ts -> file:a.ts @1",
            "exports file:local.ts -> file:b.ts @2",
            "imports file:use.ts -> file:both.ts @1",
            "imports file:use.ts -> file:diamond.ts @2",
            "imports file:use.ts -> file:local.ts @3",
            "imports file:use.ts -> file:both.ts @4",
            "calls file:use.ts -> ? s1 (ambiguous) @5",
            "calls file:use.ts -> b.ts#other @5",
            // Both `export *` sources lead to the same declaration: not ambiguous.
            "calls file:use.ts -> a.ts#same @5",
            // A module's own export wins over `export *`.
            "calls file:use.ts -> local.ts#same @5",
            // The same rule through a namespace import.
            "calls file:use.ts -> ? all.same (ambiguous) @5",
            "calls file:use.ts -> b.ts#other @5",
        ],
    );
}

#[test]
fn decorators_mixins_and_super_members() {
    assert_relationships(
        &[
            (
                "base.ts",
                r#"export class Base { greet() { return "hi"; } }
export interface Named { name: string }
export function mixin<T>(B: T): T { return B; }
export function track(target: unknown, context?: unknown) {}
export const TOKEN = "token";
"#,
            ),
            (
                "impl.ts",
                r#"import { Base, type Named, mixin, track, TOKEN } from "./base";
@track
export class Impl extends Base implements Named {
    name = TOKEN;
    hello() { return super.greet(); }
}
export class Mixed extends mixin(Base) {}
"#,
            ),
        ],
        &[
            "imports file:impl.ts -> file:base.ts @1",
            "calls impl.ts#Impl -> base.ts#track @2",
            "extends impl.ts#Impl -> base.ts#Base @3",
            "implements impl.ts#Impl -> base.ts#Named @3",
            "references impl.ts#Impl.name -> base.ts#TOKEN @4",
            "calls impl.ts#Impl.hello -> base.ts#Base.greet @5",
            // A computed base class is not a heritage edge; the call and its argument are.
            "calls impl.ts#Mixed -> base.ts#mixin @7",
            "references impl.ts#Mixed -> base.ts#Base @7",
        ],
    );
}

#[test]
fn shorthand_properties_instantiations_and_undeclared_names() {
    assert_relationships(
        &[
            (
                "a.ts",
                "export function handler() {}\nexport function make<T>(): T[] { return []; }\n",
            ),
            (
                "b.ts",
                r#"import { handler, make } from "./a";
export const routes = { handler };
export const factory = make<string>;
export function run() {
    missingFn();
    return missingValue;
}
export function go() { return routes.handler(); }
"#,
            ),
        ],
        &[
            "imports file:b.ts -> file:a.ts @1",
            "references b.ts#routes -> a.ts#handler @2",
            "references b.ts#factory -> a.ts#make @3",
            "calls b.ts#run -> ? missingFn (not_found) @5",
            "references b.ts#run -> ? missingValue (not_found) @6",
            // A call through a shorthand member reaches the function it names.
            "calls b.ts#go -> a.ts#handler @8",
        ],
    );
}
