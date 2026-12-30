//! 非机密设置:存储于 dataDir/settings.json;密钥类数据一律进 secrets.enc

use crate::prelude::*;

use tauri_plugin_autostart::ManagerExt;

records! { defaults #[serde(default)] Settings {
    provider: String = "openai".into(), model: String, base_url: Option<String>,
    // Changes only when the actual provider destination changes. Not writable
    // through the settings patch, even by an older window restoring a draft.
    model_revision: String,
    daily_budget: u64 = 80, paused: bool, autostart: bool, p0_replace_queue: bool,
    dock_x: Option<i64>, dock_y: Option<i64>, capsule_hidden: bool,
    // Only the dedicated connection command can change this root. Status
    // and directory names for other projects are independent opt-ins.
    codex_project: Option<String>, codex_all_sessions: bool, codex_show_names: bool,
} }

queries! { pub settings_path(dir: &Path) -> PathBuf = dir.join("settings.json"); }

/// 文件缺失或损坏时回退默认值，损坏的原件在下一次实际修改前备份。
/// `capsuleHidden` 是运行期状态,不落盘生效——每次启动强制显示胶囊。
pub fn load_settings(dir: &Path) -> anyhow::Result<Settings> {
    load_versioned(dir).map(|(settings, _)| settings)
}

pub(crate) struct Revision(Option<blake3::Hash>);

pub(crate) fn load_versioned(dir: &Path) -> anyhow::Result<(Settings, Revision)> {
    let bytes = store::read_bytes(&settings_path(dir))?;
    let mut settings: Settings = bytes.as_deref().and_then(|bytes| serde_json::from_slice(bytes).ok()).unwrap_or_default();
    settings.capsule_hidden = false;
    Ok((settings, Revision(bytes.as_deref().map(blake3::hash))))
}

/// Standalone callers must not overwrite a live profile's settings.
pub fn save_settings(dir: &Path, s: &Settings) -> anyhow::Result<()> {
    let writer = crate::state::lease::exclusive(dir)?;
    let (_, mut revision) = load_versioned(dir)?;
    write_settings(dir, s, &mut revision, &writer)
}

/// Desktop updates share the profile lease and the core lock.
pub(crate) fn save_profile(state: &AppState, s: &Settings) -> anyhow::Result<()> {
    let mut revision = state.settings_revision.lock();
    write_settings(&state.data_dir, s, &mut revision, &state.lease)
}

fn write_settings(dir: &Path, s: &Settings, revision: &mut Revision, writer: &crate::state::lease::Writer) -> anyhow::Result<()> {
    writer.verify_root()?;
    let path = settings_path(dir);
    let original = store::read_bytes(&path)?;
    anyhow::ensure!(original.as_deref().map(blake3::hash) == revision.0, "设置已在外部更改，请检查设置文件后重启。");
    if let Some(bytes) = &original
        && serde_json::from_slice::<Settings>(bytes).is_err()
    {
        let copy = dir.join(format!("settings.invalid-{}.json", short_id(bytes, 16)));
        #[cfg(unix)]
        store::finish_backup_link(&copy, bytes, writer)?;
        store::backup_checked(&copy, bytes)?;
        log::warn!("原设置文件无法解析，已在设置目录保留副本。");
    }
    let next = serde_json::to_vec_pretty(s)?;
    writer.verify_root()?;
    anyhow::ensure!(store::read_bytes(&path)? == original, "本机设置已经变化，请重新加载。");
    store::write_atomic(&path, &next)?;
    revision.0 = Some(blake3::hash(&next));
    Ok(())
}

// Tray and drag operations take effect immediately, even if the file is temporarily unavailable.
pub(crate) fn adjust(app: &AppHandle, f: impl FnOnce(&mut Settings)) {
    let state = app.state::<Arc<AppState>>();
    let mut core = state.core.lock();
    f(&mut core.settings);
    save_profile(&state, &core.settings).unwrap_or_else(|e| log::warn!("无法保存窗口设置，{e}"));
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
        if next.provider != self.provider || next.model != self.model || next.base_url != self.base_url {
            next.model_revision = uuid::Uuid::new_v4().simple().to_string();
        }
        next.daily_budget = next.daily_budget.max(1);
        Ok(next)
    }
}

state_command!(settings_get -> Settings, |state| state.core.lock().settings.clone());

state_command!(settings_put -> Result<(), String>, |state, patch: Value| {
    let mut core = state.core.lock();
    let next = core.settings.patched(patch)?;
    save_profile(&state, &next).map_err(|_| "设置未保存，请检查目录权限或外部改动后重启。")?;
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
    fn standalone_settings_cannot_replace_or_repair_a_leased_profile() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let lock = crate::state::lease::exclusive(dir).unwrap();
        let settings = Settings { paused: true, ..Settings::default() };
        let damaged = b"{";
        fs::write(settings_path(dir), damaged).unwrap();
        let backup = dir.join(format!("settings.invalid-{}.json", short_id(damaged, 16)));
        let err = save_settings(dir, &settings).unwrap_err();
        assert_eq!(err.downcast_ref::<io::Error>().unwrap().kind(), io::ErrorKind::WouldBlock);
        assert!(!backup.exists());
        assert_eq!(fs::read(settings_path(dir)).unwrap(), damaged);
        write_settings(dir, &settings, &mut load_versioned(dir).unwrap().1, &lock).unwrap();
        assert_eq!(fs::read(backup).unwrap(), damaged);
        assert!(save_settings(dir, &Settings::default()).is_err());
        assert!(load_settings(dir).unwrap().paused);
        drop(lock);
        save_settings(dir, &Settings::default()).unwrap();
        assert!(!load_settings(dir).unwrap().paused);
    }

    #[test]
    fn standalone_backup_recovery_requires_the_exact_staging_pair_and_original_bytes() {
        for case in ["published", "different", "other-name", "third-link"] {
            let work = tempfile::tempdir().unwrap();
            let dir = work.path();
            let original = b"{bad";
            let copied = if case == "different" { b"{new" } else { original };
            let backup = dir.join(format!("settings.invalid-{}.json", short_id(original, 16)));
            let staged = || dir.join(format!(".kvba.{}.tmp", uuid::Uuid::new_v4().simple()));
            let temp = if case == "other-name" { dir.join("user.tmp") } else { staged() };
            let unrelated = staged();
            fs::write(settings_path(dir), original).unwrap();
            fs::write(&temp, copied).unwrap();
            fs::hard_link(&temp, &backup).unwrap();
            fs::write(&unrelated, original).unwrap();
            if case == "third-link" {
                fs::hard_link(&temp, dir.join("third")).unwrap();
            }
            let settings = Settings { paused: true, ..Settings::default() };
            let writer = crate::state::lease::exclusive(dir).unwrap();
            assert!(save_settings(dir, &settings).is_err());
            assert_eq!(fs::read(&temp).unwrap(), copied);
            // Windows publishes by moving, so exercise the Unix recovery
            // helper directly on the synthetic link pair under the lease.
            #[cfg(windows)]
            assert_eq!(store::finish_backup_link(&backup, original, &writer).is_err(), case == "different");
            drop(writer);
            let saved = save_settings(dir, &settings);
            assert_eq!(saved.is_ok(), case == "published", "{case}: {saved:?}");
            assert_eq!(fs::read(&unrelated).unwrap(), original);
            assert_eq!(fs::read(&backup).unwrap(), copied);
            if case == "published" {
                assert!(!temp.exists());
                assert!(load_settings(dir).unwrap().paused);
            } else {
                assert_eq!(fs::read(&temp).unwrap(), copied);
                assert_eq!(fs::read(settings_path(dir)).unwrap(), original);
            }
        }
    }

    #[test]
    fn window_updates_do_not_replace_externally_changed_settings() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let lock = crate::state::lease::exclusive(dir).unwrap();
        let (mut settings, mut version) = load_versioned(dir).unwrap();
        settings.dock_x = Some(123);
        write_settings(dir, &settings, &mut version, &lock).unwrap();
        settings.dock_x = Some(456);
        write_settings(dir, &settings, &mut version, &lock).unwrap();
        let file = settings_path(dir);
        for external in [br#"{"paused":true}"#.as_slice(), b"{"] {
            fs::write(&file, external).unwrap();
            assert!(write_settings(dir, &settings, &mut version, &lock).is_err());
            assert_eq!(fs::read(&file).unwrap(), external);
        }
        fs::remove_file(&file).unwrap();
        assert!(write_settings(dir, &settings, &mut version, &lock).is_err());
        assert!(!file.exists());
    }

    #[test]
    fn fallback_settings_do_not_replace_corrupt_input_without_a_verified_copy() {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path();
        let original = br#"{"paused":true,"model":"partial"#;
        fs::write(settings_path(dir), original).unwrap();
        let next = Settings { dock_x: Some(30), ..load_settings(dir).unwrap() };
        assert_eq!(fs::read(settings_path(dir)).unwrap(), original);
        let copy = dir.join(format!("settings.invalid-{}.json", short_id(original, 16)));
        fs::write(&copy, b"other data").unwrap();
        assert!(save_settings(dir, &next).is_err());
        assert_eq!(fs::read(settings_path(dir)).unwrap(), original);
        assert_eq!(fs::read(&copy).unwrap(), b"other data");
        fs::rename(&copy, dir.join("kept")).unwrap();
        save_settings(dir, &next).unwrap();
        assert_eq!(fs::read(&copy).unwrap(), original);
        assert_eq!(load_settings(dir).unwrap().dock_x, Some(30));
        save_settings(dir, &Settings::default()).unwrap();
        assert_eq!(fs::read(copy).unwrap(), original);
    }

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
    fn restoring_the_same_model_does_not_restore_old_excerpt_consent() {
        let original = Settings { model: "a".into(), ..Default::default() };
        let b = original.patched(json!({"model":"b"})).unwrap();
        let a = b.patched(json!({"model":"a","modelRevision":""})).unwrap();
        assert_ne!(a.model_revision, b.model_revision);
        assert_ne!(a.model_revision, original.model_revision);
        let unrelated = a.patched(json!({"model":"a","dailyBudget":9})).unwrap();
        assert_eq!(unrelated.model_revision, a.model_revision);
        let dir = tempfile::tempdir().unwrap();
        save_settings(dir.path(), &a).unwrap();
        assert_eq!(load_settings(dir.path()).unwrap().model_revision, a.model_revision);
    }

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
