//! LLM 分析器:Provider 抽象(openai-compatible / google / anthropic,均 SSE 流式)
//! + 每日预算 + 单次 ≤5k token 预算裁剪 + 契约 JSON 解析与重试。

pub mod budget;
pub mod prompt;
pub mod providers;

use crate::prelude::*;

use futures_util::{TryFutureExt, TryStreamExt};

use crate::state::{DIALOG_MAX_CHARS, DIALOG_WINDOW};

// Missing model fields keep the offline defaults. Origin is decided locally.
records! { defaults #[serde(default)] AnalysisOut {
    #[serde(rename="type", alias="kind")] kind: String = "tips".into(),
    severity: String = "info".into(), theme: String, text: String,
    options: Vec<String> = crate::queue::pending_options(),
    #[serde(alias="ref_files")] ref_files: Vec<String>,
    #[serde(alias="optimized_prompt")] optimized_prompt: Option<String>,
    #[serde(alias="project_path")] project_path: Option<String>,
    #[serde(skip)] from_llm: bool,
} }

impl AnalysisOut {
    /// 无 LLM 环境下的确定性降级卡(仍可形成认知价值)
    pub fn fallback(pass: &GatePass, project_path: &str) -> Self {
        use crate::gate::Branch::*;
        let (theme, project_path) = (pass.theme_hint.clone(), Some(project_path.into()));
        let review = "本轮有多处值得复查。先看网络请求失败时如何处理，再核对关键逻辑的注释。";
        let (kind, severity, text) = match pass.branch {
            Review => ("review", if pass.p0 { "P0" } else { "P1" }, review),
            Knowledge if theme == "framework-unknown" => ("awareness", "info", "这个项目用到了哪些框架？写一个你知道的名称就可以。"),
            Knowledge => ("tips", "info", "趁 Agent 还在工作，试着回忆这个知识点在项目中的一个实际用法。"),
        };
        Self { project_path, theme, kind: kind.into(), severity: severity.into(), text: text.into(), ..Default::default() }
    }
}

queries! {
    units(c: char) -> usize = if c as u32 > 0x2e7f { 4 } else { 1 };
    pub estimate_tokens(s: &str) -> usize = s.chars().map(units).sum::<usize>() / 4 + 1;
}

pub fn fit_tokens(s: &str, max_tokens: usize) -> String {
    return_if!(estimate_tokens(s) <= max_tokens, s.to_owned());
    let suffix = "…(截断)";
    let suffix = if estimate_tokens(suffix) <= max_tokens { suffix } else { "" };
    let mut used = suffix.chars().map(units).sum::<usize>();
    let fits = |c: &char| {
        used += units(*c);
        used < max_tokens.saturating_mul(4)
    };
    let mut text: String = s.chars().take_while(fits).collect();
    text.push_str(suffix);
    text
}

pub(crate) type Config = (String, String, Option<String>, String);

fn config_checked(state: &Arc<AppState>) -> Result<Config, String> {
    let s = state.core.lock().settings.clone();
    reject_if!(s.model.trim().is_empty(), "未配置模型名，请在设置面板填写。".into());
    let key = crate::crypto::Keyring::new(state.profile()?).get(&s.provider).ok_or_else(|| format!("未配置 {} 的 API Key", s.provider))?;
    Ok((s.provider, s.model, s.base_url, key))
}

// No arbitrary output cap on contract responses. Anthropic's required maximum
// is supplied in the provider-specific request builder.
pub const MAX_OUTPUT_TOKENS: Option<u32> = None;

pub(crate) use budget::admit as reserve;

async fn complete(cfg: &Config, system: &str, user: &str, max_output_tokens: Option<u32>, attempts: u32) -> Result<String, String> {
    let (provider, model, base, key) = cfg;
    let req = providers::ChatRequest { system: system.into(), user: user.into(), max_output_tokens };
    let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
    let mut failure = String::new();
    for delay in [0, 800, 1600].into_iter().take(attempts as usize) {
        when!(delay != 0 => tokio::time::sleep(Duration::from_millis(delay)).await);
        let stream = providers::stream_chat(&client, provider, model, base.as_deref(), key, &req);
        failure = match stream.try_flatten_stream().try_collect::<String>().await {
            Ok(text) if !text.trim().is_empty() => return Ok(text),
            Ok(_) => "端点连通但未返回正文，请核对模型名。".into(),
            Err(e) => e.to_string(),
        };
    }
    Err(format!("LLM 调用失败，{failure}"))
}

// One budget reservation covers a single strict retry for malformed output.
// A transport error never enters the retry path intended for model formatting.
pub(crate) async fn contract<T: serde::de::DeserializeOwned>(
    cfg: Result<Config, String>, system: &str, user: &str, fallback: Option<T>,
) -> Result<T, String> {
    let cfg = cfg?;
    let request = |input| complete(&cfg, system, input, MAX_OUTPUT_TOKENS, 3);
    let text = request(user).await?;
    return_if!(let Ok(result) = decode(&text), Ok(result));
    let text = request(&format!("{user}\n\n只返回一个完整闭合的 JSON 对象，省略说明文字和 Markdown 代码块。")).await?;
    decode(&text).or_else(|e| {
        let reason = format!("两次均未拿到合法 JSON，{e}，{}", text_probe(&text));
        fallback.inspect(|_| log::warn!("本张退用模板文案，{reason}")).ok_or(reason)
    })
}

pub fn extract_json(text: &str) -> Option<&str> {
    Some(serde_json::Deserializer::from_str(&text[text.find('{')?..]).into_iter::<&serde_json::value::RawValue>().next()?.ok()?.get())
}

fn decode<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, FactsParseErr> {
    serde_json::from_str(extract_json(text).ok_or(FactsParseErr::Unclosed)?).map_err(|e| FactsParseErr::Shape(e.to_string()))
}

queries! { pub parse_contract(text: &str) -> Option<AnalysisOut> = decode(text).ok(); }

/// facts 解析失败的**形态**。两种故障的修法完全相反,压成一个 `None` 就只能靠猜:
/// `Unclosed` 查流式解析/模型未写完,`Shape` 改契约或放宽结构体。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FactsParseErr {
    /// 扫不到配对的 `}` —— 输出**不完整**。既然已不再下发 `max_tokens`,
    /// 这一态就只剩两种解释:流式解析丢了尾部数据,或模型自己没写完。
    #[error("扫不到闭合的 `}}`（流式解析丢失数据或模型输出未完）")]
    Unclosed,
    /// JSON 完整,但字段类型与契约不符(带 serde 原文)
    #[error("JSON 完整但契约不符，{0}")]
    Shape(String),
}

/// 从 LLM 文本解析 facts 结构(facts 初始生成/合并)
pub fn parse_contract_facts(text: &str) -> Result<crate::memory::Facts, FactsParseErr> {
    decode(text)
}

/// 记录截断位置，保留用于诊断的首尾片段。
pub fn text_probe(text: &str) -> String {
    let n = text.chars().count();
    return_if!(n <= 200, format!("长度 {n} 字,全文:{text}"));
    let (head, tail) = (truncate_chars(text, 120), &text[text.char_indices().nth_back(59).unwrap().0..]);
    format!("长度 {n} 字,首部:{head} …… 尾部:{tail}")
}

async fn analyze(state: &Arc<AppState>, cfg: Config, pass: &GatePass, project_path: &str) -> Result<AnalysisOut, String> {
    let snapshot = snapshot_for_analysis(&state.core.lock(), pass, project_path);
    let out = contract(Ok(cfg), prompt::SYSTEM, &prompt::build_analysis_user(&snapshot), Some(AnalysisOut::default())).await?;
    Ok(normalize_out(out, pass, &snapshot, true))
}

fn normalize_out(mut out: AnalysisOut, pass: &GatePass, snap: &AnalysisSnapshot, from_llm: bool) -> AnalysisOut {
    let defaults = AnalysisOut::fallback(pass, &snap.project_path);
    out.project_path = defaults.project_path;
    if !matches!(out.kind.as_str(), "review" | "tips" | "awareness") {
        log::warn!("未知卡片类型 {:?}，使用 {}", out.kind, defaults.kind);
        out.kind = defaults.kind;
    }
    if !matches!(out.severity.as_str(), "info" | "P1" | "P0") {
        log::warn!("未知严重级别 {:?}，使用 {}", out.severity, defaults.severity);
        out.severity = if pass.p0 { "P0".into() } else { defaults.severity };
    }
    out.theme = if out.theme.is_empty() { defaults.theme } else { out.theme };
    out.options = if out.options.is_empty() { defaults.options } else { out.options };
    out.ref_files = if out.ref_files.is_empty() { snap.ref_files.clone() } else { out.ref_files };
    let empty = out.text.trim().is_empty();
    out.from_llm = from_llm && !empty;
    out.text = truncate_chars(if empty { &defaults.text } else { &out.text }, 120);
    out
}

records! { runtime pub struct AnalysisSnapshot {
    pub project_path: String, pub facts_text: String, pub dialog_text: String,
    pub diff_text: String, pub gate_text: String, pub ref_files: Vec<String>,
} }

fn snapshot_for_analysis(core: &Core, pass: &GatePass, path: &str) -> AnalysisSnapshot {
    let live = if path.is_empty() { core.active() } else { core.projects.get(&project_key(path)) };
    let Some(live) = live else { return AnalysisSnapshot::default() };
    let latest = live.events.iter().rev();
    let diff = latest.clone().take(2).map(|e| format!("[{}:{}]\n{}", e.tool_name, e.event_type, e.excerpt.diff_head)).join("\n");
    let dialogue = |e| truncate_chars(&serde_json::to_string(e).unwrap_or_default(), DIALOG_MAX_CHARS);
    let dialog = latest.take(DIALOG_WINDOW).rev().map(dialogue).join("\n---\n");
    let gate = format!("分支 {:?}，信号分 {}，P0 {}，主题 {}", pass.branch, pass.score, pass.p0, pass.theme_hint);
    let ref_files = live.events.iter().flat_map(|e| &e.excerpt.files).take(5).cloned().collect();
    let project_path = live.events.front().map_or(path, |e| e.project_path.as_str()).into();
    let facts_text = live.facts.as_ref().map(|f| fit_tokens(&crate::memory::facts_prompt_text(f), 1200)).unwrap_or_default();
    let (dialog_text, diff_text, gate_text) = (fit_tokens(&dialog, 900), fit_tokens(&diff, 1100), fit_tokens(&gate, 300));
    AnalysisSnapshot { project_path, ref_files, facts_text, dialog_text, diff_text, gate_text }
}

#[tauri::command]
pub async fn llm_test_connection(state: App<'_>) -> Result<String, String> {
    let cfg = config_checked(&state)?;
    complete(&cfg, "你是回声机", "只回复两个字母 OK", Some(8), 1).await?;
    let (provider, model, base, _) = cfg;
    Ok(format!("连接成功，{provider} / {model}（{}）", base.as_deref().unwrap_or("官方端点")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_uses_only_the_last_three_events_of_the_requested_project() {
        use crate::{events::NormalizedEvent, gate::Branch, state::Core};
        let mut core = Core::default();
        for (project, ids) in [("A", vec!["secret", "one", "two", "three"]), ("B", vec!["other"])] {
            for id in ids {
                core.project_live(project).events.push_back(NormalizedEvent {
                    project_path: project.into(),
                    id: id.into(),
                    ..Default::default()
                });
            }
        }
        core.active_project = Some(crate::state::project_key("B"));
        let pass = GatePass { branch: Branch::Review, p0: false, theme_hint: String::new(), reason: String::new(), score: 0 };
        let result = snapshot_for_analysis(&core, &pass, "A");
        let ids: Vec<_> = result.dialog_text.split("\n---\n").map(|s| serde_json::from_str::<NormalizedEvent>(s).unwrap().id).collect();
        assert_eq!(ids, ["one", "two", "three"]);
        let active = snapshot_for_analysis(&core, &pass, "");
        assert_eq!(active.project_path, "B");
        assert!(active.dialog_text.contains("other"));
    }

    #[test]
    fn parse_contract_with_markdown_fence() {
        let text = "好的:\n```json\n{\"type\":\"tips\",\"severity\":\"info\",\"theme\":\"vue-lifecycle\",\"text\":\"贴士正文\"}\n```";
        let out = parse_contract(text).expect("代码块包裹的 JSON 应可解析");
        assert_eq!(out.theme, "vue-lifecycle");
    }

    /// 锁死「不下发输出上限」这个决定。
    /// 上一轮 facts=400 / 卡片=800 两个数字的漂移让我把相关性误判成因果、白烧三小时;
    /// 改成 None 之后,任何"顺手加个上限"的回归都会在这里被拦下。
    #[test]
    fn output_cap_is_left_to_the_provider_not_a_local_number() {
        assert!(MAX_OUTPUT_TOKENS.is_none(), "输出上限必须由 provider 决定;要改也请改 MAX_OUTPUT_TOKENS 这一处,不要回到各调用点各写一个数");
    }

    /// 截断与类型不符的修法完全相反(提 max_tokens vs 改契约),
    /// 压成同一个 None 就等于让排查者重新猜一遍 —— 这里把两态钉住
    #[test]
    fn facts_parse_error_distinguishes_truncation_from_shape() {
        let truncated = "{\"framework\":\"Tauri + Vue 3\",\"techStack\":[\"Vue 3\",\"TypeScript\",\"Vite\",\"Tauri 2\",\"Rust\",\"OpenAI/G";
        assert_eq!(parse_contract_facts(truncated).unwrap_err(), FactsParseErr::Unclosed);

        let bad_shape = "{\"framework\":\"Vue 3\",\"techStack\":\"Vue 3\"}";
        match parse_contract_facts(bad_shape).unwrap_err() {
            // 注意:serde 只给类型不符与列号,**不给字段名**。
            // 所以调用方必须把原文一并打进日志(text_probe),否则排查者只能对着列号数。
            FactsParseErr::Shape(m) => {
                assert!(m.contains("invalid type") && m.contains("expected a sequence"), "应带出 serde 的类型不符原文,实际:{m}")
            }
            other => panic!("数组字段收到字符串应判为 Shape,实际:{other:?}"),
        }

        let ok = "{\"framework\":\"Vue 3\",\"techStack\":[\"Vite\"],\"dir_summary\":\"两目录\"}";
        let facts = parse_contract_facts(ok).expect("缺字段 + snake_case 别名应宽容通过");
        assert_eq!(facts.dir_summary, "两目录");
    }

    /// 诊断串必须带尾部:截断的稿子只有尾部能看出停在数组中间
    #[test]
    fn text_probe_keeps_tail_for_spotting_truncation() {
        let long = format!("{}{}", "x".repeat(300), "[\"tail-marker\"");
        let probe = text_probe(&long);
        assert!(probe.contains("长度 314 字"), "{probe}");
        assert!(probe.contains("尾部:") && probe.contains("tail-marker"), "{probe}");
    }

    #[test]
    fn parse_contract_string_with_braces_and_escapes() {
        // 字符串值内含 } 与转义引号 \"(JSON 合法转义);后面还跟着残缺的干扰对象
        let text = r#"prefix {"type":"tips","severity":"info","theme":"","text":"a } b \"quoted\""} trailing {"type":"junk"}"#;
        let out = parse_contract(text).expect("应取首个平衡对象");
        assert_eq!(out.text, "a } b \"quoted\"");
        assert!(out.theme.is_empty());
    }

    #[test]
    fn parse_contract_rejects_unbalanced() {
        assert!(parse_contract("{\"text\":\"no close").is_none());
        assert!(parse_contract("no json at all").is_none());
    }

    #[test]
    fn estimate_and_fit_tokens() {
        let s = "中".repeat(100) + &"a".repeat(400); // ≈ 100 + 100 = 200 token
        assert!((190..=210).contains(&estimate_tokens(&s)));
        let fitted = fit_tokens(&s, 50);
        // 含"…(截断)"后缀,允许小幅超出但必须远小于原文
        assert!(estimate_tokens(&fitted) <= 60);
        assert!(estimate_tokens(&fitted) < estimate_tokens(&s));
    }

    #[test]
    fn fit_tokens_noop_when_within_budget() {
        assert_eq!(fit_tokens("短文本", 100), "短文本");
    }

    /// LLM 少给字段 / 改用 snake_case 时不得整份作废(否则只会静默退化成模板卡)
    #[test]
    fn parse_contract_tolerates_partial_and_snake_case_payload() {
        let out =
            parse_contract(r#"{"type":"review","text":"这条 diff 里 fetch 没有异常处理"}"#).expect("缺 severity/theme 应解析成功而非整份作废");
        assert_eq!(out.kind, "review");
        // 缺字段由手写 Default 兜底:severity 落到 "info",options 落到默认按钮
        assert_eq!(out.severity, "info");
        assert_eq!(out.options.len(), 3);

        let g = parse_contract(r#"{"kind":"tips","severity":"P1","theme":"rust-ownership","text":"正文","ref_files":["src/a.rs"]}"#)
            .expect("type 的别名 kind 与 ref_files 的 snake_case 都应被接受");
        assert_eq!(g.kind, "tips");
        assert_eq!(g.ref_files, vec!["src/a.rs"]);
    }

    /// 空正文会产出一张毫无价值的空白卡,必须回落到模板文案
    #[test]
    fn normalize_out_replaces_empty_text_with_template() {
        let pass =
            GatePass {
                branch: crate::gate::Branch::Review, score: 90, p0: false, theme_hint: "code-review".into(), reason: "审查分支".into()
            };
        let snap = AnalysisSnapshot {
            project_path: "C:/proj/foo".into(),
            facts_text: String::new(),
            dialog_text: String::new(),
            diff_text: String::new(),
            gate_text: String::new(),
            ref_files: vec![],
        };
        let out = normalize_out(
            AnalysisOut { kind: "review".into(), text: "   ".into(), ..Default::default() },
            &pass,
            &snap,
            // 契约解析成功,但正文是空的 → 实际文案来自模板,来源必须改判
            true,
        );
        assert!(!out.text.trim().is_empty(), "空正文应被模板文案替换");
        assert!(!out.from_llm, "正文被模板回填后不得再声称 LLM 出稿,否则绿灯又开始说谎");
        assert_eq!(out.theme, "code-review");
        assert_eq!(out.project_path.as_deref(), Some("C:/proj/foo"));
    }

    #[test]
    fn normalize_out_rejects_values_outside_frontend_union() {
        let pass =
            GatePass {
                branch: crate::gate::Branch::Review, score: 90, p0: false, theme_hint: "code-review".into(), reason: "审查分支".into()
            };
        let snap = AnalysisSnapshot {
            project_path: "C:/proj/foo".into(),
            facts_text: String::new(),
            dialog_text: String::new(),
            diff_text: String::new(),
            gate_text: String::new(),
            ref_files: vec![],
        };
        let out = normalize_out(
            AnalysisOut { kind: "warning".into(), severity: "critical".into(), text: "检查异常处理".into(), ..Default::default() },
            &pass,
            &snap,
            true,
        );
        assert_eq!(out.kind, "review");
        assert_eq!(out.severity, "P1");
        assert!(out.from_llm, "只修正枚举值不改变正文来源");
    }
}
