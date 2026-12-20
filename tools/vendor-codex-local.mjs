// Copy only committed library sources from kvba-adapters. The default CI and
// release check deliberately needs no sibling checkout, credentials or network.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { deepStrictEqual, match, ok, strictEqual } from "node:assert";

const root = fileURLToPath(new URL("../src-tauri/", import.meta.url));
const name = "kvba-codex-local";
const upstream = "adapters/codex-local";
const directory = join(root, "vendor", name);
const stamp = "source.json";
const revisionPattern = /^[0-9a-f]{40}$/;
const allowed = /^(?:Cargo\.toml|src\/(?:[a-zA-Z0-9_-]+\/)*[a-zA-Z0-9_-]+\.rs)$/;

function describe(files, revision) {
  match(revision, revisionPattern);
  ok(files.has("src/lib.rs") && files.has("Cargo.toml"), "Missing adapter sources");
  const manifest = files.get("Cargo.toml").toString("utf8");
  match(manifest, /^name = "kvba-codex-local"$/m);
  const version = manifest.match(/^version = "(\d+\.\d+\.\d+)"$/m)?.[1];
  ok(version, "Expected a release version in the adapter Cargo.toml");
  const sha256 = {};
  for (const key of [...files.keys()].sort()) {
    match(key, allowed);
    sha256[key] = createHash("sha256").update(files.get(key)).digest("hex");
  }
  return { repository: "nisconder/kvba-adapters", directory: upstream, revision, version, sha256 };
}

function fromCommit(repo, revision) {
  match(revision, revisionPattern, "Provide the complete 40-character adapter commit hash");
  const git = (...args) => execFileSync("git", ["--no-replace-objects", "-C", resolve(repo), ...args], {
    env: { ...process.env, GIT_NO_LAZY_FETCH: "1" },
  });
  strictEqual(git("cat-file", "-t", revision).toString().trim(), "commit");
  const files = new Map();
  const tree = git("ls-tree", "-rz", revision, "--", upstream + "/Cargo.toml", upstream + "/src").toString();
  for (const row of tree.split("\0").filter(Boolean)) {
    const entry = /^100644 blob ([a-f0-9]{40})\t(.+)$/.exec(row);
    ok(entry && entry[2].startsWith(upstream + "/"), "Unexpected source entry " + row);
    const path = entry[2].slice(upstream.length + 1);
    match(path, allowed);
    files.set(path, git("cat-file", "blob", entry[1]));
  }
  return { files, metadata: describe(files, revision) };
}

function checkedCopy() {
  const files = new Map();
  function visit(prefix) {
    for (const item of readdirSync(join(directory, prefix), { withFileTypes: true })) {
      const key = prefix + item.name;
      if (item.isDirectory()) {
        match(key, /^src(?:\/[a-zA-Z0-9_-]+)*$/);
        visit(key + "/");
        continue;
      }
      ok(item.isFile(), "Non-file entry in adapter " + key);
      if (key === stamp) continue;
      match(key, allowed);
      files.set(key, readFileSync(join(directory, key)));
    }
  }
  visit("");
  const metadata = JSON.parse(readFileSync(join(directory, stamp), "utf8"));
  deepStrictEqual(describe(files, metadata.revision), metadata, "Adapter differs from its source manifest");
  return metadata;
}

function verifyVersion(version) {
  const cargo = readFileSync(join(root, "Cargo.toml"), "utf8");
  const pin = name + ' = { path = "vendor/' + name + '", version = "=' + version + '" }';
  ok(cargo.split(/\r?\n/).includes(pin), "Pin the desktop dependency to " + pin);
  const lock = readFileSync(join(root, "Cargo.lock"), "utf8").replaceAll("\r\n", "\n");
  const packages = lock.split("[[package]]\n").filter(p => p.startsWith('name = "' + name + '"\n'));
  strictEqual(packages.length, 1, "Expected one local adapter in Cargo.lock");
  ok(packages[0].split("\n")[1] === 'version = "' + version + '"' && !/^source =/m.test(packages[0]),
    "Rebuild the desktop Cargo.lock for the local adapter version " + version);
}

const [mode, repo, revision, ...rest] = process.argv.slice(2);
for (const path of [dirname(directory), directory]) {
  if (existsSync(path)) ok(lstatSync(path).isDirectory(), "Expected a real directory " + path);
}
if (mode === "--sync" && repo && revision && !rest.length) {
  const { files, metadata } = fromCommit(repo, revision);
  if (existsSync(directory)) {
    // Never delete files, follow a link, or overwrite a modified source copy.
    for (const old of Object.keys(checkedCopy().sha256)) {
      ok(files.has(old), "Upstream removed " + old + ". Review and retire the old copy before importing.");
    }
  }
  for (const [path, data] of files) {
    const target = join(directory, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, data);
  }
  writeFileSync(join(directory, stamp), JSON.stringify(metadata, null, 2) + "\n");
  deepStrictEqual(checkedCopy(), metadata);
  console.log("Imported", name, metadata.version, revision);
} else if (mode === "--check" && !revision && !rest.length) {
  const copy = checkedCopy();
  verifyVersion(copy.version);
  if (repo) deepStrictEqual(copy, fromCommit(repo, copy.revision).metadata);
  console.log("Verified", name, copy.version, copy.revision);
} else {
  throw new Error("Usage: node tools/vendor-codex-local.mjs --check [kvba-adapters] | --sync <kvba-adapters> <commit>");
}
