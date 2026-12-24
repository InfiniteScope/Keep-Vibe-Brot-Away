// Only the Rust owner can authorize a pending batch. These tests emulate its
// replies independently of stats_info, which is allowed to be stale.
const assert = require("node:assert/strict");

module.exports = ({ test, openView, capture }) => {
  async function setup(t, scheme = "light") {
    const errors = [];
    const page = await openView(t, "settings", scheme, errors);
    t.after(() => assert.deepEqual(errors, []));
    await page.getByRole("button", { name: "断开" }).waitFor();
    await page.evaluate(() => {
      const bridge = window.__TAURI_INTERNALS__, original = bridge.invoke, mock = window.mock;
      mock.actions = [];
      mock.leave = async (action, count = 2, id = "first") => {
        mock.request = count ? { id, action, count } : null;
        await mock.fire("settings:leave");
      };
      bridge.invoke = async (cmd, args) => {
        if (cmd === "codex_leave_prompt") {
          if (mock.unreadable) throw "断开测试通道暂不可用";
          if (mock.delay) {
            mock.delay = false;
            const prior = structuredClone(mock.request);
            return new Promise(resolve => { mock.releaseRead = () => resolve(prior); });
          }
          return structuredClone(mock.request ?? null);
        }
        if (cmd === "codex_set_project" && args.project === null) {
          mock.actions.push("disconnect");
          if (mock.drained) {
            mock.stats.codexProject = null;
            return true;
          }
          mock.request = { id: "disconnect-1", action: "disconnect", count: 2 };
          return false;
        }
        if (cmd === "codex_retry") { mock.actions.push("retry"); return; }
        if (cmd === "codex_resolve_leave") {
          mock.actions.push(args);
          if (mock.blocked) throw "无法保存接入设置。";
          if (args.id === mock.request?.id) {
            if (args.discard && mock.request.action === "disconnect") mock.stats.codexProject = null;
            mock.request = null;
          }
          return;
        }
        return original(cmd, args);
      };
    });
    const dialog = page.getByRole("dialog");
    const actions = () => page.evaluate(() => window.mock.actions);
    return { page, dialog, actions };
  }

  test("pending leave: disconnect keeps the grant by default despite stale stats, then retries and leaves cleanly", async t => {
    const { page, dialog, actions } = await setup(t);
    const disconnect = page.getByRole("button", { name: "断开", exact: true });
    await disconnect.click();
    await dialog.getByText("放弃 2 条并断开", { exact: true }).waitFor();
    assert.match(await dialog.innerText(), /已保存的历史/);
    assert.match(await dialog.innerText(), /原始对话/);
    assert.equal(await page.locator(":focus").innerText(), "继续保存");
    await capture(page, "light", "disconnect-confirm");
    await page.keyboard.press("Enter");
    await dialog.waitFor({ state: "hidden" });
    await disconnect.waitFor();
    assert.deepEqual(await actions(), ["disconnect", { id: "disconnect-1", discard: false }]);

    await page.evaluate(async () => {
      Object.assign(window.mock.stats, { codexPending: 2, codex: { phase: "unavailable", sessions: [], recent: [] } });
      await window.mock.fire("activity:changed");
    });
    await page.getByRole("button", { name: "立即重试" }).click();
    await page.waitForFunction(() => window.mock.actions.includes("retry"));
    await page.evaluate(() => { window.mock.drained = true; });
    await disconnect.click();
    await page.getByLabel("Git 仓库根目录").waitFor();
    assert.equal(await dialog.count(), 0);
    assert.deepEqual(await actions(), ["disconnect", { id: "disconnect-1", discard: false }, "retry", "disconnect"]);
  });

  test("pending leave: native exit, Escape, progress and close cannot authorize another batch or switch", async t => {
    const { page, dialog, actions } = await setup(t, "dark");
    await page.setViewportSize({ width: 320, height: 480 });
    await page.evaluate(() => window.mock.leave("exit"));
    await dialog.getByText("放弃 2 条并退出").waitFor();
    assert.equal(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth), true);
    await capture(page, "dark", "exit-confirm");
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "hidden" });
    await page.evaluate(() => window.mock.leave("exit", 3, "next"));
    await dialog.getByText("放弃 3 条并退出").waitFor();
    await page.evaluate(() => window.mock.leave("exit", 1, "suffix"));
    await dialog.getByText("放弃 1 条并退出").waitFor();
    assert.equal(await page.locator(":focus").innerText(), "继续保存");
    await page.evaluate(() => window.mock.leave("exit", 0));
    await dialog.waitFor({ state: "hidden" });
    assert.deepEqual(await actions(), [{ id: "first", discard: false }]);
    await page.evaluate(() => window.mock.leave("switch", 2, "switch"));
    await dialog.getByText("放弃 2 条并切换").click();
    await dialog.waitFor({ state: "hidden" });
    assert.deepEqual(await actions(), [{ id: "first", discard: false }, { id: "switch", discard: true }]);
  });

  test("pending leave: failed profile write keeps the original connection and requires a fresh click", async t => {
    const { page, dialog, actions } = await setup(t);
    await page.evaluate(() => { window.mock.blocked = true; });
    await page.getByRole("button", { name: "断开" }).click();
    await dialog.getByText("放弃 2 条并断开").click();
    await dialog.getByText(/无法保存接入设置/).waitFor();
    assert.equal(await page.evaluate(() => window.mock.stats.codexProject), "C:\\dev\\TestProject");
    await page.evaluate(() => { window.mock.blocked = false; });
    await dialog.getByText("放弃 2 条并断开").click();
    await dialog.waitFor({ state: "hidden" });
    await page.getByLabel("Git 仓库根目录").waitFor();
    assert.deepEqual(await actions(), ["disconnect", ...Array(2).fill({ id: "disconnect-1", discard: true })]);
  });

  test("pending leave: status read errors before and after confirmation never make a second discard possible", async t => {
    const { page, dialog, actions } = await setup(t);
    await page.evaluate(() => { window.mock.unreadable = true; });
    await page.getByRole("button", { name: "断开" }).click();
    const read = dialog.getByRole("button", { name: "重新读取" });
    await read.waitFor();
    assert.equal(await dialog.getByText(/放弃/).count(), 0);
    await page.evaluate(() => { window.mock.unreadable = false; });
    await read.click();
    await dialog.getByText("放弃 2 条并断开").waitFor();
    await page.evaluate(() => { window.mock.unreadable = true; });
    await dialog.getByText("放弃 2 条并断开").click();
    await read.waitFor();
    assert.doesNotMatch(await dialog.innerText(), /仍保持连接|放弃/);
    await page.evaluate(() => { window.mock.unreadable = false; });
    await read.click();
    await dialog.waitFor({ state: "hidden" });
    await page.getByLabel("Git 仓库根目录").waitFor();
    assert.deepEqual(await actions(), ["disconnect", { id: "disconnect-1", discard: true }]);
  });

  test("pending leave: a late prompt read cannot bring back a request after native close", async t => {
    const { page, dialog, actions } = await setup(t);
    await page.evaluate(() => {
      window.mock.delay = true;
      void window.mock.leave("exit");
    });
    await page.waitForFunction(() => !!window.mock.releaseRead);
    await page.evaluate(() => window.mock.leave("exit", 0));
    await page.evaluate(() => window.mock.releaseRead());
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    assert.equal(await dialog.count(), 0);
    assert.deepEqual(await actions(), []);
  });
};
