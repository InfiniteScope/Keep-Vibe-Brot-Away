import assert from "node:assert/strict";
import test from "node:test";
import { checkVersions } from "../tools/lint-versions.mjs";

const manifest = "src-tauri/Cargo.toml";
const lock = "src-tauri/Cargo.lock";
const local = 'name = "kvba"\nversion = "1.2.3" # desktop';
const fixture = {
  "package.json": '{"version":"1.2.3"}',
  "package-lock.json": '{"version":"1.2.3","packages":{"":{"version":"1.2.3"}}}',
  "src-tauri/tauri.conf.json": '{"version":"1.2.3"}',
  [manifest]: '[package] # app\n' + local + '\n[dependencies.other]\nversion = "4.5.6"',
  [lock]: 'version = 4\n# [[package]]\n# name = "kvba"\n[[package]]\nname = "kvba-codex-local"\n' +
    'version = "0.1.0"\n[[package]]\n' + local + '\n[[package]]\nname = "kvba"\nversion = "9.9.9"\nsource = "registry+example"',
};

function check(changes = {}) {
  const files = { ...fixture, ...changes };
  return checkVersions(path => files[path].replaceAll("\n", "\r\n"));
}

test("versions match despite comments, dependencies and another package source", () => {
  assert.equal(check(), "1.2.3");
});

for (const [field, path, replacement, expected] of [
  ["package", "package.json", '{"version":"2.0.0"}', /package\.json version 2\.0\.0/],
  ["lock version", "package-lock.json", fixture["package-lock.json"].replace("1.2.3", "1.2.4"), /package-lock\.json version = "1\.2\.4"/],
  ["lock root", "package-lock.json", '{"version":"1.2.3"}', /packages\[""\]\.version = <missing>/],
  ["Tauri", "src-tauri/tauri.conf.json", '{"version":"1.2.4"}', /tauri\.conf\.json version = "1\.2\.4"/],
  ["Cargo package", manifest, fixture[manifest].replace("1.2.3", "1.2.4"), /Cargo\.toml.*1\.2\.4/],
  ["Cargo lock", lock, fixture[lock].replace("1.2.3", "1.2.4"), /Cargo\.lock.*1\.2\.4/],
  ["duplicate local package", lock, fixture[lock] + "\n[[package]]\n" + local, /Cargo\.lock.*one local kvba/],
  ["missing local package", lock, fixture[lock].replace(local, 'name = "other"'), /Cargo\.lock.*one local kvba/],
  ["missing app version", manifest, fixture[manifest].replace("version =", "# version ="), /Cargo\.toml.*version/],
  ["multiline TOML", manifest, 'description = """\n[package]\n' + local + '\n"""', /unsupported multiline/],
  ["duplicate version", manifest, fixture[manifest].replace(local, local + '\nversion = "1.2.3"'), /duplicate/],
  ["invalid JSON", "package.json", "{", /package\.json/],
]) {
  test("reject " + field, () => assert.throws(() => check({ [path]: replacement }), expected));
}
