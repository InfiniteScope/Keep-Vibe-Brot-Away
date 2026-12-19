//! Local preview and the loopback OneBot client use separate, project-bound catalogues.
mod gateway;
mod onebot;
mod pairing;
#[cfg(test)]
mod tests;

use super::*;
pub(super) use gateway::Bot;
pub(crate) use pairing::PairAction;
pub(super) use pairing::{Channel, Pending};

const REFRESH: &str = "目录已过期，请重新发送「今日简报」「最近简报」或「待确认」。";
const HELP: &str =
    "今日简报 · 查看今天的变化\n最近简报 · 查看最近 10 条\n待确认 · 筛出今天待核对的条目\n下一页 · 继续浏览\n详情 1 · 查看第 1 条的依据和建议";
const PAGE: usize = 3;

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

fn render_detail(item: &BriefItem, preferences: &Preferences, number: usize) -> String {
    let updated = preferences
        .zone()
        .map_or_else(|| item.updated_at.with_timezone(&chrono::Local).fixed_offset(), |tz| item.updated_at.with_timezone(&tz).fixed_offset());
    format!(
        "简报详情 #{number} · {}\n{}\n更新于 {}\n\n{}",
        preferences.alias,
        item.feed_reading().title,
        updated.format("%Y-%m-%d %H:%M"),
        item.description(),
    )
}

records! {value
    pub(super) struct Identity { pub application: String, pub sender: String, pub conversation: String, pub private: bool }
    struct Catalogue { created: Time, list: Vec<Mark>, offset: usize, pending_only: bool, recent: bool }
    pub(super) struct Session { identity: Identity, key: String, directory: Option<Catalogue> }
}

queries! { in Identity;
    pub desktop() -> Self =
        Self { application: "local-preview".into(), sender: "settings".into(), conversation: "simulation".into(), private: true };
}

impl Session {
    pub fn confirm(key: &str, identity: Identity) -> Option<Self> {
        let ids = [&identity.application, &identity.sender, &identity.conversation];
        return_if!(!identity.private || ids.iter().any(|s| s.trim().is_empty()), None);
        Some(Self { identity, key: key.into(), directory: None })
    }

    pub fn reply(&mut self, identity: &Identity, book: &Book, command: &str, now: Time) -> Option<String> {
        return_if!(identity != &self.identity || book.key != self.key, None);
        let command = command.trim();
        return_if!(command == "帮助", Some(HELP.into()));
        return_if!(command == "详情", Some("请带上目录编号，例如「详情1」。".into()));
        let (pending_only, index) = (command == "待确认", detail_index(command));
        let recent = command == "最近简报";
        if command == "今日简报" || pending_only || recent {
            let list = if recent {
                book.visible().sorted_by_key(|i| Reverse(i.updated_at)).take(10).map(BriefItem::mark).collect()
            } else {
                let latest = model::today(&book.items, now, book.preferences.zone());
                latest.into_iter().filter(|i| book.enabled(i) && (!pending_only || i.pending())).map(BriefItem::mark).collect()
            };
            self.directory = Some(Catalogue { created: now, list, offset: 0, pending_only, recent });
        } else {
            return_if!(command != "下一页" && index.is_none(), None);
        }
        let current = |c: &&mut Catalogue| now >= c.created && now - c.created < chrono::Duration::minutes(10);
        let Some(catalogue) = self.directory.as_mut().filter(current) else { return Some(REFRESH.into()) };
        let resolve = |mark: &Mark| book.visible().find(|item| mark.matches(item));
        if let Some(index) = index {
            return_if!(index >= catalogue.offset + PAGE || index >= catalogue.list.len(), Some("请使用已显示的编号。".into()));
            let detail = |item: &BriefItem| render_detail(item, &book.preferences, index + 1);
            return Some(resolve(&catalogue.list[index]).map_or_else(|| REFRESH.into(), detail));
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
        if total == 0 && !catalogue.recent && book.visible().next().is_some() {
            text.push_str("\n回复「最近简报」查看最近 10 条。");
        }
        for (index, item) in entries.iter().enumerate().skip(catalogue.offset).take(PAGE) {
            let date = if catalogue.recent { format!("{} ", model::day(item.updated_at, book.preferences.zone())) } else { String::new() };
            text.push_str(&format!("\n{}. {date}{}，检查结果{}。", index + 1, item.feed_reading().title, item.verification.labels().1));
        }
        return_if!(total == 0, Some(text));
        text.push_str(&format!("\n回复「详情 {}」查看依据和建议。", catalogue.offset + 1));
        when!(catalogue.offset + PAGE < total => text.push_str("回复「下一页」继续。"));
        Some(text)
    }
}
