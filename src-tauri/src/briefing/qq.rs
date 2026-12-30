//! Local preview and the loopback OneBot client use separate, project-bound catalogues.
mod attention;
mod dialogue;
mod gateway;
mod onebot;
mod pairing;
mod push;
#[cfg(test)]
mod tests;
pub(super) mod watch;

use super::*;
pub(super) use attention::{Question, questions};
pub(super) use gateway::Bot;
pub(crate) use pairing::PairAction;
pub(super) use pairing::{Channel, Pending};
pub(super) use push::{Receipt, dependencies};

const REFRESH: &str = "目录已过期，请重新发送「今日简报」「最近简报」或「待确认」。";
const HELP: &str = "今日简报 · 查看今天的变化\n最近简报 · 查看最近 10 条\n待确认 · 筛出今天待核对的条目\n下一页 · 继续浏览\n重发本页 · 保留原编号再看一次\n详情 1 · 查看第 1 条的依据和判断方法";
const PAGE: usize = 3;
const RECENT_MESSAGES: usize = 256;

// Phone keyboards may omit the space or use full-width numbers. Keep the
// command exact: no signs, inline whitespace, trailing text or overflow.
fn detail_index(command: &str) -> Option<usize> {
    let digits = command.strip_prefix("详情")?.trim_start_matches([' ', '　', '\u{a0}', '\u{202f}']);
    let number = digits.chars().try_fold(0usize, |n, c| {
        let digit = match c {
            '0'..='9' => c as usize - '0' as usize,
            '０'..='９' => c as usize - '０' as usize,
            _ => return None,
        };
        n.checked_mul(10)?.checked_add(digit)
    })?;
    number.checked_sub(1)
}

fn local_time(time: Time, preferences: &Preferences) -> String {
    preferences
        .zone()
        .map_or_else(|| time.with_timezone(&chrono::Local).fixed_offset(), |tz| time.with_timezone(&tz).fixed_offset())
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

fn render_detail(item: &BriefItem, preferences: &Preferences, number: usize) -> String {
    format!(
        "简报详情 #{number} · {}\n{}\n更新于 {}\n\n{}",
        preferences.alias,
        item.feed_reading().title,
        local_time(item.updated_at, preferences),
        item.description(),
    )
}

records! {value
    pub(super) struct Identity { pub application: String, pub sender: String, pub conversation: String, pub private: bool }
    struct Catalogue { created: Time, list: Vec<Mark>, offset: usize, pending_only: bool, recent: bool }
    pub(super) struct Session { identity: Identity, key: String, directory: Option<Catalogue>, dialogue: dialogue::Dialogue, edit: Option<watch::Edit> }
}

queries! { in Identity;
    pub desktop() -> Self =
        Self { application: "local-preview".into(), sender: "settings".into(), conversation: "simulation".into(), private: true };
}

impl Session {
    pub fn confirm(key: &str, identity: Identity) -> Option<Self> {
        let ids = [&identity.application, &identity.sender, &identity.conversation];
        return_if!(!identity.private || ids.iter().any(|s| s.trim().is_empty()), None);
        Some(Self { identity, key: key.into(), directory: None, dialogue: Default::default(), edit: None })
    }

    pub fn reply(&mut self, identity: &Identity, book: &Book, command: &str, now: Time) -> Option<String> {
        return_if!(identity != &self.identity || book.key != self.key, None);
        let command = command.trim();
        self.prepare(book, now);
        if book.qq_options.dialogue
            && book.qq.is_some()
            && let Some(answer) = self.watch_command(book, command, now)
        {
            return Some(answer);
        }
        if command == "帮助" {
            let mut help = HELP.to_owned();
            if book.qq_options.dialogue {
                help.push_str("\n可发「关注离线运行」或「帮我记住这个问题」。发「关注列表」查看，按编号暂停、恢复或取消关注。");
                help.push_str("\n打开详情或发「问 A731」选中对应推送，再问「有什么风险」「怎么验证」「现在呢」。\n也可直接发「追问 会不会重复扣款？」或「问 A731 会不会重复扣款？」。10 分钟无互动后话题过期，发「结束追问」可提前清除。");
            }
            return Some(help);
        }
        return_if!(command == "详情", Some("请带上目录编号，例如「详情1」。".into()));
        let (pending_only, index) = (command == "待确认", detail_index(command));
        let recent = command == "最近简报";
        let fresh = command == "今日简报" || pending_only || recent;
        if !fresh && !matches!(command, "下一页" | "重发本页") && index.is_none() {
            return self.dialogue.answer(book, command, now);
        }
        let rows = attention::rows(book);
        if fresh {
            let list = attention::catalogue(&rows, book.preferences.zone(), now, recent, pending_only);
            self.directory = Some(Catalogue { created: now, list, offset: 0, pending_only, recent });
        }
        let current = |c: &&mut Catalogue| now >= c.created && now - c.created < chrono::Duration::minutes(10);
        let Some(catalogue) = self.directory.as_mut().filter(current) else { return Some(REFRESH.into()) };
        let resolve = |mark: &Mark| rows.iter().copied().find(|row| row.matches(mark));
        if let Some(index) = index {
            return_if!(index >= catalogue.offset + PAGE || index >= catalogue.list.len(), Some("请使用已显示的编号。".into()));
            let Some(row) = resolve(&catalogue.list[index]) else { return Some(REFRESH.into()) };
            let mut detail = row.detail(&book.preferences, index + 1);
            if book.qq_options.dialogue {
                self.dialogue.open(row, now);
                detail.push_str("\n\n可以接着问「有什么影响」「依据是什么」「怎么验证」，或发「追问」加你的问题。");
            }
            return Some(detail);
        }
        if command == "下一页" {
            return_if!(catalogue.offset + PAGE >= catalogue.list.len(), Some("已到最后一页。".into()));
            catalogue.offset += PAGE;
        }
        let Some(entries) = catalogue.list.iter().map(resolve).collect::<Option<Vec<_>>>() else { return Some(REFRESH.into()) };
        let (total, pending) = (entries.len(), entries.iter().filter(|i| i.pending()).count());
        let counts = if catalogue.pending_only { format!("{total} 条待确认") } else { format!("{total} 条，{pending} 条待确认") };
        let period = if catalogue.recent { "最近" } else { "今天有" };
        let mut text = format!("{} · {period} {counts}。", book.preferences.alias);
        if total == 0 && !catalogue.recent && !rows.is_empty() {
            text.push_str("\n回复「最近简报」查看最近 10 条。");
        }
        for (index, item) in entries.iter().enumerate().skip(catalogue.offset).take(PAGE) {
            let date = if catalogue.recent { format!("{} ", model::day(item.time(), book.preferences.zone())) } else { String::new() };
            text.push_str(&format!("\n{}. {date}{}", index + 1, item.title()));
        }
        return_if!(total == 0, Some(text));
        text.push_str(&format!("\n回复「详情 {}」查看依据和建议。", catalogue.offset + 1));
        when!(catalogue.offset + PAGE < total => text.push_str("回复「下一页」继续，漏收可发「重发本页」。"));
        Some(text)
    }
}
