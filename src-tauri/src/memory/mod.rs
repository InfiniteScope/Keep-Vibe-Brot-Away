//! 记忆层:项目全局记忆(facts,按项目隔离)+ 对话滚动窗口(在 state.rs 内)
//!
//! - 初始化:项目首次出现事件时本地扫描 → 一次 LLM 调用生成首版 → facts.json(≤50KB);
//! - 增量精炼:每消费 ≥20 次问题 或 项目会话结束时,才调用一次 LLM 增量合并(固定提示词模板);
//! - 禁止对 facts 做"每触发一次"的重写。

use crate::prelude::*;
use cap_fs_ext::DirExt;

/// facts.json 体积上限(超出即分级收缩)
pub const FACTS_MAX_BYTES: usize = 50 * 1024;
/// 收缩时保留的最近决策条数
const KEEP_DECISIONS: usize = 4;
/// 收缩时保留的用户知情度事实条数
const KEEP_AWARENESS: usize = 20;
/// 收缩后目录概览的最小保留字符数
const DIR_SUMMARY_FLOOR: usize = 200;

records! {
    /// 项目记忆。字段全部可缺省(`default`)并兼容 snake_case 别名:
    /// LLM 少回一个字段或换了命名风格是常态,严格反序列化会让整份记忆静默丢失
    /// (卡片路径有模板兜底,记忆路径没有,一旦解析失败就再也立不起来)。
    #[derive(Debug, Default)] #[serde(default)]
    pub struct Facts {
        pub framework: String,
        #[serde(alias = "tech_stack")] pub tech_stack: Vec<String>,
        #[serde(alias = "dir_summary")] pub dir_summary: String,
        #[serde(alias = "key_entry_points")] pub key_entry_points: Vec<String>,
        pub decisions: Vec<String>,
        #[serde(alias = "awareness_facts")] pub awareness_facts: Vec<String>,
        #[serde(alias = "generated_at")] pub generated_at: i64,
    }
}

/// facts 的提示词形态(截断)
pub fn facts_prompt_text(f: &Facts) -> String {
    serde_json::to_string(f).unwrap_or_default()
}

fn stored(pdir: &Path) -> anyhow::Result<Option<Facts>> {
    let parent = pdir.parent().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    crate::state::lease::check_directory(parent)?;
    crate::state::lease::check_directory(pdir)?;
    let bytes = store::read_bytes(&pdir.join("facts.json"))?;
    bytes.map(|raw| serde_json::from_slice(&raw)).transpose().map_err(Into::into)
}

// Called under the owning profile's core lock. A broken prior file may
// contain the only surviving copy of an old local answer.
fn save_facts(pdir: &Path, facts: &Facts) -> anyhow::Result<()> {
    let mut raw = serde_json::to_vec_pretty(facts)?;
    if raw.len() > FACTS_MAX_BYTES {
        let mut f = facts.clone();
        f.decisions.drain(..f.decisions.len().saturating_sub(KEEP_DECISIONS));
        f.awareness_facts.drain(..f.awareness_facts.len().saturating_sub(KEEP_AWARENESS));
        raw = serde_json::to_vec_pretty(&f)?;
        while raw.len() > FACTS_MAX_BYTES {
            let keep = DIR_SUMMARY_FLOOR.max(f.dir_summary.chars().count() / 2);
            let Some((end, _)) = f.dir_summary.char_indices().nth(keep) else { break };
            f.dir_summary.truncate(end);
            raw = serde_json::to_vec_pretty(&f)?;
        }
    }
    // Don't silently replace intact user answers with a truncated record.
    anyhow::ensure!(raw.len() <= FACTS_MAX_BYTES, "记忆超过 50 KB，保留原文件");
    stored(pdir)?;
    store::write_atomic(&pdir.join("facts.json"), &raw)?;
    Ok(())
}

queries! { pub load_facts(pdir: &Path) -> Option<Facts> = stored(pdir).ok().flatten(); }

// Only the first 80 sorted entries are displayed, even for a very large repository.
fn entries(dir: &Dir) -> BTreeSet<(String, bool)> {
    let mut names = BTreeSet::new();
    for e in dir.entries().into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "dist" | "build" | "vendor") {
            continue;
        }
        names.insert((name, e.file_type().is_ok_and(|t| t.is_dir())));
        when!(names.len() > 81 => names.pop_last());
    }
    names
}

pub fn scan_project(root: &Path) -> String {
    use std::io::Read;
    let mut out = String::new();
    let Ok(dir) = project::open(root) else { return out };
    for (path, limit) in [("package.json", 3000), ("Cargo.toml", 1500), ("go.mod", 1200), ("pyproject.toml", 1200), ("README.md", 1800)] {
        let Ok(file) = project::file(&dir, path) else { continue };
        let mut bytes = Vec::new();
        if file.take(4 * limit as u64).read_to_end(&mut bytes).is_ok() && !bytes.contains(&0) {
            let text = truncate_chars(&String::from_utf8_lossy(&bytes), limit);
            out.push_str(&format!("[{path}]\n{text}\n"));
        }
    }
    out.push_str("[目录树(≤2层)]\n");
    let tree = entries(&dir).into_iter().flat_map(|(name, is_dir)| {
        let header = if is_dir { format!("{name}/\n") } else { format!("{name}\n") };
        let expand = is_dir && matches!(name.as_str(), "src" | "app" | "lib" | "pages");
        let child = expand.then(|| dir.open_dir_nofollow(name).ok()).flatten().filter(|d| d.symlink_metadata(".git").is_err());
        std::iter::once(header).chain(child.into_iter().flat_map(|d| entries(&d)).map(|(n, _)| format!("  {n}\n")))
    });
    out.extend(tree.take(81).enumerate().map(|(n, line)| if n == 80 { "…(截断)".into() } else { line }));
    out
}

records! { runtime pub(crate) struct Refresh { busy: bool, consumed: u32, failures: u32, retry_at: i64 } }

const FACTS_FAIL_LIMIT: u32 = 3;
const FACTS_FAIL_COOLDOWN: i64 = 6 * 3600;

pub fn kick_facts_for_active(state: &Arc<AppState>) {
    let mut core = state.core.lock();
    let Some(event) = core.active().and_then(|p| p.events.back()) else { return };
    return_if!(event.emitter == crate::codex::EMITTER);
    let path = event.project_path.clone();
    request(state, &mut core, &path, false);
}

pub fn on_event(state: &Arc<AppState>, e: &NormalizedEvent) {
    request(state, &mut state.core.lock(), &e.project_path, e.event_type == "session.ended");
}

fn local_answer(card: &Card) -> bool {
    card.kind == "awareness" && card.review.is_none() && card.status == "answered" && !card.answer.trim().is_empty()
}

// A crash can separate the authoritative history write from consumed().
// Merge only the recent, project-local answers in memory. Startup never
// replaces an edited file, creates missing facts, or triggers a model call.
pub(crate) fn restore_answers(core: &mut Core) {
    let answers = core.history.iter().filter(|c| local_answer(c) && !c.project_path.trim().is_empty());
    for (key, cards) in answers.into_group_map_by(|c| project_key(&c.project_path)) {
        let Some(facts) = core.projects.get_mut(&key).and_then(|live| live.facts.as_mut()) else { continue };
        for card in &cards[cards.len().saturating_sub(KEEP_AWARENESS)..] {
            facts.remember(card);
        }
    }
}

impl Facts {
    // The assistant can refine project facts. Only local answers may speak for the user.
    fn remember(&mut self, card: &Card) -> bool {
        return_if!(!local_answer(card), false);
        let entry = format!("用户回答(知情度):{}", card.answer);
        return_if!(self.awareness_facts.contains(&entry), false);
        self.awareness_facts.push(entry);
        true
    }

    fn with_answers(mut self, core: &Core, key: &str) -> Self {
        self.generated_at = now_ts();
        if let Some(old) = core.projects.get(key).and_then(|p| p.facts.as_ref()) {
            self.awareness_facts.clone_from(&old.awareness_facts);
        } else {
            self.awareness_facts.clear();
            let known = |c: &&Card| c.kind == "awareness" && project_key(&c.project_path) == key;
            core.history.iter().filter(known).for_each(|c| _ = self.remember(c));
        }
        self
    }
}

pub fn consumed(state: &Arc<AppState>, core: &mut Core, card: &Card) {
    return_if!(state.profile().is_err());
    let Some(live) = core.projects.get_mut(&project_key(&card.project_path)) else { return };
    let Some(facts) = &mut live.facts else { return };
    when!(facts.remember(card) => save_facts(&state.project_dir(&card.project_path), facts).unwrap_or_else(|e| log::warn!("{e}")));
    live.memory.consumed += 1;
    return_if!(live.memory.consumed < crate::queue::FACTS_MERGE_EVERY);
    request(state, core, &card.project_path, true);
}

fn request(state: &Arc<AppState>, core: &mut Core, path: &str, merge: bool) {
    return_if!(state.profile().is_err());
    let key = project_key(path);
    let Some(live) = core.projects.get_mut(&key).filter(|p| !p.memory.busy) else { return };
    let (refresh, dir) = (&mut live.memory, state.project_dir(path));
    let input = if let Some(facts) = &live.facts {
        return_if!(!merge);
        refresh.consumed = 0;
        let signals = live.events.iter().rev().take(20).map(|e| format!("[{}] {}", e.tool_name, e.excerpt.intent)).join("\n");
        Some(llm::prompt::facts_merge_user(&fit_tokens(&facts_prompt_text(facts), 1200), &fit_tokens(&signals, 1200)))
    } else {
        return_if!(refresh.failures >= FACTS_FAIL_LIMIT && now_ts() < refresh.retry_at);
        match stored(&dir) {
            Ok(facts) => live.facts = facts,
            Err(_) => return log::warn!("本地记忆不可读，暂停生成并保留原记录。"),
        }
        if live.facts.is_some() {
            refresh.failures = 0;
            return;
        }
        None
    };
    refresh.busy = true;
    let (project, state) = (path.to_owned(), state.clone());
    spawn(async move {
        let initial = input.is_none();
        let user = if let Some(text) = input {
            text
        } else {
            let snapshot = spawn_blocking(move || scan_project(Path::new(&project))).await.unwrap_or_default();
            llm::prompt::facts_v1_user(&fit_tokens(&snapshot, 2000))
        };
        let result = llm::contract::<Facts>(llm::reserve(&state), "你是项目记忆助手。只返回 JSON。", &user, None).await;
        let mut core = state.core.lock();
        let result = result.map(|facts| facts.with_answers(&core, &key));
        let Some(live) = core.projects.get_mut(&key) else { return };
        live.memory.busy = false;
        let facts = match result {
            Ok(facts) => facts,
            Err(reason) => {
                if initial && !llm::budget::deferred(&reason) {
                    live.memory.failures += 1;
                    live.memory.retry_at = now_ts() + FACTS_FAIL_COOLDOWN;
                }
                return log::warn!("更新项目记忆失败 {reason}");
            }
        };
        return_if!(let Err(e) = state.profile(), log::warn!("项目记忆保存失败 {e}"));
        return_if!(let Err(e) = save_facts(&dir, &facts), log::warn!("项目记忆保存失败 {e}"));
        live.memory.failures = 0;
        live.facts = Some(facts);
        drop(core);
        emit(&state.app, "facts:updated", &json!({ "ok": true }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("kvba-test-{tag}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tmp_dir("roundtrip");
        let f = Facts { framework: "Nuxt3".into(), ..Default::default() };
        save_facts(&dir, &f).unwrap();
        let got = load_facts(&dir).unwrap();
        assert_eq!(got.framework, "Nuxt3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LLM 常少回字段或改用 snake_case;严格反序列化会让整份记忆静默丢失
    #[test]
    fn deserialize_tolerates_missing_and_snake_case_fields() {
        let f: Facts = serde_json::from_str(r#"{"framework":"Next.js","tech_stack":["TypeScript"]}"#).unwrap();
        assert_eq!(f.framework, "Next.js");
        assert_eq!(f.tech_stack, vec!["TypeScript"]);
        assert!(f.decisions.is_empty(), "缺字段应为空集合而非整体失败");
        assert!(f.dir_summary.is_empty());

        let g: Facts = serde_json::from_str(r#"{"framework":"Vue3","keyEntryPoints":["src/main.ts"],"awareness_facts":["a"]}"#).unwrap();
        assert_eq!(g.key_entry_points, vec!["src/main.ts"]);
        assert_eq!(g.awareness_facts, vec!["a"]);
    }

    /// 契约里的 5 个字段全给时必须一字不丢(别名不能破坏正路)
    #[test]
    fn deserialize_keeps_full_camel_case_payload() {
        let raw = r#"{"framework":"Tauri","techStack":["Rust","Vue"],"dirSummary":"src/ …","keyEntryPoints":["src/lib.rs"],"decisions":["用 axum 做本地摄入"],"awarenessFacts":["用户回答(知情度):Tauri"],"generatedAt":123}"#;
        let f: Facts = serde_json::from_str(raw).unwrap();
        assert_eq!(f.tech_stack, vec!["Rust", "Vue"]);
        assert_eq!(f.dir_summary, "src/ …");
        assert_eq!(f.generated_at, 123);
    }

    #[test]
    fn shrink_on_overflow_keeps_recent_awareness_and_limits_decisions() {
        let dir = tmp_dir("shrink");
        let f = Facts {
            decisions: (0..30).map(|i| format!("决策{i}:{}", "d".repeat(400))).collect(),
            awareness_facts: (0..30).map(|i| format!("用户事实{i}:{}", "a".repeat(400))).collect(),
            dir_summary: "s".repeat(70 * 1024), // 单字段即超限
            ..Default::default()
        };
        save_facts(&dir, &f).unwrap();

        let raw = std::fs::read_to_string(dir.join("facts.json")).unwrap();
        assert!(raw.len() <= FACTS_MAX_BYTES + 1024, "超限应被收缩到约 50KB 内");
        let got = load_facts(&dir).unwrap();
        // 用户回答的知情度事实必须保留(最多 20 条),决策收缩到 ≤4 条
        assert!(!got.awareness_facts.is_empty(), "知情度事实不得整体清空");
        assert!(got.awareness_facts.len() <= 20);
        assert!(got.awareness_facts.last().unwrap().contains("用户事实29"), "应保留最新的");
        assert!(got.decisions.len() <= 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merged_memory_keeps_local_feedback_given_while_waiting_and_rejects_invented_answers() {
        let mut core = Core::default();
        let card = |path: &str, answer: &str| Card {
            project_path: path.into(),
            answer: answer.into(),
            status: "answered".into(),
            kind: "awareness".into(),
            ..Default::default()
        };
        core.history.extend([card("a", "第一"), card("b", "外部"), card("a", "第一")]);
        let model = Facts { awareness_facts: vec!["臆测".into()], ..Default::default() };
        let key = project_key("a");
        let mut local = model.clone().with_answers(&core, &key);
        assert_eq!(local.awareness_facts, ["用户回答(知情度):第一"]);
        assert!(local.remember(&card("a", "第二")));
        core.project_live("a").facts = Some(local);
        assert_eq!(model.with_answers(&core, &key).awareness_facts, ["用户回答(知情度):第一", "用户回答(知情度):第二"]);
    }

    #[test]
    fn startup_recovers_only_committed_local_answers_without_rewriting_project_facts() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let key = project_key("app");
        let project = dir.join("projects").join(&key);
        fs::create_dir_all(&project).unwrap();
        let path = project.join("facts.json");
        let original = r#"{"framework":"手动修订","awareness_facts":["个人备注","用户回答(知情度):第一"],"custom":42}"#;
        fs::write(&path, original).unwrap();
        let row = |id: &str, project: &str, kind: &str, status: &str, answer: &str| Card {
            id: id.into(),
            project_path: project.into(),
            kind: kind.into(),
            status: status.into(),
            answer: answer.into(),
            created_at: now_ts(),
            ..Default::default()
        };
        let history = [
            row("1", "app", "awareness", "answered", "第一"),
            row("2", "other", "awareness", "answered", "其他项目"),
            row("3", "app", "awareness", "dismissed", "手动跳过"),
            row("4", "app", "tips", "answered", "其他卡片"),
            row("5", "app", "awareness", "answered", "尚未写入记忆"),
            row("6", "app", "awareness", "answered", "尚未写入记忆"),
        ];
        crate::state::write_json(dir.join("history.json"), &history).unwrap();
        for _ in 0..2 {
            let (mut core, _) = crate::state::load_persisted(dir).unwrap();
            let expected = ["个人备注", "用户回答(知情度):第一", "用户回答(知情度):尚未写入记忆"];
            assert_eq!(core.projects[&key].facts.as_ref().unwrap().awareness_facts, expected);
            restore_answers(&mut core);
            assert_eq!(Facts::default().with_answers(&core, &key).awareness_facts, expected);
            assert_eq!(core.projects[&key].facts.as_ref().unwrap().framework, "手动修订");
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            assert!(!core.projects.contains_key(&project_key("other")));
        }
    }

    #[test]
    fn unreadable_feedback_is_not_treated_as_a_first_run() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("facts.json");
        let original = br#"{"awarenessFacts":["kept"]"#;
        fs::write(&file, original).unwrap();
        assert!(stored(dir.path()).is_err());
        assert!(save_facts(dir.path(), &Facts::default()).is_err());
        assert_eq!(fs::read(&file).unwrap(), original);
    }

    #[test]
    fn oversized_model_field_cannot_replace_existing_feedback() {
        let dir = tempfile::tempdir().unwrap();
        let mut facts = Facts { awareness_facts: vec!["local".into()], ..Default::default() };
        save_facts(dir.path(), &facts).unwrap();
        facts.framework = "x".repeat(FACTS_MAX_BYTES);
        assert!(save_facts(dir.path(), &facts).is_err());
        let got = load_facts(dir.path()).unwrap();
        assert!(got.framework.is_empty());
        assert_eq!(got.awareness_facts, ["local"]);
    }

    #[test]
    fn scan_limits_multibyte_excerpts_and_skips_nested_repositories() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("app/.git")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("README.md"), "界".repeat(90_000)).unwrap();
        fs::write(root.join("app/private"), "private").unwrap();
        for i in 0..100 {
            fs::write(root.join(format!("src/{i:03}")), "x").unwrap();
        }
        let s = scan_project(root);
        assert_eq!(s.matches('界').count(), 1800);
        assert!(!s.contains("private") && !s.contains("node_modules"));
        assert!(s.contains("src/\n  000\n  001\n") && s.ends_with("…(截断)"));
        assert_eq!(s.split("[目录树(≤2层)]\n").nth(1).unwrap().lines().count(), 81);
    }
}
