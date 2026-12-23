//! The controller side of main/main.js: the Guide / PS button (from the
//! helper) and its keyboard shortcut, the Create button (capture menu),
//! controller buttons for the overlay, controller passthrough (HidHide +
//! libVIIPER), DualSense info, and the Switch emulator's players.

use crate::util::{now_ms, send, send_to, truthy};
use crate::{emulators, emus, games, launcher, library, obs, overlay, setting};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};

#[derive(Default)]
pub struct ControllerState {
    /// Games get a virtual DualSense the launcher feeds from the real one.
    pub enabled: AtomicBool,
    pub state: Mutex<Value>,
    /// Passthrough just went off and the launcher window doesn't see the
    /// controller again yet, so it keeps getting it through the helper.
    pub fallback: AtomicBool,
    /// It is being switched on at startup; the launcher window reads the
    /// controller through the helper meanwhile.
    pub starting: AtomicBool,
    want: Mutex<Option<bool>>,
    last_mute: Mutex<Option<bool>>,
    applied_emulation: Mutex<Option<Value>>,
    launching_pad: Mutex<Option<(String, i64)>>,
    last_guide: AtomicI64,
    last_share: AtomicI64,
    last_mute_btn: AtomicI64,
    steam_guard_gen: AtomicU64,
    steam_guard_until: AtomicI64,
    steam_topmost: AtomicBool,
    dualsense: Mutex<Value>,
    ds4_pads: Mutex<Vec<Value>>,
}

fn reads_pad(app: &AppHandle) -> bool {
    let c = &launcher(app).controller;
    c.enabled.load(Ordering::SeqCst) || c.fallback.load(Ordering::SeqCst) || c.starting.load(Ordering::SeqCst)
}

fn main_active(app: &AppHandle) -> bool {
    games::main_focused(app) && !games::main_minimized(app)
}

/// Unsolicited helper events.
pub fn on_helper_event(app: &AppHandle, event: &str, msg: Value) {
    match event {
        "guide" => on_guide(app),
        "mute" => on_mute(app),
        "share" => {
            if setting(app, "captureCreateButton") != false {
                on_share(app);
            }
        }
        "pad" => {
            let Some(action) = msg.get("action").filter(|a| truthy(a)) else { return };
            let payload = json!({ "action": action, "repeat": truthy(&msg["repeat"]), "kind": msg["kind"], "hd": truthy(&msg["hd"]), "analog": truthy(&msg["analog"]) });
            // (Its window going, playing the wave back to Home: the launcher's.)
            if overlay::visible(app) && !overlay::leaving(app) {
                send_to(app, "overlay", "pad:action", payload);
            } else if reads_pad(app) && main_active(app) {
                // With controller passthrough the launcher reads the real
                // controller through the helper too (the virtual one is muted
                // while it is in front).
                send_to(app, "main", "pad:action", payload);
            }
        }
        // The right stick (the pointer on the setup's SteamGridDB page), the same way.
        "stick" => {
            if overlay::visible(app) && !overlay::leaving(app) {
                return;
            }
            if reads_pad(app) && main_active(app) {
                send_to(app, "main", "pad:stick", json!({ "x": msg["x"], "y": msg["y"] }));
            }
        }
        "passthrough" => {
            let next = msg["state"].clone();
            let prev = {
                let l = launcher(app);
                let mut g = l.controller.state.lock().unwrap();
                let old = g.clone();
                *g = next.clone();
                old
            };
            let prev_slot = prev["xboxSlot"].as_i64().unwrap_or(-1);
            let next_slot = next["xboxSlot"].as_i64().unwrap_or(-1);
            let prev_reclaim = truthy(&prev["xboxReclaiming"]);
            let next_reclaim = truthy(&next["xboxReclaiming"]);
            let is_x360 = next["xboxOutput"].as_str() == Some("xbox360");
            if !prev_reclaim && next_reclaim && prev_slot != 0 {
                send(
                    app,
                    "notify",
                    json!({
                        "title": "Player 1 slot reserved",
                        "body": "Reconnect your Xbox controller now to bind it to Player 1.",
                        "icon": "gamepad",
                        "kind": "controller"
                    }),
                );
            } else if is_x360 && next_slot > 0 && prev_slot <= 0 {
                send(
                    app,
                    "notify",
                    json!({
                        "title": format!("Virtual Xbox controller is in Player {}", next_slot + 1),
                        "body": "Unplug and reconnect your Xbox controller once to move it to Player 1, or switch Virtual Controller to DualShock 4.",
                        "icon": "gamepad",
                        "kind": "controller"
                    }),
                );
            } else if is_x360 && next_slot == 0 && (prev_slot > 0 || prev_reclaim) {
                send(
                    app,
                    "notify",
                    json!({
                        "title": "Virtual Xbox controller is now Player 1",
                        "body": "Ready for games with Xbox prompts and custom layouts.",
                        "icon": "gamepad",
                        "kind": "controller"
                    }),
                );
            }
            send(app, "passthrough:state", next);
        }
        // DualSense / Xbox info from syshelper, merged with DS4 battery info from Rust.
        "dualsense" => {
            let pads = if msg["pads"].is_array() { msg["pads"].clone() } else { json!([]) };
            *launcher(app).controller.dualsense.lock().unwrap() = pads;
            send(app, "dualsense:state", merged_pads(app));
        }
        _ => {}
    }
}

/// DualSense dedicated Mute button: toggles Discord microphone mute.
pub fn on_mute(app: &AppHandle) {
    let c = &launcher(app).controller;
    let now = now_ms();
    if now - c.last_mute_btn.load(Ordering::SeqCst) < 250 {
        return;
    }
    c.last_mute_btn.store(now, Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        crate::discord::toggle_mute(&app).await;
    });
}

/// Sync the DualSense's physical orange Mute LED with Discord's mute state.
pub fn set_mute_led(app: &AppHandle, muted: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let sys = launcher(&app).system.clone();
        let _ = sys.request("padMuteLed", json!({ "value": muted }), 1500).await;
    });
}

#[derive(Debug, PartialEq, Eq)]
enum GuideAction {
    CloseOverlay,
    ToggleLauncherMenu { suppress_steam: bool, restore_launcher: bool },
    ShowLauncherOnly,
    ShowOverlay,
}

#[allow(clippy::too_many_arguments)]
fn decide_guide_action(
    overlay_visible: bool,
    overlay_enabled: bool,
    launcher_in_front: bool,
    has_session: bool,
    fg_is_steam: bool,
    main_visible_not_iconic: bool,
    recent_main_focus: bool,
    manage_steam: bool,
) -> GuideAction {
    if overlay_visible {
        return GuideAction::CloseOverlay;
    }
    if launcher_in_front {
        return GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: false };
    }
    if !has_session && fg_is_steam && (recent_main_focus || main_visible_not_iconic || manage_steam) {
        return GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: true };
    }
    if !has_session && recent_main_focus && main_visible_not_iconic {
        return GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: true };
    }
    if !overlay_enabled {
        return GuideAction::ShowLauncherOnly;
    }
    GuideAction::ShowOverlay
}

enum SteamGuardTarget {
    Launcher,
    Game(Option<isize>),
}

/// True while a recent PS/Guide press is actively shielding against Steam popups.
pub fn steam_guard_active(app: &AppHandle) -> bool {
    now_ms() <= launcher(app).controller.steam_guard_until.load(Ordering::SeqCst)
}

/// True while the anti-flash guard is intentionally holding the main launcher topmost.
pub fn steam_topmost_active(app: &AppHandle) -> bool {
    launcher(app).controller.steam_topmost.load(Ordering::SeqCst)
}

/// Suppresses Steam desktop / Big Picture popups triggered by the PS/Guide button
/// for ~2.1 s after a press, keeping focus on the launcher or active game.
fn spawn_steam_popup_guard(app: AppHandle, target: SteamGuardTarget) {
    let c = &launcher(&app).controller;
    let gen = c.steam_guard_gen.fetch_add(1, Ordering::SeqCst) + 1;
    c.steam_guard_until.store(now_ms() + 2500, Ordering::SeqCst);
    let game_hwnd = match target {
        SteamGuardTarget::Game(h) => h,
        SteamGuardTarget::Launcher => None,
    };
    let is_launcher = matches!(target, SteamGuardTarget::Launcher);
    let main_h = if is_launcher { games::main_hwnd(&app) } else { 0 };

    // Briefly hold the launcher topmost so Steam restores behind it instead of flashing on top.
    if is_launcher && main_h != 0 {
        c.steam_topmost.store(true, Ordering::SeqCst);
        crate::winapi::set_topmost(main_h, true);
        crate::winapi::move_top(main_h);
    } else if c.steam_topmost.swap(false, Ordering::SeqCst) {
        let mh = games::main_hwnd(&app);
        if mh != 0 && !games::keep_main_topmost(&app) {
            crate::winapi::set_topmost(mh, false);
        }
    }

    // Immediate pass before Steam finishes raising its window.
    for sh in crate::winapi::steam_client_windows() {
        if Some(sh) != game_hwnd {
            crate::winapi::minimize_steam_window(sh);
        }
    }

    tauri::async_runtime::spawn(async move {
        let mut released_topmost = !(is_launcher && main_h != 0);
        let release_topmost = |a: &AppHandle, flag: &mut bool| {
            if !*flag {
                *flag = true;
                let c = &launcher(a).controller;
                if c.steam_guard_gen.load(Ordering::SeqCst) == gen {
                    c.steam_topmost.store(false, Ordering::SeqCst);
                    if !games::keep_main_topmost(a) {
                        crate::winapi::set_topmost(main_h, false);
                    }
                }
            }
        };

        for tick in 0..56u32 {
            if tick > 0 {
                let delay = if tick <= 30 { 20 } else { 60 };
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if launcher(&app).controller.steam_guard_gen.load(Ordering::SeqCst) != gen {
                return;
            }
            if is_launcher && overlay::visible(&app) {
                release_topmost(&app, &mut released_topmost);
                return;
            }
            let steam_wins = tokio::task::spawn_blocking(crate::winapi::steam_client_windows)
                .await
                .unwrap_or_default();
            if launcher(&app).controller.steam_guard_gen.load(Ordering::SeqCst) != gen {
                return;
            }
            let mut popped = false;
            for sh in steam_wins {
                if Some(sh) != game_hwnd {
                    crate::winapi::minimize_steam_window(sh);
                    popped = true;
                }
            }
            let fg = crate::winapi::foreground_hwnd();
            let steam_fg = fg != 0 && crate::winapi::is_steam_client_window(fg) && Some(fg) != game_hwnd;
            if popped || steam_fg {
                if is_launcher {
                    if !games::launcher_in_front(&app) {
                        games::show_launcher(&app, None).await;
                    }
                } else if !overlay::visible(&app) {
                    if let Some(gh) = game_hwnd.filter(|&h| h != 0 && crate::winapi::is_window(h)) {
                        let sys = launcher(&app).system.clone();
                        let _ = sys.focus_window(gh).await;
                    }
                }
            }
            if tick == 35 {
                release_topmost(&app, &mut released_topmost);
            }
        }
        release_topmost(&app, &mut released_topmost);
    });
}

/// Guide / PS button and Ctrl+Alt+Home.
pub fn on_guide(app: &AppHandle) {
    let c = &launcher(app).controller;
    let now = now_ms();
    if now - c.last_guide.load(Ordering::SeqCst) < 250 {
        return;
    }
    c.last_guide.store(now, Ordering::SeqCst);

    let l = launcher(app);
    let overlay_visible = overlay::visible(app);
    let overlay_enabled = setting(app, "overlay") != false;
    let launcher_in_front = games::launcher_in_front(app);
    let has_session = !l.monitor.is_empty() || crate::cloudgaming::any_running();
    let fg = crate::winapi::foreground_hwnd();
    let fg_is_steam = fg != 0 && crate::winapi::is_steam_client_window(fg);
    let main_visible = games::main_visible_not_iconic(app);
    let recent_focus = games::recently_focused_main(app, 2500);
    let manage_steam = setting(app, "manageSteam") != false;

    match decide_guide_action(
        overlay_visible,
        overlay_enabled,
        launcher_in_front,
        has_session,
        fg_is_steam,
        main_visible,
        recent_focus,
        manage_steam,
    ) {
        GuideAction::CloseOverlay => {
            let game_h = overlay::game_window(app)
                .map(|h| h as isize)
                .filter(|&h| h != 0 && !crate::winapi::is_steam_client_window(h))
                .or_else(|| overlay::active_session_hwnd(app));
            overlay::request_close(app);
            spawn_steam_popup_guard(app.clone(), SteamGuardTarget::Game(game_h));
        }
        GuideAction::ToggleLauncherMenu { suppress_steam, restore_launcher } => {
            if suppress_steam {
                spawn_steam_popup_guard(app.clone(), SteamGuardTarget::Launcher);
            }
            if restore_launcher {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    games::show_launcher(&app, None).await;
                    send_to(&app, "main", "pad:action", "guide");
                });
            } else {
                send_to(app, "main", "pad:action", "guide");
            }
        }
        GuideAction::ShowLauncherOnly => {
            spawn_steam_popup_guard(app.clone(), SteamGuardTarget::Launcher);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                games::show_launcher(&app, None).await;
            });
        }
        GuideAction::ShowOverlay => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let running = launcher(&app).monitor.list();
                let cloud = crate::cloudgaming::running_list();
                overlay::show(&app, json!({ "running": running, "cloudRunning": cloud })).await;
            });
        }
    }
}

/// Captures: the Create button opens the capture menu, a bar over the game
/// (Save Recent Gameplay, Take Screenshot, Start Recording…). Unlike the
/// quick menu it never pauses the game.
pub fn on_share(app: &AppHandle) {
    let c = &launcher(app).controller;
    let now = now_ms();
    if now - c.last_share.load(Ordering::SeqCst) < 300 {
        return;
    }
    c.last_share.store(now, Ordering::SeqCst);
    if setting(app, "captureCreateButton") == false {
        return;
    }
    if overlay::visible(app) {
        if overlay::mode(app) == "capture" {
            overlay::request_close(app);
        }
        return;
    }
    let l = launcher(app);
    if l.monitor.is_empty() && !crate::cloudgaming::any_running() {
        return; // only games and cloud gaming sessions are captured
    }
    let info = json!({
        "mode": "capture",
        "running": l.monitor.list(),
        "cloudRunning": crate::cloudgaming::running_list(),
        "capture": obs::public_state(app)
    });
    let app = app.clone();
    tauri::async_runtime::spawn(async move { overlay::show(&app, info).await });
}

/// While enabled, the Create button belongs to the capture menu (native
/// screenshots work even without OBS).
pub fn apply_capture_button(app: &AppHandle) {
    let l = launcher(app);
    // Remembered so a restarted helper gets it again.
    let on = setting(app, "captureCreateButton") != false;
    l.system.capture_button.store(on, Ordering::SeqCst);
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("captureButton", json!({ "value": on }), 8000).await;
    });
}

pub fn guide_hotkey() -> Shortcut {
    Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::Home)
}

pub fn share_hotkey() -> Shortcut {
    Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::End)
}

/// Ctrl+Alt+Home opens the quick menu, Ctrl+Alt+End the capture menu.
pub fn apply_hotkey(app: &AppHandle) {
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    if setting(app, "overlayHotkey") != false {
        let _ = gs.register(guide_hotkey());
        let _ = gs.register(share_hotkey());
    }
}

/* ---------------- Controller passthrough (HidHide + libVIIPER) ----------------
   Games get a virtual DualSense that the launcher feeds from the real one (the
   helper makes it with libVIIPER, see main/native/syshelper.cs). Whenever the
   launcher or the quick menu is in front it is muted, so the game can't react
   to the menu's button presses. */

/// A running game set to use the real controller (DualSense features):
/// passthrough is off meanwhile.
fn real_controller_game(app: &AppHandle) -> Option<Value> {
    let list = launcher(app).monitor.list();
    list.as_array()?.iter().filter_map(|r| r["id"].as_str()).filter_map(|id| library::find(app, id)).find(|g| g["controllerMode"] == "real")
}

/// What the virtual controller is: the running game's own choice (Options ›
/// Emulated Controller), else Settings › Controllers. A game being started
/// counts already, so its controller is in place before it looks for one.
fn controller_game(app: &AppHandle) -> Option<Value> {
    let l = launcher(app);
    let mut running: Vec<(String, i64)> = l.monitor.list().as_array().map(|a| a.iter().map(|r| (r["id"].as_str().unwrap_or("").to_string(), r["since"].as_i64().unwrap_or(0))).collect()).unwrap_or_default();
    running.sort_by_key(|(_, since)| -since);
    for (id, _) in running {
        if let Some(g) = library::find(app, &id) {
            return Some(g);
        }
    }
    let launching = l.controller.launching_pad.lock().unwrap().clone();
    if let Some((id, until)) = launching {
        if now_ms() < until {
            return library::find(app, &id);
        }
    }
    None
}

fn mode_for(app: &AppHandle, game: &Value) -> String {
    game["padEmulation"].as_str().filter(|m| ["dualsense", "dualshock4", "xbox360"].contains(m)).map(str::to_string)
        .unwrap_or_else(|| setting(app, "passthroughEmulation").as_str().filter(|s| !s.is_empty()).unwrap_or("dualsense").to_string())
}

pub fn emulation_for(app: &AppHandle) -> String {
    mode_for(app, &controller_game(app).unwrap_or_default())
}

fn active_layouts(all: &Value, id: Option<&str>) -> Value {
    let game = id.and_then(|key| all["games"].get(key));
    let family = |key: &str| game.and_then(|g| g.get(key)).filter(|v| v.is_object()).unwrap_or(&all[key]);
    json!({ "ps": family("ps"), "xbox": family("xbox") })
}

fn pad_config(app: &AppHandle) -> Value {
    let g = controller_game(app).unwrap_or_default();
    let layouts = active_layouts(&setting(app, "padLayouts"), g["id"].as_str());
    json!({ "mode": mode_for(app, &g), "layouts": layouts })
}

pub fn diagnostic_layouts(app: &AppHandle) -> Value {
    let game = controller_game(app).unwrap_or_default();
    let all = setting(app, "padLayouts");
    let id = game["id"].as_str();
    let mut layouts = active_layouts(&all, id);
    for family in ["ps", "xbox"] {
        if layouts[family].is_object() {
            layouts[family]["perGame"] = json!(id.is_some_and(|k| all["games"][k][family].is_object()));
        }
    }
    json!({ "layouts": layouts, "realOverride": real_controller_game(app).is_some(), "requestedMode": mode_for(app, &game) })
}

#[test]
fn controller_layouts_follow_game_and_physical_family() {
    let all = json!({
        "ps": { "left": { "inner": 3 } },
        "xbox": { "left": { "inner": 6 } },
        "games": { "a": { "ps": { "disabled": true } }, "b": { "xbox": {} } }
    });
    let defaults = active_layouts(&all, None);
    assert_eq!(defaults, active_layouts(&all, Some("other")));
    assert_eq!(active_layouts(&all, Some("a")), json!({"ps":{"disabled":true}, "xbox":all["xbox"]}));
    assert_eq!(active_layouts(&all, Some("b")), json!({"ps":all["ps"], "xbox":{}}));
    assert_eq!(active_layouts(&Value::Null, Some("a")), json!({"ps":null,"xbox":null}));
}

/// A game is being started: its controller choice counts for 90 s.
pub fn note_launching(app: &AppHandle, id: &str) {
    *launcher(app).controller.launching_pad.lock().unwrap() = Some((id.to_string(), now_ms() + 90000));
}

/// Drop a failed or finished game's override during the 90 s startup grace period.
pub fn clear_launching(app: &AppHandle, id: &str) {
    let l = launcher(app);
    let mut pad = l.controller.launching_pad.lock().unwrap();
    if pad.as_ref().is_some_and(|(game, _)| game == id) {
        *pad = None;
        drop(pad);
        apply_emulation(app);
    }
}

pub fn apply_emulation(app: &AppHandle) {
    let l = launcher(app);
    let config = pad_config(app);
    if let Some(a) = l.system.passthrough_args.lock().unwrap().as_mut() {
        a["mode"] = config["mode"].clone();
        a["layouts"] = config["layouts"].clone();
    }
    if !l.controller.enabled.load(Ordering::SeqCst) {
        return;
    }
    {
        let mut applied = l.controller.applied_emulation.lock().unwrap();
        if applied.as_ref() == Some(&config) {
            return;
        }
        *applied = Some(config.clone());
    }
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("passthroughConfig", config, 8000).await;
    });
}

/// At startup, right away (see main.rs).
pub fn start_passthrough(app: &AppHandle) {
    let l = launcher(app);
    if truthy(&setting(app, "controllerPassthrough")) {
        l.controller.starting.store(true, Ordering::SeqCst);
        let sys = l.system.clone();
        tauri::async_runtime::spawn(async move { sys.keep_pad_forward(true).await });
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        apply_passthrough(&app, true).await;
    });
}

pub async fn apply_passthrough(app: &AppHandle, force: bool) -> Value {
    let l = launcher(app);
    let on = truthy(&setting(app, "controllerPassthrough"));
    let real = if on { real_controller_game(app) } else { None };
    let want = on && real.is_none();
    {
        let mut prev = l.controller.want.lock().unwrap();
        if !force && *prev == Some(want) {
            drop(prev);
            apply_emulation(app);
            return l.controller.state.lock().unwrap().clone();
        }
        *prev = Some(want);
    }
    let rate = |k: &str| crate::util::num(&setting(app, k)) as i64;
    let config = pad_config(app);
    let args = json!({ "value": want, "mode": config["mode"], "layouts": config["layouts"], "rateUsb": rate("padRateUsb"), "rateBt": rate("padRateBt"), "gain": vibration_gain(app) });
    *l.controller.applied_emulation.lock().unwrap() = Some(config);
    *l.system.passthrough_args.lock().unwrap() = want.then(|| args.clone());
    let mut st = l.system.request("passthrough", args, 15000).await.unwrap_or_else(|e| json!({ "enabled": false, "error": e }));
    if let Some(g) = real {
        if let Value::Object(m) = &mut st {
            m.insert("realGame".into(), g["name"].clone());
        }
    }
    let enabled = truthy(&st["enabled"]);
    l.controller.enabled.store(enabled, Ordering::SeqCst);
    if enabled { apply_emulation(app); }
    *l.controller.state.lock().unwrap() = st.clone();
    l.controller.starting.store(false, Ordering::SeqCst);
    l.system.keep_pad_forward(enabled || l.controller.fallback.load(Ordering::SeqCst)).await;
    send(app, "passthrough:state", st.clone());
    *l.controller.last_mute.lock().unwrap() = None;
    update_passthrough_mute(app);
    st
}

/// The virtual controller goes quiet while the launcher or the quick menu is in front.
pub fn update_passthrough_mute(app: &AppHandle) {
    let l = launcher(app);
    if !l.controller.enabled.load(Ordering::SeqCst) {
        return;
    }
    let muted = overlay::visible(app) || main_active(app);
    {
        let mut last = l.controller.last_mute.lock().unwrap();
        if *last == Some(muted) {
            return;
        }
        *last = Some(muted);
    }
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("passthroughMute", json!({ "value": muted }), 8000).await;
    });
}

/// Settings › Accessories › Controllers › Vibration Intensity, as a gain (the
/// PS5's Strong / Medium / Weak). The launcher's menus scale their own
/// haptics and rumble by it; with controller passthrough the helper scales
/// the games' haptics and rumble on the real pad too.
pub fn vibration_gain(app: &AppHandle) -> f64 {
    match setting(app, "vibrationIntensity").as_str() {
        Some("strong") => 1.0,
        Some("medium") => 0.6,
        _ => 0.3,
    }
}

pub fn apply_gain(app: &AppHandle) {
    let l = launcher(app);
    let gain = vibration_gain(app);
    if let Some(a) = l.system.passthrough_args.lock().unwrap().as_mut() {
        a["gain"] = json!(gain);
    }
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("padGain", json!({ "value": gain }), 8000).await;
    });
}

/// HidHide and VIIPER's driver (usbip-win2) are both installed: what Block
/// Controller in Games needs.
pub fn blocking_drivers_installed() -> bool {
    let hklm = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE);
    ["HidHide", "usbip2_ude"].iter().all(|s| hklm.open_subkey(format!(r"SYSTEM\CurrentControlSet\Services\{s}")).is_ok())
}

/// Pad rates changed in Settings.
pub fn apply_rates(app: &AppHandle) {
    let l = launcher(app);
    let usb = crate::util::num(&setting(app, "padRateUsb")) as i64;
    let bt = crate::util::num(&setting(app, "padRateBt")) as i64;
    if let Some(a) = l.system.passthrough_args.lock().unwrap().as_mut() {
        a["rateUsb"] = json!(usb);
        a["rateBt"] = json!(bt);
    }
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("passthroughRate", json!({ "usb": usb, "bt": bt }), 8000).await;
    });
}

/// live: straight from the helper (its output counters), not the last state it announced.
pub async fn status(app: &AppHandle, live: bool) -> Value {
    let st = launcher(app).controller.state.lock().unwrap().clone();
    if !live && truthy(&st) {
        return st;
    }
    launcher(app).system.request("passthroughStatus", json!({}), 3000).await.unwrap_or(Value::Null)
}

pub async fn set_fallback(app: &AppHandle, on: bool) {
    let l = launcher(app);
    l.controller.fallback.store(on, Ordering::SeqCst);
    let keep = l.controller.enabled.load(Ordering::SeqCst) || on;
    l.system.keep_pad_forward(keep).await;
}

fn merge_pad_lists(helper_pads: &Value, ds4_pads: &[Value]) -> Value {
    let mut out: Vec<Value> = helper_pads.as_array().cloned().unwrap_or_default();
    let seen: std::collections::HashSet<String> = out
        .iter()
        .filter_map(|p| p["path"].as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    for p in ds4_pads {
        let key = p["path"].as_str().unwrap_or("").to_ascii_lowercase();
        if key.is_empty() || !seen.contains(&key) {
            out.push(p.clone());
        }
    }
    Value::Array(out)
}

fn merged_pads(app: &AppHandle) -> Value {
    let c = &launcher(app).controller;
    let helper = c.dualsense.lock().unwrap().clone();
    let ds4 = c.ds4_pads.lock().unwrap().clone();
    merge_pad_lists(&helper, &ds4)
}

/// Update DS4 battery entries and emit merged `dualsense:state` only on change.
pub fn set_ds4_pads(app: &AppHandle, pads: Vec<Value>) {
    let changed = {
        let l = launcher(app);
        let mut guard = l.controller.ds4_pads.lock().unwrap();
        if *guard == pads {
            false
        } else {
            *guard = pads;
            true
        }
    };
    if changed {
        send(app, "dualsense:state", merged_pads(app));
    }
}

/// refresh: read firmware and MAC from the controllers again.
pub async fn dualsense_info(app: &AppHandle, refresh: bool) -> Value {
    let l = launcher(app);
    let cur = l.controller.dualsense.lock().unwrap().clone();
    let ds4_empty = l.controller.ds4_pads.lock().unwrap().is_empty();
    let need_helper = refresh || cur.as_array().is_none_or(|a| a.is_empty());
    if need_helper {
        let got = l.system.request("dualsenseInfo", json!({ "refresh": refresh }), 5000).await.ok().filter(truthy);
        let v = got.unwrap_or(if cur.is_null() { json!([]) } else { cur });
        *l.controller.dualsense.lock().unwrap() = v;
    }
    if refresh || ds4_empty {
        crate::ds4_battery::refresh_now(app).await;
    }
    merged_pads(app)
}

#[test]
fn merge_pad_lists_combines_helper_and_ds4_without_duplicates() {
    let helper = json!([
        { "path": r"\\?\hid#ds-1", "model": "dualsense", "battery": 80 },
        { "model": "xbox", "name": "Xbox Wireless Controller", "battery": 60 }
    ]);
    let ds4 = vec![
        json!({ "path": r"\\?\HID#DS-1", "model": "dualshock4", "battery": 50 }),
        json!({ "path": r"\\?\hid#ds4-1", "model": "dualshock4", "battery": 95 }),
    ];
    let merged = merge_pad_lists(&helper, &ds4);
    let arr = merged.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["model"], "dualsense");
    assert_eq!(arr[1]["model"], "xbox");
    assert_eq!(arr[2]["path"], r"\\?\hid#ds4-1");
}

/* ---------------- Switch emulator players ---------------- */

/// Right before a Switch game starts: the players get the controllers chosen
/// in Settings › Library › Emulators, as the emulator will see them (with
/// controller passthrough, the launcher's virtual pads). Returns a note for
/// players whose controller isn't there.
pub async fn apply_switch_players(app: &AppHandle, g: &Value) -> Result<Option<String>, String> {
    let platform = g["platform"].as_str().unwrap_or("");
    let conf = setting(app, "emulators")[platform].clone();
    let exe = conf["exe"].as_str().unwrap_or("").to_string();
    if exe.is_empty() {
        return Ok(None);
    }
    let wanted = conf["players"].as_array().cloned().unwrap_or_default();
    if !wanted.iter().any(truthy) {
        return Ok(None);
    }
    let info = emulators::detect_switch(&exe).await;
    let Some(user_dir) = info["userDir"].as_str().filter(|d| !d.is_empty()).map(str::to_string) else { return Ok(None) };
    // Running already: it would write its own settings back over these when it closes.
    let base = crate::util::basename(&exe);
    if crate::winapi::processes().iter().any(|(_, _, n)| n.eq_ignore_ascii_case(&base)) {
        return Ok(Some("The emulator was already open, so its players weren’t changed.".into()));
    }
    let l = launcher(app);
    let pads = emulators::describe_pads(&l.system.request("gamepads", json!({}), 4000).await.unwrap_or(json!([])));
    let pass = (truthy(&setting(app, "controllerPassthrough")) && l.controller.enabled.load(Ordering::SeqCst) && g["controllerMode"] != "real").then(|| emulation_for(app));
    let mut players = serde_json::Map::new();
    let mut ports: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    let mut missing = 0;
    for (n, w) in wanted.iter().enumerate() {
        if !truthy(w) {
            continue;
        }
        if w == "off" {
            players.insert(n.to_string(), json!("off"));
            continue;
        }
        let Some(pad) = pads.as_array().and_then(|a| a.iter().find(|p| p["id"] == w["id"])) else {
            missing += 1;
            continue;
        };
        let guid = emulators::eden_guid(pad, pass.as_deref());
        let port = ports.get(&guid).copied().unwrap_or(0);
        ports.insert(guid.clone(), port + 1);
        players.insert(n.to_string(), json!({ "guid": guid, "port": port }));
    }
    emulators::write_switch_players(&user_dir, &Value::Object(players)).await?;
    Ok((missing > 0).then(|| "A player’s controller isn’t connected, so the emulator’s own setting is used for that player.".to_string()))
}

/// Right before a game of one of the other emulators (emus.rs) starts: Kyty
/// gets its start script, and the players get the controllers chosen in the
/// emulator's page, as the emulator will see them (XInput slots, PlayStation
/// pads by number, SDL's order). Returns a note to show, if any.
pub async fn prepare_emu_launch(app: &AppHandle, g: &Value) -> Result<Option<String>, String> {
    let id = g["emu"].as_str().unwrap_or("").to_string();
    let conf = setting(app, "emulators")[&id].clone();
    let exe = conf["exe"].as_str().unwrap_or("").to_string();
    if exe.is_empty() {
        return Ok(None);
    }
    if id == "kyty" {
        let dir = g["path"].as_str().unwrap_or("").to_string();
        let (e, c) = (exe.clone(), conf.clone());
        tauri::async_runtime::spawn_blocking(move || emus::write_kyty_script(&e, &c, &dir)).await.map_err(|e| e.to_string())??;
    }
    let max = emus::max_players(&id);
    let wanted = conf["players"].as_array().cloned().unwrap_or_default();
    if max == 0 || !wanted.iter().take(max).any(truthy) {
        return Ok(None);
    }
    let info = emus::detect(&id, &exe).await;
    let Some(user_dir) = info["userDir"].as_str().filter(|d| !d.is_empty()).map(str::to_string) else { return Ok(None) };
    let base = crate::util::basename(&exe);
    if crate::winapi::processes().iter().any(|(_, _, n)| n.eq_ignore_ascii_case(&base)) {
        return Ok(Some("The emulator was already open, so its players weren’t changed.".into()));
    }
    let l = launcher(app);
    let pads = emulators::describe_pads(&l.system.request("gamepads", json!({}), 4000).await.unwrap_or(json!([])));
    let pads = pads.as_array().cloned().unwrap_or_default();
    let pass = (truthy(&setting(app, "controllerPassthrough")) && l.controller.enabled.load(Ordering::SeqCst) && g["controllerMode"] != "real").then(|| emulation_for(app));
    // A DualShock 4 output uses HID even for a physical XInput controller.
    let seat_of = |i: usize| -> emus::Seat {
        let is_x = |p: &Value| match pass.as_deref() {
            Some("dualshock4") => false,
            Some("xbox360") => true,
            _ => p["kind"] != "ps",
        };
        let ps_kind = |p: &Value| -> &'static str {
            match pass.as_deref() {
                Some("dualshock4") => "dualshock4",
                Some(_) => "dualsense",
                None if matches!(crate::util::num(&p["pid"]) as u64, 0x0ce6 | 0x0df2) => "dualsense",
                None => "dualshock4",
            }
        };
        let p = &pads[i];
        let xinput = is_x(p);
        let kind = if xinput { "" } else { ps_kind(p) };
        let index = pads[..i].iter().filter(|q| is_x(q) == xinput && (xinput || ps_kind(q) == kind)).count();
        emus::Seat { xinput, ps: kind, index, sdl: i }
    };
    let mut players = Vec::new();
    let mut missing = 0;
    for (n, w) in wanted.iter().enumerate().take(max) {
        if !truthy(w) {
            continue;
        }
        if w == "off" {
            players.push((n, None));
            continue;
        }
        match pads.iter().position(|p| p["id"] == w["id"]) {
            Some(i) => players.push((n, Some(seat_of(i)))),
            None => missing += 1,
        }
    }
    let id2 = id.clone();
    tauri::async_runtime::spawn_blocking(move || emus::write_players(&id2, &user_dir, &players)).await.map_err(|e| e.to_string())??;
    Ok((missing > 0).then(|| "A player’s controller isn’t connected, so the emulator’s own setting is used for that player.".to_string()))
}

/// Wait helper used by others.
#[allow(dead_code)]
pub async fn sleep_ms(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_guide_action_keeps_focus_in_launcher_and_blocks_steam_hijack() {
        // 1. Overlay open always closes it.
        assert_eq!(
            decide_guide_action(true, true, false, true, true, true, true, true),
            GuideAction::CloseOverlay
        );
        // 2. Launcher in front toggles its own menu with Steam suppression.
        assert_eq!(
            decide_guide_action(false, true, true, false, false, true, true, true),
            GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: false }
        );
        // 3. No game running and Steam jumped to front while launcher was recently focused/visible.
        assert_eq!(
            decide_guide_action(false, true, false, false, true, true, true, false),
            GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: true }
        );
        // 4. No game running and Steam jumped to front with manageSteam enabled.
        assert_eq!(
            decide_guide_action(false, true, false, false, true, false, false, true),
            GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: true }
        );
        // 5. No game running, launcher visible and just lost focus (even to another window).
        assert_eq!(
            decide_guide_action(false, true, false, false, false, true, true, false),
            GuideAction::ToggleLauncherMenu { suppress_steam: true, restore_launcher: true }
        );
        // 6. Active game session opens the in-game overlay even if Steam briefly grabbed focus.
        assert_eq!(
            decide_guide_action(false, true, false, true, true, false, false, true),
            GuideAction::ShowOverlay
        );
        // 7. Active game session with overlay disabled brings the launcher forward.
        assert_eq!(
            decide_guide_action(false, false, false, true, false, false, false, true),
            GuideAction::ShowLauncherOnly
        );
    }
}
