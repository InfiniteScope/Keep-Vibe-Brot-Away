//! Describe supported entry points from declarations. Only a short plain
//! description and explicit I/O or constraints may come from documentation.
use super::*;

pub(super) fn prose(raw: &str, max: usize) -> Option<String> {
    let s = raw.trim().trim_start_matches('\u{feff}').replace("**", "");
    let lower = s.to_ascii_lowercase();
    if s.is_empty()
        || s.chars().count() > max
        || s.contains(['\n', '\r', '\t', '/', '\\', '[', ']', '<', '>', '{', '}', '=', '@', '|', '~', '$', '\x60'])
        || s.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        || contains_any(
            &lower,
            &[
                "secret",
                "bearer",
                "sk-",
                "ghp_",
                "token",
                "api key",
                "api_key",
                "api-key",
                "apikey",
                "authorization:",
                "private key",
                "access_key",
                "access-key",
                "password",
                "github_pat_",
                "令牌",
                "密码",
                "密钥",
                "口令",
                "私钥",
                " --",
                "&&",
            ],
        )
        || ["npm ", "pnpm ", "yarn ", "npx ", "cargo ", "pip ", "python ", "python3 ", "curl ", "bash ", "node ", "uv ", "git ", "echo "]
            .iter()
            .any(|prefix| s.starts_with(prefix))
        || s.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.len() > 32 || w.bytes().filter(u8::is_ascii_digit).count() > 8)
        || !s.chars().any(char::is_alphabetic)
    {
        return None;
    }
    Some(s)
}

// A later sentence can contain links or inline code. Use only a complete,
// independently safe introduction, never try to clean a command into prose.
pub(super) fn description(s: &str) -> Option<String> {
    prose(s, 180).or_else(|| {
        let (i, sep) = ["。", ". ", "！", "! "].iter().filter_map(|sep| s.find(sep).map(|i| (i, sep))).min()?;
        let first = &s[..i + sep.len()];
        if first.chars().count() < 8 {
            return None;
        }
        prose(first, 180)
    })
}

fn stated_field(cap: &mut Capability, path: &str, n: usize, line: &str) -> bool {
    let Some((label, raw)) = line.split_once([':', '：']) else { return false };
    let key = label.trim_start_matches(['-', '*', ' ']).trim_end_matches(['*', ' ']).to_ascii_lowercase();
    let (field, citation) = match key.as_str() {
        "输入" | "input" | "inputs" => (&mut cap.input, "项目声明的输入"),
        "输出" | "output" | "outputs" => (&mut cap.output, "项目声明的输出"),
        "限制" | "能力边界" | "limitations" | "limits" | "constraints" => (&mut cap.boundary, "文档声明的限制"),
        _ => return false,
    };
    if !cap.evidence.iter().any(|c| c.label == citation)
        && let Some(value) = prose(raw, 90)
    {
        *field = value;
        cap.cite("document", path, Some(n), citation);
        return true;
    }
    false
}

fn overview(inventory: &mut Inventory, files: &[Source]) {
    let mut cap = Capability {
        id: "overview".into(),
        name: "项目用途".into(),
        input: "具体输入见各项能力。".into(),
        output: "具体输出见各项能力。".into(),
        boundary: "这里只记录项目自己给出的说明，运行效果需要另行验证。".into(),
        next: "选一个真实输入，对比预期和实际输出。".into(),
        ..Default::default()
    };
    let mut has_fields = false;
    let readme = files.iter().find(|f| matches!(f.path.to_ascii_lowercase().as_str(), "readme.md" | "readme.rst" | "readme"));
    if let Some(f) = readme {
        let mut heading = false;
        for (n, s) in prose_lines(&f.text).take_while(|(n, _)| *n <= 64) {
            if let Some(title) = s.strip_prefix("# ") {
                if heading {
                    break;
                }
                heading = true;
                if let Some(title) = prose(title, 64) {
                    inventory.name = title;
                    cap.cite("document", &f.path, Some(n), "项目标题");
                }
                continue;
            }
            if s.starts_with('#') {
                break;
            }
            if s.contains([':', '：']) {
                has_fields |= stated_field(&mut cap, &f.path, n, s);
                continue;
            }
            if inventory.purpose.is_empty()
                && s.chars().next().is_some_and(char::is_alphabetic)
                && let Some(description) = description(s)
            {
                inventory.purpose = description;
                cap.cite("document", &f.path, Some(n), "项目自述");
            }
        }
    }
    for f in files.iter().filter(|f| !f.path.contains('/')) {
        let Some(manifest) = manifest(f) else { continue };
        let package = match f.name() {
            "Cargo.toml" => &manifest["package"],
            "pyproject.toml" => &manifest["project"],
            _ => &manifest,
        };
        if inventory.name.is_empty()
            && let Some(name) = package["name"].as_str().and_then(|s| prose(s, 64))
        {
            inventory.name = name;
            cap.cite("manifest", &f.path, None, "软件包名称");
        }
        if inventory.purpose.is_empty()
            && let Some(text) = package["description"].as_str().and_then(description)
        {
            inventory.purpose = text;
            cap.cite("manifest", &f.path, None, "软件包说明");
        }
    }
    if inventory.name.is_empty() {
        inventory.name = "本地项目".into();
    }
    if !inventory.purpose.is_empty() || has_fields {
        cap.purpose = if inventory.purpose.is_empty() {
            "文档列出了部分输入、输出或限制，实际效果待验证。".into()
        } else {
            inventory.purpose.clone()
        };
        inventory.include(cap);
    }
}

fn manifest(file: &Source) -> Option<Value> {
    match file.name() {
        "package.json" => serde_json::from_str(&file.text).ok(),
        "Cargo.toml" | "pyproject.toml" => toml::from_str(&file.text).ok(),
        _ => None,
    }
}

fn command(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn script(value: &Value) -> bool {
    let Some(body) = value.as_str().map(str::trim) else { return false };
    if matches!(body, "" | ":" | "true" | "false" | "exit 0" | "exit 1") || body.contains("Error: no test specified") {
        return false;
    }
    // An echo by itself is a common placeholder. Do not discard a command
    // sequence or a redirection just because it begins with a message.
    body.split_ascii_whitespace().next() != Some("echo") || body.contains(['&', '|', ';', '>', '\n', '`', '$'])
}

fn go_test(line: &str) -> bool {
    let Some((suffix, args)) = line.strip_prefix("func Test").and_then(|s| s.split_once('(')) else { return false };
    // Skip setup via TestMain(*testing.M) and helpers such as TestingFixture.
    !suffix.starts_with(char::is_lowercase)
        && args.split_once(')').is_some_and(|(param, _)| !param.contains(',') && param.trim_end().ends_with("*testing.T"))
}

fn declaration(f: &Source) -> Option<usize> {
    let suffix = f.name().rsplit_once('.')?.1;
    if suffix != "rs" && !f.test() {
        return None;
    }
    if suffix == "py" {
        return targets::python_lines(f).find_map(|(n, line)| {
            let s = line.trim_start();
            (s.starts_with("def test_") || s.starts_with("async def test_")).then_some(n)
        });
    }
    targets::code(f)
        .find(|(_, s)| match suffix {
            "rs" => matches!(s.trim_end(), "#[test]" | "#[tokio::test]"),
            "js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx" => s.starts_with("test(") || s.starts_with("it("),
            "go" => go_test(s),
            _ => false,
        })
        .map(|(n, _)| n)
}

pub(super) fn describe(inventory: &mut Inventory, files: &[Source]) {
    overview(inventory, files);
    let mut cli = Capability {
        id: "cli".into(),
        name: "命令行入口".into(),
        purpose: "用命令行调用程序。".into(),
        input: "命令和参数".into(),
        output: "由各入口决定，尚未核对实际输出。".into(),
        boundary: "已找到命令声明或入口代码。能否安装、传参和运行还需实际验证。".into(),
        next: "在隔离环境中检查安装后的命令，再用一组有效和无效参数核对结果。".into(),
        ..Default::default()
    };
    let mut library = Capability {
        id: "library".into(),
        name: "供其他项目导入".into(),
        purpose: "让其他项目通过公开入口复用这个软件包。".into(),
        input: "调用方对软件包的导入请求".into(),
        output: "入口模块导出的接口".into(),
        boundary: "已核对清单和导出声明，尚未验证打包后能否在目标环境导入。".into(),
        next: "在一个空项目中安装构建产物，尝试导入并调用一个公开接口。".into(),
        ..Default::default()
    };
    let mut build = Capability {
        id: "build".into(),
        name: "构建项目".into(),
        purpose: "从项目源码生成可交付的构建产物。".into(),
        input: "源码、配置及已安装的依赖".into(),
        output: "构建产物，格式与路径尚未核实。".into(),
        boundary: "只核对了构建入口，未执行脚本或确认产物可用。".into(),
        next: "在干净工作区构建一次，检查产物类型、退出状态和启动结果。".into(),
        ..Default::default()
    };
    let mut tests = Capability {
        id: "test".into(),
        name: "自动化测试".into(),
        purpose: "用可重复运行的用例检查预期行为。".into(),
        input: "项目中的测试用例和运行环境".into(),
        output: "用例执行结果".into(),
        boundary: "测试入口或用例声明无法证明实际运行过哪些用例。".into(),
        next: "核对最近一次测试报告中的执行数量、跳过项和失败项。".into(),
        ..Default::default()
    };
    let mut web = Capability {
        id: "web".into(),
        name: "打开应用界面".into(),
        purpose: "将应用组件挂载到页面。".into(),
        input: "页面容器和应用组件".into(),
        output: "交互界面".into(),
        boundary: "已定位挂载代码。加载是否成功仍需启动后核对。".into(),
        next: "检查首次打开时的界面和加载失败时的提示。".into(),
        ..Default::default()
    };
    let mut desktop = Capability {
        id: "desktop".into(),
        name: "启动桌面应用".into(),
        purpose: "从本机入口启动 Tauri 应用。".into(),
        input: "桌面运行环境".into(),
        output: "本机应用进程".into(),
        boundary: "已定位应用初始化逻辑，尚未确认安装包或不同系统上的运行结果。".into(),
        next: "在目标系统上检查首次启动、再次打开和退出。".into(),
        ..Default::default()
    };
    for f in files {
        if tests.evidence.iter().filter(|e| e.kind == "test").count() < 4
            && let Some(n) = declaration(f)
        {
            tests.cite("test", &f.path, Some(n), "测试用例声明");
            tests.facet("declared", "定位到测试用例声明");
        }
        if f.test() {
            continue;
        }
        if let Some(data) = manifest(f) {
            let (bin, dependency) = match f.name() {
                "package.json" => {
                    targets::library(&mut library, f, &data, files);
                    if script(&data["scripts"]["build"]) {
                        build.cite("manifest", &f.path, None, "build 脚本");
                        build.needs("Node.js");
                        build.facet("node", "清单提供构建入口");
                    }
                    if script(&data["scripts"]["test"]) {
                        tests.cite("manifest", &f.path, None, "test 脚本");
                        tests.needs("Node.js");
                        tests.facet("node", "清单声明了测试入口");
                    }
                    let bin = &data["bin"];
                    targets::node_cli(&mut cli, f, bin, files);
                    for target in bin.as_object().into_iter().flat_map(|m| m.values()).take(8) {
                        targets::node_cli(&mut cli, f, target, files);
                    }
                    (command(bin) || bin.as_object().is_some_and(|m| m.values().any(command)), "Node.js")
                }
                "Cargo.toml" => {
                    targets::cargo(&mut cli, f, &data, files);
                    (data["bin"].as_array().is_some_and(|a| a.iter().any(|v| command(&v["name"]))), "Cargo")
                }
                _ => {
                    let scripts = data["project"]["scripts"].as_object();
                    for target in scripts.into_iter().flat_map(|m| m.values()).filter_map(Value::as_str).take(8) {
                        targets::python(&mut cli, f, target, files);
                    }
                    (scripts.is_some_and(|m| m.values().any(command)), "Python")
                }
            };
            if bin {
                cli.cite("manifest", &f.path, None, "可执行命令声明");
                cli.needs(dependency);
            }
        }
        if matches!(f.name(), "main.js" | "main.ts" | "index.js" | "index.ts")
            && targets::code(f).any(|(_, s)| s.starts_with("import ") && contains_any(s, &["from \"vue\"", "from 'vue'"]))
            && let Some((n, _)) = targets::code(f).find(|(_, s)| s.starts_with("createApp(") && s.contains(".mount("))
        {
            web.cite("implementation", &f.path, Some(n), "应用挂载入口");
            web.needs("Vue");
        }
        if matches!(f.name(), "main.rs" | "lib.rs")
            && targets::rust_call(&f.text, false, &["tauri::Builder::default"])
            && let Some((n, _)) = targets::code(f).find(|(_, s)| s.starts_with("tauri::Builder::default()"))
        {
            desktop.cite("implementation", &f.path, Some(n), "桌面应用初始化");
            desktop.needs("Tauri");
        }
    }
    for cap in [cli, library, build, tests, web, desktop] {
        inventory.include(cap)
    }
}
