const a = require("./a", options);
const b = require(/* comment */ './b');
import("./c", { with: { type: "json" } });
const d = require(`./d`);
const e = `./not-a-site`;
console.log(import.meta.url);
const g = require("./g\u{2e}js"), h = (import(("./h")));
const i = require(name);
const j = require();
module.exports = { a, b, d, g, h, i, j };
const nested = require(require("./outer"));
function later() {
    return require("./in-function").value;
}
