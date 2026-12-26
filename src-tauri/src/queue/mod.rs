//! 问题队列(消费驱动)+ 主题冷却矩阵 + 后台维护任务
//!
//! 队列规则:最多 3 张 pending;队列满 → 一切触发停止(由 G1 保证)。
//! 排泄口:① 回答 ② 手动跳过 ③ 不再问这类(写入冷却矩阵) ④ TTL 2 小时 ⑤ 引用文件又被修改 → stale。

use crate::prelude::*;

mod archive;
pub(crate) use archive::{CardFiles, recover_resolution, restore_cards, save_metrics};

pub const MAX_PENDING: usize = 3;
pub const TTL_SECS: i64 = 2 * 3600;
pub const PENDING_OPTIONS: &[&str] = &["满意", "不满意", "自定义…"];
/// 历史卡片归档上限(超出丢最旧)
pub const HISTORY_MAX: usize = 500;
/// 每消费这么多张卡,触发一次 facts 增量精炼
pub const FACTS_MERGE_EVERY: u32 = 20;
/// 优化提示词生成中的占位(前端据此不显示空提示词)
pub const PROMPT_PENDING_MARK: &str = "(生成中)";
/// 判定"不满意"的作答前缀
pub const UNSATISFIED_MARK: &str = "不满意";

records! { derive(Debug, Default)
    /// 卡片 Schema(与规格书 5.2 一致)
    pub struct Card {
        pub id: String, #[serde(rename = "type")] pub kind: String,
        pub severity: String, pub text: String, pub options: Vec<String>,
        pub theme: String, pub ref_files: Vec<String>, pub ref_event_id: String,
        pub created_at: i64, pub status: String, #[serde(default)] pub answer: String,
        #[serde(default)] pub optimized_prompt: String, #[serde(default)] pub project_path: String,
        /// 新架构的领域产物旁挂在兼容卡片上；旧 queue/history JSON 缺失时仍可读取。
        #[serde(default, skip_serializing_if = "Option::is_none")] pub insight: Option<Insight>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub review: Option<crate::workunit::review::Page>,
    }
}

records! { stored derive(Debug, Clone, Default)
    pub struct ThemeCooldown {
        pub last_asked_at: i64, pub asked_count: u32,
        /// 连续“不满意”次数达到两次后静默一小时。
        pub unsatisfied_streak: u32, pub muted_until: i64,
    }
    pub struct CooldownMap { pub themes: HashMap<String, ThemeCooldown> }
}

impl CooldownMap {
    queries! {
        /// 主题是否处于静默期(手动"不再问这类"或连续 2 次不满意)
        pub is_muted(&self, theme: &str, now: i64) -> bool = self.themes.get(theme).is_some_and(|t| t.muted_until > now);
        /// 同主题在 `THEME_COOLDOWN_SECS` 内是否已问过
        pub recently_asked(&self, theme: &str, now: i64) -> bool = now.saturating_sub(self.last_asked_at(theme)) < gate::THEME_COOLDOWN_SECS;
        /// 该主题上次被问的时间(从未问过 = 0)。供知识分支的主题轮换取"最久未问"
        pub last_asked_at(&self, theme: &str) -> i64 = self.themes.get(theme).map_or(0, |t| t.last_asked_at);
    }

    /// 记录一次问询
    pub fn touch_asked(&mut self, theme: &str, now: i64) {
        let t = self.themes.entry(theme.to_string()).or_default();
        t.last_asked_at = now;
        t.asked_count = t.asked_count.saturating_add(1);
    }

    /// 用户对某主题作答:记录满意/不满意;连续 2 次不满意 → 自动静默 1h
    pub fn note_answer(&mut self, theme: &str, unsatisfied: bool, now: i64) {
        let t = self.themes.entry(theme.to_owned()).or_default();
        let repeated = unsatisfied && t.unsatisfied_streak > 0 && t.last_asked_at > now - 24 * 3600;
        t.unsatisfied_streak = u32::from(unsatisfied && !repeated);
        when!(repeated => self.mute(theme, now));
    }

    /// 手动"不再问这类":静默 1h
    pub fn mute(&mut self, theme: &str, now: i64) {
        self.themes.entry(theme.to_owned()).or_default().muted_until = now + gate::THEME_MUTE_SECS;
    }
}

queries! { pub(crate) pending_options() -> Vec<String> = PENDING_OPTIONS.iter().map(|s| s.to_string()).collect(); }

impl Card {
    // AnalysisOut is already normalized by the provider or the offline fallback.
    fn from_analysis(a: AnalysisOut, ref_event_id: String) -> Self {
        let AnalysisOut { kind, severity, text, theme, ref_files, project_path, .. } = a;
        Self { kind, severity, text, theme, ref_files, ..Self::pending(project_path.unwrap_or_default(), ref_event_id, false) }
    }

    fn prompt_event(&self) -> Value {
        let mut payload = json!(self);
        payload["prompt"] = self.optimized_prompt.clone().into();
        payload
    }

    fn pending(project_path: String, ref_event_id: String, review: bool) -> Self {
        let (id, created_at, status) = (uuid::Uuid::new_v4().to_string(), now_ts(), "pending".into());
        let options = if review { vec!["已读".into()] } else { pending_options() };
        Self { id, created_at, status, options, project_path, ref_event_id, ..Default::default() }
    }
}

queries! { in Core; pub(crate) pending(&self) -> impl Iterator<Item = &Card> = self.queue.iter().filter(|c| c.status == "pending"); }

// 入队结局。必须区分:把"队列已满"与"内容雷同"混成一条提示,使用者就再也
// 无从判断该去消费卡片还是该换个主题 —— 这次误诊正是源于此。
records! { local #[derive(Copy, PartialEq, Eq)] pub enum InsertOutcome { Inserted, QueueFull, Duplicate, StorageFailed } }

/// 卡片入队(队列满时:默认丢弃;P0 且设置允许 → 替换最旧一张)
///
/// 去重口径 = **正文**指纹(出稿后的真判据):同款正文即便主题不同也不该再递一遍。
/// 主题级近似(省钱闸)由 G6 负责,两者职责不重叠,不可混用同一指纹。
pub fn insert_card(core: &mut Core, card: Card, emit: &dyn Fn(&str, &Card)) -> InsertOutcome {
    insert(core, card, None, emit)
}

fn insert(core: &mut Core, card: Card, delivery: Option<(&Path, Origin)>, emit: &dyn Fn(&str, &Card)) -> InsertOutcome {
    let now = now_ts();
    use gate::{DEDUP_WINDOW_SECS as WINDOW, fingerprint_text_for_card as fingerprint};
    let (fp, recent) = (fingerprint(&card), core.history.iter().filter(|c| now.saturating_sub(c.created_at) < WINDOW));
    if core.pending().chain(recent).any(|c| fingerprint(c) == fp) || core.queue.iter().chain(&core.history).any(|c| c.id == card.id) {
        log::info!("卡片已存在或近期已递过同款内容，主题 {}", card.theme);
        return InsertOutcome::Duplicate;
    }

    let retired = if core.pending().count() >= MAX_PENDING {
        return_if!(card.severity != "P0" || !core.settings.p0_replace_queue, InsertOutcome::QueueFull);
        let mut old = core.pending().next().unwrap().clone();
        old.status = "dismissed".into();
        Some(old)
    } else {
        None
    };

    let (mut cooldown, mut stats) = (core.cooldowns.clone(), core.stats.clone());
    cooldown.touch_asked(&card.theme, now);
    stats.roll_to_today();
    stats.cards_created = stats.cards_created.saturating_add(1);
    if let Some((dir, source)) = delivery {
        let count = match source {
            Origin::Evidence(_) => &mut stats.cards_evidence,
            Origin::Llm => &mut stats.cards_llm,
            Origin::Template => &mut stats.cards_template,
        };
        *count = count.saturating_add(1);
        if !archive::insert(core, dir, &card, retired.as_ref(), &cooldown, &stats) {
            return InsertOutcome::StorageFailed;
        }
        when!(matches!(source, Origin::Template) => log::warn!("本张卡片来自模板兜底，主题 {}", card.theme));
    }

    // Only committed changes can be observed by a listener or trigger UI.
    if let Some(old) = retired {
        emit("card:dismissed", &old);
        archive_card(core, old);
    }
    core.last_card_at = Some(now);
    core.cooldowns = cooldown;
    core.stats = stats;
    core.queue.push_back(card);
    emit("card:new", core.queue.back().unwrap());
    InsertOutcome::Inserted
}

#[cfg(test)]
pub(crate) fn test_insert(core: &mut Core, dir: &Path, card: Card) -> anyhow::Result<()> {
    let result = insert(core, card, Some((dir, Origin::Evidence(false))), &|_, _| {});
    anyhow::ensure!(result == InsertOutcome::Inserted, "insertion failed: {result:?}");
    Ok(())
}

/// 归档已退场的卡片:移出队列并计入历史(上限 HISTORY_MAX,丢最旧)
pub fn archive_card(core: &mut Core, card: Card) {
    core.queue.retain(|c| c.id != card.id);
    core.history.push(card);
    core.history.drain(..core.history.len().saturating_sub(HISTORY_MAX));
}

/// 持久化:queue.json 仅存 pending 卡(历史单独存 history.json),避免混存翻倍
pub(crate) fn persist_queue(core: &mut Core, dir: &Path) -> anyhow::Result<()> {
    archive::persist(core, dir, &[])
}

queries! { norm_path(p: &str) -> String = p.replace('\\', "/").to_lowercase(); }

fn stale(core: &Core, card: &Card) -> bool {
    let Some(live) = core.projects.get(&project_key(&card.project_path)) else { return false };
    let referenced: HashSet<_> = card.ref_files.iter().map(|p| norm_path(p)).collect();
    let recent = live.events.iter().rev().take(30).filter(|e| e.ts > card.created_at);
    recent.flat_map(|e| &e.excerpt.files).any(|p| referenced.contains(&norm_path(p)))
}

fn sweep(core: &mut Core, dir: &Path, now: i64, emit: impl Fn(&str, &Card)) -> bool {
    let expired = |c: &Card| now.saturating_sub(c.created_at) > TTL_SECS;
    let mut retiring: Vec<_> = core.pending().filter(|c| expired(c) || stale(core, c)).cloned().collect();
    retiring.sort_by_key(|c| !expired(c));
    for card in &mut retiring {
        card.status = if expired(card) { "dismissed" } else { "stale" }.into();
    }
    return_if!(retiring.is_empty() || archive::persist(core, dir, &retiring).is_err(), false);
    for card in retiring {
        emit(if expired(&card) { "card:dismissed" } else { "card:updated" }, &card);
        archive_card(core, card);
    }
    true
}

pub fn spawn_maintenance(state: Arc<AppState>) {
    let state = Arc::downgrade(&state);
    spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let Some(state) = state.upgrade() else { return };
            {
                let mut core = state.core.lock();
                let Ok(dir) = state.profile() else { continue };
                when!(sweep(&mut core, dir, now_ts(), |event, card| emit(&state.app, event, card)) => save_core_locked(dir, &mut core));
            }
            crate::llm::budget::try_drain_batch(&state);
        }
    });
}

records! {value enum Resolution { Read, Skip, Mute, Answer(String) } }

// A failure to save must leave the original card, input and counters intact.
fn resolve(core: &mut Core, dir: &Path, id: &str, action: Resolution) -> Result<Card, &'static str> {
    let mut card = core.pending().find(|c| c.id == id).cloned().ok_or("该卡片已处理或已过期。")?;
    reject_if!(card.review.is_some() != matches!(action, Resolution::Read), "只有项目变化卡可以标记已读，其他卡片可回答或跳过。");
    let (status, answer) = match &action {
        Resolution::Read => ("read", card.answer),
        Resolution::Skip => ("dismissed", "手动跳过".into()),
        Resolution::Mute => ("dismissed", "暂停此类 1 小时".into()),
        Resolution::Answer(answer) => {
            when!(card.kind == "review" && (answer.starts_with(UNSATISFIED_MARK) || answer.starts_with("自定义")) =>
                card.optimized_prompt = PROMPT_PENDING_MARK.into());
            ("answered", answer.clone())
        }
    };
    card.status = status.into();
    card.answer = answer;
    archive::resolve(core, dir, &card, &action).map_err(|_| "未能保存，卡片仍在队列。请检查卡片、统计记录和目录写入权限。")?;
    archive_card(core, card.clone());
    Ok(card)
}

#[cfg(test)]
pub(crate) fn test_answer(core: &mut Core, dir: &Path, id: &str, answer: Option<&str>) -> Result<(), &'static str> {
    let action = answer.map_or(Resolution::Mute, |text| Resolution::Answer(text.into()));
    resolve(core, dir, id, action).map(drop)
}

fn finish(state: &Arc<AppState>, id: &str, action: Resolution) -> Result<Card, &'static str> {
    let mut core = state.core.lock();
    let dir = state.profile()?;
    let card = resolve(&mut core, dir, id, action)?;
    if card.awaiting_prompt() {
        core.card_files.active_prompts.insert(card.id.clone());
    }
    when!(card.review.is_none() => crate::memory::consumed(state, &mut core, &card));
    crate::state::save_auxiliary(dir, &mut core);
    drop(core);
    emit(&state.app, "card:updated", &card);
    Ok(card)
}

impl Card {
    fn awaiting_prompt(&self) -> bool {
        self.status == "answered" && self.kind == "review" && self.optimized_prompt == PROMPT_PENDING_MARK
    }

    pub(crate) fn presented(mut self) -> Self {
        if let Some(page) = &mut self.review {
            page.present();
            if let Some(Some(focus)) = page.focus.first() {
                self.text.clone_from(&focus.question);
            }
        }
        self
    }
}

// Do not replay a paid request or clipboard/file operations on restart.
// Only the UI projection changes, keeping the raw committed answer intact.
pub(crate) fn present_history(core: &Core) -> Vec<Card> {
    core.history
        .iter()
        .cloned()
        .map(|mut card| {
            if card.awaiting_prompt() && !core.card_files.active_prompts.contains(&card.id) {
                let subject = truncate_chars(&card.text, 80);
                card.optimized_prompt = format!("请核实“{subject}”。若能复现，请做最小修改并补充回归测试。");
            }
            card.presented()
        })
        .collect()
}

state_command!(queue_listen -> Vec<Card>, |state| state.core.lock().pending().cloned().map(Card::presented).collect());

type Handled = Result<(), &'static str>;
state_command!(queue_mark_read -> Handled, |s, card_id: String| finish(&s, &card_id, Resolution::Read).map(drop));
state_command!(queue_dismiss -> Handled, |s, card_id: String| finish(&s, &card_id, Resolution::Skip).map(drop));
state_command!(queue_mute_theme -> Handled, |s, card_id: String| finish(&s, &card_id, Resolution::Mute).map(drop));

state_command!(queue_answer -> Result<Card, &'static str>, |state, card_id: String, answer: String| {
    let card = finish(&state, &card_id, Resolution::Answer(answer))?;
    if card.awaiting_prompt() {
        let (state, mut updated) = (state.inner().clone(), card.clone());
        spawn(async move {
            updated.optimized_prompt = crate::llm::prompt::generate_optimized(&state, &updated).await;
            let saved = {
                let mut core = state.core.lock();
                core.card_files.active_prompts.remove(&updated.id);
                state.lease.verify_root().map_err(anyhow::Error::from)
                    .and_then(|_| archive::prompt(&mut core, &state.data_dir, &updated))
            };
            match saved {
                Ok(true) => emit(&state.app, "prompt:generated", &updated.prompt_event()),
                Ok(false) => (),
                Err(e) => log::warn!("提示词未能保存。{e}"),
            }
        });
    }
    Ok(card)
});

// A single transaction chooses whether to notify, accounts for the origin,
// and saves a consistent queue. Quiet evidence still refreshes the badge.
records! { local #[derive(Copy)] enum Origin { Llm, Template, Evidence(bool) } }

fn deliver(state: &AppState, card: Card, source: Origin) -> Option<InsertOutcome> {
    let (app, mut core) = (&state.app, state.core.lock());
    if let Origin::Evidence(interrupt) = source
        && let Some(reason) = insight_block_reason(&core, &card.theme, interrupt, now_ts())
    {
        log::info!("Insight 投递被策略抑制 {reason}，主题 {}", card.theme);
        return None;
    }
    let Ok(dir) = state.profile() else { return Some(InsertOutcome::StorageFailed) };
    let outcome = insert(&mut core, card.clone(), Some((dir, source)), &|event, c| emit(app, event, c));
    let inserted = outcome == InsertOutcome::Inserted;
    let hidden = core.settings.capsule_hidden;
    if outcome != InsertOutcome::StorageFailed {
        crate::state::save_auxiliary(dir, &mut core);
    }
    drop(core);
    if inserted && !matches!(source, Origin::Evidence(false)) {
        if hidden {
            state.notify(if matches!(source, Origin::Evidence(true)) { "KVBA 高置信风险" } else { "KVBA 新卡片" }, &card.text);
        } else {
            crate::windows::show_card(app, &card.id);
        }
    }
    Some(outcome)
}

pub fn push_pass_card(state: &AppState, analysis: AnalysisOut, ref_event_id: String) -> InsertOutcome {
    push_analysis(state, analysis, ref_event_id, None)
}

pub(crate) fn push_analysis(state: &AppState, analysis: AnalysisOut, ref_event_id: String, delivery_id: Option<String>) -> InsertOutcome {
    let origin = if analysis.from_llm { Origin::Llm } else { Origin::Template };
    let mut card = Card::from_analysis(analysis, ref_event_id);
    if let Some(id) = delivery_id {
        card.id = id;
    }
    deliver(state, card, origin).expect("only evidence is gated on delivery")
}

pub fn push_insight_card(
    state: &AppState, insight: &crate::insight::Insight, ref_event_id: String, project_path: String,
    review: Option<crate::workunit::review::Page>,
) -> Option<InsertOutcome> {
    let files = insight.evidence.iter().filter(|e| e.kind == crate::insight::EvidenceKind::File);
    let ref_files = files.map(|e| &e.reference).unique().take(5).cloned().collect();
    let theme = if let Some(page) = &review {
        let titles: Vec<_> = page.items.iter().map(|i| &i.title).collect();
        format!("changes-{}-{}", project_key(&project_path), short_id(serde_json::to_vec(&titles).unwrap_or_default(), 16))
    } else {
        format!("workunit-{}", insight.kind.as_str())
    };
    let pending = Card::pending(project_path, ref_event_id, review.is_some());
    let (kind, severity) = ("tips".into(), insight.risk_level.card_severity().into());
    let text = truncate_chars(&insight.conclusion, 120);
    let card = Card { kind, severity, theme, ref_files, text, insight: Some(insight.clone()), review, ..pending };
    deliver(state, card, Origin::Evidence(insight.risk_level >= RiskLevel::P1 && insight.confidence >= 0.85))
}

fn insight_block_reason(core: &Core, theme: &str, interrupt: bool, now: i64) -> Option<&'static str> {
    return_if!(core.settings.paused, Some("paused"));
    return_if!(core.cooldowns.is_muted(theme, now), Some("muted"));
    (!interrupt && core.cooldowns.recently_asked(theme, now)).then_some("cooldown")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::state::Core;

    #[test]
    fn normalized_card_and_prompt_keep_both_payload_formats() {
        let a = AnalysisOut {
            kind: "review".into(),
            severity: "P0".into(),
            theme: "edge".into(),
            project_path: Some("C:/demo".into()),
            text: "检查".into(),
            ref_files: vec!["main.rs".into()],
            options: vec!["untrusted".into()],
            ..Default::default()
        };
        let mut card = Card::from_analysis(a, "e1".into());
        assert_eq!(card.options, pending_options());
        assert_eq!(card.status, "pending");
        card.optimized_prompt = "已生成".into();
        let p = card.prompt_event();
        assert_eq!(p["prompt"], p["optimizedPrompt"]);
        assert_eq!(p["type"], "review");
        assert_eq!(p["severity"], "P0");
        assert_eq!(p["id"], card.id);
        assert_eq!(p["projectPath"], "C:/demo");
        assert_eq!(p["theme"], "edge");
        assert_eq!(p["refFiles"][0], "main.rs");
        assert_eq!(p["refEventId"], "e1");
    }

    fn mk_card(theme: &str, kind: &str, severity: &str, ref_file: &str) -> Card {
        Card {
            id: uuid::Uuid::new_v4().to_string(),
            kind: kind.into(),
            severity: severity.into(),
            // 正文必须随主题变化:入队去重的判据是正文,全用同一句会让"队列上限"用例先撞去重
            text: format!("?{theme}"),
            options: PENDING_OPTIONS.iter().map(|s| s.to_string()).collect(),
            theme: theme.into(),
            ref_files: vec![ref_file.to_string()],
            ref_event_id: String::new(),
            created_at: now_ts(),
            status: "pending".into(),
            answer: String::new(),
            optimized_prompt: String::new(),
            project_path: "C:/proj/foo".into(),
            insight: None,
            review: None,
        }
    }

    fn noop_emit() -> impl Fn(&str, &Card) {
        |_, _| {}
    }

    #[test]
    fn interrupted_prompts_get_a_read_only_fallback_after_restart() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let mut core = Core::empty(Settings::default());
        let card = mk_card("中断", "review", "info", "a.rs");
        core.queue.push_back(card.clone());
        let answer = resolve(&mut core, dir, &card.id, Resolution::Answer("不满意".into())).unwrap();
        assert!(answer.awaiting_prompt());
        core.card_files.active_prompts.insert(card.id);
        assert_eq!(present_history(&core)[0].optimized_prompt, PROMPT_PENDING_MARK);
        let path = dir.join("history.json");
        let original = fs::read(&path).unwrap();
        for _ in 0..2 {
            let restored = crate::state::load_persisted(dir).unwrap().0;
            let shown = present_history(&restored);
            assert!(shown[0].optimized_prompt.contains(&card.text));
            assert_eq!(shown[0].answer, "不满意");
            assert!(restored.card_files.active_prompts.is_empty());
            assert_eq!(restored.history[0].optimized_prompt, PROMPT_PENDING_MARK);
            assert_eq!(fs::read(&path).unwrap(), original);
            assert!(!dir.join("budget.json").exists());
        }
    }

    #[test]
    fn resolving_a_card_has_one_effect_and_only_answers_have_satisfaction() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let mut core = Core::empty(Settings::default());
        let review = Card { review: Some(Default::default()), ..mk_card("changes", "tips", "info", "a.rs") };
        core.queue.push_back(review.clone());
        assert!(resolve(&mut core, dir, &review.id, Resolution::Mute).is_err());
        assert!(!core.cooldowns.is_muted("changes", now_ts()));
        assert_eq!(resolve(&mut core, dir, &review.id, Resolution::Read).unwrap().status, "read");
        assert!(resolve(&mut core, dir, &review.id, Resolution::Read).is_err());
        for (theme, action) in [("a", Resolution::Skip), ("b", Resolution::Mute)] {
            let card = mk_card(theme, "review", "info", "a.rs");
            core.queue.push_back(card.clone());
            let resolved = resolve(&mut core, dir, &card.id, action).unwrap();
            assert_eq!(resolved.status, "dismissed");
            assert_eq!(resolved.answer, if theme == "a" { "手动跳过" } else { "暂停此类 1 小时" });
        }
        assert!(core.cooldowns.is_muted("b", now_ts()));
        assert_eq!(core.stats.answers, 0);
        let card = mk_card("c", "review", "info", "a.rs");
        core.queue.push_back(card.clone());
        let answered = resolve(&mut core, dir, &card.id, Resolution::Answer("不满意".into())).unwrap();
        assert_eq!(answered.optimized_prompt, PROMPT_PENDING_MARK);
        assert_eq!((core.history.len(), core.queue.len(), core.stats.answers, core.stats.unsatisfied), (4, 0, 1, 1));
    }

    #[test]
    fn damaged_archived_timestamps_cannot_panic_or_block_new_questions() {
        let work = tempfile::tempdir().unwrap();
        let card = |created_at| Card { created_at, status: "answered".into(), ..mk_card("bad", "tips", "info", "a.rs") };
        crate::state::write_json(work.path().join("history.json"), &[card(i64::MIN), card(i64::MAX)]).unwrap();
        let mut core = crate::state::load_persisted(work.path()).unwrap().0;
        let outcome = insert_card(&mut core, mk_card("bad", "tips", "info", "a.rs"), &noop_emit());
        assert_eq!(outcome, InsertOutcome::Inserted);
        assert!(core.history.is_empty());
        assert!(core.card_files.warning().is_some());
    }

    #[test]
    fn an_unsaved_answer_can_be_retried_once_without_double_counting_or_muting() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let mut core = Core::empty(Settings::default());
        let card = mk_card("again", "awareness", "info", "a.rs");
        core.queue.push_back(card.clone());
        persist_queue(&mut core, dir).unwrap();
        let history = dir.join("history.json");
        let original = fs::read(&history).unwrap();
        fs::write(&history, "[{}]").unwrap();
        for action in [Resolution::Answer("不满意".into()), Resolution::Mute, Resolution::Skip] {
            assert!(resolve(&mut core, dir, &card.id, action).is_err());
            assert_eq!(core.pending().next().unwrap().id, card.id);
            assert!(core.history.is_empty() && !core.cooldowns.is_muted("again", now_ts()));
            assert_eq!((core.stats.answers, core.stats.unsatisfied), (0, 0));
            assert!(core.card_files.warning().is_some());
            assert_eq!(fs::read_to_string(&history).unwrap(), "[{}]");
        }
        fs::write(&history, original).unwrap();
        resolve(&mut core, dir, &card.id, Resolution::Answer("不满意".into())).unwrap();
        assert!(resolve(&mut core, dir, &card.id, Resolution::Answer("不满意".into())).is_err());
        assert_eq!((core.stats.answers, core.stats.unsatisfied), (1, 1));
        assert!(core.card_files.warning().is_none());
        let recovered = crate::state::load_persisted(dir).unwrap().0;
        assert!(recovered.queue.is_empty());
        assert_eq!(recovered.history.len(), 1);
        assert_eq!(recovered.history[0].answer, "不满意");
    }

    #[test]
    fn a_retired_card_in_the_legacy_queue_wins_even_if_pending_was_first() {
        let work = tempfile::tempdir().unwrap();
        let card = mk_card("legacy", "awareness", "info", "a.rs");
        let answered = Card { status: "answered".into(), answer: "kept".into(), ..card.clone() };
        crate::state::write_json(work.path().join("queue.json"), &[card, answered]).unwrap();
        let mut core = crate::state::load_persisted(work.path()).unwrap().0;
        assert!(core.queue.is_empty());
        assert_eq!(core.history[0].answer, "kept");
        persist_queue(&mut core, work.path()).unwrap();
        let restored = crate::state::load_persisted(work.path()).unwrap().0;
        assert!(restored.queue.is_empty());
        assert_eq!(restored.history[0].answer, "kept");
    }

    #[test]
    fn sweep_expires_first_then_checks_only_newer_events_in_the_same_project() {
        let mut core = Core::empty(Settings::default());
        let now = now_ts();
        for (id, path, age) in [("old", "one", TTL_SECS + 1), ("stale", "one", 10), ("other", "two", 10), ("fresh", "one", 0)] {
            core.queue.push_back(Card {
                id: id.into(),
                project_path: path.into(),
                created_at: now - age,
                ..mk_card(id, "tips", "info", "src/a.rs")
            });
        }
        let mut ev = crate::events::NormalizedEvent { ts: now, ..Default::default() };
        ev.excerpt.files = vec!["SRC\\A.rs".into()];
        core.project_live("one").events.push_back(ev);
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        persist_queue(&mut core, dir).unwrap();
        let history = dir.join("history.json");
        fs::write(&history, b"external").unwrap();
        assert!(!sweep(&mut core, dir, now, |_, _| panic!("uncommitted retirement")));
        assert!(core.history.is_empty());
        assert_eq!(core.pending().count(), 4);
        fs::write(&history, b"[]").unwrap();
        assert!(sweep(&mut core, dir, now, |_, _| assert_eq!(crate::state::read_json::<Vec<Card>>(&history).unwrap().len(), 2)));
        assert_eq!(core.history.iter().map(|c| (&*c.id, &*c.status)).collect::<Vec<_>>(), vec![("old", "dismissed"), ("stale", "stale")]);
        assert_eq!(core.pending().map(|c| &*c.id).collect::<Vec<_>>(), vec!["other", "fresh"]);
        assert!(!sweep(&mut core, dir, now, |_, _| {}));
    }

    #[test]
    fn cooldown_two_unsatisfied_mutes_theme_for_1h() {
        let mut cd = CooldownMap::default();
        cd.note_answer("vue-lifecycle", true, 1000);
        assert!(!cd.is_muted("vue-lifecycle", 1000), "1 次不满意不应静默");
        cd.note_answer("vue-lifecycle", true, 1100);
        assert!(cd.is_muted("vue-lifecycle", 1100), "连续 2 次不满意应静默 1h");
        assert!(cd.is_muted("vue-lifecycle", 1100 + crate::gate::THEME_MUTE_SECS - 1));
        assert!(!cd.is_muted("vue-lifecycle", 1100 + crate::gate::THEME_MUTE_SECS + 1));
    }

    #[test]
    fn cooldown_satisfied_answer_resets_streak() {
        let mut cd = CooldownMap::default();
        cd.note_answer("t", true, 1000);
        cd.note_answer("t", false, 1100); // 满意 → 清零
        cd.note_answer("t", true, 1200);
        assert!(!cd.is_muted("t", 1200), "中断后的单次不满意不应触发静默");
    }

    #[test]
    fn insert_card_respects_queue_cap_and_default_discards() {
        let mut core = Core::empty(Settings::default());
        for i in 0..3 {
            assert_eq!(
                insert_card(&mut core, mk_card(&format!("t{i}"), "tips", "info", &format!("f{i}.ts")), &noop_emit()),
                InsertOutcome::Inserted
            );
        }
        assert_eq!(core.queue.iter().filter(|c| c.status == "pending").count(), 3);
        // 队列满:默认配置下直接丢弃
        assert_eq!(insert_card(&mut core, mk_card("t3", "tips", "info", "f3.ts"), &noop_emit()), InsertOutcome::QueueFull);
        assert_eq!(core.queue.len(), 3);
    }

    #[test]
    fn insert_card_p0_replaces_oldest_when_allowed_and_archives() {
        let mut core = Core::empty(Settings { p0_replace_queue: true, ..Default::default() });
        for i in 0..3 {
            insert_card(&mut core, mk_card(&format!("t{i}"), "tips", "info", &format!("f{i}.ts")), &noop_emit());
        }
        let before_history = core.history.len();
        let r = insert_card(&mut core, mk_card("code-review", "review", "P0", "fx.ts"), &noop_emit());
        assert_eq!(r, InsertOutcome::Inserted, "P0 允许替换时应入队");
        assert_eq!(core.queue.iter().filter(|c| c.status == "pending").count(), 3, "总数仍 ≤3");
        // 被替换的卡归档进历史而不是留在队列里等重启丢失
        assert_eq!(core.history.len(), before_history + 1);
        assert!(core.history.iter().any(|c| c.status == "dismissed"));
        assert_eq!(core.queue.iter().filter(|c| c.status != "pending").count(), 0);
    }

    #[test]
    fn insert_card_rejects_duplicate_text() {
        let mut core = Core::empty(Settings::default());
        let c1 = mk_card("vue-lifecycle", "tips", "info", "a.ts");
        assert_eq!(insert_card(&mut core, c1.clone(), &noop_emit()), InsertOutcome::Inserted);
        // 同主题同引用文件 → 同正文,id 却不同;应判为雷同
        let c2 = mk_card("vue-lifecycle", "tips", "info", "a.ts");
        assert_ne!(c1.id, c2.id);
        assert_eq!(insert_card(&mut core, c2, &noop_emit()), InsertOutcome::Duplicate);
    }

    /// 本次线上故障的反证:入队去重只看正文,不再看"主题+事件首文件"。
    /// 否则 G6(主题级近似)与护栏口径不一致,会出现"门控放行、入队却莫名被拒"。
    #[test]
    fn same_theme_different_text_is_admitted() {
        let mut core = Core::empty(Settings::default());
        let mut a = mk_card("framework-unknown", "tips", "info", "src/App.vue");
        a.text = "这个仓库没有 README,新人怎么知道从哪跑起来?".into();
        let mut b = mk_card("framework-unknown", "tips", "info", "src/App.vue");
        b.text = "同一个 framework-unknown 主题,但这次问的是测试策略。".into();
        assert_eq!(insert_card(&mut core, a, &noop_emit()), InsertOutcome::Inserted);
        assert_eq!(insert_card(&mut core, b, &noop_emit()), InsertOutcome::Inserted);
        assert_eq!(core.queue.len(), 2);
    }

    /// 仍在队未消费的卡片:不受 20min 窗口影响,任何时候都算重复
    /// (否则会把同一句话同时挂两份在胶囊里)
    #[test]
    fn pending_card_blocks_same_text_regardless_of_age() {
        let mut core = Core::empty(Settings::default());
        let c = mk_card("vue-lifecycle", "tips", "info", "a.ts");
        assert_eq!(insert_card(&mut core, c.clone(), &noop_emit()), InsertOutcome::Inserted);
        core.queue.make_contiguous().iter_mut().for_each(|k| {
            k.created_at -= crate::gate::DEDUP_WINDOW_SECS + 10;
        });
        assert_eq!(insert_card(&mut core, c, &noop_emit()), InsertOutcome::Duplicate, "卡片还挂在队里就不该再递同款");
    }

    /// 已归档卡片:20min 窗口内挡、窗口外放行(只防短期复读,不做永久封禁)。
    /// 现场故障即 ②:19:44 那张卡 28 分钟后仍把同款挡在门外。
    #[test]
    fn archived_card_blocks_same_text_only_within_window() {
        let mut core = Core::empty(Settings::default());
        let c = mk_card("vue-lifecycle", "tips", "info", "a.ts");
        assert_eq!(insert_card(&mut core, c.clone(), &noop_emit()), InsertOutcome::Inserted);
        // 消费退场 → 归档进历史(created_at 保持"刚刚")
        let mut pending = std::mem::take(&mut core.queue);
        for card in pending.drain(..) {
            archive_card(&mut core, card);
        }
        let fresh = Card { id: uuid::Uuid::new_v4().to_string(), ..c.clone() };
        assert_eq!(insert_card(&mut core, fresh.clone(), &noop_emit()), InsertOutcome::Duplicate, "20min 内的同款仍应挡");
        for h in core.history.iter_mut() {
            h.created_at -= crate::gate::DEDUP_WINDOW_SECS + 10;
        }
        assert_eq!(insert_card(&mut core, c, &noop_emit()), InsertOutcome::Duplicate, "已归档编号重放不能复活旧卡");
        assert_eq!(insert_card(&mut core, fresh, &noop_emit()), InsertOutcome::Inserted, "出窗口后同款可以再递");
    }

    #[test]
    fn archive_card_moves_out_of_queue_and_caps_history_at_500() {
        let mut core = Core::empty(Settings::default());
        let c = mk_card("t", "tips", "info", "f.ts");
        core.queue.push_back(c.clone());
        archive_card(&mut core, c);
        assert!(core.queue.is_empty());
        assert_eq!(core.history.len(), 1);
        // 灌满 600 张 → 上限 500,丢最旧
        for i in 0..600 {
            let c = mk_card(&format!("tt{i}"), "tips", "info", &format!("x{i}.ts"));
            archive_card(&mut core, c);
        }
        assert_eq!(core.history.len(), 500);
        assert!(core.history.first().unwrap().theme != "tt0", "最旧的应被丢弃");
    }

    #[test]
    fn old_card_json_deserializes_without_insight() {
        let json = r#"{"id":"1","type":"tips","severity":"info","text":"x","options":[],"theme":"t","refFiles":[],"refEventId":"e","createdAt":1,"status":"pending","answer":"","optimizedPrompt":"","projectPath":"C:/repo"}"#;
        let card: Card = serde_json::from_str(json).unwrap();
        assert!(card.insight.is_none());
        let encoded = serde_json::to_string(&card).unwrap();
        assert!(!encoded.contains("insight"));
    }

    #[test]
    fn insight_projection_keeps_legacy_card_type_and_metadata() {
        let insight = crate::insight::Insight {
            id: "ins_1".into(),
            work_unit_id: "wu_1".into(),
            kind: crate::insight::InsightType::Decision,
            risk_signals: vec![],
            conclusion: "confirm dependency".into(),
            evidence: vec![crate::insight::Evidence {
                kind: crate::insight::EvidenceKind::File,
                reference: "Cargo.toml".into(),
                excerpt: "+1/-0".into(),
            }],
            importance: "project-wide".into(),
            suggested_action: "confirm".into(),
            risk_level: crate::insight::RiskLevel::P2,
            confidence: 0.8,
        };
        let card = Card { insight: Some(insight.clone()), ..mk_card("workunit-decision", "tips", "P1", "Cargo.toml") };
        let json = serde_json::to_string(&card).unwrap();
        let decoded: Card = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.kind, "tips");
        assert_eq!(decoded.insight, Some(insight));
    }

    #[test]
    fn insight_delivery_respects_pause_mute_and_cooldown() {
        let now = now_ts();
        let mut core = Core::empty(Settings::default());
        core.settings.paused = true;
        assert_eq!(insight_block_reason(&core, "workunit-risk", false, now), Some("paused"));

        core.settings.paused = false;
        core.cooldowns.mute("workunit-risk", now);
        assert_eq!(insight_block_reason(&core, "workunit-risk", true, now), Some("muted"));

        core.cooldowns.themes.clear();
        core.cooldowns.touch_asked("workunit-risk", now);
        assert_eq!(insight_block_reason(&core, "workunit-risk", false, now), Some("cooldown"));
        assert_eq!(insight_block_reason(&core, "workunit-risk", true, now), None);
    }

    #[test]
    fn norm_path_unifies_separators_and_case() {
        assert_eq!(norm_path("C:\\Proj\\SRC\\App.vue"), norm_path("c:/proj/src/app.VUE"));
        assert_ne!(norm_path("src/app.vue"), norm_path("other/src/app.vue"));
    }
}
