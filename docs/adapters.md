# 适配器指南

> 状态：Current ｜ 受众：使用者与维护者 ｜ 权威范围：桌面端接入、能力边界和旧路径迁移 ｜ 最近核对：2026-12-18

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
| Claude Code Node 钩子 | 是 | 是 | 是 | 启用了命令失败事件，异步上报可能乱序 |
| Claude Code Rust bridge | 是 | 是 | 是 | 需要编译，样例同样接收命令失败，使用 Stop 收口 |
| Claude Code JSONL watcher | 是 | 否 | 否 | 暂走旧门控兼容路径 |
| [Qoder 钩子](#qoder) | 是 | 是 | 是 | 从会话转录读取执行证据，拿不到退出码时保持未知 |
| Codex 本地接入 | 否 | 是 | 是 | 单仓库摄入，其他主会话可选显示状态和文件夹名 |
| Codex `notify` | 否 | 是 | 是 | 仅能结合回合结束时 Git 快照，无法提供逐工具证据 |

“自动形成 `WorkUnit`”只表示能够收口回合。多条命令串联、命令截断、缺少退出码或结果无法归属到单条检查时，测试状态保留 `Unknown`。

## 外部适配器的安装位置

使用 [Claude Code](https://github.com/nisconder/kvba-adapters/blob/main/docs/installation.md#claude-code)、[opencode](https://github.com/nisconder/kvba-adapters/blob/main/docs/installation.md#opencode) 或[旧版 Codex 通知](https://github.com/nisconder/kvba-adapters/blob/main/docs/installation.md#codex)时，点击对应的安装指南。Codex 内置检测和 [Qoder 钩子](#qoder)随桌面仓库提供。

| 已有配置 | 拆分后的处理 |
| --- | --- |
| 指向旧桌面仓库 `adapters/...` 的脚本或 bridge | 将路径前缀改为 `kvba-adapters` 的实际目录。保留后面的 `adapters/...`，重新构建需要的 Rust 二进制 |
| 已导出的独立钩子或已安装的 opencode 插件 | 可继续使用。更新时从适配器仓库重新导出或复制 |
| opencode 插件 | 请从适配器仓库复制独立插件。桌面仓库不会自动安装 |
| 旧 Codex `notify` | 脚本位于 `kvba-adapters/adapters/codex-notify/`。已使用桌面检测时不必重复配置 |
| Qoder | 继续使用本仓库的 `adapters/qoder-hook/`，无需迁移 |

### Claude Code

适配器仓库提供 [Node 示例](https://github.com/nisconder/kvba-adapters/blob/main/adapters/claude-code-hook/hooks.sample.json)和 [Rust 示例](https://github.com/nisconder/kvba-adapters/blob/main/adapters/claude-code/hooks.settings-sample.json)。选择一种合入已有设置。跨项目使用时把示例中的脚本改为绝对路径，再新开会话。要识别明确失败，需同时配置 `PostToolUse` 和 `PostToolUseFailure`。具体判定见[简报指南](briefings.md)。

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

### 兼容旧版通知

旧脚本只报告回合结束，可能采集收尾文本或最后一条输入。启用本地检测后，桌面会忽略经 HTTP 上报的旧 Codex 事件。已有其他程序使用 `notify` 时保留原配置，使用本地检测即可。需要旧版接入时查看 `kvba-adapters/docs/installation.md`。

## Qoder

把 [hooks.sample.json](../adapters/qoder-hook/hooks.sample.json) 的 `hooks` 合入 Qoder 设置文件，并把命令里的占位路径换成 `kvba-qoder-hook.mjs` 的绝对路径。标准构建读取 `~/.qoder/settings.json`；本机 Qoder CN 构建的设置文件是 `%USERPROFILE%\.qoder-cn\settings.json`（以实际构建加载的为准）。改完必须重启 IDE，Qoder 暂不支持 hooks 热加载。

也可以运行安装脚本，它会自动选择当前构建的设置文件、先备份、只追加缺失的事件：

```powershell
node adapters\qoder-hook\install-settings.mjs --dry-run   # 先看将改什么
node adapters\qoder-hook\install-settings.mjs
```

脚本不会打印设置内容（文件里有凭据），重复执行不会重复追加。

样例订阅 `UserPromptSubmit`、`PostToolUse`、`PostToolUseFailure`、`Stop`、`SubagentStop` 与 `SessionEnd`。工具名会归一化为门控使用的小写名（`Bash` ≡ `run_in_terminal`）。

手工验证可使用下面的虚构事件，无需启动 KVBA。请在单独的 PowerShell 窗口运行，验证后关闭窗口，以免调试变量影响后续会话。

```powershell
$env:KVBA_HOOK_DEBUG = "1"
$env:KVBA_HOOK_DRY_RUN = "1"
'{"hook_event_name":"PostToolUse","session_id":"manual","cwd":"C:\\project","tool_name":"Bash","tool_input":{"command":"cargo test"},"tool_response":"ok","transcript_path":""}' |
  node adapters\qoder-hook\kvba-qoder-hook.mjs
```

`KVBA_HOOK_DEBUG=1` 只向标准错误输出固定的事件类型和处理状态。`KVBA_HOOK_DRY_RUN=1` 会跳过上报，向标准输出写一行完整的归一化事件，其中可能包含项目路径、命令、提示词和工具输出。请只用虚构数据试跑，避免把真实事件粘贴到日志或工单。正常运行时适配器读取 `endpoint.json`，向本机 KVBA 上报。

**Qoder 如何认定一次执行的结果**

IDE 的 `PostToolUse.tool_response` 是文本。钩子只在本机读取 `transcript_path` 指向的会话记录，最多取末尾 512 KiB。提供 `tool_use_id` 时，调用和结果必须能一一对应，还要核对会话、工具、命令和已知执行目录。旧钩子缺少调用编号时，仅使用完整可读记录中能唯一定位的调用。结果中断、信号终止、证据矛盾或无法唯一匹配时，退出码留空，状态为 `Unknown`。

钩子会向本机 KVBA 提交执行编号、命令、已知目录、退出码、输出定位和有限摘录。执行目录缺失时保持空值。即使能确认这次执行失败，也不能用另一个目录的成功来解除提醒。项目根目录仅用于确定项目归属。重复回调依据稳定的调用标识去重，回合结束优先使用轮次或事件编号。完全缺少可靠标识时，不能保证识别出重复的结束通知。

## 共用故障排查

| 症状 | 检查 | 修复 |
|---|---|---|
| 事件计数一直为 0 | `endpoint.json` 是否存在、端口是否属于当前 KVBA 进程 | 重启 KVBA，再重启 Agent 会话 |
| 手工脚本显示 `skip/no-endpoint` | 适配器读取的数据目录是否正确 | 清除错误的 `KVBA_DATA_DIR`，或指向主程序真实数据目录 |
| 脚本显示 `fail/post` | KVBA 是否仍在运行、端口是否已随机化 | 重启 KVBA 后重新执行手工验证 |
| Claude Code 没有新事件 | 配置是否已加载到新会话、脚本路径引号是否正确 | 新开会话；路径含空格时保留引号 |
| Qoder 钩子没有触发 | hooks 是否合入当前构建实际加载的设置文件、是否重启过 IDE | 修正设置文件并重启 IDE |
| Codex 始终显示等待 | 工作目录是否完全匹配，KVBA 能否访问同一份本机会话目录 | 在设置中连接实际仓库根目录，核对 `CODEX_HOME` |
| Codex 的旧版通知脚本无事件 | `notify` 是否处于 TOML 顶层、Node.js 是否可见 | 保留其他程序已有的通知配置，可改用内置检测 |

Windows 运行日志位于 `%LOCALAPPDATA%\dev.kvba.app\logs\KVBA.log`。适配器不向 Agent 显示错误时，以手工验证输出和该日志共同判断。
