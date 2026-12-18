//! 非机密设置:存储于 dataDir/settings.json;密钥类数据一律进 secrets.enc

use crate::prelude::*;

use tauri_plugin_autostart::ManagerExt;

records! { defaults #[serde(default)] Settings {
    provider: String = "openai".into(), model: String, base_url: Option<String>,
    daily_budget: u64 = 80, paused: bool, autostart: bool, p0_replace_queue: bool,
    dock_x: Option<i64>, dock_y: Option<i64>, capsule_hidden: bool,
    // Only the dedicated connection command can change this root. Status
    // and directory names for other projects are independent opt-ins.
    codex_project: Option<String>, codex_all_sessions: bool, codex_show_names: bool,
} }

queries! { pub settings_path(dir: &Path) -> PathBuf = dir.join("settings.json"); }

/// 读取设置;文件缺失或损坏一律回退默认值(不阻塞启动)。
/// `capsuleHidden` 是运行期状态,不落盘生效——每次启动强制显示胶囊。
pub fn load_settings(dir: &Path) -> anyhow::Result<Settings> {
    let mut settings: Settings = read_json(settings_path(dir)).unwrap_or_default();
    settings.capsule_hidden = false;
    Ok(settings)
}

pub fn save_settings(dir: &Path, s: &Settings) -> anyhow::Result<()> {
    store::write_atomic(&settings_path(dir), &serde_json::to_vec_pretty(s)?).map_err(Into::into)
}

// Tray and drag operations take effect immediately, even if the file is temporarily unavailable.
pub(crate) fn adjust(app: &AppHandle, f: impl FnOnce(&mut Settings)) {
    let state = app.state::<Arc<AppState>>();
    let mut core = state.core.lock();
    f(&mut core.settings);
    save_settings(&state.data_dir, &core.settings).unwrap_or_else(|e| log::warn!("无法保存窗口设置，{e}"));
}

impl Settings {
    // Only the dedicated Codex command may change the linked project or visibility.
    // Explicit null clears baseUrl. A missing property leaves the previous value intact.
    fn patched(&self, patch: Value) -> Result<Self, String> {
        let (fields, mut merged) = (patch.as_object().ok_or("无效的设置补丁")?, json!(self));
        for key in ["provider", "model", "baseUrl", "dailyBudget", "autostart", "p0ReplaceQueue", "paused", "capsuleHidden"] {
            when!(let Some(value) = fields.get(key).filter(|v| !v.is_null() || key == "baseUrl") => merged[key] = value.clone());
        }
        let mut next: Settings = serde_json::from_value(merged).map_err(|e| format!("无效的设置补丁：{e}"))?;
        next.daily_budget = next.daily_budget.max(1);
        Ok(next)
    }
}

state_command!(settings_get -> Settings, |state| state.core.lock().settings.clone());

state_command!(settings_put -> Result<(), String>, |state, patch: Value| {
    let mut core = state.core.lock();
    let next = core.settings.patched(patch)?;
    save_settings(&state.data_dir, &next).map_err(|_| "无法写入设置，请检查数据目录权限。")?;
    let enable = next.autostart;
    core.settings = next;
    drop(core);
    crate::tray::sync(&state.app);
    emit(&state.app, "activity:changed", &());
    let launcher = state.app.autolaunch();
    return_if!(launcher.is_enabled().ok() == Some(enable), Ok(()));
    (if enable { launcher.enable() } else { launcher.disable() }).map_err(|_| "设置已保存，系统自启选项未能更新。".into())
});

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_settings_use_the_same_defaults_without_opting_in() {
        let s: super::Settings = serde_json::from_str(r#"{"paused":true,"model":"example"}"#).unwrap();
        assert!(s.paused && !s.autostart && !s.codex_all_sessions && !s.codex_show_names);
        assert_eq!(s.provider, "openai");
        assert_eq!(s.daily_budget, 80);
        assert_eq!(s.model, "example");
        assert!(s.codex_project.is_none());
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn patch_is_partial_and_distinguishes_null_from_omission() {
        let old = Settings {
            base_url: Some("https://example.invalid".into()),
            codex_project: Some("here".into()),
            dock_x: Some(40),
            ..Default::default()
        };
        let next = old.patched(json!({"provider":"google","codexProject":"other","codexAllSessions":true,"dockX":0})).unwrap();
        assert_eq!(next.base_url, old.base_url);
        assert_eq!(next.codex_project, old.codex_project);
        assert!(!next.codex_all_sessions);
        assert_eq!(next.dock_x, old.dock_x);
        let updated = next.patched(json!({"baseUrl":null,"dailyBudget":0,"capsuleHidden":true})).unwrap();
        assert_eq!(updated.provider, "google");
        assert!(updated.base_url.is_none());
        assert_eq!(updated.daily_budget, 1);
        assert!(updated.patched(json!({"model": 5})).is_err());
        assert!(updated.patched(Value::Null).is_err());
        let dir = tempfile::tempdir().unwrap();
        save_settings(dir.path(), &old).unwrap();
        save_settings(dir.path(), &updated).unwrap();
        let loaded = load_settings(dir.path()).unwrap();
        assert!(loaded.base_url.is_none() && !loaded.capsule_hidden);
        assert_eq!(loaded.provider, "google");
    }
}
