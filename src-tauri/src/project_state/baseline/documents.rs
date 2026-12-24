//! Decide whether a passage describes today's product before extracting facts.
//! Status notices are often in front matter or block quotes which prose_lines
//! deliberately hides. These notices may veto a source, never supply its claims.
use super::*;

const SUPERSEDED: &[&str] = &[
    "historical",
    "archived",
    "deprecated",
    "superseded",
    "obsolete",
    "outdated",
    "retired",
    "withdrawn",
    "rejected",
    "declined",
    "not approved",
    "not accepted",
    "not adopted",
    "已否决",
    "已撤回",
    "未通过",
    "未批准",
    "未接受",
    "draft",
    "proposed",
    "planned",
    "no longer maintained",
    "not current",
    "非当前",
    "不再维护",
    "停止维护",
    "已废弃",
    "已弃用",
    "已过时",
    "已归档",
    "历史版本",
    "历史资料",
    "草案",
    "草稿",
];

pub(super) fn superseded(s: &str) -> bool {
    contains_any(s, SUPERSEDED)
}

pub(super) fn current_path(lower: &str) -> bool {
    !lower.trim_end_matches(".md").split(['/', '.']).any(|segment| {
        matches!(
            segment,
            "old"
                | "history"
                | "legacy"
                | "archives"
                | "archive"
                | "drafts"
                | "proposals"
                | "proposal"
                | "rfcs"
                | "rfc"
                | "roadmap"
                | "plans"
                | "changelog"
                | "troubleshooting"
                | "faq"
                | "归档"
                | "历史"
                | "提案"
                | "计划"
                | "故障排查"
        ) || SUPERSEDED.contains(&segment)
    })
}

pub(super) fn document(path: &str) -> bool {
    let name = path.to_ascii_lowercase();
    name.ends_with(".md") || matches!(name.as_str(), "readme.rst" | "readme")
}

pub(super) fn item(raw: &str) -> Option<&str> {
    let marker = raw.split_once(char::is_whitespace)?.0;
    if matches!(marker, "-" | "*" | "+")
        || marker.strip_suffix(['.', ')']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        Some(raw[marker.len()..].trim_start())
    } else {
        None
    }
}

/// Conditional lead-ins and time filters can be parts of a paragraph but
/// do not identify user operations by themselves.
pub(super) fn conditional(title: &str, tail: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    let first = lower.split_whitespace().next().unwrap_or_default();
    matches!(first, "if" | "when" | "why" | "unless" | "while" | "before" | "after")
        || lower.ends_with(['?', '？'])
        || lower.ends_with('时') && contains_any(&lower, &["未", "不", "失败", "无", "当", "没有", "异常", "出错"])
        || lower.starts_with("如果")
        || lower.starts_with("如何排查")
        || lower.chars().any(|c| c.is_ascii_digit()) && (lower.ends_with(['天', '日', '周', '年', '月']) || lower.ends_with("days"))
        || tail.trim_start().starts_with(['，', ',', '时', '后', '前'])
}

fn status_marker(title: &str) -> bool {
    // A bare word in a product name ("Drafting Tools", "Historical Weather")
    // is not a declaration that its documentation is obsolete.
    SUPERSEDED.contains(&title)
        || title.split(['[', '(', '（', '【', '|', '｜', ':', '：']).skip(1).any(|part| {
            let status = part.split([']', ')', '）', '】']).next().unwrap_or_default().trim();
            SUPERSEDED.contains(&status)
        })
        || contains_any(
            title,
            &[
                "已停止维护",
                "已废弃",
                "已弃用",
                "不再维护",
                "仅供历史",
                "仅供追溯",
                "不代表当前",
                "for historical reference",
                "no longer maintained",
            ],
        )
}

pub(super) fn current(path: &str, text: &str) -> bool {
    if !document(path) || !current_path(&path.to_ascii_lowercase()) {
        return false;
    }
    for raw in text.lines().take(32) {
        let line = raw.trim_start_matches(['\u{feff}', ' ', '>', '*', '-']).trim().to_ascii_lowercase().replace("**", "");
        if line.starts_with("## ") || line.starts_with("\x60\x60\x60") || line.starts_with("~~~") {
            break;
        }
        let header = line.trim_start_matches("# ").trim();
        if let Some((key, value)) = header.split_once([':', '：', '=']) {
            let value = value.trim_matches([' ', '"', '\'']);
            match key.trim() {
                "status" | "state" | "document status" | "状态" | "文档状态" => {
                    let state = value.split(['|', '｜', '（', '(']).next().unwrap_or_default().trim();
                    if superseded(state) || matches!(state, "archive" | "legacy" | "proposal" | "历史" | "过时" | "废弃" | "归档" | "计划中")
                    {
                        return false;
                    }
                }
                "draft" | "archived" | "deprecated" if matches!(value, "true" | "yes" | "1") => return false,
                _ => {}
            }
        }
        // Quoted examples and individual retired features are local context.
        // Only a document-level warning can invalidate the rest of the page.
        let warning = raw.trim().starts_with('>')
            && (contains_any(header, &["document", "guide", "manual", "reference only", "文档", "说明", "供参考", "已失效"])
                || SUPERSEDED.contains(&header.split([':', '：', '.', '。', ',', '，']).next().unwrap_or_default().trim()));
        let notice = warning
            || header.starts_with("本文")
            || header.starts_with("this document")
            || header.starts_with("this guide")
            || header.starts_with("this is a ");
        if status_marker(header)
            || notice && (contains_any(header, SUPERSEDED) || contains_any(header, &["历史追溯", "已失效", "供参考", "reference only"]))
        {
            return false;
        }
    }
    true
}

fn unrelated(h: &str) -> bool {
    // Match heading roles, not arbitrary substrings in product names.
    matches!(h, "历史" | "计划" | "开发" | "安装" | "隐私" | "示例" | "例子" | "草案" | "架构" | "history" | "plans" | "support")
        || h.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| {
            matches!(
                word,
                "roadmap"
                    | "example"
                    | "examples"
                    | "install"
                    | "installation"
                    | "todo"
                    | "changelog"
                    | "development"
                    | "developer"
                    | "troubleshooting"
                    | "faq"
                    | "privacy"
                    | "proposal"
                    | "planned"
                    | "future"
                    | "migration"
                    | "deprecated"
                    | "archived"
                    | "contributing"
                    | "engineering"
                    | "unsupported"
                    | "legacy"
                    | "obsolete"
            )
        })
        || contains_any(
            h,
            &[
                "开发指南",
                "工程指南",
                "贡献指南",
                "后续计划",
                "未来计划",
                "开发计划",
                "计划中",
                "示例",
                "路线图",
                "环境搭建",
                "安装步骤",
                "运行环境",
                "排查",
                "故障",
                "常见问题",
                "疑难",
                "注意事项",
                "变更日志",
                "历史版本",
                "历史记录",
                "隐私",
                "非目标",
                "未实现",
                "未上线",
                "不支持",
                "提案",
                "迁移",
                "归档记录",
                "文档导航",
                "过时文档",
                "known issues",
                "release notes",
                "not supported",
                "past features",
                "previous versions",
            ],
        )
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Section {
    #[default]
    General,
    Actions,
    Ignore,
}

/// Examine all heading ancestors. An inner "Usage" heading in an example or
/// proposal must not promote a hypothetical action to a current workflow.
pub(super) fn sections(text: &str) -> impl Iterator<Item = (usize, Section, &str)> {
    let mut stack = [Section::General; 7];
    let mut scope = Section::General;
    prose_lines(text).take(240).filter_map(move |(n, raw)| {
        if raw.len() > 1024 {
            return None;
        }
        let title = raw.trim_start_matches('#');
        let depth = raw.len() - title.len();
        if (1..=6).contains(&depth) && title.starts_with(' ') {
            let heading = title.trim().to_ascii_lowercase();
            let parent = stack[depth - 1];
            scope = if parent == Section::Ignore
                || status_marker(&heading)
                || unrelated(&heading)
                || depth > 1 && matches!(heading.as_str(), "archive" | "归档")
            {
                Section::Ignore
            } else if contains_any(
                &heading,
                &[
                    "功能",
                    "特性",
                    "操作",
                    "用法",
                    "使用",
                    "入门",
                    "开始",
                    "指南",
                    "流程",
                    "已实现",
                    "features",
                    "usage",
                    "workflows",
                    "capabilities",
                    "getting started",
                    "quick start",
                    "quickstart",
                    "how to",
                    "user guide",
                ],
            ) {
                Section::Actions
            } else {
                parent
            };
            stack[depth..].fill(scope);
        }
        Some((n, scope, raw))
    })
}
