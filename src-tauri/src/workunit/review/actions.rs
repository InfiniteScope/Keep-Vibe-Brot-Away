//! Recognize changes to job steps, never script output or arbitrary labels.
//! The input is already size-limited. Aliases and external includes aren't needed.
use super::*;

guides!(verified_step, enum Step {
    Versions => "工作流新增版本一致性检查", "脚本会比较多处版本号，并在不一致时报告错误。", "查看下一次运行记录，核对各份清单和安装包的版本号。";
    Syntax => "工作流新增脚本语法检查", "Node 会单独检查脚本能否解析。语法检查无法发现运行时错误。", "查看检查结果，再用一份测试输入验证脚本能否正常运行。";
    Upload => "配置了产物上传", "上传成功后，可以在对应的运行记录中下载文件。", "查看产物列表，确认里面包含预期的文件。";
    Test => "工作流新增自动测试步骤", "下次运行时，可以从日志中确认哪些用例真正执行了。", "核对执行数、跳过数和失败项。";
    Types => "工作流新增类型检查", "这一步能提前发现参数和返回值类型不匹配的问题。", "查看工作流记录，确认类型检查已运行并查看结果。";
    Lint => "工作流新增代码规范检查", "不符合项目规则的代码可能触发警告或使检查失败。", "核对第一条未通过的规则，确认是否会阻止合并。";
    Build => "工作流新增构建步骤", "下次运行可以检验项目在自动化环境里能否完成构建。", "查看构建日志和输出文件，确认使用了预期的构建配置。";
});

pub(super) fn focus(title: &str) -> Option<Focus> {
    let step = Step::from_title(title)?;
    let (rank, question, risk, check) = match step {
        Step::Versions => (
            10,
            "两份清单版本一致，安装包里还会是旧版本吗？",
            "清单一致也可能打包到旧产物。",
            "在空输出目录构建，核对清单、安装包元数据和应用内版本，三处应一致。",
        ),
        Step::Syntax => (
            13,
            "语法检查能通过，脚本在空环境还能启动吗？",
            "解析源码时不会加载运行时依赖。",
            "在干净环境用无副作用样例走到第一个实际步骤，确认不会因缺少模块或路径而退出。",
        ),
        Step::Upload => (
            6,
            "这次上传的会不会是上次构建的文件？",
            "上传步骤可能匹配到残留文件，或在没有文件时只给警告。",
            "在隔离目录只预览匹配清单。构建前应为空，构建后应只包含本次产物，并与本地构建的校验值一致。",
        ),
        Step::Test => (
            8,
            "流水线全绿，实际跑了几个用例？",
            "过滤条件写错时，有些测试工具在零匹配时仍返回成功。",
            "看总数和跳过数。让一条应匹配的样例故意失败，确认流水线被它拦住。",
        ),
        Step::Types | Step::Lint => (
            9,
            "这一步报错后，流水线还能继续发布吗？",
            "自动检查可以被跳过，失败也可能被忽略。",
            "在关闭发布的测试分支引入一个确定会报错的样例，确认检查执行、任务失败且后续发布步骤被跳过。",
        ),
        Step::Build => (
            10,
            "构建成功的文件，下一步真的找得到吗？",
            "本地有缓存，可能掩盖构建输出目录和后续读取目录不一致。",
            "核对干净环境的构建产物和后续步骤读取的路径，逐项比较文件名和大小。",
        ),
    };
    Some(Focus::new(rank, question, format!("{}。", step.guide().0), risk, check))
}

fn operation(run: &str) -> Option<Step> {
    let cmd = run.trim();
    let first = cmd.lines().next()?.split_ascii_whitespace().collect_tuple();
    return_if!(
        matches!(first, Some(("node", "--check", path)) if matches!(path.rsplit_once('.'),Some((_, "js"|"mjs"|"cjs")))),
        Some(Step::Syntax)
    );
    // A comparison and a failure branch must refer to two separate version reads.
    let vars = cmd.lines().filter_map(|l| l.trim().split_once('=')).filter(|(_, v)| v.contains("require(") && v.contains(".version"));
    let name = |(k, _): (&str, &str)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if let Some((a, b)) = vars.filter(|pair| name(*pair)).map(|p| p.0).unique().next_tuple() {
        let compares = |l: &str| l.starts_with("if ") && l.contains("!=") && [a, b].iter().all(|k| l.contains(&format!("${k}")));
        return_if!(cmd.lines().map(str::trim).skip_while(|l| !compares(l)).any(|l| l == "exit 1"), Some(Step::Versions));
    }
    let cmd = cmd.strip_prefix("npx ").filter(|v| v.starts_with("tsc ")).unwrap_or(cmd);
    match crate::workunit::standalone(cmd)? {
        Check::Test => Some(Step::Test),
        Check::Build if !cmd.starts_with("cargo check") => Some(Step::Build),
        Check::Types => Some(Step::Types),
        Check::Lint => Some(Step::Lint),
        _ => None,
    }
}

fn steps(raw: &str) -> Option<Vec<(Option<Step>, String)>> {
    return_if!(raw.trim().is_empty(), Some(vec![]));
    let opts = serde_saphyr::options! {
        budget: serde_saphyr::budget! { max_depth: 32, max_events: 24_000, max_documents: 1, max_aliases: 0 }
    };
    let doc: Value = serde_saphyr::from_str_with_options(raw, opts).ok()?;
    doc.get("on").filter(|on| !on.is_null())?;
    let enabled = |v: &Value| v["if"] != false && !matches!(v["if"].as_str(), Some("false" | "${{ false }}" | "${{false}}"));
    let jobs = doc["jobs"].as_object()?.values().filter(|j| enabled(j));
    let mut found = vec![];
    for s in jobs.filter_map(|j| j["steps"].as_array()).flatten().filter(|s| enabled(s)) {
        let kind = match (s["run"].as_str(), s["uses"].as_str()) {
            (Some(run), None) if !run.trim().is_empty() => operation(run),
            (None, Some(action)) if action.starts_with("actions/upload-artifact@") && s["with"]["path"].is_string() => Some(Step::Upload),
            (None, Some(_)) => None,
            _ => continue,
        };
        found.push((kind, s["name"].as_str().and_then(super::observations::label).unwrap_or_default().into()));
    }
    Some(found)
}

pub(super) fn change(f: &Pair) -> Option<Item> {
    let (old, new) = (steps(&f.old)?, steps(&f.new)?);
    let additions = new.iter().filter_map(|(kind, name)| Some(((*kind)?, name)));
    if let Some((step, name)) = additions.filter(|(k, _)| !old.iter().any(|(o, _)| *o == Some(*k))).min_by_key(|x| x.0) {
        let (title, impact, check) = step.guide();
        let source = if name.is_empty() { f.at(None, "工作流的步骤定义") } else { f.source(name, "工作流的步骤定义") };
        return Some(finding!(Kind::Automation, title, impact, check; source));
    }
    let (_, step) = new.iter().find(|(_, n)| !n.is_empty() && !f.old.contains(n))?;
    Some(finding!(Kind::Automation,format!("工作流里出现了「{step}」步骤名"), "可能新增了步骤，也可能调整了名称。",
        format!("打开一次匹配条件的 Actions 运行记录，查看「{step}」是否执行及其结果。"); f.source(step,"工作流的步骤名称")))
}
