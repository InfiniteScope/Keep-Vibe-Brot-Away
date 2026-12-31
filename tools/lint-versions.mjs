import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

// Only the repository's Cargo layout: literal table headers, bare keys and
// single-line double-quoted values. Do not infer versions from dependencies.
function desktopVersion(path, text, header) {
  const packages = [];
  let pkg;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (line.startsWith("#")) continue;
    if (/^[^#]*("""|''')/.test(line)) throw new Error(path + ": unsupported multiline TOML string");
    if (line.startsWith("[")) {
      pkg = undefined;
      if (line.split("#", 1)[0].trim() === header) {
        pkg = {};
        packages.push(pkg);
      }
    }
    if (!pkg || !/^(name|version|source)\s*=/.test(line)) continue;
    const field = /^(name|version|source)\s*=\s*"([^"\\]+)"\s*(?:#.*)?$/.exec(line);
    if (!field || field[1] in pkg) throw new Error(path + ": invalid or duplicate Cargo field in " + header);
    pkg[field[1]] = field[2];
  }
  const local = packages.filter(p => p.name === "kvba" && !p.source);
  if (local.length !== 1 || !local[0].version || (header === "[package]" && packages.length !== 1)) {
    throw new Error(path + ": expected one local kvba " + header + ' with version = "…"');
  }
  return local[0].version;
}

export function checkVersions(read) {
  function json(path) {
    try { return JSON.parse(read(path)); }
    catch (error) { throw new Error(path + ": " + error.message); }
  }
  const version = json("package.json")?.version;
  if (typeof version !== "string" || !version.trim()) throw new Error("package.json: expected a version string");
  const lock = json("package-lock.json");
  const fields = {
    "package-lock.json version": lock?.version,
    'package-lock.json packages[""].version': lock?.packages?.[""]?.version,
    "src-tauri/tauri.conf.json version": json("src-tauri/tauri.conf.json")?.version,
    "src-tauri/Cargo.toml [package]": desktopVersion("src-tauri/Cargo.toml", read("src-tauri/Cargo.toml"), "[package]"),
    "src-tauri/Cargo.lock kvba": desktopVersion("src-tauri/Cargo.lock", read("src-tauri/Cargo.lock"), "[[package]]"),
  };
  const errors = Object.entries(fields).filter(([, actual]) => actual !== version)
    .map(([name, actual]) => name + " = " + (JSON.stringify(actual) ?? "<missing>"));
  if (errors.length) throw new Error("Expected package.json version " + version + "\n" + errors.join("\n"));
  return version;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const version = checkVersions(path => readFileSync(new URL("../" + path, import.meta.url), "utf8"));
    console.log("Desktop versions agree:", version);
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
