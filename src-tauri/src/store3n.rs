//! Loja 3N (`3N Store`) — catalog of Ryan's own native PC recompilations
//! with direct download, progress tracking in Downloads, local executable
//! linking, and SteamGridDB + GitHub fallback artwork.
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
    pub developers: &'static [&'static str],
    pub publisher: &'static str,
    pub released_pt: &'static str,
    pub released_en: &'static str,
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
    pub features_pt: &'static str,
    pub features_en: &'static str,
    pub legal_pt: &'static str,
    pub legal_en: &'static str,
    pub minimum_pt: &'static str,
    pub minimum_en: &'static str,
    pub recommended_pt: &'static str,
    pub recommended_en: &'static str,
    pub languages_pt: &'static str,
    pub languages_en: &'static str,
    pub controller: &'static str,
    pub fallback_wide: &'static str,
    pub fallback_hero: &'static str,
    pub fallback_capsule: &'static str,
    pub screenshots: &'static [(&'static str, &'static str)],
    pub is_zip: bool,
    pub auto_fullscreen_class: Option<&'static str>,
    pub auto_fullscreen_title_hint: Option<&'static str>,
}

const DKC_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://mario.wiki.gallery/images/8/83/Jungle_Hijinxs_SNES.png",
        "https://mario.wiki.gallery/images/8/83/Jungle_Hijinxs_SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/5/5d/Mine_Cart_Carnage_SNES.png",
        "https://mario.wiki.gallery/images/5/5d/Mine_Cart_Carnage_SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/4/4c/Coral_Capers_SNES.png",
        "https://mario.wiki.gallery/images/4/4c/Coral_Capers_SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/6/65/Snow_Barrel_Blast_5.png",
        "https://mario.wiki.gallery/images/6/65/Snow_Barrel_Blast_5.png",
    ),
    (
        "https://mario.wiki.gallery/images/b/b1/KRoolFight-SNES.png",
        "https://mario.wiki.gallery/images/b/b1/KRoolFight-SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/6/65/DKCMap.png",
        "https://mario.wiki.gallery/images/6/65/DKCMap.png",
    ),
];

pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        slug: "donkey-kong-country",
        name: "Donkey Kong Country",
        shelf: "snes",
        platform: "snes",
        featured: true,
        developers: &["Rare", "rya3n (Port PC · DKC1Recomp)"],
        publisher: "Loja 3N",
        released_pt: "21 de nov. de 1994 (PC: 2026)",
        released_en: "Nov 21, 1994 (PC: 2026)",
        released_ms: 785376000000,
        sgdb_query: "Donkey Kong Country",
        download_url: "https://github.com/rya3n/donkey-kong-country-pc/releases/download/v0.1.0-beta.2/Donkey.Kong.Country.exe",
        repo_url: "https://github.com/rya3n/donkey-kong-country-pc",
        release_url: "https://github.com/rya3n/donkey-kong-country-pc/releases/tag/v0.1.0-beta.2",
        folder_name: "Donkey Kong Country",
        exe_name: "Donkey Kong Country.exe",
        download_size: 5_122_560,
        disk_size: 5_122_560,
        genres_pt: "Plataforma, Aventura, Ação",
        genres_en: "Platformer, Adventure, Action",
        short_pt: "King K. Rool e os Kremlings roubaram o estoque de bananas da Ilha Donkey Kong! Encare selvas, minas, recifes e geleiras com Donkey e Diddy Kong nesta edição recompilada nativamente para PC e totalmente traduzida para português.",
        short_en: "King K. Rool and the Kremlings stole the banana hoard from Donkey Kong Island! Brave jungles, mines, reefs, and glaciers with Donkey and Diddy Kong in this natively recompiled PC edition fully translated into Brazilian Portuguese.",
        about_pt: "# A aventura clássica, agora nativa para PC\nUm dos maiores clássicos de plataforma de todos os tempos retorna como um port nativo para Windows. Quando o temido King K. Rool e sua tropa de Kremlings invadem a Ilha Donkey Kong e roubam todo o estoque de bananas, cabe a Donkey Kong e Diddy Kong recuperar o tesouro.\n\nAlterne a qualquer momento entre a força de Donkey Kong e a agilidade de Diddy Kong para superar fases icônicas — das trilhas da selva às corridas alucinantes em carrinhos de mina, cavernas submersas e montanhas congeladas — até o confronto final no convés do Gang-Plank Galleon.\n\n# Principais destaques\nExplore 6 mundos repletos de fases secretas, salas de bônus e as letras K-O-N-G.\nConte com a ajuda dos amigos animais: Rambi, Expresso, Enguarde, Winky e Squawks.\nTrilha sonora lendária e jogabilidade fiel ao Super Nintendo original.\n\n# Edição PC (Recompilado)\nExecutável nativo para Windows x64 recompilado a partir do projeto DKC1Recomp, com tradução completa para Português do Brasil, áudio ajustado, suporte direto a controles DualShock 4 e XInput (Xbox), salvamento local na cabana da Candy e alternância entre tela cheia (F11) e proporção 4:3 ou preencher (F6).\n\n# Requisito para jogar\nO executável não inclui a ROM original. Coloque sua própria cópia sem cabeçalho de Donkey Kong Country (USA) (Rev 1).sfc na pasta do jogo para abrir direto, ou selecione o arquivo na janela do jogo.",
        about_en: "# The Classic Adventure, Now Native on PC\nOne of the greatest platforming classics of all time returns as a native Windows port. When the feared King K. Rool and his Kremling army raid Donkey Kong Island and steal the entire banana hoard, Donkey Kong and Diddy Kong must embark on an island-spanning journey to take it back.\n\nSwap on the fly between Donkey Kong's strength and Diddy Kong's agility across iconic stages — from lush jungle trails to blistering mine cart runs, sunken coral reefs, and icy peaks — all the way to the final showdown aboard Gang-Plank Galleon.\n\n# Key Highlights\nExplore 6 worlds packed with secret stages, bonus rooms, and hidden K-O-N-G letters.\nTeam up with animal buddies: Rambi, Expresso, Enguarde, Winky, and Squawks.\nLegendary soundtrack and gameplay faithful to the original Super Nintendo release.\n\n# PC Edition (Recompiled)\nNative Windows x64 executable recompiled from the public DKC1Recomp project, featuring a complete Brazilian Portuguese translation, tuned audio, direct DualShock 4 and XInput (Xbox) controller support, local saving at Candy's Save Point, and instant fullscreen (F11) and 4:3 / stretch (F6) toggles.\n\n# Requirement\nThe executable does not include the original ROM. Place your own headerless copy of Donkey Kong Country (USA) (Rev 1).sfc in the game folder to launch directly, or select the file in the game window.",
        features_pt: "Um jogador, Port nativo para PC (Windows x64), Suporte completo a controle (Xbox / DualShock 4), Tela cheia e proporção 4:3, Salvamento local, Tradução completa em Português (Brasil)",
        features_en: "Single-player, Native PC port (Windows x64), Full controller support (Xbox / DualShock 4), Fullscreen & 4:3 aspect toggle, Local saves, Full Brazilian Portuguese translation",
        legal_pt: "Port nativo independente para PC baseado no projeto DKC1Recomp (uso não comercial). Donkey Kong Country é marca de Nintendo / Rare.",
        legal_en: "Independent native PC port based on the DKC1Recomp project (non-commercial use). Donkey Kong Country is a trademark of Nintendo / Rare.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 2.0 GHz ou superior\nMemória: 512 MB de RAM\nPlaca de vídeo: Compatível com DirectX / OpenGL\nArmazenamento: 15 MB de espaço disponível\nControle: Teclado, XInput (Xbox) ou DualShock 4",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 2.0 GHz or better\nMemory: 512 MB RAM\nGraphics: DirectX / OpenGL compatible GPU\nStorage: 15 MB available space\nInput: Keyboard, XInput (Xbox), or DualShock 4",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Quad-core 2.5 GHz ou superior\nMemória: 2 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 50 MB de espaço disponível\nControle: DualSense, DualShock 4 ou Controle Xbox",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Quad-core 2.5 GHz or better\nMemory: 2 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 50 MB available space\nInput: DualSense, DualShock 4, or Xbox Controller",
        languages_pt: "Interface e legendas:\nPortuguês (Brasil) — Tradução completa (menus, diálogos, dicas e créditos)\nInglês (original)",
        languages_en: "Interface and subtitles:\nPortuguese (Brazil) — Full translation (menus, dialogues, hints, and credits)\nEnglish (original)",
        controller: "full",
        fallback_wide: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
        fallback_hero: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/cabana-de-salvamento.webp",
        fallback_capsule: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
        screenshots: DKC_SCREENSHOTS,
        is_zip: false,
        auto_fullscreen_class: Some("DkcRev1ExperimentalWindow"),
        auto_fullscreen_title_hint: Some("F11"),
    },
];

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
    local_hero: Option<String>,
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
    launcher(app).dirs.data.join("store3n-cache").join("art-v2.json")
}

fn preview_art_id(slug: &str) -> String {
    format!("_store3n-{slug}")
}

fn local_hero_exists(app: &AppHandle, slug: &str, url: &str) -> bool {
    let prefix = format!("app://art/{}/", preview_art_id(slug));
    let Some(filename) = url.strip_prefix(&prefix) else { return false };
    !filename.is_empty() && launcher(app).dirs.art.join(preview_art_id(slug)).join(filename).is_file()
}

async fn ensure_local_hero(app: &AppHandle, entry: &CatalogEntry, art: &mut ResolvedArt) -> bool {
    if let Some(existing) = art.local_hero.as_deref() {
        if local_hero_exists(app, entry.slug, existing) {
            return false;
        }
        art.local_hero = None;
    }

    let mut urls = Vec::new();
    for u in &art.heroes {
        if !urls.contains(u) {
            urls.push(u.clone());
        }
    }
    if let Some(u) = &art.hero {
        if !urls.contains(u) {
            urls.push(u.clone());
        }
    }
    let fb = entry.fallback_hero.to_string();
    if !urls.contains(&fb) {
        urls.push(fb);
    }

    let preview_id = preview_art_id(entry.slug);
    let dir = launcher(app).dirs.art.join(&preview_id);
    if tokio::fs::create_dir_all(&dir).await.is_err() {
        return false;
    }
    if let Some(filename) = metadata::download(&urls, &dir.join("hero")).await {
        art.local_hero = Some(format!("app://art/{preview_id}/{filename}"));
        return true;
    }
    false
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

static DISK_ART_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn merge_disk_art_sync(path: &Path, slug: &str, art: ResolvedArt) {
    let _guard = DISK_ART_LOCK.lock().unwrap();
    let mut disk = read_disk_art(path);
    disk.insert(slug.to_string(), art);
    write_disk_art(path, &disk);
}

async fn read_disk_art_entry(path: PathBuf, slug: String) -> Option<ResolvedArt> {
    tokio::task::spawn_blocking(move || {
        let _guard = DISK_ART_LOCK.lock().unwrap();
        read_disk_art(&path).remove(&slug)
    })
    .await
    .ok()
    .flatten()
}

async fn merge_disk_art_entry(path: PathBuf, slug: String, art: ResolvedArt) {
    let _ = tokio::task::spawn_blocking(move || {
        merge_disk_art_sync(&path, &slug, art);
    })
    .await;
}

async fn resolve_art(app: &AppHandle, entry: &CatalogEntry) -> ResolvedArt {
    let cached = ART_MEM.lock().unwrap().get(entry.slug).cloned();
    if let Some((at, mut art)) = cached {
        if at.elapsed() < ART_MEM_TTL {
            let hero_ok = art
                .local_hero
                .as_deref()
                .is_some_and(|u| local_hero_exists(app, entry.slug, u));
            if hero_ok {
                return art;
            }
            if ensure_local_hero(app, entry, &mut art).await {
                ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
            }
            return art;
        }
    }

    let path = cache_file(app);
    if let Some(mut art) = read_disk_art_entry(path.clone(), entry.slug.to_string()).await {
        if ensure_local_hero(app, entry, &mut art).await {
            merge_disk_art_entry(path.clone(), entry.slug.to_string(), art.clone()).await;
        }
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

    // Cache the hero locally under `_store3n-<slug>` so the PS5 hero drift,
    // sideways wipe, and scrim tint extraction run with full CORS access.
    ensure_local_hero(app, entry, &mut art).await;

    // Only persist to disk and memory when we actually retrieved SGDB URLs so a temporary
    // offline startup doesn't pin empty fallbacks for 24h.
    let got_any = art.capsule.is_some() || art.hero.is_some() || art.logo.is_some() || art.grid.is_some();
    if got_any {
        merge_disk_art_entry(path, entry.slug.to_string(), art.clone()).await;
        ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
    }
    art
}

/* ------------------------------------------------------------------ */
/* JSON builders                                                       */
/* ------------------------------------------------------------------ */

fn build_item(entry: &CatalogEntry, art: &ResolvedArt, lang: &str) -> Value {
    let pt = is_pt(lang);
    let short = if pt { entry.short_pt } else { entry.short_en };
    let genres = if pt { entry.genres_pt } else { entry.genres_en };
    let released = if pt { entry.released_pt } else { entry.released_en };
    let developer = entry.developers.join(", ");
    let categories: Vec<&str> = genres.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();

    let capsule = art.capsule.as_deref().unwrap_or(entry.fallback_capsule);
    let has_capsule = art.capsule.is_some();
    let hero = art
        .local_hero
        .as_deref()
        .or(art.hero.as_deref())
        .unwrap_or(entry.fallback_hero);
    let header = if art.hero.is_some() {
        art.local_hero
            .as_deref()
            .or(art.header.as_deref())
            .unwrap_or(entry.fallback_wide)
    } else {
        art.header.as_deref().unwrap_or(entry.fallback_wide)
    };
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
        "developer": developer,
        "publisher": entry.publisher,
        "categories": categories,
        "released": released,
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
        "released": if pt { entry.released_pt } else { entry.released_en },
        "comingSoon": false,
        "developers": entry.developers,
        "publishers": [entry.publisher],
        "genres": if pt { entry.genres_pt } else { entry.genres_en },
        "controller": entry.controller,
        "features": if pt { entry.features_pt } else { entry.features_en },
        "legal": if pt { entry.legal_pt } else { entry.legal_en },
        "languages": if pt { entry.languages_pt } else { entry.languages_en },
        "minimum": if pt { entry.minimum_pt } else { entry.minimum_en },
        "recommended": if pt { entry.recommended_pt } else { entry.recommended_en },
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
    let devs_l = entry.developers.join(" ").to_lowercase();
    let platform_aliases = match entry.platform {
        "snes" => "super nintendo snes",
        "n64" => "nintendo 64 n64",
        "xbox360" => "xbox 360 hd xbox360",
        _ => "",
    };
    let slug_alias = match entry.slug {
        "donkey-kong-country" => "dkc",
        "super-mario-world" => "smw",
        "zelda-a-link-to-the-past" => "alttp zelda3",
        "zelda-ocarina-of-time" => "oot soh ship of harkinian",
        "zelda-majoras-mask" => "mm zelda64recomp",
        "mario-kart-64" => "mk64 spaghettikart",
        "star-fox-64" => "sf64 starship",
        "sonic-unleashed" => "unleashedrecomp",
        _ => "",
    };
    let hay = format!(
        "{name_l} {slug_l} {devs_l} {} {platform_aliases} {slug_alias} {} {} {} {}",
        entry.platform.to_lowercase(),
        entry.genres_pt.to_lowercase(),
        entry.genres_en.to_lowercase(),
        entry.short_pt.to_lowercase(),
        entry.short_en.to_lowercase(),
    );

    if q_lower.is_empty() {
        return 0;
    }
    let acronym: String = name_l.split_whitespace().filter_map(|w| w.chars().next()).collect();
    if name_l == q_lower || acronym == q_lower || slug_alias.split_whitespace().any(|a| a == q_lower) {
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
    let arts = futures_util::future::join_all(CATALOG.iter().map(|e| resolve_art(app, e))).await;
    let mut featured = Vec::new();
    let mut snes = Vec::new();
    let mut n64 = Vec::new();
    let mut hd = Vec::new();
    let mut all = Vec::new();
    for (entry, art) in CATALOG.iter().zip(arts.iter()) {
        let item = build_item(entry, art, lang);
        if entry.featured {
            featured.push(item.clone());
        }
        match entry.shelf {
            "snes" => snes.push(item.clone()),
            "n64" => n64.push(item.clone()),
            "hd" => hd.push(item.clone()),
            _ => {}
        }
        all.push(item);
    }
    Ok(json!({
        "featured": featured,
        "snes": snes,
        "n64": n64,
        "hd": hd,
        "all": all,
    }))
}

pub async fn featured(app: &AppHandle, lang: &str) -> Result<Value, String> {
    let entries: Vec<&'static CatalogEntry> = CATALOG.iter().filter(|e| e.featured).collect();
    let arts = futures_util::future::join_all(entries.iter().map(|e| resolve_art(app, e))).await;
    let items: Vec<Value> = entries
        .iter()
        .zip(arts.iter())
        .map(|(e, art)| build_item(e, art, lang))
        .collect();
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

    let arts = futures_util::future::join_all(scored.iter().map(|(_, e)| resolve_art(app, e))).await;
    let items: Vec<Value> = scored
        .iter()
        .zip(arts.iter())
        .map(|((_, e), art)| build_item(e, art, lang))
        .collect();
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
    base_dir: String,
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

fn retry_base_dir(map: &HashMap<String, ActiveDownload>, slug: &str) -> Result<String, String> {
    let cur = map.get(slug).ok_or_else(|| "Download not found.".to_string())?;
    if cur.status != "error" {
        return Err("This game is already downloading.".into());
    }
    if cur.base_dir.trim().is_empty() {
        return Err("Choose where to install it.".into());
    }
    Ok(cur.base_dir.clone())
}

fn is_current_attempt(map: &HashMap<String, ActiveDownload>, slug: &str, cancel: &Arc<AtomicBool>) -> bool {
    map.get(slug).is_some_and(|d| Arc::ptr_eq(&d.cancel, cancel))
}

fn should_cleanup_cancelled(map: &HashMap<String, ActiveDownload>, slug: &str) -> bool {
    !map.contains_key(slug)
}

pub async fn control(app: &AppHandle, slug: &str, action: &str) -> Result<(), String> {
    let clean = slug.trim().trim_start_matches("store3n:");
    match action {
        "cancel" => {
            let removed = DOWNLOADS.lock().unwrap().remove(clean);
            if let Some(d) = removed {
                d.cancel.store(true, Ordering::SeqCst);
                if !d.base_dir.trim().is_empty() {
                    if let Some(entry) = find_entry(clean) {
                        let (install_dir, default_exe_path) = install_target_paths(&d.base_dir, entry);
                        let part_path = if entry.is_zip {
                            install_dir.join(format!("{}.zip.part", entry.slug))
                        } else {
                            default_exe_path.with_extension("exe.part")
                        };
                        let _ = tokio::fs::remove_file(&part_path).await;
                        let _ = tokio::fs::remove_dir(&install_dir).await;
                    }
                }
            }
            emit_downloads(app);
            Ok(())
        }
        "retry" => {
            let base_dir = {
                let map = DOWNLOADS.lock().unwrap();
                retry_base_dir(&map, clean)?
            };
            install(app, clean, &base_dir).await?;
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
                base_dir: base.clone(),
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
    let attempt_id = now_ms();
    tauri::async_runtime::spawn(async move {
        let (install_dir, default_exe_path) = install_target_paths(&base, entry);
        let dir_existed = install_dir.exists();
        let part_path = if entry.is_zip {
            install_dir.join(format!("{}-{attempt_id}.zip.part", entry.slug))
        } else {
            install_dir.join(format!("{}-{attempt_id}.exe.part", entry.slug))
        };
        let res = run_download(&app_bg, entry, &install_dir, &default_exe_path, &part_path, &cancel).await;
        if cancel.load(Ordering::SeqCst) {
            let _ = tokio::fs::remove_file(&part_path).await;
            if !dir_existed && should_cleanup_cancelled(&DOWNLOADS.lock().unwrap(), entry.slug) {
                let _ = tokio::fs::remove_dir(&install_dir).await;
            }
            return;
        }
        match res {
            Ok(()) => {
                let current = {
                    let mut map = DOWNLOADS.lock().unwrap();
                    if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                        d.status = "installing".into();
                        d.phase = "installing".into();
                        d.speed = 0.0;
                        d.eta = 0.0;
                        true
                    } else {
                        false
                    }
                };
                if !current {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return;
                }
                emit_downloads(&app_bg);
                let final_exe = if entry.is_zip {
                    let zip_p = part_path.clone();
                    let dir_p = install_dir.clone();
                    let staging_p = install_dir.with_file_name(format!(".{}-staging-{attempt_id}", entry.folder_name));
                    let expected = entry.exe_name;
                    let cancel_bg = cancel.clone();
                    let extracted = tokio::task::spawn_blocking(move || {
                        let res = extract_zip_into_install(&zip_p, &staging_p, &dir_p, expected, &cancel_bg);
                        let _ = std::fs::remove_dir_all(&staging_p);
                        res
                    })
                    .await
                    .map_err(|e| format!("Extraction failed: {e}"))
                    .and_then(|r| r);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    if cancel.load(Ordering::SeqCst) {
                        if !dir_existed && should_cleanup_cancelled(&DOWNLOADS.lock().unwrap(), entry.slug) {
                            let _ = tokio::fs::remove_dir_all(&install_dir).await;
                        }
                        return;
                    }
                    match extracted {
                        Ok(p) => p,
                        Err(err) => {
                            let updated = {
                                let mut map = DOWNLOADS.lock().unwrap();
                                if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                                    d.status = "error".into();
                                    d.phase = String::new();
                                    d.speed = 0.0;
                                    d.eta = 0.0;
                                    d.error = Some(err.clone());
                                    true
                                } else {
                                    false
                                }
                            };
                            if !updated {
                                return;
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
                            return;
                        }
                    }
                } else {
                    default_exe_path
                };
                if cancel.load(Ordering::SeqCst) {
                    if !dir_existed && should_cleanup_cancelled(&DOWNLOADS.lock().unwrap(), entry.slug) {
                        let _ = tokio::fs::remove_dir_all(&install_dir).await;
                    }
                    return;
                }
                if let Err(err) = register_and_cache_art(&app_bg, entry, &final_exe, &install_dir, false).await {
                    let updated = {
                        let mut map = DOWNLOADS.lock().unwrap();
                        if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                            d.status = "error".into();
                            d.phase = String::new();
                            d.speed = 0.0;
                            d.eta = 0.0;
                            d.error = Some(err.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if updated {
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
                    return;
                }
                let removed = {
                    let mut map = DOWNLOADS.lock().unwrap();
                    if is_current_attempt(&map, entry.slug, &cancel) {
                        map.remove(entry.slug);
                        true
                    } else {
                        false
                    }
                };
                if !removed {
                    return;
                }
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
                let updated = {
                    let mut map = DOWNLOADS.lock().unwrap();
                    if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                        d.status = "error".into();
                        d.phase = String::new();
                        d.speed = 0.0;
                        d.eta = 0.0;
                        d.error = Some(err.clone());
                        true
                    } else {
                        false
                    }
                };
                if !updated {
                    return;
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
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    tokio::fs::create_dir_all(install_dir)
        .await
        .map_err(|e| format!("Could not create install folder: {e}"))?;

    let mut res = tokio::time::timeout(
        Duration::from_secs(25),
        metadata::client().get(entry.download_url).send(),
    )
    .await
    .map_err(|_| "Network connection timed out.".to_string())?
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

    if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, cancel)) {
        d.phase = String::new();
        d.total = total;
    }
    emit_downloads(app);

    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(file);
            let _ = tokio::fs::remove_file(part_path).await;
            return Ok(());
        }
        let next = tokio::time::timeout(Duration::from_secs(45), res.chunk())
            .await
            .map_err(|_| "Download timed out waiting for data.".to_string())?
            .map_err(|e| format!("Download interrupted: {e}"))?;
        let Some(chunk) = next else { break };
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
            if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, cancel)) {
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

    if !entry.is_zip {
        if exe_path.exists() {
            let _ = tokio::fs::remove_file(exe_path).await;
        }
        tokio::fs::rename(part_path, exe_path)
            .await
            .map_err(|e| format!("Could not finalize executable: {e}"))?;
    }

    if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, cancel)) {
        d.done = done;
        d.total = done;
        d.speed = 0.0;
        d.eta = 0.0;
    }
    emit_downloads(app);
    Ok(())
}

fn dir_size(dir: &Path) -> u64 {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let mut total = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    for entry in rd.flatten() {
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                continue;
            }
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(dir_size(&path));
            }
        }
    }
    total
}

fn collect_exes(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>) {
    if depth > 2 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                out.push((path, meta.len()));
            }
        } else if meta.is_dir() {
            collect_exes(&path, depth + 1, out);
        }
    }
}

const MAX_ZIP_ENTRIES: usize = 20_000;
const MAX_ZIP_BYTES: u64 = 8 * 1024 * 1024 * 1024;

fn copy_dir_overlay(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("Could not create directory: {e}"))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("Could not read staging directory: {e}"))? {
        let entry = entry.map_err(|e| format!("Could not read directory entry: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry.file_type().map_err(|e| format!("Could not inspect entry: {e}"))?;
        if ty.is_dir() {
            copy_dir_overlay(&from, &to)?;
        } else if ty.is_file() {
            if to.exists() {
                let _ = std::fs::remove_file(&to);
            }
            if std::fs::rename(&from, &to).is_err() {
                std::fs::copy(&from, &to).map_err(|e| format!("Could not move extracted file: {e}"))?;
            }
        }
    }
    Ok(())
}

fn extract_zip_into_install(
    zip_path: &Path,
    staging_dir: &Path,
    install_dir: &Path,
    expected_exe: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let _ = std::fs::remove_dir_all(staging_dir);
    extract_zip_and_locate_exe_with_cancel(zip_path, staging_dir, expected_exe, cancel)?;
    if cancel.load(Ordering::SeqCst) {
        return Err("Cancelled.".into());
    }
    copy_dir_overlay(staging_dir, install_dir)?;
    let mut exes = Vec::new();
    collect_exes(install_dir, 0, &mut exes);
    if let Some((exact, _)) = exes.iter().find(|(p, _)| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(expected_exe))
    }) {
        return Ok(exact.clone());
    }
    exes.into_iter()
        .filter(|(p, _)| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            !name.starts_with("unins") && !name.starts_with("vcredist") && !name.starts_with("dxsetup") && !name.starts_with("crash")
        })
        .max_by_key(|(_, sz)| *sz)
        .map(|(p, _)| p)
        .ok_or_else(|| "No executable found inside downloaded archive.".to_string())
}

#[cfg(test)]
fn extract_zip_and_locate_exe(zip_path: &Path, install_dir: &Path, expected_exe: &str) -> Result<PathBuf, String> {
    extract_zip_and_locate_exe_with_cancel(zip_path, install_dir, expected_exe, &AtomicBool::new(false))
}

fn extract_zip_and_locate_exe_with_cancel(
    zip_path: &Path,
    install_dir: &Path,
    expected_exe: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    use std::io::Read;
    use std::path::Component;
    let file = std::fs::File::open(zip_path).map_err(|e| format!("Could not open downloaded archive: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid ZIP archive: {e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err("Archive contains too many files.".into());
    }

    // Check if all safe file entries live under a single top-level wrapper folder.
    let mut common_root: Option<String> = None;
    let mut single_wrapper = true;
    let mut saw_file = false;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else { continue };
        if entry.is_dir() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else { continue };
        let comps: Vec<Component<'_>> = enclosed.components().collect();
        if comps.len() < 2 {
            single_wrapper = false;
            break;
        }
        let first = comps[0].as_os_str().to_string_lossy().to_string();
        match &common_root {
            None => common_root = Some(first),
            Some(existing) if existing != &first => {
                single_wrapper = false;
                break;
            }
            Some(_) => {}
        }
        saw_file = true;
    }
    let strip_root = single_wrapper && saw_file;

    std::fs::create_dir_all(install_dir).map_err(|e| format!("Could not create install folder: {e}"))?;
    let mut total_written = 0u64;
    for i in 0..archive.len() {
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelled.".into());
        }
        let mut entry = archive.by_index(i).map_err(|e| format!("Could not read archive entry: {e}"))?;
        let Some(enclosed) = entry.enclosed_name() else {
            // Skip any path-traversal or absolute entries.
            continue;
        };
        let rel = if strip_root {
            let mut comps = enclosed.components();
            comps.next();
            let stripped = comps.as_path();
            if stripped.as_os_str().is_empty() {
                continue;
            }
            stripped.to_path_buf()
        } else {
            enclosed
        };
        let out_path = install_dir.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| format!("Could not create directory: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("Could not create parent directory: {e}"))?;
            }
            let remaining = MAX_ZIP_BYTES.saturating_sub(total_written);
            if remaining == 0 {
                return Err("Extracted archive exceeds size limit.".into());
            }
            let mut out_file = std::fs::File::create(&out_path).map_err(|e| format!("Could not extract file: {e}"))?;
            let copied = std::io::copy(&mut (&mut entry).take(remaining.saturating_add(1)), &mut out_file)
                .map_err(|e| format!("Could not write extracted file: {e}"))?;
            total_written = total_written.saturating_add(copied);
            if total_written > MAX_ZIP_BYTES {
                return Err("Extracted archive exceeds size limit.".into());
            }
        }
    }

    let mut exes = Vec::new();
    collect_exes(install_dir, 0, &mut exes);
    if let Some((exact, _)) = exes.iter().find(|(p, _)| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(expected_exe))
    }) {
        return Ok(exact.clone());
    }
    let fallback = exes
        .into_iter()
        .filter(|(p, _)| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            !name.starts_with("unins")
                && !name.starts_with("vcredist")
                && !name.starts_with("dxsetup")
                && !name.starts_with("crash")
        })
        .max_by_key(|(_, sz)| *sz)
        .map(|(p, _)| p);
    fallback.ok_or_else(|| "No executable found inside downloaded archive.".to_string())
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

    let game = register_and_cache_art(app, entry, &path, &install_dir, true).await?;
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

fn reuse_preview_hero(preview_dir: &Path, dest_dir: &Path, art_map: &mut serde_json::Map<String, Value>) {
    let Ok(entries) = std::fs::read_dir(preview_dir) else { return };
    let Some(src) = entries
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_stem().and_then(|s| s.to_str()) == Some("hero"))
    else {
        return;
    };
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
    for key in ["hero", "banner"] {
        if art_map.contains_key(key) {
            continue;
        }
        let name = format!("{key}.{ext}");
        if std::fs::copy(&src, dest_dir.join(&name)).is_ok() {
            art_map.insert(key.into(), json!(name));
        }
    }
}

async fn register_and_cache_art(
    app: &AppHandle,
    entry: &'static CatalogEntry,
    exe_path: &Path,
    install_dir: &Path,
    linked_local: bool,
) -> Result<Value, String> {
    let id = lib_id(entry.slug);
    let exe_str = exe_path.to_string_lossy().to_string();
    let dir_str = install_dir.to_string_lossy().to_string();
    let size_on_disk = if entry.is_zip && !linked_local {
        let dir_for_size = install_dir.to_path_buf();
        let s = tauri::async_runtime::spawn_blocking(move || dir_size(&dir_for_size))
            .await
            .unwrap_or(0);
        if s > 0 { s } else { entry.disk_size }
    } else {
        std::fs::metadata(exe_path).map(|m| m.len()).unwrap_or(entry.disk_size)
    };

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
        let is_custom = existing_custom.get(k).and_then(Value::as_bool) == Some(true);
        if let Some(v) = existing_art.get(k) {
            let exists_on_disk = v
                .as_str()
                .map(|f| !f.is_empty() && art_dir.join(f).is_file())
                .unwrap_or(false);
            if is_custom || exists_on_disk {
                art_map.insert(k.into(), v.clone());
            }
        }
    }

    // Reuse locally cached preview hero for both hero and banner in <1 ms (zero network wait).
    let preview_dir = launcher(app).dirs.art.join(preview_art_id(entry.slug));
    reuse_preview_hero(&preview_dir, &art_dir, &mut art_map);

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
        "developer": entry.developers.join(", "),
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
            obj.insert("linkedLocal".into(), json!(linked_local));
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
                "linkedLocal": linked_local,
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

    // Download remaining SteamGridDB artwork in the background without delaying the Play button.
    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        cache_missing_art_bg(app_bg, entry).await;
    });

    Ok(saved_game)
}

async fn cache_missing_art_bg(app: AppHandle, entry: &'static CatalogEntry) {
    let id = lib_id(entry.slug);
    let Some(prev) = library::find(&app, &id) else { return };
    let art_dir = library::art_path(&app, &id);

    let custom = prev
        .get("customArt")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let existing_art = prev
        .get("art")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let has_slot = |k: &str| {
        if custom.get(k).and_then(Value::as_bool) == Some(true) {
            return true;
        }
        existing_art
            .get(k)
            .and_then(Value::as_str)
            .map(|f| !f.is_empty() && art_dir.join(f).is_file())
            .unwrap_or(false)
    };

    let need_hero = !has_slot("hero");
    let need_logo = !has_slot("logo");
    let need_capsule = !has_slot("capsule");
    let need_banner = !has_slot("banner");
    let need_grid = !has_slot("grid");
    if !(need_hero || need_logo || need_capsule || need_banner || need_grid) {
        return;
    }

    let resolved_art = resolve_art(&app, entry).await;
    let _ = tokio::fs::create_dir_all(&art_dir).await;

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

    let grab = |k: &'static str, urls: Vec<String>, needed: bool| {
        let dest = art_dir.join(k);
        async move {
            if !needed || urls.is_empty() {
                return (k, None);
            }
            (k, metadata::download(&urls, &dest).await)
        }
    };

    let (r_hero, r_logo, r_cap, r_grid) = tokio::join!(
        grab("hero", hero_urls.clone(), need_hero),
        grab("logo", logo_urls, need_logo),
        grab("capsule", capsule_urls, need_capsule),
        grab("grid", grid_urls, need_grid),
    );

    let mut additions = serde_json::Map::new();
    for (k, file) in [r_hero, r_logo, r_cap, r_grid] {
        if let Some(f) = file {
            additions.insert(k.into(), json!(f));
        }
    }

    // Copy hero locally to banner to avoid downloading the same image twice.
    if need_banner {
        let hero_file = additions
            .get("hero")
            .and_then(Value::as_str)
            .or_else(|| existing_art.get("hero").and_then(Value::as_str))
            .map(str::to_string);
        let mut copied = false;
        if let Some(hf) = hero_file {
            let src = art_dir.join(&hf);
            if src.is_file() {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
                let bname = format!("banner.{ext}");
                if tokio::fs::copy(&src, art_dir.join(&bname)).await.is_ok() {
                    additions.insert("banner".into(), json!(bname));
                    copied = true;
                }
            }
        }
        if !copied {
            if let Some(f) = metadata::download(&hero_urls, &art_dir.join("banner")).await {
                additions.insert("banner".into(), json!(f));
            }
        }
    }

    if additions.is_empty() {
        return;
    }

    let updated = {
        let l = launcher(&app);
        let mut lib = l.library.lock().unwrap();
        let Some(games) = lib.data["games"].as_array_mut() else { return };
        let Some(existing) = games.iter_mut().find(|g| g["id"].as_str() == Some(&id)) else { return };
        let Some(obj) = existing.as_object_mut() else { return };
        let custom_now = obj.get("customArt").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut art_now = obj.get("art").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut changed = false;
        for (k, v) in additions {
            if custom_now.get(&k).and_then(Value::as_bool) != Some(true) {
                art_now.insert(k, v);
                changed = true;
            }
        }
        if changed {
            obj.insert("art".into(), Value::Object(art_now));
            obj.insert("artVersion".into(), json!(now_ms()));
        }
        changed
    };

    if updated {
        library::bump_version(&app);
        let _ = launcher(&app).library.lock().unwrap().save();
        library::publish(&app, true);
    }
}

fn auto_fullscreen_spec(game: &Value) -> Option<(&'static str, Option<&'static str>)> {
    if game["source"].as_str() != Some("store3n") {
        return None;
    }
    let slug = game["store3nSlug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| game["id"].as_str().and_then(|id| id.strip_prefix("store3n-")))?;
    let entry = find_entry(slug)?;
    let class = entry.auto_fullscreen_class?;
    Some((class, entry.auto_fullscreen_title_hint))
}

/// For Loja 3N games that launch windowed and support native F11 borderless fullscreen
/// (such as Donkey Kong Country), wait until the main game window is ready and post VK_F11
/// once (guarded by `winapi::has_caption` so it never toggles fullscreen off).
pub fn maybe_auto_fullscreen(game: &Value) {
    let Some((class, title_hint)) = auto_fullscreen_spec(game) else { return };
    tauri::async_runtime::spawn(async move {
        const VK_F11: u32 = 0x7A;
        let started = Instant::now();
        let mut seen_window = false;
        loop {
            if started.elapsed() >= Duration::from_secs(60) {
                break;
            }
            let h = winapi::find_window_by_class(class);
            if h == 0 {
                if seen_window || started.elapsed() >= Duration::from_secs(15) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            seen_window = true;
            if !winapi::is_visible(h) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            if let Some(hint) = title_hint {
                if !winapi::window_text(h).contains(hint) {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    continue;
                }
            }
            if !winapi::has_caption(h) {
                break;
            }
            // Brief grace period so the game's message loop is pumping after UpdateControlsTitle().
            tokio::time::sleep(Duration::from_millis(100)).await;
            for _ in 0..4 {
                if !winapi::is_window(h) || !winapi::has_caption(h) {
                    break;
                }
                let _ = winapi::post_key_down(h, VK_F11);
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            if winapi::is_window(h) && !winapi::has_caption(h) {
                winapi::allow_set_foreground(h);
            }
            break;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_donkey_kong_country_with_public_urls_and_real_screenshots() {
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
        assert_eq!(entry.screenshots.len(), 6);
        assert!(entry
            .screenshots
            .iter()
            .all(|(full, thumb)| full.starts_with("https://mario.wiki.gallery/images/") && full == thumb));
        assert_eq!(lib_id(entry.slug), "store3n-donkey-kong-country");
        assert_eq!(store_appid(entry.slug), "store3n:donkey-kong-country");
    }

    #[test]
    fn search_matches_name_acronym_platform_and_developer() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        assert!(search_score(dkc, "donkey") >= 60);
        assert!(search_score(dkc, "dkc") >= 40);
        assert!(search_score(dkc, "snes") > 0);
        assert!(search_score(dkc, "super nintendo") > 0);
        assert!(search_score(dkc, "rare") > 0);
        assert_eq!(search_score(dkc, "elden ring"), 0);
    }

    #[test]
    fn build_item_and_product_prefer_local_hero_and_expose_full_store_cards() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        let fallback = ResolvedArt::default();
        let item_pt = build_item(dkc, &fallback, "brazilian");
        assert_eq!(item_pt["source"], "store3n");
        assert_eq!(item_pt["appid"], "store3n:donkey-kong-country");
        assert_eq!(item_pt["art"]["hasCapsule"], false);
        assert_eq!(item_pt["art"]["header"], dkc.fallback_wide);
        assert_eq!(item_pt["art"]["hero"], dkc.fallback_hero);
        assert_eq!(item_pt["screenshots"].as_array().unwrap().len(), 6);
        assert!(item_pt["short"].as_str().unwrap().contains("King K. Rool"));

        let prod_pt = build_product(dkc, &fallback, "brazilian");
        for field in [
            "about",
            "developers",
            "publishers",
            "released",
            "genres",
            "controller",
            "features",
            "minimum",
            "recommended",
            "languages",
            "legal",
        ] {
            assert!(prod_pt.get(field).is_some(), "missing field {field}");
        }
        assert!(prod_pt["about"].as_str().unwrap().contains("# A aventura clássica"));
        assert!(prod_pt["minimum"].as_str().unwrap().contains("# Mínimos"));
        assert!(prod_pt["recommended"].as_str().unwrap().contains("# Recomendados"));
        assert!(prod_pt["languages"].as_str().unwrap().contains("Português (Brasil)"));
        assert!(prod_pt["features"].as_str().unwrap().contains("Um jogador"));
        assert!(prod_pt["legal"].as_str().unwrap().contains("DKC1Recomp"));

        let sgdb = ResolvedArt {
            capsule: Some("https://cdn2.steamgriddb.com/grid/dkc.png".into()),
            hero: Some("https://cdn2.steamgriddb.com/hero/dkc.jpg".into()),
            local_hero: Some("app://art/_store3n-donkey-kong-country/hero.jpg".into()),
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
        assert_eq!(
            prod_en["item"]["art"]["hero"],
            "app://art/_store3n-donkey-kong-country/hero.jpg"
        );
        assert_eq!(
            prod_en["item"]["art"]["main"],
            "app://art/_store3n-donkey-kong-country/hero.jpg"
        );
        assert!(prod_en["about"].as_str().unwrap().contains("# The Classic Adventure"));
        assert!(prod_en["minimum"].as_str().unwrap().contains("# Minimum"));
        assert!(prod_en["recommended"].as_str().unwrap().contains("# Recommended"));
        assert!(prod_en["languages"].as_str().unwrap().contains("Portuguese (Brazil)"));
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
            base_dir: r"D:\3N Games".into(),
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

    #[test]
    fn retry_base_dir_allows_only_failed_downloads_with_folder() {
        let make = |status: &str, base_dir: &str| ActiveDownload {
            slug: "donkey-kong-country".into(),
            name: "Donkey Kong Country".into(),
            base_dir: base_dir.into(),
            status: status.into(),
            phase: String::new(),
            done: 0,
            total: 4096,
            speed: 0.0,
            eta: 0.0,
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut map = HashMap::new();
        assert!(retry_base_dir(&map, "donkey-kong-country").is_err());

        map.insert("donkey-kong-country".into(), make("downloading", r"D:\3N Games"));
        assert!(retry_base_dir(&map, "donkey-kong-country").is_err());

        map.insert("donkey-kong-country".into(), make("error", "   "));
        assert!(retry_base_dir(&map, "donkey-kong-country").is_err());

        map.insert("donkey-kong-country".into(), make("error", r"D:\3N Games"));
        assert_eq!(retry_base_dir(&map, "donkey-kong-country").unwrap(), r"D:\3N Games");
    }

    #[test]
    fn reuse_preview_hero_copies_local_file_for_hero_and_banner_only_when_missing() {
        let base = std::env::temp_dir().join(format!("3n-store3n-test-{}", now_ms()));
        let preview = base.join("preview");
        let dest = base.join("dest");
        std::fs::create_dir_all(&preview).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(preview.join("hero.jpg"), b"fake-jpeg").unwrap();

        let mut art_map = serde_json::Map::new();
        reuse_preview_hero(&preview, &dest, &mut art_map);
        assert_eq!(art_map.get("hero").and_then(Value::as_str), Some("hero.jpg"));
        assert_eq!(art_map.get("banner").and_then(Value::as_str), Some("banner.jpg"));
        assert!(dest.join("hero.jpg").is_file());
        assert!(dest.join("banner.jpg").is_file());

        let mut existing = serde_json::Map::new();
        existing.insert("hero".into(), json!("custom-hero.png"));
        let dest2 = base.join("dest2");
        std::fs::create_dir_all(&dest2).unwrap();
        reuse_preview_hero(&preview, &dest2, &mut existing);
        assert_eq!(existing.get("hero").and_then(Value::as_str), Some("custom-hero.png"));
        assert_eq!(existing.get("banner").and_then(Value::as_str), Some("banner.jpg"));
        assert!(!dest2.join("hero.jpg").exists());
        assert!(dest2.join("banner.jpg").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn auto_fullscreen_spec_matches_dkc_only() {
        let dkc_by_slug = json!({
            "id": "custom-id",
            "source": "store3n",
            "store3nSlug": "donkey-kong-country",
        });
        assert_eq!(
            auto_fullscreen_spec(&dkc_by_slug),
            Some(("DkcRev1ExperimentalWindow", Some("F11")))
        );

        let dkc_by_id = json!({
            "id": "store3n-donkey-kong-country",
            "source": "store3n",
        });
        assert_eq!(
            auto_fullscreen_spec(&dkc_by_id),
            Some(("DkcRev1ExperimentalWindow", Some("F11")))
        );

        assert_eq!(auto_fullscreen_spec(&json!({ "id": "steam-123", "source": "steam" })), None);
        assert_eq!(auto_fullscreen_spec(&json!({ "id": "epic-abc", "source": "epic" })), None);
        assert_eq!(
            auto_fullscreen_spec(&json!({ "id": "store3n-other", "source": "store3n", "store3nSlug": "other" })),
            None
        );
    }

    #[test]
    fn catalog_entries_have_valid_public_urls_and_shelves() {
        assert!(!CATALOG.is_empty());
        assert!(find_entry("donkey-kong-country").is_some());
        assert_eq!(CATALOG.len(), 1);
        let allowed_hosts = [
            "https://mario.wiki.gallery/",
            "https://raw.githubusercontent.com/",
        ];
        for e in CATALOG {
            assert!(["snes", "n64", "hd"].contains(&e.shelf), "invalid shelf {}", e.shelf);
            assert!(e.download_url.starts_with("https://"), "bad download_url for {}", e.slug);
            assert!(e.repo_url.starts_with("https://github.com/rya3n/"), "bad repo_url for {}", e.slug);
            assert!(e.release_url.starts_with("https://github.com/rya3n/"), "bad release_url for {}", e.slug);
            assert!(e.fallback_wide.starts_with("https://"), "bad fallback_wide for {}", e.slug);
            assert!(e.fallback_hero.starts_with("https://"), "bad fallback_hero for {}", e.slug);
            assert!(e.fallback_capsule.starts_with("https://"), "bad fallback_capsule for {}", e.slug);
            assert!(!e.screenshots.is_empty(), "no screenshots for {}", e.slug);
            for (full, thumb) in e.screenshots {
                assert!(allowed_hosts.iter().any(|h| full.starts_with(h)), "disallowed screenshot host: {full}");
                assert_eq!(full, thumb);
            }
        }
    }

    #[test]
    fn extract_zip_and_locate_exe_strips_single_wrapper_and_blocks_traversal() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("3n-zip-test-{}", now_ms()));
        let install_dir = base.join("install");
        let zip_path = base.join("test.zip");
        std::fs::create_dir_all(&base).unwrap();

        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("SoH-Wrapper/soh.exe", opts).unwrap();
            zw.write_all(b"MZ-fake-exe").unwrap();
            zw.start_file("SoH-Wrapper/readme.txt", opts).unwrap();
            zw.write_all(b"hello").unwrap();
            zw.start_file("../evil.txt", opts).unwrap();
            zw.write_all(b"nope").unwrap();
            zw.finish().unwrap();
        }

        let found = extract_zip_and_locate_exe(&zip_path, &install_dir, "soh.exe").unwrap();
        assert_eq!(found, install_dir.join("soh.exe"));
        assert!(install_dir.join("soh.exe").is_file());
        assert!(install_dir.join("readme.txt").is_file());
        assert!(!base.join("evil.txt").exists());
        assert!(!install_dir.join("SoH-Wrapper").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn merge_disk_art_preserves_other_entries_on_parallel_writes() {
        let base = std::env::temp_dir().join(format!("3n-art-merge-test-{}", now_ms()));
        let path = base.join("art-v2.json");
        let a1 = ResolvedArt {
            hero: Some("https://example.com/a.jpg".into()),
            ..Default::default()
        };
        let a2 = ResolvedArt {
            hero: Some("https://example.com/b.jpg".into()),
            ..Default::default()
        };
        merge_disk_art_sync(&path, "game-a", a1);
        merge_disk_art_sync(&path, "game-b", a2);

        let loaded = read_disk_art(&path);
        assert_eq!(loaded.get("game-a").and_then(|a| a.hero.as_deref()), Some("https://example.com/a.jpg"));
        assert_eq!(loaded.get("game-b").and_then(|a| a.hero.as_deref()), Some("https://example.com/b.jpg"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_zip_aborts_immediately_when_cancelled() {
        let base = std::env::temp_dir().join(format!("3n-zip-cancel-test-{}", now_ms()));
        std::fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("test.zip");
        let install_dir = base.join("out");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("game.exe", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"MZ").unwrap();
            zw.finish().unwrap();
        }
        let cancel = AtomicBool::new(true);
        let res = extract_zip_and_locate_exe_with_cancel(&zip_path, &install_dir, "game.exe", &cancel);
        assert!(res.is_err());
        assert!(!install_dir.join("game.exe").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
