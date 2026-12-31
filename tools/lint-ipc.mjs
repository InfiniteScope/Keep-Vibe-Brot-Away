import { readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { parse } from "vue/compiler-sfc";

const registry = "src-tauri/src/lib.rs";
const root = fileURLToPath(new URL("../", import.meta.url));

// Read only the module { path::command, ... } grammar of KVBA's commands! macro.
// A different registration layout needs a new check, not a partial allowlist.
export function registrations(rust) {
  const blocks = [...rust.matchAll(/^\s*\.invoke_handler\s*\(\s*commands!\s*\{([\s\S]*?)^\s*\}\s*\)/gm)];
  if (blocks.length !== 1) throw new Error(registry + ": expected one commands! registration block");
  const names = new Set();
  let body = blocks[0][1].replace(/\/\*[\s\S]*?\*\/|\/\/[^\r\n]*/g, " ").trim();
  while (body) {
    const group = /^\w+\s*\{([^{}]+)\}/.exec(body);
    if (!group) throw new Error(registry + ": unrecognized commands! group near " + body.slice(0, 45));
    for (const item of group[1].split(",")) {
      const path = item.trim().split(/\s*::\s*/);
      if (!path.every(part => /^[a-zA-Z_]\w*$/.test(part))) throw new Error(registry + ": invalid command " + item);
      const name = path.at(-1);
      if (names.has(name)) throw new Error(registry + ": duplicate command " + name);
      names.add(name);
    }
    body = body.slice(group[0].length).trimStart();
  }
  if (!names.size) throw new Error(registry + ": no commands found");
  return names;
}

function scriptText(file, text) {
  if (!file.endsWith(".vue")) return text;
  const { descriptor, errors } = parse(text, { filename: file });
  if (errors.length) throw new Error(file + ": " + errors.join(", "));
  // Vue shares imports between the two script blocks. Mask intervening markup
  // without moving source positions, and keep the blocks separate for ASI.
  const blocks = [descriptor.script, descriptor.scriptSetup].filter(Boolean);
  let script = "";
  for (const block of blocks.sort((a, b) => a.loc.start.offset - b.loc.start.offset)) {
    if (block.src) throw new Error(file + ": external script needs separate IPC checking");
    const gap = text.slice(script.length, block.loc.start.offset).replace(/[^\r\n]/g, " ");
    script += (script ? ";" + gap.slice(1) : gap) + block.content;
  }
  return script;
}

function calls(file, text) {
  const source = ts.createSourceFile("input.ts", text, ts.ScriptTarget.Latest, true);
  const imports = source.statements.filter(s => ts.isImportDeclaration(s) && s.moduleSpecifier.text === "@tauri-apps/api/core");
  if (!imports.length) return [];

  // Bind local symbols only. An unrelated parameter called invoke/read is not a command.
  const opts = { noLib: true, noResolve: true, types: [] };
  const host = ts.createCompilerHost(opts);
  host.getSourceFile = name => name === source.fileName ? source : undefined;
  const program = ts.createProgram([source.fileName], opts, host);
  const syntax = program.getSyntacticDiagnostics(source);
  if (syntax.length) throw new Error(file + ": " + ts.flattenDiagnosticMessageText(syntax[0].messageText, "\n"));
  const checker = program.getTypeChecker();
  const symbol = n => checker.getSymbolAtLocation(n);
  const direct = new Set(), namespaces = new Set(), wrappers = new Set(), forwarded = new Set();
  for (const imp of imports) {
    const names = imp.importClause?.namedBindings;
    if (!names || imp.importClause.isTypeOnly) continue;
    if (ts.isNamespaceImport(names)) namespaces.add(symbol(names.name));
    else for (const item of names.elements) {
      if (!item.isTypeOnly && (item.propertyName ?? item.name).text === "invoke") direct.add(symbol(item.name));
    }
  }
  function isInvoke(expr) {
    if (ts.isIdentifier(expr)) return direct.has(symbol(expr));
    return ts.isPropertyAccessExpression(expr) && expr.name.text === "invoke" && namespaces.has(symbol(expr.expression));
  }

  // The factories in src/lib/api.ts forward their first argument through an inner arrow.
  // Match their structure so a wrapper rename does not silently reduce coverage.
  for (const statement of source.statements) {
    if (!ts.isVariableStatement(statement)) continue;
    for (const decl of statement.declarationList.declarations) {
      const fn = decl.initializer;
      if (!fn || !ts.isArrowFunction(fn) || !fn.parameters.length || !ts.isArrowFunction(fn.body)) continue;
      const call = fn.body.body;
      if (!ts.isCallExpression(call) || !isInvoke(call.expression)) continue;
      const arg = call.arguments[0];
      if (!arg || !ts.isIdentifier(arg) || symbol(arg) !== symbol(fn.parameters[0].name)) continue;
      wrappers.add(symbol(decl.name));
      forwarded.add(call);
    }
  }
  const sites = [];
  function visit(node) {
    if (ts.isCallExpression(node) && !forwarded.has(node) &&
        (isInvoke(node.expression) || (ts.isIdentifier(node.expression) && wrappers.has(symbol(node.expression))))) {
      const arg = node.arguments[0];
      const { line, character } = source.getLineAndCharacterOfPosition((arg ?? node).getStart(source));
      const command = arg && ts.isStringLiteralLike(arg) ? arg.text : undefined;
      sites.push({ location: file + ":" + (line + 1) + ":" + (character + 1), command });
    }
    ts.forEachChild(node, visit);
  }
  visit(source);
  return sites;
}

export function checkIpc(rust, files) {
  const allowed = registrations(rust);
  const checked = [], errors = [], warnings = [];
  for (const [file, text] of files) {
    for (const { location, command } of calls(file, scriptText(file, text))) {
      if (command === undefined || command.startsWith("plugin:")) {
        warnings.push(location + ": dynamic or plugin command, verify manually");
      } else {
        checked.push(command);
        if (!allowed.has(command)) errors.push(location + ": " + JSON.stringify(command) + " is not registered in " + registry);
      }
    }
  }
  if (!checked.length) errors.push("No static Tauri calls checked. Review the IPC lint scope.");
  return { checked, registered: allowed.size, errors, warnings };
}

function* sources(dir) {
  for (const entry of readdirSync(resolve(root, dir), { withFileTypes: true })) {
    const file = dir + "/" + entry.name;
    if (entry.isDirectory()) yield* sources(file);
    else if (entry.isFile() && /\.(ts|vue)$/.test(file)) yield [file, readFileSync(resolve(root, file), "utf8")];
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const { checked, registered, errors, warnings } = checkIpc(readFileSync(resolve(root, registry), "utf8"), sources("src"));
    console.log("Tauri IPC:", checked.length, "static calls,", new Set(checked).size, "distinct names,", registered, "registered");
    for (const warning of warnings) console.warn(warning);
    for (const error of errors) console.error(error);
    if (errors.length) process.exitCode = 1;
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
