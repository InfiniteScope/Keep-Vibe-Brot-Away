//! Window coordinates are physical pixels. Fall back to configured logical
//! dimensions only while a window has no measurable outer size.
use crate::prelude::*;
use tauri::{PhysicalPosition, WebviewWindow as Window, WindowEvent, utils::config::WindowConfig};

const DOT: &str = "capsule-dot";
const PANEL: &str = "capsule-panel";
const MARGIN: i64 = 8;
const SNAP: u64 = 24;
type Point = (i64, i64);

// Tauri normally creates webviews before setup. On Windows the first webview
// can already request queue_listen while the other windows are being built.
// Keep their configured order and build them once AppState is available.
pub(crate) fn defer_startup(configs: &mut [WindowConfig]) -> Vec<WindowConfig> {
    let mut startup = Vec::new();
    for config in configs.iter_mut().filter(|config| config.create) {
        startup.push(config.clone());
        config.create = false;
    }
    startup
}

fn size(w: &Window) -> Point {
    return_if!(let Ok(s) = w.outer_size(), (s.width.into(),s.height.into()));
    let scale = w.scale_factor().unwrap_or(1.0);
    let (a, b) = if w.label() == DOT { (48., 48.) } else { (344., 452.) };
    ((a * scale) as i64, (b * scale) as i64)
}

records! { local #[derive(Copy)] struct WorkArea { x:i64, y:i64, w:i64, h:i64 } }

impl WorkArea {
    fn from(m: &tauri::Monitor) -> Self {
        let r = m.work_area();
        Self { x: r.position.x.into(), y: r.position.y.into(), w: r.size.width.into(), h: r.size.height.into() }
    }

    fn area(w: &Window, primary: bool) -> Self {
        let mut order = [Window::primary_monitor, Window::current_monitor];
        when!(!primary => order.reverse());
        order.into_iter().find_map(|get| get(w).ok().flatten()).as_ref().map(Self::from).unwrap_or(Self { x: 0, y: 0, w: 1920, h: 1080 })
    }

    fn fit(self, (x, y): Point, (w, h): Point, margin: i64, snap: u64) -> Point {
        let axis = |n: i64, start: i64, space: i64| {
            let pad = margin.min(space.max(0) / 2);
            let (min, max) = (start + pad, start + space.max(0) - pad);
            [min, max].into_iter().find(|&edge| n.abs_diff(edge) <= snap).unwrap_or_else(|| n.clamp(min, max))
        };
        (axis(x, self.x, self.w - w), axis(y, self.y, self.h - h))
    }
}

fn pick_dock(areas: &[WorkArea], x: i64, y: i64, w: i64, h: i64) -> Point {
    let distance = |&(a, b): &Point| u128::from(a.abs_diff(x)).pow(2) + u128::from(b.abs_diff(y)).pow(2);
    areas.iter().map(|a| a.fit((x, y), (w, h), 0, 0)).min_by_key(distance).unwrap_or((x, y))
}

fn visible(w: &Window, (x, y): Point) -> Point {
    let areas: Vec<_> = w.available_monitors().unwrap_or_default().iter().map(WorkArea::from).collect();
    let (width, height) = size(w);
    pick_dock(&areas, x, y, width, height)
}

fn anchor(dot: &Window) -> Point {
    let Settings { dock_x, dock_y, .. } = settings_get(dot.app_handle().state());
    let target = dock_x.zip(dock_y).unwrap_or_else(|| {
        let (m, (w, h)) = (WorkArea::area(dot, true), size(dot));
        (m.x + m.w - w - MARGIN, m.y + m.h / 2 - h / 2)
    });
    visible(dot, target)
}

fn position(w: &Window, (x, y): Point) {
    let _ = w.set_position(PhysicalPosition::new(x as i32, y as i32));
}

fn dock(dot: &Window, (x, y): Point) {
    position(dot, (x, y));
    adjust(dot.app_handle(), |s| (s.dock_x, s.dock_y) = (Some(x), Some(y)));
}

#[tauri::command]
pub fn dock_snap(app: AppHandle, x: i64, y: i64) -> Result<Point, String> {
    let dot = app.get_webview_window(DOT).ok_or("胶囊窗口不存在")?;
    let p = WorkArea::area(&dot, false).fit((x, y), size(&dot), 0, SNAP);
    dock(&dot, p);
    Ok(p)
}

pub fn show_panel_mode(app: &AppHandle, mode: &str) {
    show_panel(app, mode, None);
}

pub(crate) fn show_card(app: &AppHandle, id: &str) {
    show_panel(app, "active", Some(id));
}

// A stale request must not change the window or interrupt a draft.
fn panel_payload(mode: &str, card_id: Option<&str>) -> Option<Value> {
    match mode {
        "active" => Some(json!({"mode":"active", "cardId":card_id})),
        "popup" => Some(json!({"mode":"popup", "cardId":null})),
        _ => None,
    }
}

fn show_panel(app: &AppHandle, mode: &str, card_id: Option<&str>) {
    let Some(payload) = panel_payload(mode, card_id) else { return };
    let (Some(dot), Some(panel)) = (app.get_webview_window(DOT), app.get_webview_window(PANEL)) else { return };
    let ((x, y), (w, h), (pw, ph)) = (anchor(&dot), size(&dot), size(&panel));
    let m = WorkArea::area(&dot, false);
    let left = x + w / 2 > m.x + m.w / 2;
    position(&panel, m.fit((x + w - if left { pw } else { 0 }, y + h / 2 - ph / 2), (pw, ph), MARGIN, 0));
    let _ = panel.show();
    let _ = dot.hide();
    let _ = app.emit("panel:show", payload);
}

fn hide(app: &AppHandle, label: &str) {
    let _ = app.get_webview_window(label).map(|w| w.hide());
}

fn close(app: &AppHandle) {
    hide(app, PANEL);
    when!(!settings_get(app.state()).capsule_hidden => _ = app.get_webview_window(DOT).map(|w| w.show()));
    let _ = app.emit("panel:closed", json!({}));
}

pub fn setup(app: &AppHandle) {
    for label in [DOT, PANEL, "settings"] {
        let Some(w) = app.get_webview_window(label) else { continue };
        when!(label == DOT => dock(&w, anchor(&w)));
        let app = app.clone();
        w.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                match label {
                    PANEL => close(&app),
                    DOT => set_hidden(&app, true),
                    _ => {
                        crate::codex::leave::cancel(&app);
                        hide(&app, label);
                    }
                }
            }
            WindowEvent::Moved(p) if label == PANEL => {
                let Some(target) = app.get_webview_window(PANEL) else { return };
                let pos = (p.x.into(), p.y.into());
                let clamped = visible(&target, pos);
                when!(clamped != pos => position(&target, clamped));
            }
            _ => {}
        });
    }
}

pub fn set_hidden(app: &AppHandle, hidden: bool) {
    if hidden {
        adjust(app, |s| s.capsule_hidden = true);
        hide(app, DOT);
        hide(app, PANEL);
    } else {
        app.state::<Arc<AppState>>().core.lock().settings.capsule_hidden = false;
        let Some(dot) = app.get_webview_window(DOT) else { return crate::tray::sync(app) };
        dock(&dot, anchor(&dot));
        let _ = dot.show();
    }
    crate::tray::sync(app);
}

state_command!(capsule_set_state -> Result<(), String>, |state, capsule_state: String| {
    reject_if!(!matches!(capsule_state.as_str(), "idle" | "active" | "popup"), format!("未知胶囊状态 {capsule_state}"));
    state.core.lock().capsule_state = capsule_state;
    Ok(())
});

window_commands! {
    panel_open(app, mode: Option<String>) => show_panel_mode(&app, mode.as_deref().unwrap_or("popup"));
    panel_close(app) => close(&app);
    capsule_hide(app) => set_hidden(&app, true);
    capsule_show(app) => set_hidden(&app, false);
    settings_open(app, section: Option<String>) => {
        let Some(w) = app.get_webview_window("settings") else {return};
        let _ = w.unminimize();
        let _ = w.center();
        let _ = w.show();
        let _ = w.set_focus();
        when!(section.as_deref() == Some("codex") => _ = app.emit_to("settings", "settings:codex", ()));
        when!(section.as_deref() == Some("handoff") => _ = app.emit_to("settings", "settings:handoff", ()));
        when!(section.as_deref() == Some("qqbot") => _ = app.emit_to("settings", "settings:qqbot", ()));
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_panels_can_target_a_card_and_retired_modes_are_ignored() {
        assert_eq!(panel_payload("active", Some("review-7")), Some(json!({"mode":"active", "cardId":"review-7"})));
        assert_eq!(panel_payload("active", None), Some(json!({"mode":"active", "cardId":null})));
        for id in [None, Some("review-7")] {
            assert_eq!(panel_payload("popup", id), Some(json!({"mode":"popup", "cardId":null})));
            assert_eq!(panel_payload("practice", id), None);
            assert_eq!(panel_payload("unknown", id), None);
        }
    }

    #[test]
    fn startup_waits_for_state_and_preserves_requested_windows() {
        let mut windows = [
            WindowConfig { label: DOT.into(), ..Default::default() },
            WindowConfig { label: "manual".into(), create: false, ..Default::default() },
            WindowConfig { label: PANEL.into(), visible: false, ..Default::default() },
            WindowConfig { label: "settings".into(), url: tauri::WebviewUrl::App("index.html#qqbot".into()), ..Default::default() },
        ];
        let startup = defer_startup(&mut windows);
        assert!(windows.iter().all(|w| !w.create));
        assert_eq!(startup.iter().map(|w| w.label.as_str()).collect_vec(), [DOT, PANEL, "settings"]);
        assert!(!startup[1].visible);
        assert_eq!(startup[2].url, windows[3].url);
        assert!(defer_startup(&mut windows).is_empty());
    }

    fn area(x: i64, y: i64, w: i64, h: i64) -> WorkArea {
        WorkArea { x, y, w, h }
    }

    /// 现场复现:拔屏后遗留的 dockX=2358 落在 1707 宽的单屏之外
    #[test]
    fn off_screen_dock_is_pulled_back_inside_the_monitor() {
        let areas = [area(0, 0, 1707, 1067)];
        let (x, y) = pick_dock(&areas, 2358, 860, 72, 72);
        assert_eq!(x, 1707 - 72, "应贴到右缘内侧,保证圆点完整可见");
        assert_eq!(y, 860, "纵向本就合规,不得被改动");
    }

    #[test]
    fn visible_dock_is_left_untouched() {
        let areas = [area(0, 0, 1920, 1080)];
        assert_eq!(pick_dock(&areas, 1848, 512, 48, 48), (1848, 512));
    }

    #[test]
    fn negative_and_over_bottom_coords_are_clamped() {
        let areas = [area(0, 0, 1920, 1080)];
        assert_eq!(pick_dock(&areas, -400, -20, 48, 48), (0, 0));
        assert_eq!(pick_dock(&areas, 900, 5000, 48, 48), (900, 1080 - 48));
    }

    /// 多屏时回到"最近的那块",而不是随机挑一块(副屏在负 X 方向很常见)
    #[test]
    fn nearest_monitor_wins_on_multi_monitor_rigs() {
        let areas = [area(0, 0, 1920, 1080), area(-1920, 0, 1920, 1200)];
        let (x, y) = pick_dock(&areas, -3000, 700, 48, 48);
        assert_eq!((x, y), (-1920, 700), "应吸附到副屏左缘");
        let (x2, y2) = pick_dock(&areas, 4000, 700, 48, 48);
        assert_eq!((x2, y2), (1920 - 48, 700), "主屏侧出界则吸附主屏右缘");
    }

    /// 拔屏 + 高 DPI:圆点物理尺寸可能大于新工作区,仍须给出可见(左上对齐)结果而非 panic
    #[test]
    fn dot_larger_than_work_area_does_not_panic_or_disappear() {
        let areas = [area(0, 0, 640, 480)];
        let (x, y) = pick_dock(&areas, 5000, 5000, 800, 800);
        assert_eq!((x, y), (0, 0));
    }

    /// 面板实测现场:物理 2560 宽屏上被拖到 (2131,377),516×678 的窗口右缘出界 87px
    #[test]
    fn partially_off_screen_window_is_pulled_fully_into_view() {
        let areas = [area(0, 0, 2560, 1600)];
        let (x, y) = pick_dock(&areas, 2131, 377, 516, 678);
        assert_eq!((x, y), (2560 - 516, 377), "右缘出界应贴回右缘,纵向不动");
        // 幂等:纠正后的位置再量一次必须已合法(否则 Moved 回调会来回抖动)
        assert_eq!(pick_dock(&areas, x, y, 516, 678), (x, y));
    }

    #[test]
    fn empty_monitor_list_leaves_coordinate_alone() {
        assert_eq!(pick_dock(&[], 2358, 860, 72, 72), (2358, 860));
    }

    #[test]
    fn snap_uses_actual_work_area_and_copes_with_extreme_saved_coordinates() {
        let m = area(-1600, 40, 1600, 860);
        assert_eq!(m.fit((-65, 65), (48, 48), 0, SNAP), (-48, 65));
        assert_eq!(m.fit((-117, 840), (48, 48), 0, SNAP), (-117, 852));
        assert_eq!(m.fit((-1, 0), (344, 452), 8, 0), (-352, 48));
        assert_eq!(m.fit((20, 100), (2000, 1200), 8, 0), (-1600, 40));
        assert_eq!(pick_dock(&[m], i64::MIN, i64::MAX, 48, 48), (-1600, 852));
    }

    #[test]
    fn straddling_dock_chooses_the_smaller_move() {
        let areas = [area(0, 0, 1600, 900), area(1600, 0, 1600, 900)];
        assert_eq!(pick_dock(&areas, 1590, 30, 50, 50), (1600, 30));
        assert_eq!(pick_dock(&areas, 1551, 30, 50, 50), (1550, 30));
    }
}
