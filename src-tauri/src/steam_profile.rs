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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamProfile {
    pub steam_id64: String,
    pub persona_name: Option<String>,
    pub avatar_source: Option<PathBuf>,
}

/// Syncs the active Steam profile into `settings` on startup.
/// Returns `true` if `settings` was modified and should be saved.
pub fn sync_on_startup(avatars_dir: &Path, settings: &mut Value) -> bool {
    if settings.get("scanSteam") == Some(&Value::Bool(false)) {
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

    let digest = Sha256::digest(&bytes);
    let mut hash12 = String::with_capacity(12);
    for b in &digest[..6] {
        use std::fmt::Write;
        let _ = write!(&mut hash12, "{b:02x}");
    }

    let safe_id: String = steam_id64.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    if safe_id.is_empty() {
        return None;
    }
    let filename = format!("steam-{safe_id}-{hash12}.{ext}");

    fs::create_dir_all(avatars_dir).ok()?;
    let target = avatars_dir.join(&filename);
    if !target.is_file() {
        let tmp = avatars_dir.join(format!("{filename}.{}.tmp", std::process::id()));
        fs::write(&tmp, &bytes).ok()?;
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
}
