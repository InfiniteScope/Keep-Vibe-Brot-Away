//! Private project watches. Persist closed categories and evidence identities,
//! never the message that created a watch, a file name, or a command line.
use super::*;
use crate::project_state::checks::session_id;
use mobile::Edition;
mod commands;
mod observe;
mod signals;
#[cfg(test)]
mod tests;
pub(super) use commands::Edit;
pub(in crate::briefing) use observe::{Scan, scan};

const LIMIT: usize = 12;
const CHANGED: &str = "关注列表或绑定已变化，请刷新后再试。";
const UNKNOWN: &str = "没有识别到可跟进的问题。可以说「关注离线运行」「关注数据上传」「关注登录性能」，或先查看详情再发「帮我记住这个问题」。";

records! {sealed derive(Clone, PartialEq, Eq)
    #[derive(Default)]
    pub(in crate::briefing) struct List {
        version: String,
        next: u32,
        entries: Vec<Watch>,
        #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
        receipts: VecDeque<String>,
    }
    struct Watch {
        id: u32, kind: Kind, paused: bool,
        origin: Option<String>, paths: BTreeSet<String>, checks: BTreeMap<String, Check>,
        cursor: Option<Cursor>, update: Option<Update>,
    }
    struct Cursor { unit: String, at: Time }
    struct Check { passed: bool, clock: Option<i64> }
    struct Update {
        at: Time, unit: String, reason: Reason, notice: Option<String>, source: bool,
    }
}

records! {stored derive(Clone, Copy, PartialEq, Eq, Debug)
    pub(super) enum Kind {
        Upload, Offline, Redis, LoginSpeed, Login, Performance, PaymentRetry, Payment,
        Retry, Storage, Permission, Dependency, Checks, Related,
    }
    enum Reason {
        SameFile, RelatedFile, Dependency, RemoteDependency, Source, Fallback, TestChange,
        Failed, Passed, Partial, NamedPass, NamedFailure, Unconfirmed,
    }
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Upload => "用户数据上传",
            Self::Offline => "离线运行",
            Self::Redis => "Redis 可用性",
            Self::LoginSpeed => "登录性能",
            Self::Login => "登录流程",
            Self::Performance => "性能与延迟",
            Self::PaymentRetry => "支付失败重试",
            Self::Payment => "支付流程",
            Self::Retry => "失败重试",
            Self::Storage => "数据存储",
            Self::Permission => "权限校验",
            Self::Dependency => "项目依赖",
            Self::Checks => "项目检查",
            Self::Related => "这次改动的后续",
        }
    }
}

impl Reason {
    fn status(self) -> &'static str {
        match self {
            Self::Failed | Self::NamedFailure => "检查失败",
            Self::Passed => "原检查已通过",
            Self::NamedPass => "相关检查通过",
            Self::Partial => "部分检查通过",
            Self::TestChange => "测试有改动",
            Self::Source | Self::Fallback => "已改动，待验证",
            _ => "需要复查",
        }
    }
    fn summary(self) -> &'static str {
        match self {
            Self::SameFile => "此前涉及的文件又有改动。尚不能确定是否解决了原问题。",
            Self::RelatedFile => "相关文件有变化。仅凭文件名无法确认具体行为。",
            Self::Dependency => "依赖清单发生相关变化，尚未确认部署或运行结果。",
            Self::RemoteDependency => "项目新增了远程服务相关依赖。请核对断网时的行为。",
            Self::Source => "已核对的新旧代码中有相关变化，实际效果仍需验证。",
            Self::Fallback => "相关代码的回退或降级逻辑有变化。尚未验证故障时能否继续使用。",
            Self::TestChange => "相关测试代码有改动，尚未核实执行结果。",
            Self::Failed => "原先关注的检查再次失败，请查看本机运行记录。",
            Self::Passed => "原先失败的检查均已在相同会话按原命令复跑通过。结论仅适用于这些检查。",
            Self::Partial => "部分原检查已复跑通过，其他检查还没有通过记录。",
            Self::NamedPass => "名称匹配的检查有通过记录，尚不能确定它覆盖了整个问题。",
            Self::NamedFailure => "名称匹配的检查出现失败，实际原因需要核实。",
            Self::Unconfirmed => "相关检查没有可确认的执行结果。",
        }
    }
}

impl Watch {
    fn code(&self) -> String {
        format!("G{:03}", self.id)
    }
    fn title(&self) -> &'static str {
        if self.kind == Kind::Checks && !self.checks.is_empty() { "原失败检查" } else { self.kind.title() }
    }
    fn status(&self) -> &'static str {
        self.update.as_ref().map_or("等待新证据", |e| e.reason.status())
    }
    fn summary(&self) -> &'static str {
        self.update.as_ref().map_or("从开始关注时算起，暂未发现匹配的新记录。", |e| e.reason.summary())
    }
    fn action(&self) -> &'static str {
        match self.kind {
            Kind::Redis => "模拟缓存不可用，检查主流程是否有回退。",
            Kind::Offline => "断网重试核心操作，检查是否依赖在线服务。",
            Kind::Upload => "用虚构数据核对发出的字段、接收方与用户授权。",
            Kind::PaymentRetry => "模拟支付超时，检查重试能否避免重复扣款。",
            Kind::Performance | Kind::LoginSpeed => "在同等负载下对比改动前后的延迟。",
            Kind::Permission => "用不同权限的测试账号验证访问范围。",
            Kind::Storage => "验证已有数据能否读取，核对迁移与回滚。",
            Kind::Login => "分别验证正常登录和会话失效。",
            Kind::Retry => "模拟操作失败，检查次数上限及重复操作。",
            Kind::Payment => "用沙箱支付验证成功、失败和超时。",
            Kind::Dependency => "在干净环境核对安装和运行结果。",
            Kind::Checks | Kind::Related => "在电脑上核对原改动和最近的运行记录。",
        }
    }
    fn evidence(&self) -> dialogue::Evidence {
        dialogue::Evidence {
            failed: self.update.as_ref().is_some_and(|u| matches!(u.reason, Reason::Failed | Reason::NamedFailure)),
            unit: self.update.as_ref().map(|u| &u.unit).or(self.origin.as_ref()).cloned().unwrap_or_default(),
            title: format!("{} · {}", self.code(), self.title()),
            fact: self.summary().into(),
            impact: self.summary().into(),
            action: self.action().into(),
            basis: self.summary().into(),
            status: format!("{}{}。{}", if self.paused { "已暂停。上次进展　" } else { "" }, self.status(), self.summary()),
        }
    }
    fn version(&self) -> String {
        short_id(serde_json::to_vec(&(self.id, self.paused, &self.update)).unwrap(), 24)
    }
    fn valid(&self) -> bool {
        let valid = |unit: &String| model::source(unit, "wu_");
        self.id > 0
            && self.id <= 999_999
            && self.origin.as_ref().is_none_or(valid)
            && self.paths.len() <= 24
            && self.paths.iter().all(|p| hex(p, 32))
            && self.checks.len() <= 16
            && self.checks.keys().all(|k| hex(k, 32))
            && (self.kind != Kind::Related || !self.paths.is_empty() || !self.checks.is_empty())
            && self.cursor.as_ref().is_none_or(|c| valid(&c.unit))
            && self.update.as_ref().is_none_or(|u| valid(&u.unit) && u.notice.as_ref().is_none_or(|id| !self.paused && hex(id, 24)))
    }
    fn edition(&self) -> Option<Edition> {
        let u = self.update.as_ref()?;
        let id = u.notice.as_ref()?;
        let title = format!("关注 {} · {} · {}", self.code(), self.title(), self.status());
        let reading = Reading {
            title,
            summary: self.summary().into(),
            impact: self.summary(),
            next_action: self.action().into(),
            evidence_summary: self.summary().into(),
        };
        Some(mobile::followup(id, u.unit.clone(), u.at, reading))
    }
}

impl List {
    pub(super) fn current(&self, code: &str) -> Option<(dialogue::Evidence, String)> {
        let w = self.find(code)?;
        Some((w.evidence(), w.version()))
    }
    pub(super) fn notice_target(&self, id: &str) -> Option<(String, String)> {
        let w = self.issue(id)?;
        Some((w.code(), w.version()))
    }
    pub(super) fn received(&self, receipt: &str) -> bool {
        self.receipts.iter().any(|id| id == receipt)
    }
    pub(in crate::briefing) fn empty(&self) -> bool {
        self.version.is_empty() && self.entries.is_empty() && self.next == 0 && self.receipts.is_empty()
    }
    pub(in crate::briefing) fn valid(&self, book: &Book) -> bool {
        self.empty()
            || (book.qq.is_some()
                && hex(&self.version, 32)
                && self.next > 0
                && self.next <= 1_000_000
                && self.entries.len() <= LIMIT
                && self.receipts.len() <= RECENT_MESSAGES
                && self.receipts.iter().all(|id| hex(id, 32))
                && self.entries.iter().map(|w| w.id).all_unique()
                && self
                    .entries
                    .iter()
                    .all(|w| w.id < self.next && w.valid() && (book.qq_options.source || !w.update.as_ref().is_some_and(|u| u.source))))
    }
    fn find(&self, code: &str) -> Option<&Watch> {
        self.entries.iter().find(|w| w.code().eq_ignore_ascii_case(code))
    }
    fn issue(&self, edition: &str) -> Option<&Watch> {
        self.entries
            .iter()
            .find(|w| w.update.as_ref().and_then(|u| u.notice.as_ref()).is_some_and(|id| edition.strip_prefix("brief-") == Some(id)))
    }
    pub(in crate::briefing) fn rows(&self) -> Value {
        let rows = self
            .entries
            .iter()
            .map(|w| {
                json!({
                    "code": w.code(), "title": w.title(), "status": w.status(),
                    "summary": w.summary(), "paused": w.paused, "updatedAt": w.update.as_ref().map(|e|e.at)
                })
            })
            .collect_vec();
        json!(rows)
    }
}

impl Book {
    pub(in crate::briefing) fn watch_revision(&self) -> String {
        short_id(serde_json::to_vec(&(self.qq_revision(), &self.qq_watches.version)).unwrap(), 32)
    }
    pub(in crate::briefing) fn watch_editions(&mut self) {
        self.qq_alerts.retain(|e| e.category != "关注进展");
        if !self.qq_options.source {
            for w in &mut self.qq_watches.entries {
                w.update.take_if(|u| u.source);
            }
        }
        self.qq_alerts.extend(self.qq_watches.entries.iter().filter_map(Watch::edition));
    }
}
