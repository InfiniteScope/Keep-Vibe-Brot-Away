# KVBA 文档导航

> 状态：Current ｜ 受众：使用者、贡献者与维护者 ｜ 权威范围：文档分工与阅读入口 ｜ 最近核对：2026-12-20

这里维护桌面端和跨仓接口的说明。先按[仓库分工](engineering.md#仓库地图)找到要修改的仓库。

## 按任务找文档

| 任务 | 首选文档 |
|---|---|
| 了解产品、启动应用 | [项目 README](../README.md) |
| 连接后立即看项目依据、记录决策、确认读到的版本 | [在本机接手项目](briefings.md#在本机接手项目) |
| 从一次操作追到上下游，核对设计理由和代价 | [图解示例](../README.md#沿一条业务流程看懂项目) · [业务流程、设计取舍与接口调用](briefings.md#从一个操作看懂模块之间的关系) |
| 升级到 v3、修复或回退项目快照 | [迁移、修复与回退](architecture.md#迁移修复与回退) |
| 接入 opencode、Claude Code、Codex 或 Qoder | [适配器指南](adapters.md) |
| 从「看简报」配对好友或手机、获取 RSS | [QQ 私聊](briefings.md#qq-私聊) · [手机阅读](briefings.md#在手机上直接阅读) · [直接订阅电脑](briefings.md#直接订阅电脑) |
| 理解当前代码如何工作 | [当前架构](architecture.md) |
| 查看已实现能力与已知限制 | [当前状态](status.md) |
| 验证接手页或生成界面样本 | [项目接手测试](engineering.md#项目接手测试) |
| 更新 Codex 固定源码副本、核对共享文件或准备安卓样本 | [跨仓验证](engineering.md#跨仓验证) |
| 修改桌面代码、运行检查、准备发布 | [工程指南](engineering.md) |
| 理解 WorkUnit 中心架构为什么被采用 | [RFC-0003](rfcs/RFC-0003-workunit-cognition-ledger.md) |
| 评审 QQ Bot、RSS 与 Obsidian 项目简报方案 | [RFC-0004（草案）](rfcs/RFC-0004-project-briefings.md) |
| 回看早期规格和历史排障 | [初始规格](InitPrompt.md)、[复盘记录](复盘与工程约定.md) |

## 文档职责

一个事实只允许有一个持续维护的权威来源：

| 内容 | 唯一真相源 | 其他文档如何引用 |
|---|---|---|
| 产品定位与快速开始 | `README.md` | 只链接，不复制安装步骤 |
| 本机接手、简报与阅读渠道 | `docs/briefings.md` | 从 README 和接入指南链接到对应操作 |
| 桌面接入、授权与旧路径迁移 | `docs/adapters.md` | [kvba-adapters](https://github.com/nisconder/kvba-adapters) 维护 Codex 本地解析库、Qoder 和其他外部钩子 |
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
- [项目接手与简报](briefings.md)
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
