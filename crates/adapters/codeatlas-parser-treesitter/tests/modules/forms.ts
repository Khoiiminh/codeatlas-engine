import type { A } from "./a";
import { type B, c } from "./b";
import d = require("./d");
import type e = require("./e");
export type { F } from "./f";
export * as g from "./g";
export * from "./star";
export { default } from './p';
import "./side\x2Deffect";
import type from "./named-type";
const h = require("./h");
const i = import(`./i`);
const j = import(`./j/${c}`);
const name = "./k";
const k = import(name);
export default function load() {
    return import("./later").then((m) => require("./inner"));
}
namespace Inside {
    import l = require("./in-namespace");
}
declare module "ambient" {
    import m from "./in-ambient-module";
    let n: import("./in-ambient-type").N;
}
