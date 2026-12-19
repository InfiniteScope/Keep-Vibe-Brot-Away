//! Human-readable, local-only changes for the linked repository.
//! The desktop can show evidence labels. External channels only get a closed
//! category, never the label, checked-out source, test bodies or a command.
// Reconstruct findings from checked text. Do not attach raw source or command bodies.
macro_rules! finding {
    ($kind:expr, $title:expr, $impact:expr, $check:expr; $($source:expr),+ $(,)?) => {
        finding!($kind, $title, $impact, $check => vec![$($source),+])
    };
    ($kind:expr, $title:expr, $impact:expr, $check:expr => $sources:expr) => {
        Item { kind: $kind, title: ($title).into(), impact: ($impact).into(), check: ($check).into(), sources: $sources }
    };
}

mod actions;
mod capture;
pub(crate) use capture::{Opening, Start, committed_batch, finish};
mod behavior;
mod commits;
mod evidence;
pub(crate) use evidence::{Batch, fingerprint, visible};

pub(crate) fn private_recipient(path: &str, text: &str) -> bool {
    let pair = Pair { path: path.to_owned(), old: String::new(), new: text.to_owned() };
    let mut items = vec![];
    tokens::inspect(&pair, &mut items);
    items.iter().any(|item| item.kind == Kind::PrivateRecipient)
}
mod files;
mod focus;
mod observations;
mod protocol;
mod rust_tests;
mod scripts;
mod tokens;
pub(crate) use commits::{CommitWindow, committed};
pub(crate) use focus::Focus;
pub(crate) use scripts::Script;
pub(crate) use {actions::verified_step, rust_tests::verified_case};

use self::{files::Pair, observations::private};
use crate::prelude::*;
use tokens::{Token::*, Tokens};

guides!(pub enum Kind {
    RecipientRecheck => "私聊发送前原有的好友检查发生变化", "撤销权限后可能仍有请求在等待发送。", "核对解绑和排队请求交错时的收件人。";
    SkippedTests => "测试入口改为直接返回成功", "测试步骤可能变绿，但原来的用例没有执行。", "核对流水线实际运行的测试数。";
    PrivateRecipient => "私聊回复增加了收件人校验", "同一个机器人可能收到多位好友的查询。", "对比已绑定和未绑定好友的回复。";
    ReplyOrder => "翻页进度改为等回复成功后再保存", "回执失败可能导致目录和页面不一致。", "模拟发送失败，核对目录编号。";
    AccountSwitch => "重连会核对机器人账号", "同一端口重新上线的可能是另一个账号。", "模拟账号变化，核对连接是否停止。";
    TypeGate => "构建脚本移除了打包前的类型检查", "类型错误可能随打包产物一起交付。", "用有类型错误的样例检查构建是否仍能阻断交付。";
    Display => "会话列表可显示文件夹名", "多项目并行时，可以按目录找到对应任务。", "在设置里切换文件夹名显示，核对其他项目和当前项目的名称。";
    Action => "练习未作答也能看解析", "遇到不会的题，无需先猜一个选项就能查看答案和解析。", "打开一道新题，直接查看解法，核对答案、解析和依据。";
    ReadingFilter => "学习记录可单独看", "开启「学习」后，已授权的渠道也可能读到这些记录。", "打开阅读设置，先预览学习记录会发到哪些渠道。";
    Visibility => "不同目录的主会话可一起看", "即使没有新卡片，也能看到任务在进行还是已结束。", "在两个目录各运行一个任务，核对是否同时显示两行。";
    Rename => "按钮名称有改动", "按原文字查找按钮的教程或自动化测试可能失效。", "按桌面卡片里的新名称完成一次原操作。";
    Toggle => "界面新增可切换选项", "原本固定的行为现在可以选择。", "在桌面变更卡里确认选项，再核对开关前后的效果。";
    Version => "项目版本号有改动", "打包工具和应用内显示的版本可能不一致。", "比对清单、构建产物和应用内的版本号。";
    Timing => "时间限制有调整", "重复操作的间隔或暂存时间可能改变。", "核对桌面卡片里的新时长，测试到期前后的行为。";
    Stream => "新增流式响应完整性测试", "分块读取可能漏掉一行，或把汉字拆成乱码。", "把同一段中文整段和分块读入，对比行数与拼接后的原文。";
    Script => "项目的常用脚本有改动", "原指令可能找不到入口，或执行不同步骤。", "对照项目清单和使用说明，核对入口和实际步骤。";
    Scenario => "新增异常或并发测试", "容易遗漏的场景现在可以单独复查。", "在桌面卡片里找到该用例，复查断言结果。";
    Dependency => "依赖清单有改动", "旧缓存可能掩盖新环境里的安装问题。", "对照锁文件，在干净环境中构建。";
    Automation => "自动化流程新增一步", "下次运行时，可以单独检查这一步的结果。", "查看对应运行记录，核对新步骤是否执行。";
    Test => "新增测试用例", "仅凭用例声明无法判断结果。", "按桌面卡片中的名称筛选，核对执行数量和结果。";
    Publish => "这个包还要禁止发布吗？", "清单取消了原来的发布限制，尚无包已发布的证据。", "若仍限内部使用，请在合并前恢复原设置。否则，请核对目标仓库和可见范围。";
    Interface => "对外函数声明有变化", "调用方可能需要调整，也可能只是文件移动。", "搜索引用并构建调用方，检查相关用例。";
});

// Plain test or function identifiers help lookup and stay out of automatic cards.
queries! { in Kind; automatic(self) -> bool = !matches!(self, Self::Test | Self::Interface); }

records! { derive(Debug, PartialEq, Eq)
pub struct Item { pub kind: Kind, pub title: String, pub impact: String, pub check: String, pub sources: Vec<Source> }

    pub struct Source { pub path: String, pub line: Option<usize>, pub detail: String }

    #[derive(Default)] pub struct Page {
        pub compared_to: Option<i64>, #[serde(default)] pub initial: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub committed: Option<commits::Range>,
        // Derived when a copy is requested by the UI. Never trust saved presentation text.
        #[serde(default, skip_deserializing, skip_serializing_if = "Vec::is_empty")] pub(crate) focus: Vec<Option<Focus>>,
        pub items: Vec<Item>, pub file_count: usize,
        /// Only an explicit preview with no supported observation shows file stats.
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub examples: Vec<Source>,
    }

    #[derive(Default)] pub struct Review {
        pub page: Page,
        #[serde(default,skip_serializing_if="Option::is_none")] pub(crate) evidence: Option<Batch>,
        #[serde(default,skip_serializing_if="Option::is_none")] pub(crate) committed: Option<Batch>,
        #[serde(default,skip_serializing_if="Option::is_none")] pub(crate) start: Option<Start>,
        // Stable evidence identities, not a snapshot of code. Include findings
        // outside the display cap so that an unchanged tree cannot drip-feed cards.
        seen: BTreeSet<String>,
        // Relative paths only, bounded to manifest findings. True means both
        // the file and its original Git blob matched on this specific turn.
        #[serde(default, skip_serializing_if="BTreeMap::is_empty")] pub(crate) manifest_rechecks: BTreeMap<String, bool>,
    }
}

fn compare(changes: &ChangeSet, previous: Option<&WorkUnit>, mut items: Vec<Item>) -> Review {
    let base = previous.filter(|u| u.change_set.base_ref == changes.base_ref);
    let (prior, mut seen) = (base.and_then(|u| Some((u.end_at, &u.change_set.complete_review()?.seen))), BTreeSet::new());
    items.sort_by_cached_key(|i| (i.priority(), i.kind));
    items.retain(|item| {
        let id = item.presentation_id();
        let fresh = !prior.is_some_and(|(_, ids)| ids.contains(&id));
        seen.insert(id) && fresh
    });
    // Prefer independent changes over a page of near-identical controls.
    let mut kinds = BTreeSet::new();
    let (mut first, rest): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| kinds.insert(i.kind));
    first.extend(rest);
    first.truncate(6);
    first.sort_by_cached_key(Item::priority);
    let (compared_to, initial, file_count) = (prior.map(|(t, _)| t), changes.base_ref.is_none(), changes.files.len());
    let page = Page { compared_to, initial, file_count, items: first, ..Default::default() };
    Review { page, seen, ..Default::default() }
}

async fn analyze(changes: &ChangeSet, files: Vec<Pair>, prior: Option<&WorkUnit>) -> Option<Batch> {
    let changes = changes.clone();
    let prior =
        prior.filter(|u| u.change_set.base_ref == changes.base_ref).and_then(|u| u.change_set.complete_review()).map(|r| r.seen.clone());
    spawn_blocking(move || Batch::analyze(&changes, &files, prior.as_ref())).await.ok()
}

pub(crate) async fn inspect(project: &str, changes: &ChangeSet, prior: Option<&WorkUnit>, preview: bool) -> Option<Review> {
    return_if!(changes.scope != ChangeScope::WorktreeAtTurnEnd, None);
    let linked = prior.map(|u| &u.change_set).filter(|p| p.base_ref.is_some() && p.base_ref == changes.base_ref);
    let pending = linked.and_then(|p| p.review.as_ref()).into_iter().flat_map(|r| &r.manifest_rechecks);
    let mut checks = pending.filter(|(_, done)| !**done).map(|(p, _)| (p.clone(), false)).collect::<BTreeMap<_, _>>();
    let files = files::load(project, changes, &mut checks).await?;
    let batch = analyze(changes, files, prior).await?;
    let mut review = batch.page(changes, prior, preview);
    checks.extend(batch.checked().flat_map(|o| o.item.removals()).map(|p| (p.to_owned(), false)));
    review.evidence = Some(batch);
    review.manifest_rechecks = checks;
    if preview && review.page.items.is_empty() {
        let safe = |f: &&FileChange| files::displayable(&f.path) && !private(&f.path);
        let sample = |FileChange { path, additions: a, deletions: d, .. }: &FileChange| {
            let detail = if *a == 0 && *d == 0 { "行数未知".into() } else { format!("+{a} / −{d} 行") };
            Source { path: path.clone(), line: None, detail }
        };
        review.page.examples = changes.files.iter().filter(safe).take(4).map(sample).collect();
    }
    Some(review)
}

/// Explicit preview, never a queue write. No path or content from the webview.
#[tauri::command]
pub(crate) async fn review_worktree(window: tauri::WebviewWindow, state: App<'_>) -> Result<Page, &'static str> {
    reject_if!(window.label() != "capsule-panel", "请在胶囊面板查看项目变更。");
    let selected = || state.core.lock().settings.codex_project.clone();
    let project = selected().ok_or("请先连接一个仓库。")?;
    let changes = super::git::collect_linked(&project).await;
    let mut page = inspect(&project, &changes, None, true).await.ok_or("无法完整读取当前仓库的变更。请检查 Git 和目录权限。")?.page;
    if changes.files.is_empty()
        && changes.collection_error.is_none()
        && let Some(found) = crate::briefing::last_committed(&state, &project)
    {
        page = found;
    }
    reject_if!(selected().as_ref() != Some(&project), "已切换仓库，请重新查看。");
    page.present();
    Ok(page)
}

#[cfg(test)]
mod checks;
#[cfg(test)]
mod tests;
