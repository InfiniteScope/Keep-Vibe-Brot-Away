//! 提示词工厂:固定结构、预算裁剪,保证单次分析 ≤5k token;以及下一轮优化提示词生成。

use crate::prelude::*;

use super::AnalysisSnapshot;

/// system 角色职责 + 输出 JSON 契约(固定模板)
pub const SYSTEM: &str = "你是一个「项目伴读」助手,产品名 KVBA。你的任务:在用户等待 CodingAgent 编程的间隙, \
     基于给定材料,产出与当前项目上下文相关的一条「审查质疑/知识贴士/知情度问题」,帮助用户保持对项目的掌控感。\
     严格约束:非侵入、简短、具体、中文。\
     必须只返回一个 JSON 对象,字段:\
     {\"type\":\"review|tips|awareness\",\"severity\":\"info|P1|P0\",\"theme\":\"如 vue-lifecycle/api-error-handling/framework-unknown\",\
     \"text\":\"≤120字的问题或贴士正文\",\"options\":[\"满意\",\"不满意\",\"自定义…\"],\
     \"refFiles\":[\"相关文件\"],\"optimizedPrompt\":\"(仅在 review 且预期用户可能不满意时才给:一句可粘贴给 CodingAgent 的修复指令,格式:修复 <文件/函数>:<问题>。<要求>。)\"}。\
     不要输出 JSON 以外的任何文字。";

/// 单次分析用户提示(字段按 token 预算裁剪,绝不超 ≤5k)
pub fn build_analysis_user(snap: &AnalysisSnapshot) -> String {
    format!(
        "【门控上下文】{};\n\n【项目事实】\n{}\n\n【最近 3 个事件】\n{}\n\n【当前 diff 摘录】\n{}\n\n请给出唯一一条最佳卡片。",
        snap.gate_text, snap.facts_text, snap.dialog_text, snap.diff_text
    )
}

/// facts 初始生成提示(首版,一次 LLM 调用)
pub fn facts_v1_user(snapshot: &str) -> String {
    format!(
        "以下是新项目的本地扫描结果:\n```\n{snapshot}\n```\n\
         请提炼项目全局记忆,只返回 JSON:\
         {{\"framework\":\"框架名(未知写空字符串)\",\"techStack\":[\"技术选型\"],\
         \"dirSummary\":\"目录结构概要(≤80字)\",\"keyEntryPoints\":[\"关键入口文件/函数\"],\
         \"decisions\":[\"Agent 声明过的重要决策(如有)\"]}}。不要多余文字。"
    )
}

/// facts 增量合并提示(每消费 ≥20 次 或 会话结束时)
pub fn facts_merge_user(old_facts: &str, new_signals: &str) -> String {
    format!(
        "现有项目记忆:\n```\n{old_facts}\n```\n新信号(事件意图/用户回答):\n```\n{new_signals}\n```\n\
         增量合并记忆:只返回 JSON(结构同现记忆):\
         {{\"framework\":\"\",\"techStack\":[],\"dirSummary\":\"\",\"keyEntryPoints\":[],\
         \"decisions\":[],\"awarenessFacts\":[\"用户回答过的知情度事实,逐条记录\"]}}。\
         规则:内容有变化才更新,无变化原样返回;只更新确有把握的部分,不要臆造。"
    )
}

/// 下一轮优化提示词生成(≤800 token)
pub fn optimized_prompt_user(card_text: &str, ref_files: &str, diff: &str) -> String {
    format!(
        "用户对审查问题说「不满意」。基于以下卡片、引用文件与 diff,生成一段可直接粘贴给 CodingAgent 的「下一轮优化提示词」。\
         格式严格为:`修复 <引用文件/函数>:<描述问题>。<要求/约束>。` 一句话,中文,≤80字,不要多余文字。\n\
         卡片:{card_text}\n引用文件:{ref_files}\nDIFF:\n{diff}"
    )
}

/// 生成"下一轮优化提示词":写剪贴板 + 追加项目内 .kvba/next-prompt.md
/// 调用预算:独立小调用(输入裁到 ≤1200 token,输出不下发上限);无 LLM 时用模板兜底。
pub async fn generate_optimized(state: &Arc<AppState>, card: &Card) -> String {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let diff = snapshot_ref_diff(&state.core.lock(), card);
    let (user, system) =
        (optimized_prompt_user(&card.text, &card.ref_files.join(", "), &diff), "你是项目伴读助手。只输出一句可执行的修复指令。");
    let response = match super::reserve(state) {
        Ok(cfg) => super::complete(&cfg, system, &super::fit_tokens(&user, 1200), super::MAX_OUTPUT_TOKENS, 3).await,
        Err(e) => Err(e),
    };
    let prompt = repair(card, response.as_deref().unwrap_or_default());
    let _ = state.app.clipboard().write_text(prompt.clone());
    when!(!card.project_path.is_empty() =>
        crate::project::append_prompt(&card.project_path, &prompt).unwrap_or_else(|e| log::warn!("保存修复提示失败 {e}")));
    prompt
}

fn snapshot_ref_diff(core: &Core, card: &Card) -> String {
    return_if!(card.ref_event_id.trim().is_empty() || card.project_path.trim().is_empty(), String::new());
    let Some(live) = core.projects.get(&project_key(&card.project_path)) else { return String::new() };
    live.events.iter().filter(|e| e.id == card.ref_event_id).exactly_one().map(|e| e.excerpt.diff_head.clone()).unwrap_or_default()
}

fn repair(card: &Card, raw: &str) -> String {
    let clean = raw.replace("```", "");
    let clean = clean.trim().trim_matches('`').trim_start_matches("修复").trim();
    let result = if clean.is_empty() {
        let file = card.ref_files.first().map_or("相关文件", String::as_str);
        format!("修复 {file} 中的问题。先验证“{}”，再做最小修改并补充回归测试。", truncate_chars(&card.text, 58))
    } else {
        format!("修复 {clean}")
    };
    truncate_chars(&result.split_whitespace().join(" "), 120)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Excerpt, NormalizedEvent};

    #[test]
    fn prompt_uses_only_unambiguous_evidence_within_its_project() {
        let mut core = Core::default();
        let mut card = Card { project_path: "a".into(), ref_event_id: "1".into(), ..Default::default() };
        let event = |id: &str, value: &str| NormalizedEvent {
            id: id.into(),
            excerpt: Excerpt { diff_head: value.into(), ..Default::default() },
            ..Default::default()
        };
        core.project_live("b").events.push_back(event("1", "foreign"));
        assert!(snapshot_ref_diff(&core, &card).is_empty());
        core.project_live("a").events.extend([event("1", "own"), event("2", ""), event("3", ""), event("4", "")]);
        assert_eq!(snapshot_ref_diff(&core, &card), "own");
        core.project_live("a").events.push_back(event("1", "ambiguous"));
        assert!(snapshot_ref_diff(&core, &card).is_empty());
        core.project_live("a").events.push_back(event("", "unlinked"));
        card.ref_event_id.clear();
        assert!(snapshot_ref_diff(&core, &card).is_empty());
    }

    #[test]
    fn repair_is_one_line_and_fallback_uses_the_actual_card() {
        let c = Card { text: "空输入会崩溃".into(), ref_files: vec!["widget.vue".into()], ..Default::default() };
        assert_eq!(repair(&c, "```\n修复 输入\n校验\n```"), "修复 输入 校验");
        let fallback = repair(&c, "修复");
        assert!(fallback.contains("widget.vue") && fallback.contains("空输入会崩溃"));
        assert_eq!(repair(&c, &"界".repeat(128)).chars().count(), 120);
    }
}
