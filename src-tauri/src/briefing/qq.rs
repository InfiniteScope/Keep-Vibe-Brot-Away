//! On-demand command interpreter. Only the settings-window simulator is wired.
//! A future platform adapter must verify the sender before constructing Identity.
use super::model::{today, BriefItem, Time};
use super::{Book, Mark};

const REFRESH: &str = "目录已过期，请重新发送「今日简报」或「待确认」。";
const HELP: &str = "可用指令：今日简报、下一页、详情 N、待确认、帮助。";
const PAGE: usize = 3;

#[derive(PartialEq, Eq, Clone)]
pub(super) struct Identity {
    pub application: String,
    pub sender: String,
    pub conversation: String,
    pub private: bool,
}

impl Identity {
    pub fn desktop() -> Self {
        Self {
            application: "local-preview".into(),
            sender: "settings".into(),
            conversation: "simulation".into(),
            private: true,
        }
    }
}

struct Catalogue {
    created: Time,
    list: Vec<Mark>,
    offset: usize,
    pending_only: bool,
}

pub(super) struct Session {
    identity: Identity,
    key: String,
    directory: Option<Catalogue>,
}

impl Session {
    pub fn confirm(key: &str, identity: Identity) -> Option<Self> {
        if !identity.private
            || [
                &identity.application,
                &identity.sender,
                &identity.conversation,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return None;
        }
        Some(Self {
            identity,
            key: key.into(),
            directory: None,
        })
    }

    pub fn reply(
        &mut self,
        identity: &Identity,
        book: &Book,
        command: &str,
        now: Time,
    ) -> Option<String> {
        if identity != &self.identity || book.key != self.key {
            return None;
        }
        let command = command.trim();
        let detail = if let Some(number) = command.strip_prefix("详情 ") {
            if !number.bytes().all(|n| n.is_ascii_digit()) {
                return None;
            }
            Some(number.parse::<usize>().ok()?.checked_sub(1)?)
        } else {
            None
        };
        let pending_only = command == "待确认";
        if command == "今日简报" || pending_only {
            let list = today(&book.items, now, book.preferences.zone())
                .into_iter()
                .filter(|i| book.enabled(i) && (!pending_only || i.pending()))
                .map(Mark::from)
                .collect();
            self.directory = Some(Catalogue {
                created: now,
                list,
                offset: 0,
                pending_only,
            });
        } else if command == "帮助" {
            return Some(HELP.into());
        } else if command != "下一页" && detail.is_none() {
            return None;
        }
        let Some(catalogue) = self
            .directory
            .as_mut()
            .filter(|c| now >= c.created && now - c.created < chrono::Duration::minutes(10))
        else {
            return Some(REFRESH.into());
        };
        let resolve = |mark: &Mark| book.visible().find(|item| mark.matches(item));
        if let Some(index) = detail {
            if index >= catalogue.offset + PAGE || index >= catalogue.list.len() {
                return Some("请使用已显示的编号。".into());
            }
            return Some(match resolve(&catalogue.list[index]) {
                Some(item) => format!("{}\n{}", item.reading().title, item.description()),
                None => REFRESH.into(),
            });
        }
        if command == "下一页" {
            if catalogue.offset + PAGE >= catalogue.list.len() {
                return Some("已到最后一页。".into());
            }
            catalogue.offset += PAGE;
        }
        let Some(entries) = catalogue
            .list
            .iter()
            .map(resolve)
            .collect::<Option<Vec<&BriefItem>>>()
        else {
            return Some(REFRESH.into());
        };
        let alias = &book.preferences.alias;
        let total = entries.len();
        let mut text = if catalogue.pending_only {
            format!("{alias} · 今天有 {total} 条待确认。")
        } else {
            let count = entries.iter().filter(|i| i.pending()).count();
            format!("{alias} · 今天有 {total} 条，{count} 条待确认。")
        };
        for (index, item) in entries.iter().enumerate().skip(catalogue.offset).take(PAGE) {
            text.push_str(&format!(
                "\n{}. {}，检查结果{}。",
                index + 1,
                item.reading().title,
                item.verification.label()
            ));
        }
        if total != 0 {
            text.push_str(&format!(
                "\n回复「详情 {}」查看依据和建议。",
                catalogue.offset + 1
            ));
            if catalogue.offset + PAGE < total {
                text.push_str("回复「下一页」继续。");
            }
        }
        Some(text)
    }
}
