import assert from "node:assert/strict";
import test from "node:test";
import { checkIpc, registrations } from "../tools/lint-ipc.mjs";

const rust = `
    .invoke_handler(commands! {
        settings { settings_get, settings_put } // hidden
        state { desktop::preview, /* old, */ unused }
    })
`;
const core = 'import { invoke } from "@tauri-apps/api/core";\n';
const check = (text, file = "src/lib/api.ts") => checkIpc(rust, [[file, text]]);

test("allow nested registrations, repeated calls and backend-only commands", () => {
  const result = check(core + 'invoke<void>("preview"); invoke("preview");');
  assert.deepEqual(result, { checked: ["preview", "preview"], registered: 4, errors: [], warnings: [] });
});

test("identify real imports and ignore strings, comments and shadowed identifiers", () => {
  const result = check(`
    import { invoke as call } from "@tauri-apps/api/core";
    import * as api from "@tauri-apps/api/core";
    import { invoke } from "other";
    // call("ignored")
    const note = 'api.invoke("ignored")';
    function test(call: Function) { call("ignored"); invoke("ignored"); }
    api.invoke("settings_get");
    call<{ id: number; message: string }>("hidden");
  `);
  assert.deepEqual(result.checked, ["settings_get", "hidden"]);
  assert.equal(result.errors.length, 1);
  assert.match(result.errors[0], /api\.ts:9:\d+: "hidden" is not registered/);
});

test("follow typed read and cardAction factories without treating unrelated calls as IPC", () => {
  const result = check(core + `
    const read = <T = void>(cmd: string) => () => invoke<T>(cmd);
    const cardAction = (cmd: string) => (cardId: string) => invoke<void>(cmd, { cardId });
    const api = { get: read<string>("settings_get"), remove: cardAction("missing") };
    function other(read: Function) { read("ignore"); }
  `);
  assert.deepEqual(result.checked, ["settings_get", "missing"]);
  assert.equal(result.errors.length, 1);
  assert.match(result.errors[0], /"missing"/);
  assert.deepEqual(result.warnings, []);
});

test("inspect Vue script setup and ordinary script with original CRLF positions", () => {
  const page = [
    '<script lang="ts">', core.trim(), 'invoke("settings_get")', '</script>',
    '<script setup lang="ts">', core.trim(), 'invoke<Preview>("old")', '</script>',
    '<template><p>invoke("ignored")</p></template>',
  ].join("\r\n");
  const result = check(page, "src/Profile.vue");
  assert.deepEqual(result.checked, ["settings_get", "old"]);
  assert.equal(result.errors.length, 1);
  assert.match(result.errors[0], /Profile\.vue:7:17: "old"/);
});

test("resolve the shared Vue import when only the setup block calls invoke", () => {
  const page = '<script lang="ts">' + core + 'export default {}</script>\n' +
    '<script setup lang="ts">invoke("missing")</script>';
  const result = check(page, "src/Both.vue");
  assert.deepEqual(result.checked, ["missing"]);
  assert.match(result.errors[0], /Both\.vue:3:32: "missing"/);
});

test("report dynamic and plugin calls separately from local command errors", () => {
  const result = check(core + 'invoke("settings_put"); invoke(command); invoke("plugin:window|show");');
  assert.equal(result.warnings.length, 2);
  assert.deepEqual(result.errors, []);
  assert.deepEqual(result.checked, ["settings_put"]);
});

test("fail visibly on empty input or unfamiliar registry syntax", () => {
  assert.match(check("const value = 1").errors[0], /No static Tauri/);
  assert.throws(() => registrations(""), /expected one/);
  assert.throws(() => registrations(rust + rust), /expected one/);
  assert.throws(() => registrations(rust.replace("desktop::preview", "other::settings_get")), /duplicate/);
  assert.throws(() => registrations(rust.replace("desktop::preview", "expose!(new)")), /invalid command/);
});
