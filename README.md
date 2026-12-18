# KVBA（Keep-Vibe-Brot-Away）

KVBA 是一个本地优先的跨 Coding Agent 项目认知层。它在 Agent 回合结束后，将工具事件、Git 变更和测试命令聚合为工作单元（`WorkUnit`），再生成带证据的洞察（`Insight`）。

KVBA 不接管 Agent，也不会因分析失败阻塞开发流程。每个 `WorkUnit` 只把一条主洞察投影为队列卡片；交付策略只允许高置信度的 P0 或 P1 风险主动展开胶囊。当前确定性分析器只生成 Info 或 P2，尚不能自动展开高风险洞察，详情见[当前状态](docs/status.md)。

项目数据和模型密钥持久化在本机。启用 LLM 后，KVBA 会把分析所需的上下文和鉴权信息发送给用户配置的模型提供商；未配置 LLM 时，确定性分析与模板卡片仍可工作。

- 想立即运行：从[快速开始](#快速开始)开始。
- 想接入 Agent：阅读[适配器指南](docs/adapters.md)。
- 「设置 → 项目简报」默认读精选。失败、明确风险和待决事项单独提醒。同一轮安静 15 分钟后才汇总有依据的成果。其他本地记录仍在「今天」和「最近」。用「获取 RSS」开启独立 GitHub Pages 加密同步，安卓配对后可在应用内直接阅读，或复制本机 RSS 地址。另有私有直连、Obsidian 归档和 QQ 本机试读。详见[简报指南](docs/briefings.md)。
- 准备贡献代码：先读[当前架构](docs/architecture.md)和[工程指南](docs/engineering.md)。

## 选对仓库

本仓库负责桌面应用、内置 Codex 检测、简报生成和加密发布。只开发桌面端时，直接按[快速开始](#快速开始)操作即可。

| 要做的事 | 仓库 | 入口 |
| --- | --- | --- |
| 修改胶囊、桌面设置、选题、发送时机或加密发布 | `Keep-Vibe-Brot-Away` | [工程指南](docs/engineering.md) |
| 修改安卓界面、配对、缓存、通知或手机 RSS | `kvba-android` | 仓库根目录的 `README.md` 和 Gradle Wrapper |
| 修改外部 Agent 接入、配置模板或 Rust bridge | `kvba-adapters` | 仓库内的 `docs/installation.md` 和 `adapters/` |

三个源码仓库独立提交和构建。放在同一个父目录后，可用 VS Code 打开 [KVBA.code-workspace](KVBA.code-workspace)，按仓库切换改动和提交。修改共享文件或简报格式时，按[跨仓验证](docs/engineering.md#跨仓验证)联调。GitHub Pages 试读站独立存放静态文件和虚构密文。

## 当前成熟度

当前源码清单中的版本号为 `0.2.0`。项目已完成 `Event → WorkUnit → Insight → Delivery` 的首个纵向切片，但还不是完整的“项目认知层”，源码版本号也不等同于已发布二进制的版本：

| 能力 | 当前状态 |
|---|---|
| 本地事件摄入 | 已实现；随机端口与鉴权令牌仅绑定 `127.0.0.1` |
| 回合聚合 | 已实现；在 `turn.ended` 或有效的 `session.ended` 收口 |
| Git 证据 | 已实现回合结束时相对 `HEAD` 的工作区快照；不能精确归因本回合 |
| 测试证据 | 仅对有明确退出码且可归属到单条检查命令的执行记录标记通过或失败。缺少依据时保留 `Unknown` |
| 洞察 | 已实现带结论、证据、建议动作、风险级别和置信度的结构化输出 |
| 高风险主动提醒 | 主动展开策略已实现；生产分析器尚不生成 P0 或 P1，因此当前不会自动触发 |
| 认知持久化 | `WorkUnit` 与 `Insight` 统一写入原子快照 `cognition.json` |
| 项目简报 | 本机模板生成，按项目预览和授权。支持安卓离线阅读、独立 Pages 密文、回环 RSS 和笔记单向导出，渠道默认关闭 |

完整限制与后续方向见[当前状态](docs/status.md)。产品方向与阶段决策见 [RFC-0003](docs/rfcs/RFC-0003-workunit-cognition-ledger.md)。

## 快速开始

### 环境

- Node.js 20（与 CI 一致）。
- 当前稳定版 Rust 工具链。
- Tauri 2 对应平台的系统依赖；Windows 还需要 WebView2。

Windows 是当前主要验证平台。Linux 与 macOS 会在 CI 中完成编译、Clippy 和单元测试，但桌面窗口行为及适配器端点发现仍需实机验证。

### 开发模式

```powershell
npm install
npm run tauri dev
```

也可以在 Windows 上运行 `dev.cmd`。

### 构建安装包

```powershell
npm run tauri build
```

Windows 只构建 NSIS 安装包：

```powershell
npm run tauri build -- --bundles nsis
```

### 配置 LLM（可选）

启动后右键胶囊，选择“打开设置…”，再填写模型配置：

| 设置 | 说明 |
|---|---|
| 模型提供商 | `openai`、`google` 或 `anthropic` |
| 模型名 | 由对应提供商支持的模型标识 |
| Base URL | 可选，用于 OpenAI 兼容服务或代理 |
| API Key | 加密后持久化在本机；调用时作为鉴权凭据发送给所选提供商 |
| 每日调用上限 | 默认 80 次；旧卡片链路耗尽后把已通过门控的上下文写入批处理，等待额度恢复 |

设置面板中的“出稿来源”会分别统计本地证据、LLM 与模板兜底。只有其中的 LLM 计数能证明当前实例实际走过模型出稿链路。

## 接入 Agent

| Agent | 推荐入口 |
|---|---|
| opencode | TypeScript 插件 |
| Claude Code | Node 钩子或 Rust bridge 支持[明确的命令失败](docs/briefings.md)，另有只读 JSONL watcher |
| Codex | 在「设置 → Codex 本地接入」连接一个 Git 仓库，其他主会话可单独开启状态和文件夹名。旧版 `notify` 脚本仅报告完成 |
| Trae | Node 钩子 |

使用 Codex 桌面端时，输入任务所在仓库的根目录绝对路径并点击「连接」。KVBA 在本机核对会话和回合目录，跳过对话正文，保留 Codex 现有配置。圆点的蓝色标记表示近期有回合活动，数字表示待看卡片数。点击圆点查看主会话，有卡片时点「详情」展开。依次勾选「显示其他目录的主会话状态」和「显示这些项目的文件夹名」，就能按文件夹名区分同时运行的项目。标有「仅状态」的项目不会触发 Git 检查、发卡或简报。

**点「看变化」了解当前项目。** 面板按变化、影响和验证步骤展示本地工作区与最近提交的差别。「查看依据」会列出仓库内的相对文件名和可定位的行号。手动查看不会入队。当前仓库正常结束回合时，能核实的新变化会合成一张卡。点圆点可直接阅读，点「已读」归档。未采集测试结果时显示「测试结果未知」。

已有钩子直接指向旧桌面仓库时，请按[迁移说明](docs/adapters.md#外部适配器的安装位置)更新路径。外部适配器从 `endpoint.json` 发现本机端点，内置的 Codex 检测直接使用本地事件存储。

## 工作方式

```text
Coding Agent
  → 适配器上报归一化事件
  → KVBA 在回合边界聚合 WorkUnit
  → Git 快照与测试命令形成证据
  → 确定性分析器生成 Insight
  ├─ 主洞察投影为队列卡片
  └─ 已保存的认知快照生成独立简报
```

用户可以在胶囊中查看或跳过主洞察投影。旧链路的审查卡在用户反馈“不满意”时会生成下一轮优化提示词，写入剪贴板及项目下的 `.kvba/next-prompt.md`；新的 Insight 投影尚未接入这条动作闭环。队列最多保留 3 张卡片；暂停、隐藏胶囊、打开设置和退出均可通过胶囊或托盘菜单完成。

点击「来一道题」进入单选练习。选择答案或点击「不知道，看看答案」就会看到解析和依据。练习使用已连接仓库可核实的前端或桌面配置，缺少依据时明确显示「Git 基础练习」。练习不调用模型、不记录答案、不占用队列，也不会混入项目简报。

旧门控仍用于兼容知识卡片和缺少回合边界的 Claude JSONL watcher。

## 架构摘要

```text
kvba-adapters（独立仓库）
  └─ POST /kvba/events（本机回环 + 鉴权）
src-tauri/src/
  ├─ events/       事件校验、判重与滚动日志
  ├─ workunit/     回合聚合与 Git/测试证据
  ├─ insight/      确定性洞察生成与主洞察选择
  ├─ briefing/     本地目录、RSS、Obsidian 与 QQ 查询试读
  ├─ cognition_store.rs  WorkUnit 与 Insight 原子快照
  ├─ workflow.rs   自动链路编排
  └─ gate/queue/llm/memory/ 兼容门控、投递、模型与记忆
src/
  └─ Vue 3 胶囊、设置、历史与决策日志
```

设计边界、故障语义和源码映射见[当前架构](docs/architecture.md)。

## 本地数据与隐私

Windows 默认数据目录为 `%APPDATA%\dev.kvba.app`：

| 文件 | 用途 |
|---|---|
| `endpoint.json` | 当前进程的端口与鉴权信息 |
| `settings.json` / `secrets.enc` | 普通设置与加密后的模型密钥 |
| `queue.json` / `history.json` | 待消费队列与历史记录 |
| `cooldown.json` / `budget.json` / `stats.json` | 节奏、预算与运行统计 |
| `decision-log.jsonl` | 旧门控决策日志 |
| `projects/<project-key>/events.log` | 最近 200 条归一化事件 |
| `projects/<project-key>/facts.json` | 兼容记忆层的项目事实 |
| `projects/<project-key>/cognition.json` | `WorkUnit` 与 `Insight` 的单一原子快照 |
| `projects/<project-key>/briefings.json` | 简报、订阅凭证摘要、归档位置与处理记录 |

`cognition.json` 不存在时，KVBA 按以下规则读取旧数据：

1. `work-units.json` 与 `insights.json` 都有效时，立即生成新快照。
2. 只存在一份时，把有效侧恢复到内存，但不立即迁移。
3. 任一旧文件无法解析，或现有 `cognition.json` 损坏时，阻止后续覆盖。

旧文件始终保留，给人工恢复留出机会。

Windows 日志位于 `%LOCALAPPDATA%\dev.kvba.app\logs\KVBA.log`。Linux/macOS 的实际目录以 Tauri 返回的应用数据目录和日志目录为准；当前适配器在 macOS 上的默认发现路径存在不一致，见[当前状态](docs/status.md)。

## 开发与文档

```powershell
npm run build
Push-Location src-tauri
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
Pop-Location
```

桌面 CI、跨仓联调和发布规则见[工程指南](docs/engineering.md)。

| 文档 | 作用 |
|---|---|
| [文档导航](docs/README.md) | 文档职责、权威层级与阅读路径 |
| [适配器指南](docs/adapters.md) | 桌面接入、外部钩子迁移和能力矩阵 |
| [当前架构](docs/architecture.md) | 已实现的数据流、存储和边界 |
| [当前状态](docs/status.md) | 已实现能力、已知限制与下一步 |
| [工程指南](docs/engineering.md) | 贡献规则、检查命令、CI 与发布 |
| [RFC-0003](docs/rfcs/RFC-0003-workunit-cognition-ledger.md) | WorkUnit 中心架构的方向决策 |
| [RFC-0004](docs/rfcs/RFC-0004-project-briefings.md) | 项目简报阅读与归档提案 |
