//! Cloud gaming launchers (Xbox Cloud Gaming & GeForce NOW).
//! Launches Xbox Cloud Gaming (`https://www.xbox.com/play`) and GeForce NOW
//! (`https://play.geforcenow.com`, preferring the native Windows client when
//! installed) in borderless console-style fullscreen via Edge/Chrome app mode
//! with dedicated persistent profiles under `<data>/cloud-profiles/<id>`.

use crate::{launcher, winapi};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use tauri::AppHandle;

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
    ];
    if is_edge {
        args.push("--disable-features=msEdgeSidebarV2".into());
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

pub fn launch(app: &AppHandle, service: &str, mode: &str) -> Result<Value, String> {
    let spec = service_spec(service).ok_or_else(|| "Unsupported cloud gaming service.".to_string())?;
    if mode.trim().eq_ignore_ascii_case("browser") {
        winapi::open_external(spec.url);
        return Ok(json!({ "started": true, "via": "browser", "service": spec.id }));
    }
    if spec.check_native_gfn {
        if let Some(exe) = find_native_gfn() {
            Command::new(&exe)
                .spawn()
                .map_err(|e| format!("Could not launch {}: {e}", spec.name))?;
            return Ok(json!({ "started": true, "via": "native", "service": spec.id }));
        }
    }
    if let Some((browser, is_edge)) = find_chromium_browser() {
        let profile_dir = launcher(app).dirs.data.join("cloud-profiles").join(spec.id);
        std::fs::create_dir_all(&profile_dir)
            .map_err(|e| format!("Could not prepare profile folder for {}: {e}", spec.name))?;
        let args = browser_app_args(spec.url, &profile_dir, is_edge);
        Command::new(&browser)
            .args(&args)
            .spawn()
            .map_err(|e| format!("Could not launch {}: {e}", spec.name))?;
        return Ok(json!({
            "started": true,
            "via": if is_edge { "edge" } else { "chrome" },
            "service": spec.id,
        }));
    }
    winapi::open_external(spec.url);
    Ok(json!({ "started": true, "via": "browser", "service": spec.id }))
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
        assert!(edge.contains(&"--disable-features=msEdgeSidebarV2".to_string()));

        let chrome = browser_app_args("https://play.geforcenow.com", dir, false);
        assert!(chrome.contains(&"--app=https://play.geforcenow.com".to_string()));
        assert!(chrome.contains(&"--start-fullscreen".to_string()));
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
}
