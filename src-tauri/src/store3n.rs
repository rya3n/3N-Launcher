//! Loja 3N (`3N Store`) — curated catalog of recompiled classics and
//! exclusive PC ports with direct download, progress tracking in Downloads,
//! local executable linking, and SteamGridDB + GitHub fallback artwork.
//!
//! Only public GitHub release URLs and artwork URLs are referenced here; no
//! ROMs, local paths, credentials, or user data are stored in the catalog.

use crate::util::{now_ms, send};
use crate::{launcher, library, metadata, sgdb, storage, winapi};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};
use tauri::AppHandle;
use tokio::io::AsyncWriteExt;

const ART_MEM_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const ART_DISK_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MIN_EXE_BYTES: u64 = 64 * 1024;
const PROGRESS_EMIT_MS: u64 = 250;

pub struct CatalogEntry {
    pub slug: &'static str,
    pub name: &'static str,
    pub shelf: &'static str,
    pub platform: &'static str,
    pub featured: bool,
    pub developer: &'static str,
    pub publisher: &'static str,
    pub released: &'static str,
    pub released_ms: i64,
    pub sgdb_query: &'static str,
    pub download_url: &'static str,
    pub repo_url: &'static str,
    pub release_url: &'static str,
    pub folder_name: &'static str,
    pub exe_name: &'static str,
    pub download_size: u64,
    pub disk_size: u64,
    pub genres_pt: &'static str,
    pub genres_en: &'static str,
    pub short_pt: &'static str,
    pub short_en: &'static str,
    pub about_pt: &'static str,
    pub about_en: &'static str,
    pub minimum_pt: &'static str,
    pub minimum_en: &'static str,
    pub languages_pt: &'static str,
    pub languages_en: &'static str,
    pub controller: &'static str,
    pub fallback_wide: &'static str,
    pub fallback_hero: &'static str,
    pub fallback_capsule: &'static str,
    pub screenshots: &'static [(&'static str, &'static str)],
}

const DKC_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/mapa-dos-mundos.webp",
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/mapa-dos-mundos.webp",
    ),
    (
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/cabana-de-salvamento.webp",
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/cabana-de-salvamento.webp",
    ),
    (
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
    ),
    (
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/traduzido-pt-br.gif",
        "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/traduzido-pt-br.gif",
    ),
];

pub const CATALOG: &[CatalogEntry] = &[CatalogEntry {
    slug: "donkey-kong-country",
    name: "Donkey Kong Country",
    shelf: "snes",
    platform: "snes",
    featured: true,
    developer: "rya3n · DKC1Recomp",
    publisher: "Loja 3N",
    released: "2026-12-19",
    released_ms: 1797638400000,
    sgdb_query: "Donkey Kong Country",
    download_url: "https://github.com/rya3n/donkey-kong-country-pc/releases/download/v0.1.0-beta.2/Donkey.Kong.Country.exe",
    repo_url: "https://github.com/rya3n/donkey-kong-country-pc",
    release_url: "https://github.com/rya3n/donkey-kong-country-pc/releases/tag/v0.1.0-beta.2",
    folder_name: "Donkey Kong Country",
    exe_name: "Donkey Kong Country.exe",
    download_size: 5_122_560,
    disk_size: 5_122_560,
    genres_pt: "Plataforma, Aventura, Clássico SNES",
    genres_en: "Platformer, Adventure, SNES Classic",
    short_pt: "Port nativo recompilado para Windows, traduzido para PT-BR com 217 diálogos, áudio ajustado e suporte a controles de PS4 e Xbox.",
    short_en: "Native recompiled Windows port translated into Brazilian Portuguese with 217 dialogues, tuned audio, and DualShock 4 / Xbox controller support.",
    about_pt: "# Port nativo para Windows (v0.1.0-beta.2)\nVersão recompilada de Donkey Kong Country (Super Nintendo · USA v1.1 Rev 1), compilada em executável portátil para Windows x64 a partir do trabalho público do DKC1Recomp.\nA campanha principal foi validada até os créditos e retorno ao título, com áudio, salvamento na Candy e controles de PS4/Xbox aprovados.\n\n# Tradução PT-BR\n217 diálogos localizados em português do Brasil: 8 da Candy, 13 do Funky e 196 do Cranky (incluindo 27 dicas de fases), além dos créditos, elenco e sinalização gráfica.\n\n# Controles e atalhos\nTeclado: Setas para mover, Z para pular, X para correr/rolar, C para trocar personagem e Enter para pausar.\nDualShock 4 / XInput: Direcional ou analógico esquerdo para mover, ✕ para pular, □ para correr, ○ para trocar e Options para pausar.\nAtalhos: F6 alterna entre preencher e 4:3, F11 alterna tela cheia e Esc fecha o jogo.\n\n# Importante\nEste download contém apenas o executável portátil do port. Para jogar, você precisa fornecer sua própria cópia da ROM USA v1.1 (Rev 1) sem cabeçalho na pasta do jogo.",
    about_en: "# Native Windows Port (v0.1.0-beta.2)\nRecompiled PC port of Donkey Kong Country (Super Nintendo · USA v1.1 Rev 1), built as a portable Windows x64 executable on top of the public DKC1Recomp project.\nThe full main campaign has been validated through the credits and return to the title screen, with audio, Candy saving, and PS4/Xbox controllers verified.\n\n# Brazilian Portuguese Translation\n217 localized dialogues in PT-BR: 8 from Candy, 13 from Funky, and 196 from Cranky (including 27 stage hints), plus credits, cast intro, and graphic signage.\n\n# Controls and Shortcuts\nKeyboard: Arrow keys to move, Z to jump, X to run/roll, C to swap Kong, Enter to pause.\nDualShock 4 / XInput: D-pad or left stick to move, Cross to jump, Square to run, Circle to swap, Options to pause.\nShortcuts: F6 toggles stretch / 4:3, F11 toggles fullscreen, Esc exits.\n\n# Note\nThis download provides only the portable port executable. You must supply your own headerless USA v1.1 (Rev 1) ROM inside the game folder to play.",
    minimum_pt: "Sistema: Windows 10/11 (64 bits)\nArmazenamento: ~6 MB livres\nExtra: Cópia própria da ROM Donkey Kong Country (USA) (Rev 1).sfc sem cabeçalho\nControles: Teclado, XInput (Xbox) ou DualShock 4",
    minimum_en: "OS: Windows 10/11 (64-bit)\nStorage: ~6 MB free\nExtra: Your own headerless Donkey Kong Country (USA) (Rev 1).sfc ROM\nInput: Keyboard, XInput (Xbox), or DualShock 4",
    languages_pt: "Português (Brasil)",
    languages_en: "Portuguese (Brazil)",
    controller: "full",
    fallback_wide: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
    fallback_hero: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/cabana-de-salvamento.webp",
    fallback_capsule: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
    screenshots: DKC_SCREENSHOTS,
}];

pub fn lib_id(slug: &str) -> String {
    format!("store3n-{slug}")
}

pub fn store_appid(slug: &str) -> String {
    format!("store3n:{slug}")
}

fn find_entry(slug: &str) -> Option<&'static CatalogEntry> {
    let clean = slug.trim().trim_start_matches("store3n:");
    CATALOG.iter().find(|e| e.slug.eq_ignore_ascii_case(clean))
}

fn is_pt(lang: &str) -> bool {
    matches!(lang, "pt" | "brazilian" | "pt-BR" | "pt-br")
}

/* ------------------------------------------------------------------ */
/* Artwork enrichment + caching (SteamGridDB with GitHub raw fallback) */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ResolvedArt {
    capsule: Option<String>,
    hero: Option<String>,
    logo: Option<String>,
    header: Option<String>,
    grid: Option<String>,
    // Candidate lists for downloading into local library artwork cache.
    heroes: Vec<String>,
    logos: Vec<String>,
    capsules: Vec<String>,
    grids: Vec<String>,
}

static ART_MEM: LazyLock<Mutex<HashMap<String, (Instant, ResolvedArt)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Drop in-memory artwork cache during in-game sleep.
pub fn trim_cache() {
    let mut m = ART_MEM.lock().unwrap();
    m.clear();
    m.shrink_to_fit();
}

fn cache_file(app: &AppHandle) -> PathBuf {
    launcher(app).dirs.data.join("store3n-cache").join("art-v1.json")
}

fn read_disk_art(path: &Path) -> HashMap<String, ResolvedArt> {
    let Ok(meta) = std::fs::metadata(path) else { return HashMap::new() };
    let Ok(modified) = meta.modified() else { return HashMap::new() };
    if SystemTime::now().duration_since(modified).map(|a| a >= ART_DISK_TTL).unwrap_or(true) {
        return HashMap::new();
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_disk_art(path: &Path, map: &HashMap<String, ResolvedArt>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(map) {
        let _ = crate::util::atomic_write(path, bytes);
    }
}

async fn resolve_art(app: &AppHandle, entry: &CatalogEntry) -> ResolvedArt {
    if let Some((at, art)) = ART_MEM.lock().unwrap().get(entry.slug) {
        if at.elapsed() < ART_MEM_TTL {
            return art.clone();
        }
    }

    let path = cache_file(app);
    let mut disk = read_disk_art(&path);
    if let Some(art) = disk.get(entry.slug).cloned() {
        ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
        return art;
    }

    let (sgdb_key, data_dir) = {
        let l = launcher(app);
        let key = l.settings.lock().unwrap().data["sgdbKey"].as_str().unwrap_or("").to_string();
        (key, l.dirs.data.clone())
    };

    let mut art = ResolvedArt::default();
    if let Some(access) = sgdb::access(&sgdb_key) {
        if let Some(c) = metadata::sgdb_candidates(&access, None, entry.sgdb_query, &data_dir, false).await {
            art.capsule = c.capsule.first().cloned();
            art.hero = c.hero.first().cloned();
            art.logo = c.logo.first().cloned();
            art.grid = c.grid.first().cloned();
            art.header = c.hero.first().cloned().or_else(|| c.banner.first().cloned());
            art.heroes = c.hero.into_iter().take(4).collect();
            art.logos = c.logo.into_iter().take(4).collect();
            art.capsules = c.capsule.into_iter().take(4).collect();
            art.grids = c.grid.into_iter().take(3).collect();
        }
    }

    // Only persist to disk when we actually retrieved SGDB URLs so a temporary
    // offline startup doesn't pin empty fallbacks for 24h.
    let got_any = art.capsule.is_some() || art.hero.is_some() || art.logo.is_some() || art.grid.is_some();
    if got_any {
        disk.insert(entry.slug.to_string(), art.clone());
        write_disk_art(&path, &disk);
    }
    ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
    art
}

/* ------------------------------------------------------------------ */
/* JSON builders                                                       */
/* ------------------------------------------------------------------ */

fn build_item(entry: &CatalogEntry, art: &ResolvedArt, lang: &str) -> Value {
    let pt = is_pt(lang);
    let short = if pt { entry.short_pt } else { entry.short_en };
    let genres = if pt { entry.genres_pt } else { entry.genres_en };
    let categories: Vec<&str> = genres.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();

    let capsule = art.capsule.as_deref().unwrap_or(entry.fallback_capsule);
    let has_capsule = art.capsule.is_some();
    let hero = art.hero.as_deref().unwrap_or(entry.fallback_hero);
    let header = art.header.as_deref().unwrap_or(entry.fallback_wide);
    let logo = art.logo.as_deref();

    let screenshots: Vec<Value> = entry
        .screenshots
        .iter()
        .map(|(full, thumb)| json!({ "full": full, "thumb": thumb }))
        .collect();

    json!({
        "appid": store_appid(entry.slug),
        "slug": entry.slug,
        "source": "store3n",
        "name": entry.name,
        "short": short,
        "developer": entry.developer,
        "publisher": entry.publisher,
        "categories": categories,
        "released": entry.released,
        "comingSoon": false,
        "repoUrl": entry.repo_url,
        "releaseUrl": entry.release_url,
        "downloadSize": entry.download_size,
        "diskSize": entry.disk_size,
        "price": {
            "free": true,
            "discount": 0,
            "original": Value::Null,
            "final": Value::Null,
        },
        "art": {
            "hasCapsule": has_capsule,
            "capsule": capsule,
            "header": header,
            "main": header,
            "hero": hero,
            "hero2x": hero,
            "background": hero,
            "hasHero": true,
            "logo": logo,
        },
        "screenshots": screenshots,
    })
}

fn build_product(entry: &CatalogEntry, art: &ResolvedArt, lang: &str) -> Value {
    let pt = is_pt(lang);
    let item = build_item(entry, art, lang);
    json!({
        "item": item,
        "name": entry.name,
        "short": if pt { entry.short_pt } else { entry.short_en },
        "about": if pt { entry.about_pt } else { entry.about_en },
        "released": entry.released,
        "comingSoon": false,
        "developers": [entry.developer],
        "publishers": [entry.publisher],
        "genres": if pt { entry.genres_pt } else { entry.genres_en },
        "controller": entry.controller,
        "languages": if pt { entry.languages_pt } else { entry.languages_en },
        "minimum": if pt { entry.minimum_pt } else { entry.minimum_en },
        "recommended": "",
        "free": true,
        "repoUrl": entry.repo_url,
        "releaseUrl": entry.release_url,
        "downloadSize": entry.download_size,
        "diskSize": entry.disk_size,
    })
}

fn search_score(entry: &CatalogEntry, q_lower: &str) -> i32 {
    let name_l = entry.name.to_lowercase();
    let slug_l = entry.slug.to_lowercase();
    let hay = format!(
        "{name_l} {slug_l} {} {} {} {} {} {} {} {}",
        entry.developer.to_lowercase(),
        entry.platform.to_lowercase(),
        if entry.platform == "snes" { "super nintendo" } else { "" },
        entry.genres_pt.to_lowercase(),
        entry.genres_en.to_lowercase(),
        entry.short_pt.to_lowercase(),
        entry.short_en.to_lowercase(),
        "",
    );

    if q_lower.is_empty() {
        return 0;
    }
    let acronym: String = name_l.split_whitespace().filter_map(|w| w.chars().next()).collect();
    if name_l == q_lower || acronym == q_lower {
        return 100;
    }
    if name_l.starts_with(q_lower) || slug_l.starts_with(q_lower) {
        return 80;
    }
    if name_l.contains(q_lower) || slug_l.contains(q_lower) {
        return 60;
    }
    let tokens: Vec<&str> = q_lower.split_whitespace().filter(|t| !t.is_empty()).collect();
    if !tokens.is_empty() && tokens.iter().all(|t| hay.contains(t) || acronym.contains(t)) {
        return 40;
    }
    0
}

/* ------------------------------------------------------------------ */
/* Public Store Catalog API                                            */
/* ------------------------------------------------------------------ */

pub async fn shelves(app: &AppHandle, lang: &str) -> Result<Value, String> {
    let mut featured = Vec::new();
    let mut snes = Vec::new();
    let mut all = Vec::new();
    for entry in CATALOG {
        let art = resolve_art(app, entry).await;
        let item = build_item(entry, &art, lang);
        if entry.featured {
            featured.push(item.clone());
        }
        if entry.shelf == "snes" {
            snes.push(item.clone());
        }
        all.push(item);
    }
    Ok(json!({
        "featured": featured,
        "snes": snes,
        "all": all,
    }))
}

pub async fn featured(app: &AppHandle, lang: &str) -> Result<Value, String> {
    let mut items = Vec::new();
    for entry in CATALOG.iter().filter(|e| e.featured) {
        let art = resolve_art(app, entry).await;
        items.push(build_item(entry, &art, lang));
    }
    Ok(json!({ "items": items }))
}

pub async fn search(app: &AppHandle, query: &str, lang: &str) -> Result<Value, String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Ok(json!({ "items": [] }));
    }
    let mut scored: Vec<(i32, &'static CatalogEntry)> = CATALOG
        .iter()
        .filter_map(|e| {
            let s = search_score(e, &q);
            (s > 0).then_some((s, e))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(b.1.name)));

    let mut items = Vec::new();
    for (_, entry) in scored {
        let art = resolve_art(app, entry).await;
        items.push(build_item(entry, &art, lang));
    }
    Ok(json!({ "items": items }))
}

pub async fn product(app: &AppHandle, slug: &str, appid: &str, lang: &str) -> Result<Value, String> {
    let key = if !slug.trim().is_empty() { slug } else { appid };
    let entry = find_entry(key).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let art = resolve_art(app, entry).await;
    Ok(build_product(entry, &art, lang))
}

/* ------------------------------------------------------------------ */
/* Downloads & Local Linking                                           */
/* ------------------------------------------------------------------ */

#[derive(Clone)]
struct ActiveDownload {
    slug: String,
    name: String,
    status: String,
    phase: String,
    done: u64,
    total: u64,
    speed: f64,
    eta: f64,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
}

impl ActiveDownload {
    fn to_json(&self) -> Value {
        json!({
            "appid": store_appid(&self.slug),
            "gameId": lib_id(&self.slug),
            "name": self.name,
            "source": "store3n",
            "store3n": true,
            "install": true,
            "status": self.status,
            "phase": self.phase,
            "done": self.done,
            "total": self.total,
            "speed": self.speed,
            "eta": self.eta,
            "error": self.error,
        })
    }
}

static DOWNLOADS: LazyLock<Mutex<HashMap<String, ActiveDownload>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn download_items() -> Vec<Value> {
    DOWNLOADS.lock().unwrap().values().map(ActiveDownload::to_json).collect()
}

pub fn any_active() -> bool {
    !DOWNLOADS.lock().unwrap().is_empty()
}

fn emit_downloads(app: &AppHandle) {
    send(app, "downloads:state", crate::steamdownloads::public_state(app));
}

pub fn control(app: &AppHandle, slug: &str, action: &str) -> Result<(), String> {
    let clean = slug.trim().trim_start_matches("store3n:");
    match action {
        "cancel" => {
            if let Some(d) = DOWNLOADS.lock().unwrap().remove(clean) {
                d.cancel.store(true, Ordering::SeqCst);
            }
            emit_downloads(app);
            Ok(())
        }
        _ => Err("Unsupported download action.".into()),
    }
}

fn install_target_paths(base_dir: &str, entry: &CatalogEntry) -> (PathBuf, PathBuf) {
    let install_dir = PathBuf::from(base_dir.trim()).join(entry.folder_name);
    let exe_path = install_dir.join(entry.exe_name);
    (install_dir, exe_path)
}

pub async fn install_info(app: &AppHandle, slug: &str) -> Result<Value, String> {
    let entry = find_entry(slug).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let mut libraries = Vec::new();
    for d in storage::drives(app).await.as_array().into_iter().flatten() {
        let root = d["root"].as_str().unwrap_or("");
        if root.len() < 2 {
            continue;
        }
        let path = crate::util::join(&[root, "3N Games"]);
        libraries.push(json!({
            "path": path,
            "drive": root.chars().take(2).collect::<String>().to_uppercase(),
            "free": d["free"],
            "total": d["total"],
        }));
    }
    Ok(json!({
        "libraries": libraries,
        "size": entry.disk_size,
        "download": entry.download_size,
        "steamRunning": false,
        "gameRunning": false,
        "via": "store3n",
    }))
}

pub async fn install(app: &AppHandle, slug: &str, base_dir: &str) -> Result<Value, String> {
    let entry = find_entry(slug).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let base = base_dir.trim().to_string();
    if base.is_empty() {
        return Err("Choose where to install it.".into());
    }

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut map = DOWNLOADS.lock().unwrap();
        if let Some(cur) = map.get(entry.slug) {
            if cur.status != "error" {
                return Err("This game is already downloading.".into());
            }
        }
        map.insert(
            entry.slug.to_string(),
            ActiveDownload {
                slug: entry.slug.to_string(),
                name: entry.name.to_string(),
                status: "downloading".into(),
                phase: "preparing".into(),
                done: 0,
                total: entry.download_size,
                speed: 0.0,
                eta: 0.0,
                error: None,
                cancel: cancel.clone(),
            },
        );
    }
    emit_downloads(app);

    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        let (install_dir, exe_path) = install_target_paths(&base, entry);
        let part_path = exe_path.with_extension("exe.part");
        let res = run_download(&app_bg, entry, &install_dir, &exe_path, &part_path, &cancel).await;
        if cancel.load(Ordering::SeqCst) {
            let _ = tokio::fs::remove_file(&part_path).await;
            return;
        }
        match res {
            Ok(()) => {
                if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug) {
                    d.status = "installing".into();
                    d.phase = "installing".into();
                    d.speed = 0.0;
                    d.eta = 0.0;
                }
                emit_downloads(&app_bg);
                let _ = register_and_cache_art(&app_bg, entry, &exe_path, &install_dir).await;
                DOWNLOADS.lock().unwrap().remove(entry.slug);
                emit_downloads(&app_bg);
                send(
                    &app_bg,
                    "notify",
                    json!({
                        "title": "Download complete",
                        "body": entry.name,
                        "icon": "check",
                        "kind": "downloads",
                        "gameId": lib_id(entry.slug),
                        "completedDownload": store_appid(entry.slug),
                    }),
                );
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug) {
                    d.status = "error".into();
                    d.phase = String::new();
                    d.speed = 0.0;
                    d.eta = 0.0;
                    d.error = Some(err.clone());
                }
                emit_downloads(&app_bg);
                send(
                    &app_bg,
                    "notify",
                    json!({
                        "error": true,
                        "title": format!("Can't download {}", entry.name),
                        "body": err,
                        "icon": "info",
                        "kind": "downloads",
                        "gameId": lib_id(entry.slug),
                    }),
                );
            }
        }
    });

    Ok(json!({
        "started": true,
        "appid": store_appid(entry.slug),
        "gameId": lib_id(entry.slug),
    }))
}

async fn run_download(
    app: &AppHandle,
    entry: &CatalogEntry,
    install_dir: &Path,
    exe_path: &Path,
    part_path: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    tokio::fs::create_dir_all(install_dir)
        .await
        .map_err(|e| format!("Could not create install folder: {e}"))?;

    let mut res = metadata::client()
        .get(entry.download_url)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if !res.status().is_success() {
        return Err(format!("Server returned HTTP {}", res.status().as_u16()));
    }

    let total = res.content_length().unwrap_or(entry.download_size);
    let mut file = tokio::fs::File::create(part_path)
        .await
        .map_err(|e| format!("Could not write file: {e}"))?;

    let started = Instant::now();
    let mut last_emit = Instant::now();
    let mut done: u64 = 0;

    if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug) {
        d.phase = String::new();
        d.total = total;
    }
    emit_downloads(app);

    while let Some(chunk) = res.chunk().await.map_err(|e| format!("Download interrupted: {e}"))? {
        if cancel.load(Ordering::SeqCst) {
            drop(file);
            let _ = tokio::fs::remove_file(part_path).await;
            return Ok(());
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Could not write file: {e}"))?;
        done += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(PROGRESS_EMIT_MS) {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let speed = done as f64 / elapsed;
            let eta = if total > done && speed > 1.0 {
                (total - done) as f64 / speed
            } else {
                0.0
            };
            if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug) {
                d.done = done;
                d.total = total.max(done);
                d.speed = speed;
                d.eta = eta;
            }
            emit_downloads(app);
            last_emit = Instant::now();
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Could not flush file: {e}"))?;
    drop(file);

    if done < MIN_EXE_BYTES {
        return Err("Downloaded file is unexpectedly small or incomplete.".into());
    }

    if exe_path.exists() {
        let _ = tokio::fs::remove_file(exe_path).await;
    }
    tokio::fs::rename(part_path, exe_path)
        .await
        .map_err(|e| format!("Could not finalize executable: {e}"))?;

    if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug) {
        d.done = done;
        d.total = done;
        d.speed = 0.0;
        d.eta = 0.0;
    }
    emit_downloads(app);
    Ok(())
}

pub async fn link_local(app: &AppHandle, slug: &str, exe_path: &str) -> Result<Value, String> {
    let entry = find_entry(slug).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let trimmed = exe_path.trim();
    if trimmed.is_empty() {
        return Err("Choose a game executable.".into());
    }
    let resolved = crate::util::resolve(trimmed);
    let path = PathBuf::from(&resolved);
    if !path.is_file() {
        return Err("Selected file does not exist.".into());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "exe" | "bat" | "cmd" | "lnk") {
        return Err("Select a valid executable (.exe, .bat, .cmd, .lnk).".into());
    }
    let install_dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let game = register_and_cache_art(app, entry, &path, &install_dir).await?;
    send(
        app,
        "notify",
        json!({
            "title": "Game added",
            "body": entry.name,
            "icon": "library",
            "kind": "library",
            "gameId": lib_id(entry.slug),
        }),
    );
    Ok(game)
}

async fn register_and_cache_art(
    app: &AppHandle,
    entry: &CatalogEntry,
    exe_path: &Path,
    install_dir: &Path,
) -> Result<Value, String> {
    let id = lib_id(entry.slug);
    let exe_str = exe_path.to_string_lossy().to_string();
    let dir_str = install_dir.to_string_lossy().to_string();
    let size_on_disk = std::fs::metadata(exe_path).map(|m| m.len()).unwrap_or(entry.disk_size);

    let resolved_art = resolve_art(app, entry).await;
    let art_dir = library::art_path(app, &id);
    let _ = tokio::fs::create_dir_all(&art_dir).await;

    let mut existing_custom = serde_json::Map::new();
    let mut existing_art = serde_json::Map::new();
    if let Some(prev) = library::find(app, &id) {
        if let Some(c) = prev.get("customArt").and_then(Value::as_object) {
            existing_custom = c.clone();
        }
        if let Some(a) = prev.get("art").and_then(Value::as_object) {
            existing_art = a.clone();
        }
    }

    let mut art_map = serde_json::Map::new();
    for k in ["hero", "logo", "capsule", "banner", "grid", "icon"] {
        if existing_custom.get(k).and_then(Value::as_bool) == Some(true) {
            if let Some(v) = existing_art.get(k) {
                art_map.insert(k.into(), v.clone());
            }
        }
    }

    let hero_urls = if !resolved_art.heroes.is_empty() {
        resolved_art.heroes.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };
    let logo_urls = resolved_art.logos.clone();
    let capsule_urls = if !resolved_art.capsules.is_empty() {
        resolved_art.capsules.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };
    let grid_urls = if !resolved_art.grids.is_empty() {
        resolved_art.grids.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };
    let banner_urls = if !resolved_art.heroes.is_empty() {
        resolved_art.heroes.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };

    let grab = |k: &'static str, urls: Vec<String>, skip: bool| {
        let dest = art_dir.join(k);
        async move {
            if skip || urls.is_empty() {
                return (k, None);
            }
            (k, metadata::download(&urls, &dest).await)
        }
    };

    let (r_hero, r_logo, r_cap, r_ban, r_grid) = tokio::join!(
        grab("hero", hero_urls, art_map.contains_key("hero")),
        grab("logo", logo_urls, art_map.contains_key("logo")),
        grab("capsule", capsule_urls, art_map.contains_key("capsule")),
        grab("banner", banner_urls, art_map.contains_key("banner")),
        grab("grid", grid_urls, art_map.contains_key("grid")),
    );
    for (k, file) in [r_hero, r_logo, r_cap, r_ban, r_grid] {
        if let Some(f) = file {
            art_map.insert(k.into(), json!(f));
        }
    }

    if !art_map.contains_key("icon") {
        let exe_for_icon = exe_path.to_path_buf();
        let out = art_dir.join("icon.png");
        let made = tauri::async_runtime::spawn_blocking(move || {
            winapi::exe_icon_png(&exe_for_icon).and_then(|png| std::fs::write(&out, png).ok())
        })
        .await
        .ok()
        .flatten();
        if made.is_some() {
            art_map.insert("icon".into(), json!("icon.png"));
        }
    }

    let shots: Vec<Value> = entry
        .screenshots
        .iter()
        .map(|(full, thumb)| json!({ "full": full, "thumb": thumb }))
        .collect();

    let meta = json!({
        "title": entry.name,
        "description": entry.short_pt,
        "developer": entry.developer,
        "publisher": entry.publisher,
        "released": entry.released_ms,
    });

    let launch = json!({
        "type": "exe",
        "target": exe_str,
        "args": "",
        "cwd": dir_str,
    });

    let saved_game = {
        let l = launcher(app);
        let mut lib = l.library.lock().unwrap();
        if let Some(ex) = lib.data["excluded"].as_array_mut() {
            ex.retain(|x| x.as_str() != Some(&id));
        }
        let games = lib.data["games"].as_array_mut().ok_or("Library unavailable")?;
        if let Some(existing) = games.iter_mut().find(|g| g["id"].as_str() == Some(&id)) {
            let obj = existing.as_object_mut().ok_or("Invalid game entry")?;
            obj.insert("source".into(), json!("store3n"));
            obj.insert("store3nSlug".into(), json!(entry.slug));
            obj.insert("platform".into(), json!(entry.platform));
            obj.insert("installed".into(), json!(true));
            obj.insert("hidden".into(), json!(false));
            obj.insert("exe".into(), json!(exe_str));
            obj.insert("path".into(), json!(exe_str));
            obj.insert("installDir".into(), json!(dir_str));
            obj.insert("sizeOnDisk".into(), json!(size_on_disk));
            obj.insert("launch".into(), launch.clone());
            obj.insert("direct".into(), launch);
            obj.insert("directSafe".into(), json!(true));
            obj.insert("noSteamMatch".into(), json!(true));
            obj.insert("art".into(), Value::Object(art_map));
            obj.insert("artVersion".into(), json!(now_ms()));
            obj.insert("meta".into(), meta);
            obj.insert("screenshots".into(), Value::Array(shots));
            obj.insert("metaStatus".into(), json!("ok"));
            existing.clone()
        } else {
            let ng = json!({
                "id": id,
                "name": entry.name,
                "source": "store3n",
                "store3nSlug": entry.slug,
                "platform": entry.platform,
                "installed": true,
                "exe": exe_str,
                "path": exe_str,
                "installDir": dir_str,
                "sizeOnDisk": size_on_disk,
                "launch": launch.clone(),
                "direct": launch,
                "directSafe": true,
                "noSteamMatch": true,
                "addedAt": now_ms(),
                "lastPlayed": 0,
                "playtime": 0,
                "launchCount": 0,
                "favorite": false,
                "hidden": false,
                "category": "game",
                "art": Value::Object(art_map),
                "artVersion": now_ms(),
                "meta": meta,
                "screenshots": Value::Array(shots),
                "metaStatus": "ok",
            });
            games.push(ng.clone());
            ng
        }
    };

    library::bump_version(app);
    let _ = launcher(app).library.lock().unwrap().save();
    library::publish(app, true);
    Ok(saved_game)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_donkey_kong_country_with_public_urls() {
        let entry = find_entry("donkey-kong-country").expect("DKC entry missing");
        assert_eq!(entry.name, "Donkey Kong Country");
        assert_eq!(entry.platform, "snes");
        assert!(entry.featured);
        assert_eq!(
            entry.download_url,
            "https://github.com/rya3n/donkey-kong-country-pc/releases/download/v0.1.0-beta.2/Donkey.Kong.Country.exe"
        );
        assert!(entry.repo_url.starts_with("https://github.com/rya3n/donkey-kong-country-pc"));
        assert!(entry.fallback_wide.starts_with("https://raw.githubusercontent.com/rya3n/"));
        assert!(entry.fallback_hero.starts_with("https://raw.githubusercontent.com/rya3n/"));
        assert_eq!(lib_id(entry.slug), "store3n-donkey-kong-country");
        assert_eq!(store_appid(entry.slug), "store3n:donkey-kong-country");
    }

    #[test]
    fn search_matches_name_acronym_and_platform() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        assert!(search_score(dkc, "donkey") >= 60);
        assert!(search_score(dkc, "dkc") >= 40);
        assert!(search_score(dkc, "snes") > 0);
        assert!(search_score(dkc, "super nintendo") > 0);
        assert_eq!(search_score(dkc, "elden ring"), 0);
    }

    #[test]
    fn build_item_and_product_localize_and_fallback_cleanly() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        let fallback = ResolvedArt::default();
        let item_pt = build_item(dkc, &fallback, "brazilian");
        assert_eq!(item_pt["source"], "store3n");
        assert_eq!(item_pt["appid"], "store3n:donkey-kong-country");
        assert_eq!(item_pt["art"]["hasCapsule"], false);
        assert_eq!(item_pt["art"]["header"], dkc.fallback_wide);
        assert_eq!(item_pt["art"]["hero"], dkc.fallback_hero);
        assert!(item_pt["short"].as_str().unwrap().contains("PT-BR"));

        let sgdb = ResolvedArt {
            capsule: Some("https://cdn2.steamgriddb.com/grid/dkc.png".into()),
            hero: Some("https://cdn2.steamgriddb.com/hero/dkc.jpg".into()),
            logo: Some("https://cdn2.steamgriddb.com/logo/dkc.png".into()),
            header: Some("https://cdn2.steamgriddb.com/hero/dkc.jpg".into()),
            grid: Some("https://cdn2.steamgriddb.com/grid/dkc-sq.png".into()),
            ..Default::default()
        };
        let prod_en = build_product(dkc, &sgdb, "english");
        assert_eq!(prod_en["free"], true);
        assert_eq!(prod_en["item"]["art"]["hasCapsule"], true);
        assert_eq!(prod_en["item"]["art"]["capsule"], "https://cdn2.steamgriddb.com/grid/dkc.png");
        assert_eq!(prod_en["item"]["art"]["logo"], "https://cdn2.steamgriddb.com/logo/dkc.png");
        assert!(prod_en["about"].as_str().unwrap().contains("Native Windows Port"));
    }

    #[test]
    fn install_target_paths_joins_folder_and_exe() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        let (dir, exe) = install_target_paths(r"D:\3N Games", dkc);
        assert_eq!(dir, PathBuf::from(r"D:\3N Games").join("Donkey Kong Country"));
        assert_eq!(exe, dir.join("Donkey Kong Country.exe"));
    }

    #[test]
    fn active_download_json_shape_matches_downloads_view() {
        let d = ActiveDownload {
            slug: "donkey-kong-country".into(),
            name: "Donkey Kong Country".into(),
            status: "downloading".into(),
            phase: String::new(),
            done: 1024,
            total: 4096,
            speed: 512.0,
            eta: 6.0,
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let j = d.to_json();
        assert_eq!(j["appid"], "store3n:donkey-kong-country");
        assert_eq!(j["gameId"], "store3n-donkey-kong-country");
        assert_eq!(j["source"], "store3n");
        assert_eq!(j["store3n"], true);
        assert_eq!(j["install"], true);
        assert_eq!(j["status"], "downloading");
    }
}
