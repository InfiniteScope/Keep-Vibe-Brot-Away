const test = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { dirname, join } = require("node:path");

const name = "kvba-codex-local";
const source = "pub mod reader;\n";
const manifest = '[package]\nname = "kvba-codex-local"\nversion = "0.1.0"\n';
const pin = '[dependencies]\nkvba-codex-local = { path = "vendor/kvba-codex-local", version = "=0.1.0" }\n';
const lock = 'version = 4\n\n[[package]]\nname = "kvba-codex-local"\nversion = "0.1.0"\n';

test("Codex adapter source pin", async t => {
  const base = realpathSync(tmpdir());
  const root = mkdtempSync(join(base, "kvba-vendor-"));
  t.after(() => {
    assert.equal(dirname(realpathSync(root)), base);
    rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  });
  const upstream = join(root, "adapter source");
  const crate = join(upstream, "adapters/codex-local");
  const desktop = join(root, "checkout/desktop");
  const cargo = join(desktop, "src-tauri");
  const vendor = join(cargo, "vendor", name);
  const script = join(desktop, "tools/vendor-codex-local.mjs");
  for (const dir of [join(crate, "src/reader"), dirname(script), cargo]) mkdirSync(dir, { recursive: true });
  copyFileSync(join(__dirname, "../tools/vendor-codex-local.mjs"), script);
  writeFileSync(join(cargo, "Cargo.toml"), pin);
  writeFileSync(join(cargo, "Cargo.lock"), lock);
  writeFileSync(join(crate, "Cargo.toml"), manifest);
  writeFileSync(join(crate, "src/lib.rs"), source);
  writeFileSync(join(crate, "src/reader/mod.rs"), "// fixture\n");
  writeFileSync(join(crate, "Cargo.lock"), lock);

  // Ignore the caller's repository, index, signing settings, and hooks.
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
  Object.assign(env, { GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: join(root, "empty.gitconfig"), GIT_CEILING_DIRECTORIES: root });
  const git = (...args) => execFileSync("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", ...args],
    { cwd: upstream, env, encoding: "utf8" }).trim();
  git("init", "--quiet", "--template=", "--object-format=sha1");
  git("add", ".");
  git("commit", "-qm", "first");
  const revision = git("rev-parse", "HEAD");
  writeFileSync(join(crate, "src/lib.rs"), "// newer commit\n");
  git("commit", "-qam", "second");
  writeFileSync(join(crate, "src/lib.rs"), "// uncommitted\n");

  function run(success, ...args) {
    const result = spawnSync(process.execPath, [script, ...args], { cwd: desktop, env, encoding: "utf8" });
    if (result.error) throw result.error;
    if (success) assert.equal(result.status, 0, result.stderr);
    else assert.ok(result.status > 0, "unexpected success for " + args.join(" "));
  }
  const lib = join(vendor, "src/lib.rs");
  const stamp = join(vendor, "source.json");
  await t.test("imports the explicit commit independently of HEAD and the worktree", () => {
    run(false, "--sync", upstream, "HEAD");
    run(true, "--sync", upstream, revision);
    assert.equal(readFileSync(lib, "utf8"), source);
    const metadata = JSON.parse(readFileSync(stamp, "utf8"));
    assert.equal(metadata.revision, revision);
    assert.deepEqual(Object.keys(metadata.sha256).sort(), ["Cargo.toml", "src/lib.rs", "src/reader/mod.rs"]);
    run(true, "--check"); // no ../kvba-adapters in this checkout
    run(true, "--check", upstream);
  });
  await t.test("rejects modified files and protects local edits on resync", () => {
    const original = readFileSync(stamp);
    const changed = "// local edit\n";
    writeFileSync(lib, changed);
    run(false, "--check");
    run(false, "--sync", upstream, revision);
    assert.equal(readFileSync(lib, "utf8"), changed);
    // A recomputed local manifest must still fail comparison to the pinned Git tree.
    const metadata = JSON.parse(original);
    metadata.sha256["src/lib.rs"] = createHash("sha256").update(changed).digest("hex");
    writeFileSync(stamp, JSON.stringify(metadata));
    run(false, "--check", upstream);
    writeFileSync(lib, source);
    writeFileSync(stamp, original);
  });
  await t.test("rejects manifest, lock and source inventory drift", () => {
    for (const [file, text, changed] of [
      [join(vendor, "Cargo.toml"), manifest, manifest + "build = true\n"],
      [join(cargo, "Cargo.toml"), pin, pin.replace("=0.1.0", "0.1.0")],
      [join(cargo, "Cargo.lock"), lock, lock.replace("0.1.0", "0.2.0")],
      [join(cargo, "Cargo.lock"), lock, lock + 'source = "registry+fixture"\n'],
    ]) {
      writeFileSync(file, changed);
      run(false, "--check");
      writeFileSync(file, text);
    }
    run(true, "--check");
    writeFileSync(join(vendor, "src/unexpected.rs"), "// unexpected\n");
    run(false, "--check");
  });
});
