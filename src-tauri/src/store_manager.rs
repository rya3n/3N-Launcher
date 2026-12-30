//! Managed on-demand lifecycle & RAM/CPU optimizer for Steam and Epic Games.
//!
//! - **Steam On-Demand (`manageSteam == true`):** keeps Steam closed (0 MB RAM)
//!   while browsing the 3N Launcher. Opens `steam.exe` silently with
//!   `-silent -nochatui -nofriendsui` ONLY when launching a Steam game or starting
//!   a Steam download/update, tracks ownership strictly so a manually opened Steam
//!   session is never closed, waits safely for Steam Cloud Sync (and post-exit
//!   achievement/playtime updates) after a Steam game exits, and shuts Steam down
//!   cleanly (`steam.exe -shutdown`) once all Steam games and downloads are idle.
//! - **Epic Games On-Demand (`manageEpic == true`):** keeps
//!   `EpicGamesLauncher.exe` closed until needed (Legendary and direct games run
//!   without opening it). Tracks strict generation-guarded ownership when opening
//!   Epic for a game or download, waits safely for Epic Cloud Save sync when an
//!   Epic game exits, and closes `EpicGamesLauncher.exe` cleanly (graceful
//!   `WM_CLOSE`, with a PID-scoped fallback if it only minimizes to tray) once
//!   all Epic games and downloads are idle.
//! - Applies Windows Efficiency Mode (`EcoQoS`), lower priority, and working-set
//!   memory trimming via `syshelper.exe`'s `procQos` ONLY to `steamwebhelper.exe`
//!   and `EpicWebHelper.exe` (never touching `steam.exe`, `EpicGamesLauncher.exe`,
//!   games, DRM, or anti-cheat).
//! - On launcher exit, cleanly shuts down Steam (`steam.exe -shutdown`) or Epic
//!   Games (`taskkill /PID <pid>` with PID-scoped fallback) ONLY if the 3N
//!   Launcher started them and no game or active store download is running.

use crate::{launcher, setting, winapi};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Seek, SeekFrom},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::{Duration, SystemTime},
};
use tauri::AppHandle;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CLOUD_LOG_TAIL_BYTES: u64 = 32 * 1024;
const EPIC_CLOUD_LOG_TAIL_BYTES: u64 = 64 * 1024;
const CLOUD_LOG_LOOKBACK_MS: i64 = 6_000;
const MIN_POST_GAME_WAIT_MS: u64 = 8_000;
const MIN_POST_DOWNLOAD_WAIT_MS: u64 = 8_000;
const IN_PROGRESS_QUIET_MS: u64 = 60_000;
const CLOUD_MAX_WAIT_MS: u64 = 120_000;

#[cfg(test)]
pub const STEAM_LIGHTWEIGHT_ARGS: &[&str] = &["-silent", "-nochatui", "-nofriendsui"];
pub const STEAM_LAUNCH_PREFIX: &str = "-silent -nochatui -nofriendsui";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct StoreOwnership {
    owned: bool,
    pid: u32,
    gen: u64,
    shutting_down_pid: u32,
}

impl StoreOwnership {
    fn claim_fresh(&mut self) -> u64 {
        self.gen = self.gen.wrapping_add(1);
        self.owned = true;
        self.pid = 0;
        self.shutting_down_pid = 0;
        self.gen
    }

    fn clear(&mut self) {
        self.owned = false;
        self.pid = 0;
        self.shutting_down_pid = 0;
        self.gen = self.gen.wrapping_add(1);
    }

    fn rollback_fresh(&mut self, claim_gen: u64) -> bool {
        if self.gen == claim_gen && self.owned && self.pid == 0 {
            self.owned = false;
            self.gen = self.gen.wrapping_add(1);
            true
        } else {
            false
        }
    }

    fn record_pid(&mut self, expected_gen: Option<u64>, pid: u32) -> bool {
        if self.owned
            && self.pid == 0
            && expected_gen.is_none_or(|g| self.gen == g)
            && pid != 0
            && pid != self.shutting_down_pid
        {
            self.pid = pid;
            true
        } else {
            false
        }
    }

    fn finish_shutdown(&mut self, own_gen: u64, spid: u32) -> bool {
        if self.gen == own_gen && self.pid == spid {
            self.owned = false;
            self.pid = 0;
            self.shutting_down_pid = 0;
            self.gen = self.gen.wrapping_add(1);
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone)]
struct PendingCloudSync {
    appid: String,
    exit_ms: i64,
}

static STEAM_OWNERSHIP: LazyLock<Mutex<StoreOwnership>> =
    LazyLock::new(|| Mutex::new(StoreOwnership::default()));
static PENDING_CLOUD: LazyLock<Mutex<Option<PendingCloudSync>>> =
    LazyLock::new(|| Mutex::new(None));
static EPIC_OWNERSHIP: LazyLock<Mutex<StoreOwnership>> =
    LazyLock::new(|| Mutex::new(StoreOwnership::default()));
static EPIC_PENDING_CLOUD: LazyLock<Mutex<Option<PendingCloudSync>>> =
    LazyLock::new(|| Mutex::new(None));
static STOPPED: AtomicBool = AtomicBool::new(false);
static LOOP_GEN: AtomicU64 = AtomicU64::new(0);
static SHUTDOWN_GEN: AtomicU64 = AtomicU64::new(0);
static EPIC_SHUTDOWN_GEN: AtomicU64 = AtomicU64::new(0);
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

fn is_owned_process_alive(
    owned: bool,
    started_pid: u32,
    exe_name: &str,
    procs: &[(u32, u32, String)],
) -> bool {
    owned
        && started_pid != 0
        && procs
            .iter()
            .any(|(p, _, n)| *p == started_pid && n.eq_ignore_ascii_case(exe_name))
}

fn is_owned_steam_alive(owned: bool, started_pid: u32, procs: &[(u32, u32, String)]) -> bool {
    is_owned_process_alive(owned, started_pid, "steam.exe", procs)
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
    static STEAM_URI: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)steam://(?:rungameid|run|launch)/(\d+)").unwrap());
    let target = g["launch"]["target"].as_str().unwrap_or("");
    let is_steam_uri = target.to_ascii_lowercase().starts_with("steam://");
    let is_steam = g["source"].as_str() == Some("steam")
        || g["launch"]["type"].as_str() == Some("steam")
        || is_steam_uri;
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
    if is_steam_uri {
        if let Some(cap) = STEAM_URI.captures(target) {
            return Some(cap[1].to_string());
        }
    }
    Some(String::new())
}

pub fn is_steam_owned() -> bool {
    STEAM_OWNERSHIP.lock().unwrap().owned
}

pub fn cancel_steam_shutdown() {
    SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst);
}

pub fn clear_steam_ownership() {
    STEAM_OWNERSHIP.lock().unwrap().clear();
    *PENDING_CLOUD.lock().unwrap() = None;
}

/// Relinquish ownership when the user explicitly opens Steam's UI so the
/// launcher will never auto-close a Steam window they chose to open.
pub fn release_steam_ownership() {
    cancel_steam_shutdown();
    clear_steam_ownership();
}

pub fn is_epic_owned() -> bool {
    EPIC_OWNERSHIP.lock().unwrap().owned
}

pub fn cancel_epic_shutdown() {
    EPIC_SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst);
}

pub fn clear_epic_ownership() {
    EPIC_OWNERSHIP.lock().unwrap().clear();
    *EPIC_PENDING_CLOUD.lock().unwrap() = None;
}

/// Relinquish ownership when the user explicitly opens Epic Games UI so the
/// launcher will never auto-close an Epic window they chose to open.
pub fn release_epic_ownership() {
    cancel_epic_shutdown();
    clear_epic_ownership();
}

pub fn epic_app_name_for_game(g: &Value) -> Option<String> {
    if g["launch"]["type"].as_str() == Some("legendary") {
        return None;
    }
    let target = g["launch"]["target"].as_str().unwrap_or("");
    let is_epic_uri = target.to_ascii_lowercase().starts_with("com.epicgames.launcher://");
    let is_epic = is_epic_uri || g["source"].as_str() == Some("epic");
    if !is_epic {
        return None;
    }
    if let Some(name) = g["epicAppName"].as_str().filter(|s| !s.is_empty()) {
        return Some(name.to_string());
    }
    if let Some(name) = g["id"]
        .as_str()
        .and_then(|s| s.strip_prefix("epic-"))
        .filter(|s| !s.is_empty())
    {
        return Some(name.to_string());
    }
    if is_epic_uri {
        let lower_prefix_len = "com.epicgames.launcher://apps/".len();
        if target.to_ascii_lowercase().starts_with("com.epicgames.launcher://apps/") {
            let body = target[lower_prefix_len..]
                .split('?')
                .next()
                .unwrap_or("")
                .replace("%3A", ":")
                .replace("%3a", ":");
            if let Some(last) = body.rsplit(':').find(|s| !s.is_empty()) {
                return Some(last.to_string());
            }
        }
    }
    Some(String::new())
}

fn claim_fresh_epic_ownership() -> u64 {
    EPIC_OWNERSHIP.lock().unwrap().claim_fresh()
}

fn record_captured_epic_pid(expected_gen: Option<u64>, pid: u32) -> bool {
    EPIC_OWNERSHIP.lock().unwrap().record_pid(expected_gen, pid)
}

fn claim_fresh_steam_ownership() -> u64 {
    STEAM_OWNERSHIP.lock().unwrap().claim_fresh()
}

pub fn rollback_fresh_steam_claim(claim_gen: Option<u64>) {
    if let Some(g) = claim_gen {
        STEAM_OWNERSHIP.lock().unwrap().rollback_fresh(g);
    }
}

fn record_captured_pid(expected_gen: Option<u64>, pid: u32) -> bool {
    STEAM_OWNERSHIP.lock().unwrap().record_pid(expected_gen, pid)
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
            "cloud sync complete",
            "nothing to upload",
            "nothing to sync",
            "no files to upload",
            "no changes to upload",
            "is up to date",
            "all files up to date",
            "sync finished",
            "finished sync",
            "sync failed",
            "sync cancelled",
            "sync canceled",
            "sync aborted",
            "skipping sync",
        ];
        const ACTIVE_MARKERS: &[&str] = &[
            "starting sync",
            "sync job",
            "uploading",
            "beginning upload",
            "upload started",
            "upload complete",
            "downloading",
            "syncing",
            "pending upload",
            "queued",
            "autocloud",
            "eval complete",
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
            if min_quiet >= IN_PROGRESS_QUIET_MS {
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

pub fn any_epic_client_game_running(app: &AppHandle) -> bool {
    let list = launcher(app).monitor.list();
    let Some(arr) = list.as_array() else {
        return false;
    };
    arr.iter().any(|r| {
        r["id"]
            .as_str()
            .and_then(|id| crate::library::find(app, id))
            .is_some_and(|g| epic_app_name_for_game(&g).is_some())
    })
}

fn utc_ymdhms_to_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, se: i64, ms: i64) -> Option<i64> {
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&mi)
        || !(0..=60).contains(&se)
        || !(0..=999).contains(&ms)
    {
        return None;
    }
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + se * 1000 + ms)
}

fn contains_app_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hb = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let before_ok = pos == 0 || {
            let c = hb[pos - 1];
            !c.is_ascii_alphanumeric() && c != b'_'
        };
        let after_ok = end == hb.len() || {
            let c = hb[end];
            !c.is_ascii_alphanumeric() && c != b'_'
        };
        if before_ok && after_ok {
            return true;
        }
        start = pos + needle.len().max(1);
    }
    false
}

fn parse_epic_log_timestamp_ms(line: &str) -> Option<i64> {
    let num = |s: &str, a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let b = line.as_bytes();
    // Classic EGL v1 Unreal format: [YYYY.MM.DD-HH.MM.SS:mmm]
    if b.first() == Some(&b'[')
        && b.len() >= 21
        && b[5] == b'.'
        && b[8] == b'.'
        && b[11] == b'-'
        && b[14] == b'.'
        && b[17] == b'.'
    {
        let (y, mo, d, h, mi, se) = (
            num(line, 1, 5)?,
            num(line, 6, 8)?,
            num(line, 9, 11)?,
            num(line, 12, 14)?,
            num(line, 15, 17)?,
            num(line, 18, 20)?,
        );
        let ms = if b.get(20) == Some(&b':') {
            num(line, 21, 24).unwrap_or(0)
        } else {
            0
        };
        return utc_ymdhms_to_ms(y, mo, d, h, mi, se, ms);
    }
    // EGL v2 ISO UTC format: YYYY-MM-DDTHH:MM:SS(.mmm...)Z
    if b.len() >= 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
    {
        let (y, mo, d, h, mi, se) = (
            num(line, 0, 4)?,
            num(line, 5, 7)?,
            num(line, 8, 10)?,
            num(line, 11, 13)?,
            num(line, 14, 16)?,
            num(line, 17, 19)?,
        );
        let ms = if b.get(19) == Some(&b'.') {
            num(line, 20, 23).unwrap_or(0)
        } else {
            0
        };
        return utc_ymdhms_to_ms(y, mo, d, h, mi, se, ms);
    }
    None
}

fn classify_epic_cloud_log_tail(tail: &str, app_name: &str, since_ms: i64) -> CloudSyncStatus {
    let app_lc = app_name.trim().to_ascii_lowercase();
    let mut status = CloudSyncStatus::NoRecentActivity;
    for raw_line in tail.lines() {
        let line = raw_line.trim_end_matches('\r');
        let Some(ts_ms) = parse_epic_log_timestamp_ms(line) else {
            continue;
        };
        if ts_ms < since_ms {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let mentions_app = contains_app_token(&lower, &app_lc);
        if !app_lc.is_empty()
            && (lower.contains("app_id=") || lower.contains("app_name="))
            && !mentions_app
        {
            continue;
        }
        let has_cloud_kw = lower.contains("cloudsave")
            || lower.contains("cloudsync")
            || lower.contains("cloud sync")
            || lower.contains("cloud storage")
            || lower.contains("fcloudsavemanager");
        if !mentions_app && !has_cloud_kw {
            continue;
        }
        const COMPLETE_MARKERS: &[&str] = &[
            "cloud sync complete",
            "cloudsynccomplete",
            "cloudsyncfinished",
            "cloud save sync complete",
            "cloud saves up to date",
            "nothing to upload",
            "no changes to upload",
            "no files to upload",
            "sync complete",
            "sync finished",
            "sync failed",
            "cloudsyncfailed",
            "cloud saves not enabled",
            "cloudsavesdisabled",
            "category=cloudsync.completed",
            "category=cloudsync.ended",
            "category=cloudsave.completed",
            "category=cloudsave.ended",
        ];
        const ACTIVE_MARKERS: &[&str] = &[
            "new_state=cloudsyncing",
            "new_state=syncing",
            "cloudsyncing",
            "syncing cloud",
            "cloud sync started",
            "starting cloud",
            "begincloudsync",
            "uploading cloud",
            "uploading save",
            "downloading cloud",
            "category=cloudsync.started",
            "category=cloudsave.started",
        ];
        let can_launch_complete = lower.contains("new_state=canlaunch")
            && !lower.contains("old_state=running")
            && (mentions_app || (app_lc.is_empty() && status == CloudSyncStatus::InProgress));
        if COMPLETE_MARKERS.iter().any(|m| lower.contains(m)) || can_launch_complete {
            status = CloudSyncStatus::Complete;
        } else if ACTIVE_MARKERS.iter().any(|m| lower.contains(m))
            || (lower.contains("fcloudsavemanager")
                && (lower.contains("upload")
                    || lower.contains("sync")
                    || lower.contains("download")))
        {
            status = CloudSyncStatus::InProgress;
        }
    }
    status
}

fn newest_epic_log_file(local_app_data: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
    let v2_dir = local_app_data.join("com.epicgames.eglv2").join("logs");
    if let Ok(entries) = fs::read_dir(v2_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("epicgameslauncher") && name.ends_with(".log") {
                if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                    candidates.push((mtime, entry.path()));
                }
            }
        }
    }
    let v1_log = local_app_data
        .join("EpicGamesLauncher")
        .join("Saved")
        .join("Logs")
        .join("EpicGamesLauncher.log");
    if let Ok(mtime) = fs::metadata(&v1_log).and_then(|m| m.modified()) {
        candidates.push((mtime, v1_log));
    }
    candidates.into_iter().max_by_key(|(m, _)| *m).map(|(_, p)| p)
}

fn read_epic_cloud_sync_probe(
    app_name: &str,
    since_ms: i64,
) -> (CloudSyncStatus, Option<u64>, Option<u64>) {
    let Ok(local_raw) = std::env::var("LOCALAPPDATA") else {
        return (CloudSyncStatus::NoRecentActivity, None, None);
    };
    if local_raw.is_empty() {
        return (CloudSyncStatus::NoRecentActivity, None, None);
    }
    let local_app_data = PathBuf::from(local_raw);
    let log_path = newest_epic_log_file(&local_app_data);
    let log_quiet_ms = log_path.as_deref().and_then(file_age_ms);
    let status = log_path
        .as_deref()
        .and_then(|p| {
            let mut f = fs::File::open(p).ok()?;
            let size = f.metadata().ok()?.len();
            let len = size.min(EPIC_CLOUD_LOG_TAIL_BYTES);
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
            Some(classify_epic_cloud_log_tail(slice, app_name, since_ms))
        })
        .unwrap_or(CloudSyncStatus::NoRecentActivity);

    let saves_dir = local_app_data
        .join("EpicGamesLauncher")
        .join("Saved")
        .join("Saves");
    let mut saves_quiet_ms = file_age_ms(&saves_dir);
    if let Ok(entries) = fs::read_dir(&saves_dir) {
        for entry in entries.flatten() {
            if let Some(age) = file_age_ms(&entry.path()) {
                saves_quiet_ms = Some(match saves_quiet_ms {
                    Some(prev) => prev.min(age),
                    None => age,
                });
            }
        }
    }
    (status, log_quiet_ms, saves_quiet_ms)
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

async fn wait_if_shutting_down_steam() {
    let sd_pid = STEAM_OWNERSHIP.lock().unwrap().shutting_down_pid;
    if sd_pid == 0 {
        return;
    }
    for _ in 0..30 {
        if STEAM_OWNERSHIP.lock().unwrap().shutting_down_pid != sd_pid {
            break;
        }
        let alive = tauri::async_runtime::spawn_blocking(move || {
            winapi::processes()
                .iter()
                .any(|(p, _, n)| *p == sd_pid && n.eq_ignore_ascii_case("steam.exe"))
        })
        .await
        .unwrap_or(false);
        if !alive {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut s = STEAM_OWNERSHIP.lock().unwrap();
    if s.shutting_down_pid == sd_pid {
        s.shutting_down_pid = 0;
    }
}

fn spawn_steam_pid_capture(own_gen: u64) {
    tauri::async_runtime::spawn(async move {
        for _ in 0..30 {
            if STOPPED.load(Ordering::SeqCst) {
                return;
            }
            {
                let s = STEAM_OWNERSHIP.lock().unwrap();
                if !s.owned || s.gen != own_gen || s.pid != 0 {
                    return;
                }
            }
            if let Some(pid) = tauri::async_runtime::spawn_blocking(|| {
                find_pid(&winapi::processes(), "steam.exe")
            })
            .await
            .ok()
            .flatten()
            {
                if record_captured_pid(Some(own_gen), pid) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

pub async fn capture_steam_pid_if_owned() {
    let own_gen = {
        let s = STEAM_OWNERSHIP.lock().unwrap();
        if !s.owned || s.pid != 0 {
            return;
        }
        s.gen
    };
    if let Some(pid) = tauri::async_runtime::spawn_blocking(|| {
        find_pid(&winapi::processes(), "steam.exe")
    })
    .await
    .ok()
    .flatten()
    {
        record_captured_pid(Some(own_gen), pid);
    }
}

pub async fn note_steam_game_launch(app: &AppHandle) -> Option<u64> {
    cancel_steam_shutdown();
    if setting(app, "manageSteam") != true {
        return None;
    }
    wait_if_shutting_down_steam().await;
    let procs = tauri::async_runtime::spawn_blocking(winapi::processes)
        .await
        .unwrap_or_default();
    let live_steam_pid = find_pid(&procs, "steam.exe");
    let claim_gen = match live_steam_pid {
        None => {
            let g = claim_fresh_steam_ownership();
            spawn_steam_pid_capture(g);
            Some(g)
        }
        Some(pid) => {
            let clear_needed = {
                let mut s = STEAM_OWNERSHIP.lock().unwrap();
                if s.owned {
                    if s.pid != 0 && s.pid != pid {
                        // User restarted Steam manually: stop owning it.
                        true
                    } else {
                        if s.pid == 0 && pid != s.shutting_down_pid {
                            s.pid = pid;
                        }
                        false
                    }
                } else {
                    false
                }
            };
            if clear_needed {
                clear_steam_ownership();
            }
            None
        }
    };
    schedule_optimize_passes(app);
    claim_gen
}

pub fn note_steam_started_by_downloads(app: &AppHandle, claim_ownership: bool) -> Option<u64> {
    cancel_steam_shutdown();
    if setting(app, "manageSteam") != true {
        return None;
    }
    let claim_gen = if claim_ownership {
        let g = claim_fresh_steam_ownership();
        spawn_steam_pid_capture(g);
        Some(g)
    } else {
        clear_steam_ownership();
        None
    };
    schedule_optimize_passes(app);
    claim_gen
}

async fn wait_if_shutting_down_epic() {
    let sd_pid = EPIC_OWNERSHIP.lock().unwrap().shutting_down_pid;
    if sd_pid == 0 {
        return;
    }
    for _ in 0..30 {
        if EPIC_OWNERSHIP.lock().unwrap().shutting_down_pid != sd_pid {
            break;
        }
        let alive = tauri::async_runtime::spawn_blocking(move || {
            winapi::processes()
                .iter()
                .any(|(p, _, n)| *p == sd_pid && n.eq_ignore_ascii_case("EpicGamesLauncher.exe"))
        })
        .await
        .unwrap_or(false);
        if !alive {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut s = EPIC_OWNERSHIP.lock().unwrap();
    if s.shutting_down_pid == sd_pid {
        s.shutting_down_pid = 0;
    }
}

fn spawn_epic_pid_capture(own_gen: u64) {
    tauri::async_runtime::spawn(async move {
        // Skip brief bootstrapper handoff before capturing the real launcher PID.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        for _ in 0..40 {
            if STOPPED.load(Ordering::SeqCst) {
                return;
            }
            {
                let s = EPIC_OWNERSHIP.lock().unwrap();
                if !s.owned || s.gen != own_gen || s.pid != 0 {
                    return;
                }
            }
            if let Some(pid) = tauri::async_runtime::spawn_blocking(|| {
                find_pid(&winapi::processes(), "EpicGamesLauncher.exe")
            })
            .await
            .ok()
            .flatten()
            {
                if record_captured_epic_pid(Some(own_gen), pid) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

pub async fn note_epic_uri_launch(app: &AppHandle) {
    cancel_epic_shutdown();
    if setting(app, "manageEpic") != true {
        return;
    }
    wait_if_shutting_down_epic().await;
    let procs = tauri::async_runtime::spawn_blocking(winapi::processes)
        .await
        .unwrap_or_default();
    let live_epic_pid = find_pid(&procs, "EpicGamesLauncher.exe");
    match live_epic_pid {
        None => {
            let g = claim_fresh_epic_ownership();
            spawn_epic_pid_capture(g);
        }
        Some(pid) => {
            let clear_needed = {
                let mut s = EPIC_OWNERSHIP.lock().unwrap();
                if s.owned {
                    if s.pid != 0 && s.pid != pid {
                        // User restarted Epic Games Launcher manually: stop owning it.
                        true
                    } else {
                        if s.pid == 0 && pid != s.shutting_down_pid {
                            s.pid = pid;
                        }
                        false
                    }
                } else {
                    false
                }
            };
            if clear_needed {
                clear_epic_ownership();
            }
        }
    }
    schedule_optimize_passes(app);
}

pub async fn optimize_now(app: &AppHandle) {
    optimize_pass(app, true).await;
}

fn effective_opt_flags(
    manage_steam: bool,
    steam_dl_busy: bool,
    manage_epic: bool,
    epic_dl_busy: bool,
) -> (bool, bool) {
    (manage_steam && !steam_dl_busy, manage_epic && !epic_dl_busy)
}

pub fn on_store_download_started(app: &AppHandle) {
    if STOPPED.load(Ordering::SeqCst) || OPTIMIZED_PIDS.lock().unwrap().is_empty() {
        return;
    }
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        optimize_pass(&a, false).await;
    });
}

async fn optimize_pass(app: &AppHandle, force_trim: bool) {
    let steam_dl_busy = crate::steamdownloads::has_active_steam_downloads(app);
    let epic_dl_busy = crate::epicdownloads::has_active_epic_downloads(app);
    let (opt_steam, opt_epic) = effective_opt_flags(
        setting(app, "manageSteam") == true,
        steam_dl_busy,
        setting(app, "manageEpic") == true,
        epic_dl_busy,
    );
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

async fn sleep_cancelable(gen_atomic: &AtomicU64, gen: u64, total_ms: u64) -> bool {
    let mut left = total_ms;
    while left > 0 {
        if gen_atomic.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
            return false;
        }
        let step = left.min(500);
        tokio::time::sleep(Duration::from_millis(step)).await;
        left -= step;
    }
    gen_atomic.load(Ordering::SeqCst) == gen && !STOPPED.load(Ordering::SeqCst)
}

async fn restore_helper_qos(
    app: &AppHandle,
    procs: &[(u32, u32, String)],
    steam: bool,
    epic: bool,
) {
    let helpers = helper_pids_for(procs, steam, epic);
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
    wait_cloud: Option<PendingCloudSync>,
) {
    if let Some(cloud) = wait_cloud {
        let elapsed_so_far = (crate::util::now_ms() - cloud.exit_ms).max(0) as u64;
        if elapsed_so_far < MIN_POST_GAME_WAIT_MS
            && !sleep_cancelable(&SHUTDOWN_GEN, gen, MIN_POST_GAME_WAIT_MS - elapsed_so_far).await
        {
            return;
        }
        crate::library::refresh_steam_playtime(&app).await;
        let since_ms = cloud.exit_ms - CLOUD_LOG_LOOKBACK_MS;
        loop {
            if SHUTDOWN_GEN.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
                return;
            }
            if setting(&app, "manageSteam") != true
                || !is_steam_owned()
                || any_steam_game_running(&app)
                || crate::games::launch_in_progress(&app)
                || crate::steamdownloads::has_active_steam_downloads(&app)
                || crate::games::steam_window_allowed(&app)
            {
                return;
            }
            let elapsed_ms = (crate::util::now_ms() - cloud.exit_ms).max(0) as u64;
            let steam_dir = crate::scanner::find_steam_path().map(PathBuf::from);
            let action = match steam_dir {
                Some(dir) => {
                    let appid_c = cloud.appid.clone();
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
                let mut pc = PENDING_CLOUD.lock().unwrap();
                if pc.as_ref().is_some_and(|p| p.exit_ms == cloud.exit_ms) {
                    *pc = None;
                }
                break;
            }
            if !sleep_cancelable(&SHUTDOWN_GEN, gen, 1500).await {
                return;
            }
        }
    } else if !sleep_cancelable(&SHUTDOWN_GEN, gen, MIN_POST_DOWNLOAD_WAIT_MS).await {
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
    let (owned, spid, own_gen) = {
        let s = STEAM_OWNERSHIP.lock().unwrap();
        (s.owned, s.pid, s.gen)
    };
    if !is_owned_steam_alive(owned, spid, &procs) {
        if owned && spid != 0 {
            let mut s = STEAM_OWNERSHIP.lock().unwrap();
            if s.gen == own_gen {
                s.clear();
                drop(s);
                *PENDING_CLOUD.lock().unwrap() = None;
            }
        }
        return;
    }

    crate::library::refresh_steam_playtime(&app).await;
    restore_helper_qos(&app, &procs, true, false).await;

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

    let marked = {
        let mut s = STEAM_OWNERSHIP.lock().unwrap();
        if s.gen == own_gen && s.owned && s.pid == spid {
            s.shutting_down_pid = spid;
            true
        } else {
            false
        }
    };
    if !marked {
        return;
    }

    let spawned = if let Some(exe) = find_steam_exe() {
        let mut cmd = Command::new(&exe);
        cmd.arg("-shutdown").creation_flags(CREATE_NO_WINDOW);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        cmd.spawn().is_ok()
    } else {
        false
    };
    if !spawned {
        let mut s = STEAM_OWNERSHIP.lock().unwrap();
        if s.shutting_down_pid == spid {
            s.shutting_down_pid = 0;
        }
        return;
    }
    crate::debug::note(
        "storeManager",
        json!({ "event": "steamAutoShutdown", "reason": reason, "pid": spid }),
    );

    for _ in 0..50 {
        if !sleep_cancelable(&SHUTDOWN_GEN, gen, 500).await {
            return;
        }
        let procs_now = tauri::async_runtime::spawn_blocking(winapi::processes)
            .await
            .unwrap_or_default();
        if !process_running(&procs_now, "steam.exe") {
            if SHUTDOWN_GEN.load(Ordering::SeqCst) == gen {
                let cleared = STEAM_OWNERSHIP.lock().unwrap().finish_shutdown(own_gen, spid);
                if cleared {
                    *PENDING_CLOUD.lock().unwrap() = None;
                }
            }
            let alive: HashSet<u32> = procs_now.iter().map(|(pid, _, _)| *pid).collect();
            OPTIMIZED_PIDS.lock().unwrap().retain(|pid| alive.contains(pid));
            return;
        }
    }
    let mut s = STEAM_OWNERSHIP.lock().unwrap();
    if s.shutting_down_pid == spid {
        s.shutting_down_pid = 0;
    }
}

async fn perform_epic_idle_shutdown(
    app: AppHandle,
    gen: u64,
    reason: &'static str,
    wait_cloud: Option<PendingCloudSync>,
) {
    if let Some(cloud) = wait_cloud {
        let elapsed_so_far = (crate::util::now_ms() - cloud.exit_ms).max(0) as u64;
        if elapsed_so_far < MIN_POST_GAME_WAIT_MS
            && !sleep_cancelable(&EPIC_SHUTDOWN_GEN, gen, MIN_POST_GAME_WAIT_MS - elapsed_so_far)
                .await
        {
            return;
        }
        let since_ms = cloud.exit_ms - CLOUD_LOG_LOOKBACK_MS;
        loop {
            if EPIC_SHUTDOWN_GEN.load(Ordering::SeqCst) != gen || STOPPED.load(Ordering::SeqCst) {
                return;
            }
            if setting(&app, "manageEpic") != true
                || !is_epic_owned()
                || any_epic_client_game_running(&app)
                || crate::games::launch_in_progress(&app)
                || crate::epicdownloads::has_active_epic_downloads_fresh(&app).await
            {
                return;
            }
            let elapsed_ms = (crate::util::now_ms() - cloud.exit_ms).max(0) as u64;
            let app_c = cloud.appid.clone();
            let (status, log_q, saves_q) = tauri::async_runtime::spawn_blocking(move || {
                read_epic_cloud_sync_probe(&app_c, since_ms)
            })
            .await
            .unwrap_or((CloudSyncStatus::NoRecentActivity, None, None));
            if cloud_wait_decision(elapsed_ms, status, log_q, saves_q, CLOUD_MAX_WAIT_MS)
                == CloudWaitAction::Ready
            {
                let mut pc = EPIC_PENDING_CLOUD.lock().unwrap();
                if pc.as_ref().is_some_and(|p| p.exit_ms == cloud.exit_ms) {
                    *pc = None;
                }
                break;
            }
            if !sleep_cancelable(&EPIC_SHUTDOWN_GEN, gen, 1500).await {
                return;
            }
        }
    } else if !sleep_cancelable(&EPIC_SHUTDOWN_GEN, gen, MIN_POST_DOWNLOAD_WAIT_MS).await {
        return;
    }

    if EPIC_SHUTDOWN_GEN.load(Ordering::SeqCst) != gen
        || STOPPED.load(Ordering::SeqCst)
        || setting(&app, "manageEpic") != true
        || any_epic_client_game_running(&app)
        || crate::games::launch_in_progress(&app)
        || crate::epicdownloads::has_active_epic_downloads_fresh(&app).await
    {
        return;
    }

    let procs = tauri::async_runtime::spawn_blocking(winapi::processes)
        .await
        .unwrap_or_default();
    let (owned, epid, own_gen) = {
        let s = EPIC_OWNERSHIP.lock().unwrap();
        (s.owned, s.pid, s.gen)
    };
    if !is_owned_process_alive(owned, epid, "EpicGamesLauncher.exe", &procs) {
        if owned && epid != 0 {
            let mut s = EPIC_OWNERSHIP.lock().unwrap();
            if s.gen == own_gen {
                s.clear();
                drop(s);
                *EPIC_PENDING_CLOUD.lock().unwrap() = None;
            }
        }
        return;
    }

    restore_helper_qos(&app, &procs, false, true).await;

    if EPIC_SHUTDOWN_GEN.load(Ordering::SeqCst) != gen
        || STOPPED.load(Ordering::SeqCst)
        || setting(&app, "manageEpic") != true
        || any_epic_client_game_running(&app)
        || crate::games::launch_in_progress(&app)
        || crate::epicdownloads::has_active_epic_downloads_fresh(&app).await
    {
        return;
    }

    let marked = {
        let mut s = EPIC_OWNERSHIP.lock().unwrap();
        if s.gen == own_gen && s.owned && s.pid == epid {
            s.shutting_down_pid = epid;
            true
        } else {
            false
        }
    };
    if !marked {
        return;
    }

    // Stage 1: graceful WM_CLOSE to the exact Epic PID we started.
    let pid_str = epid.to_string();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid_str])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    })
    .await;

    let mut exited = false;
    let mut forced = false;
    let mut last_procs: Vec<(u32, u32, String)> = Vec::new();
    for _ in 0..10 {
        if !sleep_cancelable(&EPIC_SHUTDOWN_GEN, gen, 500).await {
            let mut s = EPIC_OWNERSHIP.lock().unwrap();
            if s.shutting_down_pid == epid {
                s.shutting_down_pid = 0;
            }
            return;
        }
        let procs_now = tauri::async_runtime::spawn_blocking(winapi::processes)
            .await
            .unwrap_or_default();
        if !is_owned_process_alive(true, epid, "EpicGamesLauncher.exe", &procs_now) {
            exited = true;
            last_procs = procs_now;
            break;
        }
        last_procs = procs_now;
    }

    // Stage 2: Epic often ignores WM_CLOSE by minimizing to tray. Only force-close
    // the exact PID we launched after re-checking all safety guards.
    let still_owned_same_pid = {
        let s = EPIC_OWNERSHIP.lock().unwrap();
        s.owned && s.gen == own_gen && s.pid == epid
    };
    if !exited
        && still_owned_same_pid
        && EPIC_SHUTDOWN_GEN.load(Ordering::SeqCst) == gen
        && !STOPPED.load(Ordering::SeqCst)
        && setting(&app, "manageEpic") == true
        && !any_epic_client_game_running(&app)
        && !crate::games::launch_in_progress(&app)
        && !crate::epicdownloads::has_active_epic_downloads_fresh(&app).await
        && is_owned_process_alive(true, epid, "EpicGamesLauncher.exe", &last_procs)
    {
        forced = true;
        let pid_str = epid.to_string();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid_str, "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        })
        .await;
        for _ in 0..10 {
            if !sleep_cancelable(&EPIC_SHUTDOWN_GEN, gen, 500).await {
                break;
            }
            let procs_now = tauri::async_runtime::spawn_blocking(winapi::processes)
                .await
                .unwrap_or_default();
            if !is_owned_process_alive(true, epid, "EpicGamesLauncher.exe", &procs_now) {
                exited = true;
                last_procs = procs_now;
                break;
            }
            last_procs = procs_now;
        }
    }

    crate::debug::note(
        "storeManager",
        json!({ "event": "epicAutoShutdown", "reason": reason, "pid": epid, "forced": forced, "exited": exited }),
    );

    if exited && EPIC_SHUTDOWN_GEN.load(Ordering::SeqCst) == gen {
        let cleared = EPIC_OWNERSHIP.lock().unwrap().finish_shutdown(own_gen, epid);
        if cleared {
            *EPIC_PENDING_CLOUD.lock().unwrap() = None;
        }
        let alive: HashSet<u32> = last_procs.iter().map(|(pid, _, _)| *pid).collect();
        OPTIMIZED_PIDS.lock().unwrap().retain(|pid| alive.contains(pid));
    } else {
        let mut s = EPIC_OWNERSHIP.lock().unwrap();
        if s.shutting_down_pid == epid {
            s.shutting_down_pid = 0;
        }
    }
}

pub fn on_steam_game_ended(app: &AppHandle, appid: String) {
    if STOPPED.load(Ordering::SeqCst)
        || setting(app, "manageSteam") != true
        || !is_steam_owned()
    {
        return;
    }
    let pending = PendingCloudSync {
        appid,
        exit_ms: crate::util::now_ms(),
    };
    *PENDING_CLOUD.lock().unwrap() = Some(pending.clone());
    let gen = SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        perform_steam_idle_shutdown(a, gen, "game_ended", Some(pending)).await;
    });
}

pub fn on_steam_downloads_idle(app: &AppHandle) {
    if STOPPED.load(Ordering::SeqCst)
        || setting(app, "manageSteam") != true
        || !is_steam_owned()
    {
        return;
    }
    if any_steam_game_running(app)
        || crate::games::launch_in_progress(app)
        || crate::steamdownloads::has_active_steam_downloads(app)
    {
        return;
    }
    let wait_cloud = {
        let mut pc = PENDING_CLOUD.lock().unwrap();
        match pc.clone() {
            Some(p) if crate::util::now_ms() - p.exit_ms < CLOUD_MAX_WAIT_MS as i64 => Some(p),
            Some(_) => {
                *pc = None;
                None
            }
            None => None,
        }
    };
    let gen = SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        perform_steam_idle_shutdown(a, gen, "downloads_idle", wait_cloud).await;
    });
}

pub fn on_epic_game_ended(app: &AppHandle, app_name: String) {
    if STOPPED.load(Ordering::SeqCst)
        || setting(app, "manageEpic") != true
        || !is_epic_owned()
    {
        return;
    }
    let pending = PendingCloudSync {
        appid: app_name,
        exit_ms: crate::util::now_ms(),
    };
    *EPIC_PENDING_CLOUD.lock().unwrap() = Some(pending.clone());
    let gen = EPIC_SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        perform_epic_idle_shutdown(a, gen, "game_ended", Some(pending)).await;
    });
}

pub fn on_epic_downloads_idle(app: &AppHandle) {
    if STOPPED.load(Ordering::SeqCst)
        || setting(app, "manageEpic") != true
        || !is_epic_owned()
    {
        return;
    }
    if any_epic_client_game_running(app)
        || crate::games::launch_in_progress(app)
        || crate::epicdownloads::has_active_epic_downloads(app)
    {
        return;
    }
    let wait_cloud = {
        let mut pc = EPIC_PENDING_CLOUD.lock().unwrap();
        match pc.clone() {
            Some(p) if crate::util::now_ms() - p.exit_ms < CLOUD_MAX_WAIT_MS as i64 => Some(p),
            Some(_) => {
                *pc = None;
                None
            }
            None => None,
        }
    };
    let gen = EPIC_SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        perform_epic_idle_shutdown(a, gen, "downloads_idle", wait_cloud).await;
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
    if setting(app, "manageEpic") != true {
        cancel_epic_shutdown();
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
    EPIC_SHUTDOWN_GEN.fetch_add(1, Ordering::SeqCst);

    crate::epicdownloads::refresh_sync();
    let game_running = !launcher(app).monitor.is_empty() || crate::cloudgaming::any_running();
    let state = crate::steamdownloads::public_state(app);
    let items = state["items"].as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    let (steam_dl, epic_dl) = active_store_downloads(items);

    let manage_steam = setting(app, "manageSteam") == true;
    let manage_epic = setting(app, "manageEpic") == true;
    let (steam_owned, steam_pid) = {
        let mut s = STEAM_OWNERSHIP.lock().unwrap();
        let prev = (s.owned, s.pid);
        s.clear();
        prev
    };
    *PENDING_CLOUD.lock().unwrap() = None;
    let (epic_owned, epic_pid) = {
        let mut s = EPIC_OWNERSHIP.lock().unwrap();
        let prev = (s.owned, s.pid);
        s.clear();
        prev
    };
    let epic_cloud_pending = EPIC_PENDING_CLOUD
        .lock()
        .unwrap()
        .take()
        .is_some_and(|p| crate::util::now_ms() - p.exit_ms < CLOUD_MAX_WAIT_MS as i64);

    let procs = winapi::processes();
    let started_steam_alive = is_owned_steam_alive(steam_owned, steam_pid, &procs);
    let started_epic_alive =
        is_owned_process_alive(epic_owned, epic_pid, "EpicGamesLauncher.exe", &procs);

    let close_steam = should_close_store(manage_steam, started_steam_alive, game_running, steam_dl);
    let close_epic = should_close_store(
        manage_epic,
        started_epic_alive,
        game_running,
        epic_dl || epic_cloud_pending,
    );

    // Restore EcoQoS/priority on both Steam and Epic helpers so graceful shutdown isn't throttled.
    let restore_pids: Vec<u32> = {
        let alive: HashSet<u32> = procs.iter().map(|(pid, _, _)| *pid).collect();
        let known = OPTIMIZED_PIDS.lock().unwrap();
        let helpers = helper_pids_for(&procs, true, true);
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
        let pid_str = epic_pid.to_string();
        // Stage 1: graceful WM_CLOSE to the exact PID we launched.
        let _ = Command::new("taskkill")
            .args(["/PID", &pid_str])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let mut still_alive = true;
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(500));
            let procs_now = winapi::processes();
            if !is_owned_process_alive(true, epic_pid, "EpicGamesLauncher.exe", &procs_now) {
                still_alive = false;
                break;
            }
        }
        // Stage 2: PID-scoped fallback if Epic only minimized to tray.
        if still_alive {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid_str, "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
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
    fn effective_opt_flags_disables_throttling_during_active_downloads() {
        assert_eq!(effective_opt_flags(true, false, true, false), (true, true));
        assert_eq!(effective_opt_flags(true, true, true, false), (false, true));
        assert_eq!(effective_opt_flags(true, false, true, true), (true, false));
        assert_eq!(effective_opt_flags(true, true, true, true), (false, false));
        assert_eq!(effective_opt_flags(false, false, false, false), (false, false));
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

        let shortcut_uri_with_id = json!({
            "source": "folder",
            "steamAppId": "570",
            "launch": { "type": "uri", "target": "steam://rungameid/570" }
        });
        assert_eq!(steam_appid_for_game(&shortcut_uri_with_id), Some("570".into()));

        let shortcut_uri_no_id = json!({
            "source": "folder",
            "launch": { "type": "uri", "target": "steam://rungameid/570" }
        });
        assert_eq!(steam_appid_for_game(&shortcut_uri_no_id), Some("570".into()));

        let non_steam = json!({ "source": "epic", "steamAppId": "440" });
        assert_eq!(steam_appid_for_game(&non_steam), None);

        let store3n = json!({ "source": "store3n", "steamAppId": "1234" });
        assert_eq!(steam_appid_for_game(&store3n), None);

        let plain_exe = json!({ "source": "folder", "launch": { "type": "exe", "target": "C:\\Game\\game.exe" } });
        assert_eq!(steam_appid_for_game(&plain_exe), None);
    }

    #[test]
    fn steam_ownership_state_machine_guards_generations_and_shutdown_pid() {
        let mut s = StoreOwnership::default();
        let g1 = s.claim_fresh();
        assert!(s.owned);
        assert_eq!(s.pid, 0);

        // Stale gen cannot record a PID.
        assert!(!s.record_pid(Some(g1 - 1), 1111));
        assert_eq!(s.pid, 0);

        // Shutting-down PID cannot be re-recorded as the new instance.
        s.shutting_down_pid = 2222;
        assert!(!s.record_pid(Some(g1), 2222));
        assert_eq!(s.pid, 0);

        // Valid PID for current gen succeeds; subsequent record fails.
        assert!(s.record_pid(Some(g1), 3333));
        assert_eq!(s.pid, 3333);
        assert!(!s.record_pid(Some(g1), 4444));

        // rollback_fresh does nothing once a PID is recorded or gen differs.
        assert!(!s.rollback_fresh(g1));
        assert!(s.owned);

        // A fresh claim advances gen; old shutdown cannot clobber it.
        let g2 = s.claim_fresh();
        assert_ne!(g1, g2);
        assert!(!s.finish_shutdown(g1, 3333));
        assert!(s.owned);

        // rollback_fresh succeeds on matching gen with pid == 0.
        assert!(s.rollback_fresh(g2));
        assert!(!s.owned);

        // finish_shutdown clears only when both gen and pid match.
        let g3 = s.claim_fresh();
        assert!(s.record_pid(Some(g3), 5555));
        assert!(!s.finish_shutdown(g3, 9999));
        assert!(s.owned);
        assert!(s.finish_shutdown(g3, 5555));
        assert!(!s.owned);
        assert_eq!(s.pid, 0);
        assert_eq!(s.shutting_down_pid, 0);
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

        // Intermediate markers must NOT prematurely mark sync complete.
        let intermediate = format!(
            "{uploading}\
[2026-12-29 20:00:04] [AppID 440] AutoCloud complete\n\
[2026-12-29 20:00:04] [AppID 440] Eval complete\n\
[2026-12-29 20:00:04] [AppID 440] Upload complete\n"
        );
        assert_eq!(classify_cloud_log_tail(&intermediate, "440", base_ts), CloudSyncStatus::InProgress);

        let complete = format!("{intermediate}[2026-12-29 20:00:05] [AppID 440] Sync complete\n");
        assert_eq!(classify_cloud_log_tail(&complete, "440", base_ts), CloudSyncStatus::Complete);

        let job_complete = "[2026-12-29 20:00:04] [AppID 440] Sync job complete\n";
        assert_eq!(classify_cloud_log_tail(job_complete, "440", base_ts), CloudSyncStatus::Complete);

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
            cloud_wait_decision(12_000, CloudSyncStatus::InProgress, Some(15_000), None, 120_000),
            CloudWaitAction::Wait
        );
        assert_eq!(
            cloud_wait_decision(65_000, CloudSyncStatus::InProgress, Some(59_999), None, 120_000),
            CloudWaitAction::Wait
        );
        assert_eq!(
            cloud_wait_decision(65_000, CloudSyncStatus::InProgress, Some(60_000), None, 120_000),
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

    #[test]
    fn epic_app_name_for_game_extracts_and_excludes_legendary_and_steam() {
        let epic_with_field = json!({ "source": "epic", "epicAppName": "Sugar", "id": "epic-Sugar" });
        assert_eq!(epic_app_name_for_game(&epic_with_field), Some("Sugar".into()));

        let epic_from_id = json!({ "source": "epic", "id": "epic-Fortnite" });
        assert_eq!(epic_app_name_for_game(&epic_from_id), Some("Fortnite".into()));

        let epic_uri = json!({
            "source": "folder",
            "launch": { "type": "uri", "target": "com.epicgames.launcher://apps/ns%3Aitem%3AQuail?action=launch&silent=true" }
        });
        assert_eq!(epic_app_name_for_game(&epic_uri), Some("Quail".into()));

        let legendary = json!({ "source": "epic", "launch": { "type": "legendary", "app": "Fortnite" } });
        assert_eq!(epic_app_name_for_game(&legendary), None);

        let steam = json!({ "source": "steam", "steamAppId": "440" });
        assert_eq!(epic_app_name_for_game(&steam), None);
    }

    #[test]
    fn contains_app_token_respects_boundaries() {
        assert!(!contains_app_token(
            "category=library.productstatechanged app_id=ns:it:othergame",
            "cat"
        ));
        assert!(contains_app_token(
            "category=library.productstatechanged app_id=ns:it:cat",
            "cat"
        ));
        assert!(contains_app_token(r#"app_name="cat" outcome=ok"#, "cat"));
        assert!(!contains_app_token("app_id=ns:it:catalog", "cat"));
        assert!(!contains_app_token("app_id=ns:it:cat_demo", "cat"));
        assert!(!contains_app_token("anything", ""));
    }

    #[test]
    fn parse_epic_log_timestamp_supports_v2_iso_and_v1_unreal() {
        assert_eq!(
            parse_epic_log_timestamp_ms("2026-12-05T20:19:51.676053Z  INFO x"),
            Some(1_796_501_991_676)
        );
        assert_eq!(
            parse_epic_log_timestamp_ms("2026-12-05T20:19:51Z INFO x"),
            Some(1_796_501_991_000)
        );
        assert_eq!(
            parse_epic_log_timestamp_ms("[2026.12.05-20.19.51:676][  0]LogCloudSave: test"),
            Some(1_796_501_991_676)
        );
        assert_eq!(parse_epic_log_timestamp_ms("2026-99-99T99:99:99Z INFO x"), None);
        assert_eq!(parse_epic_log_timestamp_ms("[2026.13.40-25.00.00:000] x"), None);
        assert_eq!(parse_epic_log_timestamp_ms("not a timestamp line"), None);
    }

    #[test]
    fn classify_epic_cloud_log_tail_handles_v2_v1_and_filters_other_apps() {
        let base_ts = parse_epic_log_timestamp_ms("2026-12-29T20:00:00.000Z INFO").unwrap();

        let old_and_other = "\
2026-12-29T19:59:50.000Z INFO: ProductState transition new_state=CloudSyncing app_id=ns:it:Fortnite\n\
2026-12-29T20:00:02.000Z INFO: ProductState transition new_state=CloudSyncing app_id=ns:it:OtherGame\n";
        assert_eq!(
            classify_epic_cloud_log_tail(old_and_other, "Fortnite", base_ts),
            CloudSyncStatus::NoRecentActivity
        );

        // Short codename "Cat" must not match "category=" on OtherGame lines.
        let short_codename = "2026-12-29T20:00:02.000Z INFO: category=Library.ProductStateChanged new_state=CloudSyncing app_id=ns:it:OtherGame\n";
        assert_eq!(
            classify_epic_cloud_log_tail(short_codename, "Cat", base_ts),
            CloudSyncStatus::NoRecentActivity
        );

        // Running -> CanLaunch must NOT falsely report Complete.
        let running_exit = "2026-12-29T20:00:02.000Z INFO: ProductState transition old_state=Running new_state=CanLaunch app_id=ns:it:Fortnite\n";
        assert_eq!(
            classify_epic_cloud_log_tail(running_exit, "Fortnite", base_ts),
            CloudSyncStatus::NoRecentActivity
        );

        let v2_syncing = "2026-12-29T20:00:03.000Z INFO: ProductState transition old_state=Running new_state=CloudSyncing app_id=ns:it:Fortnite\n";
        assert_eq!(
            classify_epic_cloud_log_tail(v2_syncing, "Fortnite", base_ts),
            CloudSyncStatus::InProgress
        );

        // Running -> CanLaunch while syncing must stay InProgress.
        let v2_still_syncing = format!("{v2_syncing}{running_exit}");
        assert_eq!(
            classify_epic_cloud_log_tail(&v2_still_syncing, "Fortnite", base_ts),
            CloudSyncStatus::InProgress
        );

        let v2_done = format!(
            "{v2_syncing}2026-12-29T20:00:06.000Z INFO: ProductState transition old_state=CloudSyncing new_state=CanLaunch app_id=ns:it:Fortnite\n"
        );
        assert_eq!(
            classify_epic_cloud_log_tail(&v2_done, "Fortnite", base_ts),
            CloudSyncStatus::Complete
        );

        let v1_sync = "[2026.12.29-20.00.04:000][  1]LogCloudSave: FCloudSaveManager uploading save slot\n";
        assert_eq!(
            classify_epic_cloud_log_tail(v1_sync, "Fortnite", base_ts),
            CloudSyncStatus::InProgress
        );

        let v1_done = format!(
            "{v1_sync}[2026.12.29-20.00.09:000][  2]LogCloudSave: Cloud sync complete\n"
        );
        assert_eq!(
            classify_epic_cloud_log_tail(&v1_done, "Fortnite", base_ts),
            CloudSyncStatus::Complete
        );
    }
}
