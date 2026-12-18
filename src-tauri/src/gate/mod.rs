//! 门控决策树:全部 0 token、确定性、纯函数。
//!
//! `evaluate(ctx) -> GateVerdict`:
//! G1 队列硬闸 → G2 频控 → G3 活性 → G4 分支路由 → G5 信号打分/知识分支
//! → G6 去重 → G7 由调用方执行(调用 LLM,≤5k token)。
//!
//! 纯函数约束:不访问持久层、不读时钟内部资源、产生确定性结果
//! (知识点池选择基于 blake3 哈希,可复现)。

use crate::prelude::*;

use std::borrow::Borrow;

/// G5-A 审查阈值。60 时一次 8 行的普通重构恒为 0 分,整批信号被白白丢掉;
/// 实测(2026-09-03)读 4 个 .md 就能把分数压到 -100,阈值越高越埋没真实写信号。
pub const SCORE_THRESHOLD: i32 = 40;
/// G2 频控:距上次弹卡的最小间隔
pub const LAST_CARD_WINDOW_SECS: i64 = 25;
/// G2 同主题冷却(轮换后仍有兜底作用)
pub const THEME_COOLDOWN_SECS: i64 = 10 * 60;
/// 用户明确"不再问这类"/连续 2 次不满意后的静默时长。**不放宽**——这是唯一的用户否决权
pub const THEME_MUTE_SECS: i64 = 60 * 60;
/// 出稿正文去重窗口。1h 时同一项目一天最多约 4 张同类卡,实测大量"刚递过同款内容"
pub const DEDUP_WINDOW_SECS: i64 = 20 * 60;
/// G3 活性窗口:近 90s 内无事件即视为"Agent 空闲",不触发评估
pub const ACTIVITY_WINDOW_SECS: i64 = 90;
/// 决策日志内存窗口条数
pub const DECISION_LOG_KEEP: usize = 200;
/// 决策日志落盘超过该行号才整写修剪(append 为主,修剪为辅)
pub const DECISION_LOG_TRIM_AT: usize = 400;

records! { stored derive(Clone, Debug)
    #[derive(Copy, PartialEq, Eq)] pub enum Branch { Review, Knowledge }
    pub struct GatePass {
        pub branch: Branch, pub score: i32, pub p0: bool,
        /// G5-B 命中的主题
        pub theme_hint: String, pub reason: String,
    }
}

catalog!(pub enum GateLevel, as_str -> &'static str {
    G1 => "G1", G2 => "G2", G3 => "G3", G4 => "G4", G5A => "G5-A", G5B => "G5-B", G6 => "G6",
});

records! {local pub enum GateVerdict { Pass(GatePass), Reject(GateLevel, String) } }

records! { derive(Debug, Default)
    /// 打分明细(决策日志面板展示)
    pub struct Scoring {
        pub score: i32, pub points: Vec<String>, pub penalized: Vec<String>, pub p0: bool, pub n_events: usize,
    }

    pub struct DecisionEntry {
        pub ts: i64, pub level: String, pub pass: bool, pub reason: String,
        pub branch: Option<String>, pub score: Option<i32>, pub elapsed_ms: u64, pub project: String,
    }
}

records! {local
    /// One snapshot of queue state, cooldowns and recent activity.
    pub struct GateContext<'a, E = NormalizedEvent> {
        pub events: Vec<E>, pub now: i64, pub queue_len: usize, pub last_card_at: Option<i64>,
        pub cooldowns: &'a CooldownMap, pub facts: Option<&'a Facts>, pub pending_cards: &'a [Card], pub history: &'a [Card],
        /// Manual and opener requests may bypass pacing. Capacity and explicit mutes still apply.
        pub force: bool, pub opener: bool,
    }
}

queries! {
    /// 事件是否驱动"写分支"
    pub is_write_event(e: &NormalizedEvent) -> bool =
        matches!(e.tool_name.as_str(), "edit" | "write" | "patch") && matches!(e.event_type.as_str(), "tool.completed" | "tool.started");
    /// 事件是否驱动"知识分支"(一轮结束 = 用户正在等,是最低成本的递话时机)
    pub has_knowledge_signal(events: &[impl Borrow<NormalizedEvent>]) -> bool =
        events.iter().map(Borrow::borrow).any(|e| e.event_type == "turn.ended" || e.tool_name == "think");
    /// 生成指纹(去重用):分支 + 主题 + 首个引用文件(确定性)
    ///
    /// 这是 **LLM 之前**的省钱近似:只有主题与事件文件可比对,因此它只能回答
    /// "这一类内容最近是否已花过钱",不能回答"这句话是否说过两遍"。
    /// 后者由 `fingerprint_text` 在出稿后负责 —— 两者不可混用同一口径。
    pub fingerprint(branch: Branch, theme: &str, ref_file: &str) -> String = short_id(format!("{branch:?}|{theme}|{ref_file}"), 16);
}

/// 正文级指纹:出稿后的真去重("同一句话别递两遍")
pub fn fingerprint_text(branch: Branch, theme: &str, text: &str) -> String {
    fingerprint(branch, theme, &truncate_chars(text, 120).to_lowercase())
}

queries! {
    pub branch_of_kind(kind: &str) -> Branch = if kind == "review" { Branch::Review } else { Branch::Knowledge };
    pub fingerprint_for_card(c: &Card) -> String =
        fingerprint(branch_of_kind(&c.kind), &c.theme, c.ref_files.first().map_or("", String::as_str));
    /// 卡片正文指纹(供入队护栏使用)
    pub fingerprint_text_for_card(c: &Card) -> String = fingerprint_text(branch_of_kind(&c.kind), &c.theme, &c.text);
}

impl Scoring {
    fn add(&mut self, hit: bool, weight: i32, reason: &str) {
        return_if!(!hit);
        self.score += weight;
        let list = if weight < 0 { &mut self.penalized } else { &mut self.points };
        list.push(format!("{reason}({weight:+})"));
    }
}

/// Only writes contribute. API points and both penalties are once per batch.
pub fn signal_score(events: &[impl Borrow<NormalizedEvent>]) -> Scoring {
    let (mut score, mut touched) = (Scoring { n_events: events.len(), ..Default::default() }, HashSet::<&String>::new());
    let (mut api, mut guarded, mut formatting, mut docs) = (false, false, false, false);
    for e in events.iter().map(Borrow::borrow).filter(|e| is_write_event(e)) {
        let ex = &e.excerpt;
        let (delta, text) = (ex.line_delta, format!("{} {}", ex.diff_head, ex.intent).chars().take(600).collect::<String>().to_lowercase());
        let has = |words: &[&str]| contains_any(&text, words);
        let new_api = ex.has_api_call || has(&["http", "axios", "fetch", "reqwest", "api key"]);
        let unguarded = (ex.has_error_path || text.contains("panic!")) && !has(&["catch", "try {"]);
        let removed = has(&["删除", "remove ", "rm "])
            && ex.files.iter().any(|f| [".ts", ".js", ".rs", ".py", ".vue", ".go"].iter().any(|ext| f.ends_with(ext)));
        let (n, points) = if delta >= 20 { (20, 30) } else { (8, 15) };
        score.add(delta >= 8, points, &format!("{}:lineDelta≥{n}", e.tool_name));
        score.add(new_api && !api, 25, "新增 API/网络调用");
        score.add(unguarded && delta >= 10, 15, "新增异常路径未见保护");
        score.add(ex.todo_or_fixme || has(&["todo", "fixme"]), 15, "含 TODO/FIXME");
        score.add(removed, 15, "删除代码文件");
        score.add(text.contains("throw") && !text.contains("catch"), 12, "裸 throw 错误串");
        api |= new_api;
        guarded |= ex.diff_head.to_lowercase().contains("catch");
        formatting |= delta < 5 && has(&["format", "rename", "重构"]);
        docs |= !ex.files.is_empty() && ex.files.iter().all(|f| f.ends_with(".md") || contains_any(f, &["README", "docs/"]));
        score.p0 |= contains_any(&ex.intent, &["不完整", "未覆盖", "无覆盖"]);
        touched.extend(&ex.files);
    }
    score.add(touched.len() >= 3, 10, &format!("影响 {} 个文件", touched.len()));
    score.add(formatting, -30, "纯格式化/重命名");
    score.add(docs, -30, "纯 README/文档变更");
    score.score = score.score.clamp(-100, 200);
    score.p0 |= api && !guarded;
    score
}

pub fn theme_from_facts(facts: &Facts) -> String {
    let framework = facts.framework.to_lowercase();
    let themes = [
        ("vue-lifecycle", "nuxt vue"),
        ("react-lifecycle", "next react remix"),
        ("svelte-reactivity", "svelte"),
        ("rust-ownership", "tauri rust"),
        ("backend-async", "nest express fastify laravel"),
    ];
    let matched = themes.into_iter().find(|(_, keys)| keys.split_ascii_whitespace().any(|s| framework.contains(s)));
    matched.map_or_else(|| pool_pick(&facts.framework), |(name, _)| name.into())
}

pub const TIP_POOL: &[&str] = &["project-mental-model", "tooling-tips", "api-error-handling", "refactor-leverage"];

queries! { pub pool_pick(seed: &str) -> String = TIP_POOL[blake3::hash(seed.as_bytes()).as_bytes()[0] as usize % TIP_POOL.len()].into(); }

/// 知识分支的候选主题:项目命中主题优先,其后是通用主题池。
///
/// 只给一个主题 = 每次出同一句话。实测:本项目 facts 恒推出 `vue-lifecycle`,
/// 于是同主题冷却与正文去重把知识分支彻底堵死,用户点"来一道"只看到
/// "刚递过同款内容"。轮换是"多输出"的前置条件,不是锦上添花。
pub fn knowledge_candidates(facts: Option<&Facts>) -> Vec<String> {
    let project = facts.filter(|f| !f.framework.trim().is_empty()).map(theme_from_facts);
    project.into_iter().chain(TIP_POOL.iter().copied().map(String::from)).dedup().collect()
}

/// Prefer unmuted topics, then the oldest request. min_by_key keeps the first tie.
pub fn pick_knowledge_theme(facts: Option<&Facts>, cooldowns: &CooldownMap, now: i64) -> String {
    knowledge_candidates(facts).into_iter().min_by_key(|t| (cooldowns.is_muted(t, now), cooldowns.last_asked_at(t))).unwrap()
}

fn dedup_hit(ctx: &GateContext<impl Borrow<NormalizedEvent>>, branch: Branch, theme: &str) -> bool {
    let fp = fingerprint(branch, theme, ctx.events.iter().find_map(|e| e.borrow().excerpt.files.first()).map_or("", String::as_str));
    let pending = ctx.pending_cards.iter().filter(|c| c.status == "pending");
    pending.chain(ctx.history.iter().filter(|c| ctx.now - c.created_at < DEDUP_WINDOW_SECS)).any(|c| fingerprint_for_card(c) == fp)
}

pub fn evaluate(ctx: &GateContext<impl Borrow<NormalizedEvent>>) -> (GateVerdict, Scoring) {
    let scores = signal_score(&ctx.events);
    (route(ctx, &scores), scores)
}

fn route(ctx: &GateContext<impl Borrow<NormalizedEvent>>, s: &Scoring) -> GateVerdict {
    use GateLevel::*;
    use GateVerdict::Reject;
    return_if!(ctx.queue_len >= MAX_PENDING, Reject(G1, format!("队列已满(pending≥{MAX_PENDING}),停止一切触发")));
    let (bypass, writes) = (ctx.force || ctx.opener, ctx.events.iter().map(Borrow::borrow).any(is_write_event));
    let review = writes && s.score >= SCORE_THRESHOLD;
    let knowledge = !review && (bypass || has_knowledge_signal(&ctx.events));
    let age = ctx.last_card_at.map(|t| ctx.now - t).filter(|age| !bypass && *age < LAST_CARD_WINDOW_SECS);
    return_if!(let Some(age) = age, Reject(G2, format!("距上次弹卡仅 {age}s(<{LAST_CARD_WINDOW_SECS}s 频控)")));
    // An opener may bypass rate limits but never a mute. Avoid asking the
    // framework-awareness question before real project work has started.
    let theme = if knowledge {
        let unknown = !ctx.opener && ctx.facts.is_none_or(|f| f.framework.trim().is_empty());
        let t = if unknown { "framework-unknown".to_owned() } else { pick_knowledge_theme(ctx.facts, ctx.cooldowns, ctx.now) };
        return_if!(ctx.cooldowns.is_muted(&t, ctx.now), Reject(G2, format!("主题 [{t}] 处于静默期(用户否决)")));
        return_if!(
            !bypass && !unknown && ctx.cooldowns.recently_asked(&t, ctx.now),
            Reject(G2, format!("同主题 [{t}] {}min 内已问过", THEME_COOLDOWN_SECS / 60))
        );
        t
    } else {
        "code-review".into()
    };
    return_if!(ctx.events.is_empty() && !ctx.force, Reject(G3, "近 90s 无有效 agent 事件,防空转烧钱".into()));
    return_if!(!writes && !knowledge, Reject(G4, "无可路由信号(无写事件/turn.ended/think)".into()));
    return_if!(!review && !knowledge, Reject(G5A, format!("信号分 {} < 阈值 {SCORE_THRESHOLD},且无 turn.ended 可回落", s.score)));
    let (branch, label) = if review { (Branch::Review, "审查") } else { (Branch::Knowledge, "知识卡") };
    return_if!(!bypass && dedup_hit(ctx, branch, &theme), Reject(G6, format!("{label}指纹与队列/历史重复")));
    let reason = match branch {
        Branch::Review if s.p0 => "P0:网络调用无异常处理或覆盖不完整",
        Branch::Review => "审查分支,信号分达标",
        _ if theme == "framework-unknown" => "知识缺口:框架未知 → 知情度问题(最高优先)",
        _ if ctx.opener => "会话开场破冰:知识贴士",
        _ => "知识贴士:命中已有主题",
    };
    GateVerdict::Pass(GatePass { branch, score: s.score, p0: review && s.p0, theme_hint: theme, reason: reason.into() })
}

// ---------- Tauri 命令 ----------

/// 手动触发评估("来一道":旁路频控,不破队列上限)
/// 前置快检 + 等待管线跑完,按真实结局返回(被拦下时返回 Err 并说明层级与原因)
#[tauri::command]
pub async fn gate_tick(state: App<'_>, force: Option<bool>) -> Result<String, String> {
    use crate::http::PipelineOutcome::*;
    match crate::http::run(state.inner().clone(), force.unwrap_or(true), None).await {
        CardCreated => Ok("已生成一张新卡,请看胶囊".into()),
        Rejected(level, reason) => Err(format!("被门控拦下[{level}]:{reason}")),
        Full(n) => Err(format!("队列已满({n}/{MAX_PENDING}):先回答或跳过卡片,再来一道")),
        Paused => Err("提问已暂停:托盘或设置中可恢复".into()),
        NoProject => Err("暂无项目活动:让 Agent 干一点活,或确认适配器已接入".into()),
    }
}
// 决策日志列表(面板展示:Gx 层级、拒绝原因、耗时)
state_command!(decision_log_list -> Vec<DecisionEntry>, |state| state.core.lock().decision_log.iter().rev().cloned().collect());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Excerpt, NormalizedEvent};
    use crate::memory::Facts;
    use crate::queue::{Card, CooldownMap};

    /// 事件夹具工厂(测试专用:参数即 Excerpt 字段,展开比 builder 更直观)
    #[allow(clippy::too_many_arguments)]
    fn ev(
        event_type: &str, tool: &str, line_delta: i64, files: Vec<&str>, diff: &str, intent: &str, api: bool, err: bool, todo: bool,
    ) -> NormalizedEvent {
        let id = format!("{}-{}-{}-{}", event_type, tool, line_delta, diff.len());
        NormalizedEvent {
            schema: crate::events::SCHEMA.into(),
            id: short_id(id, 16),
            emitter: "test".into(),
            event_type: event_type.into(),
            tool_name: tool.into(),
            ts: 1000,
            project_path: "C:/proj/foo".into(),
            session_id: "s1".into(),
            excerpt: Excerpt {
                files: files.into_iter().map(|s| s.to_string()).collect(),
                diff_head: diff.into(),
                intent: intent.into(),
                has_error_path: err,
                has_api_call: api,
                todo_or_fixme: todo,
                line_delta,
                ..Default::default()
            },
            execution: None,
        }
    }

    /// 门控上下文夹具(测试专用:一次性覆盖全部输入维度)
    #[allow(clippy::too_many_arguments)]
    fn ctx<'a>(
        events: Vec<NormalizedEvent>, queue_len: usize, last: Option<i64>, cooldowns: &'a CooldownMap, facts: Option<&'a Facts>,
        pending: &'a [Card], history: &'a [Card], now: i64,
    ) -> GateContext<'a> {
        GateContext {
            events,
            now,
            queue_len,
            last_card_at: last,
            cooldowns,
            facts,
            pending_cards: pending,
            history,
            force: false,
            opener: false,
        }
    }

    /// 高信号夹具:lineDelta≥20(+30) + 网络调用(+25) + 异常未见保护(+15) + 裸 throw(+12) = 82 分,P0
    fn big_write() -> Vec<NormalizedEvent> {
        vec![ev(
            "tool.completed",
            "edit",
            42,
            vec!["src/app.ts"],
            "+++ b/src/app.ts\n+export async function run() {\n+  const r = await fetch(url);\n+  throw new Error(\"boom\");\n+}",
            "新增执行入口",
            true,
            true,
            false,
        )]
    }

    fn card(theme: &str, kind: &str, ref_file: &str) -> Card {
        Card {
            id: uuid::Uuid::new_v4().to_string(),
            kind: kind.into(),
            severity: "info".into(),
            text: "?".into(),
            options: vec!["满意".into(), "不满意".into()],
            theme: theme.into(),
            ref_files: vec![ref_file.to_string()],
            ref_event_id: String::new(),
            created_at: 1000,
            status: "pending".into(),
            answer: String::new(),
            optimized_prompt: String::new(),
            project_path: "C:/proj/foo".into(),
            insight: None,
            review: None,
        }
    }

    #[test]
    fn g1_full_queue_rejects() {
        let cd = CooldownMap::default();
        let (v, s) = evaluate(&ctx(big_write(), 3, None, &cd, None, &[], &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G1, _)));
        assert!(!s.points.is_empty());
    }

    #[test]
    fn g2_rate_limit_rejects() {
        let cd = CooldownMap::default();
        // 距上次弹卡 10s < 60s
        let (v, _) = evaluate(&ctx(big_write(), 0, Some(1990), &cd, None, &[], &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G2, _)));
    }

    #[test]
    fn g2_theme_cooldown_rejects_when_every_candidate_is_cooled() {
        let mut cd = CooldownMap::default();
        let facts = Facts { framework: "Vue3".into(), ..Default::default() };
        // 主题轮换后,单个主题被冷却不再等于知识分支被堵死:必须全部候选都在冷却里才拒
        for t in knowledge_candidates(Some(&facts)) {
            cd.touch_asked(&t, 1400);
        }
        let events = vec![ev("turn.ended", "think", 0, vec![], "", "总结", false, false, false)];
        // now=1500,距上次问询 100s < THEME_COOLDOWN_SECS=600s → G2 拒绝
        let (v, _) = evaluate(&ctx(events, 0, None, &cd, Some(&facts), &[], &[], 1500));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G2, _)));
    }

    #[test]
    fn knowledge_theme_rotates_to_least_recently_asked() {
        let facts = Facts { framework: "Vue3".into(), ..Default::default() };
        let mut cd = CooldownMap::default();
        // 都没问过 → 项目命中主题优先
        assert_eq!(pick_knowledge_theme(Some(&facts), &cd, 2000), "vue-lifecycle");
        // 刚问过项目主题 → 轮换到通用池的第一个,而不是死守同一句话
        cd.touch_asked("vue-lifecycle", 1000);
        assert_eq!(pick_knowledge_theme(Some(&facts), &cd, 2000), "project-mental-model");
        cd.touch_asked("project-mental-model", 1001);
        assert_eq!(pick_knowledge_theme(Some(&facts), &cd, 2000), "tooling-tips");
        // 用户否决过的主题被绕开,但知识分支仍然出话
        cd.mute("tooling-tips", 2000);
        assert_eq!(pick_knowledge_theme(Some(&facts), &cd, 2000), "api-error-handling");
    }

    /// 回归:罚分不得作用于读事件。旧实现里"读了 4 个 .md"会累出 -100,
    /// 把同窗口内一次真实大改(+82)压到阈值以下,审查卡就此消失。
    #[test]
    fn doc_reads_do_not_bury_a_real_write_signal() {
        let mut events = vec![ev("tool.completed", "read", 0, vec!["README.md"], "", "看文档", false, false, false); 4];
        events.extend(big_write());
        let s = signal_score(&events);
        assert!(s.score >= SCORE_THRESHOLD, "纯读文档不应给同批的写事件扣分:实际 {s:?}");
    }

    /// 回归:8 行的普通重构在旧口径下恒为 0 分。
    #[test]
    fn small_refactor_with_todo_clears_the_threshold() {
        let events = vec![ev(
            "tool.completed",
            "edit",
            12,
            vec!["src/a.ts", "src/b.ts", "src/c.ts"],
            "+// TODO: 补错误分支",
            "抽取公共校验",
            false,
            false,
            true,
        )];
        let s = signal_score(&events);
        assert!(s.score >= SCORE_THRESHOLD, "实际 {s:?}");
    }

    /// 回归:写事件信号不足时,同批的 turn.ended 必须回落到知识分支,
    /// 而不是整批被 G5-A 打死(实测有 8 次 G5-A 拒绝,同期 events.log 里躺着 3 条 turn.ended)。
    #[test]
    fn weak_review_signal_falls_back_to_knowledge_on_turn_ended() {
        let cd = CooldownMap::default();
        let mut events = vec![ev("tool.completed", "edit", 2, vec!["src/app.ts"], "rename", "纯格式化 rename", false, false, false)];
        events.push(ev("turn.ended", "", 0, vec![], "", "这轮改完了", false, false, false));
        let (v, s) = evaluate(&ctx(events, 0, None, &cd, None, &[], &[], 2000));
        assert!(s.score < SCORE_THRESHOLD, "前提:审查信号确实不达标");
        match v {
            GateVerdict::Pass(p) => {
                assert_eq!(p.branch, Branch::Knowledge);
                assert_eq!(p.theme_hint, "framework-unknown");
            }
            other => panic!("审查不达标应回落知识分支,实际 {other:?}"),
        }
    }

    /// 破冰:每个 session 的第一次评估即使只有读事件、且刚弹过卡,也应放行一张知识卡。
    #[test]
    fn opener_bypasses_rate_limit_with_read_only_batch() {
        let cd = CooldownMap::default();
        let facts = Facts { framework: "Vue3".into(), ..Default::default() };
        let events = vec![ev("tool.completed", "read", 0, vec!["src/main.ts"], "", "看入口", false, false, false)];
        // 距上次弹卡 3s:非破冰会被 G2 挡,破冰放行
        let mut c = ctx(events.clone(), 0, Some(1997), &cd, Some(&facts), &[], &[], 2000);
        let (v, _) = evaluate(&c);
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G2, _)), "前提:常规路径被频控挡住");
        c.opener = true;
        let (v, _) = evaluate(&c);
        match v {
            GateVerdict::Pass(p) => assert_eq!(p.branch, Branch::Knowledge),
            other => panic!("破冰应放行一张知识卡:{other:?}"),
        }
    }

    /// 铁律 4:破冰不许抢知情度卡(它是唯一能让 Agent 反问"项目用什么框架"的卡型)
    #[test]
    fn opener_never_produces_the_awareness_card() {
        let cd = CooldownMap::default();
        let events = vec![ev("tool.completed", "read", 0, vec!["src/main.ts"], "", "看入口", false, false, false)];
        let mut c = ctx(events, 0, None, &cd, None, &[], &[], 2000);
        c.opener = true;
        let (v, _) = evaluate(&c);
        match v {
            GateVerdict::Pass(p) => assert_ne!(p.theme_hint, "framework-unknown"),
            other => panic!("破冰应出知识贴士:{other:?}"),
        }
    }

    /// 破冰不吃用户否决权:显式"不再问这类"的静默期仍然拦得住
    #[test]
    fn opener_still_respects_theme_mute() {
        let mut cd = CooldownMap::default();
        cd.mute("vue-lifecycle", 2000);
        let facts = Facts { framework: "Vue3".into(), ..Default::default() };
        let events = vec![ev("tool.completed", "read", 0, vec!["src/main.ts"], "", "看入口", false, false, false)];
        let mut c = ctx(events, 0, None, &cd, Some(&facts), &[], &[], 2000);
        c.opener = true;
        let (v, _) = evaluate(&c);
        assert!(matches!(v, GateVerdict::Pass(ref p) if p.theme_hint != "vue-lifecycle"), "静默主题必须被绕开,但知识分支仍要出话:{v:?}");
    }

    /// 破冰不破队列硬闸(G1 仍是唯一不可旁路的闸门)
    #[test]
    fn opener_still_blocked_by_full_queue() {
        let cd = CooldownMap::default();
        let events = vec![ev("tool.completed", "read", 0, vec!["src/main.ts"], "", "看入口", false, false, false)];
        let mut c = ctx(events, crate::queue::MAX_PENDING, None, &cd, None, &[], &[], 2000);
        c.opener = true;
        let (v, _) = evaluate(&c);
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G1, _)));
    }

    #[test]
    fn g3_no_activity_rejects() {
        let cd = CooldownMap::default();
        let (v, _) = evaluate(&ctx(vec![], 0, None, &cd, None, &[], &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G3, _)));
    }

    #[test]
    fn g4_no_route_rejects() {
        let cd = CooldownMap::default();
        let events = vec![ev("message.updated", "read", 3, vec![], "", "看文件", false, false, false)];
        let (v, _) = evaluate(&ctx(events, 0, None, &cd, None, &[], &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G4, _)));
    }

    #[test]
    fn g4_write_routes_to_review() {
        let cd = CooldownMap::default();
        let (v, s) = evaluate(&ctx(big_write(), 0, None, &cd, None, &[], &[], 2000));
        match v {
            GateVerdict::Pass(p) => {
                assert_eq!(p.branch, Branch::Review);
                assert!(p.score >= SCORE_THRESHOLD);
            }
            _ => panic!("应通过审查分支"),
        }
        assert!(s.score >= 60);
    }

    #[test]
    fn g5_a_formatting_low_score_rejects() {
        let cd = CooldownMap::default();
        let events = vec![ev("tool.completed", "edit", 2, vec!["src/app.ts"], "rename", "纯格式化 rename", false, false, false)];
        let (v, _) = evaluate(&ctx(events, 0, None, &cd, None, &[], &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G5A, _)));
    }

    #[test]
    fn g5_a_p0_api_without_catch() {
        let cd = CooldownMap::default();
        let events = vec![ev(
            "tool.completed",
            "edit",
            40,
            vec!["src/net.rs"],
            "+fn call_api() {\n+  let r = client.fetch(url);\n+}",
            "接入搜索 HTTP API 解析结果",
            true,
            true,
            false,
        )];
        let (v, s) = evaluate(&ctx(events, 0, None, &cd, None, &[], &[], 2000));
        match v {
            GateVerdict::Pass(p) => {
                assert!(p.p0, "应判定 P0(网络调用无 try/catch)");
                assert_eq!(p.branch, Branch::Review);
            }
            other => panic!("应通过:{other:?}"),
        }
        assert!(s.p0);
    }

    #[test]
    fn g5_b_framework_unknown_awareness() {
        let cd = CooldownMap::default();
        let events = vec![ev("turn.ended", "think", 0, vec![], "", "这轮改完了", false, false, false)];
        let (v, _) = evaluate(&ctx(events, 0, None, &cd, None, &[], &[], 2000));
        match v {
            GateVerdict::Pass(p) => {
                assert_eq!(p.branch, Branch::Knowledge);
                assert_eq!(p.theme_hint, "framework-unknown");
            }
            other => panic!("应生成知情度问题:{other:?}"),
        }
    }

    #[test]
    fn g5_b_framework_tip() {
        let cd = CooldownMap::default();
        let facts = Facts { framework: "Nuxt3".into(), ..Default::default() };
        let events = vec![ev("turn.ended", "think", 0, vec![], "", "结束", false, false, false)];
        let (v, _) = evaluate(&ctx(events, 0, None, &cd, Some(&facts), &[], &[], 2000));
        match v {
            GateVerdict::Pass(p) => {
                assert_eq!(p.theme_hint, "vue-lifecycle");
            }
            other => panic!("应出 vue 贴士:{other:?}"),
        }
    }

    #[test]
    fn g6_dedup_queue_rejects() {
        let cd = CooldownMap::default();
        let pending = vec![card("code-review", "review", "src/app.ts")];
        let (v, _) = evaluate(&ctx(big_write(), 0, None, &cd, None, &pending, &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G6, _)));
    }

    /// "来一道"是用户主动授权:G6 只是主题级近似(拿不到 LLM 正文),
    /// 不该用它把用户的手动请求打死 —— 真实去重由出稿后的正文护栏负责。
    #[test]
    fn force_bypasses_topic_level_g6() {
        let cd = CooldownMap::default();
        let pending = vec![card("code-review", "review", "src/app.ts")];
        let mut c = ctx(big_write(), 0, None, &cd, None, &pending, &[], 2000);
        c.force = true;
        let (v, _) = evaluate(&c);
        assert!(matches!(v, GateVerdict::Pass(_)), "force 下主题级近似不应拦截:按它会把「来一道」永久打死");
    }

    #[test]
    fn g6_dedup_history_rejects() {
        let cd = CooldownMap::default();
        let history = vec![card("code-review", "review", "src/app.ts")];
        let (v, _) = evaluate(&ctx(big_write(), 0, None, &cd, None, &[], &history, 2100));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G6, _)));
    }

    #[test]
    fn review_readme_only_penalized() {
        let cd = CooldownMap::default();
        let events = vec![ev("tool.completed", "write", 120, vec!["README.md"], "+文档", "更新 README", false, false, false)];
        let (v, _) = evaluate(&ctx(events, 0, None, &cd, None, &[], &[], 2000));
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G5A, _)));
    }

    #[test]
    fn fingerprint_stable() {
        let a = fingerprint(Branch::Review, "code-review", "src/a.ts");
        let b = fingerprint(Branch::Review, "code-review", "src/a.ts");
        assert_eq!(a, b);
        assert_ne!(a, fingerprint(Branch::Knowledge, "code-review", "src/a.ts"));
    }

    #[test]
    fn g1_full_queue_rejects_even_force() {
        let cd = CooldownMap::default();
        let mut c = ctx(big_write(), 3, None, &cd, None, &[], &[], 2000);
        c.force = true;
        let (v, _) = evaluate(&c);
        assert!(matches!(v, GateVerdict::Reject(GateLevel::G1, _)));
    }

    #[test]
    fn force_with_no_events_routes_knowledge() {
        let cd = CooldownMap::default();
        let mut c = ctx(vec![], 0, None, &cd, None, &[], &[], 2000);
        c.force = true;
        let (v, _) = evaluate(&c);
        match v {
            GateVerdict::Pass(p) => assert_eq!(p.branch, Branch::Knowledge),
            other => panic!("来一道应强制走知识分支:{other:?}"),
        }
    }
}
