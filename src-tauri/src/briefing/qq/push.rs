//! QQ is a stream of messages, not a mutable RSS document. One alert ID
//! interrupts once. Partial and complete recoveries arrive with the digest.
use super::*;
use chrono::{NaiveDate, Timelike};
use mobile::Edition;

// The local manifest review groups direct and development dependencies by
// action. Only recognize that closed format. Neither the package label nor
// the manifest path is eligible for QQ, even when stored evidence is edited.
pub(super) fn dependency(item: &review::Item) -> Option<(&'static str, &'static str, &'static str)> {
    let [source] = item.sources.as_slice() else { return None };
    if item.kind != review::Kind::Dependency || !review::visible(&source.path) {
        return None;
    }
    let manager = match source.path.rsplit('/').next()? {
        "package.json" => "npm",
        "Cargo.toml" => "Cargo",
        _ => return None,
    };
    let detail = source.detail.strip_prefix("直接依赖 · ")?;
    let title = item.title.strip_prefix(manager)?.strip_prefix(' ')?;
    let (verb, change) = title.split_once(' ')?;
    let verb = match verb {
        "新增" => "新增",
        "移除" => "移除",
        _ => return None,
    };
    let (count, names) = change.split_once(" 项直接依赖 · ")?;
    let count = count.parse::<usize>().ok()?;
    if count == 0 || detail.is_empty() || names.is_empty() || count == 1 && names != detail {
        return None;
    }
    let kind = match (manager, count, names) {
        (_, 1, "redis") | ("npm", 1, "ioredis") => " Redis 客户端依赖",
        ("npm", 1, "pg" | "mysql2" | "sqlite3" | "better-sqlite3" | "@prisma/client" | "mongodb")
        | ("Cargo", 1, "sqlx" | "rusqlite" | "tokio-postgres" | "mongodb") => "数据库客户端依赖",
        _ => "直接依赖",
    };
    Some((manager, verb, kind))
}

pub(in crate::briefing) fn dependencies(snapshot: &CognitionSnapshot) -> Vec<Edition> {
    let mut notices = Vec::new();
    for (u, _) in model::units(snapshot).filter(|(u, _)| u.mode != WorkUnitMode::Learning) {
        let committed = review::committed_batch(u).into_iter().flat_map(|b| b.checked()).filter(|o| o.fresh).map(|o| &o.item);
        let worktree = model::observations(u).map(|(_, item)| item);
        for (manager, verb, kind) in worktree.chain(committed).filter_map(dependency).unique() {
            let key = format!("qq:dependency:{manager}:{verb}:{kind}");
            let (fact, action) = if verb == "新增" {
                ("清单增加了直接依赖，部署环境可能需要调整。", "核对引入理由、锁文件和新环境的安装结果。")
            } else {
                ("清单不再直接声明原依赖，旧缓存可能掩盖缺失。", "检查是否仍有调用，在干净环境重新构建。")
            };
            let reading = Reading {
                title: format!("{manager} 清单{verb}了{kind}"),
                summary: fact.into(),
                impact: fact,
                next_action: action.into(),
                evidence_summary: "依据是清单差异，不能据此认定已安装或已部署。".into(),
            };
            notices.push(mobile::entry(u, &key, u.end_at, reading));
        }
    }
    notices
}

records! { sealed derive(Clone, PartialEq, Eq)
    pub(in crate::briefing) struct Receipt {
        seen: BTreeSet<String>, daily: NaiveDate,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pending: BTreeMap<String, (Time, String)>,
        pub(in crate::briefing) accepted_at: Option<Time>,
        pub(in crate::briefing) uncertain: bool,
    }
}

fn series(e: &Edition) -> String {
    short_id(format!("{}|{}", e.session, e.category), 24)
}

fn wording(e: &Edition) -> String {
    short_id(serde_json::to_vec(&e.reading).unwrap(), 24)
}

struct Clock {
    daily: NaiveDate,
    quiet: bool,
    next_hour: Time,
}

fn clock(book: &Book, now: Time) -> Clock {
    let prefs = &book.qq_options;
    let local =
        book.preferences.zone().map_or_else(|| now.with_timezone(&chrono::Local).fixed_offset(), |tz| now.with_timezone(&tz).fixed_offset());
    let (date, hour) = (local.date_naive(), local.hour() as u8);
    let daily = if hour >= prefs.daily_hour { date } else { date.pred_opt().unwrap_or(date) };
    let (start, end) = (prefs.quiet_start, prefs.quiet_end);
    let quiet = if start > end { hour >= start || hour < end } else { (start..end).contains(&hour) };
    let wait = 3600 - local.num_seconds_from_midnight() % 3600;
    let next_hour = now.with_nanosecond(0).unwrap() + chrono::Duration::seconds(wait.into());
    Clock { daily, quiet, next_hour }
}

impl Receipt {
    pub(in crate::briefing) fn baseline(book: &Book) -> Self {
        Self::at(book, Utc::now())
    }

    pub(super) fn at(book: &Book, now: Time) -> Self {
        // Include pending digests and hidden learning records. Opting in must
        // never publish history just because a timer or preference changed.
        let seen = book.mobile.iter().chain(&book.qq_alerts).map(|e| e.id.clone()).collect();
        let pending = book.mobile.iter().filter(|e| !e.urgent() && e.due > now).map(|e| (series(e), (e.due, wording(e)))).collect();
        Self { seen, pending, daily: clock(book, now).daily, accepted_at: None, uncertain: false }
    }

    pub(in crate::briefing) fn valid(&self) -> bool {
        self.seen.iter().all(|id| id.strip_prefix("brief-").is_some_and(|hash| hex(hash, 24)))
            && self.pending.iter().all(|(series, (_, wording))| hex(series, 24) && hex(wording, 24))
    }

    // A digest gets the ID of the *last* turn. A path-only turn can move an
    // outstanding report to another ID without contributing any new fact.
    // Compare only the first such report, never later rounds or other sessions.
    fn settle_baseline(&mut self, book: &Book, ready: &[&Edition]) {
        if self.pending.is_empty() {
            return;
        }
        self.pending.retain(|key, (due, digest)| {
            let entries = book.mobile.iter().filter(|e| !e.urgent() && e.due >= *due && series(e) == *key);
            let Some(first) = entries.min_by_key(|e| e.due) else { return false };
            if !ready.iter().any(|e| e.id == first.id) {
                return true;
            }
            if wording(first) == *digest {
                self.seen.insert(first.id.clone());
            }
            false
        });
    }
}

#[derive(Default)]
pub(super) struct Batch<'a> {
    pub next: Option<Time>,
    pub items: Vec<&'a Edition>,
    pub receipt: Option<Receipt>,
}

pub(super) fn batch<'a>(project: &Project, book: &'a Book, now: Time) -> Batch<'a> {
    let mode = book.qq_options.mode.as_str();
    if book.qq.is_none() || !matches!(mode, "quiet" | "standard" | "live") {
        return Batch::default();
    }
    let schedule = clock(book, now);
    let mut batch = Batch { next: Some(schedule.next_hour), ..Default::default() };
    let Some(prior) = &book.qq_receipt else {
        batch.receipt = Some(Receipt::at(book, now));
        return batch;
    };
    if schedule.quiet {
        return batch;
    }
    let daily = mode != "live" && schedule.daily > prior.daily;
    if mode == "quiet" && !daily {
        return batch;
    }
    let plan = project.plan(book, now);
    if mode != "quiet"
        && let Some(next) = plan.next
    {
        batch.next = Some(next.min(schedule.next_hour));
    }
    let all = daily || mode == "live";
    let mut receipt = prior.clone();
    receipt.settle_baseline(book, &plan.ready);
    batch.items = plan
        .ready
        .into_iter()
        .chain(book.qq_alerts.iter().filter(|e| e.due <= now))
        .filter(|e| {
            (all || e.urgent() || e.category == "关注进展") && !receipt.seen.contains(&e.id) && !matches!(e.category, "已复查" | "已恢复")
        })
        .collect();
    if !daily && batch.items.is_empty() && prior.pending == receipt.pending {
        return batch;
    }
    // Keep the newest items within each group. Send one bounded catch-up
    // message after reconnecting instead of replaying each event.
    batch.items.sort_by_key(|e| (!e.urgent(), e.category != "关注进展", Reverse(e.due)));
    let current = book.mobile.iter().chain(&book.qq_alerts).map(|e| &e.id).collect::<BTreeSet<_>>();
    receipt.seen.retain(|id| current.contains(id));
    receipt.seen.extend(batch.items.iter().map(|e| e.id.clone()));
    if !batch.items.is_empty() {
        receipt.uncertain = true;
    }
    if daily {
        receipt.daily = schedule.daily;
    }
    batch.receipt = Some(receipt);
    batch
}

pub(super) struct Notice {
    pub text: String,
    pub references: Vec<(String, String)>,
}

pub(super) fn render(book: &Book, items: &[&Edition], session: &mut Session, now: Time) -> Notice {
    let shown = &items[..items.len().min(PAGE)];
    let codes = session.note_push(book, shown, now);
    let pending = items.iter().filter(|e| e.urgent()).count();
    let mut text = format!("{} · 新增 {} 条，{} 条待确认", book.preferences.alias, items.len(), pending);
    for (i, item) in shown.iter().enumerate() {
        let reading = &item.reading;
        let tag = codes.get(i).map(|s| format!("[{s}] ")).unwrap_or_default();
        text.push_str(&format!("\n\n{tag}{}", reading.title));
        if item.category == "关注进展" {
            text.push_str(&format!("\n{}", reading.summary));
        }
        if shown.len() == 1 || item.urgent() {
            let action = reading.next_action.lines().next().unwrap_or_default();
            text.push_str(&format!("\n{action}"));
        }
    }
    if items.len() > shown.len() {
        text.push_str(&format!("\n另有 {} 条，可在电脑上核对。", items.len() - shown.len()));
        if book.qq_options.dialogue && items[shown.len()..].iter().any(|e| e.category == "关注进展") {
            text.push_str("发「关注列表」查看其余进展。");
        }
    }
    if let Some(first) = codes.first() {
        if codes.len() == 1 {
            text.push_str(&format!("\n可引用本条问「怎么验证」，或发「问 {first}」。"));
        } else {
            text.push_str(&format!("\n按短号追问，例如「问 {first} 怎么验证」。"));
        }
    }
    let references = codes.into_iter().zip(shown.iter().map(|e| e.id.clone())).collect();
    Notice { text, references }
}

// Claim the IDs on disk before sending. A lost receipt, timeout or process
// exit cannot prove the QQ message was not accepted. Never blindly retry it.
pub(super) fn claim(project: &Project, expected: &Book, receipt: &Receipt) -> Result<()> {
    let _guard = project.writer.lock();
    let latest = project.view().ok_or(CANCELLED)?;
    reject_if!(&*latest != expected, CANCELLED);
    let mut next = (*latest).clone();
    next.qq_receipt = Some(receipt.clone());
    project.save(next)
}

pub(super) fn acknowledge(project: &Project, channel: &Channel, receipt: &Receipt, at: Time) -> Result<()> {
    let _guard = project.writer.lock();
    let latest = project.view().ok_or(CANCELLED)?;
    reject_if!(latest.qq.as_ref() != Some(channel) || latest.qq_receipt.as_ref() != Some(receipt), CANCELLED);
    let mut next = (*latest).clone();
    next.qq_receipt = Some(Receipt { accepted_at: Some(at), uncertain: false, ..receipt.clone() });
    project.save(next)
}
