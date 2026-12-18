# 工程指南

> 状态：Current ｜ 受众：贡献者与维护者 ｜ 权威范围：长期工程规则、验证命令、CI 与发布 ｜ 最近核对：2026-12-15

## 开始修改前

1. 先读[当前架构](architecture.md)和[当前状态](status.md)，确认修改落在新 WorkUnit/Insight 链路还是旧门控兼容路径。
2. 用代码和可执行测试验证假设。结论分为“静态审计”“单元测试”“端到端实测”，不要跨级表述。
3. 工作区可能包含他人的修改；只编辑任务相关文件，不清理不属于本次任务的变更。

历史事故与被否证假设保留在[复盘记录](复盘与工程约定.md)，不再由它承担当前规范和待办管理。

## 长期规则

1. **绝不阻塞 Agent。** 适配器、分析器、持久化与 UI 的失败都必须可降级；若数据安全要求停止写入，应明确记录并保留内存结果。
2. **证据先于叙事。** “没有搜到”不等于“不存在”；重要否定结论至少用两种独立方式复验。
3. **错误必须可证伪。** 日志说明发生在哪一层、观察到了什么、下一步如何区分原因，避免永远为绿的状态灯。
4. **跨文件契约一次完成。** 修改函数签名、事件字段、Serde 别名或命令注册时，同一次编辑覆盖定义、调用点和测试，避免热重载宿主运行中间态。
5. **每次保存都可能部署。** 在运行 `tauri dev` 时，落盘前先保证 Rust 代码至少能通过 `cargo check`。
6. **一个事实只维护一处。** 当前状态写在 `status.md`，当前架构写在 `architecture.md`，决策原因写在 RFC。
7. **代码与文档同提交。** 改常量、路径、命令、协议或平台支持时同步更新对应权威文档。
8. **关键修改完成后重新检索。** 对字段名、命令名、文件路径和旧术语做全仓复验，不依赖编辑工具的成功提示。
9. **提交信息使用英文 Conventional Commits。** 例如 `fix: ...`、`docs: ...`、`refactor: ...`；PR 标题与正文按项目协作语境使用中文。

## 仓库地图

| 路径 | 作用 |
|---|---|
| `src-tauri/` | Tauri 2 与 Rust 核心 |
| `src/` | Vue 3 胶囊与设置界面 |
| `adapters/` | Agent 适配器正本 |
| `.opencode/plugins/` | opencode 项目部署副本 |
| `docs/` | 当前文档、RFC 与历史材料 |
| `.github/workflows/` | CI 与发布流水线 |

opencode 插件正本与部署副本必须完全一致：

```powershell
$source = Get-FileHash adapters\opencode-plugin\kvba-plugin.ts
$copy = Get-FileHash .opencode\plugins\kvba-plugin.ts
if ($source.Hash -ne $copy.Hash) { throw "opencode 插件副本未同步" }
```

## 本地验证

前端：

```powershell
npm install
npm run build
```

若本机已有可供 Node 加载的 `playwright` 和 Chromium，可在构建后运行 `node --test tests/capsule.cjs`。Windows 使用已安装的 Edge 时可在该终端先设置 `$env:KVBA_BROWSER = "msedge"`。测试拦截浏览器请求，仅加载本地构建产物和模拟的桌面命令，覆盖浅色与深色、跨目录计数、名称开关、近期状态、查看变化及依据、Git 出错重试、已读、队列满时的独立练习和键盘答题。

变更目录用实际面板尺寸 344 × 452 检查长标题、当前项、直接跳转、返回正文和切换时收起旧依据。单项不显示目录。预览应无写入，队列卡点一次「已读」只应产生一次 `queue_mark_read`。

Rust 主程序：

```powershell
Push-Location src-tauri
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
Pop-Location
```

Windows 可在独立进程验证 Codex 本地接入。测试使用临时工作区和两个目录的虚构主会话，在真实 Tauri 事件总线上核对活动、回合结束、Git 变更与发卡。另一目录的活动和旧版通知均不能生成项目事件或卡片。用「已读」归档后复用相同工作区再完成一次回合，第二次应有新工作单元，但没有新卡或满意度反馈。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::windows_repository_to_card -- --ignored --nocapture
```

只有在用户明确授权、当前仓库有正在进行的 Codex 回合时，才运行下列只读核对。它要求检测到当前仓库的实际活动并成功读取该仓库的 Git 变更，只报告状态和数量，不写入 KVBA 生产目录。另有跨目录状态授权时可为测试进程设置 `KVBA_VERIFY_ALL_STATUS=1`。另有名称授权时可再设置 `KVBA_VERIFY_SHOW_NAMES=1`，只报告具有名称的行数。

```powershell
$env:KVBA_VERIFY_CODEX_PROJECT = (Get-Location).Path
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::live_project_metadata -- --ignored --nocapture
```

在上述授权范围内，若本仓库有可投递的工作区变更，Windows 还可以复核从两个虚构主会话到真实 Git 变更卡的流程。测试限定当前源码仓库，用临时目录保存会话、队列、历史和认知数据，检查其他目录不会创建项目。工作区干净或只有被过滤的变更时不适用。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::windows_readonly_worktree_to_card -- --ignored --exact --nocapture
```

普通单测 `reopening_a_compacted_turn_uses_the_real_start_not_the_repeated_context` 用大于回溯窗口的合成记录复现长回合。应用重启后，列表开始时间和事件时间必须一致，后续上下文记录只能更新最后活动时间。另见[简报与变更卡的独立历史回放](briefings.md#本地-codex-变更卡的独立回放)。

Claude Code Rust 适配器：

```powershell
Push-Location adapters\claude-code
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
Pop-Location
```

Node 适配器至少做语法与 JSON 校验：

```powershell
node --check adapters\claude-code-hook\kvba-claude-hook.mjs
node --check adapters\codex-notify\kvba-codex-hook.mjs
node --check adapters\trae-hook\kvba-trae-hook.mjs
Get-Content adapters\trae-hook\hooks.sample.json -Raw | ConvertFrom-Json | Out-Null
```

只改 Markdown 时，至少执行：

```powershell
git diff --check
rg -n "work-units\.json|insights\.json|P0|P1|KVBA_DATA_DIR|72 项|三 Agent" README.md docs
```

检索结果不是自动失败；它用于确认旧术语是否被明确标成历史或限制。

## CI

`.github/workflows/ci.yml` 在以下场景运行：

- 向 `main` 推送。
- Pull Request。
- 手动触发。

检查项包括：

- Ubuntu 上的前端类型检查与 Vite 构建。
- opencode 插件副本一致性、独立严格 TypeScript 检查。
- Trae 钩子语法与示例 JSON。
- Windows、Ubuntu、macOS 上两个 Rust 工程的 rustfmt、Clippy `-D warnings` 和单元测试。
- Windows 在单独进程运行 Codex 虚构会话到 Git 证据卡片的集成测试，验证 Tauri 窗口通知实际送达。CI 不读取真实会话。

PR 交付前应等待所有必需检查完成，不能用单个平台本地通过代替矩阵结果。

## 发布

`.github/workflows/release.yml` 在版本标签上构建 Windows、Ubuntu 与 macOS 产物。标签去掉 `v` 后必须与 `package.json` 的版本一致。

不要复用已经存在的 `v0.2.0` 标签。发布前应先：

1. 确定下一个语义化版本。
2. 同步 `package.json`、`package-lock.json`、`src-tauri/Cargo.toml` 和 Tauri 配置中的版本。
3. 合并并验证 CI。
4. 创建新的版本标签，再观察发布流水线和产物。

手动触发发布工作流只生成工作流产物，不创建 GitHub Release。

## 文档检查清单

- 链接目标存在，标题锚点可读。
- 当前事实没有复制到多个文件。
- 愿景、已实现和已知限制分别表述。
- 平台支持区分“CI 编译通过”和“实机端到端验证”。
- 隐私文案说明启用 LLM 后会向所选提供商发送上下文与鉴权信息。
- 旧规格和复盘明确标为历史材料。
