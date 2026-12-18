//! User-initiated practice is ephemeral. It never ingests an event, pushes a
//! card, requests a model, or records an answer. Only return allowlisted facts.
use crate::prelude::*;

records! { output
    pub(crate) struct PracticeSet { project: Option<String>, questions: Vec<Question> }
    struct Question {
        prompt: &'static str, choices: [&'static str; 3], correct: usize,
        explanation: &'static str, source: &'static str,
    }
}

queries! { manifest(dir: &Dir, file: &str) -> Value =
project::read(dir, file, 128 * 1024).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(); }

// Each exercise pairs the exact prerequisite with its source, options and explanation.
macro_rules! questions {
    ($($when:expr => $source:literal, $prompt:literal, $choices:expr, $correct:literal, $explanation:literal;)+) => {{
        let mut items = Vec::new();
        $(if $when {
            items.push(Question { prompt: $prompt, choices: $choices, correct: $correct, explanation: $explanation, source: $source });
        })+
        items
    }};
}

fn project_questions(root: &Dir) -> Vec<Question> {
    let pkg = manifest(root, "package.json");
    let (scripts, vue) = (&pkg["scripts"], pkg["dependencies"]["vue"].as_str().unwrap_or_default());
    let conf = manifest(root, "src-tauri/tauri.conf.json");
    let windows = conf["app"]["windows"].as_array().map_or(&[][..], Vec::as_slice);
    let visible = |label: &str, value: bool| windows.iter().any(|w| w["label"] == label && w["visible"] == value);
    questions! {
        vue.trim_start_matches(['^', '~']).starts_with("3.") => "package.json · dependencies.vue",
            "这个项目用哪个前端框架来渲染界面？", ["Vite", "Vue 3", "Tauri"], 1,
            "Vue 3 把组件渲染成界面。Vite 负责开发和构建，Tauri 负责桌面窗口。";
        scripts["build"] == "vue-tsc --noEmit && vite build" && scripts["prebuild"].is_null() =>
            "package.json · scripts.build", "运行 npm run build 时，打包前会先做什么？",
            ["检查 Vue 组件的类型", "打开桌面窗口", "运行单元测试"], 0,
            "vue-tsc --noEmit 只检查类型。检查通过后，&& 才会让 Vite 继续打包。";
        scripts["dev"] == "vite" && scripts["preview"] == "vite preview" => "package.json · scripts.dev",
            "刚改完界面，想在浏览器里边改边看，该运行哪条命令？", ["npm run preview", "npm install", "npm run dev"], 2,
            "dev 启动 Vite 开发服务器，可以实时看到修改。preview 用来预览已打包的页面。";
        windows.len() == 3 && visible("capsule-dot", true) && visible("capsule-panel", false)
            && visible("settings", false) => "src-tauri/tauri.conf.json · app.windows",
            "按桌面窗口的初始配置，启动时哪个窗口可见？", ["设置窗口", "悬浮圆点", "队列面板"], 1,
            "只有悬浮圆点的 visible 设为 true。队列和设置窗口初始都隐藏。";
    }
}

fn prepare(project: Option<&str>) -> Result<PracticeSet, &'static str> {
    if let Some(project) = project {
        crate::codex::validate_project(project)?;
        let questions = project_questions(&project::open(project).map_err(|_| "无法打开当前仓库，请在设置里检查连接。")?);
        if !questions.is_empty() {
            return Ok(PracticeSet { project: Path::new(project).file_name().map(|n| n.to_string_lossy().into_owned()), questions });
        }
    }
    // No verified project fact. Keep the exercise explicitly generic.
    Ok(PracticeSet {
        project: None,
        questions: questions! {
            true => "git help status", "想知道哪些文件改过、哪些已经暂存，该用哪条命令？",
                ["git log", "git branch", "git status"], 2,
                "git status 会分开列出已暂存、未暂存和未跟踪的文件。log 查看提交历史，branch 查看分支。";
            true => "git help diff", "提交前，只想检查已经暂存的改动，该用哪条命令？",
                ["git diff --cached", "git diff", "git log"], 0,
                "加上 --cached 可查看暂存区相对上次提交的改动。直接运行 git diff 看到的是未暂存的改动。";
        },
    })
}

#[tauri::command]
pub(crate) async fn practice_questions(window: tauri::WebviewWindow, state: App<'_>) -> Result<PracticeSet, &'static str> {
    reject_if!(window.label() != "capsule-panel", "请从胶囊面板打开练习。");
    let project = {
        let core = state.core.lock();
        reject_if!(core.settings.paused, "提问已暂停。请在托盘或设置中恢复。");
        core.settings.codex_project.clone()
    };
    spawn_blocking(move || prepare(project.as_deref())).await.map_err(|_| "暂时无法加载题目，请重试。")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        let project = dir.path().canonicalize().unwrap().to_string_lossy().to_string();
        (dir, project.trim_start_matches(r"\\?\").to_owned())
    }

    #[test]
    fn only_recognised_evidence_produces_a_project_question() {
        let (dir, project) = fixture();
        let root = dir.path();
        assert!(prepare(Some("relative")).is_err());
        assert!(prepare(None).unwrap().project.is_none());
        fs::write(root.join("package.json"), r#"{"dependencies":{"vue":"^2.5"},"scripts":{"build":"do-not-return-me"}}"#).unwrap();
        assert!(prepare(Some(&project)).unwrap().project.is_none());
        fs::write(
            root.join("package.json"),
            r#"{"dependencies":{"vue":"^3.5.0"},"scripts":{"prebuild":"do-not-return-me","build":"vue-tsc --noEmit && vite build"}}"#,
        )
        .unwrap();
        let set = prepare(Some(&project)).unwrap();
        assert_eq!(set.questions.len(), 1);
        let q = &set.questions[0];
        assert_eq!(q.choices[q.correct], "Vue 3");
        assert_eq!(q.source, "package.json · dependencies.vue");
        let text = serde_json::to_string(&set).unwrap();
        assert!(!text.contains("do-not-return-me"));
        assert!(!text.contains(&root.parent().unwrap().to_string_lossy().replace('\\', "\\\\")));
        fs::write(root.join("package.json"), vec![b' '; 131_073]).unwrap();
        assert!(prepare(Some(&project)).unwrap().project.is_none());
    }

    #[test]
    fn every_question_has_a_unique_answer_and_a_reference() {
        let (dir, project) = fixture();
        fs::write(dir.path().join("package.json"), include_bytes!("../../package.json")).unwrap();
        fs::create_dir(dir.path().join("src-tauri")).unwrap();
        fs::write(dir.path().join("src-tauri/tauri.conf.json"), include_bytes!("../tauri.conf.json")).unwrap();
        let set = prepare(Some(&project)).unwrap();
        assert!(set.project.is_some());
        assert_eq!(set.questions.len(), 4);
        for q in set.questions.iter().chain(&prepare(None).unwrap().questions) {
            assert!(q.prompt.ends_with('？') && !q.explanation.is_empty() && !q.source.is_empty());
            assert!(q.correct < q.choices.len());
            assert_eq!(q.choices.iter().collect::<std::collections::HashSet<_>>().len(), 3);
        }
    }

    #[cfg(unix)]
    #[test]
    fn linked_manifests_cannot_supply_questions() {
        let (dir, project) = fixture();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("package.json"), include_bytes!("../../package.json")).unwrap();
        fs::write(outside.path().join("tauri.conf.json"), include_bytes!("../tauri.conf.json")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("package.json"), dir.path().join("package.json")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("src-tauri")).unwrap();
        assert!(prepare(Some(&project)).unwrap().project.is_none());
    }
}
