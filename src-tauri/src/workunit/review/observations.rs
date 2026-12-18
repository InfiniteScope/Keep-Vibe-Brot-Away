//! Conservative, evidence-based local descriptions. A file extension or
//! a lockfile alone is never a decision or evidence that tests failed.
use super::{files::Pair, Item, Kind, Source};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

impl Pair {
    pub(super) fn source(&self, needle: &str, detail: &str) -> Source {
        Source {
            path: self.path.clone(),
            line: self
                .new
                .lines()
                .position(|line| line.contains(needle))
                .map(|n| n + 1),
            detail: detail.to_owned(),
        }
    }

    fn added(&self, needle: &str) -> bool {
        self.new.contains(needle) && !self.old.contains(needle)
    }
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '@'))
        && !name.contains("..")
        && !name.starts_with(['/', '-'])
        && !private(name)
}

pub(super) fn private(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "sk-",
        "ghp_",
        "github_pat_",
        "bearer",
        "token",
        "password",
        "secret",
        "api_key",
        "apikey",
        "private_key",
    ]
    .iter()
    .any(|s| lower.contains(s))
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| s.len() > 32)
}

fn label(text: &str) -> Option<&str> {
    let s = text.trim();
    (s.chars().count() >= 2
        && s.chars().count() <= 32
        && s.chars().all(|c| {
            c.is_alphabetic() || matches!(c, ' ' | '·' | '，' | '、' | '（' | '）' | '-' | '…')
        })
        && !private(s))
    .then_some(s)
}

fn tag_bodies<'a>(text: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
    let (start, end) = match tag {
        "label" => ("<label", "</label>"),
        "span" => ("<span", "</span>"),
        "button" => ("<button", "</button>"),
        _ => unreachable!(),
    };
    text.split(start).skip(1).filter_map(move |tail| {
        if !tail.starts_with(['>', ' ', '\n', '\r', '\t']) {
            return None;
        }
        let (content, _) = tail.split_once(end)?;
        let (_, body) = content.split_once('>')?;
        (body.len() <= 1200).then_some(body)
    })
}

fn switches(text: &str) -> BTreeSet<&str> {
    tag_bodies(text, "label")
        .filter(|body| {
            body.contains("<input")
                && (body.contains("type=\"checkbox\"") || body.contains("type='checkbox'"))
        })
        .filter_map(|body| {
            tag_bodies(body, "span")
                .find_map(label)
                .or_else(|| label(body.split('<').next()?))
                .or_else(|| label(body.rsplit('>').next()?))
        })
        .collect()
}

fn ui(path: &str) -> bool {
    matches!(
        path.rsplit('.').next(),
        Some("vue" | "html" | "tsx" | "jsx" | "svelte")
    )
}

fn settings(file: &Pair) -> bool {
    let path = file.path.to_ascii_lowercase();
    path.contains("settings") || path.contains("preferences") || path.contains("config")
}

// Only compare plain button text when a unique, literal control identity
// survives the edit. Position alone would turn a reorder into a rename.
fn named_buttons(text: &str) -> BTreeMap<(&str, &str), &str> {
    let mut keys = BTreeMap::new();
    for tag in text.split("<button").skip(1) {
        let Some((attributes, rest)) = tag.split_once('>') else {
            continue;
        };
        let Some((body, _)) = rest.split_once("</button>") else {
            continue;
        };
        let Some(name) = label(body) else { continue };
        for attribute in ["id=", "@click=", "onclick=", "onClick="] {
            let Some(value) = attributes
                .split_whitespace()
                .find_map(|a| a.strip_prefix(attribute))
            else {
                continue;
            };
            let Some(value) = value
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .or_else(|| value.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
            else {
                continue;
            };
            if safe_name(value) {
                keys.entry((attribute, value))
                    .and_modify(|v| *v = "")
                    .or_insert(name);
                break;
            }
        }
    }
    keys.retain(|_, v| !v.is_empty());
    keys
}

fn controls(files: &[Pair], result: &mut Vec<Item>) {
    let views: Vec<_> = files.iter().filter(|f| ui(&f.path)).collect();
    for f in &views {
        let old = switches(&f.old);
        for &name in switches(&f.new).difference(&old) {
            if f.old.contains(name) {
                continue;
            }
            let place = if settings(f) { "设置" } else { "界面" };
            // Cross-check the switch with the rendered field and the producer.
            // The label by itself cannot establish which part of a path is shown.
            if name.contains("文件夹名") {
                if let (Some(view), Some(source)) = (
                    views
                        .iter()
                        .find(|v| v.added(".projectName") && v.new.contains("其他目录")),
                    files.iter().find(|s| {
                        s.path.ends_with(".rs")
                            && s.added("folder_name(&ctx.cwd)")
                            && s.new.lines().any(|l| l.trim() == "folder_name(&ctx.cwd)")
                            && s.new.lines().any(|l| l.trim().starts_with(".rsplit(['/',"))
                            && s.new.contains("batch.show_names && !linked")
                    }),
                ) {
                    result.push(Item {
                        kind: Kind::Display,
                        title: "会话列表可以直接显示项目文件夹名".into(),
                        impact: "同时跑两个项目时，可以看出哪一个还在工作。其他项目只显示状态，不会生成变更卡。".into(),
                        check: format!("在设置里切换「{name}」。另一个项目应在文件夹名和「其他目录」之间切换，当前项目不变。"),
                        sources: vec![
                            f.source(name, "控制文件夹名显示的开关"),
                            view.source(".projectName", "会话行优先显示文件夹名"),
                            source.source("folder_name(&ctx.cwd)", "从工作目录提取最后一级名称"),
                        ],
                    });
                    continue;
                }
            }
            if name.contains("其他目录")
                && name.contains("会话")
                && f.new.contains("stats.codexAllSessions")
            {
                if let Some(scope) = files.iter().find(|s| {
                    s.path.ends_with(".rs")
                        && s.new
                            .lines()
                            .any(|l| l.trim() == "if !linked && !batch.show_all {")
                }) {
                    result.push(Item {
                        kind: Kind::Visibility,
                        title: "不同目录的主会话可以一起看".into(),
                        impact: "队列的数字只表示待看卡片数。即使队列为零，也能看见每个项目正在进行还是已经结束。".into(),
                        check: format!("让两个项目各运行一个任务。勾选「{name}」后，两行应同时出现，未连接的项目只提供状态。"),
                        sources: vec![
                            f.source(name, "跨目录状态开关"),
                            scope.source("if !linked && !batch.show_all {", "关闭开关后跳过其他目录的会话"),
                        ],
                    });
                    continue;
                }
            }
            if name.contains("学习内容")
                && f.new.contains("v-model=\"prefs.learning\"")
                && f.new.contains("v-if=\"view.preferences.learning\"")
                && f.new.contains("preview.learning")
                && f.new.contains("预览设置")
                && f.new.contains("管理渠道")
                && f.new.contains("取消")
            {
                if let Some(filter) = files.iter().find(|s| s.path.ends_with(".rs")
                    && s.new.lines().any(|l| l.trim().starts_with("item.correction_of.is_none() && (!item.learning || self.preferences.learning)"))) {
                    result.push(Item {
                        kind: Kind::ReadingFilter,
                        title: "项目简报把学习内容单独列出".into(),
                        impact: "开启后，学习记录会放到「学习」页。已授权的阅读渠道也可能包含这些内容，保存前可以先预览。".into(),
                        check: format!("在「项目简报 → 管理渠道」切换「{name}」，点「预览设置」。应看到「学习内容已开启」或「已关闭」，点「取消」即可。"),
                        sources: vec![
                            f.source("v-if=\"view.preferences.learning\"", "按偏好显示学习页"),
                            f.source("preview.learning", "确认前预览学习内容的状态"),
                            filter.source("!item.learning || self.preferences.learning", "按偏好筛选可读简报"),
                        ],
                    });
                    continue;
                }
            }
            let (impact, check) =
                if let Some(subject) = name.strip_prefix("显示").filter(|s| !s.is_empty()) {
                    (
                        format!("你可以选择是否让「{subject}」出现在界面上。"),
                        format!(
                        "打开「{name}」再关闭，对比前后界面。检查「{subject}」是否随之出现和消失。"
                    ),
                    )
                } else if name.contains("开机自启") {
                    (
                    "登录系统后，应用可以自动启动，省去手动打开的步骤。".into(),
                    "在系统的启动应用列表中核对该应用的启用状态，检查它与应用内的选项是否一致。"
                        .into(),
                )
                } else {
                    // The existence of an arbitrary checkbox says nothing about
                    // its effect. Avoid asking the user to test the checkbox itself.
                    continue;
                };
            result.push(Item {
                kind: Kind::Toggle,
                title: format!("{place}里多了「{name}」开关"),
                impact,
                check,
                sources: vec![f.source(name, "新增可勾选选项")],
            });
        }
        let old_buttons = named_buttons(&f.old);
        for (key, name) in named_buttons(&f.new) {
            let Some(&old) = old_buttons.get(&key) else {
                continue;
            };
            if old == name {
                continue;
            }
            result.push(Item {
                kind: Kind::Rename,
                title: format!("「{old}」按钮改叫「{name}」"),
                impact: format!("原来找「{old}」的地方，现在要找「{name}」。旧教程和按按钮文字定位的测试可能对不上。"),
                check: format!("打开原来的页面，检查「{name}」出现在原位置。用测试数据确认点击后仍能完成原操作。"),
                sources: vec![f.source(name, "同一按钮标识对应的文字发生变化")],
            });
        }
        let buttons = |text: &str| {
            tag_bodies(text, "button")
                .filter_map(label)
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
        };
        let before = buttons(&f.old);
        let after = buttons(&f.new);
        for name in after.difference(&before) {
            if name.chars().count() < 3 || f.old.contains(name) {
                continue;
            }
            // Distinguish a visible answer reveal from submitting a response.
            if name.contains("看看答案")
                && f.new.contains("正确答案")
                && f.new.contains("explanation")
                && f.new.contains("source")
            {
                result.push(Item {
                    kind: Kind::Action,
                    title: "练习可以直接看答案和解析".into(),
                    impact: "遇到不会的题可以跳过选择，直接对照项目依据理解答案。".into(),
                    check: format!(
                        "打开练习，点击「{name}」。检查正确选项、解析和依据是否一起出现。"
                    ),
                    sources: vec![
                        f.source(name, "查看答案入口"),
                        f.source("正确答案", "答案和解析区域"),
                    ],
                });
            }
        }
    }
}

fn dependency_version(value: &Value) -> Option<&str> {
    let s = value.as_str().or_else(|| value.get("version")?.as_str())?;
    (!s.is_empty()
        && s.len() <= 22
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_digit() || " .^~<>-=*|".contains(c)))
    .then_some(s)
}

fn dependencies(file: &Pair, out: &mut Vec<Item>) {
    let cargo = file.path.ends_with("Cargo.toml");
    let parse = |s: &str| -> Option<Value> {
        if s.is_empty() {
            return Some(serde_json::json!({}));
        }
        if cargo {
            toml::from_str(s).ok()
        } else {
            serde_json::from_str(s).ok()
        }
    };
    let (Some(old), Some(new)) = (parse(&file.old), parse(&file.new)) else {
        return;
    };
    if file.new.is_empty() {
        return;
    }
    let before = if cargo { &old["package"] } else { &old };
    let after = if cargo { &new["package"] } else { &new };
    if let (Some(v), Some(w)) = (dependency_version(before), dependency_version(after)) {
        if v != w && before["name"] == after["name"] && after["name"].is_string() {
            let file_name = if cargo { "Cargo.toml" } else { "package.json" };
            out.push(Item {
                kind: Kind::Version,
                title: format!("{file_name} 的项目版本从 {v} 改为 {w}"),
                impact: "依赖这份清单的构建可能使用新版本号。仅改清单无法确认安装包已经发布。"
                    .into(),
                check: format!("核对其他清单、安装包和应用内显示的版本，看它们是否都为 {w}。"),
                sources: vec![file.source(w, "项目自身的版本字段")],
            });
        }
    }
    for key in [
        "dependencies",
        if cargo {
            "dev-dependencies"
        } else {
            "devDependencies"
        },
    ] {
        let before = old[key].as_object();
        let after = new[key].as_object();
        let names: BTreeSet<_> = before
            .into_iter()
            .chain(after)
            .flat_map(|m| m.keys())
            .collect();
        let mut additions = Vec::new();
        let mut removals = Vec::new();
        let mut updates = Vec::new();
        for name in names.into_iter().filter(|n| safe_name(n)) {
            let a = before.and_then(|m| m.get(name));
            let b = after.and_then(|m| m.get(name));
            match (a, b) {
                (None, Some(_)) => additions.push(name.clone()),
                (Some(_), None) => removals.push(name.clone()),
                (Some(a), Some(b)) => {
                    if let (Some(v), Some(w)) = (dependency_version(a), dependency_version(b)) {
                        if v != w {
                            updates.push(format!("{name}（{v} → {w}）"));
                        }
                    }
                }
                _ => {}
            }
        }
        let manager = if cargo { "Cargo" } else { "npm" };
        let class = if key == "dependencies" {
            "直接依赖"
        } else {
            "开发依赖"
        };
        let check = if cargo {
            "在清单所在目录运行 cargo check --locked。应能按现有锁文件完成检查，无需更新依赖版本。"
        } else {
            "在清单所在目录运行 npm ls --depth=0。核对这些包的版本，留意缺失或版本不匹配的提示。"
        };
        for (verb, list, impact) in [
            (
                "移除",
                removals,
                "项目不再直接声明这些包。仍在使用它们的代码可能无法构建。",
            ),
            (
                "更新",
                updates,
                "重新安装时可能选用不同版本。锁文件决定实际安装的是哪一版。",
            ),
            (
                "新增",
                additions,
                if key == "dependencies" {
                    "新环境构建项目时需要解析这些包，旧缓存可能没有对应版本。"
                } else {
                    "从干净环境运行测试时需要这些包。仅安装运行依赖的环境可能缺少它们。"
                },
            ),
        ] {
            if list.is_empty() {
                continue;
            }
            let names = list
                .iter()
                .take(3)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("、");
            let count = list.len();
            let more = if count > 3 { " 等" } else { "" };
            out.push(Item {
                kind: Kind::Dependency,
                title: format!("{manager} {verb} {count} 项{class} · {names}{more}"),
                impact: impact.into(),
                check: check.into(),
                sources: vec![file.source(
                    key,
                    &format!(
                        "{class} · {}",
                        list.join("、").chars().take(180).collect::<String>()
                    ),
                )],
            });
        }
    }
}

fn functions(text: &str) -> BTreeMap<&str, &str> {
    let mut names = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        for prefix in [
            "pub fn ",
            "pub async fn ",
            "export function ",
            "export async function ",
        ] {
            if let Some(tail) = trimmed.strip_prefix(prefix) {
                let Some((name, _)) = tail.split_once(['(', '<']) else {
                    continue;
                };
                if safe_name(name) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    names.insert(name, trimmed);
                }
            }
        }
    }
    names
}

fn interface(file: &Pair, out: &mut Vec<Item>) {
    let old = functions(&file.old);
    let new = functions(&file.new);
    let removed: Vec<_> = old
        .keys()
        .filter(|name| !new.contains_key(**name))
        .copied()
        .collect();
    let added: Vec<_> = new
        .keys()
        .filter(|name| !old.contains_key(**name))
        .copied()
        .collect();
    let mut parts = file.path.rsplit('/');
    let mut module = parts.next().unwrap_or("");
    if matches!(module, "mod.rs" | "index.ts" | "index.js") {
        module = parts.next().unwrap_or(module);
    }
    if !safe_name(module) {
        return;
    }
    let (names, verb, impact, check) = if !removed.is_empty() {
        (
            removed,
            "不再声明",
            "依赖旧名称的调用方可能需要同步修改，也可能只是函数移到了别处。",
            "搜索旧函数名，检查引用是否已经改到新位置，再构建项目。",
        )
    } else if !added.is_empty() {
        (
            added,
            "多了公开函数",
            "模块有了新的调用入口。仅从声明无法确认哪些地方已经接入。",
            "搜索新函数的调用点，确认至少有一个用例检查返回结果或错误分支。",
        )
    } else {
        return;
    };
    let label = names.iter().take(2).copied().collect::<Vec<_>>().join("、");
    let detail = if verb == "不再声明" {
        "原文件中的公开声明已移除"
    } else {
        "新增公开函数声明"
    };
    out.push(Item {
        kind: Kind::Interface,
        title: format!("{module} {verb} {label}"),
        impact: impact.into(),
        check: check.into(),
        sources: vec![if let Some(needle) = new.get(names[0]) {
            file.source(needle, detail)
        } else {
            Source {
                path: file.path.clone(),
                line: None,
                detail: detail.into(),
            }
        }],
    });
}

// A declaration is evidence that a scenario was written, never that it ran.
fn js_tests(text: &str) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    for line in text.lines().map(str::trim) {
        if let Some(tail) = line
            .strip_prefix("test(")
            .or_else(|| line.strip_prefix("it("))
        {
            let Some(quote @ ('\'' | '"')) = tail.chars().next() else {
                continue;
            };
            let Some((name, rest)) = tail[1..].split_once(quote) else {
                continue;
            };
            if rest.trim_start().starts_with(',') && label(name).is_some() {
                names.insert(name);
            }
        }
    }
    names
}

fn javascript(file: &Pair, out: &mut Vec<Item>) {
    let old = js_tests(&file.old);
    let new = js_tests(&file.new);
    let Some(&first) = new.difference(&old).next() else {
        return;
    };
    out.push(Item {
        kind: Kind::Test,
        title: "发现可单独运行的新测试".into(),
        impact: "可以先检查这一个用例，缩小排查范围。仅凭测试声明无法确认应用行为是否改变。".into(),
        check: format!("在项目测试工具里按「{first}」筛选，确认能找到用例并查看它的断言结果。"),
        sources: vec![file.source(first, "测试声明，未采集运行结果")],
    });
}

pub(super) fn summarize(files: &[Pair]) -> Vec<Item> {
    let mut items = Vec::new();
    controls(files, &mut items);
    for file in files {
        let path = file.path.as_str();
        match path.rsplit('/').next().unwrap_or("") {
            "Cargo.toml" => dependencies(file, &mut items),
            "package.json" => {
                dependencies(file, &mut items);
                super::scripts::summarize(file, &mut items);
            }
            _ if path.starts_with(".github/workflows/") => {
                let added = file
                    .new
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("- name: "))
                    .filter_map(label)
                    .find(|s| !file.old.contains(s));
                if let Some(step) = added {
                    items.push(Item {
                        kind: Kind::Automation,
                        title: format!("自动化流程多了「{step}」步骤"),
                        impact: "后续触发该工作流时，多了一项可以单独查看结果的步骤。".into(),
                        check: format!(
                            "打开一次匹配条件的 Actions 运行记录，查看「{step}」是否执行及其结果。"
                        ),
                        sources: vec![file.source(step, "工作流的步骤名称")],
                    });
                }
            }
            _ if matches!(
                path.rsplit('.').next(),
                Some("rs" | "ts" | "js" | "cjs" | "mjs" | "tsx" | "jsx")
            ) =>
            {
                if path.ends_with(".rs") {
                    super::behavior::timing(file, &mut items);
                    super::rust_tests::summarize(file, &mut items);
                } else {
                    javascript(file, &mut items);
                }
                interface(file, &mut items);
            }
            _ => {}
        }
    }
    items
}
