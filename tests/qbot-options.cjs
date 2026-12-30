const assert = require("node:assert/strict");

// Hold the periodic status read so updating connection times, changing a
// grant, and rejecting an old write are deterministic and use fake IPC only.
async function manage(page) {
  await page.getByText("暂停提问", { exact: true }).waitFor();
  await page.evaluate(async () => {
    const mock = window.mock;
    const bridge = window.__TAURI_INTERNALS__, prior = bridge.invoke;
    const interval = window.setInterval;
    window.setInterval = (fn, ms, ...args) => {
      if (ms !== 1200) return interval(fn, ms, ...args);
      mock.poll = fn;
      return interval(fn, 120000, ...args);
    };
    mock.qq = {
      destination: "机器人尾号 1234 · 好友尾号 5678 · 本机端口 3001",
      revision: "grant-1", excerptsStale: false,
      state: { online: true, receivedAt: null, repliedAt: null, pushedAt: null, error: null },
      options: { mode: "off", dailyHour: 20, quietStart: 22, quietEnd: 8, dialogue: false, source: false, model: false, excerpts: false },
    };
    mock.queries = [];
    bridge.invoke = async (cmd, args) => {
      if (cmd === "briefing_view") return { ...await prior(cmd, args), qq: structuredClone(mock.qq) };
      if (cmd === "briefing_apply") {
        const a = args.action;
        mock.writes.push(structuredClone(a));
        if (a.kind !== "qqOptions" || a.revision !== mock.qq.revision || mock.reject) throw "授权已变，请刷新";
        mock.qq.revision += "+";
        mock.qq.options = structuredClone(a.options);
        mock.qq.excerptsStale = false;
        mock.qq.state.pushedAt = "2026-12-18T06:01:02Z";
        return {};
      }
      if (cmd === "briefing_query") {
        mock.queries.push(args.command);
        return args.command === "怎么验证？" ? "本机核对步骤" : "本机试读结果";
      }
      return prior(cmd, args);
    };
    await mock.fire("settings:qqbot");
  });
  const save = page.getByRole("button", { name: "保存 QQ 设置" });
  await save.waitFor();
  return {
    save,
    mode: name => page.getByRole("radio", { name, exact: true }),
    dialogue: page.getByRole("checkbox", { name: "连续追问" }),
    source: page.getByRole("checkbox", { name: /核对本机源码/ }),
    model: page.getByRole("checkbox", { name: /配置的模型/ }),
    excerpts: page.getByRole("checkbox", { name: "附上相关代码与设计片段" }),
    writes: () => page.evaluate(() => window.mock.writes),
  };
}

module.exports = ({ test, openView, capture }) => {
  for (const [scheme, width] of [["light", 460], ["dark", 320]]) {
    test("QQ 推送模式和独立权限只在明确保存时生效 · " + scheme, async t => {
      const errors = [];
      const page = await openView(t, "settings", scheme, errors);
      await page.setViewportSize({ width, height: 600 });
      const { save, mode, dialogue, source, model, excerpts, writes } = await manage(page);
      const daily = page.getByLabel("日报时间");
      assert.ok(await mode("关闭").isChecked());
      assert.ok(await save.isDisabled());
      await capture(page, scheme, "qq-default");
      assert.equal(await source.count(), 0);
      await mode("安静").check();
      assert.equal(await daily.inputValue(), "20");
      await daily.selectOption("23");
      await page.getByText(/顺延至 08:00/).waitFor();
      await page.getByLabel("免打扰结束").selectOption("22");
      await page.getByText(/全天可推送/).waitFor();
      assert.equal(await page.getByText(/顺延至/).count(), 0);
      await mode("实时").check();
      assert.equal(await daily.count(), 0);
      await page.getByText(/安静 15 分钟后发送进展/).waitFor();
      await mode("标准").check();
      await daily.selectOption("19");
      await page.getByLabel("免打扰开始").selectOption("21");
      await page.getByLabel("免打扰结束").selectOption("7");
      await capture(page, scheme, "qq-schedule");
      await dialogue.check();
      assert.equal(await model.isChecked(), false);
      assert.equal(await source.isChecked(), false);
      await model.check();
      assert.equal(await source.isChecked(), false);
      assert.equal(await excerpts.count(), 0);
      await source.check();
      assert.equal(await excerpts.isChecked(), false);
      await excerpts.check();
      await model.uncheck();
      assert.equal(await excerpts.count(), 0);
      await model.check();
      assert.equal(await excerpts.isChecked(), false);
      await excerpts.check();
      await source.uncheck();
      assert.equal(await excerpts.count(), 0);
      await source.check();
      assert.equal(await excerpts.isChecked(), false);
      await excerpts.check();
      await dialogue.uncheck();
      await dialogue.check();
      assert.equal(await model.isChecked(), false);
      assert.equal(await source.isChecked(), false);
      await source.check();
      await model.check();
      assert.equal(await excerpts.isChecked(), false);
      await excerpts.check();
      await page.getByText(/敏感仓库请保持关闭/).waitFor();
      await page.evaluate(() => window.mock.poll());
      assert.equal(await daily.inputValue(), "19");
      assert.ok(await source.isChecked());
      assert.ok(await excerpts.isChecked());
      assert.ok(await page.getByLabel("选择项目").isDisabled());
      assert.deepEqual(await writes(), []);
      assert.ok(await page.locator(".bar,.scroll,.qq,form,fieldset,.times").evaluateAll(nodes =>
        nodes.length >= 7 && nodes.every(n => n.scrollWidth <= n.clientWidth + 1)));
      await capture(page, scheme, "qq-options");
      await save.click();
      await page.getByText("已保存此项目的 QQ 推送与追问设置。").waitFor();
      assert.ok(await save.isDisabled());
      assert.equal(await page.getByText(/已重新载入/).count(), 0);
      const expected = {
        kind: "qqOptions", revision: "grant-1",
        options: { mode: "standard", dailyHour: 19, quietStart: 21, quietEnd: 7, dialogue: true, source: true, model: true, excerpts: true },
      };
      assert.deepEqual(await writes(), [expected]);
      await page.getByText("NapCat 确认推送").waitFor();
      await capture(page, scheme, "qq-saved");
      await page.getByText("在本机试读").click();
      await page.getByRole("button", { name: "最近简报" }).click();
      await page.getByLabel("详情编号").fill("1");
      await page.getByRole("button", { name: "查看详情" }).click();
      await page.getByLabel("本机追问").fill("怎么验证？");
      await page.getByRole("button", { name: "试问" }).click();
      await page.getByText("本机核对步骤").waitFor();
      assert.deepEqual(await page.evaluate(() => window.mock.queries), ["最近简报", "详情 1", "怎么验证？"]);
      await dialogue.uncheck();
      await save.click();
      await page.getByLabel("本机追问").waitFor({ state: "detached" });
      assert.deepEqual((await writes()).at(-1), {
        ...expected, revision: "grant-1+", options: { ...expected.options, dialogue: false, source: false, model: false, excerpts: false },
      });
      assert.equal(await page.getByText("本机核对步骤").count(), 0);
      assert.deepEqual(errors, []);
    });
  }

  test("QQ 保存失败保留草稿，重新绑定后不沿用旧授权", async t => {
    const errors = [];
    const page = await openView(t, "settings", "light", errors);
    const { save, mode, dialogue, model, writes } = await manage(page);
    await mode("标准").check();
    await dialogue.check();
    await model.check();
    await page.evaluate(() => { window.mock.reject = true; });
    await save.click();
    await page.getByText("授权已变，请刷新").waitFor();
    assert.ok(await model.isChecked());
    await page.evaluate(async () => {
      window.mock.qq.revision = "grant-2";
      window.mock.qq.destination = "新绑定的好友";
      await window.mock.poll();
    });
    await page.getByText("新绑定的好友").waitFor();
    await page.getByText(/已重新载入/).waitFor();
    assert.ok(await mode("关闭").isChecked());
    assert.equal(await dialogue.isChecked(), false);
    assert.ok(await save.isDisabled());
    await mode("实时").check();
    await page.getByRole("button", { name: "放弃修改" }).click();
    assert.ok(await mode("关闭").isChecked());
    assert.equal((await writes()).length, 1);
    assert.deepEqual(errors, []);
  });

  test("QQ 模型配置变化后，片段授权失效，须重新勾选并保存", async t => {
    const errors = [];
    const page = await openView(t, "settings", "light", errors);
    const { save, dialogue, model, source, excerpts, writes } = await manage(page);
    await dialogue.check();
    await source.check();
    await model.check();
    await excerpts.check();
    await save.click();
    await page.getByText("已保存此项目的 QQ 推送与追问设置。").waitFor();
    await page.evaluate(async () => {
      window.mock.qq.options.excerpts = false;
      window.mock.qq.excerptsStale = true;
      window.mock.qq.revision = "grant-3";
      await window.mock.poll();
    });
    await page.getByRole("alert").filter({ hasText: "已停发代码和设计片段" }).waitFor();
    assert.equal(await excerpts.isChecked(), false);
    assert.equal(await save.isDisabled(), true);
    assert.equal((await writes()).length, 1);
    await excerpts.check();
    await save.click();
    await page.getByRole("alert").filter({ hasText: "已停发代码和设计片段" }).waitFor({ state: "detached" });
    const second = (await writes()).at(-1);
    assert.equal(second.revision, "grant-3");
    assert.equal(second.options.excerpts, true);
    assert.deepEqual(errors, []);
  });
};
