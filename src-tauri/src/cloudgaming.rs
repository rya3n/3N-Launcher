//! Cloud gaming launchers (Xbox Cloud Gaming & GeForce NOW).
//! Launches Xbox Cloud Gaming (`https://www.xbox.com/play`) and GeForce NOW
//! (`https://play.geforcenow.com`, preferring the native Windows client when
//! installed) in borderless console-style fullscreen via Edge/Chrome app mode
//! with dedicated persistent profiles under `<data>/cloud-profiles/<id>`.

use crate::{games, launcher, overlay, setting, util, winapi};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveCloud {
    id: String,
    name: String,
    pid: u32,
    since: i64,
    via: String,
}

static RUNNING: LazyLock<Mutex<HashMap<String, ActiveCloud>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static LAUNCHING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

struct LaunchGuard(&'static str);
impl Drop for LaunchGuard {
    fn drop(&mut self) {
        LAUNCHING.lock().unwrap().remove(self.0);
    }
}

fn format_running(map: &HashMap<String, ActiveCloud>) -> Value {
    let mut items: Vec<&ActiveCloud> = map.values().collect();
    items.sort_by(|a, b| b.since.cmp(&a.since).then_with(|| a.id.cmp(&b.id)));
    Value::Array(
        items
            .into_iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "name": c.name,
                    "pid": c.pid,
                    "since": c.since,
                    "via": c.via,
                })
            })
            .collect(),
    )
}

fn has_active(map: &HashMap<String, ActiveCloud>) -> bool {
    !map.is_empty()
}

pub fn any_running() -> bool {
    let guard = RUNNING.lock().unwrap();
    has_active(&guard)
}

pub fn running_list() -> Value {
    let guard = RUNNING.lock().unwrap();
    format_running(&guard)
}

fn emit_running(app: &AppHandle) {
    util::send(app, "cloud:running", running_list());
    games::update_sleep(app);
}

fn maybe_minimize_launcher(app: &AppHandle, delay_ms: u64) {
    if setting(app, "onLaunch") != "minimize" {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if !any_running() {
            return;
        }
        if let Some(w) = app.get_webview_window("main") {
            if !games::main_focused(&app) {
                let _ = w.minimize();
            }
        }
    });
}

fn pid_alive(pid: u32) -> bool {
    pid != 0 && winapi::processes().iter().any(|(p, _, _)| *p == pid)
}

fn find_native_gfn_pid(exclude_pid: u32) -> Option<u32> {
    let candidates: Vec<u32> = winapi::processes()
        .into_iter()
        .filter(|(p, _, n)| *p != 0 && *p != exclude_pid && n.eq_ignore_ascii_case("GeForceNOW.exe"))
        .map(|(p, _, _)| p)
        .collect();
    candidates
        .iter()
        .copied()
        .find(|&p| winapi::pid_main_window(p).is_some())
        .or_else(|| candidates.first().copied())
}

fn track_child(app: &AppHandle, spec: &'static CloudService, mut child: Child, via: &str) {
    let initial_pid = child.id();
    let started_at = util::now_ms();
    let entry = ActiveCloud {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        pid: initial_pid,
        since: started_at,
        via: via.to_string(),
    };
    {
        let mut guard = RUNNING.lock().unwrap();
        guard.insert(spec.id.to_string(), entry);
    }
    emit_running(app);
    let app = app.clone();
    let id = spec.id.to_string();
    let is_native_gfn = via == "native" && spec.check_native_gfn;
    std::thread::Builder::new()
        .name(format!("cloud-watch-{id}"))
        .stack_size(256 * 1024)
        .spawn(move || {
            let _ = child.wait();
            let mut tracked_pid = initial_pid;
            // Handle native GeForce NOW bootstrapper handing off to the windowed GeForceNOW.exe PID.
            if is_native_gfn && util::now_ms() - started_at < 5_000 {
                let mut handed_off = None;
                let mut fallback_pid = None;
                for _ in 0..15 {
                    std::thread::sleep(Duration::from_millis(300));
                    if let Some(np) = find_native_gfn_pid(initial_pid) {
                        if winapi::pid_main_window(np).is_some() {
                            handed_off = Some(np);
                            break;
                        }
                        if fallback_pid.is_none() {
                            fallback_pid = Some(np);
                        }
                    }
                }
                if let Some(np) = handed_off.or(fallback_pid) {
                    tracked_pid = np;
                    let updated = {
                        let mut guard = RUNNING.lock().unwrap();
                        if let Some(e) = guard.get_mut(&id) {
                            if e.pid == initial_pid {
                                e.pid = np;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    };
                    if updated {
                        emit_running(&app);
                    }
                    loop {
                        std::thread::sleep(Duration::from_millis(400));
                        let still_tracked = RUNNING.lock().unwrap().get(&id).is_some_and(|e| e.pid == tracked_pid);
                        if !still_tracked || find_native_gfn_pid(0).is_none() {
                            break;
                        }
                        // Upgrade to the windowed GeForceNOW.exe PID once its main window appears.
                        if winapi::pid_main_window(tracked_pid).is_none() {
                            if let Some(win_pid) = winapi::processes()
                                .into_iter()
                                .filter(|(p, _, n)| *p != 0 && *p != tracked_pid && n.eq_ignore_ascii_case("GeForceNOW.exe"))
                                .map(|(p, _, _)| p)
                                .find(|&p| winapi::pid_main_window(p).is_some())
                            {
                                let old_pid = tracked_pid;
                                tracked_pid = win_pid;
                                let changed = {
                                    let mut guard = RUNNING.lock().unwrap();
                                    if let Some(e) = guard.get_mut(&id).filter(|e| e.pid == old_pid) {
                                        e.pid = win_pid;
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if changed {
                                    emit_running(&app);
                                }
                            }
                        }
                    }
                }
            }
            let removed = {
                let mut guard = RUNNING.lock().unwrap();
                if guard.get(&id).is_some_and(|e| e.pid == tracked_pid) {
                    guard.remove(&id);
                    true
                } else {
                    false
                }
            };
            if removed {
                emit_running(&app);
                games::restore_on_exit(&app);
            }
        })
        .ok();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudService {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub check_native_gfn: bool,
}

const SERVICES: &[CloudService] = &[
    CloudService {
        id: "xcloud",
        name: "Xbox Cloud Gaming",
        url: "https://www.xbox.com/play",
        check_native_gfn: false,
    },
    CloudService {
        id: "geforcenow",
        name: "GeForce NOW",
        url: "https://play.geforcenow.com",
        check_native_gfn: true,
    },
];

pub fn service_spec(id: &str) -> Option<&'static CloudService> {
    let key = id.trim();
    SERVICES.iter().find(|s| s.id.eq_ignore_ascii_case(key))
}

fn find_existing_path(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

fn browser_app_args(url: &str, profile_dir: &Path, is_edge: bool) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile_dir.to_string_lossy()),
        format!("--app={url}"),
        "--start-fullscreen".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-mode".into(),
    ];
    if is_edge {
        args.push("--disable-features=msEdgeSidebarV2,msEdgeStartupBoost".into());
    }
    args
}

fn env_path(var: &str, rel: &str) -> Option<PathBuf> {
    let base = std::env::var_os(var)?;
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join(rel))
}

fn find_native_gfn() -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = [
        env_path("LOCALAPPDATA", r"NVIDIA Corporation\GeForceNOW\CEF\GeForceNOW.exe"),
        env_path("ProgramFiles", r"NVIDIA Corporation\GeForceNOW\CEF\GeForceNOW.exe"),
        env_path("ProgramFiles(x86)", r"NVIDIA Corporation\GeForceNOW\CEF\GeForceNOW.exe"),
    ]
    .into_iter()
    .flatten()
    .collect();
    find_existing_path(&candidates)
}

fn find_chromium_browser() -> Option<(PathBuf, bool)> {
    let edge: Vec<PathBuf> = [
        env_path("ProgramFiles(x86)", r"Microsoft\Edge\Application\msedge.exe"),
        env_path("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
        env_path("LOCALAPPDATA", r"Microsoft\Edge\Application\msedge.exe"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if let Some(p) = find_existing_path(&edge) {
        return Some((p, true));
    }
    let chrome: Vec<PathBuf> = [
        env_path("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
        env_path("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
        env_path("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
    ]
    .into_iter()
    .flatten()
    .collect();
    find_existing_path(&chrome).map(|p| (p, false))
}

pub async fn launch(app: &AppHandle, service: &str, mode: &str) -> Result<Value, String> {
    let spec = service_spec(service).ok_or_else(|| "Unsupported cloud gaming service.".to_string())?;
    if mode.trim().eq_ignore_ascii_case("browser") {
        winapi::open_external(spec.url);
        return Ok(json!({ "started": true, "via": "browser", "service": spec.id }));
    }
    if !LAUNCHING.lock().unwrap().insert(spec.id.to_string()) {
        return Ok(json!({ "started": false, "busy": true, "service": spec.id }));
    }
    let _launch_guard = LaunchGuard(spec.id);
    let existing = { RUNNING.lock().unwrap().get(spec.id).cloned() };
    if let Some(entry) = existing {
        let pid = entry.pid;
        let alive = tauri::async_runtime::spawn_blocking(move || pid_alive(pid)).await.unwrap_or(false);
        if alive {
            let focused = focus(app, spec.id).await;
            return Ok(json!({
                "started": true,
                "focused": focused,
                "via": entry.via,
                "service": spec.id,
            }));
        }
        let removed = {
            let mut guard = RUNNING.lock().unwrap();
            if guard.get(spec.id).is_some_and(|e| e.pid == pid) {
                guard.remove(spec.id);
                true
            } else {
                false
            }
        };
        if removed {
            emit_running(app);
        }
    }
    if spec.check_native_gfn {
        if let Some(exe) = find_native_gfn() {
            let child = Command::new(&exe)
                .spawn()
                .map_err(|e| format!("Could not launch {}: {e}", spec.name))?;
            track_child(app, spec, child, "native");
            maybe_minimize_launcher(app, 1800);
            return Ok(json!({ "started": true, "via": "native", "service": spec.id }));
        }
    }
    if let Some((browser, is_edge)) = find_chromium_browser() {
        let profile_dir = launcher(app).dirs.data.join("cloud-profiles").join(spec.id);
        std::fs::create_dir_all(&profile_dir)
            .map_err(|e| format!("Could not prepare profile folder for {}: {e}", spec.name))?;
        let args = browser_app_args(spec.url, &profile_dir, is_edge);
        let child = Command::new(&browser)
            .args(&args)
            .spawn()
            .map_err(|e| format!("Could not launch {}: {e}", spec.name))?;
        let via = if is_edge { "edge" } else { "chrome" };
        track_child(app, spec, child, via);
        maybe_minimize_launcher(app, 1800);
        return Ok(json!({
            "started": true,
            "via": via,
            "service": spec.id,
        }));
    }
    winapi::open_external(spec.url);
    Ok(json!({ "started": true, "via": "browser", "service": spec.id }))
}

pub async fn focus(app: &AppHandle, service: &str) -> bool {
    let Some(spec) = service_spec(service) else { return false };
    let entry = { RUNNING.lock().unwrap().get(spec.id).cloned() };
    let Some(entry) = entry else { return false };
    let pid = entry.pid;
    let alive = tauri::async_runtime::spawn_blocking(move || pid_alive(pid)).await.unwrap_or(false);
    if !alive {
        let removed = {
            let mut guard = RUNNING.lock().unwrap();
            if guard.get(spec.id).is_some_and(|e| e.pid == pid) {
                guard.remove(spec.id);
                true
            } else {
                false
            }
        };
        if removed {
            emit_running(app);
        }
        return false;
    }
    if overlay::visible(app) {
        overlay::hide_now(app, false).await;
    }
    let ok = launcher(app)
        .system
        .request("focusProc", json!({ "pid": pid }), 3000)
        .await
        .is_ok_and(|v| util::truthy(&v));
    if ok {
        maybe_minimize_launcher(app, 250);
    }
    ok
}

pub async fn close(app: &AppHandle, service: &str, from_overlay: bool) -> bool {
    let Some(spec) = service_spec(service) else { return false };
    let entry = { RUNNING.lock().unwrap().get(spec.id).cloned() };
    let ov_visible = overlay::visible(app);
    if from_overlay || ov_visible {
        overlay::release_focus(app);
        games::show_launcher(app, Some(json!({ "view": "home" }))).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        overlay::hide_now(app, false).await;
        let h = games::main_hwnd(app);
        if h != 0 {
            launcher(app).system.focus_window(h).await;
            if let Some(wv) = app.get_webview_window("main") {
                crate::webview2::focus_page(&wv);
            }
        }
    }
    let Some(entry) = entry else { return true };
    let pid = entry.pid;
    let _ = launcher(app).system.request("closeWindows", json!({ "pid": pid }), 3000).await;
    let mut alive = true;
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        alive = tauri::async_runtime::spawn_blocking(move || pid_alive(pid)).await.unwrap_or(false);
        if !alive {
            break;
        }
    }
    if alive {
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
                .status();
        })
        .await;
    }
    let removed = {
        let mut guard = RUNNING.lock().unwrap();
        if guard.get(spec.id).is_some_and(|e| e.pid == pid) {
            guard.remove(spec.id);
            true
        } else {
            false
        }
    };
    if removed {
        emit_running(app);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_spec_matches_known_ids_case_insensitively() {
        let x = service_spec(" XCloud ").expect("xcloud missing");
        assert_eq!(x.id, "xcloud");
        assert_eq!(x.url, "https://www.xbox.com/play");
        assert!(!x.check_native_gfn);

        let g = service_spec("GEFORCENOW").expect("geforcenow missing");
        assert_eq!(g.id, "geforcenow");
        assert_eq!(g.url, "https://play.geforcenow.com");
        assert!(g.check_native_gfn);

        assert!(service_spec("unknown").is_none());
        assert!(service_spec("").is_none());
    }

    #[test]
    fn browser_app_args_sets_fullscreen_app_and_edge_flag() {
        let dir = Path::new(r"C:\data\cloud-profiles\xcloud");
        let edge = browser_app_args("https://www.xbox.com/play", dir, true);
        assert!(edge.contains(&format!("--user-data-dir={}", dir.to_string_lossy())));
        assert!(edge.contains(&"--app=https://www.xbox.com/play".to_string()));
        assert!(edge.contains(&"--start-fullscreen".to_string()));
        assert!(edge.contains(&"--no-first-run".to_string()));
        assert!(edge.contains(&"--no-default-browser-check".to_string()));
        assert!(edge.contains(&"--disable-background-mode".to_string()));
        assert!(edge.contains(&"--disable-features=msEdgeSidebarV2,msEdgeStartupBoost".to_string()));

        let chrome = browser_app_args("https://play.geforcenow.com", dir, false);
        assert!(chrome.contains(&"--app=https://play.geforcenow.com".to_string()));
        assert!(chrome.contains(&"--start-fullscreen".to_string()));
        assert!(chrome.contains(&"--disable-background-mode".to_string()));
        assert!(!chrome.iter().any(|a| a.contains("msEdgeSidebarV2")));
    }

    #[test]
    fn find_existing_path_returns_first_real_file() {
        let base = std::env::temp_dir().join(format!("3n-cloud-test-{}", crate::util::now_ms()));
        std::fs::create_dir_all(&base).unwrap();
        let missing = base.join("missing.exe");
        let first = base.join("first.exe");
        let second = base.join("second.exe");
        std::fs::write(&first, b"1").unwrap();
        std::fs::write(&second, b"2").unwrap();

        assert_eq!(find_existing_path(&[missing.clone(), first.clone(), second.clone()]), Some(first));
        assert_eq!(find_existing_path(&[missing]), None);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn format_running_sorts_most_recent_first() {
        let mut map = HashMap::new();
        map.insert(
            "xcloud".into(),
            ActiveCloud {
                id: "xcloud".into(),
                name: "Xbox Cloud Gaming".into(),
                pid: 1001,
                since: 100,
                via: "edge".into(),
            },
        );
        map.insert(
            "geforcenow".into(),
            ActiveCloud {
                id: "geforcenow".into(),
                name: "GeForce NOW".into(),
                pid: 2002,
                since: 250,
                via: "native".into(),
            },
        );
        let list = format_running(&map);
        let arr = list.as_array().expect("array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], "geforcenow");
        assert_eq!(arr[0]["pid"], 2002);
        assert_eq!(arr[0]["via"], "native");
        assert_eq!(arr[1]["id"], "xcloud");
        assert_eq!(arr[1]["since"], 100);
    }

    #[test]
    fn any_running_reflects_active_cloud_map() {
        let mut map = HashMap::new();
        assert!(!has_active(&map));
        map.insert(
            "xcloud".into(),
            ActiveCloud {
                id: "xcloud".into(),
                name: "Xbox Cloud Gaming".into(),
                pid: 4321,
                since: 100,
                via: "edge".into(),
            },
        );
        assert!(has_active(&map));
    }
}
