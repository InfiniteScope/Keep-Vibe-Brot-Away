//! A leave decision belongs to one observed batch, connection and action.
//! The settings webview only gets a single-use ID, never events or a path.
use super::*;
use tokio::sync::Notify;

#[cfg(target_os = "macos")]
pub(crate) mod macos;

#[derive(Clone)]
pub(super) enum Action {
    Exit,
    Project { project: Option<String>, all: bool, names: bool },
}

#[derive(Default)]
pub(crate) struct Guard {
    prompt: Option<(Prompt, Action)>,
    pub(crate) exiting: bool,
    pub(super) retry: Arc<Notify>,
}

records! { view derive(Clone, Debug)
    pub(crate) struct Prompt {
        id: String,
        action: &'static str,
        count: usize,
    }
}

impl Guard {
    fn request(&mut self, count: usize, action: Action) -> bool {
        if count == 0 {
            return false;
        }
        // A tray click must not replace a disconnect button under the pointer.
        if self.prompt.is_none() {
            let label = match &action {
                Action::Exit => "exit",
                Action::Project { project: None, .. } => "disconnect",
                Action::Project { .. } => "switch",
            };
            let prompt = Prompt { id: uuid::Uuid::new_v4().to_string(), action: label, count };
            self.prompt = Some((prompt, action));
        }
        true
    }

    pub(super) fn finish_batch(&mut self, waiting: usize) -> bool {
        let Some((prompt, _)) = &self.prompt else { return false };
        if prompt.count == waiting {
            return false;
        }
        // Any progress invalidates the displayed consent, even if another
        // batch of the same size arrives before the webview refreshes.
        if let Some((_, action)) = self.prompt.take() {
            self.request(waiting, action);
        }
        true
    }

    pub(super) fn revoke(&mut self) {
        self.prompt = None;
    }

    fn choice(&self, id: &str, pending: usize) -> Option<Action> {
        let (prompt, action) = self.prompt.as_ref()?;
        (id == prompt.id && prompt.count == pending).then(|| action.clone())
    }

    fn resolve(&mut self, id: &str, pending: usize, discard: bool) -> Option<Action> {
        let action = self.choice(id, pending)?;
        if !discard {
            self.prompt = None;
            self.retry.notify_one();
            return None;
        }
        Some(action)
    }
}

fn allow_exit(core: &mut Core) -> bool {
    if core.codex_leave.exiting {
        return true;
    }
    if core.codex_leave.request(core.codex_pending, Action::Exit) {
        return false;
    }
    core.codex_leave.exiting = true;
    true
}

pub(super) fn changed(app: &AppHandle) {
    let _ = app.emit_to("settings", "settings:leave", ());
}

/// Covers both menus and normal native quit requests. The startup lease
/// failure exits before any observer or application state exists.
pub(crate) fn on_event(app: &AppHandle, event: tauri::RunEvent) {
    if let tauri::RunEvent::ExitRequested { api, .. } = event
        && let Some(state) = app.try_state::<Arc<AppState>>()
        && !state.core.lock().codex_leave.exiting
    {
        api.prevent_exit();
        schedule_exit(state.inner().clone());
    }
}

fn schedule_exit(state: Arc<AppState>) {
    spawn(async move {
        let exit = after_poll(&state.codex_poll, &state.core, allow_exit).await;
        if exit {
            state.app.exit(0);
        } else {
            windows::settings_open(state.app.clone(), None);
            changed(&state.app);
        }
    });
}

// Let AppKit finish an ordinary quit synchronously. Never block its main
// thread on an in-flight write or start a nested modal loop around a webview.
#[cfg(any(target_os = "macos", test))]
fn native_exit_ready(poll: &tokio::sync::Mutex<()>, core: &Mutex<Core>) -> bool {
    let Ok(_poll) = poll.try_lock() else { return false };
    let Some(mut core) = core.try_lock() else { return false };
    core.codex_leave.exiting || (core.codex_pending == 0 && allow_exit(&mut core))
}

#[cfg(target_os = "macos")]
fn request_native_exit(state: Arc<AppState>) -> bool {
    if native_exit_ready(&state.codex_poll, &state.core) {
        return true;
    }
    // Cancel this native request and let the same Tauri quit path wait for
    // the observer, re-evaluate the outstanding batch and show its prompt.
    schedule_exit(state);
    false
}

async fn after_poll<T>(poll: &tokio::sync::Mutex<()>, core: &Mutex<Core>, decide: impl FnOnce(&mut Core) -> T) -> T {
    let _poll = poll.lock().await;
    decide(&mut core.lock())
}

pub(crate) fn cancel(app: &AppHandle) {
    let state = app.state::<Arc<AppState>>();
    if state.core.lock().codex_leave.prompt.take().is_some() {
        changed(app);
    }
}

fn settings_only(window: &tauri::WebviewWindow) -> Result<(), &'static str> {
    reject_if!(window.label() != "settings", "请在设置窗口中管理 Codex 接入。");
    Ok(())
}

#[tauri::command]
pub(crate) fn codex_leave_prompt(window: tauri::WebviewWindow, state: App<'_>) -> Result<Option<Prompt>, &'static str> {
    settings_only(&window)?;
    Ok(state.core.lock().codex_leave.prompt.as_ref().map(|(prompt, _)| prompt.clone()))
}

#[tauri::command]
pub(crate) fn codex_retry(window: tauri::WebviewWindow, state: App<'_>) -> Result<(), &'static str> {
    settings_only(&window)?;
    let core = state.core.lock();
    if core.codex_pending > 0 {
        core.codex_leave.retry.notify_one();
    }
    Ok(())
}

// Revocation must follow a successful profile write. Preserve both the grant
// and the prompt if the disk is unavailable or the target has been replaced.
fn commit(core: &mut Core, action: Action, save: impl FnOnce(&Settings) -> Result<(), &'static str>) -> Result<(), &'static str> {
    match action {
        Action::Exit => {
            core.codex_leave.exiting = true;
            core.codex_leave.revoke();
        }
        Action::Project { project, all, names } => {
            let mut settings = core.settings.clone();
            settings.codex_all_sessions = project.is_some() && all;
            settings.codex_show_names = settings.codex_all_sessions && names;
            settings.codex_project = project;
            save(&settings)?;
            apply_settings(core, settings);
        }
    }
    Ok(())
}

// Read, validate and commit under the same grant. Never hold the observer or
// core lock while interacting with native windows or starting recovery.
async fn apply(state: &Arc<AppState>, decide: impl FnOnce(&mut Core) -> Result<Option<Action>, &'static str>) -> Result<bool, &'static str> {
    let outcome = after_poll(&state.codex_poll, &state.core, |core| -> Result<_, &'static str> {
        let Some(action) = decide(core)? else { return Ok(None) };
        commit(core, action, |settings| crate::settings::save_profile(state, settings).map_err(|_| "无法保存接入设置。"))?;
        Ok(Some(core.codex_leave.exiting))
    })
    .await?;
    let Some(exiting) = outcome else { return Ok(false) };
    if exiting {
        state.app.exit(0);
    } else {
        crate::briefing::recover(state);
        emit(&state.app, "activity:changed", &());
    }
    Ok(true)
}

#[tauri::command]
pub(crate) async fn codex_set_project(
    window: tauri::WebviewWindow, state: App<'_>, project: Option<String>, show_all: Option<bool>, show_names: Option<bool>,
) -> Result<bool, &'static str> {
    settings_only(&window)?;
    let project = project.map(|p| repository_root(p.trim())).transpose()?;
    apply(&state, |core| {
        reject_if!(core.codex_leave.exiting, "正在退出。");
        let switching = project != core.settings.codex_project;
        let action = Action::Project { project, all: show_all.unwrap_or(false), names: show_names.unwrap_or(false) };
        if switching && core.codex_leave.request(core.codex_pending, action.clone()) {
            return Ok(None);
        }
        Ok(Some(action))
    })
    .await
}

#[tauri::command]
pub(crate) async fn codex_resolve_leave(window: tauri::WebviewWindow, state: App<'_>, id: String, discard: bool) -> Result<(), &'static str> {
    settings_only(&window)?;
    if !discard {
        let mut core = state.core.lock();
        let pending = core.codex_pending;
        core.codex_leave.resolve(&id, pending, false);
        return Ok(());
    }
    apply(&state, |core| {
        let action = core.codex_leave.resolve(&id, core.codex_pending, true);
        if let Some(Action::Project { project: Some(target), .. }) = &action {
            validate_project(target)?;
        }
        Ok(action)
    })
    .await
    .map(drop)
}

#[cfg(test)]
mod tests;
