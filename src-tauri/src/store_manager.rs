//! Managed on-demand lifecycle & RAM/CPU optimizer for Steam and Epic Games.
//!
//! - **Steam On-Demand (`manageSteam == true`):** keeps Steam closed (0 MB RAM)
//!   while browsing the 3N Launcher. Opens `steam.exe` silently with
//!   `-silent -nochatui -nofriendsui` ONLY when launching a Steam game or starting
//!   a Steam download/update, tracks ownership strictly so a manually opened Steam
//!   session is never closed, waits safely for Steam Cloud Sync (and post-exit
//!   achievement/playtime updates) after a Steam game exits, and shuts Steam down
//!   cleanly (`steam.exe -shutdown`) once all Steam games and downloads are idle.
//! - Applies Windows Efficiency Mode (`EcoQoS`), lower priority, and working-set
//!   memory trimming via `syshelper.exe`'s `procQos` ONLY to `steamwebhelper.exe`
//!   and `EpicWebHelper.exe` (never touching `steam.exe`, `EpicGamesLauncher.exe`,
//!   games, DRM, or anti-cheat).
//! - On launcher exit, cleanly shuts down Steam (`steam.exe -shutdown`) or Epic
//!   Games (`taskkill /PID <pid>`) ONLY if the 3N Launcher started them and no
//!   game or active store download is running.

use crate::{launcher, setting, winapi};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Seek, SeekFrom},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::{Duration, SystemTime},
};
use tauri::AppHandle;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CLOUD_LOG_TAIL_BYTES: u64 = 32 * 1024;
const MIN_POST_GAME_WAIT_MS: u64 = 8_000;
const MIN_POST_DOWNLOAD_WAIT_MS: u64 = 8_000;
const CLOUD_MAX_WAIT_MS: u64 = 120_000;

pub const STEAM_LIGHTWEIGHT_ARGS: &[&str] = &["-silent", "-nochatui", "-nofriendsui"];
pub const STEAM_LAUNCH_PREFIX: &str = "-silent -nochatui -nofriendsui";

static STARTED_STEAM_PID: AtomicU32 = AtomicU32::new(0);
static STEAM_OWNED_BY_US: AtomicBool = AtomicBool::new(false);
static STARTED_EPIC_PID: AtomicU32 = AtomicU32::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);
static LOOP_GEN: AtomicU64 = AtomicU64::new(0);
static SHUTDOWN_GEN: AtomicU64 = AtomicU64::new(0);
static OPTIMIZED_PIDS: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloudSyncStatus {
    NoRecentActivity,
    InProgress,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloudWaitAction {
    Wait,
    Ready,
}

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

fn find_pid(procs: &[(u32, u32, String)], exe_name: &str) -> Option<u32> {
    procs
        .iter()
        .find(|(pid, _, name)| *pid != 0 && name.eq_ignore_ascii_case(exe_name))
        .map(|(pid, _, _)| *pid)
}

fn is_owned_steam_alive(owned: bool, started_pid: u32, procs: &[(u32, u32, String)]) -> bool {
    owned
        && started_pid != 0
        && procs
            .iter()
            .any(|(p, _, n)| *p == started_pid && n.eq_ignore_ascii_case("steam.exe"))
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

pub fn should_restart_steam_after_stop(
    manage_steam: bool,
    was_running: bool,
    owned_by_us: bool,
    other_steam_downloads: bool,
    steam_game_running: bool,
) -> bool {
    if !was_running {
        return false;
    }
    if manage_steam && owned_by_us && !other_steam_downloads && !steam_game_running {
        return false;
    }
    true
}

pub fn steam_appid_for_game(g: &Value) -> Option<String> {
    let is_steam = g["source"].as_str() == Some("steam")
        || g["launch"]["type"].as_str() == Some("steam");
    if !is_steam {
        return None;
    }
    let raw = crate::util::js_str(&g["steamAppId"]);
    if !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit()) {
        return Some(raw);
    }
    let launch_id = crate::util::js_str(&g["launch"]["appid"]);
    if !launch_id.is_empty() && launch_id.chars().all(|c| c.is_ascii_digit()) {
        return Some(launch_id);
    }
    Some(String::new())
}

pub fn is_steam_owned() -> bool {
    STEAM_OWNED_BY_US.load(Ordering::SeqCst)
}

pub fn cancel_steam_shutdown() {
    SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst);
}

pub fn clear_steam_ownership() {
    STEAM_OWNED_BY_US.store(false, Ordering::SeqCst);
    STARTED_STEAM_PID.store(0, Ordering::SeqCst);
}

/// Relinquish ownership when the user explicitly opens Steam's UI so the
/// launcher will never auto-close a Steam window they chose to open.
pub fn release_steam_ownership() {
    cancel_steam_shutdown();
    clear_steam_ownership();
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
        } else if !is_epic
            && !is_legendary
            && !is_xbox
            && !is_store3n
            && item["source"].as_str().map(|s| s == "steam").unwrap_or(true)
        {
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

fn parse_steam_log_timestamp_ms(line: &str) -> Option<i64> {
    let rest = line.strip_prefix('[')?;
    let ts = rest.get(..19)?;
    if rest.as_bytes().get(19) != Some(&b']') {
        return None;
    }
    let b = ts.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |a: usize, c: usize| ts.get(a..c).and_then(|x| x.parse::<i32>().ok());
    crate::winapi::local_to_utc_ms(
        num(0, 4)?,
        num(5, 7)?,
        num(8, 10)?,
        num(11, 13)?,
        num(14, 16)?,
        num(17, 19)?,
    )
}

fn classify_cloud_log_tail(tail: &str, appid: &str, since_ms: i64) -> CloudSyncStatus {
    let app_marker = if appid.is_empty() {
        "[appid ".to_string()
    } else {
        format!("[appid {appid}]").to_ascii_lowercase()
    };
    let mut status = CloudSyncStatus::NoRecentActivity;
    for raw_line in tail.lines() {
        let line = raw_line.trim_end_matches('\r');
        let Some(ts_ms) = parse_steam_log_timestamp_ms(line) else {
            continue;
        };
        if ts_ms < since_ms {
            continue;
        }
        let msg = line.get(21..).unwrap_or("").to_ascii_lowercase();
        if !msg.contains(&app_marker) {
            continue;
        }
        const COMPLETE_MARKERS: &[&str] = &[
            "sync complete",
            "sync job complete",
            "autocloud complete",
            "nothing to upload",
            "nothing to sync",
            "upload complete",
            "is up to date",
            "sync finished",
            "finished sync",
            "sync failed",
            "sync cancelled",
            "sync aborted",
            "eval complete",
        ];
        const ACTIVE_MARKERS: &[&str] = &[
            "starting sync",
            "sync job",
            "uploading",
            "beginning upload",
            "downloading",
            "syncing",
            "pending upload",
            "queued",
            "autocloud",
        ];
        if COMPLETE_MARKERS.iter().any(|m| msg.contains(m)) {
            status = CloudSyncStatus::Complete;
        } else if ACTIVE_MARKERS.iter().any(|m| msg.contains(m)) {
            status = CloudSyncStatus::InProgress;
        }
    }
    status
}

fn cloud_wait_decision(
    elapsed_ms: u64,
    status: CloudSyncStatus,
    cloud_log_quiet_ms: Option<u64>,
    remotecache_quiet_ms: Option<u64>,
    max_wait_ms: u64,
) -> CloudWaitAction {
    if elapsed_ms < MIN_POST_GAME_WAIT_MS {
        return CloudWaitAction::Wait;
    }
    if elapsed_ms >= max_wait_ms {
        return CloudWaitAction::Ready;
    }
    let min_quiet = match (cloud_log_quiet_ms, remotecache_quiet_ms) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => u64::MAX,
    };
    if min_quiet < 3_000 {
        return CloudWaitAction::Wait;
    }
    match status {
        CloudSyncStatus::Complete => CloudWaitAction::Ready,
        CloudSyncStatus::InProgress => {
            if min_quiet >= 15_000 {
                CloudWaitAction::Ready
            } else {
                CloudWaitAction::Wait
            }
        }
        CloudSyncStatus::NoRecentActivity => {
            if elapsed_ms >= 10_000 && min_quiet >= 5_000 {
                CloudWaitAction::Ready
            } else {
                CloudWaitAction::Wait
            }
        }
    }
}

fn file_age_ms(path: &Path) -> Option<u64> {
    let mtime = fs::metadata(path).ok()?.modified().ok()?;
    Some(
        SystemTime::now()
            .duration_since(mtime)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    )
}

fn read_cloud_sync_probe(
    steam_dir: &Path,
    appid: &str,
    since_ms: i64,
) -> (CloudSyncStatus, Option<u64>, Option<u64>) {
    let cloud_log = steam_dir.join("logs").join("cloud_log.txt");
    let log_quiet_ms = file_age_ms(&cloud_log);
    let status = fs::File::open(&cloud_log)
        .ok()
        .and_then(|mut f| {
            let size = f.metadata().ok()?.len();
            let len = size.min(CLOUD_LOG_TAIL_BYTES);
            let start = size - len;
            let mut buf = vec![0u8; len as usize];
            f.seek(SeekFrom::Start(start)).ok()?;
            f.read_exact(&mut buf).ok()?;
            let raw = String::from_utf8_lossy(&buf);
            let slice = if start > 0 {
                raw.split_once('\n').map(|(_, r)| r).unwrap_or("")
            } else {
                &raw
            };
            Some(classify_cloud_log_tail(slice, appid, since_ms))
        })
        .unwrap_or(CloudSyncStatus::NoRecentActivity);

    let mut remotecache_quiet_ms: Option<u64> = None;
    if !appid.is_empty() && appid.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(entries) = fs::read_dir(steam_dir.join("userdata")) {
            for entry in entries.flatten() {
                let rc = entry.path().join(appid).join("remotecache.vdf");
                if let Some(age) = file_age_ms(&rc) {
                    remotecache_quiet_ms = Some(match remotecache_quiet_ms {
                        Some(prev) => prev.min(age),
                        None => age,
                    });
                }
            }
        }
    }
    (status, log_quiet_ms, remotecache_quiet_ms)
}

pub fn any_steam_game_running(app: &AppHandle) -> bool {
    let list = launcher(app).monitor.list();
    let Some(arr) = list.as_array() else {
        return false;
    };
    arr.iter().any(|r| {
        r["id"]
            .as_str()
            .and_then(|id| crate::library::find(app, id))
            .is_some_and(|g| steam_appid_for_game(&g).is_some())
    })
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

fn spawn_steam_pid_capture() {
    tauri::async_runtime::spawn(async move {
        for _ in 0..30 {
            if !STEAM_OWNED_BY_US.load(Ordering::SeqCst)
                || STOPPED.load(Ordering::SeqCst)
                || STARTED_STEAM_PID.load(Ordering::SeqCst) != 0
            {
                return;
            }
            if let Some(pid) = tauri::async_runtime::spawn_blocking(|| {
                find_pid(&winapi::processes(), "steam.exe")
            })
            .await
            .ok()
            .flatten()
            {
                let _ = STARTED_STEAM_PID.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst);
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

pub async fn capture_steam_pid_if_owned() {
    if !STEAM_OWNED_BY_US.load(Ordering::SeqCst) || STARTED_STEAM_PID.load(Ordering::SeqCst) != 0 {
        return;
    }
    if let Some(pid) = tauri::async_runtime::spawn_blocking(|| {
        find_pid(&winapi::processes(), "steam.exe")
    })
    .await
    .ok()
    .flatten()
    {
        let _ = STARTED_STEAM_PID.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst);
    }
}

pub async fn note_steam_game_launch(app: &AppHandle) {
    cancel_steam_shutdown();
    if setting(app, "manageSteam") != true {
        return;
    }
    let procs = tauri::async_runtime::spawn_blocking(winapi::processes)
        .await
        .unwrap_or_default();
    let live_steam_pid = find_pid(&procs, "steam.exe");
    match live_steam_pid {
        None => {
            STEAM_OWNED_BY_US.store(true, Ordering::SeqCst);
            STARTED_STEAM_PID.store(0, Ordering::SeqCst);
            spawn_steam_pid_capture();
        }
        Some(pid) => {
            if STEAM_OWNED_BY_US.load(Ordering::SeqCst) {
                let recorded = STARTED_STEAM_PID.load(Ordering::SeqCst);
                if recorded != 0 && recorded != pid {
                    // User restarted Steam manually: stop owning it.
                    clear_steam_ownership();
                } else if recorded == 0 {
                    let _ = STARTED_STEAM_PID.compare_exchange(0, pid, Ordering::SeqCst, Ordering::SeqCst);
                }
            }
        }
    }
    schedule_optimize_passes(app);
}

pub fn note_steam_started_by_downloads(app: &AppHandle, claim_ownership: bool) {
    cancel_steam_shutdown();
    if setting(app, "manageSteam") != true {
        return;
    }
    if claim_ownership {
        STEAM_OWNED_BY_US.store(true, Ordering::SeqCst);
        STARTED_STEAM_PID.store(0, Ordering::SeqCst);
        spawn_steam_pid_capture();
    } else {
        clear_steam_ownership();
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
            if let Some(pid) = tauri::async_runtime::spawn_blocking(|| {
                find_pid(&winapi::processes(), "EpicGamesLauncher.exe")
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

async fn sleep_cancelable(gen: u64, total_ms: u64) -> bool {
    let mut left = total_ms;
    while left > 0 {
        if SHUTDOWN_GEN.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
            return false;
        }
        let step = left.min(500);
        tokio::time::sleep(Duration::from_millis(step)).await;
        left -= step;
    }
    SHUTDOWN_GEN.load(Ordering::SeqCst) == gen && !STOPPED.load(Ordering::SeqCst)
}

async fn restore_steam_helper_qos(app: &AppHandle, procs: &[(u32, u32, String)]) {
    let helpers = helper_pids_for(procs, true, false);
    let restore_pids: Vec<u32> = {
        let known = OPTIMIZED_PIDS.lock().unwrap();
        helpers.into_iter().filter(|pid| known.contains(pid)).collect()
    };
    if restore_pids.is_empty() {
        return;
    }
    let sys = launcher(app).system.clone();
    if sys.available() {
        let _ = sys
            .request(
                "procQos",
                json!({ "pids": restore_pids, "eco": false, "lower": false, "trim": false }),
                3000,
            )
            .await;
    }
    let mut known = OPTIMIZED_PIDS.lock().unwrap();
    for pid in &restore_pids {
        known.remove(pid);
    }
}

async fn perform_steam_idle_shutdown(
    app: AppHandle,
    gen: u64,
    reason: &'static str,
    wait_cloud_appid: Option<String>,
) {
    let exit_ms = crate::util::now_ms();
    if let Some(appid) = wait_cloud_appid {
        if !sleep_cancelable(gen, MIN_POST_GAME_WAIT_MS).await {
            return;
        }
        crate::library::refresh_steam_playtime(&app).await;
        let since_ms = exit_ms - 1000;
        loop {
            if SHUTDOWN_GEN.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
                return;
            }
            if setting(&app, "manageSteam") != true
                || !STEAM_OWNED_BY_US.load(Ordering::SeqCst)
                || any_steam_game_running(&app)
                || crate::games::launch_in_progress(&app)
                || crate::steamdownloads::has_active_steam_downloads(&app)
                || crate::games::steam_window_allowed(&app)
            {
                return;
            }
            let elapsed_ms = (crate::util::now_ms() - exit_ms).max(0) as u64;
            let steam_dir = crate::scanner::find_steam_path().map(PathBuf::from);
            let action = match steam_dir {
                Some(dir) => {
                    let appid_c = appid.clone();
                    let (status, log_q, rc_q) = tauri::async_runtime::spawn_blocking(move || {
                        read_cloud_sync_probe(&dir, &appid_c, since_ms)
                    })
                    .await
                    .unwrap_or((CloudSyncStatus::NoRecentActivity, None, None));
                    cloud_wait_decision(elapsed_ms, status, log_q, rc_q, CLOUD_MAX_WAIT_MS)
                }
                None => CloudWaitAction::Ready,
            };
            if action == CloudWaitAction::Ready {
                break;
            }
            if !sleep_cancelable(gen, 1500).await {
                return;
            }
        }
    } else if !sleep_cancelable(gen, MIN_POST_DOWNLOAD_WAIT_MS).await {
        return;
    }

    if SHUTDOWN_GEN.load(Ordering::SeqCst) != gen
        || STOPPED.load(Ordering::SeqCst)
        || setting(&app, "manageSteam") != true
        || any_steam_game_running(&app)
        || crate::games::launch_in_progress(&app)
        || crate::steamdownloads::has_active_steam_downloads(&app)
        || crate::games::steam_window_allowed(&app)
    {
        return;
    }

    let procs = tauri::async_runtime::spawn_blocking(winapi::processes)
        .await
        .unwrap_or_default();
    let owned = STEAM_OWNED_BY_US.load(Ordering::SeqCst);
    let spid = STARTED_STEAM_PID.load(Ordering::SeqCst);
    if !is_owned_steam_alive(owned, spid, &procs) {
        if owned && spid != 0 {
            clear_steam_ownership();
        }
        return;
    }

    crate::library::refresh_steam_playtime(&app).await;
    restore_steam_helper_qos(&app, &procs).await;

    if SHUTDOWN_GEN.load(Ordering::SeqCst) != gen
        || STOPPED.load(Ordering::SeqCst)
        || setting(&app, "manageSteam") != true
        || any_steam_game_running(&app)
        || crate::games::launch_in_progress(&app)
        || crate::steamdownloads::has_active_steam_downloads(&app)
        || crate::games::steam_window_allowed(&app)
    {
        return;
    }

    if let Some(exe) = find_steam_exe() {
        let mut cmd = Command::new(&exe);
        cmd.arg("-shutdown").creation_flags(CREATE_NO_WINDOW);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        if cmd.spawn().is_err() {
            return;
        }
        crate::debug::note(
            "storeManager",
            json!({ "event": "steamAutoShutdown", "reason": reason, "pid": spid }),
        );
    } else {
        return;
    }

    for _ in 0..50 {
        if !sleep_cancelable(gen, 500).await {
            return;
        }
        let procs_now = tauri::async_runtime::spawn_blocking(winapi::processes)
            .await
            .unwrap_or_default();
        if !process_running(&procs_now, "steam.exe") {
            let _ = STARTED_STEAM_PID.compare_exchange(spid, 0, Ordering::SeqCst, Ordering::SeqCst);
            if STARTED_STEAM_PID.load(Ordering::SeqCst) == 0 {
                STEAM_OWNED_BY_US.store(false, Ordering::SeqCst);
            }
            let alive: HashSet<u32> = procs_now.iter().map(|(pid, _, _)| *pid).collect();
            OPTIMIZED_PIDS.lock().unwrap().retain(|pid| alive.contains(pid));
            return;
        }
    }
}

pub fn on_steam_game_ended(app: &AppHandle, appid: String) {
    if STOPPED.load(Ordering::SeqCst)
        || setting(app, "manageSteam") != true
        || !STEAM_OWNED_BY_US.load(Ordering::SeqCst)
    {
        return;
    }
    let gen = SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        perform_steam_idle_shutdown(a, gen, "game_ended", Some(appid)).await;
    });
}

pub fn on_steam_downloads_idle(app: &AppHandle) {
    if STOPPED.load(Ordering::SeqCst)
        || setting(app, "manageSteam") != true
        || !STEAM_OWNED_BY_US.load(Ordering::SeqCst)
    {
        return;
    }
    if any_steam_game_running(app)
        || crate::games::launch_in_progress(app)
        || crate::steamdownloads::has_active_steam_downloads(app)
    {
        return;
    }
    let gen = SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        perform_steam_idle_shutdown(a, gen, "downloads_idle", None).await;
    });
}

pub fn start(app: &AppHandle) {
    STOPPED.store(false, Ordering::SeqCst);
    let gen = LOOP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // On-demand mode: never auto-start Steam at launcher boot.
        tokio::time::sleep(Duration::from_millis(2200)).await;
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
    if setting(app, "manageSteam") != true {
        cancel_steam_shutdown();
    }
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        optimize_now(&a).await;
    });
}

pub fn shutdown(app: &AppHandle) {
    STOPPED.store(true, Ordering::SeqCst);
    LOOP_GEN.fetch_add(1, Ordering::SeqCst);
    SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst);

    let game_running = !launcher(app).monitor.is_empty() || crate::cloudgaming::any_running();
    let state = crate::steamdownloads::public_state(app);
    let items = state["items"].as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    let (steam_dl, epic_dl) = active_store_downloads(items);

    let manage_steam = setting(app, "manageSteam") == true;
    let manage_epic = setting(app, "manageEpic") == true;
    let steam_owned = STEAM_OWNED_BY_US.swap(false, Ordering::SeqCst);
    let steam_pid = STARTED_STEAM_PID.swap(0, Ordering::SeqCst);
    let epic_pid = STARTED_EPIC_PID.swap(0, Ordering::SeqCst);

    let procs = winapi::processes();
    let started_steam_alive = is_owned_steam_alive(steam_owned, steam_pid, &procs);
    let started_epic_alive = epic_pid != 0
        && procs
            .iter()
            .any(|(p, _, n)| *p == epic_pid && n.eq_ignore_ascii_case("EpicGamesLauncher.exe"));

    let close_steam = should_close_store(manage_steam, started_steam_alive, game_running, steam_dl);
    let close_epic = should_close_store(manage_epic, started_epic_alive, game_running, epic_dl);

    // Restore EcoQoS/priority on Steam helpers even when closing so -shutdown isn't throttled,
    // and on Epic helpers if Epic remains open after exit.
    let restore_pids: Vec<u32> = {
        let alive: HashSet<u32> = procs.iter().map(|(pid, _, _)| *pid).collect();
        let known = OPTIMIZED_PIDS.lock().unwrap();
        let helpers = helper_pids_for(&procs, true, !close_epic);
        helpers
            .into_iter()
            .filter(|pid| alive.contains(pid) && known.contains(pid))
            .collect()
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

    #[test]
    fn is_owned_steam_alive_checks_ownership_and_exact_pid() {
        let procs = vec![(1234, 1, "steam.exe".into()), (5678, 1, "Game.exe".into())];
        assert!(is_owned_steam_alive(true, 1234, &procs));
        assert!(!is_owned_steam_alive(true, 9999, &procs));
        assert!(!is_owned_steam_alive(false, 1234, &procs));
        assert!(!is_owned_steam_alive(true, 0, &procs));
    }

    #[test]
    fn steam_appid_for_game_matches_only_steam_sources() {
        let steam = json!({ "source": "steam", "steamAppId": "440" });
        assert_eq!(steam_appid_for_game(&steam), Some("440".into()));

        let launch_steam = json!({ "source": "manual", "launch": { "type": "steam", "appid": "730" } });
        assert_eq!(steam_appid_for_game(&launch_steam), Some("730".into()));

        let non_steam = json!({ "source": "epic", "steamAppId": "440" });
        assert_eq!(steam_appid_for_game(&non_steam), None);

        let store3n = json!({ "source": "store3n", "steamAppId": "1234" });
        assert_eq!(steam_appid_for_game(&store3n), None);
    }

    #[test]
    fn should_restart_steam_after_stop_keeps_owned_idle_steam_closed() {
        assert!(!should_restart_steam_after_stop(true, false, false, false, false));
        assert!(!should_restart_steam_after_stop(true, true, true, false, false));
        assert!(should_restart_steam_after_stop(true, true, true, true, false));
        assert!(should_restart_steam_after_stop(true, true, true, false, true));
        assert!(should_restart_steam_after_stop(true, true, false, false, false));
        assert!(should_restart_steam_after_stop(false, true, true, false, false));
    }

    #[test]
    fn classify_cloud_log_tail_tracks_lifecycle_and_filters_old_or_other_apps() {
        let base_ts = parse_steam_log_timestamp_ms("[2026-12-29 20:00:00] x").unwrap();
        let tail = "\
[2026-12-29 19:59:50] [AppID 440] Starting sync job\n\
[2026-12-29 20:00:01] [AppID 730] Starting sync job\n";
        assert_eq!(classify_cloud_log_tail(tail, "440", base_ts), CloudSyncStatus::NoRecentActivity);

        let uploading = "\
[2026-12-29 20:00:02] [AppID 440] Starting sync job\n\
[2026-12-29 20:00:03] [AppID 440] Uploading file save.dat\n";
        assert_eq!(classify_cloud_log_tail(uploading, "440", base_ts), CloudSyncStatus::InProgress);

        let complete = format!("{uploading}[2026-12-29 20:00:05] [AppID 440] Sync complete\n");
        assert_eq!(classify_cloud_log_tail(&complete, "440", base_ts), CloudSyncStatus::Complete);

        let nothing = "[2026-12-29 20:00:04] [AppID 440] Nothing to upload\n";
        assert_eq!(classify_cloud_log_tail(nothing, "440", base_ts), CloudSyncStatus::Complete);

        let restarted = format!("{complete}[2026-12-29 20:00:06] [AppID 440] Uploading file save2.dat\n");
        assert_eq!(classify_cloud_log_tail(&restarted, "440", base_ts), CloudSyncStatus::InProgress);
    }

    #[test]
    fn cloud_wait_decision_respects_grace_quiet_and_cap() {
        assert_eq!(
            cloud_wait_decision(7_999, CloudSyncStatus::Complete, Some(10_000), Some(10_000), 120_000),
            CloudWaitAction::Wait
        );
        assert_eq!(
            cloud_wait_decision(10_000, CloudSyncStatus::Complete, Some(2_999), None, 120_000),
            CloudWaitAction::Wait
        );
        assert_eq!(
            cloud_wait_decision(8_500, CloudSyncStatus::Complete, Some(3_000), Some(4_000), 120_000),
            CloudWaitAction::Ready
        );
        assert_eq!(
            cloud_wait_decision(12_000, CloudSyncStatus::InProgress, Some(10_000), None, 120_000),
            CloudWaitAction::Wait
        );
        assert_eq!(
            cloud_wait_decision(20_000, CloudSyncStatus::InProgress, Some(15_000), None, 120_000),
            CloudWaitAction::Ready
        );
        assert_eq!(
            cloud_wait_decision(9_000, CloudSyncStatus::NoRecentActivity, Some(9_000), None, 120_000),
            CloudWaitAction::Wait
        );
        assert_eq!(
            cloud_wait_decision(10_000, CloudSyncStatus::NoRecentActivity, Some(5_000), None, 120_000),
            CloudWaitAction::Ready
        );
        assert_eq!(
            cloud_wait_decision(120_000, CloudSyncStatus::InProgress, Some(100), Some(100), 120_000),
            CloudWaitAction::Ready
        );
    }
}
