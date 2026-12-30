//! Automatic local sync of the active Steam user's display name and cached
//! profile picture into the launcher's active profile.
//!
//! Reads only local Steam files (`config/loginusers.vdf` and
//! `config/avatarcache/<steamid64>.*`) — no network requests, no API keys, and
//! no sign-in required. Tracks the last auto-synced values so manual edits made
//! inside the launcher are never overwritten.

use crate::vdf;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const STEAM_ID64_BASE: u64 = 76561197960265728;
const AVATAR_PREFIX: &str = "app://avatar/";
const STEAM_AVATAR_PREFIX: &str = "app://avatar/steam-";
const AVATAR_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
const MAX_AVATAR_BYTES: usize = 4 * 1024 * 1024;
const ALLOWED_AVATAR_HOSTS: &[&str] = &[
    "avatars.steamstatic.com",
    "avatars.fastly.steamstatic.com",
    "avatars.akamai.steamstatic.com",
    "avatars.cloudflare.steamstatic.com",
    "cdn.akamai.steamstatic.com",
    "shared.fastly.steamstatic.com",
    "steamcdn-a.akamaihd.net",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamProfile {
    pub steam_id64: String,
    pub persona_name: Option<String>,
    pub avatar_source: Option<PathBuf>,
}

/// Syncs the active Steam profile into `settings` on startup.
/// Returns `true` if `settings` was modified and should be saved.
pub fn sync_on_startup(avatars_dir: &Path, settings: &mut Value) -> bool {
    if settings.get("scanSteam") == Some(&Value::Bool(false))
        || settings.get("steamSignedOut") == Some(&Value::Bool(true))
    {
        return false;
    }
    let Some(steam_path) = crate::scanner::find_steam_path() else {
        return false;
    };
    let Some(profile) = read_steam_profile(Path::new(&steam_path)) else {
        return false;
    };
    apply_steam_profile(avatars_dir, settings, &profile)
}

/// Reads the active Steam account's display name and cached avatar path from disk.
pub fn read_steam_profile(steam_path: &Path) -> Option<SteamProfile> {
    let loginusers = fs::read_to_string(steam_path.join("config").join("loginusers.vdf")).ok()?;
    let root = vdf::parse(&loginusers);
    let users = vdf::get_ci(&root, &["users"]).and_then(Value::as_object)?;
    if users.is_empty() {
        return None;
    }

    let (active_account, _) = crate::steamowned::steam_accounts(&steam_path.to_string_lossy());
    let picked = active_account
        .as_deref()
        .and_then(|active| {
            users.iter().find(|(id64, _)| {
                id64.parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_sub(STEAM_ID64_BASE))
                    .map(|a| a.to_string())
                    .as_deref()
                    == Some(active)
            })
        })
        .or_else(|| users.iter().find(|(_, u)| vdf::str_ci(u, &["MostRecent"]) == Some("1")))
        .or_else(|| {
            users.iter().max_by(|(_, a), (_, b)| {
                let ta = vdf::str_ci(a, &["Timestamp"]).and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
                let tb = vdf::str_ci(b, &["Timestamp"]).and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
                ta.cmp(&tb)
            })
        })
        .or_else(|| users.iter().next())?;

    let (steam_id64, user_val) = picked;
    let clean_name = |key: &str| {
        vdf::str_ci(user_val, &[key])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let persona_name = clean_name("PersonaName").or_else(|| clean_name("AccountName"));

    let avatar_cache = steam_path.join("config").join("avatarcache");
    let avatar_source = AVATAR_EXTENSIONS
        .iter()
        .map(|ext| avatar_cache.join(format!("{steam_id64}.{ext}")))
        .find(|p| p.is_file());

    Some(SteamProfile {
        steam_id64: steam_id64.clone(),
        persona_name,
        avatar_source,
    })
}

pub fn is_valid_steam_id64(s: &str) -> bool {
    s.len() == 17 && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn is_allowed_steam_avatar_url(url: &str) -> bool {
    let Ok(parsed) = tauri::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    parsed
        .host_str()
        .is_some_and(|h| ALLOWED_AVATAR_HOSTS.iter().any(|a| h.eq_ignore_ascii_case(a)))
}

pub fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let raw = xml[start..end].trim();
    let inner = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(raw)
        .trim();
    (!inner.is_empty()).then(|| inner.to_string())
}

pub fn parse_steam_xml_profile(xml: &str) -> (Option<String>, Option<String>) {
    (
        extract_xml_tag(xml, "steamID"),
        extract_xml_tag(xml, "avatarFull"),
    )
}

fn write_steam_avatar_bytes(
    avatars_dir: &Path,
    steam_id64: &str,
    bytes: &[u8],
    ext: &str,
) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return None;
    }
    let digest = Sha256::digest(bytes);
    let mut hash12 = String::with_capacity(12);
    for b in &digest[..6] {
        use std::fmt::Write;
        let _ = write!(&mut hash12, "{b:02x}");
    }

    let safe_id: String = steam_id64
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if safe_id.is_empty() {
        return None;
    }
    let filename = format!("steam-{safe_id}-{hash12}.{ext}");

    fs::create_dir_all(avatars_dir).ok()?;
    let target = avatars_dir.join(&filename);
    if !target.is_file() {
        let tmp = avatars_dir.join(format!("{filename}.{}.tmp", std::process::id()));
        fs::write(&tmp, bytes).ok()?;
        if fs::rename(&tmp, &target).is_err() {
            let _ = fs::remove_file(&tmp);
            return None;
        }
    }

    // Remove stale auto-synced Steam avatar files ONLY for this Steam account so other profiles stay intact.
    let prefix = format!("steam-{safe_id}-");
    if let Ok(entries) = fs::read_dir(avatars_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(&prefix) && name != filename {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    Some(format!("{AVATAR_PREFIX}{filename}"))
}

pub fn install_steam_avatar_bytes(avatars_dir: &Path, steam_id64: &str, bytes: &[u8]) -> Option<String> {
    let ext = detect_image_ext(bytes)?;
    write_steam_avatar_bytes(avatars_dir, steam_id64, bytes, ext)
}

fn install_steam_avatar(avatars_dir: &Path, steam_id64: &str, src: &Path) -> Option<String> {
    let bytes = fs::read(src).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| AVATAR_EXTENSIONS.contains(&e.as_str()))
        .unwrap_or_else(|| "png".to_string());
    write_steam_avatar_bytes(avatars_dir, steam_id64, &bytes, &ext)
}

fn local_steam_has_id64(steam_id64: &str) -> bool {
    let Some(steam_path) = crate::scanner::find_steam_path() else {
        return false;
    };
    let Ok(loginusers) = fs::read_to_string(Path::new(&steam_path).join("config").join("loginusers.vdf")) else {
        return false;
    };
    let root = vdf::parse(&loginusers);
    vdf::get_ci(&root, &["users"])
        .and_then(Value::as_object)
        .is_some_and(|users| users.contains_key(steam_id64))
}

fn local_steam_avatar_bytes(steam_id64: &str) -> Option<Vec<u8>> {
    let steam_path = crate::scanner::find_steam_path()?;
    let avatar_cache = Path::new(&steam_path).join("config").join("avatarcache");
    AVATAR_EXTENSIONS
        .iter()
        .map(|ext| avatar_cache.join(format!("{steam_id64}.{ext}")))
        .find(|p| p.is_file())
        .and_then(|p| fs::read(p).ok())
        .filter(|b| !b.is_empty() && b.len() <= MAX_AVATAR_BYTES && detect_image_ext(b).is_some())
}

async fn download_avatar_if_allowed(url: &str) -> Option<Vec<u8>> {
    if !is_allowed_steam_avatar_url(url) {
        return None;
    }
    let resp = crate::metadata::client()
        .get(url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() || !is_allowed_steam_avatar_url(resp.url().as_str()) {
        return None;
    }
    if resp.content_length().is_some_and(|n| n > MAX_AVATAR_BYTES as u64) {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES || detect_image_ext(&bytes).is_none() {
        return None;
    }
    Some(bytes.to_vec())
}

async fn fetch_steam_avatar_bytes(
    steam_id64: &str,
    avatar_url: Option<&str>,
    need_persona: bool,
) -> (Option<Vec<u8>>, Option<String>) {
    let mut bytes = match avatar_url {
        Some(url) => download_avatar_if_allowed(url).await,
        None => None,
    };
    if bytes.is_none() {
        let id_owned = steam_id64.to_string();
        if let Ok(Some(local)) =
            tauri::async_runtime::spawn_blocking(move || local_steam_avatar_bytes(&id_owned)).await
        {
            bytes = Some(local);
        }
    }
    if bytes.is_some() && !need_persona {
        return (bytes, None);
    }
    let xml_url = format!("https://steamcommunity.com/profiles/{steam_id64}/?xml=1");
    let xml = crate::metadata::client()
        .get(&xml_url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()
        .filter(|r| r.status().is_success())
        .map(|r| r.text());
    let Some(xml_fut) = xml else {
        return (bytes, None);
    };
    let Ok(xml_text) = xml_fut.await else {
        return (bytes, None);
    };
    let (persona, xml_avatar) = parse_steam_xml_profile(&xml_text);
    if bytes.is_none() {
        if let Some(url) = xml_avatar.as_deref() {
            bytes = download_avatar_if_allowed(url).await;
        }
    }
    (bytes, persona)
}

fn mirror_active_profile(map: &mut serde_json::Map<String, Value>) {
    let active_id = map.get("profileId").and_then(Value::as_str).map(str::to_string);
    let active_name = map.get("profileName").cloned().unwrap_or(json!("Player"));
    let active_image = map.get("avatarImage").cloned().unwrap_or(Value::Null);
    let active_steam = map.get("profileSteamId64").cloned().unwrap_or(Value::Null);

    if let Some(Value::Array(list)) = map.get_mut("profiles") {
        if !list.is_empty() {
            let idx = active_id
                .as_deref()
                .and_then(|id| {
                    list.iter()
                        .position(|p| p.get("id").and_then(Value::as_str) == Some(id))
                })
                .unwrap_or(0);
            if let Some(Value::Object(p)) = list.get_mut(idx) {
                p.insert("name".into(), active_name);
                p.insert("image".into(), active_image);
                p.insert("steamId64".into(), active_steam);
            }
        }
    }
}

fn cleanup_replaced_steam_avatar(avatars_dir: &Path, old_url: &str, new_url: &str, map: &serde_json::Map<String, Value>) {
    if !old_url.starts_with(STEAM_AVATAR_PREFIX) || old_url == new_url {
        return;
    }
    let still_used = map
        .get("profiles")
        .and_then(Value::as_array)
        .is_some_and(|list| {
            list.iter()
                .any(|p| p.get("image").and_then(Value::as_str) == Some(old_url))
        });
    if still_used {
        return;
    }
    if let Some(name) = old_url.strip_prefix(AVATAR_PREFIX) {
        if !name.contains(['/', '\\']) && !name.contains("..") {
            let _ = fs::remove_file(avatars_dir.join(name));
        }
    }
}

fn emit_settings_changed(app: &tauri::AppHandle, saved: &Value) {
    for label in ["main", "overlay"] {
        crate::util::send_to(app, label, "settings:changed", saved);
    }
}

pub async fn web_login(app: &tauri::AppHandle, payload: &Value) -> Result<Value, String> {
    let steam_id64 = payload["steamId64"].as_str().unwrap_or("").trim().to_string();
    if !is_valid_steam_id64(&steam_id64) {
        return Err("Invalid Steam account ID.".into());
    }
    let persona_in = payload["persona"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let avatar_url = payload["avatarUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (avatar_bytes, xml_persona) =
        fetch_steam_avatar_bytes(&steam_id64, avatar_url.as_deref(), persona_in.is_none()).await;
    let final_persona = persona_in
        .or(xml_persona)
        .unwrap_or_else(|| "Steam".to_string());

    let id_for_local = steam_id64.clone();
    let has_local =
        tauri::async_runtime::spawn_blocking(move || local_steam_has_id64(&id_for_local))
            .await
            .unwrap_or(false);

    let l = crate::launcher(app);
    let avatars_dir = l.dirs.avatars.clone();
    let installed_avatar = avatar_bytes
        .as_deref()
        .and_then(|bytes| install_steam_avatar_bytes(&avatars_dir, &steam_id64, bytes));

    let saved = {
        let mut s = l.settings.lock().unwrap();
        let old_avatar = s.data["avatarImage"].as_str().unwrap_or("").to_string();
        if let Some(map) = s.data.as_object_mut() {
            map.insert("steamSignedOut".into(), Value::Bool(false));
            map.insert(
                "steamWebAccount".into(),
                json!({ "steamId64": steam_id64, "persona": final_persona }),
            );
            map.insert(
                "profileSteamId64".into(),
                if has_local {
                    json!(steam_id64)
                } else {
                    Value::Null
                },
            );
            // Signing into Steam ALWAYS applies the Steam profile picture.
            if let Some(ref url) = installed_avatar {
                map.insert("avatarImage".into(), json!(url));
                map.insert("steamProfileSyncedAvatar".into(), json!(url));
            }
            let cur_name = map
                .get("profileName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let synced_name = map
                .get("steamProfileSyncedName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if cur_name.is_empty()
                || cur_name.eq_ignore_ascii_case("Player")
                || (!synced_name.is_empty() && cur_name == synced_name)
            {
                map.insert("profileName".into(), json!(final_persona));
                map.insert("steamProfileSyncedName".into(), json!(final_persona));
            }
            mirror_active_profile(map);
            if let Some(ref url) = installed_avatar {
                cleanup_replaced_steam_avatar(&avatars_dir, &old_avatar, url, map);
            }
        }
        let _ = s.save();
        s.data.clone()
    };

    emit_settings_changed(app, &saved);
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        crate::library::scan(&a, true).await;
    });

    Ok(json!({
        "steamId64": steam_id64,
        "persona": final_persona,
        "avatarImage": installed_avatar,
    }))
}

pub async fn sync_avatar_now(app: &tauri::AppHandle) -> Result<Value, String> {
    let l = crate::launcher(app);
    let target_id = {
        let s = l.settings.lock().unwrap();
        if s.data["steamSignedOut"] == true {
            return Err("Sign in to Steam first.".into());
        }
        s.data["steamWebAccount"]["steamId64"]
            .as_str()
            .filter(|id| is_valid_steam_id64(id))
            .map(str::to_string)
            .or_else(|| {
                s.data["profileSteamId64"]
                    .as_str()
                    .filter(|id| is_valid_steam_id64(id))
                    .map(str::to_string)
            })
    };
    let steam_id64 = match target_id {
        Some(id) => id,
        None => tauri::async_runtime::spawn_blocking(|| {
            let sp = crate::scanner::find_steam_path()?;
            read_steam_profile(Path::new(&sp)).map(|p| p.steam_id64)
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "Sign in to Steam first.".to_string())?,
    };

    let (avatar_bytes, _) = fetch_steam_avatar_bytes(&steam_id64, None, false).await;
    let bytes = avatar_bytes.ok_or_else(|| "Couldn't download your Steam profile picture.".to_string())?;
    let avatars_dir = l.dirs.avatars.clone();
    let installed_avatar = install_steam_avatar_bytes(&avatars_dir, &steam_id64, &bytes)
        .ok_or_else(|| "Couldn't save your Steam profile picture.".to_string())?;

    let saved = {
        let mut s = l.settings.lock().unwrap();
        let old_avatar = s.data["avatarImage"].as_str().unwrap_or("").to_string();
        if let Some(map) = s.data.as_object_mut() {
            map.insert("avatarImage".into(), json!(installed_avatar));
            map.insert("steamProfileSyncedAvatar".into(), json!(installed_avatar));
            mirror_active_profile(map);
            cleanup_replaced_steam_avatar(&avatars_dir, &old_avatar, &installed_avatar, map);
        }
        let _ = s.save();
        s.data.clone()
    };
    emit_settings_changed(app, &saved);
    Ok(json!({ "steamId64": steam_id64, "avatarImage": installed_avatar }))
}

pub fn web_logout(app: &tauri::AppHandle) -> Result<Value, String> {
    let l = crate::launcher(app);
    let avatars_dir = l.dirs.avatars.clone();
    let saved = {
        let mut s = l.settings.lock().unwrap();
        let old_avatar = s.data["avatarImage"].as_str().unwrap_or("").to_string();
        if let Some(map) = s.data.as_object_mut() {
            map.insert("steamSignedOut".into(), Value::Bool(true));
            map.remove("steamWebAccount");
            map.insert("profileSteamId64".into(), Value::Null);
            if old_avatar.starts_with(STEAM_AVATAR_PREFIX) {
                map.insert("avatarImage".into(), Value::Null);
                map.remove("steamProfileSyncedAvatar");
            }
            mirror_active_profile(map);
            cleanup_replaced_steam_avatar(&avatars_dir, &old_avatar, "", map);
        }
        let _ = s.save();
        s.data.clone()
    };
    emit_settings_changed(app, &saved);
    Ok(json!({ "signedOut": true }))
}

/// Applies `profile` to `settings`, preserving manual user customizations.
/// Returns `true` if any field changed.
pub fn apply_steam_profile(avatars_dir: &Path, settings: &mut Value, profile: &SteamProfile) -> bool {
    let Some(map) = settings.as_object_mut() else {
        return false;
    };

    let mut changed = false;

    // 1. Display name sync
    if let Some(new_name) = profile.persona_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let cur_name = map.get("profileName").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let synced_name = map.get("steamProfileSyncedName").and_then(Value::as_str).unwrap_or("").to_string();
        let can_update_name = cur_name.is_empty()
            || cur_name.eq_ignore_ascii_case("Player")
            || (!synced_name.is_empty() && cur_name == synced_name);

        if can_update_name {
            if cur_name != new_name {
                map.insert("profileName".into(), json!(new_name));
                changed = true;
            }
            if synced_name != new_name {
                map.insert("steamProfileSyncedName".into(), json!(new_name));
                changed = true;
            }
        }
    }

    // 2. Avatar image sync (respect explicit user reset back to a built-in PS5 preset when synced_avatar is already set).
    let cur_avatar = map.get("avatarImage").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let synced_avatar = map.get("steamProfileSyncedAvatar").and_then(Value::as_str).unwrap_or("").to_string();
    let can_update_avatar = (cur_avatar.is_empty() && synced_avatar.is_empty())
        || (!synced_avatar.is_empty() && cur_avatar == synced_avatar)
        || cur_avatar.starts_with(STEAM_AVATAR_PREFIX);

    if can_update_avatar {
        if let Some(src) = profile.avatar_source.as_deref() {
            if let Some(url) = install_steam_avatar(avatars_dir, &profile.steam_id64, src) {
                if cur_avatar != url {
                    map.insert("avatarImage".into(), json!(url));
                    changed = true;
                }
                if synced_avatar != url {
                    map.insert("steamProfileSyncedAvatar".into(), json!(url));
                    changed = true;
                }
            }
        }
    }

    // 3. Mirror active profile into `profiles` array only when sync changed something.
    if changed {
        let active_id = map.get("profileId").and_then(Value::as_str).map(str::to_string);
        let active_name = map.get("profileName").cloned().unwrap_or(json!("Player"));
        let active_image = map.get("avatarImage").cloned().unwrap_or(Value::Null);

        if let Some(Value::Array(list)) = map.get_mut("profiles") {
            if !list.is_empty() {
                let idx = active_id
                    .as_deref()
                    .and_then(|id| list.iter().position(|p| p.get("id").and_then(Value::as_str) == Some(id)))
                    .unwrap_or(0);
                if let Some(Value::Object(p)) = list.get_mut(idx) {
                    if p.get("name") != Some(&active_name) {
                        p.insert("name".into(), active_name);
                    }
                    if p.get("image") != Some(&active_image) {
                        p.insert("image".into(), active_image);
                    }
                }
            }
        }
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ps5gl-steam-profile-{label}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn syncs_default_profile_name_and_avatar() {
        let base = temp_dir("default");
        let steam = base.join("steam");
        let avatars = base.join("avatars");
        fs::create_dir_all(steam.join("config").join("avatarcache")).unwrap();
        fs::write(
            steam.join("config").join("loginusers.vdf"),
            r#""users"
{
	"76561198000000001"
	{
		"AccountName"		"example_account"
		"PersonaName"		"SamplePlayer"
		"MostRecent"		"1"
		"Timestamp"		"1700000000"
	}
}"#,
        )
        .unwrap();
        let src_avatar = steam.join("config").join("avatarcache").join("76561198000000001.png");
        fs::write(&src_avatar, b"fake-png-v1").unwrap();

        let profile = read_steam_profile(&steam).expect("profile should parse");
        assert_eq!(profile.steam_id64, "76561198000000001");
        assert_eq!(profile.persona_name.as_deref(), Some("SamplePlayer"));
        assert_eq!(profile.avatar_source.as_deref(), Some(src_avatar.as_path()));

        let mut settings = json!({
            "scanSteam": true,
            "profileName": "Player",
            "avatarImage": null,
            "profiles": []
        });
        assert!(apply_steam_profile(&avatars, &mut settings, &profile));
        assert_eq!(settings["profileName"], "SamplePlayer");
        assert_eq!(settings["steamProfileSyncedName"], "SamplePlayer");
        let avatar_url = settings["avatarImage"].as_str().unwrap().to_string();
        assert!(avatar_url.starts_with("app://avatar/steam-76561198000000001-"));
        assert!(avatar_url.ends_with(".png"));
        let filename = avatar_url.strip_prefix(AVATAR_PREFIX).unwrap();
        assert!(avatars.join(filename).is_file());

        // Second apply with no changes should return false.
        assert!(!apply_steam_profile(&avatars, &mut settings, &profile));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn updates_on_steam_name_and_avatar_change_and_cleans_stale_file() {
        let base = temp_dir("update");
        let avatars = base.join("avatars");
        let src_v1 = base.join("v1.png");
        let src_v2 = base.join("v2.png");
        fs::write(&src_v1, b"avatar-bytes-v1").unwrap();
        fs::write(&src_v2, b"avatar-bytes-v2").unwrap();

        let mut settings = json!({
            "profileName": "Player",
            "avatarImage": null,
            "profiles": []
        });
        let p1 = SteamProfile {
            steam_id64: "76561198000000001".into(),
            persona_name: Some("SamplePlayer".into()),
            avatar_source: Some(src_v1),
        };
        assert!(apply_steam_profile(&avatars, &mut settings, &p1));
        let old_file = settings["avatarImage"].as_str().unwrap().strip_prefix(AVATAR_PREFIX).unwrap().to_string();
        assert!(avatars.join(&old_file).is_file());

        let p2 = SteamProfile {
            steam_id64: "76561198000000001".into(),
            persona_name: Some("SamplePlayerRenamed".into()),
            avatar_source: Some(src_v2),
        };
        assert!(apply_steam_profile(&avatars, &mut settings, &p2));
        assert_eq!(settings["profileName"], "SamplePlayerRenamed");
        let new_file = settings["avatarImage"].as_str().unwrap().strip_prefix(AVATAR_PREFIX).unwrap().to_string();
        assert_ne!(old_file, new_file);
        assert!(avatars.join(&new_file).is_file());
        assert!(!avatars.join(&old_file).exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn preserves_manual_user_overrides() {
        let base = temp_dir("manual");
        let avatars = base.join("avatars");
        let src = base.join("steam.png");
        fs::write(&src, b"steam-bytes").unwrap();

        let mut settings = json!({
            "profileName": "Meu Nome",
            "avatarImage": "app://avatar/custom-pic.png",
            "steamProfileSyncedName": "SamplePlayer",
            "steamProfileSyncedAvatar": "app://avatar/steam-76561198000000001-deadbeef1234.png",
            "profiles": [{ "id": "p1", "name": "Meu Nome", "avatar": 0, "image": "app://avatar/custom-pic.png" }],
            "profileId": "p1"
        });
        let p = SteamProfile {
            steam_id64: "76561198000000001".into(),
            persona_name: Some("SamplePlayerSteam".into()),
            avatar_source: Some(src),
        };
        assert!(!apply_steam_profile(&avatars, &mut settings, &p));
        assert_eq!(settings["profileName"], "Meu Nome");
        assert_eq!(settings["avatarImage"], "app://avatar/custom-pic.png");
        assert_eq!(settings["profiles"][0]["name"], "Meu Nome");
        assert_eq!(settings["profiles"][0]["image"], "app://avatar/custom-pic.png");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mirrors_active_profile_in_profiles_array() {
        let base = temp_dir("mirror");
        let avatars = base.join("avatars");
        let src = base.join("steam.png");
        fs::write(&src, b"steam-bytes").unwrap();

        let mut settings = json!({
            "profileName": "Player",
            "avatarImage": null,
            "profileId": "p2",
            "profiles": [
                { "id": "p1", "name": "Outro", "avatar": 0, "image": null },
                { "id": "p2", "name": "Player", "avatar": 1, "image": null }
            ]
        });
        let p = SteamProfile {
            steam_id64: "76561198000000001".into(),
            persona_name: Some("SamplePlayer".into()),
            avatar_source: Some(src),
        };
        assert!(apply_steam_profile(&avatars, &mut settings, &p));
        assert_eq!(settings["profiles"][0]["name"], "Outro");
        assert_eq!(settings["profiles"][1]["name"], "SamplePlayer");
        assert_eq!(settings["profiles"][1]["image"], settings["avatarImage"]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn skips_sync_when_scan_steam_is_disabled() {
        let base = temp_dir("disabled");
        let mut settings = json!({
            "scanSteam": false,
            "profileName": "Player",
            "avatarImage": null
        });
        assert!(!sync_on_startup(&base, &mut settings));
        assert_eq!(settings["profileName"], "Player");
        assert!(settings["avatarImage"].is_null());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn keeps_cleared_avatar_preset_and_preserves_other_accounts_files() {
        let base = temp_dir("preset-multi");
        let avatars = base.join("avatars");
        fs::create_dir_all(&avatars).unwrap();
        let other_avatar = avatars.join("steam-76561198000000999-aabbccddeeff.png");
        fs::write(&other_avatar, b"other-account-png").unwrap();
        let src = base.join("new.png");
        fs::write(&src, b"my-account-png").unwrap();

        let installed = install_steam_avatar(&avatars, "76561198000000001", &src);
        assert!(installed.is_some());
        assert!(other_avatar.is_file(), "must not delete another Steam account's avatar");

        // User cleared their synced avatar to use a built-in PS5 preset: do not overwrite it back.
        let mut settings = json!({
            "profileName": "SamplePlayer",
            "steamProfileSyncedName": "SamplePlayer",
            "avatarImage": "",
            "steamProfileSyncedAvatar": "app://avatar/steam-76561198000000001-111111111111.png"
        });
        let p = SteamProfile {
            steam_id64: "76561198000000001".into(),
            persona_name: Some("SamplePlayer".into()),
            avatar_source: Some(src),
        };
        assert!(!apply_steam_profile(&avatars, &mut settings, &p));
        assert_eq!(settings["avatarImage"], "");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn validates_steam_ids_avatar_urls_and_image_magic() {
        assert!(is_valid_steam_id64("76561198000000001"));
        assert!(!is_valid_steam_id64("7656119800000000"));
        assert!(!is_valid_steam_id64("7656119800000000a"));
        assert!(!is_valid_steam_id64(""));

        assert!(is_allowed_steam_avatar_url("https://avatars.steamstatic.com/abc_full.jpg"));
        assert!(is_allowed_steam_avatar_url("https://avatars.fastly.steamstatic.com/abc_full.jpg"));
        assert!(is_allowed_steam_avatar_url("https://avatars.cloudflare.steamstatic.com/abc_full.jpg"));
        assert!(!is_allowed_steam_avatar_url("http://avatars.steamstatic.com/abc_full.jpg"));
        assert!(!is_allowed_steam_avatar_url("https://cdn.evil.com/avatars.steamstatic.com/a.png"));
        assert!(!is_allowed_steam_avatar_url("https://evil.example/avatar.png"));

        assert_eq!(detect_image_ext(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]), Some("png"));
        assert_eq!(detect_image_ext(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(detect_image_ext(b"RIFF\x00\x00\x00\x00WEBP"), Some("webp"));
        assert_eq!(detect_image_ext(b"<html>nope</html>"), None);
    }

    #[test]
    fn parses_steam_xml_profile_and_respects_signed_out_flag() {
        let xml = r#"<profile><steamID><![CDATA[SampleGamer]]></steamID><avatarFull><![CDATA[https://avatars.steamstatic.com/deadbeef_full.jpg]]></avatarFull></profile>"#;
        let (name, avatar) = parse_steam_xml_profile(xml);
        assert_eq!(name.as_deref(), Some("SampleGamer"));
        assert_eq!(avatar.as_deref(), Some("https://avatars.steamstatic.com/deadbeef_full.jpg"));

        let base = temp_dir("signed-out");
        let mut settings = json!({ "scanSteam": true, "steamSignedOut": true, "profileName": "Player", "avatarImage": null });
        assert!(!sync_on_startup(&base, &mut settings));
        assert_eq!(settings["profileName"], "Player");

        let installed = install_steam_avatar_bytes(&base, "76561198000000001", &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3]);
        assert!(installed.as_deref().is_some_and(|u| u.starts_with("app://avatar/steam-76561198000000001-") && u.ends_with(".png")));
        assert!(install_steam_avatar_bytes(&base, "76561198000000001", b"not-an-image").is_none());
        let _ = fs::remove_dir_all(&base);
    }
}
