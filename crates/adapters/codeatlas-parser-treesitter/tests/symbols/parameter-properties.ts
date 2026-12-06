class Base {
    constructor(protected e: number) {}
}
class Each extends Base {
    constructor(
        public a: number,
        private b: number,
        protected c: number,
        readonly d: number,
        override e: number,
        f: number,
    ) {
        super(e);
    }
}
