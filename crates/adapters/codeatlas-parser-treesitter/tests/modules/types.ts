type K = typeof import("./k");
let l: import("./l").L;
let a = x as import("./a").A;
let b = x satisfies import("./b").B;
function c(arg: import("./arg").Arg): import("./c").C {
    return null!;
}
class D implements E<import("./d").T> {}
interface F extends H<import("./f").T> {
    member: import("./member").M;
}
let assertion = <import("./h").H>x;
const value = import("./value");
let asValue = import("./as-value") as Promise<import("./as-type").T>;
function generic<T = import("./default").D>() {}
declare const ambient: typeof import("./ambient");
type Alias = import("./alias").T;
function isP(x: unknown): x is import("./predicate").P {
    return true;
}
function assertQ(x: unknown): asserts x is import("./asserts").Q {}
