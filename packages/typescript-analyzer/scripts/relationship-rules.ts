// What one source file refers to, worked out from the compiler's syntax tree and type checker for
// check-fixtures.ts. It follows the conventions in tests/fixtures/README.md.
//
// It deliberately shares no code with the analyzer in src/, whose results the golden files also
// check. A rule that one of them gets wrong then shows up as a difference, and a relationship that
// both the analyzer and a golden file lack is still found here (ADR-0017).

import ts from "typescript";

export interface ModuleSite {
    kind: "imports" | "exports";
    /** The specifier, or the text of an expression that is computed at run time. */
    specifier: string;
    node: ts.Node;
    typeOnly: boolean;
    computed: boolean;
}

export interface Use {
    kind: "calls" | "references" | "extends" | "implements";
    /** The name that is used, or `super` in `super(…)`. */
    node: ts.Node;
}

/** `declare module "x" { … }` describes another module, so what it names is not used here. */
function describesAnotherModule(node: ts.Node): boolean {
    return ts.isModuleDeclaration(node) && ts.isStringLiteral(node.name);
}

/** A call of the CommonJS loader, not of a function that the project happens to name `require`. */
function isLoaderCall(node: ts.Node, checker: ts.TypeChecker): node is ts.CallExpression {
    if (!ts.isCallExpression(node) || !ts.isIdentifier(node.expression) || node.arguments.length !== 1) return false;
    const declared = checker.getSymbolAtLocation(node.expression)?.valueDeclaration;
    return node.expression.text === "require" && (!declared || declared.getSourceFile().isDeclarationFile);
}

function isImportCall(node: ts.Node): node is ts.CallExpression {
    return ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword;
}

/** Every module that the file names, in document order. */
export function moduleSitesOf(sf: ts.SourceFile, checker: ts.TypeChecker): ModuleSite[] {
    const sites: ModuleSite[] = [];
    const add = (kind: ModuleSite["kind"], node: ts.Node, typeOnly: boolean): void => {
        const computed = !ts.isStringLiteralLike(node);
        sites.push({ kind, node, typeOnly, computed, specifier: computed ? node.getText(sf) : node.text });
    };
    const visit = (node: ts.Node): void => {
        if (describesAnotherModule(node)) return;
        if (ts.isImportDeclaration(node)) {
            add("imports", node.moduleSpecifier, node.importClause?.phaseModifier === ts.SyntaxKind.TypeKeyword);
        } else if (ts.isImportEqualsDeclaration(node) && ts.isExternalModuleReference(node.moduleReference)) {
            add("imports", node.moduleReference.expression, node.isTypeOnly);
        } else if (ts.isExportDeclaration(node) && node.moduleSpecifier) {
            add("exports", node.moduleSpecifier, node.isTypeOnly);
        } else if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) {
            add("imports", node.argument.literal, true);
        } else if ((isImportCall(node) || isLoaderCall(node, checker)) && node.arguments[0]) {
            add("imports", node.arguments[0], false);
        }
        ts.forEachChild(node, visit);
    };
    visit(sf);
    return sites;
}

/** `module.exports = …`, `module.exports.x = …` and `exports.x = …` are export lists. */
function isCommonJsExport(node: ts.Node): node is ts.BinaryExpression {
    return (
        ts.isBinaryExpression(node) &&
        node.operatorToken.kind === ts.SyntaxKind.EqualsToken &&
        /^(module\.exports(\.\w+)?|exports\.\w+)$/.test(node.left.getText())
    );
}

/** Every name that the file calls, uses as a value or inherits from, in document order. */
export function usesOf(sf: ts.SourceFile, checker: ts.TypeChecker): Use[] {
    const uses: Use[] = [];
    const is = (node: ts.Node, flags: ts.SymbolFlags): boolean => {
        const symbol = checker.getSymbolAtLocation(node);
        const target = symbol && symbol.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(symbol) : symbol;
        return target !== undefined && (target.flags & flags) !== 0;
    };
    // The object of `object.member` is not a use, unless it is an enum: reading a member is not a
    // reference, and only a call through it is recorded. Any other expression there is visited.
    const object = (expression: ts.Expression): void => {
        const name = ts.isPropertyAccessExpression(expression) ? expression.name : expression;
        if (!ts.isIdentifier(name)) visit(expression);
        else if (is(name, ts.SymbolFlags.Enum)) uses.push({ kind: "references", node: name });
        else if (ts.isPropertyAccessExpression(expression)) object(expression.expression);
    };
    const callee = (expression: ts.Expression): void => {
        const called = ts.skipPartiallyEmittedExpressions(expression);
        if (ts.isParenthesizedExpression(called) || ts.isNonNullExpression(called)) {
            callee(called.expression);
        } else if (ts.isPropertyAccessExpression(called)) {
            uses.push({ kind: "calls", node: called.name });
            object(called.expression);
        } else if (ts.isIdentifier(called) || called.kind === ts.SyntaxKind.SuperKeyword) {
            uses.push({ kind: "calls", node: called });
        } else {
            visit(called);
        }
    };
    const heritage = (clause: ts.HeritageClause): void => {
        const kind = clause.token === ts.SyntaxKind.ExtendsKeyword ? "extends" : "implements";
        for (const { expression } of clause.types) {
            if (ts.isIdentifier(expression)) uses.push({ kind, node: expression });
            else if (ts.isPropertyAccessExpression(expression)) uses.push({ kind, node: expression.name });
            else visit(expression);
        }
    };
    const visit = (node: ts.Node): void => {
        if (
            describesAnotherModule(node) ||
            ts.isImportDeclaration(node) ||
            ts.isImportEqualsDeclaration(node) ||
            ts.isExportDeclaration(node) ||
            ts.isTypeAliasDeclaration(node) ||
            ts.isJsxClosingElement(node) ||
            (ts.isExportAssignment(node) && ts.isIdentifier(node.expression))
        ) {
            return;
        }
        if (ts.isHeritageClause(node)) return heritage(node);
        if (ts.isTypeNode(node)) return;
        if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
            if (!isImportCall(node) && !isLoaderCall(node, checker)) callee(node.expression);
            return node.arguments?.forEach(visit);
        }
        if (ts.isTaggedTemplateExpression(node)) {
            callee(node.tag);
            return visit(node.template);
        }
        if (ts.isDecorator(node) && !ts.isCallExpression(node.expression)) return callee(node.expression);
        if (isCommonJsExport(node)) {
            if (ts.isIdentifier(node.right)) return;
            if (!ts.isObjectLiteralExpression(node.right)) return visit(node.right);
            for (const property of node.right.properties) {
                const listed = ts.isPropertyAssignment(property) && ts.isIdentifier(property.initializer);
                if (!listed && !ts.isShorthandPropertyAssignment(property)) visit(property);
            }
            return;
        }
        if (ts.isPropertyAccessExpression(node)) {
            // `ns.value` uses `value`.
            if (!is(node.expression, ts.SymbolFlags.Module)) return object(node.expression);
            uses.push({ kind: "references", node: node.name });
            return;
        }
        if (ts.isShorthandPropertyAssignment(node)) {
            uses.push({ kind: "references", node: node.name });
            return;
        }
        if (ts.isIdentifier(node)) {
            uses.push({ kind: "references", node });
            return;
        }
        // The names that a node declares, and labels, are not uses.
        const own = node as { name?: ts.Node; propertyName?: ts.Node; label?: ts.Node };
        ts.forEachChild(node, (child) => {
            if (child !== own.name && child !== own.propertyName && child !== own.label) visit(child);
            else if (ts.isComputedPropertyName(child)) visit(child.expression);
            else if (ts.isObjectBindingPattern(child) || ts.isArrayBindingPattern(child)) visit(child);
        });
    };
    visit(sf);
    return uses;
}
