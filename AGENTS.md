# KVBA 桌面端协作

先看 [工程指南](docs/engineering.md)、[当前架构](docs/architecture.md) 和 [当前状态](docs/status.md) 中与任务相关的部分。确认修改落在 WorkUnit / Insight 链路还是旧门控兼容路径。按 [文档分工](docs/README.md) 更新对应说明，历史复盘用于查事故原因。

## 改动边界

- 分析、适配器或持久化失败时让 Agent 继续工作。遇到写入风险，保留内存结果并记录可定位的失败原因。
- 改 Tauri 命令或事件时一起核对 Rust 定义、注册、Serde 字段、前端调用和测试替身。分别检索 snake_case 和 camelCase。先检查现有命令和权限边界，避免仅为通过 lint 就注册接口。
- 修改异步界面时，复核切换项目、关闭窗口和迟到回包。可复用 `src/lib/ui.ts` 的订阅与快照工具。保存期间的后续输入要保留，用延迟回包测试验证。
- 改简报或 QQ 投递前，按 [渠道说明](docs/briefings.md) 核对授权范围、收件人和发送回执。用虚构数据验证撤权和断线，区分本地模拟、服务确认与用户实际收到。
- 内置 Codex 解析库从适配器仓库固定提交同步，按工程指南更新。用 `node tools/vendor-codex-local.mjs --check` 核对副本。

## 验证与交付

- 在根目录运行 `npm run lint`。改检查器或命令封装时再跑 `npm run test:lint`，确认该报错的反例确实失败。
- 前端改动运行 `npm run build`。涉及界面行为时，按工程指南准备 Playwright 和浏览器，运行 `node --test tests/capsule.cjs tests/handoff-view.cjs`。
- Rust 改动在 `src-tauri/` 运行 `cargo fmt --all --check`、`cargo clippy --all-targets --locked -- -D warnings` 和 `cargo test --locked`。跨进程写入变更另在根目录运行 `node tools/gauntlet.mjs --process-only`。忽略测试按确切用例选择，避免批量触发真实设备或私人会话。
- 修改协议、常量、路径或命令时同步更新权威文档。用两种独立证据复核重要的否定结论。交付时分开说明静态检查、模拟测试和实机验证，注明未覆盖项。
- 提交使用英文 Conventional Commits，PR 用中文。保留与任务无关的工作区修改。
