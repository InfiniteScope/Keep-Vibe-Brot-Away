//! Conservative, evidence-based local descriptions. A file extension or
//! a lockfile alone is never a decision or evidence that tests failed.
use super::*;

queries! { in Pair;
    pub(super) at(&self, line: Option<usize>, detail: impl Into<String>) -> Source =
        Source { path: self.path.clone(), line, detail: detail.into() };
    pub(super) source(&self, needle: &str, detail: impl Into<String>) -> Source =
        self.at(self.new.lines().position(|line| line.contains(needle)).map(|n| n + 1), detail);
    added(&self, needle: &str) -> bool = self.new.contains(needle) && !self.old.contains(needle);
}

// Validate the short strings that can leave the parser. The rest of the
// captured text stays local to its comparison.
queries! {
    safe_name(name: &str) -> bool = (1..=48).contains(&name.len()) && !name.starts_with(['/', '-'])
        && !name.contains("..") && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_./@".contains(c)) && !private(name);
    pub(super) label(text: &str) -> Option<&str> = Some(text.trim()).filter(|s| (2..=32).contains(&s.chars().count())
        && s.chars().all(|c| c.is_alphabetic() || " ·，、（）-…".contains(c)) && !private(s));
    pub(super) private(text: &str) -> bool = contains_any(&text.to_ascii_lowercase(),
        &["sk-", "ghp_", "github_pat_", "bearer", "token", "password", "secret", "api_key", "apikey", "private_key"])
        || text.split(|c: char| !c.is_ascii_alphanumeric()).any(|s| s.len() > 32);
}

// Match syntax and visible text together. HTML comments, script literals and
// reordered or repeated identifiers cannot by themselves establish a rename.
records! { runtime struct Controls { switches: BTreeSet<String>, buttons: BTreeMap<(&'static str, String), String>, reveal: Option<String> } }

fn controls(text: &str) -> Controls {
    let mut ui = Controls::default();
    // Vue templates are the rendered fragment, not inert HTML template elements.
    let dom = dom_query::Document::fragment(text.replace("<template", "<div").replace("</template", "</div"));
    for el in dom.select("label").iter().filter(|el| !el.select("input[type=checkbox]").is_empty()) {
        let (span, full) = (el.select_single("span").text(), el.text());
        ui.switches.extend(label(&span).or_else(|| label(&full)).map(str::to_owned));
    }
    let answers = || text.contains("explanation") && text.contains("source") && dom.text().contains("正确答案");
    for el in dom.select("button").iter() {
        let raw = el.text();
        let Some(name) = label(&raw) else { continue };
        when!(name.contains("看看答案") && el.attr("disabled").is_none() && answers() => ui.reveal = Some(name.to_owned()));
        let key = ["id", "@click", "onclick"].into_iter().find_map(|attr| {
            let id = el.attr(attr)?;
            let id = id.strip_prefix('{').and_then(|s| s.strip_suffix('}')).unwrap_or(&id);
            safe_name(id).then(|| (attr, id.to_owned()))
        });
        let Some(key) = key else { continue };
        ui.buttons.entry(key).and_modify(String::clear).or_insert_with(|| name.to_owned());
    }
    ui.buttons.retain(|_, v| !v.is_empty());
    ui
}

fn toggle(f: &Pair, name: &str, files: &[Pair]) -> Option<Item> {
    let (mut rust, folder) = (files.iter().filter(|s| s.path.ends_with(".rs")), "folder_name(&ctx.cwd)");
    let folder_source = |s: &&Pair| {
        let visible = "if batch.show_names && !linked { folder_name(&ctx.cwd) }";
        s.added(folder)
            && s.new.contains("batch.show_names && !linked")
            && s.new.lines().any(|l| l.trim().starts_with(".rsplit(['/',"))
            && s.new.lines().any(|l| l.trim() == folder || l.contains(visible))
    };
    let view = || files.iter().find(|v| ui(v) && v.added(".projectName") && v.new.contains("其他目录"));
    if name.contains("文件夹名")
        && let Some((view, source)) = view().zip(rust.clone().find(folder_source))
    {
        return Some(finding!(Kind::Display, "会话列表可以直接显示项目文件夹名",
            "同时跑两个项目时，可以看出哪一个还在工作。其他项目只显示状态，不会生成变更卡。",
            format!("在设置里切换「{name}」。另一个项目应在文件夹名和「其他目录」之间切换，当前项目不变。");
            f.source(name, "控制文件夹名显示的开关"), view.source(".projectName", "会话行优先显示文件夹名"),
            source.source(folder, "从工作目录提取最后一级名称")));
    }
    let guard = "if !linked && !batch.show_all {";
    let sessions = name.contains("其他目录") && name.contains("会话") && f.new.contains("stats.codexAllSessions");
    if sessions && let Some(scope) = rust.clone().find(|s| s.new.lines().any(|l| l.trim() == guard)) {
        return Some(finding!(Kind::Visibility, "不同目录的主会话可以一起看",
            "队列数字只表示待看卡片数。即使队列为零，也能看见每个项目正在进行还是已经结束。",
            format!("让两个项目各运行一个任务。勾选「{name}」后，两行应同时出现，未连接的项目只提供状态。");
            f.source(name, "跨目录状态开关"), scope.source(guard, "关闭开关后跳过其他目录的会话")));
    }
    let tab = "v-if=\"view.preferences.learning\"";
    let enabled = "item.correction_of.is_none() && (!item.learning || self.preferences.learning)";
    let preview = [tab, "v-model=\"prefs.learning\"", "preview.learning", "预览设置", "管理渠道", "取消"];
    let learning = name.contains("学习内容") && preview.iter().all(|s| f.new.contains(s));
    if learning && let Some(filter) = rust.find(|s| s.new.lines().any(|l| l.trim().starts_with(enabled))) {
        return Some(finding!(Kind::ReadingFilter, "项目简报把学习内容单独列出",
            "开启后，学习记录会放到「学习」页。已授权的阅读渠道也可能包含这些内容，保存前可以先预览。",
            format!("在「项目简报 → 管理渠道」切换「{name}」，点「预览设置」。应看到「学习内容已开启」或「已关闭」，点「取消」即可。");
            f.source(tab, "按偏好显示学习页"), f.source("preview.learning", "确认前预览学习内容的状态"),
            filter.source("!item.learning || self.preferences.learning", "按偏好筛选可读简报")));
    }
    let place = if contains_any(&f.path.to_ascii_lowercase(), &["settings", "preferences", "config"]) { "设置" } else { "界面" };
    let (title, source) = (format!("{place}里多了「{name}」开关"), f.source(name, "新增可勾选选项"));
    return_if!(let Some(subject) = name.strip_prefix("显示").filter(|s| !s.is_empty()),
        Some(finding!(Kind::Toggle, title, format!("你可以选择是否让「{subject}」出现在界面上。"),
            format!("打开「{name}」再关闭，对比前后界面。检查「{subject}」是否随之出现和消失。"); source)));
    name.contains("开机自启").then(|| {
        finding!(Kind::Toggle, title, "登录系统后，应用可以自动启动，省去手动打开的步骤。",
        "在系统的启动应用列表中核对该应用的启用状态，检查它与应用内的选项是否一致。"; source)
    })
}

queries! { ui(f: &Pair) -> bool = matches!(f.path.rsplit('.').next(), Some("vue" | "html" | "tsx" | "jsx" | "svelte")); }

fn interface_changes(f: &Pair, files: &[Pair], out: &mut Vec<Item>) {
    return_if!(!f.new.contains("<button") && !f.new.contains("<label"));
    let (old, new) = (controls(&f.old), controls(&f.new));
    out.extend(new.switches.difference(&old.switches).filter(|n| !f.old.contains(n.as_str())).filter_map(|n| toggle(f, n, files)));
    for (key, name) in new.buttons {
        let Some(old) = old.buttons.get(&key).filter(|s| **s != name) else { continue };
        out.push(finding!(Kind::Rename, format!("「{old}」按钮改叫「{name}」"),
            format!("原来找「{old}」的地方，现在要找「{name}」。旧教程和按按钮文字定位的测试可能对不上。"),
            format!("打开原来的页面，检查「{name}」出现在原位置。用测试数据确认点击后仍能完成原操作。");
            f.source(&name, "同一按钮标识对应的文字发生变化")));
    }
    if let Some(name) = new.reveal.filter(|name| !f.old.contains(name)) {
        out.push(finding!(Kind::Action, "练习可以直接看答案和解析", "遇到不会的题可以跳过选择，直接对照项目依据理解答案。",
            format!("打开练习，点击「{name}」。检查正确选项、解析和依据是否一起出现。");
            f.source(&name, "查看答案入口"), f.source("正确答案", "答案和解析区域")));
    }
}

fn dependency_version(value: &Value) -> Option<&str> {
    let s = value.as_str().or_else(|| value.get("version")?.as_str())?;
    return_if!(s.len() > 22, None);
    (s.chars().any(|c| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_digit() || " .^~<>-=*|".contains(c))).then_some(s)
}

type Rule = (&'static str, bool, &'static str);
queries! { pub(crate) publish_rule(path: &str) -> Option<Rule> = match path.rsplit('/').next()? {
    "package.json" => Some(("private", true, "npm 的 private = true")),
    "Cargo.toml" => Some(("publish", false, "Cargo 的 publish = false")),
    _ => None,
}; }

fn version_change<'a>(a: &'a Value, b: &'a Value) -> Option<(&'a str, &'a str)> {
    dependency_version(a).zip(dependency_version(b)).filter(|(v, w)| v != w)
}

fn manifest(file: &Pair, out: &mut Vec<Item>, (flag, blocked, rule): Rule) {
    return_if!(file.new.is_empty());
    let cargo = flag == "publish";
    let parse = |s: &str| match (s, cargo) {
        ("", _) => Some(Value::Null),
        (_, true) => toml::from_str(s).ok(),
        _ => serde_json::from_str(s).ok(),
    };
    let (Some(old), Some(new)) = (parse(&file.old), parse(&file.new)) else { return };
    let (before, after) = if cargo { (&old["package"], &new["package"]) } else { (&old, &new) };
    if before["name"] == after["name"] && after["name"].as_str().is_some_and(|n| !n.trim().is_empty()) {
        if before[flag] == blocked && after.get(flag).is_none_or(|v| v == !blocked) && (!cargo || after.get("version").is_some()) {
            let (title, impact, check) = Kind::Publish.guide();
            out.push(finding!(Kind::Publish, title, impact, check; file.at(None, rule)));
        }
        if let Some((v, w)) = version_change(before, after) {
            let name = file.path.rsplit('/').next().unwrap();
            out.push(finding!(Kind::Version, format!("{name} 的项目版本从 {v} 改为 {w}"),
                "依赖这份清单的构建可能使用新版本号。仅改清单无法确认安装包已经发布。",
                format!("核对其他清单、安装包和应用内显示的版本，看它们是否都为 {w}。"); file.source(w,"项目自身的版本字段")));
        }
    }
    let (manager, dev, check) = match cargo {
        true => ("Cargo", "dev-dependencies", "在清单所在目录运行 cargo check --locked。应能按现有锁文件完成检查，无需更新依赖版本。"),
        false => ("npm", "devDependencies", "在清单所在目录运行 npm ls --depth=0。核对这些包的版本，留意缺失或版本不匹配的提示。"),
    };
    for (key, class, added) in [
        ("dependencies", "直接依赖", "新环境构建项目时需要解析这些包，旧缓存可能没有对应版本。"),
        (dev, "开发依赖", "从干净环境运行测试时需要这些包。仅安装运行依赖的环境可能缺少它们。"),
    ] {
        let (a, b) = (&old[key], &new[key]);
        let keys = [a, b].into_iter().filter_map(Value::as_object).flat_map(|m| m.keys()).sorted_unstable().dedup();
        let mut groups: [Vec<String>; 3] = Default::default();
        for name in keys.filter(|n| safe_name(n)) {
            match (a.get(name), b.get(name)) {
                (Some(_), None) => groups[0].push(name.clone()),
                (None, Some(_)) => groups[2].push(name.clone()),
                (Some(x), Some(y)) => groups[1].extend(version_change(x, y).map(|(v, w)| format!("{name}（{v} → {w}）"))),
                (None, None) => {}
            }
        }
        let descriptions = [
            ("移除", "项目不再直接声明这些包。仍在使用它们的代码可能无法构建。"),
            ("更新", "重新安装时可能选用不同版本。锁文件决定实际安装的是哪一版。"),
            ("新增", added),
        ];
        for (list, (verb, impact)) in groups.into_iter().zip(descriptions).filter(|(list, _)| !list.is_empty()) {
            let count = list.len();
            let (names, more) = (list[..count.min(3)].join("、"), if count > 3 { " 等" } else { "" });
            let detail = truncate_chars(&list.join("、"), 180);
            out.push(finding!(Kind::Dependency,format!("{manager} {verb} {count} 项{class} · {names}{more}"),impact,check;
                file.source(key,format!("{class} · {detail}"))));
        }
    }
    when!(!cargo => super::scripts::summarize(file, &old, &new, out));
}

// Preserve each declaration's original trailing text for line lookup.
fn declarations<'a, T, C: FromIterator<T>>(text: &'a str, parse: impl Fn(&'a str) -> Option<T>) -> C {
    text.lines().map(str::trim_start).filter_map(parse).collect()
}

fn functions(text: &str) -> BTreeMap<&str, &str> {
    const PREFIX: [&str; 4] = ["pub fn ", "pub async fn ", "export function ", "export async function "];
    declarations(text, |line| {
        let (name, _) = PREFIX.iter().find_map(|p| line.strip_prefix(p))?.split_once(['(', '<'])?;
        (safe_name(name) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some((name, line))
    })
}

fn interface(file: &Pair, out: &mut Vec<Item>) {
    let (last, parent) = file.path.rsplit('/').next_tuple().unwrap_or((file.path.as_str(), file.path.as_str()));
    let module = if matches!(last, "mod.rs" | "index.ts" | "index.js") { parent } else { last };
    return_if!(!safe_name(module));
    let (old, new) = (functions(&file.old), functions(&file.new));
    let changes = guides! { rows
        (&old, &new, "不再声明") => "原文件中的公开声明已移除", "依赖旧名称的调用方可能需要同步修改，也可能只是函数移到了别处。", "搜索旧函数名，检查引用是否已经改到新位置，再构建项目。";
        (&new, &old, "多了公开函数") => "新增公开函数声明", "模块有了新的调用入口。仅从声明无法确认哪些地方已经接入。", "搜索新函数的调用点，确认至少有一个用例检查返回结果或错误分支。";
    };
    for ((a, b, verb), (detail, impact, check)) in changes {
        let names: Vec<_> = a.keys().copied().filter(|k| !b.contains_key(k)).take(2).collect();
        let Some(name) = names.first() else { continue };
        let source = new.get(name).map_or_else(|| file.at(None, detail), |s| file.source(s, detail));
        out.push(finding!(Kind::Interface, format!("{module} {verb} {}", names.join("、")), impact, check; source));
        break;
    }
}

// A declaration proves only that the test was written.
fn js_tests(text: &str) -> BTreeSet<&str> {
    declarations(text, |line| {
        let tail = line.strip_prefix("test(").or_else(|| line.strip_prefix("it("))?;
        let quote @ ('\'' | '"') = tail.chars().next()? else { return None };
        let (name, rest) = tail[1..].split_once(quote)?;
        (rest.trim_start().starts_with(',') && label(name).is_some()).then_some(name)
    })
}

pub(super) fn summarize(files: &[Pair]) -> Vec<Item> {
    let mut items = Vec::new();
    files.iter().filter(|f| ui(f)).for_each(|f| interface_changes(f, files, &mut items));
    for f in files {
        let path = &f.path;
        match publish_rule(path) {
            Some(rule) => manifest(f, &mut items, rule),
            _ if path.starts_with(".github/workflows/") => items.extend(super::actions::change(f)),
            _ if matches!(path.rsplit('.').next(), Some("rs" | "ts" | "js" | "cjs" | "mjs" | "tsx" | "jsx")) => {
                if path.ends_with(".rs") {
                    super::tokens::inspect(f, &mut items);
                } else if let Some(&first) = js_tests(&f.new).difference(&js_tests(&f.old)).next() {
                    let check = format!("在项目测试工具里按「{first}」筛选，确认能找到用例并查看它的断言结果。");
                    items.push(test_declaration(check, f.source(first, "测试声明，未采集运行结果")));
                }
                interface(f, &mut items);
            }
            _ => {}
        }
    }
    items
}

pub(super) fn test_declaration(check: String, source: Source) -> Item {
    finding!(Kind::Test,"发现可单独运行的新测试",
        "可以先检查这一个用例，缩小排查范围。仅凭测试声明无法确认应用行为是否改变。",check;source)
}
