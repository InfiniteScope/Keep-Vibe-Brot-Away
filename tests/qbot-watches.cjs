const assert = require("node:assert/strict");

async function setup(t, openView, scheme = "light", width = 460) {
  const errors = [];
  const page = await openView(t, "settings", scheme, errors);
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewportSize({ width, height: 600 });
  await page.getByText("暂停提问", { exact: true }).waitFor();
  await page.evaluate(async () => {
    const { mock, __TAURI_INTERNALS__: bridge } = window, prior = bridge.invoke;
    const interval = window.setInterval;
    window.setInterval = (fn, ms, ...args) => {
      if (ms !== 1200) return interval(fn, ms, ...args);
      mock.poll = fn;
      return interval(fn, 120000, ...args);
    };
    mock.qq = {
      destination: "机器人尾号 1234 · 好友尾号 5678 · 本机端口 3001", revision: "options-1", excerptsStale: false,
      options: { mode: "off", dailyHour: 20, quietStart: 22, quietEnd: 8, dialogue: false, source: false, model: false, excerpts: false },
      state: { online: true, error: null, receivedAt: null, repliedAt: null, pushedAt: null },
      watchRevision: "list-1",
      watches: [{ code: "G181", title: "登录性能", status: "已改动，待验证", paused: false,
        summary: "已核对的新旧代码中有相关变化，实际效果仍需验证。", updatedAt: "2026-12-18T06:01:02Z" }],
    };
    mock.queries = [];
    bridge.invoke = async (cmd, args) => {
      const qq = mock.qq;
      if (cmd === "briefing_projects") return { active: "a", projects: { a: "商城", b: "库存", c: "未绑定项目" } };
      if (cmd === "briefing_view") {
        if (mock.failRead) throw "暂时无法读取关注列表";
        const view = await prior(cmd, args);
        view.preferences.timezone = "Asia/Shanghai";
        return { ...view, qq: args.key === "c" ? null : args.key === "b" ? { ...structuredClone(qq), watches: [] } : structuredClone(qq) };
      }
      if (cmd === "briefing_query") {
        mock.queries.push(args.command);
        return args.command === "关注列表" ? "G181 登录性能" : args.command === "关注 G181" ? "登录性能的最近依据" : "试读只支持查询";
      }
      if (cmd !== "briefing_apply") return prior(cmd, args);
      const a = args.action;
      mock.writes.push(structuredClone(args));
      if (a.kind === "qqOptions") {
        qq.revision += "+";
        qq.watchRevision += "+";
        qq.options = structuredClone(a.options);
        return {};
      }
      if (a.kind !== "qqWatch" || a.revision !== qq.watchRevision) throw "关注列表版本已变";
      if (mock.reject) throw "未能保存关注，请重试。";
      if (a.operation === "add") {
        qq.watches.push({ code: "G209", title: "用户数据上传", status: "等待新证据",
          summary: "从开始关注时算起，暂未发现匹配的新记录。", updatedAt: null, paused: false });
      } else if (a.operation === "remove") {
        qq.watches = qq.watches.filter(w => w.code !== a.value);
      } else {
        qq.watches.find(w => w.code === a.value).paused = a.operation === "pause";
      }
      qq.watchRevision += "+";
      return {};
    };
    await mock.fire("settings:qqbot");
  });
  const list = page.getByRole("region", { name: "关注列表" });
  await list.waitFor();
  return {
    page, list, input: list.getByLabel("关注内容"),
    button: name => page.getByRole("button", { name, exact: true }),
    writes: () => page.evaluate(() => window.mock.writes),
    row: list.getByRole("listitem").filter({ hasText: "G181" }),
  };
}

module.exports = ({ test, openView, capture, holdReply }) => {
  for (const [scheme, width] of [["light", 460], ["dark", 320]]) {
    test("QQ 关注列表独立于推送与追问，按稳定编号操作 · " + scheme, async t => {
      const { page, list, input, row, button, writes } = await setup(t, openView, scheme, width);
      const add = button("添加关注"), phrase = "以后凡是涉及用户数据上传的改动都告诉我";
      const check = async name => {
        await list.evaluate(el => el.scrollIntoView({ block: "start" }));
        assert.ok(await page.locator(".bar,.scroll,.qq,.watches,.watches *").evaluateAll(nodes =>
          nodes.length > 10 && nodes.every(n => !n.clientWidth || n.scrollWidth <= n.clientWidth + 1)));
        await capture(page, scheme, "qq-watches-" + name);
      };
      assert.ok(await page.getByRole("radio", { name: "关闭" }).isChecked());
      assert.equal(await page.getByLabel("连续追问").isChecked(), false);
      assert.match(await row.innerText(), /已改动，待验证/);
      assert.match(await row.innerText(), /14:01:02/);
      assert.match(await row.innerText(), /实际效果仍需验证/);
      await input.fill("   ");
      assert.ok(await add.isDisabled());
      await input.fill("传".repeat(121));
      assert.ok(await add.isDisabled());
      await list.getByText(/120 字以内/).waitFor();
      await input.fill("  " + phrase + "  ");
      await input.press("Enter");
      await list.getByText("暂无更新").waitFor();
      assert.equal(await input.inputValue(), "");
      assert.doesNotMatch(await list.innerText(), /以后凡是/);
      await row.getByText("暂停关注").click();
      await row.getByText("已暂停").waitFor();
      await check("paused");
      await row.getByText("恢复关注").click();
      await row.getByText("暂停关注").waitFor();
      await row.getByText("取消关注", { exact: true }).click();
      await check("confirm");
      await button("保留关注").click();
      assert.equal((await writes()).length, 3);
      await row.getByText("取消关注", { exact: true }).click();
      await button("确认取消关注").click();
      await row.waitFor({ state: "detached" });
      assert.deepEqual(await writes(), ["add", "pause", "resume", "remove"].map((operation, i) => ({
        key: "a", action: { kind: "qqWatch", operation, revision: "list-1" + "+".repeat(i), value: i ? "G181" : phrase },
      })));
      assert.equal(await list.getByRole("listitem", { name: "G209 用户数据上传" }).count(), 1);
    });
  }

  test("QQ 关注保存失败、轮询和快捷键保留草稿，换项目或收件人清空", async t => {
    const { page, input, list, row, button, writes } = await setup(t, openView, "dark", 320);
    const add = button("添加关注"), project = page.getByLabel("选择项目");
    await input.fill("Redis 故障");
    await page.evaluate(() => { window.mock.reject = true; });
    await add.click();
    await list.getByRole("alert").waitFor();
    assert.equal(await input.inputValue(), "Redis 故障");
    assert.ok(await list.getByRole("alert").evaluate(el => el.getBoundingClientRect().bottom <= innerHeight));
    await capture(page, "dark", "qq-watches-failed");
    await row.getByText("取消关注", { exact: true }).click();
    await page.evaluate(async () => {
      const { mock } = window;
      await mock.poll();
      await mock.fire("settings:handoff");
      await mock.fire("settings:codex");
    });
    assert.ok(await button("确认取消关注").isVisible());
    await page.evaluate(async () => {
      window.mock.qq.watchRevision = "list-2";
      window.mock.qq.watches[0].summary = "新依据";
      await window.mock.poll();
    });
    await row.getByText("新依据").waitFor();
    assert.equal(await button("确认取消关注").count(), 0);
    assert.equal(await input.inputValue(), "Redis 故障");
    await button("添加关注").click();
    await list.getByRole("alert").waitFor();
    assert.equal((await writes()).at(-1).action.revision, "list-2");
    await project.selectOption("b");
    await button("QQ 私聊").click();
    assert.equal(await input.inputValue(), "");
    assert.equal(await list.getByRole("alert").count(), 0);
    assert.equal(await row.count(), 0);
    await input.fill("支付重试");
    await page.evaluate(async () => {
      window.mock.qq.destination = "另一位好友";
      await window.mock.poll();
    });
    await page.getByText("另一位好友").waitFor();
    assert.equal(await input.inputValue(), "");
    await project.selectOption("c");
    await button("QQ 私聊").click();
    await button("连接 NapCat").waitFor();
    assert.equal(await list.count(), 0);
    assert.equal((await writes()).length, 2);
  });

  test("QQ 关注上限、并发提交和写入成功后刷新失败", async t => {
    const { page, input, row, button, writes } = await setup(t, openView);
    await input.fill("离线运行");
    await page.evaluate(async () => {
      const q = window.mock.qq;
      for (let i = 0; i < 11; i++) q.watches.push({ ...q.watches[0], code: "G30" + i });
      q.watchRevision += "+";
      await window.mock.poll();
    });
    await page.getByText(/已满 12 项/).waitFor();
    assert.ok(await button("添加关注").isDisabled());
    await input.press("Enter");
    assert.deepEqual(await writes(), []);
    await row.getByText("取消关注", { exact: true }).click();
    await button("确认取消关注").click();
    assert.equal(await input.inputValue(), "离线运行");
    const release = await holdReply(page, "briefing_apply");
    await button("添加关注").click();
    await page.waitForFunction(() => !!window.mock.releaseReply);
    assert.ok(await input.isDisabled());
    assert.ok(await button("添加关注").isDisabled());
    await page.evaluate(() => { window.mock.failRead = true; });
    await release();
    const error = page.getByRole("alert").filter({ hasText: /已保存.*暂时无法读取关注列表/ });
    await error.waitFor();
    assert.equal(await input.inputValue(), "");
    await page.evaluate(async () => { window.mock.failRead = false; await window.mock.poll(); });
    await page.getByText("G209", { exact: true }).waitFor();
    assert.equal(await page.getByRole("alert").count(), 0);
    assert.equal((await writes()).length, 2);
  });

  test("QQ 关注与设置各用独立版本，本机试读只查询", async t => {
    const { page, input, list, button, writes } = await setup(t, openView);
    await input.fill("登录性能");
    await page.getByLabel("连续追问").check();
    await button("保存 QQ 设置").click();
    await page.getByText("已保存此项目的 QQ 推送与追问设置。").waitFor();
    assert.equal(await input.inputValue(), "登录性能");
    await list.locator("summary").click();
    assert.match(await list.innerText(), /帮我记住这个问题.*取消关注 G181/);
    await page.getByText("在本机试读", { exact: true }).click();
    await button("关注列表").click();
    await page.getByText("G181 登录性能", { exact: true }).waitFor();
    await page.getByLabel("本机追问").fill("关注 G181");
    await button("试问").click();
    await page.getByText("登录性能的最近依据").waitFor();
    await page.getByLabel("本机追问").fill("取消关注 G181");
    await button("试问").click();
    await page.getByText("试读只支持查询").waitFor();
    assert.deepEqual(await page.evaluate(() => window.mock.queries), ["关注列表", "关注 G181", "取消关注 G181"]);
    assert.deepEqual((await writes()).map(w => w.action.kind), ["qqOptions"]);
  });
};
