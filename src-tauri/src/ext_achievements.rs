// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

//! Achievements / trophies for non-Steam PC games, GOG Galaxy, and Epic Games,
//! rendered in the same PS5 trophy UI and live trophy pop-ups as Steam and
//! emulator achievements. Nothing here injects into or modifies games.
//!
//! Supported sources:
//! 1. **GOG Galaxy** (offline): reads `C:\ProgramData\GOG.com\Galaxy\storage\galaxy-2.0.db`
//!    read-only via SQLite (`rusqlite`), watching the DB + `-wal` file while playing.
//! 2. **Epic Games** (via Legendary sign-in): reads `access_token` + `account_id`
//!    from our own `data/legendary/user.json` (never touching Epic Games Launcher's
//!    `auth\` folder) and queries Epic Online Services' public achievements endpoints.
//! 3. **Achievement Watcher / Steam Emulators** (offline): detects Steam AppID from
//!    game metadata or local emulator config files (`steam_appid.txt`, `steam_emu.ini`,
//!    `tenoke.ini`, `rune.ini`, `codex.ini`, `OnlineFix.ini`, etc.), reads local unlock
//!    files from standard Goldberg/GSE, CODEX, RUNE, TENOKE, EMPRESS, SKIDROW,
//!    SmartSteamEmu, OnlineFix, CreamAPI, and Reloaded/3DM folders, and resolves
//!    achievement definitions from local `steam_settings/achievements.json`, local Steam
//!    `UserGameStatsSchema_<appId>.bin`, or the user's own Steam Web API key (no
//!    hardcoded API keys). Global rarity percentages come from Steam's keyless endpoint.

use crate::emu_achievements::{register_icon, IconSource};
use crate::util::{dirname, now_ms, send, truthy};
use crate::{achievements, launcher, library};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, SystemTime},
};
use tauri::AppHandle;

const FRESH: i64 = 60 * 1000;
const LOCAL_POLL: u64 = 2000;
const EPIC_POLL: i64 = 30 * 1000;
const EOS_GQL: &str = "https://launcher.store.epicgames.com/graphql";
const EPIC_UA: &str = "EpicGamesLauncher/16.0.0";

struct Watch {
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct ExtAchievements {
    cache: Mutex<HashMap<String, Value>>,
    watches: Mutex<HashMap<String, Watch>>,
}

fn st(app: &AppHandle) -> &ExtAchievements {
    &launcher(app).inner().ext_achievements
}

pub fn supports_game(g: &Value) -> bool {
    if g["category"].as_str() == Some("media") {
        return false;
    }
    if g["launch"]["target"].as_str().is_some_and(|t| t.starts_with("steam://")) {
        return false;
    }
    let src = g["source"].as_str().unwrap_or("");
    !src.is_empty() && src != "steam" && src != "emulator"
}

fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn https_url(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 7 && t[..7].eq_ignore_ascii_case("http://") {
        format!("https://{}", &t[7..])
    } else {
        t.to_string()
    }
}

fn https_icon_url(s: &str) -> Option<String> {
    let u = https_url(s);
    u.starts_with("https://").then_some(u)
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Convert an ISO-8601 UTC/offset timestamp (e.g. `2024-05-01T12:34:56Z` or `+00:00`) to Unix ms.
fn parse_iso_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        if n <= 0 {
            return None;
        }
        return Some(if n > 100_000_000_000 { n } else { n * 1000 });
    }
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:Z|([+-])(\d{2}):?(\d{2}))?").unwrap()
    });
    let c = RE.captures(s)?;
    let y: i64 = c[1].parse().ok()?;
    let m: i64 = c[2].parse().ok()?;
    let d: i64 = c[3].parse().ok()?;
    let hh: i64 = c[4].parse().ok()?;
    let mm: i64 = c[5].parse().ok()?;
    let ss: i64 = c[6].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant's civil_from_days inverse (days since 1970-01-01).
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400);
    let m_adj = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * m_adj + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    if let (Some(sign), Some(oh), Some(om)) = (c.get(7), c.get(8), c.get(9)) {
        let off = oh.as_str().parse::<i64>().unwrap_or(0) * 3600 + om.as_str().parse::<i64>().unwrap_or(0) * 60;
        if sign.as_str() == "+" {
            secs -= off;
        } else {
            secs += off;
        }
    }
    (secs >= 0).then_some(secs * 1000)
}

fn humanize_ach_id(id: &str) -> String {
    let trimmed = id
        .trim_start_matches("ACH_")
        .trim_start_matches("ACHIEVEMENT_")
        .trim_start_matches("ach_")
        .trim_start_matches("achievement_");
    let words: Vec<String> = trimmed
        .split(['_', '-', '.'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        id.to_string()
    } else {
        words.join(" ")
    }
}

/* ------------------------------------------------------------------ */
/* 1. GOG Galaxy SQLite (galaxy-2.0.db)                                */
/* ------------------------------------------------------------------ */

fn gog_db_path() -> PathBuf {
    let prog_data = std::env::var("PROGRAMDATA").unwrap_or_else(|_| r"C:\ProgramData".into());
    PathBuf::from(prog_data).join("GOG.com").join("Galaxy").join("storage").join("galaxy-2.0.db")
}

fn gog_id_of(game: &Value) -> Option<String> {
    if let Some(id) = game["gogId"].as_str().filter(|s| !s.is_empty()) {
        return Some(id.to_string());
    }
    if let Some(n) = game["gogId"].as_i64() {
        return Some(n.to_string());
    }
    game["id"].as_str().and_then(|s| s.strip_prefix("gog-")).filter(|s| !s.is_empty()).map(str::to_string)
}

fn read_gog_from_db(db_path: &Path, game_id: &str, gog_id: &str) -> Option<Value> {
    if !db_path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(1500));

    // Discover columns defensively across GOG Galaxy 2.0 schema versions.
    let mut cols: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(Achievements)").ok()?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1)).ok()?;
        for col in rows.flatten() {
            cols.insert(col.to_lowercase());
        }
    }
    if cols.is_empty() {
        return None;
    }
    let pick_col = |candidates: &[&'static str]| -> Option<&'static str> {
        candidates.iter().copied().find(|c| cols.contains(&c.to_lowercase()))
    };

    let col_rel = pick_col(&["releaseKey"])?;
    let col_key = pick_col(&["achievementKey", "achievementId", "key", "id"])?;
    let col_name = pick_col(&["name", "title"])?;
    let col_desc = pick_col(&["description", "desc"]);
    let col_vis = pick_col(&["visible", "isVisible"]);
    let col_img_u = pick_col(&["imageUrlUnlocked", "imageUrl"]);
    let col_img_l = pick_col(&["imageUrlLocked"]);
    let col_date = pick_col(&["dateUnlocked", "unlockDate"]);
    let col_rarity = pick_col(&["rarity"]);

    let sql = format!(
        "SELECT {col_key}, {col_name}, {desc}, {vis}, {img_u}, {img_l}, {date}, {rar} \
         FROM Achievements WHERE {col_rel} = ?1 OR {col_rel} = ?2",
        desc = col_desc.unwrap_or("''"),
        vis = col_vis.unwrap_or("1"),
        img_u = col_img_u.unwrap_or("NULL"),
        img_l = col_img_l.unwrap_or("NULL"),
        date = col_date.unwrap_or("NULL"),
        rar = col_rarity.unwrap_or("NULL"),
    );

    let mut stmt = conn.prepare(&sql).ok()?;
    let rel_prefixed = format!("gog_{gog_id}");
    let rows = stmt
        .query_map([rel_prefixed.as_str(), gog_id], |r| {
            let key: String = r.get::<_, rusqlite::types::Value>(0).map(sql_to_string).unwrap_or_default();
            let name: String = r.get::<_, Option<String>>(1).unwrap_or(None).unwrap_or_default();
            let desc: String = r.get::<_, Option<String>>(2).unwrap_or(None).unwrap_or_default();
            let vis: i64 = r.get::<_, rusqlite::types::Value>(3).map(sql_to_i64).unwrap_or(1);
            let img_u: Option<String> = r.get::<_, Option<String>>(4).unwrap_or(None).filter(|s| !s.is_empty()).map(|s| https_url(&s));
            let img_l: Option<String> = r.get::<_, Option<String>>(5).unwrap_or(None).filter(|s| !s.is_empty()).map(|s| https_url(&s));
            let date: Option<String> = r.get::<_, rusqlite::types::Value>(6).ok().map(sql_to_string).filter(|s| !s.is_empty());
            let rar: Option<f64> = r.get::<_, rusqlite::types::Value>(7).ok().and_then(sql_to_f64);
            Ok((key, name, desc, vis, img_u, img_l, date, rar))
        })
        .ok()?;

    let mut seen = HashSet::new();
    let mut list = Vec::new();
    for row in rows.flatten() {
        let (key, name, desc, vis, img_u, img_l, date, rar) = row;
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        let time_ms = date.as_deref().and_then(parse_iso_ms).unwrap_or(0);
        let achieved = date.as_deref().is_some_and(|d| !d.trim().is_empty() && d.trim() != "0");
        let rarity = rar.filter(|v| v.is_finite() && *v >= 0.0 && *v <= 100.0);
        list.push(json!({
            "id": key,
            "name": if name.is_empty() { humanize_ach_id(&key) } else { name },
            "desc": desc,
            "hidden": vis == 0,
            "icon": img_u,
            "iconGray": img_l.or(img_u),
            "achieved": achieved,
            "time": if achieved { time_ms } else { 0 },
            "rarity": rarity,
        }));
    }
    if list.is_empty() {
        return None;
    }
    let total = list.len();
    let unlocked = list.iter().filter(|a| truthy(&a["achieved"])).count();
    Some(json!({
        "appId": format!("game:{game_id}"),
        "total": total,
        "unlocked": unlocked,
        "percent": unlocked * 100 / total,
        "known": true,
        "source": "gog",
        "list": list,
        "updated": now_ms(),
        "error": Value::Null,
    }))
}

fn sql_to_string(v: rusqlite::types::Value) -> String {
    match v {
        rusqlite::types::Value::Text(s) => s,
        rusqlite::types::Value::Integer(i) => i.to_string(),
        rusqlite::types::Value::Real(f) => f.to_string(),
        _ => String::new(),
    }
}

fn sql_to_i64(v: rusqlite::types::Value) -> i64 {
    match v {
        rusqlite::types::Value::Integer(i) => i,
        rusqlite::types::Value::Real(f) => f as i64,
        rusqlite::types::Value::Text(s) => s.parse().unwrap_or(1),
        _ => 1,
    }
}

fn sql_to_f64(v: rusqlite::types::Value) -> Option<f64> {
    match v {
        rusqlite::types::Value::Real(f) => Some(f),
        rusqlite::types::Value::Integer(i) => Some(i as f64),
        rusqlite::types::Value::Text(s) => s.parse().ok(),
        _ => None,
    }
}

/* ------------------------------------------------------------------ */
/* 2. Epic Games Achievements (EOS API via our Legendary sign-in)      */
/* ------------------------------------------------------------------ */

struct EpicCreds {
    access_token: String,
    account_id: String,
    expired: bool,
}

fn epic_locale(lang: &str) -> &'static str {
    match lang {
        "pt" | "pt-BR" | "brazilian" => "pt-BR",
        "es" | "es-ES" | "spanish" => "es-ES",
        "fr" | "fr-FR" | "french" => "fr-FR",
        "de" | "de-DE" | "german" => "de-DE",
        "ru" | "ru-RU" | "russian" => "ru-RU",
        "vi" | "vi-VN" | "vietnamese" => "vi-VN",
        "zh" | "zh-CN" | "schinese" => "zh-CN",
        _ => "en-US",
    }
}

fn read_legendary_creds(data_dir: &Path) -> Option<EpicCreds> {
    // Only ever read our own Legendary config (never Epic Games Launcher's auth\ folder).
    let file = data_dir.join("legendary").join("user.json");
    let text = fs::read_to_string(file).ok()?;
    let j: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let token = j["access_token"].as_str().filter(|s| !s.is_empty())?.to_string();
    let account_id = j["account_id"].as_str().filter(|s| !s.is_empty())?.to_string();
    let expired = j["expires_at"]
        .as_str()
        .and_then(parse_iso_ms)
        .is_some_and(|exp| exp < now_ms() + 60_000);
    Some(EpicCreds { access_token: token, account_id, expired })
}

fn parse_epic_defs(v: &Value) -> Vec<Value> {
    v["data"]["Achievement"]["productAchievementsRecordBySandbox"]["achievements"]
        .as_array()
        .or_else(|| v["achievements"].as_array())
        .cloned()
        .unwrap_or_default()
}

fn parse_epic_progress(v: &Value) -> Option<HashMap<String, (bool, i64)>> {
    let records = &v["data"]["PlayerAchievement"]["playerAchievementGameRecordsBySandbox"]["records"];
    let has_errors = v
        .get("errors")
        .and_then(Value::as_array)
        .is_some_and(|e| !e.is_empty());
    let records_arr = records.as_array()?;
    if has_errors && records_arr.is_empty() {
        return None;
    }
    let mut unlocked_map: HashMap<String, (bool, i64)> = HashMap::new();
    if let Some(first) = records_arr.first() {
        for item in first["playerAchievements"].as_array().into_iter().flatten() {
            let p = if item.get("playerAchievement").is_some_and(Value::is_object) {
                &item["playerAchievement"]
            } else {
                item
            };
            let name = p["achievementName"]
                .as_str()
                .or_else(|| p["name"].as_str())
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let progress = p["progress"].as_f64().unwrap_or(0.0);
            let unlock_date = p["unlockDate"].as_str().unwrap_or("");
            let unlocked = p["unlocked"].as_bool().unwrap_or(false)
                || progress >= 1.0
                || !unlock_date.is_empty();
            let time_ms = parse_iso_ms(unlock_date).unwrap_or(0);
            unlocked_map.insert(name.to_string(), (unlocked, time_ms));
        }
    }
    Some(unlocked_map)
}

fn epic_grade_of(a: &Value, rarity: Option<f64>) -> Option<&'static str> {
    if a["isPlatinum"].as_bool().unwrap_or(false) {
        return Some("platinum");
    }
    let tier = a["tier"]["name"]
        .as_str()
        .or_else(|| a["tier"].as_str())
        .unwrap_or("");
    match tier.trim().to_ascii_lowercase().as_str() {
        "platinum" => return Some("platinum"),
        "gold" => return Some("gold"),
        "silver" => return Some("silver"),
        "bronze" => return Some("bronze"),
        _ => {}
    }
    let xp = a["XP"].as_u64().or_else(|| a["xp"].as_u64()).unwrap_or(0);
    if rarity.is_none() && xp > 0 {
        Some(if xp >= 100 {
            "gold"
        } else if xp >= 50 {
            "silver"
        } else {
            "bronze"
        })
    } else {
        None
    }
}

fn epic_sandbox_id(data_dir: &Path, game: &Value) -> Option<String> {
    if let Some(ns) = game["epicNamespace"].as_str().filter(|s| !s.is_empty()) {
        return Some(ns.to_string());
    }
    static URI_NS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)com\.epicgames\.launcher://apps/([^%/:?]+)%3A").unwrap());
    for cand in [game["launch"]["target"].as_str(), game["epicInstall"].as_str()].into_iter().flatten() {
        if let Some(c) = URI_NS.captures(cand) {
            return Some(c[1].to_string());
        }
    }
    let app_name = game["epicAppName"]
        .as_str()
        .or_else(|| game["legendaryApp"].as_str())
        .or_else(|| game["id"].as_str().and_then(|s| s.strip_prefix("epic-")))
        .filter(|s| safe_id(s))?;
    if let Ok(text) = fs::read_to_string(data_dir.join("legendary").join("metadata").join(format!("{app_name}.json"))) {
        if let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
            if let Some(ns) = v["metadata"]["namespace"].as_str().filter(|s| !s.is_empty()) {
                return Some(ns.to_string());
            }
        }
    }
    if let Ok(text) = fs::read_to_string(data_dir.join("legendary-library.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
            for g in v["games"].as_array().into_iter().flatten() {
                if g["app"].as_str() == Some(app_name) {
                    if let Some(ns) = g["namespace"].as_str().filter(|s| !s.is_empty()) {
                        return Some(ns.to_string());
                    }
                }
            }
        }
    }
    None
}

const EPIC_DEFS_QUERY: &str = r#"query Achievement($sandboxId: String!, $locale: String!) {
  Achievement {
    productAchievementsRecordBySandbox(sandboxId: $sandboxId, locale: $locale) {
      totalAchievements
      achievements {
        achievement {
          name
          hidden
          isBase
          rarity { percent }
          unlockedDisplayName
          lockedDisplayName
          unlockedDescription
          lockedDescription
          XP
          unlockedIconLink
          lockedIconLink
          tier { name }
        }
      }
    }
  }
}"#;

const EPIC_PROG_QUERY: &str = r#"query PlayerAchievement($epicAccountId: String!, $sandboxId: String!) {
  PlayerAchievement {
    playerAchievementGameRecordsBySandbox(epicAccountId: $epicAccountId, sandboxId: $sandboxId) {
      records {
        totalXP
        totalUnlocked
        playerAchievements {
          playerAchievement {
            unlocked
            progress
            unlockDate
            achievementName
          }
        }
      }
    }
  }
}"#;

async fn fetch_epic_defs(sandbox: &str, locale: &str) -> Vec<Value> {
    let client = crate::metadata::client();
    let body = json!({
        "query": EPIC_DEFS_QUERY,
        "variables": { "sandboxId": sandbox, "locale": locale },
    });
    let Ok(res) = client
        .post(EOS_GQL)
        .header("User-Agent", EPIC_UA)
        .header("Accept", "application/json")
        .json(&body)
        .timeout(Duration::from_secs(12))
        .send()
        .await
    else {
        return Vec::new();
    };
    if !res.status().is_success() {
        return Vec::new();
    }
    res.json::<Value>().await.ok().map(|v| parse_epic_defs(&v)).unwrap_or_default()
}

async fn fetch_epic_progress(account_id: &str, sandbox: &str, token: &str) -> Result<Option<HashMap<String, (bool, i64)>>, bool> {
    let client = crate::metadata::client();
    let body = json!({
        "query": EPIC_PROG_QUERY,
        "variables": { "epicAccountId": account_id, "sandboxId": sandbox },
    });
    let Ok(res) = client
        .post(EOS_GQL)
        .header("User-Agent", EPIC_UA)
        .header("Accept", "application/json")
        .bearer_auth(token)
        .json(&body)
        .timeout(Duration::from_secs(12))
        .send()
        .await
    else {
        return Ok(None);
    };
    let code = res.status().as_u16();
    if code == 401 || code == 403 {
        return Err(true);
    }
    if !res.status().is_success() {
        return Ok(None);
    }
    let Ok(pj) = res.json::<Value>().await else {
        return Ok(None);
    };
    match parse_epic_progress(&pj) {
        Some(map) => Ok(Some(map)),
        None => {
            let auth_err = pj["errors"].as_array().is_some_and(|errs| {
                errs.iter().any(|e| {
                    let msg = e["message"].as_str().unwrap_or("").to_ascii_lowercase();
                    msg.contains("unauthoriz") || msg.contains("token") || msg.contains("auth")
                })
            });
            if auth_err { Err(true) } else { Ok(None) }
        }
    }
}

async fn read_epic_eos(app: &AppHandle, game: &Value, lang: &str) -> Option<Value> {
    let data_dir = launcher(app).dirs.data.clone();
    let game_clone = game.clone();
    let sandbox = tauri::async_runtime::spawn_blocking(move || epic_sandbox_id(&data_dir, &game_clone))
        .await
        .ok()??;
    if !safe_id(&sandbox) {
        return None;
    }

    // 1. Fetch public achievement definitions (no auth required), falling back to en-US if locale is empty.
    let locale = epic_locale(lang);
    let mut defs = fetch_epic_defs(&sandbox, locale).await;
    if defs.is_empty() && locale != "en-US" {
        defs = fetch_epic_defs(&sandbox, "en-US").await;
    }
    if defs.is_empty() {
        return None;
    }

    // 2. Fetch player unlock progress using our own Legendary user.json (refreshing once if expired/401).
    let mut unlocked_map: HashMap<String, (bool, i64)> = HashMap::new();
    let mut known = false;
    let mut refreshed = false;

    let d1 = launcher(app).dirs.data.clone();
    let mut creds = tauri::async_runtime::spawn_blocking(move || read_legendary_creds(&d1)).await.ok().flatten();
    if creds.as_ref().is_some_and(|c| c.expired) {
        refreshed = true;
        if crate::legendary::refresh_auth(app).await {
            let d2 = launcher(app).dirs.data.clone();
            creds = tauri::async_runtime::spawn_blocking(move || read_legendary_creds(&d2)).await.ok().flatten();
        }
    }
    if let Some(c) = creds.filter(|c| safe_id(&c.account_id)) {
        match fetch_epic_progress(&c.account_id, &sandbox, &c.access_token).await {
            Ok(Some(map)) => {
                unlocked_map = map;
                known = true;
            }
            Err(true) if !refreshed && crate::legendary::refresh_auth(app).await => {
                let d3 = launcher(app).dirs.data.clone();
                if let Some(c2) = tauri::async_runtime::spawn_blocking(move || read_legendary_creds(&d3))
                    .await
                    .ok()
                    .flatten()
                    .filter(|c2| safe_id(&c2.account_id))
                {
                    if let Ok(Some(map)) = fetch_epic_progress(&c2.account_id, &sandbox, &c2.access_token).await {
                        unlocked_map = map;
                        known = true;
                    }
                }
            }
            _ => {}
        }
    }

    let mut list = Vec::new();
    for entry in defs {
        let a = if entry.get("achievement").is_some_and(Value::is_object) {
            &entry["achievement"]
        } else {
            &entry
        };
        let id = a["name"].as_str().unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let (achieved, time_ms) = unlocked_map.get(id).copied().unwrap_or((false, 0));
        let title = if achieved {
            a["unlockedDisplayName"].as_str().or_else(|| a["lockedDisplayName"].as_str())
        } else {
            a["lockedDisplayName"].as_str().or_else(|| a["unlockedDisplayName"].as_str())
        }
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
        let desc = if achieved {
            a["unlockedDescription"].as_str().or_else(|| a["lockedDescription"].as_str())
        } else {
            a["lockedDescription"].as_str().or_else(|| a["unlockedDescription"].as_str())
        }
        .unwrap_or("");
        let icon = a["unlockedIconLink"].as_str().and_then(https_icon_url);
        let icon_gray = a["lockedIconLink"].as_str().and_then(https_icon_url).or_else(|| icon.clone());
        let hidden = a["hidden"].as_bool().unwrap_or(false);
        let rarity = a["rarity"]["percent"].as_f64().filter(|v| v.is_finite());
        let grade = epic_grade_of(a, rarity);
        let mut obj = json!({
            "id": id,
            "name": title,
            "desc": desc,
            "hidden": hidden,
            "icon": icon,
            "iconGray": icon_gray,
            "achieved": achieved,
            "time": if achieved { time_ms } else { 0 },
            "rarity": rarity,
        });
        if let Some(g) = grade {
            obj["grade"] = json!(g);
        }
        list.push(obj);
    }

    if list.is_empty() {
        return None;
    }
    let total = list.len();
    let unlocked = list.iter().filter(|a| truthy(&a["achieved"])).count();
    Some(json!({
        "appId": format!("game:{}", game["id"].as_str().unwrap_or("")),
        "total": total,
        "unlocked": unlocked,
        "percent": unlocked * 100 / total,
        "known": known,
        "source": "epic",
        "list": list,
        "updated": now_ms(),
        "error": Value::Null,
    }))
}

/* ------------------------------------------------------------------ */
/* 3. Achievement Watcher / Local Steam Emulators                      */
/* ------------------------------------------------------------------ */

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AwUnlock {
    achieved: bool,
    time_ms: i64,
}

#[derive(Clone, Debug)]
struct AwSchemaItem {
    id: String,
    name: String,
    desc: String,
    hidden: bool,
    icon: Option<String>,
    icon_gray: Option<String>,
}

fn game_dirs(game: &Value) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push = |p: &str| {
        if p.is_empty() {
            return;
        }
        let pb = PathBuf::from(p);
        if pb.is_dir() && !dirs.contains(&pb) {
            dirs.push(pb);
        }
    };
    if let Some(d) = game["installDir"].as_str() {
        push(d);
    }
    if let Some(e) = game["exe"].as_str().filter(|s| !s.is_empty()) {
        let d = dirname(e);
        push(&d);
        let p = Path::new(&d);
        if let Some(parent) = p.parent().and_then(|x| x.to_str()) {
            push(parent);
        }
    }
    if game["launch"]["type"].as_str() == Some("exe") {
        if let Some(t) = game["launch"]["target"].as_str().filter(|s| !s.is_empty()) {
            push(&dirname(t));
        }
    }
    dirs
}

/// Detect Steam AppID from `steam_appid.txt` or emulator `.ini` files inside the game folder (up to depth 2).
fn detect_steam_appid_in_dir(dir: &Path, depth: u32) -> Option<String> {
    const INI_FILES: &[&str] = &[
        "steam_emu.ini",
        "tenoke.ini",
        "rune.ini",
        "codex.ini",
        "OnlineFix.ini",
        "skidrow.ini",
        "SmartSteamEmu.ini",
        "cream_api.ini",
        "flt.ini",
        "3dmgame.ini",
        "ali213.ini",
    ];
    for rel in ["steam_appid.txt", r"steam_settings\steam_appid.txt"] {
        let p = dir.join(rel);
        if let Ok(text) = fs::read_to_string(&p) {
            let digits: String = text.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && digits != "0" {
                return Some(digits);
            }
        }
    }
    static APPID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^\s*(?:AppId|AppID|id)\s*=\s*(\d+)\b").unwrap());
    for name in INI_FILES {
        let p = dir.join(name);
        if let Ok(text) = fs::read_to_string(&p) {
            if let Some(c) = APPID_RE.captures(&text) {
                let id = &c[1];
                if !id.is_empty() && id != "0" {
                    return Some(id.to_string());
                }
            }
        }
    }
    if depth < 2 {
        if let Ok(rd) = fs::read_dir(dir) {
            let mut sub_count = 0usize;
            for entry in rd.flatten() {
                if sub_count >= 24 {
                    break;
                }
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s.starts_with('.') || s.eq_ignore_ascii_case("redist") || s.eq_ignore_ascii_case("_commonredist") {
                    continue;
                }
                sub_count += 1;
                if let Some(id) = detect_steam_appid_in_dir(&entry.path(), depth + 1) {
                    return Some(id);
                }
            }
        }
    }
    None
}

fn resolve_aw_appid(game: &Value, dirs: &[PathBuf]) -> Option<String> {
    for d in dirs {
        if let Some(id) = detect_steam_appid_in_dir(d, 0) {
            return Some(id);
        }
    }
    let sid = crate::util::js_str(&game["steamAppId"]);
    if !sid.is_empty() && sid.chars().all(|c| c.is_ascii_digit()) {
        return Some(sid);
    }
    None
}

/// Find a local Goldberg `steam_settings/achievements.json` schema inside any game dir (up to depth 2).
fn find_steam_settings_dir(dir: &Path, depth: u32) -> Option<PathBuf> {
    let ss = dir.join("steam_settings");
    if ss.join("achievements.json").is_file() {
        return Some(ss);
    }
    if depth < 2 {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten().take(24) {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    if let Some(found) = find_steam_settings_dir(&entry.path(), depth + 1) {
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

fn pick_lang_str(v: &Value, lang: &str) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(m) => {
            for k in [lang, "english"] {
                if let Some(s) = m.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return s.to_string();
                }
            }
            m.values().find_map(Value::as_str).unwrap_or_default().to_string()
        }
        _ => String::new(),
    }
}

fn safe_local_icon_path(ss_dir: &Path, raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let rel = Path::new(raw);
    if rel.components().any(|c| !matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return None;
    }
    let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico") {
        return None;
    }
    let canon_ss = fs::canonicalize(ss_dir).ok()?;
    for p in [ss_dir.join(rel), ss_dir.join("images").join(rel), ss_dir.join("img").join(rel)] {
        if !p.is_file() {
            continue;
        }
        if let Ok(canon_p) = fs::canonicalize(&p) {
            if canon_p.starts_with(&canon_ss) {
                return Some(canon_p);
            }
        }
    }
    None
}

fn resolve_local_icon(app: Option<&AppHandle>, ss_dir: &Path, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if (raw.len() >= 8 && raw[..8].eq_ignore_ascii_case("https://"))
        || (raw.len() >= 7 && raw[..7].eq_ignore_ascii_case("http://"))
    {
        return Some(https_url(raw));
    }
    let app = app?;
    let p = safe_local_icon_path(ss_dir, raw)?;
    let key = format!("aw|{}", p.to_string_lossy().to_lowercase());
    Some(register_icon(app, &key, IconSource::File(p)))
}

fn parse_goldberg_schema(app: Option<&AppHandle>, ss_dir: &Path, text: &str, steam_lang: &str) -> Vec<AwSchemaItem> {
    let Ok(val) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else { return Vec::new() };
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item["name"].as_str().filter(|s| !s.is_empty()) else { continue };
        let name = pick_lang_str(&item["displayName"], steam_lang);
        let desc = pick_lang_str(&item["description"], steam_lang);
        let hidden = match &item["hidden"] {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
            _ => false,
        };
        let icon = item["icon"].as_str().and_then(|s| resolve_local_icon(app, ss_dir, s));
        let icon_gray = item["icongray"]
            .as_str()
            .or_else(|| item["icon_gray"].as_str())
            .and_then(|s| resolve_local_icon(app, ss_dir, s))
            .or_else(|| icon.clone());
        out.push(AwSchemaItem {
            id: id.to_string(),
            name: if name.is_empty() { humanize_ach_id(id) } else { name },
            desc,
            hidden,
            icon,
            icon_gray,
        });
    }
    out
}

/// Standard Achievement Watcher save file locations for a Steam AppID + game directory.
fn aw_candidate_files(app_id: &str, dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let appdata = std::env::var("APPDATA").ok().map(PathBuf::from);
    let localappdata = std::env::var("LOCALAPPDATA").ok().map(PathBuf::from);
    let public = std::env::var("PUBLIC").ok().map(PathBuf::from).or_else(|| Some(PathBuf::from(r"C:\Users\Public")));
    let programdata = std::env::var("PROGRAMDATA").ok().map(PathBuf::from).or_else(|| Some(PathBuf::from(r"C:\ProgramData")));

    if let Some(ad) = &appdata {
        out.push(ad.join("Goldberg SteamEmu Saves").join(app_id).join("achievements.json"));
        out.push(ad.join("GSE Saves").join(app_id).join("achievements.json"));
        out.push(ad.join("EMPRESS").join(app_id).join("remote").join(app_id).join("achievements.json"));
        out.push(ad.join("EMPRESS").join(app_id).join("remote").join(app_id).join("achievements.ini"));
        out.push(ad.join("Steam").join("CODEX").join(app_id).join("achievements.ini"));
        out.push(ad.join("SmartSteamEmu").join(app_id).join("stats.bin"));
    }
    if let Some(pub_dir) = &public {
        let docs = pub_dir.join("Documents");
        out.push(docs.join("Steam").join("CODEX").join(app_id).join("achievements.ini"));
        out.push(docs.join("Steam").join("RUNE").join(app_id).join("achievements.ini"));
        out.push(docs.join("OnlineFix").join(app_id).join("Stats").join("Achievements.ini"));
        out.push(docs.join("OnlineFix").join(app_id).join("achievements.ini"));
    }
    if let Some(lad) = &localappdata {
        out.push(lad.join("SKIDROW").join(app_id).join("SteamEmu").join("UserStats").join("achiev.ini"));
    }
    if let Some(pd) = &programdata {
        let steam_pd = pd.join("Steam");
        if let Ok(rd) = fs::read_dir(&steam_pd) {
            for e in rd.flatten().take(16) {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    out.push(e.path().join(app_id).join("stats").join("achievements.ini"));
                }
            }
        }
    }
    for d in dirs {
        out.push(d.join("SteamData").join("user_stats.ini"));
        out.push(d.join("Profile").join("VALVE").join("Stats").join("achievements.ini"));
        if let Ok(rd) = fs::read_dir(d.join("Profile")) {
            for e in rd.flatten().take(8) {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    out.push(e.path().join("Stats").join("achievements.ini"));
                }
            }
        }
    }
    out
}

fn parse_ts_ms(raw: &str) -> i64 {
    let t = raw.trim();
    if t.is_empty() {
        return 0;
    }
    let val = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).unwrap_or(0)
    } else {
        t.parse::<i64>().unwrap_or(0)
    };
    if val <= 0 {
        0
    } else if val > 100_000_000_000 {
        val
    } else {
        val * 1000
    }
}

fn parse_bool_or_state(raw: &str) -> bool {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("yes") {
        return true;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).unwrap_or(0) != 0;
    }
    if let Ok(n) = t.parse::<i64>() {
        return n != 0;
    }
    // 8-char little-endian hex blob like CODEX/OnlineFix `State=01000000`
    if t.len() == 8 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        return u32::from_str_radix(t, 16).unwrap_or(0) != 0;
    }
    false
}

/// Parse Goldberg / GSE / EMPRESS `achievements.json` (object map or array).
fn parse_aw_json(text: &str) -> HashMap<String, AwUnlock> {
    let mut out = HashMap::new();
    let Ok(val) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return out;
    };
    let read_entry = |v: &Value| -> AwUnlock {
        let achieved = v["earned"].as_bool()
            .or_else(|| v["achieved"].as_bool())
            .or_else(|| v["unlocked"].as_bool())
            .or_else(|| v["earned"].as_i64().map(|n| n != 0))
            .or_else(|| v["achieved"].as_i64().map(|n| n != 0))
            .unwrap_or(false);
        let raw_time = v["earned_time"].as_i64()
            .or_else(|| v["unlock_time"].as_i64())
            .or_else(|| v["unlocktime"].as_i64())
            .or_else(|| v["time"].as_i64())
            .unwrap_or(0);
        let time_ms = if !achieved || raw_time <= 0 {
            0
        } else if raw_time > 100_000_000_000 {
            raw_time
        } else {
            raw_time * 1000
        };
        AwUnlock { achieved, time_ms }
    };
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                if v.is_object() {
                    out.insert(k, read_entry(&v));
                } else if let Some(b) = v.as_bool() {
                    out.insert(k, AwUnlock { achieved: b, time_ms: 0 });
                }
            }
        }
        Value::Array(arr) => {
            for v in arr {
                let Some(id) = v["name"].as_str().or_else(|| v["id"].as_str()) else { continue };
                if v.get("earned").is_some() || v.get("achieved").is_some() || v.get("unlocked").is_some() {
                    out.insert(id.to_string(), read_entry(&v));
                }
            }
        }
        _ => {}
    }
    out
}

/// Parse CODEX / RUNE / OnlineFix / TENOKE / SKIDROW / EMPRESS / Reloaded `.ini` achievement files.
fn parse_aw_ini(text: &str) -> HashMap<String, AwUnlock> {
    let mut out: HashMap<String, AwUnlock> = HashMap::new();
    let mut section = String::new();
    let mut sec_achieved = false;
    let mut sec_time = 0i64;
    let mut cur_prog: Option<i64> = None;
    let mut max_prog: Option<i64> = None;
    let mut sec_seen_ach_key = false;

    let flush = |out: &mut HashMap<String, AwUnlock>, section: &str, ach: bool, time: i64, cur: Option<i64>, max: Option<i64>, seen: bool| {
        if section.is_empty()
            || section.eq_ignore_ascii_case("SteamAchievements")
            || section.eq_ignore_ascii_case("Stats")
            || section.eq_ignore_ascii_case("Settings")
            || section.eq_ignore_ascii_case("ACHIEVEMENTS")
        {
            return;
        }
        let by_prog = matches!((cur, max), (Some(c), Some(m)) if m > 0 && c >= m);
        if seen || by_prog {
            let achieved = ach || by_prog;
            out.insert(section.to_string(), AwUnlock { achieved, time_ms: if achieved { time } else { 0 } });
        }
    };

    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush(&mut out, &section, sec_achieved, sec_time, cur_prog, max_prog, sec_seen_ach_key);
            section = line[1..line.len() - 1].trim().to_string();
            sec_achieved = false;
            sec_time = 0;
            cur_prog = None;
            max_prog = None;
            sec_seen_ach_key = false;
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        let v = v.trim().trim_matches('"');

        if section.eq_ignore_ascii_case("SteamAchievements") || section.eq_ignore_ascii_case("ACHIEVEMENTS") {
            if k.eq_ignore_ascii_case("Count") {
                continue;
            }
            if k.chars().all(|c| c.is_ascii_digit()) {
                // CODEX/SKIDROW index list `00000=ACH_ID`
                if !v.is_empty() {
                    out.entry(v.to_string()).or_insert(AwUnlock { achieved: true, time_ms: 0 });
                }
            } else {
                // TENOKE / flat format: `ACH_ID = true` or `ACH_ID = {unlocked = true, time = 1700000000}`
                if v.starts_with('{') {
                    let achieved = v.contains("unlocked = true") || v.contains("unlocked=true") || v.contains("achieved = true");
                    static T_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"time\s*=\s*(\d+)").unwrap());
                    let time_ms = T_RE.captures(v).map(|c| parse_ts_ms(&c[1])).unwrap_or(0);
                    out.insert(k.to_string(), AwUnlock { achieved, time_ms: if achieved { time_ms } else { 0 } });
                } else {
                    let achieved = parse_bool_or_state(v);
                    out.insert(k.to_string(), AwUnlock { achieved, time_ms: 0 });
                }
            }
            continue;
        }

        if section.is_empty() {
            continue;
        }
        if k.eq_ignore_ascii_case("Achieved") || k.eq_ignore_ascii_case("Unlocked") || k.eq_ignore_ascii_case("Earned") || k.eq_ignore_ascii_case("State") {
            sec_seen_ach_key = true;
            if parse_bool_or_state(v) {
                sec_achieved = true;
            }
        } else if k.eq_ignore_ascii_case("UnlockTime") || k.eq_ignore_ascii_case("Time") || k.eq_ignore_ascii_case("Date") {
            let ts = parse_ts_ms(v);
            if ts > 0 {
                sec_time = sec_time.max(ts);
            }
        } else if k.eq_ignore_ascii_case("CurProgress") {
            cur_prog = v.parse().ok();
        } else if k.eq_ignore_ascii_case("MaxProgress") {
            max_prog = v.parse().ok();
        }
    }
    flush(&mut out, &section, sec_achieved, sec_time, cur_prog, max_prog, sec_seen_ach_key);
    out
}

/// Parse SmartSteamEmu `stats.bin` (4-byte count header + 24-byte records: crc32, achieved, unlock_time, ...).
fn parse_sse_stats_bin(bytes: &[u8]) -> HashMap<u32, AwUnlock> {
    let mut out = HashMap::new();
    if bytes.len() < 24 {
        return out;
    }
    let start = if bytes.len() >= 28 && (bytes.len() - 4) % 24 == 0 { 4 } else { 0 };
    for chunk in bytes[start..].chunks_exact(24) {
        let crc = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let achieved = u32::from_le_bytes(chunk[4..8].try_into().unwrap()) != 0;
        let ts = u32::from_le_bytes(chunk[8..12].try_into().unwrap()) as i64;
        if crc != 0 {
            out.insert(crc, AwUnlock { achieved, time_ms: if achieved && ts > 0 { ts * 1000 } else { 0 } });
        }
    }
    out
}

struct AwLocalScan {
    app_id: Option<String>,
    unlocks: HashMap<String, AwUnlock>,
    sse_crcs: HashMap<u32, AwUnlock>,
    local_schema: Vec<AwSchemaItem>,
    watch_files: Vec<PathBuf>,
}

fn scan_aw_local(app: Option<&AppHandle>, game: &Value, steam_lang: &str) -> AwLocalScan {
    let dirs = game_dirs(game);
    let app_id = resolve_aw_appid(game, &dirs);
    let mut local_schema = Vec::new();
    for d in &dirs {
        if let Some(ss) = find_steam_settings_dir(d, 0) {
            if let Ok(text) = fs::read_to_string(ss.join("achievements.json")) {
                local_schema = parse_goldberg_schema(app, &ss, &text, steam_lang);
                if !local_schema.is_empty() {
                    break;
                }
            }
        }
    }

    let mut unlocks: HashMap<String, AwUnlock> = HashMap::new();
    let mut sse_crcs: HashMap<u32, AwUnlock> = HashMap::new();
    let mut watch_files = Vec::new();

    if let Some(aid) = &app_id {
        for path in aw_candidate_files(aid, &dirs) {
            if !path.is_file() {
                continue;
            }
            watch_files.push(path.clone());
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
            match ext.as_str() {
                "json" => {
                    if let Ok(text) = fs::read_to_string(&path) {
                        for (k, u) in parse_aw_json(&text) {
                            let e = unlocks.entry(k).or_default();
                            if u.achieved {
                                e.achieved = true;
                                e.time_ms = e.time_ms.max(u.time_ms);
                            }
                        }
                    }
                }
                "ini" => {
                    if let Ok(text) = fs::read_to_string(&path) {
                        for (k, u) in parse_aw_ini(&text) {
                            let e = unlocks.entry(k).or_default();
                            if u.achieved {
                                e.achieved = true;
                                e.time_ms = e.time_ms.max(u.time_ms);
                            }
                        }
                    }
                }
                "bin" => {
                    if let Ok(bytes) = fs::read(&path) {
                        for (crc, u) in parse_sse_stats_bin(&bytes) {
                            let e = sse_crcs.entry(crc).or_default();
                            if u.achieved {
                                e.achieved = true;
                                e.time_ms = e.time_ms.max(u.time_ms);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    AwLocalScan { app_id, unlocks, sse_crcs, local_schema, watch_files }
}

async fn read_aw(app: &AppHandle, game: &Value, lang_code: &str, want_rarity: bool) -> (Option<Value>, Vec<PathBuf>) {
    let steam_lang = achievements::steam_lang(lang_code).to_string();
    let app_c = app.clone();
    let g_c = game.clone();
    let sl_c = steam_lang.clone();
    let scan = match tauri::async_runtime::spawn_blocking(move || scan_aw_local(Some(&app_c), &g_c, &sl_c)).await {
        Ok(s) => s,
        Err(_) => return (None, Vec::new()),
    };

    // Only treat as an Achievement Watcher game if we actually found local emulator save files OR a local steam_settings schema.
    let has_local_evidence = !scan.watch_files.is_empty() || !scan.local_schema.is_empty();
    if !has_local_evidence {
        return (None, Vec::new());
    }

    let mut list: Vec<Value> = if !scan.local_schema.is_empty() {
        scan.local_schema
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "desc": a.desc,
                    "hidden": a.hidden,
                    "icon": a.icon,
                    "iconGray": a.icon_gray,
                    "achieved": false,
                    "time": 0,
                })
            })
            .collect()
    } else if let Some(aid) = &scan.app_id {
        if let Some(s) = achievements::local_schema(app, aid, &steam_lang).await {
            s
        } else {
            achievements::steam_web_schema(app, aid, &steam_lang).await.unwrap_or_default()
        }
    } else {
        Vec::new()
    };

    // Apply unlocks to schema items (matching exact ID, case-insensitive ID, or SmartSteamEmu CRC32).
    let mut matched_ids = HashSet::new();
    let lower_unlocks: HashMap<String, AwUnlock> = scan.unlocks.iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect();
    for item in &mut list {
        let Some(id) = item["id"].as_str() else { continue };
        let mut found = scan.unlocks.get(id).cloned().or_else(|| lower_unlocks.get(&id.to_lowercase()).cloned());
        if found.is_none() && !scan.sse_crcs.is_empty() {
            let crc = crc32_ieee(id.as_bytes());
            found = scan.sse_crcs.get(&crc).cloned();
        }
        if let Some(u) = found {
            matched_ids.insert(id.to_lowercase());
            if u.achieved {
                item["achieved"] = json!(true);
                item["time"] = json!(u.time_ms);
            }
        }
    }

    // Fallback when no schema exists on disk and no Steam API key is configured:
    // synthesize clean entries from the emulator save file keys themselves.
    if list.is_empty() && !scan.unlocks.is_empty() {
        let mut keys: Vec<String> = scan.unlocks.keys().cloned().collect();
        keys.sort();
        for id in keys {
            let u = &scan.unlocks[&id];
            list.push(json!({
                "id": id,
                "name": humanize_ach_id(&id),
                "desc": "",
                "hidden": false,
                "icon": Value::Null,
                "iconGray": Value::Null,
                "achieved": u.achieved,
                "time": if u.achieved { u.time_ms } else { 0 },
            }));
        }
    }

    if list.is_empty() {
        return (None, scan.watch_files);
    }

    if want_rarity {
        if let Some(aid) = &scan.app_id {
            if let Some(m) = achievements::rarity(app, aid).await {
                for a in &mut list {
                    if let Some(id) = a["id"].as_str() {
                        if let Some(&r) = m.get(id) {
                            a["rarity"] = json!(r);
                        }
                    }
                }
            }
        }
    }

    let total = list.len();
    let unlocked = list.iter().filter(|a| truthy(&a["achieved"])).count();
    let payload = json!({
        "appId": format!("game:{}", game["id"].as_str().unwrap_or("")),
        "total": total,
        "unlocked": unlocked,
        "percent": unlocked * 100 / total,
        "known": true,
        "source": "watcher",
        "list": list,
        "updated": now_ms(),
        "error": Value::Null,
    });
    (Some(payload), scan.watch_files)
}

/* ------------------------------------------------------------------ */
/* Public entrypoint + live in-game trophy watcher                     */
/* ------------------------------------------------------------------ */

async fn read_game(app: &AppHandle, game: &Value, lang_code: &str, want_rarity: bool) -> (Option<Value>, Vec<PathBuf>, bool) {
    let src = game["source"].as_str().unwrap_or("");
    let gid = game["id"].as_str().unwrap_or("").to_string();

    // 1. GOG Galaxy SQLite
    if src == "gog" || game.get("gogId").is_some_and(truthy) {
        if let Some(gog_id) = gog_id_of(game) {
            let db = gog_db_path();
            let db_c = db.clone();
            let gid_c = gid.clone();
            let res = tauri::async_runtime::spawn_blocking(move || read_gog_from_db(&db_c, &gid_c, &gog_id)).await.ok().flatten();
            if res.is_some() {
                let mut watch = vec![db.clone()];
                let wal = PathBuf::from(format!("{}-wal", db.to_string_lossy()));
                watch.push(wal);
                return (res, watch, false);
            }
        }
    }

    // 2. Epic Games (EOS API via Legendary sign-in)
    if src == "epic" {
        if let Some(res) = read_epic_eos(app, game, lang_code).await {
            return (Some(res), Vec::new(), true);
        }
    }

    // 3. Achievement Watcher / Steam emulator local files
    let (res, watch) = read_aw(app, game, lang_code, want_rarity).await;
    (res, watch, false)
}

/// Read achievements for a non-Steam / GOG / Epic game (`achievements:get` with `"game:<id>"`).
pub async fn get(app: &AppHandle, game_id: &str, opts: &Value) -> Result<Value, String> {
    if crate::setting(app, "externalAchievements") == Value::Bool(false) {
        return Ok(Value::Null);
    }
    let Some(g) = library::find(app, game_id) else {
        return Ok(Value::Null);
    };
    if !supports_game(&g) {
        return Ok(Value::Null);
    }
    let lang = opts["lang"].as_str().unwrap_or("en").to_string();
    let want_rarity = truthy(&opts["rarity"]);
    let ck = format!("{game_id}|{lang}");
    let refresh = truthy(&opts["refresh"]);
    if !refresh {
        if let Some(c) = st(app).cache.lock().unwrap().get(&ck).cloned() {
            if now_ms() - c["updated"].as_i64().unwrap_or(0) <= FRESH
                && (!want_rarity
                    || c["source"].as_str() != Some("watcher")
                    || c["list"].as_array().is_some_and(|l| l.iter().any(|a| a.get("rarity").is_some_and(|r| !r.is_null()))))
            {
                return Ok(c);
            }
        }
    }
    let (out, _, _) = read_game(app, &g, &lang, want_rarity).await;
    if let Some(v) = out {
        st(app).cache.lock().unwrap().insert(ck, v.clone());
        Ok(v)
    } else {
        Ok(Value::Null)
    }
}

pub fn on_running(app: &AppHandle, list: &Value) {
    let mut now: HashMap<String, Value> = HashMap::new();
    if crate::setting(app, "externalAchievements") != Value::Bool(false) {
        for r in list.as_array().cloned().unwrap_or_default() {
            let Some(id) = r["id"].as_str() else { continue };
            let Some(g) = library::find(app, id) else { continue };
            if supports_game(&g) {
                now.insert(id.to_string(), g);
            }
        }
    }
    let mut watches = st(app).watches.lock().unwrap();
    let gone: Vec<String> = watches.keys().filter(|k| !now.contains_key(*k)).cloned().collect();
    for gid in gone {
        if let Some(w) = watches.remove(&gid) {
            w.stop.store(true, Ordering::SeqCst);
        }
    }
    for (gid, g) in now {
        if watches.contains_key(&gid) {
            continue;
        }
        let stop = Arc::new(AtomicBool::new(false));
        watches.insert(gid.clone(), Watch { stop: stop.clone() });
        let app = app.clone();
        tauri::async_runtime::spawn(async move { watch_ext(app, gid, g, stop).await });
    }
}

async fn mtimes(paths: &[PathBuf]) -> Vec<Option<SystemTime>> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let m = tokio::fs::metadata(p).await.ok().and_then(|md| md.modified().ok());
        out.push(m);
    }
    out
}

fn should_probe_empty(probe_ticks: u32) -> bool {
    if probe_ticks == 0 {
        return false;
    }
    if probe_ticks <= 30 {
        probe_ticks % 5 == 0
    } else if probe_ticks <= 150 {
        probe_ticks % 15 == 0
    } else {
        probe_ticks % 30 == 0
    }
}

fn retain_watched_cache(cache: &mut HashMap<String, Value>, active: &HashSet<String>) {
    cache.retain(|k, _| k.split('|').next().is_some_and(|gid| active.contains(gid)));
}

async fn watch_ext(app: AppHandle, gid: String, g: Value, stop: Arc<AtomicBool>) {
    let lang = crate::setting(&app, "language").as_str().unwrap_or("en").to_string();
    let lang_code = if lang == "auto" || lang.is_empty() { "en".to_string() } else { lang };
    let (first, mut watch_files, mut is_remote) = read_game(&app, &g, &lang_code, false).await;
    let mut seeded = first.as_ref().is_some_and(|v| truthy(&v["known"]));
    let mut have: HashSet<String> = first
        .as_ref()
        .and_then(|v| v["list"].as_array())
        .into_iter()
        .flatten()
        .filter(|a| truthy(&a["achieved"]))
        .filter_map(|a| a["id"].as_str().map(String::from))
        .collect();
    let mut last_mtimes = mtimes(&watch_files).await;
    let mut last_remote = now_ms();
    let mut probe_ticks: u32 = 0;

    loop {
        tokio::time::sleep(Duration::from_millis(LOCAL_POLL)).await;
        let ended = stop.load(Ordering::SeqCst);
        if ended {
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
        probe_ticks = probe_ticks.wrapping_add(1);
        let should_check = if ended {
            true
        } else if is_remote {
            if now_ms() - last_remote >= EPIC_POLL {
                last_remote = now_ms();
                true
            } else {
                false
            }
        } else if watch_files.is_empty() {
            // Game may create its Achievement Watcher save file on its first unlock; back off 10s -> 30s -> 60s.
            should_probe_empty(probe_ticks)
        } else {
            let cur = mtimes(&watch_files).await;
            if cur != last_mtimes {
                last_mtimes = cur;
                true
            } else {
                false
            }
        };

        if should_check {
            let (now_val, new_files, new_remote) = read_game(&app, &g, &lang_code, false).await;
            if watch_files.is_empty() && !new_files.is_empty() {
                watch_files = new_files;
                last_mtimes = mtimes(&watch_files).await;
            }
            if new_remote {
                is_remote = true;
            }
            if let Some(now) = now_val {
                if now["total"].as_u64().unwrap_or(0) > 0 && truthy(&now["known"]) {
                    st(&app).cache.lock().unwrap().insert(format!("{gid}|{lang_code}"), now.clone());
                    let app_id = format!("game:{gid}");
                    if !seeded {
                        seeded = true;
                        for a in now["list"].as_array().into_iter().flatten() {
                            if truthy(&a["achieved"]) {
                                if let Some(id) = a["id"].as_str() {
                                    have.insert(id.to_string());
                                }
                            }
                        }
                        send(&app, "achievements:changed", json!({ "appId": app_id, "gameId": gid }));
                    } else {
                        let mut fresh: Vec<Value> = now["list"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|a| truthy(&a["achieved"]) && a["id"].as_str().is_some_and(|id| !have.contains(id)))
                            .collect();
                        if !fresh.is_empty() {
                            for a in &fresh {
                                have.insert(a["id"].as_str().unwrap_or_default().to_string());
                            }
                            send(&app, "achievements:changed", json!({ "appId": app_id, "gameId": gid }));
                            fresh.sort_by_key(|a| a["time"].as_i64().unwrap_or(0));
                            let all = now["unlocked"].as_u64().unwrap_or(0) >= now["total"].as_u64().unwrap_or(0);
                            let last = fresh.len() - 1;
                            for (i, a) in fresh.into_iter().enumerate() {
                                let is_plat = a["grade"].as_str() == Some("platinum") || (all && i == last);
                                send(
                                    &app,
                                    "notify",
                                    json!({
                                        "title": g["name"],
                                        "body": a["name"],
                                        "image": a["icon"],
                                        "icon": "trophy",
                                        "kind": "trophy",
                                        "template": "B",
                                        "appId": app_id,
                                        "achievementId": a["id"],
                                        "complete": is_plat,
                                    }),
                                );
                            }
                        }
                    }
                }
            }
        }
        if ended {
            return;
        }
    }
}

pub fn stop(app: &AppHandle) {
    for (_, w) in st(app).watches.lock().unwrap().drain() {
        w.stop.store(true, Ordering::SeqCst);
    }
}

pub fn trim_cache(app: &AppHandle) {
    let active: HashSet<String> = st(app).watches.lock().unwrap().keys().cloned().collect();
    let mut cache = st(app).cache.lock().unwrap();
    retain_watched_cache(&mut cache, &active);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_goldberg_json_object_and_array_and_schema() {
        let obj = r#"{
            "ACH_FIRST": { "earned": true, "earned_time": 1700000000 },
            "ACH_SECOND": { "earned": false, "earned_time": 0 }
        }"#;
        let parsed = parse_aw_json(obj);
        assert_eq!(parsed.get("ACH_FIRST"), Some(&AwUnlock { achieved: true, time_ms: 1_700_000_000_000 }));
        assert_eq!(parsed.get("ACH_SECOND"), Some(&AwUnlock { achieved: false, time_ms: 0 }));

        let arr = r#"[
            { "name": "ACH_ONE", "achieved": true, "unlock_time": 1710000000 }
        ]"#;
        let parsed_arr = parse_aw_json(arr);
        assert_eq!(parsed_arr.get("ACH_ONE"), Some(&AwUnlock { achieved: true, time_ms: 1_710_000_000_000 }));

        let schema = r#"[
            {
                "name": "ACH_FIRST",
                "displayName": { "english": "First Victory", "german": "Erster Sieg" },
                "description": { "english": "Win your first match", "german": "Gewinne dein erstes Spiel" },
                "hidden": 1
            }
        ]"#;
        let items = parse_goldberg_schema(None, Path::new("."), schema, "german");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "Erster Sieg");
        assert_eq!(items[0].desc, "Gewinne dein erstes Spiel");
        assert!(items[0].hidden);
    }

    #[test]
    fn parses_codex_rune_onlinefix_and_tenoke_ini() {
        let codex = r#"
[SteamAchievements]
Count=1
00000=ACH_ZERO

[ACH_ONE]
Achieved=1
UnlockTime=1700000123

[ACH_HEX]
State=01000000
Time=1700000456

[ACH_PROG]
CurProgress=10
MaxProgress=10
UnlockTime=1700000789

[ACH_LOCKED]
Achieved=0
CurProgress=2
MaxProgress=10
"#;
        let parsed = parse_aw_ini(codex);
        assert!(parsed.get("ACH_ZERO").is_some_and(|u| u.achieved));
        assert_eq!(parsed.get("ACH_ONE"), Some(&AwUnlock { achieved: true, time_ms: 1_700_000_123_000 }));
        assert_eq!(parsed.get("ACH_HEX"), Some(&AwUnlock { achieved: true, time_ms: 1_700_000_456_000 }));
        assert_eq!(parsed.get("ACH_PROG"), Some(&AwUnlock { achieved: true, time_ms: 1_700_000_789_000 }));
        assert_eq!(parsed.get("ACH_LOCKED"), Some(&AwUnlock { achieved: false, time_ms: 0 }));

        let tenoke = r#"
[ACHIEVEMENTS]
ACH_TENOKE = {unlocked = true, time = 1720000000}
ACH_OFF = {unlocked = false, time = 0}
"#;
        let p2 = parse_aw_ini(tenoke);
        assert_eq!(p2.get("ACH_TENOKE"), Some(&AwUnlock { achieved: true, time_ms: 1_720_000_000_000 }));
        assert_eq!(p2.get("ACH_OFF"), Some(&AwUnlock { achieved: false, time_ms: 0 }));
    }

    #[test]
    fn parses_smartsteamemu_stats_bin_crc32() {
        let crc = crc32_ieee(b"ACH_SSE_BOSS");
        let mut buf = Vec::new();
        buf.extend_from_slice(&1u32.to_le_bytes()); // count = 1
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes()); // achieved = 1
        buf.extend_from_slice(&1_700_000_999u32.to_le_bytes()); // unlock_time
        buf.extend_from_slice(&[0u8; 12]);
        let map = parse_sse_stats_bin(&buf);
        assert_eq!(map.get(&crc), Some(&AwUnlock { achieved: true, time_ms: 1_700_000_999_000 }));
    }

    #[test]
    fn detects_steam_appid_from_game_dir() {
        let dir = std::env::temp_dir().join(format!("ps5gl_aw_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Binaries")).unwrap();
        fs::write(dir.join("Binaries").join("steam_emu.ini"), "[Settings]\nAppId=1245620\n").unwrap();
        assert_eq!(detect_steam_appid_in_dir(&dir, 0).as_deref(), Some("1245620"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_gog_galaxy_sqlite_achievements() {
        let db = std::env::temp_dir().join(format!("ps5gl_gog_test_{}.db", std::process::id()));
        let _ = fs::remove_file(&db);
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE Achievements (
                    releaseKey TEXT,
                    achievementKey TEXT,
                    name TEXT,
                    description TEXT,
                    visible INTEGER,
                    imageUrlUnlocked TEXT,
                    imageUrlLocked TEXT,
                    dateUnlocked TEXT,
                    rarity REAL
                );
                INSERT INTO Achievements VALUES
                    ('gog_1495134320', 'ACH_1', 'Lilac and Gooseberries', 'Find Yennefer', 1, 'https://img/u1.png', 'https://img/l1.png', '2024-05-01T12:00:00+00:00', 42.5),
                    ('gog_1495134320', 'ACH_2', 'Secret Boss', 'Defeat hidden foe', 0, 'https://img/u2.png', 'https://img/l2.png', NULL, 4.2);",
            )
            .unwrap();
        }
        let res = read_gog_from_db(&db, "gog-1495134320", "1495134320").unwrap();
        assert_eq!(res["source"], "gog");
        assert_eq!(res["total"], 2);
        assert_eq!(res["unlocked"], 1);
        assert_eq!(res["percent"], 50);
        assert_eq!(res["list"][0]["achieved"], true);
        assert_eq!(res["list"][0]["time"], parse_iso_ms("2024-05-01T12:00:00+00:00").unwrap());
        assert_eq!(res["list"][1]["achieved"], false);
        assert_eq!(res["list"][1]["hidden"], true);
        let _ = fs::remove_file(&db);
    }

    #[test]
    fn validates_ids_and_blocks_local_icon_traversal() {
        assert!(safe_id("24603299a7be4d4e9a628d002f36d5d6"));
        assert!(!safe_id("../secret"));
        assert!(!safe_id("a/b"));
        assert!(!safe_id("a\\b"));
        assert!(!safe_id(""));

        let dir = std::env::temp_dir().join(format!("ps5gl_icon_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("images")).unwrap();
        let valid = dir.join("images").join("ok.png");
        fs::write(&valid, b"png").unwrap();
        let txt = dir.join("images").join("note.txt");
        fs::write(&txt, b"txt").unwrap();

        assert!(safe_local_icon_path(&dir, "ok.png").is_some());
        assert!(safe_local_icon_path(&dir, "images/ok.png").is_some());
        assert!(safe_local_icon_path(&dir, "../../Windows/win.ini").is_none());
        assert!(safe_local_icon_path(&dir, r"C:\Windows\win.ini").is_none());
        assert!(safe_local_icon_path(&dir, "note.txt").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_watch_probe_backs_off_over_time() {
        assert!(!should_probe_empty(0));
        assert!(should_probe_empty(5));
        assert!(should_probe_empty(30));
        assert!(!should_probe_empty(35));
        assert!(should_probe_empty(45));
        assert!(should_probe_empty(150));
        assert!(!should_probe_empty(165));
        assert!(should_probe_empty(180));
    }

    #[test]
    fn trim_cache_retains_only_watched_external_games() {
        let mut cache = HashMap::new();
        cache.insert("gog-123|pt".to_string(), json!({ "total": 5 }));
        cache.insert("epic-abc|en".to_string(), json!({ "total": 10 }));
        let active = HashSet::from(["gog-123".to_string()]);
        retain_watched_cache(&mut cache, &active);
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key("gog-123|pt"));
    }

    #[test]
    fn epic_locale_maps_supported_languages() {
        assert_eq!(epic_locale("pt"), "pt-BR");
        assert_eq!(epic_locale("brazilian"), "pt-BR");
        assert_eq!(epic_locale("es"), "es-ES");
        assert_eq!(epic_locale("fr"), "fr-FR");
        assert_eq!(epic_locale("de"), "de-DE");
        assert_eq!(epic_locale("ru"), "ru-RU");
        assert_eq!(epic_locale("vi"), "vi-VN");
        assert_eq!(epic_locale("zh"), "zh-CN");
        assert_eq!(epic_locale("en"), "en-US");
        assert_eq!(epic_locale(""), "en-US");
    }

    #[test]
    fn parses_epic_graphql_defs_progress_and_tier_object() {
        let defs_json = json!({
            "data": {
                "Achievement": {
                    "productAchievementsRecordBySandbox": {
                        "totalAchievements": 2,
                        "achievements": [
                            { "achievement": { "name": "ACH_1", "tier": { "name": "bronze" }, "XP": 5, "rarity": { "percent": 12.3 } } },
                            { "achievement": { "name": "ACH_2", "tier": { "name": "Gold" }, "XP": 100 } }
                        ]
                    }
                }
            }
        });
        let defs = parse_epic_defs(&defs_json);
        assert_eq!(defs.len(), 2);
        assert_eq!(epic_grade_of(&defs[0]["achievement"], Some(12.3)), Some("bronze"));
        assert_eq!(epic_grade_of(&defs[1]["achievement"], None), Some("gold"));
        assert_eq!(epic_grade_of(&json!({ "tier": "Silver" }), Some(40.0)), Some("silver"));
        assert_eq!(epic_grade_of(&json!({ "XP": 100 }), None), Some("gold"));
        assert_eq!(epic_grade_of(&json!({ "XP": 50 }), None), Some("silver"));
        assert_eq!(epic_grade_of(&json!({ "XP": 10 }), None), Some("bronze"));
        assert_eq!(epic_grade_of(&json!({ "XP": 100 }), Some(20.0)), None);
        assert_eq!(epic_grade_of(&json!({ "isPlatinum": true }), Some(1.0)), Some("platinum"));

        assert_eq!(https_icon_url("https://cdn.epicgames.com/icon.png").as_deref(), Some("https://cdn.epicgames.com/icon.png"));
        assert_eq!(https_icon_url("http://cdn.epicgames.com/icon.png").as_deref(), Some("https://cdn.epicgames.com/icon.png"));
        assert_eq!(https_icon_url("javascript:alert(1)"), None);
        assert_eq!(https_icon_url("file:///C:/Windows/win.ini"), None);
        assert_eq!(https_icon_url(""), None);

        let prog_ok = json!({
            "data": {
                "PlayerAchievement": {
                    "playerAchievementGameRecordsBySandbox": {
                        "records": [{
                            "playerAchievements": [
                                { "playerAchievement": { "achievementName": "ACH_1", "unlocked": true, "progress": 1.0, "unlockDate": "2026-10-01T12:00:00.000Z" } }
                            ]
                        }]
                    }
                }
            }
        });
        let map = parse_epic_progress(&prog_ok).expect("valid progress");
        assert_eq!(map.get("ACH_1").map(|x| x.0), Some(true));
        assert!(map.get("ACH_1").unwrap().1 > 0);

        let prog_empty = json!({
            "data": {
                "PlayerAchievement": {
                    "playerAchievementGameRecordsBySandbox": { "records": [] }
                }
            }
        });
        let empty = parse_epic_progress(&prog_empty).expect("empty records still known");
        assert!(empty.is_empty());

        let prog_err = json!({
            "data": { "PlayerAchievement": { "playerAchievementGameRecordsBySandbox": { "records": null } } },
            "errors": [{ "message": "Unauthorized" }]
        });
        assert!(parse_epic_progress(&prog_err).is_none());

        let prog_err_empty = json!({
            "data": { "PlayerAchievement": { "playerAchievementGameRecordsBySandbox": { "records": [] } } },
            "errors": [{ "message": "Unauthorized" }]
        });
        assert!(parse_epic_progress(&prog_err_empty).is_none());
    }
}
