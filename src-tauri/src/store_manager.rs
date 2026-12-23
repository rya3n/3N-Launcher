//! Managed lightweight lifecycle & RAM/CPU optimizer for Steam and Epic Games.
//!
//! - When `manageSteam` is enabled and Steam is not running, starts `steam.exe`
//!   silently with `-silent -nochatui -nofriendsui` and remembers it started it.
//! - Applies Windows Efficiency Mode (`EcoQoS`), lower priority, and working-set
//!   memory trimming via `syshelper.exe`'s `procQos` ONLY to `steamwebhelper.exe`
//!   and `EpicWebHelper.exe` (never touching `steam.exe`, `EpicGamesLauncher.exe`,
//!   games, DRM, or anti-cheat).
//! - On launcher exit, cleanly shuts down Steam (`steam.exe -shutdown`) or Epic
//!   Games (`taskkill /IM EpicGamesLauncher.exe` with fallback) ONLY if the 3N
//!   Launcher started them and no game or active store download is running.

use crate::{launcher, setting, winapi};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::Duration,
};
use tauri::AppHandle;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const STEAM_LIGHTWEIGHT_ARGS: &[&str] = &["-silent", "-nochatui", "-nofriendsui"];
pub const STEAM_LAUNCH_PREFIX: &str = "-silent -nochatui -nofriendsui";

static STARTED_STEAM_PID: AtomicU32 = AtomicU32::new(0);
static STARTED_EPIC_PID: AtomicU32 = AtomicU32::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);
static LOOP_GEN: AtomicU64 = AtomicU64::new(0);
static OPTIMIZED_PIDS: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn pids_to_apply(active: &[u32], known: &HashSet<u32>, force_trim: bool) -> Vec<u32> {
    if force_trim {
        active.to_vec()
    } else {
        active.iter().copied().filter(|pid| !known.contains(pid)).collect()
    }
}

fn process_running(procs: &[(u32, u32, String)], exe_name: &str) -> bool {
    procs.iter().any(|(_, _, n)| n.eq_ignore_ascii_case(exe_name))
}

fn helper_pids_for(procs: &[(u32, u32, String)], opt_steam: bool, opt_epic: bool) -> Vec<u32> {
    procs
        .iter()
        .filter_map(|(pid, _, name)| {
            if *pid == 0 {
                return None;
            }
            if opt_steam && name.eq_ignore_ascii_case("steamwebhelper.exe") {
                return Some(*pid);
            }
            if opt_epic && name.eq_ignore_ascii_case("epicwebhelper.exe") {
                return Some(*pid);
            }
            None
        })
        .collect()
}

fn should_close_store(enabled: bool, started_by_us: bool, game_running: bool, download_active: bool) -> bool {
    enabled && started_by_us && !game_running && !download_active
}

fn is_busy_status(status: &str) -> bool {
    matches!(
        status,
        "downloading" | "staging" | "verifying" | "installing" | "stopping" | "queued" | "moving"
    )
}

fn active_store_downloads(items: &[Value]) -> (bool, bool) {
    let mut steam_active = false;
    let mut epic_client_active = false;
    for item in items {
        let status = item["status"].as_str().unwrap_or("");
        if !is_busy_status(status) {
            continue;
        }
        let is_epic = item["epic"].as_bool().unwrap_or(false) || item["source"].as_str() == Some("epic");
        let is_legendary = item["legendary"].as_bool().unwrap_or(false);
        let is_xbox = item["xbox"].as_bool().unwrap_or(false) || item["source"].as_str() == Some("xbox");
        let is_store3n = item["store3n"].as_bool().unwrap_or(false) || item["source"].as_str() == Some("store3n");

        if is_epic && !is_legendary {
            epic_client_active = true;
        } else if !is_epic && !is_legendary && !is_xbox && !is_store3n && item["source"].as_str().map(|s| s == "steam").unwrap_or(true) {
            steam_active = true;
        }
    }
    (steam_active, epic_client_active)
}

fn find_steam_exe() -> Option<PathBuf> {
    let dir = crate::scanner::find_steam_path()?;
    let exe = PathBuf::from(dir).join("steam.exe");
    exe.is_file().then_some(exe)
}

fn schedule_optimize_passes(app: &AppHandle) {
    for secs in [8u64, 20u64] {
        let a = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(secs)).await;
            if !STOPPED.load(Ordering::SeqCst) {
                optimize_now(&a).await;
            }
        });
    }
}

pub async fn note_steam_game_launch(app: &AppHandle) {
    if setting(app, "manageSteam") != true {
        return;
    }
    let running = tauri::async_runtime::spawn_blocking(|| {
        process_running(&winapi::processes(), "steam.exe")
    })
    .await
    .unwrap_or(true);
    if !running {
        let a = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            if let Some((pid, _, _)) = tauri::async_runtime::spawn_blocking(|| {
                winapi::processes()
                    .into_iter()
                    .find(|(_, _, n)| n.eq_ignore_ascii_case("steam.exe"))
            })
            .await
            .ok()
            .flatten()
            {
                let _ = STARTED_STEAM_PID.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst);
            }
            let _ = a;
        });
    }
    schedule_optimize_passes(app);
}

pub async fn note_epic_uri_launch(app: &AppHandle) {
    if setting(app, "manageEpic") != true {
        return;
    }
    let running = tauri::async_runtime::spawn_blocking(|| {
        process_running(&winapi::processes(), "EpicGamesLauncher.exe")
    })
    .await
    .unwrap_or(true);
    if !running {
        let a = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            if let Some((pid, _, _)) = tauri::async_runtime::spawn_blocking(|| {
                winapi::processes()
                    .into_iter()
                    .find(|(_, _, n)| n.eq_ignore_ascii_case("EpicGamesLauncher.exe"))
            })
            .await
            .ok()
            .flatten()
            {
                let _ = STARTED_EPIC_PID.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst);
            }
            let _ = a;
        });
    }
    schedule_optimize_passes(app);
}

async fn ensure_steam_started_if_managed(app: &AppHandle) -> bool {
    if setting(app, "manageSteam") != true || setting(app, "scanSteam") == false {
        return false;
    }
    let launched_pid = tauri::async_runtime::spawn_blocking(|| {
        let procs = winapi::processes();
        if process_running(&procs, "steam.exe") {
            return None;
        }
        let exe = find_steam_exe()?;
        let mut cmd = Command::new(&exe);
        cmd.args(STEAM_LIGHTWEIGHT_ARGS).creation_flags(CREATE_NO_WINDOW);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        cmd.spawn().ok().map(|c| c.id())
    })
    .await
    .ok()
    .flatten();
    if let Some(pid) = launched_pid {
        STARTED_STEAM_PID.store(pid, Ordering::SeqCst);
        true
    } else {
        false
    }
}

pub async fn optimize_now(app: &AppHandle) {
    optimize_pass(app, true).await;
}

async fn optimize_pass(app: &AppHandle, force_trim: bool) {
    let opt_steam = setting(app, "manageSteam") == true;
    let opt_epic = setting(app, "manageEpic") == true;
    if !opt_steam && !opt_epic && OPTIMIZED_PIDS.lock().unwrap().is_empty() {
        return;
    }
    let sys = launcher(app).system.clone();
    if !sys.available() {
        return;
    }
    let procs = tauri::async_runtime::spawn_blocking(winapi::processes)
        .await
        .unwrap_or_default();
    let active_opt = helper_pids_for(&procs, opt_steam, opt_epic);
    let active_restore = helper_pids_for(&procs, !opt_steam, !opt_epic);
    let alive_pids: HashSet<u32> = procs.iter().map(|(pid, _, _)| *pid).collect();

    let (to_opt, to_restore) = {
        let mut known = OPTIMIZED_PIDS.lock().unwrap();
        known.retain(|pid| alive_pids.contains(pid));
        let to_opt = pids_to_apply(&active_opt, &known, force_trim);
        let to_restore: Vec<u32> = active_restore
            .into_iter()
            .filter(|pid| known.contains(pid))
            .collect();
        (to_opt, to_restore)
    };

    if !to_opt.is_empty()
        && sys
            .request(
                "procQos",
                json!({ "pids": to_opt, "eco": true, "lower": true, "trim": true }),
                8000,
            )
            .await
            .is_ok()
    {
        let mut known = OPTIMIZED_PIDS.lock().unwrap();
        for pid in &to_opt {
            known.insert(*pid);
        }
    }
    if !to_restore.is_empty()
        && sys
            .request(
                "procQos",
                json!({ "pids": to_restore, "eco": false, "lower": false, "trim": false }),
                8000,
            )
            .await
            .is_ok()
    {
        let mut known = OPTIMIZED_PIDS.lock().unwrap();
        for pid in &to_restore {
            known.remove(pid);
        }
    }
}

pub fn start(app: &AppHandle) {
    STOPPED.store(false, Ordering::SeqCst);
    let gen = LOOP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(2200)).await;
        if LOOP_GEN.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
            return;
        }
        ensure_steam_started_if_managed(&app).await;
        tokio::time::sleep(Duration::from_millis(6000)).await;
        let mut first = true;
        loop {
            if LOOP_GEN.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
                return;
            }
            let manage_steam = setting(&app, "manageSteam") == true;
            let manage_epic = setting(&app, "manageEpic") == true;
            if manage_steam || manage_epic {
                let force_trim = first || !crate::games::asleep(&app);
                optimize_pass(&app, force_trim).await;
                first = false;
            }
            tokio::time::sleep(Duration::from_secs(90)).await;
        }
    });
}

pub fn on_settings_changed(app: &AppHandle) {
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        let launched = ensure_steam_started_if_managed(&a).await;
        optimize_now(&a).await;
        if launched {
            tokio::time::sleep(Duration::from_secs(8)).await;
            if !STOPPED.load(Ordering::SeqCst) {
                optimize_now(&a).await;
            }
        }
    });
}

pub fn shutdown(app: &AppHandle) {
    STOPPED.store(true, Ordering::SeqCst);
    LOOP_GEN.fetch_add(1, Ordering::SeqCst);

    let game_running = !launcher(app).monitor.is_empty() || crate::cloudgaming::any_running();
    let state = crate::steamdownloads::public_state(app);
    let items = state["items"].as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    let (steam_dl, epic_dl) = active_store_downloads(items);

    let manage_steam = setting(app, "manageSteam") == true;
    let manage_epic = setting(app, "manageEpic") == true;
    let steam_pid = STARTED_STEAM_PID.swap(0, Ordering::SeqCst);
    let epic_pid = STARTED_EPIC_PID.swap(0, Ordering::SeqCst);

    let procs = winapi::processes();
    let started_steam_alive = steam_pid != 0 && procs.iter().any(|(p, _, n)| *p == steam_pid && n.eq_ignore_ascii_case("steam.exe"));
    let started_epic_alive = epic_pid != 0 && procs.iter().any(|(p, _, n)| *p == epic_pid && n.eq_ignore_ascii_case("EpicGamesLauncher.exe"));

    let close_steam = should_close_store(manage_steam, started_steam_alive, game_running, steam_dl);
    let close_epic = should_close_store(manage_epic, started_epic_alive, game_running, epic_dl);

    // Restore EcoQoS/priority on helper PIDs for any store that remains open after exit.
    let restore_pids: Vec<u32> = {
        let alive: HashSet<u32> = procs.iter().map(|(pid, _, _)| *pid).collect();
        let known = OPTIMIZED_PIDS.lock().unwrap();
        let helpers = helper_pids_for(&procs, !close_steam, !close_epic);
        helpers.into_iter().filter(|pid| alive.contains(pid) && known.contains(pid)).collect()
    };
    if !restore_pids.is_empty() {
        let sys = launcher(app).system.clone();
        let _ = tauri::async_runtime::block_on(async move {
            sys.request(
                "procQos",
                json!({ "pids": restore_pids, "eco": false, "lower": false, "trim": false }),
                1500,
            )
            .await
        });
        OPTIMIZED_PIDS.lock().unwrap().clear();
    }

    if close_steam && process_running(&procs, "steam.exe") {
        if let Some(exe) = find_steam_exe() {
            let mut cmd = Command::new(&exe);
            cmd.arg("-shutdown").creation_flags(CREATE_NO_WINDOW);
            if let Some(parent) = exe.parent() {
                cmd.current_dir(parent);
            }
            let _ = cmd.spawn();
        }
    }

    if close_epic && epic_pid != 0 {
        // Send a graceful WM_CLOSE to the exact PID we launched (never /IM /T /F).
        let _ = Command::new("taskkill")
            .args(["/PID", &epic_pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_lightweight_args_include_silent_and_disable_ui() {
        assert!(STEAM_LIGHTWEIGHT_ARGS.contains(&"-silent"));
        assert!(STEAM_LIGHTWEIGHT_ARGS.contains(&"-nochatui"));
        assert!(STEAM_LIGHTWEIGHT_ARGS.contains(&"-nofriendsui"));
        assert_eq!(STEAM_LAUNCH_PREFIX, "-silent -nochatui -nofriendsui");
    }

    #[test]
    fn helper_pids_selects_only_enabled_web_helpers() {
        let procs = vec![
            (100, 1, "steam.exe".into()),
            (101, 100, "steamwebhelper.exe".into()),
            (102, 100, "SteamWebHelper.exe".into()),
            (200, 1, "EpicGamesLauncher.exe".into()),
            (201, 200, "EpicWebHelper.exe".into()),
            (300, 1, "Game.exe".into()),
            (0, 0, "steamwebhelper.exe".into()),
        ];

        assert_eq!(helper_pids_for(&procs, true, true), vec![101, 102, 201]);
        assert_eq!(helper_pids_for(&procs, true, false), vec![101, 102]);
        assert_eq!(helper_pids_for(&procs, false, true), vec![201]);
        assert!(helper_pids_for(&procs, false, false).is_empty());
    }

    #[test]
    fn should_close_store_guards_user_sessions_games_and_downloads() {
        assert!(should_close_store(true, true, false, false));
        assert!(!should_close_store(false, true, false, false));
        assert!(!should_close_store(true, false, false, false));
        assert!(!should_close_store(true, true, true, false));
        assert!(!should_close_store(true, true, false, true));
    }

    #[test]
    fn active_store_downloads_detects_busy_steam_and_epic_only() {
        let items = vec![
            json!({ "status": "available" }),
            json!({ "status": "downloading", "store3n": true, "source": "store3n" }),
            json!({ "status": "downloading", "legendary": true, "source": "epic" }),
            json!({ "status": "downloading", "xbox": true, "source": "xbox" }),
        ];
        assert_eq!(active_store_downloads(&items), (false, false));

        let with_steam = vec![json!({ "status": "downloading", "appid": "440" })];
        assert_eq!(active_store_downloads(&with_steam), (true, false));

        let with_epic = vec![json!({ "status": "verifying", "epic": true, "source": "epic" })];
        assert_eq!(active_store_downloads(&with_epic), (false, true));

        let with_both = vec![
            json!({ "status": "staging", "source": "steam" }),
            json!({ "status": "installing", "epic": true }),
        ];
        assert_eq!(active_store_downloads(&with_both), (true, true));
    }

    #[test]
    fn select_pids_to_optimize_skips_known_unless_forced() {
        let active = vec![101, 102, 103];
        let mut known = HashSet::new();
        known.insert(101);
        known.insert(102);

        assert_eq!(pids_to_apply(&active, &known, false), vec![103]);
        assert_eq!(pids_to_apply(&active, &known, true), vec![101, 102, 103]);
    }
}
