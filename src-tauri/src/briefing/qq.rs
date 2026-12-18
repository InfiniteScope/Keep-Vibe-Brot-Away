//! On-demand command interpreter. Only the settings-window simulator is wired.
//! A future platform adapter must verify the sender before constructing Identity.
use super::{Book, BriefItem, Mark, Time, model::today};

const REFRESH: &str = "目录已过期，请重新发送「今日简报」或「待确认」。";
const HELP: &str = "可用指令：今日简报、下一页、详情 N、待确认、帮助。";
const PAGE: usize = 3;

records! {value
    pub(super) struct Identity { pub application: String, pub sender: String, pub conversation: String, pub private: bool }
    struct Catalogue { created: Time, list: Vec<Mark>, offset: usize, pending_only: bool }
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
        let (pending_only, detail) = (command == "待确认", command.strip_prefix("详情 ").filter(|s| s.bytes().all(|n| n.is_ascii_digit())));
        let index = detail.and_then(|s| s.parse::<usize>().ok()?.checked_sub(1));
        if command == "今日简报" || pending_only {
            let latest = today(&book.items, now, book.preferences.zone());
            let list = latest.into_iter().filter(|i| book.enabled(i) && (!pending_only || i.pending())).map(BriefItem::mark).collect();
            self.directory = Some(Catalogue { created: now, list, offset: 0, pending_only });
        } else {
            return_if!(command != "下一页" && index.is_none(), None);
        }
        let current = |c: &&mut Catalogue| now >= c.created && now - c.created < chrono::Duration::minutes(10);
        let Some(catalogue) = self.directory.as_mut().filter(current) else { return Some(REFRESH.into()) };
        let resolve = |mark: &Mark| book.visible().find(|item| mark.matches(item));
        if let Some(index) = index {
            return_if!(index >= catalogue.offset + PAGE || index >= catalogue.list.len(), Some("请使用已显示的编号。".into()));
            let detail = |item: &BriefItem| format!("{}\n{}", item.reading().title, item.description());
            return Some(resolve(&catalogue.list[index]).map_or_else(|| REFRESH.into(), detail));
        }
        if command == "下一页" {
            return_if!(catalogue.offset + PAGE >= catalogue.list.len(), Some("已到最后一页。".into()));
            catalogue.offset += PAGE;
        }
        let Some(entries) = catalogue.list.iter().map(resolve).collect::<Option<Vec<_>>>() else { return Some(REFRESH.into()) };
        let (total, pending) = (entries.len(), entries.iter().filter(|i| i.pending()).count());
        let counts = if catalogue.pending_only { format!("{total} 条待确认") } else { format!("{total} 条，{pending} 条待确认") };
        let mut text = format!("{} · 今天有 {counts}。", book.preferences.alias);
        for (index, item) in entries.iter().enumerate().skip(catalogue.offset).take(PAGE) {
            text.push_str(&format!("\n{}. {}，检查结果{}。", index + 1, item.reading().title, item.verification.labels().1));
        }
        return_if!(total == 0, Some(text));
        text.push_str(&format!("\n回复「详情 {}」查看依据和建议。", catalogue.offset + 1));
        when!(catalogue.offset + PAGE < total => text.push_str("回复「下一页」继续。"));
        Some(text)
    }
}
