# 工程指南

> 状态：Current ｜ 受众：贡献者与维护者 ｜ 权威范围：长期工程规则、验证命令、CI 与发布 ｜ 最近核对：2026-12-24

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

## 运行桌面应用

### 环境

- Node.js 20（与 CI 一致）。
- 当前稳定版 Rust 工具链。
- Tauri 2 对应平台的系统依赖；Windows 还需要 WebView2。

Windows 是当前主要验证平台。Linux 与 macOS 会在 CI 中完成编译、Clippy 和单元测试，但桌面窗口行为及适配器端点发现仍需实机验证。

### 开发模式

```powershell
npm ci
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

本地联调 QQ 私聊时，在 NapCat 登录机器人号并启用 OneBot v11 正向 WebSocket。在仓库根目录执行 `npm run build`，再构建带前端资源的程序。以下命令会打开绑定页，未绑定时尝试连接本机的 3001 端口。用好友账号私发配对码并在桌面确认后，才会启用私聊。步骤见[QQ 私聊](briefings.md#qq-私聊)。

```powershell
cargo build --manifest-path src-tauri/Cargo.toml --locked --release --features tauri/custom-protocol --bin kvba
.\src-tauri\target\release\kvba.exe --qqbot
```

若本机已有免令牌的 3001 端口服务，可单独运行下列只读测试。它只核对登录和在线状态，不配对、不发送消息。已配置令牌时直接通过界面联调，保留原有鉴权。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib briefing::qq::tests::napcat_login_status_read_only -- --ignored --exact
```

### 配置模型

启动后右键胶囊，选择“打开设置…”，再填写模型配置：

| 设置 | 说明 |
|---|---|
| 模型提供商 | `openai`、`google` 或 `anthropic` |
| 模型名 | 由对应提供商支持的模型标识 |
| Base URL | 可选，用于 OpenAI 兼容服务或代理 |
| API Key | 加密后持久化在本机；调用时作为鉴权凭据发送给所选提供商 |
| 每日调用上限 | 默认 80 次模型分析。一次分析含契约重试，手动「测试连接」另发一次诊断请求，不计入分析额度。旧卡片链路耗尽或无法确认用量时，暂存通过门控的上下文等待恢复 |

设置面板中的“出稿来源”会分别统计本地证据、LLM 与模板兜底。只有其中的 LLM 计数能证明当前实例实际走过模型出稿链路。

## 仓库地图

| 仓库 | 主要内容 |
| --- | --- |
| 本仓库 | 桌面授权、设置与 `CODEX_HOME` 路径解析、轮询和连接生命周期、事件入库、项目接手与简报发布 |
| [kvba-adapters](https://github.com/nisconder/kvba-adapters) | Codex 本地解析库、Qoder 和 Claude Code 钩子、opencode 插件、可选的旧版 `codex-notify` |
| [kvba-android](https://github.com/nisconder/kvba-android) | 只读简报，负责解密、离线阅读、通知和本机 RSS |

| 路径 | 作用 |
|---|---|
| `src-tauri/` | Tauri 2 与 Rust 核心 |
| `src/` | Vue 3 胶囊与设置界面 |
| `src-tauri/src/project_state/` | 仓库采样、检查摘要、决策和版本确认 |
| `src-tauri/vendor/kvba-codex-local/` | [从适配器仓库同步](#更新-codex-本地解析库)的固定源码副本 |
| `shared/agent.rs` | 桌面与原生适配器共用的端点结构和辅助宏 |
| `adapters/github-pages/site/` | 桌面发布器识别的静态站点模板，含隐藏的 `.nojekyll` |
| `tests/` | 桌面界面和可选的跨仓检查 |
| [KVBA.code-workspace](../KVBA.code-workspace) | 可选的 VS Code 入口，使用相对路径打开三个源码仓库 |
| `docs/` | 当前文档、RFC 与历史材料 |
| `.github/workflows/` | 桌面 CI 和发布流水线 |

`kvba-android` 和 `kvba-adapters` 与桌面仓库并列，各自拥有依赖、测试、文档和 CI。桌面在 `src-tauri/Cargo.toml` 中固定 `kvba-codex-local = { path = "vendor/kvba-codex-local", version = "=0.1.0" }`，使用自己的 `Cargo.lock`。单独检出桌面仓库即可构建，无需兄弟仓库、子模块或从远端拉取适配器提交。跨端协议变更按仓库分别提交，记录配套版本和联调结果。

只使用一个仓库时直接打开它的目录。如果各仓库的本地名称不同，可在 VS Code 中另存工作区后调整路径。工作区不加载 Pages 仓库、真实简报或签名配置。

## 本地验证

### 一轮 Gauntlet 回归

先按下文准备前端依赖、Playwright 和浏览器，在本机缓存好 Cargo 依赖。Windows 默认使用 Edge，可通过 `KVBA_BROWSER` 指定其他已安装的浏览器通道。以下命令在桌面仓库根目录运行，任选一条。

```powershell
node tools/gauntlet.mjs
node tools/gauntlet.mjs --stress --history --screenshots --adapters ../kvba-adapters
```

默认依次检查内置 Codex 解析库、前端类型及构建、Rust 格式和 Clippy、离线测试、合成历史压力测试、跨进程写入与强杀恢复、界面测试。Windows 还会在独立进程验证变更卡、同秒回合、项目接手、解读预览和本机 RSS。命令失败、指定的 Rust 集成用例未运行、子进程计数或断点记录不完整、Node 测试跳过或取消、未生成请求的截图，以及检测到 Git 提交切换都会使本轮失败。Windows 的本地接手样本还会核对起始提交。修复后重新运行，每轮日志单独保存在 `.kvba/verification/gauntlet-*`。`summary.json` 记录起始版本、是否有本机改动、每步日志名、耗时和通过情况。未提交文件仍需自行保持稳定。

- `--process-only` 只运行独立进程恢复测试并核对实测计数，适合在依赖已缓存的环境和 CI 使用。可与 `--stress` 合用。
- `--stress` 追加 16 轮六进程同版本竞争、384 次额度申请、96 段提示追加、4 轮分阶段强杀和 96 次按时间强杀。仅使用临时目录中的虚构数据。详情见下文。
- `--history` 需要本仓库完整历史。回放接手基线、变更卡和简报，生成历史接手样本。Windows 还会只读采样当前工作区，连续核对六次，再把结果交给无头浏览器。请在采样期间保持工作区稳定。
- `--screenshots` 保存界面截图。与历史回放合用时，截图和样本可能包含当前仓库的文件名、文档片段及提交标题，请留在本机。
- `--adapters <目录>` 比对指定的本地适配器仓库。Windows 还会执行该目录中的 Qoder 钩子，请只指定可信的源码目录。

脚本只选取能隔离运行的集成用例，不会安装依赖、打开真实会话、连接手机或发布站点。它也不会覆盖下文单独导出的接手样本。

### 单独复现写入竞争和强杀恢复

在仓库根目录运行，Cargo 依赖需已缓存。按完整测试名选择，避免启动依赖私人会话或设备的其他测试。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --lib state::process_tests::crash_recovery -- --ignored --exact --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --lib state::process_tests::stress_writers -- --ignored --exact --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline --lib state::process_tests::timed_restarts -- --ignored --exact --nocapture
```

父进程用管道同时放行竞争者，等待子进程确认到达目标位置后，用创建时取得的子进程句柄终止并回收。每次重启重新打开同一个临时数据目录，检查提交内容、重复项、计数与备份。生产程序不编译这些停点。Windows 分支还使用无窗口 Tauri、回环 HTTP 端点与本机模拟模型，验证事件重报和已保存稿件的复用。

定时测试在一次启动校验完成后等待不同的时间，直接终止连续发卡和作答的子进程，不挑选文件或写入步骤。父进程检查子进程在终止前仍存活，回收时核对退出状态。每次重启在继续发卡前对照磁盘上的队列、历史、主题冷却和累计数，防止载入时去重掩盖磁盘上的重复行。最后一个进程只核对恢复结果。

单独的回执文件位于被测数据目录之外。查看 `timed-restarts.log` 的 `kvba-timers.receipts`，从首字符起依次表示发卡、作答，再发卡、再作答。`a` 表示操作已经确认，`r` 表示写入已提交，原进程还没确认就被终止。每次重启必须保留已确认的全部操作，至多补一条回执。Gauntlet 分别核对两种操作的确认数，还要求实际命中过恢复记录和至少一条补记。若本机跑完仍没有命中，测试会报告覆盖不足。临时文件命中次数随机器负载变化。

恢复日志末尾的 `kvba-processes` 记录进程的启动、正常结束和终止数，分别按操作与写入位置统计强杀次数。Gauntlet 会核对总数，并单独检查候选与成功写入数、额度通过与拒绝数、提示词段数和迁移备份次数。`synced` 位于临时文件刷新后、发布前，`replaced` 位于文件名切换后。另行覆盖发布笔记前后、卡片投递后与回执写入前。强杀覆盖进程退出，未模拟硬件断电、磁盘控制器丢写或第三方程序强行替换文件。

提示词每轮强杀 9 次。空目录和已有旧稿分别覆盖持锁后（`locked`）、新段写到半个 UTF-8 字符时（`partial`）、同步后尚未发布（`staged`）和发布完成（`flushed`）。首次创建另测硬链接已发布但临时名尚未删除（`linked`）。父进程先检查强杀后的目标和暂存字节，再允许重试，核对完整段数、旧稿原始字节和剩余文件名。已有旧稿的 `partial` 与 `staged` 还要求第二个进程实际遇到锁冲突，待原写入者被终止后由它接手并只追加一次。

在 Unix 上，首次发布新快照和损坏设置的备份还会停在 `linked`。此时正式文件和临时文件指向同一份数据。测试直接用独立保存接口重试，检查原件、链接数和写入结果，避免桌面启动时的清理掩盖独立接口的恢复问题。

### 前端

```powershell
npm ci
npm run lint
npm run test:lint
npm run build
```

`npm run lint` 在本机、PR 的前端任务和常规 Gauntlet 中检查以下两项。只运行进程恢复的 `--process-only` 不包含这两项。

- **应用版本**。以根目录 `package.json` 为准，核对 npm 锁文件的顶层和根包、Tauri 配置、Cargo 清单的主包及锁文件中本地 `kvba` 的版本。发布标签仍由发布流程核对。检查器只识别当前 Cargo 文件的表头与单行双引号写法。
- **Tauri 命令**。从 `src-tauri/src/lib.rs` 的 `commands!` 读取注册名，核对 `src/` 下 TypeScript 和 Vue 脚本中从 Tauri core 导入的 `invoke` 静态调用，含当前 `read` 与 `cardAction` 双层箭头封装。发现未注册命令时，先核对拼写和调用意图，切勿直接扩大可调用接口。允许后端保留未被前端调用的命令。识别到的动态参数和插件命令只提示人工复核。此检查不追踪任意间接调用，也不验证参数和权限。

更改注册宏、调用封装或清单格式时，随改动更新 `tools/lint-*.mjs` 和正反例，运行 `npm run test:lint`，再核对实际扫描数量是否符合预期。

如需保存界面验收截图，先把 `KVBA_UI_EVIDENCE` 指向独立的绝对路径目录，再执行 `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib briefing::pages::tests::local_qr_renders_without_network -- --exact` 生成虚构配对样本。普通测试不用设置这个环境变量。

构建后，若 Node 能加载 `playwright` 且本机有 Chromium，可在仓库根目录运行以下界面测试。Windows 使用已安装的 Edge 时先设置 `$env:KVBA_BROWSER = "msedge"`。

```powershell
node --test tests/capsule.cjs tests/handoff-view.cjs
```

`capsule.cjs` 加载本地构建产物，检查会话状态、菜单入口、变更卡、翻卡草稿、中文输入法选字、从胶囊直达已连接项目和按需读取渠道。它还会运行 `pending-exit.cjs`，检查断开与退出确认、连接恢复和过期回包。`handoff-view.cjs` 在内存中构建接手页，检查窄屏、不同目录的检查范围、证据跳转、决策冲突、撤回和标记已读的版本。两者都模拟桌面命令，默认使用虚构数据。

变更目录用实际面板尺寸 344 × 452 检查长标题、当前项、直接跳转、返回正文和切换时收起旧依据。单项不显示目录。预览应无写入，队列卡点一次「已读」只应产生一次 `queue_mark_read`。

### Rust 主程序

```powershell
Push-Location src-tauri
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
Pop-Location
```

### 项目接手测试

在 Windows 上从桌面仓库根目录逐条执行，每条命令使用独立的无窗口 Tauri 进程和临时数据目录。`windows_handoff_round_trip` 用临时 Git 仓库检查首次读取、决策冲突、按版本确认、重启恢复和损坏保护。`windows_handoff_checkout` 只读采样本仓库，核对没有工作回合时的能力和重复读取结果，运行期间请保持工作区稳定。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib project_state::tests::windows::windows_handoff_round_trip -- --ignored --exact --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib project_state::tests::windows::windows_handoff_checkout -- --ignored --exact --nocapture
```

要复核当前检出的项目在接手页中的呈现，先完成[前端构建与浏览器准备](#前端)，再在独立的 PowerShell 终端运行下列命令。导出会覆盖 `.kvba/verification/handoff-checkout/view.json`，需要保留上次结果时先另存。测试使用隔离的项目记录，导出内容和截图仍可能包含仓库中的文件名、文档片段及提交标题，请勿直接上传。

```powershell
$env:KVBA_EXPORT_LOCAL_HANDOFF = '1'
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib project_state::tests::windows::windows_handoff_checkout -- --ignored --exact --nocapture
if ($LASTEXITCODE) { throw '接手页导出失败' }
$env:KVBA_UI_CHECKOUT = (Resolve-Path -LiteralPath .kvba/verification/handoff-checkout/view.json -ErrorAction Stop).Path
node --test tests/handoff-view.cjs
```

确认测试输出包含 460 像素亮色和 320 像素暗色两项本机项目检查。它们用导出的结果替换模拟数据，核对首屏、可用的关系视图和阅读操作。桌面命令仍由测试模拟。设置 `KVBA_UI_EVIDENCE` 后可保存界面截图。

要用 Rust 返回的接手数据验证胶囊入口，先完成前端构建，并确认本地保留了 `b4dca29` 和 `b4dca29~3` 两个提交的文件树。`src-tauri/src/project_state/tests.rs` 中的 `export_handoff_ui_fixture` 用它们和模拟的决策、执行记录生成样本。以下命令在单独的 PowerShell 终端运行，未设 `KVBA_TEST_HANDOFF` 时胶囊测试使用内置样本。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib project_state::tests::export_handoff_ui_fixture -- --ignored --exact
$env:KVBA_TEST_HANDOFF = (Resolve-Path -LiteralPath .kvba/verification/handoff-ui/sample.json).Path
node --test --test-name-pattern="接手" tests/capsule.cjs
```

### Codex 桌面接入

Windows 可在独立进程验证 Codex 本地接入。测试使用临时工作区和两个目录的虚构主会话，在真实 Tauri 事件总线上核对活动、回合结束、Git 变更与发卡。另一目录的活动和旧版通知均不能生成项目事件或卡片。用「已读」归档后复用相同工作区再完成一次回合，第二次应有新工作单元，但没有新卡或满意度反馈。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::windows_repository_to_card -- --ignored --exact --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::windows_preview_only_changes -- --ignored --exact --nocapture
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib workflow::tests::windows_two_turns_in_same_second -- --ignored --exact
```

第二项用一个普通测试声明核对「看变化」里能查到依据，自动队列和历史为空。

只有在用户明确授权、当前仓库有正在进行的 Codex 回合时，才运行下列只读核对。它要求检测到当前仓库的实际活动并成功读取该仓库的 Git 变更，只报告状态和数量，不写入 KVBA 生产目录。另有跨目录状态授权时可为测试进程设置 `KVBA_VERIFY_ALL_STATUS=1`。另有名称授权时可再设置 `KVBA_VERIFY_SHOW_NAMES=1`，只报告具有名称的行数。

```powershell
$env:KVBA_VERIFY_CODEX_PROJECT = (Get-Location).Path
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::live_project_metadata -- --ignored --nocapture
```

在上述授权范围内，若本仓库有可投递的工作区变更，Windows 还可以复核从两个虚构主会话到真实 Git 变更卡的流程。测试限定当前源码仓库，用临时目录保存会话、队列、历史和认知数据，检查其他目录不会创建项目。工作区干净或只有被过滤的变更时不适用。若提示 `noFinding` 且当前改动只新增普通测试或公开函数声明，可保留下面的项目变量并改跑 `codex::tests::windows_readonly_worktree_preview`，核对本仓库的手动预览。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib codex::tests::windows_readonly_worktree_to_card -- --ignored --exact --nocapture
```

长回合回溯、重复上下文和游标测试随解析库维护。桌面证据验证另见[简报与变更卡的独立历史回放](briefings.md#本地-codex-变更卡的独立回放)。

## 跨仓验证

### 更新 Codex 本地解析库

`kvba-adapters/adapters/codex-local/` 是 `kvba-codex-local` 的源码目录，使用独立的 `Cargo.lock`。rollout 文件发现、游标、解析、同仓限制、跨目录匿名状态和 `kvba.event.v1` 事件规范化都在这里修改和测试。不要手改桌面副本。

从桌面仓库根目录运行以下检查。前两条只需桌面仓库，分别核对 `source.json` 中的源码摘要、Cargo 版本与锁文件，以及同步工具的行为。第三条再比对同级仓库中记录的提交。

```powershell
node tools/vendor-codex-local.mjs --check
node --test tests/vendor-codex-local.cjs
node tools/vendor-codex-local.mjs --check ../kvba-adapters
```

更新时，先用 `cargo test --locked --manifest-path ../kvba-adapters/adapters/codex-local/Cargo.toml` 验证解析库。在适配器仓库提交后，从桌面仓库执行 `node tools/vendor-codex-local.mjs --sync ../kvba-adapters <完整提交号>`，将占位符换成该提交的 40 位哈希。工具只导入该提交的清单和 Rust 源码，并生成 `source.json`。若库版本变化，同步调整桌面精确版本和锁文件，再运行上述检查与桌面测试。

### 外部适配器

外部钩子的[安装说明](https://github.com/nisconder/kvba-adapters/blob/main/docs/installation.md)和[开发验证](https://github.com/nisconder/kvba-adapters/blob/main/docs/development.md)在适配器仓库。旧路径的迁移见[接入指南](adapters.md#外部适配器的安装位置)。

[Qoder 钩子](adapters.md#qoder)、安装工具和合成转录样本都在 `kvba-adapters`。在该仓库根目录运行 `npm run test:qoder`，参见[安装与旧路径迁移](https://github.com/nisconder/kvba-adapters/blob/main/docs/qoder.md)。桌面测试 `migrated_qoder_events_close_only_the_retried_directory` 用 `tests/fixtures/qoder-v1.jsonl` 回放归一化事件，验证 README 中两个目录的复查示例。

Windows 上可再使用同级仓库的钩子做一次端到端检查。下面的测试在临时 Git 仓库实际执行三次 Node 测试，把退出码和输出写入模拟的 Qoder 转录，用指定的钩子向隔离的桌面回环端点投递。`web` 失败、`desktop` 通过、`web` 修复并通过后，接手页待确认数应依次为 1、1、0。测试还会重复发送每个回合的 `Stop`，并从磁盘恢复后核对结果。无需安装钩子或启动 Qoder，不会读取现有会话。

```powershell
$env:KVBA_TEST_QODER_HOOK = (Resolve-Path -LiteralPath ../kvba-adapters/adapters/qoder-hook/kvba-qoder-hook.mjs -ErrorAction Stop).Path
cargo test --locked --offline --manifest-path src-tauri/Cargo.toml --lib project_state::tests::qoder::windows_qoder_check_round_trip -- --ignored --exact --nocapture
```

仅当共用端点结构或辅助宏有变化时，从本仓库同步 `shared/agent.rs` 到适配器仓库同名位置。下面的检查还会比对本机已安装的 opencode 插件，未安装时跳过该项。

```powershell
# 从桌面仓库根目录运行。省略参数时默认查找同级 kvba-adapters。
node tests/check-adapters.cjs ../kvba-adapters
```

### 安卓阅读器

`kvba-android` 根目录含 Gradle Wrapper、调试构建和设备验收说明。原 `android-reader/` 下的内容已移到该仓库根目录。需要联调配对、解密、已读、提醒或汇总时，在桌面仓库运行以下命令。

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --lib briefing::pages::tests::android_editions -- --ignored --exact
```

测试默认在 `src-tauri/target/reader-fixture/` 写入虚构的 `example.code` 和十份 `example-1.json` 到 `example-10.json`，不访问网络。需要保留上次的测试配对时，可先把 `KVBA_READER_FIXTURE` 设为另一个空目录的绝对路径。按[安卓开发指南](https://github.com/nisconder/kvba-android/blob/main/docs/development.md#与桌面端联调)将这 11 个文件复制到安卓仓库的 `app/build/reader-fixture/` 并重建测试 APK。只能用于独立调试应用，禁止将该目录提交到任一仓库。

USB 验收需要独立授权的设备、adb、手机上的 curl 和未被占用的手机端口。指定 `KVBA_ANDROID_SERIAL` 后运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked --lib briefing::tests::android::usb_reader -- --ignored --exact --nocapture`。可选 `KVBA_READER_PROMPT=1` 暂停各步骤，临时目录提供虚构 RSS 地址。测试不会打开其他应用。完成后检查 `adb reverse --list`。Pages 测试使用独立仓库和虚构数据，不依赖此转发。

## 文档验证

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

- Ubuntu 上的 Codex 固定副本校验、同步工具测试、版本和命令检查及其测试、前端类型检查和 Vite 构建。
- Windows、Ubuntu、macOS 上桌面 Rust 工程的 rustfmt、Clippy `-D warnings` 和单元测试。
- Windows 在独立进程验证 Codex 虚构会话到 Git 证据卡片和窗口通知、同秒回合、临时仓库接手与恢复。CI 不读取真实会话。

适配器的 Node、插件和原生工程检查随 `kvba-adapters` 维护。安卓单测、Lint 与调试 APK 构建随 `kvba-android` 维护。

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
