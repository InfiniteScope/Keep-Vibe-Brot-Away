//! Extractive only. An output is a statement made in the guide, never a
//! successful execution. Missing or unsafe fields stay empty.
use super::*;

#[derive(Clone, Copy)]
enum Field {
    Input,
    Output,
    Boundary,
}

fn explicit(line: &str) -> Option<(Field, &str)> {
    let (label, raw) = line.split_once([':', '：'])?;
    let field = match label.trim_matches(['-', '*', ' ', '+']).to_ascii_lowercase().as_str() {
        "输入" | "输入项" | "input" | "inputs" => Field::Input,
        "输出" | "输出项" | "结果" | "预期结果" | "output" | "outputs" | "result" | "expected result" => Field::Output,
        "限制" | "边界" | "约束" | "能力边界" | "limitations" | "limits" | "constraints" | "boundary" => Field::Boundary,
        _ => return None,
    };
    Some((field, raw.trim_start_matches(['*', ' '])))
}

pub(super) fn is_field(line: &str) -> bool {
    explicit(line).is_some()
}

fn prospective(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "暂未",
            "尚未",
            "暂不",
            "计划中",
            "尚不",
            "暂时无法",
            "即将",
            "未实现",
            "未上线",
            "待实现",
            "not yet",
            "coming soon",
            "planned",
            "todo",
            "under consideration",
            "pending implementation",
            "implementation pending",
            "not been implemented",
            "not implemented",
            "not available yet",
            "future release",
            "deprecated",
            "示例",
            "例如",
            "样例",
            "for example",
        ],
    )
}

pub(super) fn unavailable(s: &str) -> bool {
    let first = sentences(s).next().unwrap_or_default().to_ascii_lowercase();
    prospective(&first) || contains_any(&first, &["不支持", "unsupported", "not supported"])
}

impl Field {
    fn slot(self, cap: &mut Capability) -> &mut String {
        match self {
            Self::Input => &mut cap.input,
            Self::Output => &mut cap.output,
            Self::Boundary => &mut cap.boundary,
        }
    }

    fn citation(self) -> &'static str {
        match self {
            Self::Input => "文档声明的输入",
            Self::Output => "文档声明的输出",
            Self::Boundary => "文档声明的限制",
        }
    }
}

/// Labelled fields can appear on consecutive lines or together on one line.
/// Keep the original line number and prefer the first explicit statement.
pub(super) fn stated(cap: &mut Capability, path: &str, n: usize, line: &str) -> bool {
    let mut found = false;
    for sentence in sentences(line) {
        let Some((field, raw)) = explicit(sentence) else { continue };
        if field.slot(cap).is_empty()
            && !prospective(&raw.to_ascii_lowercase())
            && let Some(value) = entries::prose(raw, 120)
        {
            *field.slot(cap) = value;
            cap.cite("document", path, Some(n), field.citation());
            found = true;
        }
    }
    found
}

/// When conflicting statements cannot be presented as a fact, quote each
/// result at its actual source line. Check the whole value before shortening.
pub(super) fn label_result(cap: &mut Capability) {
    let Some(mut text) = entries::prose(&cap.output, 180) else { return };
    let explicit = cap.evidence.iter().position(|e| e.kind == "document" && e.label == Field::Output.citation());
    let Some(at) = explicit.or_else(|| cap.evidence.iter().position(|e| e.kind == "document")) else { return };
    if text.chars().count() > 72 {
        text = format!("{}…", truncate_chars(&text, 71));
    }
    cap.evidence[at].label = text;
}

/// Split complete sentences without breaking decimal quantities and file names.
pub(super) fn sentences(mut rest: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .char_indices()
            .find_map(|(i, c)| {
                let next = i + c.len_utf8();
                (matches!(c, '。' | '！' | '；' | '!' | ';') || c == '.' && rest[next..].starts_with(char::is_whitespace)).then_some(next)
            })
            .unwrap_or(rest.len());
        let (sentence, tail) = rest.split_at(end);
        rest = tail;
        Some(sentence)
    })
}

/// Do not copy a link, command or credential into the inventory. Preserve
/// complete safe sentences before a trailing link, not fragments after it.
pub(super) fn safe_description(body: &str) -> Option<String> {
    let mut out = String::new();
    for sentence in sentences(body) {
        if prospective(&sentence.to_ascii_lowercase()) {
            break;
        }
        let Some(s) = entries::prose(sentence, 180) else { break };
        let space = out.ends_with(['.', '!', ';']);
        if out.chars().count() + usize::from(space) + s.chars().count() > 180 {
            break;
        }
        if space {
            out.push(' ')
        }
        out.push_str(&s);
    }
    entries::prose(&out, 180)
}

fn negative(s: &str) -> bool {
    contains_any(
        s,
        &[
            "不支持",
            "不能",
            "不会",
            "无法",
            "未能",
            "失败",
            "不要",
            "请勿",
            "不生成",
            "无效",
            "出错",
            "does not ",
            "cannot ",
            "fails",
            "failure",
            "do not ",
            "never ",
            "won't ",
            "doesn't ",
            "can't ",
            "will not ",
            "not supported",
        ],
    )
}

fn boundary(s: &str) -> bool {
    contains_any(
        s,
        &[
            "仅",
            "只",
            "最多",
            "至少",
            "无需",
            "必须",
            "需要",
            "不可",
            "上限",
            "下限",
            "不超过",
            "不改变",
            "only ",
            "must ",
            "requires ",
            "without ",
            "limited to ",
            "up to ",
            "at most ",
            "at least ",
        ],
    ) || s.starts_with("no ")
        || negative(s)
}

pub(super) fn recovery(lower: &str) -> bool {
    lower.starts_with("if ")
        || lower.starts_with(['若', '如'])
        || lower.starts_with("unless ")
        || (lower.contains(['，', ',']) && negative(lower.split(['，', ',']).next().unwrap_or_default()))
}

/// Keep the documented clause itself. This preserves units, conditions and
/// distinctions such as generating a preview instead of publishing a result.
pub(super) fn infer(cap: &mut Capability) {
    for sentence in sentences(&cap.purpose) {
        if explicit(sentence).is_some() {
            continue;
        }
        let lower = sentence.to_ascii_lowercase();
        if cap.boundary.is_empty() && boundary(&lower) {
            cap.boundary = sentence.to_owned();
        }
        // A failed precondition changes the meaning of the entire sentence.
        // Do not report the recovery path as the normal output.
        if recovery(&lower) {
            continue;
        }
        let sentence = sentence.strip_prefix("Otherwise ").unwrap_or(sentence);
        for clause in sentence.split(['，', ',']).flat_map(|s| s.split(" and ")).map(str::trim) {
            let s = clause.to_ascii_lowercase();
            if s.is_empty() || negative(&s) || s.ends_with(['后', '时', '前']) || contains_any(&s, &["还要求", "后可", "之后再"]) {
                continue;
            }
            let starts = |words: &[&str]| words.iter().any(|t| s.starts_with(t) && s.len() > t.len());
            let input = starts(&[
                "输入", "粘贴", "上传", "选择", "指定", "提供", "读取", "接收", "导入", "upload ", "select ", "choose ", "provide ", "enter ",
                "paste ", "import ", "accepts ", "read ", "reads ",
            ]);
            // Quoted menu options and controls are not necessarily user data.
            let option = ["选择", "select ", "choose "].iter().any(|v| s.starts_with(v)) && s.contains(['「', '『', '“', '"', '‘', '\'']);
            if input && !option && cap.input.is_empty() {
                cap.input = clause.to_owned();
            }
            if cap.output.is_empty()
                && (starts(&[
                    "输出",
                    "生成",
                    "返回",
                    "产生",
                    "写入",
                    "显示",
                    "得到",
                    "列出",
                    "保存为",
                    "导出为",
                    "导出 ",
                    "generate ",
                    "create ",
                    "write ",
                    "download ",
                    "save ",
                    "return ",
                    "display ",
                    "show ",
                ]) || contains_any(
                    &s,
                    &[
                        "会生成",
                        "会返回",
                        "将生成",
                        "将显示",
                        "可看到",
                        "可以看到",
                        "可查看",
                        "即可查看",
                        "可下载",
                        "会保留",
                        "标记为",
                        "可回看",
                        "generates ",
                        "writes ",
                        "returns ",
                        "creates ",
                        "produces ",
                        "displays ",
                        "downloads ",
                        "outputs ",
                        "you get ",
                        "you receive ",
                        "you can see ",
                        " to get ",
                        " to generate ",
                        " to create ",
                    ],
                ))
            {
                cap.output = clause.to_owned();
            }
        }
    }
}
