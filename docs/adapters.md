# 适配器指南

> 状态：Current ｜ 受众：使用者与维护者 ｜ 权威范围：适配器安装、验证、故障排查与能力边界 ｜ 最近核对：2026-12-15

## 共用机制

KVBA 启动后会在应用数据目录写入 `endpoint.json`。外部适配器读取其中的随机端口和鉴权信息，通过本机回环地址调用 `/kvba/hello` 与 `/kvba/events`。内置的 [Codex 本地接入](#codex) 在进程内写入事件，不需要配置这个端点。

适配器的设计原则是“失败不阻塞 Agent”：网络错误会重试并最终丢弃本次上报。是否接入成功，应以 KVBA 设置面板“运行状态 → 事件链路”的计数增长为准，不能只看 Agent 侧是否报错。

Windows 默认端点文件为：

```text
%APPDATA%\dev.kvba.app\endpoint.json
```

适配器支持用 `KVBA_DATA_DIR` 改变自己的查找目录，但 KVBA 主程序目前不读取这个环境变量。只有当它明确指向主程序实际使用的数据目录时才能设置，否则会让两端失联。macOS 的默认查找路径与 Tauri 应用数据目录目前可能不一致，见[当前状态](status.md)。

## 能力矩阵

| 适配器 | 工具事件 | 回合边界 | 自动形成 `WorkUnit` | 主要限制 |
|---|---:|---:|---:|---|
| opencode 插件 | 是 | 是 | 是 | 无统一测试退出状态 |
| Claude Code Node 钩子 | 是 | 是 | 是 | 异步钩子不保证严格到达顺序；未接 `PostToolUseFailure` |
| Claude Code Rust bridge | 是 | 是 | 是 | 需要编译；随附样例异步上报且未配置失败/会话结束事件 |
| Claude Code JSONL watcher | 是 | 否 | 否 | 暂走旧门控兼容路径 |
| Trae 钩子 | 是 | 是 | 是 | 工具响应文本不等同可靠退出状态 |
| Codex 本地接入 | 否 | 是 | 是 | 单仓库摄入，其他主会话可选显示状态和文件夹名 |
| Codex `notify` | 否 | 是 | 是 | 仅能结合回合结束时 Git 快照，无法提供逐工具证据 |

“自动形成 `WorkUnit`”只表示能够收口回合。当前 `kvba.event.v1` 没有标准执行结果字段，因此识别到的测试命令仍会标记为 `Unknown`。

## opencode

插件正本位于 `adapters/opencode-plugin/kvba-plugin.ts`，仓库内可直接加载的副本位于 `.opencode/plugins/kvba-plugin.ts`。CI 会校验二者完全一致。

全局安装：

```powershell
New-Item -ItemType Directory -Force "$env:USERPROFILE\.config\opencode\plugins"
Copy-Item adapters\opencode-plugin\kvba-plugin.ts "$env:USERPROFILE\.config\opencode\plugins\kvba-plugin.ts"
```

单项目安装：

```powershell
New-Item -ItemType Directory -Force .opencode\plugins
Copy-Item adapters\opencode-plugin\kvba-plugin.ts .opencode\plugins\kvba-plugin.ts
```

重启 opencode 会话后执行一次工具调用，并确认 KVBA 的事件计数增加。插件会串行发送工具事件和 `turn.ended`，避免边界先于最后一个工具结果到达。

## Claude Code

### Node 钩子（推荐）

把 [hooks.sample.json](../adapters/claude-code-hook/hooks.sample.json) 中的 `hooks` 合入以下任一配置：

- 全局：`%USERPROFILE%\.claude\settings.json`。
- 单项目：`<项目>\.claude\settings.json`。

示例使用 `$CLAUDE_PROJECT_DIR/adapters/claude-code-hook/kvba-claude-hook.mjs`。脚本不在当前项目内时，改为脚本的绝对路径。Claude Code 通过 shell 执行命令，路径包含空格时应保留示例中的引号。

修改配置后必须新开会话。当前示例覆盖 `UserPromptSubmit`、`PostToolUse`、`Stop`、`SubagentStop` 和 `SessionEnd`；所有钩子均为异步，因此“不会阻塞 Agent”优先于严格顺序。失败工具尚未通过 `PostToolUseFailure` 单独上报。

手工验证脚本：

```powershell
$env:KVBA_HOOK_DEBUG = "1"
'{"hook_event_name":"Stop","session_id":"manual-test","cwd":"C:\\project"}' |
  node adapters\claude-code-hook\kvba-claude-hook.mjs
```

看到 `→ ok` 表示端点可达；`fail/post` 或 `skip/no-endpoint` 时先检查 KVBA 是否运行以及 `endpoint.json` 是否属于当前进程。

### Rust bridge（可选）

```powershell
Push-Location adapters\claude-code
cargo build --release
Pop-Location
```

构建产物为 `kvba-claude-bridge` 与 `kvba-claude-watcher`。把 [hooks.settings-sample.json](../adapters/claude-code/hooks.settings-sample.json) 中的命令改为 bridge 的绝对路径，再合入 Claude Code 配置。

随附样例存在三项边界：

- 只配置 `PostToolUse` 与 `Stop`。
- 使用异步钩子，不保证工具事件先于回合边界到达。
- 没有配置 `PostToolUseFailure`。

bridge 代码能识别更多事件，不代表样例已经订阅这些事件。

JSONL watcher 只作为兜底。它没有稳定的回合边界，因此不能进入 `WorkUnit` 自动聚合链路。bridge 与 watcher 同开时，服务端会在 5 秒窗口内按内容指纹判重；边缘字段不同仍可能形成两条事件。

## Codex

### 桌面端和 CLI 的本地检测

1. 打开 KVBA 面板，点击「连接 Codex」，也可直接进入「设置 → Codex 本地接入」。
2. 粘贴 Codex 工作目录对应的本机 Git 仓库根目录绝对路径，点击「连接」。此设置立即生效。默认关闭，同时只允许一个仓库。切换仓库前先点击「断开」。
3. 在这个目录开始一次 Codex 回合。KVBA 启动时也能接上正在进行的回合。面板逐行显示主会话的开始时间、最近更新时间和状态。蓝点和「进行中」表示近两分钟内检测到活动。超过两分钟没有新记录时显示「暂时无更新」，恢复活动后自动刷新。静默和中断都不会触发发卡。
4. 如需观察多个目录，勾选「显示其他目录的主会话状态」。其他会话默认标为「其他目录」。再勾选「显示这些项目的文件夹名」，每行会显示文件夹名、时间和状态，其他项目标为「仅状态」。同名会话按列表顺序加序号。单独关闭名称可以保留匿名计数，关闭跨目录状态会同时关闭名称。
5. 后台子任务不计入主会话。结束或中断的会话会在主列表保留约十分钟，随后移入「近 24 小时已结束或中断」。启动前结束的近期会话也能展开查看。只打开历史聊天窗口不会计为进行中。有卡片时点活动栏「详情」展开会话列表。
6. 在队列顶部点「看变化」，查看已连接仓库相对最近提交的变化、影响和验证步骤。点「查看依据」可见相对路径，位置明确时也会显示行号。证据不足时，只给出变更文件示例和已知行数。手动查看不生成卡片，也不更新自动比较记录。
7. 一张卡最多展示六项。超过一项时，点「变化目录」可看到当前项和其他标题。点标题直达对应说明，点「返回正文」留在原来那一项。切换到其他项会收起上一项的依据。也可以用底部的左右箭头逐项翻看。
8. 正常回合结束后，KVBA 会按同项目、同主会话、同一基准提交去除上一份快照中已有的发现。点「已读」可将整张卡归档到设置中的「历史」，不会记录为答题或满意度。没有可说明的新变化、Git 读取失败、冷却、队列已满或暂停时都可能没有新卡。

**核对两个项目时**，先看会话列表。比如「2 个会话 · 1 个进行中」表示另外一个会话仍在列表中，但没有被算作正在工作。行末会标出它是暂时无更新、已结束还是已中断。较长的名称可悬停查看完整文件夹名。「队列 0/3」只表示当前没有待看卡片。

**查看本次变化时**，先看卡片顶部的比较范围。显示「相对最近提交」时，内容可能包含较早的未提交改动。显示上次记录时间时，KVBA 过滤了上次已经看到的变化。没有收到测试结果的卡片会标为「测试结果未知」，验证步骤需要另行执行。

**看到脚本或测试提示时**，先核对依据。已有 `package.json` 中的常用脚本会按新增、修改、移除分组。KVBA 不展示或运行脚本命令。流式响应的卡片说明新增测试检查了什么，例如一次收到多行或一个汉字被拆成两段。请另查实际测试结果。

KVBA 每两秒检查本机 `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*.jsonl`，未设置时使用用户主目录的 `.codex/sessions`。续接旧会话会更新它最初的文件。使用自定义目录时，KVBA 进程也要能看到相同的 `CODEX_HOME`。没有本机记录的远程或临时会话无法通过这种方式识别。

KVBA 先检查候选文件的会话头。只有会话头和回合工作目录都与授权根目录相符时才写入项目事件。子目录、其他仓库和不同工作树均不触发 Git 检查、卡片、练习或简报。会话和回合标识经散列后用于关联和去重。启用名称后仅从工作目录文本中取最后一级文件夹名，不访问其他目录。其他会话的名称与状态只留在内存，不传完整路径、标题或标识。自动检测跳过对话、工具输入和输出，不更改 Codex 配置或调用模型。断开后停止检测，保留已有卡片和简报。

Windows 桌面启动环境可能缺少终端的 PATH。KVBA 优先检查 Git for Windows 注册的安装位置和常用安装目录，再尝试 PATH。若仍提示 Git 读取失败，请检查 Git 安装、仓库位置与访问权限。

本地检测依赖 Codex 会话记录格式。已用 Windows 上的真实 Codex 会话核对。按照 [Codex 官方文档](https://learn.chatgpt.com/docs/hooks)，会话记录格式可能变化。升级后若始终显示等待，请确认授权路径、会话文件是否在本机更新及版本兼容性。

### 兼容方案 · 仅回合完成通知

启用本地检测时，KVBA 会忽略旧 Codex 适配器经 HTTP 上报的事件，避免重复收口和跨目录入库。已有其他程序使用 `notify` 时，请保留它并使用本地检测。

只需收尾通知、且尚未配置 `notify` 时，可以把以下设置放在 `%USERPROFILE%\.codex\config.toml` 的顶层，换成脚本实际绝对路径。该旧脚本会采集收尾文本或最后一条输入作为摘要，数据范围比本地检测更广。

```toml
notify = ["node", "C:\\Users\\me\\KVBA\\adapters\\codex-notify\\kvba-codex-hook.mjs"]
```

重启 Codex 会话后完成一次任务，再确认 KVBA 的事件计数增加。若没有事件，依次检查：

1. `notify` 是否位于 TOML 顶层，而不是某个 `[section]` 下。
2. `node` 是否在 Codex 进程的 `PATH` 中；GUI 启动时可改用 Node.js 绝对路径。
3. 脚本路径是否为绝对路径。参数由 Codex 直接传给进程，不经过 shell，不要加入 `~`、`$HOME` 或重定向语法。

手工验证：

```powershell
$env:KVBA_HOOK_DEBUG = "1"
node adapters\codex-notify\kvba-codex-hook.mjs '{"type":"agent-turn-complete","thread-id":"t1","turn-id":"1","cwd":"C:\\project","last-assistant-message":"完成修改"}'
```

[Codex 的 `notify` 配置](https://learn.chatgpt.com/docs/config-file/config-advanced) 当前只发出 `agent-turn-complete`。该脚本仅能在回合完成后触发 Git 快照，无法提供实时活动、逐工具操作、测试退出状态或审批等待。

## Trae

复制示例配置：

```powershell
New-Item -ItemType Directory -Force .trae
Copy-Item adapters\trae-hook\hooks.sample.json .trae\hooks.json
```

编辑 `.trae/hooks.json`，把占位符换成脚本的绝对路径。随后：

1. 在 Trae 的“设置 → Hooks”中确认项目钩子已启用。
2. 新开一个会话；Trae 只在创建会话时读取钩子配置。
3. 确认命令路径不含空格。当前 Trae 沙箱对带空格路径的引号处理不稳定；可将脚本放到无空格目录，或在 Windows 使用 8.3 短路径且不要添加内层引号。

查找 Windows 短路径：

```powershell
(New-Object -ComObject Scripting.FileSystemObject).GetFolder("C:\path with spaces\KVBA").ShortPath
```

手工验证：

```powershell
$env:KVBA_HOOK_DEBUG = "1"
'{"hook_event_name":"Stop","session_id":"manual-test","cwd":"C:\\project"}' |
  node adapters\trae-hook\kvba-trae-hook.mjs
```

## 共用故障排查

| 症状 | 检查 | 修复 |
|---|---|---|
| 事件计数一直为 0 | `endpoint.json` 是否存在、端口是否属于当前 KVBA 进程 | 重启 KVBA，再重启 Agent 会话 |
| 手工脚本显示 `skip/no-endpoint` | 适配器读取的数据目录是否正确 | 清除错误的 `KVBA_DATA_DIR`，或指向主程序真实数据目录 |
| 脚本显示 `fail/post` | KVBA 是否仍在运行、端口是否已随机化 | 重启 KVBA 后重新执行手工验证 |
| Claude Code 没有新事件 | 配置是否已加载到新会话、脚本路径引号是否正确 | 新开会话；路径含空格时保留引号 |
| Trae 显示启用但没执行 | 命令路径是否含空格、是否仍在旧会话 | 使用无空格/短路径并新开会话 |
| Codex 始终显示等待 | 工作目录是否完全匹配，KVBA 能否访问同一份本机会话目录 | 在设置中连接实际仓库根目录，核对 `CODEX_HOME` |
| Codex 的旧版通知脚本无事件 | `notify` 是否处于 TOML 顶层、Node.js 是否可见 | 保留其他程序已有的通知配置，可改用内置检测 |

Windows 运行日志位于 `%LOCALAPPDATA%\dev.kvba.app\logs\KVBA.log`。适配器不向 Agent 显示错误时，以手工验证输出和该日志共同判断。
