//! The menu reflects settings changes even when initiated by another window.
use crate::prelude::*;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};

struct Labels(MenuItem<tauri::Wry>, MenuItem<tauri::Wry>);

pub fn sync(app: &AppHandle) {
    let Some(labels) = app.try_state::<Labels>() else { return };
    let Settings { capsule_hidden, paused, .. } = settings_get(app.state());
    let _ = labels.0.set_text(if capsule_hidden { "显示胶囊" } else { "隐藏胶囊" });
    let _ = labels.1.set_text(if paused { "恢复提问" } else { "暂停提问" });
}

window_commands! { quit_app(app) => app.exit(0); }

pub fn build_tray(app: &AppHandle) -> anyhow::Result<()> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let (toggle, pause) = (item("tray-toggle", "隐藏胶囊")?, item("tray-pause", "暂停提问")?);
    let (tip, settings) = (item("tray-tip", "来一道题")?, item("tray-settings", "打开设置…")?);
    let exit = item("tray-exit", "退出")?;
    let menu = Menu::with_items(app, &[&tip, &toggle, &pause, &settings, &exit])?;
    app.manage(Labels(toggle, pause));
    sync(app);
    TrayIconBuilder::with_id("kvba-tray")
        .icon(Image::from_bytes(include_bytes!("../icons/tray.png"))?)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("KVBA 项目伴读")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-tip" => windows::show_panel_mode(app, "practice"),
            "tray-toggle" => windows::set_hidden(app, !settings_get(app.state()).capsule_hidden),
            "tray-pause" => {
                adjust(app, |s| s.paused = !s.paused);
                sync(app);
                emit(app, "activity:changed", &());
            }
            "tray-settings" => windows::settings_open(app.clone(), None),
            "tray-exit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, .. } = event {
                let app = tray.app_handle();
                if settings_get(app.state()).capsule_hidden { windows::set_hidden(app, false) } else { windows::show_panel_mode(app, "popup") }
            }
        })
        .build(app)?;
    Ok(())
}
