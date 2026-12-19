# KVBA 文档导航

> 状态：Current ｜ 受众：使用者、贡献者与维护者 ｜ 权威范围：文档分工与阅读入口 ｜ 最近核对：2026-12-19

这里维护桌面端和跨仓接口的说明。先按[仓库分工](engineering.md#仓库地图)找到要修改的仓库。

## 按任务找文档

| 任务 | 首选文档 |
|---|---|
| 了解产品、启动应用 | [项目 README](../README.md) |
| 接入 opencode、Claude Code、Codex 或 Qoder | [适配器指南](adapters.md) |
| 通过本机 NapCat 配对 QQ 好友，私聊查询项目简报 | [QQ 私聊](briefings.md#qq-私聊) |
| 理解当前代码如何工作 | [当前架构](architecture.md) |
| 查看已实现能力与已知限制 | [当前状态](status.md) |
| 检查共享文件或准备安卓联调样本 | [跨仓验证](engineering.md#跨仓验证) |
| 修改桌面代码、运行检查、准备发布 | [工程指南](engineering.md) |
| 理解 WorkUnit 中心架构为什么被采用 | [RFC-0003](rfcs/RFC-0003-workunit-cognition-ledger.md) |
| 评审 QQ Bot、RSS 与 Obsidian 项目简报方案 | [RFC-0004（草案）](rfcs/RFC-0004-project-briefings.md) |
| 回看早期规格和历史排障 | [初始规格](InitPrompt.md)、[复盘记录](复盘与工程约定.md) |

## 文档职责

一个事实只允许有一个持续维护的权威来源：

| 内容 | 唯一真相源 | 其他文档如何引用 |
|---|---|---|
| 产品定位与快速开始 | `README.md` | 只链接，不复制安装步骤 |
| 桌面 Codex 检测与旧路径迁移 | `docs/adapters.md` | Qoder 随桌面端维护，其他钩子见[适配器指南](https://github.com/nisconder/kvba-adapters) |
| 安卓本机阅读和设备验证 | [安卓阅读器](https://github.com/nisconder/kvba-android)和[设备测试](https://github.com/nisconder/kvba-android/blob/main/docs/development.md) | 桌面仓库保留配对、发布与[使用指南](briefings.md) |
| 当前实现架构 | `docs/architecture.md` | RFC 只解释决策，不描述每日进度 |
| 当前能力与限制 | `docs/status.md` | README 只保留摘要 |
| 长期工程规则 | `docs/engineering.md` | 历史复盘保留事故证据 |
| 架构决策 | `docs/rfcs/**` | 当前实现文档链接对应 RFC |
| 历史过程 | `docs/InitPrompt.md`、`docs/复盘与工程约定.md` | 不作为当前行为或待办依据 |

当历史文档、RFC 和代码不一致时：

1. “当前行为”以代码及同提交内更新的 `architecture.md`、`status.md` 为准。
2. “为什么这样设计”以已接受的 RFC 为准。
3. 历史文档只说明当时的背景、假设和证据，不自动成为今天的要求。

## 当前文档与历史文档

### 持续维护

- [README](../README.md)
- [适配器指南](adapters.md)
- [当前架构](architecture.md)
- [当前状态](status.md)
- [工程指南](engineering.md)
- [RFC](rfcs/)

### 历史材料

- [初始技术规格与实现任务书](InitPrompt.md)：记录 v0.x 初始方向，已被 RFC-0003 部分取代。
- [复盘与工程约定](复盘与工程约定.md)：保留真实事故、被否证假设和排障证据。
- [旧交接报告](HANDOVER.md)：仅保留兼容入口，不再维护状态副本。

## 维护规则

1. 改了契约、路径、命令、默认值或平台支持范围，必须在同一提交中更新权威文档。
2. 可变状态只写入 `status.md`；不要在 RFC、历史复盘或多个索引中复制。
3. 未经实测的结论标明“静态审计”或“单元测试”，不要写成端到端已验证。
4. 开放缺陷优先进入 GitHub Issue；文档只保留影响用户理解的限制摘要。
5. 中文正文使用全角标点；代码标识符、配置键、事件名和路径使用反引号。
