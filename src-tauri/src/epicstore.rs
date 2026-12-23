//! Epic Games Store catalog from Epic's official public Akamai JSON endpoints:
//! no sign-in, no API key, no Cloudflare challenge, no user tokens.
//!
//!  - store-site-backend-static-ipv4.ak.epicgames.com/storefrontLayout:
//!    featured hero carousel, discounts, top sellers, most played, trending,
//!    new releases, free-to-play, exclusives, coming soon, recently updated
//!  - store-site-backend-static-ipv4.ak.epicgames.com/freeGamesPromotions:
//!    weekly free games and upcoming mystery offers
//!  - store-content-ipv4.ak.epicgames.com/api/{locale}/content/products/{slug}:
//!    game details (about, logo, screenshots, Windows requirements, languages)
//!
//! Images stream directly from Epic's CDN in WebView2 (nothing written to the
//! artwork folder). Shelves are cached in memory for 15 minutes and on disk for
//! 2 hours; in-memory caches are dropped during in-game sleep via `trim_cache()`.

use crate::util::tidy_name;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tauri::AppHandle;

const STOREFRONT_URL: &str = "https://store-site-backend-static-ipv4.ak.epicgames.com/storefrontLayout";
const FREE_GAMES_URL: &str = "https://store-site-backend-static-ipv4.ak.epicgames.com/freeGamesPromotions";
const PRODUCT_CMS_URL: &str = "https://store-content-ipv4.ak.epicgames.com/api";

const MEM_TTL: Duration = Duration::from_secs(15 * 60);
const DISK_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const PRODUCT_CACHE_CAP: usize = 64;

#[derive(Clone)]
struct ShelvesData {
    shelves: Value,
    all_items: Vec<Value>,
}

static SHELVES_MEM: LazyLock<Mutex<Option<(String, Instant, ShelvesData)>>> = LazyLock::new(|| Mutex::new(None));
static PRODUCT_MEM: LazyLock<Mutex<HashMap<String, (Instant, Value)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Drop in-memory caches during in-game sleep to minimize RAM usage.
pub fn trim_cache() {
    *SHELVES_MEM.lock().unwrap() = None;
    let mut p = PRODUCT_MEM.lock().unwrap();
    p.clear();
    p.shrink_to_fit();
}

fn locale_for(lang: &str) -> &'static str {
    match lang {
        "pt" | "brazilian" => "pt-BR",
        "de" | "german" => "de",
        "es" | "spanish" => "es-ES",
        "fr" | "french" => "fr",
        "ru" | "russian" => "ru",
        "zh" | "schinese" => "zh-CN",
        _ => "en-US",
    }
}

fn cache_dir(app: &AppHandle) -> PathBuf {
    crate::launcher(app).dirs.data.join("epicstore-cache")
}

fn read_disk_cache(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let age = SystemTime::now().duration_since(modified).ok()?;
    if age >= DISK_TTL {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_disk_cache(path: &Path, val: &Value) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(val) {
        let _ = crate::util::atomic_write(path, bytes);
    }
}

fn today_ymd() -> String {
    let Ok(dur) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else { return String::new() };
    let days = (dur.as_secs() / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn https_url(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else if trimmed.starts_with("//") {
        Some(format!("https:{trimmed}"))
    } else {
        None
    }
}

/// Applies Epic Akamai CDN's hot-cached resize presets (`360×480` tall, `854×480` wide)
/// so store covers load ~20–50× faster. Never call on transparent PNG logos or full heroes.
fn resize_epic_img(url: &str, w: u32, h: u32) -> String {
    if url.is_empty()
        || url.contains("resize=")
        || !(url.starts_with("https://cdn1.epicgames.com/") || url.starts_with("https://cdn2.unrealengine.com/"))
    {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}resize=1&w={w}&h={h}&quality=medium")
}

fn str_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v[k].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn clean_slug(raw: &str) -> String {
    let orig = raw.trim();
    let s = orig.split(['?', '#']).next().unwrap_or(orig);
    let lower_s = s.to_ascii_lowercase();
    let had_abs = orig.starts_with('/') || lower_s.starts_with("http://") || lower_s.starts_with("https://");
    let s = if let Some(rest) = s
        .strip_prefix("https://store.epicgames.com")
        .or_else(|| s.strip_prefix("http://store.epicgames.com"))
    {
        rest
    } else if lower_s.starts_with("http://") || lower_s.starts_with("https://") {
        return String::new();
    } else {
        s
    };
    let mut s = s.trim_start_matches('/');
    // Strip optional locale prefix such as "pt-BR/" or "en-US/" or "fr/".
    if let Some((first, rest)) = s.split_once('/') {
        let is_locale = (first.len() == 2 && first.chars().all(|c| c.is_ascii_alphabetic()))
            || first.split_once('-').is_some_and(|(l, r)| {
                l.len() == 2
                    && l.chars().all(|c| c.is_ascii_alphabetic())
                    && (2..=4).contains(&r.len())
                    && r.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if is_locale {
            s = rest;
        }
    }
    let had_product_prefix = s.starts_with("p/") || s.starts_with("bundles/") || s.starts_with("product/");
    if had_abs && !had_product_prefix {
        return String::new();
    }
    let s = s
        .strip_prefix("p/")
        .or_else(|| s.strip_prefix("bundles/"))
        .or_else(|| s.strip_prefix("product/"))
        .unwrap_or(s);
    let s = s.strip_suffix("/home").unwrap_or(s);
    let s = s.trim_matches('/');
    let s = s.split('/').next().unwrap_or(s);
    if !s.is_empty() && s != "[]" && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') {
        s.to_ascii_lowercase()
    } else {
        String::new()
    }
}

fn is_bundle_link(raw: &str) -> bool {
    let s = raw.trim().trim_start_matches('/');
    s.starts_with("bundles/")
}

fn store_url_for(locale: &str, slug: &str, is_bundle: bool) -> String {
    let loc = locale.to_ascii_lowercase();
    if slug.is_empty() {
        format!("https://store.epicgames.com/{loc}/")
    } else if is_bundle {
        format!("https://store.epicgames.com/{loc}/bundles/{slug}")
    } else {
        format!("https://store.epicgames.com/{loc}/p/{slug}")
    }
}

fn extract_slug(offer: &Value) -> (String, bool) {
    let mut is_bundle = matches!(str_of(offer, "offerType"), Some("BUNDLE"));
    if let Some(arr) = offer["catalogNs"]["mappings"].as_array() {
        if let Some(m) = arr.iter().find(|x| str_of(x, "pageType") == Some("productHome")).or_else(|| arr.first()) {
            if let Some(s) = str_of(m, "pageSlug") {
                let cs = clean_slug(s);
                if !cs.is_empty() {
                    return (cs, is_bundle);
                }
            }
        }
    }
    if let Some(arr) = offer["offerMappings"].as_array() {
        if let Some(m) = arr.iter().find(|x| str_of(x, "pageType") == Some("productHome")).or_else(|| arr.first()) {
            if let Some(s) = str_of(m, "pageSlug") {
                let cs = clean_slug(s);
                if !cs.is_empty() {
                    return (cs, is_bundle);
                }
            }
        }
    }
    if let Some(s) = str_of(offer, "productSlug") {
        if is_bundle_link(s) {
            is_bundle = true;
        }
        let cs = clean_slug(s);
        if !cs.is_empty() {
            return (cs, is_bundle);
        }
    }
    if let Some(s) = str_of(offer, "urlSlug") {
        let cs = clean_slug(s);
        if !cs.is_empty() {
            return (cs, is_bundle);
        }
    }
    (String::new(), is_bundle)
}

fn find_key_image(images: &[Value], types: &[&str]) -> Option<String> {
    for want in types {
        if let Some(u) = images
            .iter()
            .find(|img| img["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(want)))
            .and_then(|img| img["url"].as_str())
            .and_then(https_url)
        {
            return Some(u);
        }
    }
    None
}

fn collect_screenshots(images: &[Value]) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for kind in ["GalleryImage", "featuredMedia"] {
        for img in images {
            if !img["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(kind)) {
                continue;
            }
            let Some(u) = img["url"].as_str().and_then(https_url) else { continue };
            if seen.insert(u.clone()) {
                out.push(json!({ "thumb": resize_epic_img(&u, 854, 480), "full": u }));
            }
            if out.len() >= 12 {
                return out;
            }
        }
    }
    out
}

fn parse_price(offer: &Value) -> Value {
    let tp = &offer["price"]["totalPrice"];
    if !tp.is_object() {
        return Value::Null;
    }
    let disc_price = tp["discountPrice"].as_i64().unwrap_or(-1);
    let orig_price = tp["originalPrice"].as_i64().unwrap_or(-1);
    let discount = tp["discount"].as_i64().unwrap_or(0);
    let fmt_orig = str_of(&tp["fmtPrice"], "originalPrice").map(str::to_string);
    let fmt_final = str_of(&tp["fmtPrice"], "discountPrice").map(str::to_string);

    if disc_price == 0 && orig_price == 0 {
        return json!({ "free": true });
    }
    if disc_price == 0 && orig_price > 0 {
        return json!({
            "free": true,
            "original": fmt_orig,
            "discount": 100
        });
    }
    if discount > 0 && orig_price > 0 {
        let pct = ((discount as f64 / orig_price as f64) * 100.0).round() as i64;
        return json!({
            "final": fmt_final,
            "original": fmt_orig,
            "discount": pct.clamp(1, 99)
        });
    }
    if let Some(fin) = fmt_final.filter(|s| s != "0") {
        return json!({
            "final": fin,
            "discount": 0
        });
    }
    Value::Null
}

fn is_pure_addon(offer: &Value) -> bool {
    matches!(
        str_of(offer, "offerType"),
        Some("ADD_ON" | "VIRTUAL_CURRENCY" | "CONSUMABLE" | "DLC" | "SEASON_PASS")
    )
}

fn parse_offer(offer: &Value, locale: &str, force_coming_soon: bool, allow_other_types: bool) -> Option<Value> {
    if !allow_other_types && is_pure_addon(offer) {
        return None;
    }
    let id = str_of(offer, "id")?;
    let title = tidy_name(str_of(offer, "title")?);
    if title.is_empty() {
        return None;
    }
    let namespace = str_of(offer, "namespace").unwrap_or("");
    let (slug, is_bundle) = extract_slug(offer);
    let imgs = offer["keyImages"].as_array().map(Vec::as_slice).unwrap_or(&[]);

    let tall = find_key_image(imgs, &["OfferImageTall", "DieselStoreFrontTall", "Thumbnail", "CodeRedemption_340x440"]);
    let wide = find_key_image(imgs, &["OfferImageWide", "DieselStoreFrontWide", "DieselGameBoxWide", "featuredMedia", "VaultClosed"]);
    let hero = find_key_image(imgs, &["DieselStoreFrontWide", "OfferImageWide", "featuredMedia", "DieselGameBoxWide", "GalleryImage", "VaultClosed"]);
    let logo = find_key_image(imgs, &["DieselGameBoxLogo", "ProductLogo"]).unwrap_or_default();

    let raw_capsule = tall.clone().or_else(|| wide.clone()).unwrap_or_default();
    let raw_main = wide.clone().or_else(|| tall.clone()).unwrap_or_default();
    let hero_url = hero.clone().or_else(|| wide.clone()).or_else(|| tall.clone()).unwrap_or_default();
    let capsule = resize_epic_img(&raw_capsule, 360, 480);
    let main = resize_epic_img(&raw_main, 854, 480);

    let short = str_of(offer, "description")
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string();

    let developer = str_of(offer, "developerDisplayName")
        .or_else(|| str_of(&offer["seller"], "name"))
        .unwrap_or("")
        .to_string();
    let publisher = str_of(offer, "publisherDisplayName")
        .or_else(|| str_of(&offer["seller"], "name"))
        .unwrap_or("")
        .to_string();

    let today = today_ymd();
    let date_raw = str_of(offer, "releaseDate")
        .or_else(|| str_of(offer, "pcReleaseDate"))
        .or_else(|| str_of(offer, "effectiveDate"))
        .unwrap_or("");
    let date_ymd = date_raw.get(..10).filter(|d| d.len() == 10 && !d.starts_with("2099") && !d.starts_with("2060")).unwrap_or("");
    let date_in_future = !today.is_empty() && date_raw.get(..10).is_some_and(|d| d > today.as_str());
    let coming_soon = force_coming_soon || date_in_future;

    let price = parse_price(offer);
    let screenshots = collect_screenshots(imgs);
    let store_url = store_url_for(locale, &slug, is_bundle);

    Some(json!({
        "appid": format!("epicstore:{id}"),
        "epicId": id,
        "namespace": namespace,
        "slug": slug,
        "source": "epic",
        "name": title,
        "short": short,
        "developer": developer,
        "publisher": publisher,
        "storeUrl": store_url,
        "price": price,
        "comingSoon": coming_soon,
        "released": date_ymd,
        "releaseText": if coming_soon && !date_ymd.is_empty() && !date_raw.starts_with("2099") && !date_raw.starts_with("2060") { date_ymd } else { "" },
        "art": {
            "capsule": capsule,
            "main": main,
            "header": main,
            "hero": hero_url,
            "hero2x": hero_url,
            "background": hero_url,
            "logo": logo,
            "hasCapsule": !capsule.is_empty(),
            "hasHero": !hero_url.is_empty()
        },
        "screenshots": screenshots
    }))
}

fn parse_slide(slide: &Value, locale: &str, by_id: &HashMap<String, Value>, by_slug: &HashMap<String, Value>) -> Option<Value> {
    let title = tidy_name(str_of(slide, "title")?);
    if title.is_empty() {
        return None;
    }
    let offer_id = str_of(&slide["offer"], "id").unwrap_or("");
    let namespace = str_of(&slide["offer"], "namespace").unwrap_or("");
    let link_src = str_of(&slide["link"], "src").unwrap_or("");
    let is_bundle = is_bundle_link(link_src);
    let slug = clean_slug(link_src);

    let matched = (!offer_id.is_empty() && !namespace.is_empty())
        .then(|| by_id.get(&format!("{namespace}:{offer_id}")))
        .flatten()
        .or_else(|| (!offer_id.is_empty()).then(|| by_id.get(offer_id)).flatten())
        .or_else(|| (!slug.is_empty()).then(|| by_slug.get(&slug)).flatten());

    let hero = str_of(&slide["image"], "src").and_then(https_url).or_else(|| matched.and_then(|m| str_of(&m["art"], "hero").map(str::to_string))).unwrap_or_default();
    let thumb = str_of(&slide["thumbnail"], "src")
        .and_then(https_url)
        .or_else(|| str_of(&slide["mobileImage"], "src").and_then(https_url))
        .or_else(|| matched.and_then(|m| str_of(&m["art"], "capsule").map(str::to_string)))
        .or_else(|| (!hero.is_empty()).then(|| hero.clone()))
        .unwrap_or_default();
    let logo = str_of(&slide["logoImage"], "src")
        .and_then(https_url)
        .or_else(|| matched.and_then(|m| str_of(&m["art"], "logo").map(str::to_string)))
        .unwrap_or_default();
    let short = str_of(slide, "description")
        .or_else(|| str_of(slide, "eyebrow"))
        .or_else(|| matched.and_then(|m| str_of(m, "short")))
        .unwrap_or("")
        .to_string();

    let resolved_id = if !offer_id.is_empty() {
        offer_id.to_string()
    } else if let Some(m) = matched.and_then(|x| str_of(x, "epicId")) {
        m.to_string()
    } else if !slug.is_empty() {
        slug.clone()
    } else {
        title.to_ascii_lowercase().replace(' ', "-")
    };
    let resolved_slug = if !slug.is_empty() {
        slug
    } else {
        matched.and_then(|m| str_of(m, "slug")).unwrap_or("").to_string()
    };
    let price = matched.map(|m| m["price"].clone()).unwrap_or(Value::Null);
    let developer = matched.and_then(|m| str_of(m, "developer")).unwrap_or("").to_string();
    let publisher = matched.and_then(|m| str_of(m, "publisher")).unwrap_or("").to_string();
    let screenshots = matched.and_then(|m| m["screenshots"].as_array().cloned()).unwrap_or_default();
    let released = matched.and_then(|m| str_of(m, "released")).unwrap_or("").to_string();
    let coming_soon = matched.is_some_and(|m| m["comingSoon"] == true);
    let store_url = store_url_for(locale, &resolved_slug, is_bundle);

    let capsule = resize_epic_img(&thumb, 360, 480);
    let main = resize_epic_img(&hero, 854, 480);
    Some(json!({
        "appid": format!("epicstore:{resolved_id}"),
        "epicId": resolved_id,
        "namespace": namespace,
        "slug": resolved_slug,
        "source": "epic",
        "name": title,
        "short": short,
        "developer": developer,
        "publisher": publisher,
        "storeUrl": store_url,
        "price": price,
        "comingSoon": coming_soon,
        "released": released,
        "releaseText": if coming_soon { &released } else { "" },
        "art": {
            "capsule": capsule,
            "main": main,
            "header": main,
            "hero": hero,
            "hero2x": hero,
            "background": hero,
            "logo": logo,
            "hasCapsule": !thumb.is_empty(),
            "hasHero": !hero.is_empty()
        },
        "screenshots": screenshots
    }))
}

fn collect_modules<'a>(mods: &'a [Value], out: &mut Vec<&'a Value>) {
    for m in mods {
        out.push(m);
        if let Some(subs) = m["modules"].as_array() {
            collect_modules(subs, out);
        }
    }
}

fn is_free_promo_active(el: &Value) -> bool {
    if let Some(promos) = el["promotions"]["promotionalOffers"].as_array() {
        if promos.iter().any(|p| p["promotionalOffers"].as_array().is_some_and(|a| !a.is_empty())) {
            return true;
        }
    }
    el["price"]["totalPrice"]["discountPrice"].as_i64() == Some(0)
        && el["price"]["totalPrice"]["originalPrice"].as_i64().unwrap_or(0) > 0
}

fn is_free_promo_upcoming(el: &Value) -> bool {
    el["promotions"]["upcomingPromotionalOffers"]
        .as_array()
        .is_some_and(|promos| promos.iter().any(|p| p["promotionalOffers"].as_array().is_some_and(|a| !a.is_empty())))
}

fn parse_free_games(free_json: &Value, locale: &str) -> Vec<Value> {
    let Some(elements) = free_json["data"]["Catalog"]["searchStore"]["elements"].as_array() else {
        return Vec::new();
    };
    let mut active = Vec::new();
    let mut upcoming = Vec::new();
    for el in elements {
        let is_active = is_free_promo_active(el);
        let is_up = is_free_promo_upcoming(el);
        if is_active {
            if let Some(item) = parse_offer(el, locale, false, true) {
                active.push(item);
            }
        } else if is_up || el["keyImages"].as_array().is_some_and(|imgs| imgs.iter().any(|i| i["type"] == "VaultClosed")) {
            if let Some(item) = parse_offer(el, locale, true, true) {
                upcoming.push(item);
            }
        }
    }
    active.extend(upcoming);
    active
}

fn parse_storefront(sf_json: &Value, free_json: Option<&Value>, locale: &str) -> ShelvesData {
    let top_mods = sf_json["data"]["Storefront"]["storefrontModulesPaginated"]["modules"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut flat = Vec::new();
    collect_modules(top_mods, &mut flat);

    // Index all parsed offers first so carousel slides can inherit live price/metadata.
    let mut by_id: HashMap<String, Value> = HashMap::new();
    let mut by_slug: HashMap<String, Value> = HashMap::new();
    let mut shelf_map: HashMap<String, Vec<Value>> = HashMap::new();

    for m in &flat {
        let id = str_of(m, "id").unwrap_or("");
        let mtype = str_of(m, "type").unwrap_or("");
        if !matches!(mtype, "group" | "brandedList") {
            continue;
        }
        let coming = id.contains("coming-soon") || id.contains("top-wishlisted");
        let Some(offers) = m["offers"].as_array() else { continue };
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for entry in offers {
            let offer = if entry["offer"].is_object() { &entry["offer"] } else { entry };
            let Some(item) = parse_offer(offer, locale, coming, false) else { continue };
            let appid = str_of(&item, "appid").unwrap_or("").to_string();
            if !seen.insert(appid) {
                continue;
            }
            if let (Some(ns), Some(oid)) = (str_of(&item, "namespace"), str_of(&item, "epicId")) {
                by_id.entry(format!("{ns}:{oid}")).or_insert_with(|| item.clone());
                by_id.entry(oid.to_string()).or_insert_with(|| item.clone());
            }
            if let Some(sl) = str_of(&item, "slug") {
                by_slug.entry(sl.to_string()).or_insert_with(|| item.clone());
            }
            items.push(item);
        }
        if !id.is_empty() && !items.is_empty() {
            shelf_map.insert(id.to_string(), items);
        }
    }

    let free_games = free_json.map(|j| parse_free_games(j, locale)).unwrap_or_default();
    for fg in &free_games {
        if let (Some(ns), Some(oid)) = (str_of(fg, "namespace"), str_of(fg, "epicId")) {
            by_id.entry(format!("{ns}:{oid}")).or_insert_with(|| fg.clone());
            by_id.entry(oid.to_string()).or_insert_with(|| fg.clone());
        }
        if let Some(sl) = str_of(fg, "slug") {
            by_slug.entry(sl.to_string()).or_insert_with(|| fg.clone());
        }
    }

    let mut featured = Vec::new();
    for m in &flat {
        if str_of(m, "type") != Some("saleCarousel") {
            continue;
        }
        if let Some(slides) = m["slides"].as_array() {
            for slide in slides {
                if let Some(item) = parse_slide(slide, locale, &by_id, &by_slug) {
                    featured.push(item);
                }
            }
        }
    }

    let take_shelf = |keys: &[&str]| -> Vec<Value> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for k in keys {
            if let Some(list) = shelf_map.get(*k) {
                for it in list {
                    let key = str_of(it, "appid").unwrap_or("").to_string();
                    if seen.insert(key) {
                        out.push(it.clone());
                    }
                }
            }
        }
        out
    };

    let deals = take_shelf(&["games-on-sale"]);
    let top_sellers = take_shelf(&["module-content/list-top-sellers", "most-popular"]);
    let most_played = take_shelf(&["module-content/most-played", "most-popular"]);
    let trending = take_shelf(&["blade-trending", "module-content/top-player-reviewed"]);
    let new_releases = take_shelf(&["module-content/list-top-new-releases", "branded-list-new-releases"]);
    let free_to_play = take_shelf(&["module-content/list-top-free-to-play"]);
    let exclusives = take_shelf(&["blade-epic-first-run"]);
    let coming_soon = take_shelf(&["module-content/list-coming-soon", "module-content/top-wishlisted"]);
    let recently_updated = take_shelf(&["recently-updated", "branded-discover-something-new"]);

    if featured.is_empty() {
        featured = deals.iter().take(6).cloned().collect();
    }

    // Build deduplicated master index for search & product fallback.
    let mut all_items = Vec::new();
    let mut seen_all = HashSet::new();
    let groups: Vec<&[Value]> = vec![
        &featured,
        &free_games,
        &deals,
        &top_sellers,
        &most_played,
        &trending,
        &new_releases,
        &free_to_play,
        &exclusives,
        &coming_soon,
        &recently_updated,
    ];
    for g in groups {
        for it in g {
            let key = str_of(it, "appid").unwrap_or("").to_string();
            if !key.is_empty() && seen_all.insert(key) {
                all_items.push(it.clone());
            }
        }
    }
    for list in shelf_map.values() {
        for it in list {
            let key = str_of(it, "appid").unwrap_or("").to_string();
            if !key.is_empty() && seen_all.insert(key) {
                all_items.push(it.clone());
            }
        }
    }

    let shelves = json!({
        "featured": featured,
        "freeGames": free_games,
        "deals": deals,
        "topSellers": top_sellers,
        "mostPlayed": most_played,
        "trending": trending,
        "newReleases": new_releases,
        "freeToPlay": free_to_play,
        "exclusives": exclusives,
        "comingSoon": coming_soon,
        "recentlyUpdated": recently_updated
    });

    ShelvesData { shelves, all_items }
}

async fn get_json(url: &str) -> Result<Value, String> {
    let res = crate::metadata::client()
        .get(url)
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("Epic answered {}", res.status().as_u16()));
    }
    res.json::<Value>().await.map_err(|e| e.to_string())
}

async fn load_shelves(app: &AppHandle, lang: &str) -> Result<ShelvesData, String> {
    let locale = locale_for(lang);
    let country = crate::steamstore::country();
    let cache_key = format!("{locale}:{country}");

    {
        let guard = SHELVES_MEM.lock().unwrap();
        if let Some((k, exp, data)) = guard.as_ref() {
            if k == &cache_key && *exp > Instant::now() {
                return Ok(data.clone());
            }
        }
    }

    let disk_path = cache_dir(app).join(format!("shelves-v2-{locale}-{country}.json"));
    let read_path = disk_path.clone();
    if let Some(cached) = tauri::async_runtime::spawn_blocking(move || read_disk_cache(&read_path)).await.ok().flatten() {
        if let (Some(shelves), Some(all_items)) = (cached.get("shelves"), cached["allItems"].as_array()) {
            let data = ShelvesData {
                shelves: shelves.clone(),
                all_items: all_items.clone(),
            };
            *SHELVES_MEM.lock().unwrap() = Some((cache_key, Instant::now() + MEM_TTL, data.clone()));
            return Ok(data);
        }
    }

    let sf_url = format!("{STOREFRONT_URL}?locale={locale}&country={country}");
    let fg_url = format!("{FREE_GAMES_URL}?locale={locale}&country={country}&allowCountries={country}");
    let (sf_res, fg_res) = tokio::join!(get_json(&sf_url), get_json(&fg_url));

    let sf_json = sf_res?;
    let fg_json = fg_res.ok();
    let data = parse_storefront(&sf_json, fg_json.as_ref(), locale);

    let bundle = json!({ "shelves": data.shelves, "allItems": data.all_items });
    if fg_json.is_some() {
        let write_path = disk_path.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || write_disk_cache(&write_path, &bundle)).await;
    }
    *SHELVES_MEM.lock().unwrap() = Some((cache_key, Instant::now() + MEM_TTL, data.clone()));
    Ok(data)
}

/// Curated Epic Games Store shelves.
pub async fn shelves(app: &AppHandle, lang: &str) -> Result<Value, String> {
    Ok(load_shelves(app, lang).await?.shelves)
}

/// Featured games for Home's Epic Games Store tile preview.
pub async fn featured(app: &AppHandle, lang: &str) -> Result<Value, String> {
    let data = load_shelves(app, lang).await?;
    let list = data.shelves["featured"]
        .as_array()
        .filter(|a| !a.is_empty())
        .or_else(|| data.shelves["deals"].as_array().filter(|a| !a.is_empty()))
        .or_else(|| data.shelves["topSellers"].as_array())
        .cloned()
        .unwrap_or_default();
    Ok(json!({ "items": list }))
}

fn score_search_item(item: &Value, q: &str) -> i32 {
    let q = q.to_lowercase();
    let name = item["name"].as_str().unwrap_or("").to_lowercase();
    let dev = item["developer"].as_str().unwrap_or("").to_lowercase();
    let pub_name = item["publisher"].as_str().unwrap_or("").to_lowercase();
    let slug = item["slug"].as_str().unwrap_or("").to_lowercase();
    if name == q {
        100
    } else if name.starts_with(&q) {
        80
    } else if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
        65
    } else if name.contains(&q) {
        50
    } else if slug.contains(&q) {
        35
    } else if dev.contains(&q) || pub_name.contains(&q) {
        25
    } else {
        0
    }
}

fn search_items(items: &[Value], query: &str) -> Vec<Value> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(i32, &Value)> = items
        .iter()
        .filter_map(|it| {
            let s = score_search_item(it, &q);
            (s > 0).then_some((s, it))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(24).map(|(_, it)| it.clone()).collect()
}

/// Search across all cached Epic Games Store shelves & freebies.
pub async fn search(app: &AppHandle, query: &str, lang: &str) -> Result<Value, String> {
    let data = load_shelves(app, lang).await?;
    Ok(json!({ "items": search_items(&data.all_items, query) }))
}

fn format_system_requirements(cms_data: &Value) -> (String, String) {
    let Some(systems) = cms_data["requirements"]["systems"].as_array() else {
        return (String::new(), String::new());
    };
    let sys = systems
        .iter()
        .find(|s| str_of(s, "systemType").is_some_and(|t| t.eq_ignore_ascii_case("windows")))
        .or_else(|| systems.first());
    let Some(details) = sys.and_then(|s| s["details"].as_array()) else {
        return (String::new(), String::new());
    };
    let mut min_lines = Vec::new();
    let mut rec_lines = Vec::new();
    for d in details {
        let title = str_of(d, "title").unwrap_or("");
        if let Some(m) = str_of(d, "minimum") {
            min_lines.push(if title.is_empty() { m.to_string() } else { format!("{title}: {m}") });
        }
        if let Some(r) = str_of(d, "recommended") {
            rec_lines.push(if title.is_empty() { r.to_string() } else { format!("{title}: {r}") });
        }
    }
    let min = if min_lines.is_empty() { String::new() } else { format!("# Minimum\n{}", min_lines.join("\n")) };
    let rec = if rec_lines.is_empty() { String::new() } else { format!("# Recommended\n{}", rec_lines.join("\n")) };
    (min, rec)
}

fn parse_product_detail(base_item: Option<&Value>, cms_json: Option<&Value>, slug: &str, id: &str, locale: &str) -> Value {
    let mut item = base_item.cloned().unwrap_or_else(|| {
        let clean_id = id.strip_prefix("epicstore:").unwrap_or(id);
        json!({
            "appid": format!("epicstore:{clean_id}"),
            "epicId": clean_id,
            "slug": slug,
            "source": "epic",
            "name": slug.replace('-', " "),
            "short": "",
            "developer": "",
            "publisher": "",
            "storeUrl": store_url_for(locale, slug, false),
            "price": Value::Null,
            "comingSoon": false,
            "released": "",
            "releaseText": "",
            "art": { "capsule": "", "main": "", "header": "", "hero": "", "hero2x": "", "background": "", "logo": "", "hasCapsule": false, "hasHero": false },
            "screenshots": []
        })
    });

    let page = cms_json
        .and_then(|j| j["pages"].as_array())
        .and_then(|pages| pages.iter().find(|p| p["type"] == "productHome").or_else(|| pages.first()));
    let data = page.map(|p| &p["data"]).unwrap_or(&Value::Null);
    let meta = &data["meta"];
    let about_obj = &data["about"];
    let hero_obj = &data["hero"];

    let name = cms_json
        .and_then(|j| str_of(j, "productName"))
        .or_else(|| str_of(about_obj, "title"))
        .or_else(|| str_of(&item, "name"))
        .unwrap_or("")
        .to_string();

    let about = str_of(about_obj, "description")
        .or_else(|| str_of(&item, "short"))
        .unwrap_or("")
        .trim()
        .to_string();
    let short = str_of(&item, "short")
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| about.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string());

    let developers: Vec<String> = meta["developer"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .or_else(|| str_of(about_obj, "developerAttribution").map(|d| vec![d.to_string()]))
        .or_else(|| str_of(&item, "developer").map(|d| vec![d.to_string()]))
        .unwrap_or_default();

    let publishers: Vec<String> = meta["publisher"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .or_else(|| str_of(about_obj, "publisherAttribution").map(|p| vec![p.to_string()]))
        .or_else(|| str_of(&item, "publisher").map(|p| vec![p.to_string()]))
        .unwrap_or_default();

    let genres = meta["tags"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();

    let released = str_of(meta, "releaseDate")
        .and_then(|d| d.get(..10))
        .or_else(|| str_of(&item, "released"))
        .unwrap_or("")
        .to_string();

    let (minimum, recommended) = format_system_requirements(data);
    let languages = data["requirements"]["languages"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();

    // Enrich item art & screenshots from CMS when available.
    if let Some(obj) = item.as_object_mut() {
        if !name.is_empty() && str_of(&Value::Object(obj.clone()), "name").is_none() {
            obj.insert("name".into(), json!(name));
        }
        if let Some(dev) = developers.first() {
            if obj.get("developer").and_then(Value::as_str).unwrap_or("").is_empty() {
                obj.insert("developer".into(), json!(dev));
            }
        }
        if let Some(pub_name) = publishers.first() {
            if obj.get("publisher").and_then(Value::as_str).unwrap_or("").is_empty() {
                obj.insert("publisher".into(), json!(pub_name));
            }
        }
        if let Some(art) = obj.get_mut("art").and_then(Value::as_object_mut) {
            if let Some(logo) = str_of(&hero_obj["logoImage"], "src").and_then(https_url) {
                art.insert("logo".into(), json!(logo));
            }
            if let Some(bg) = str_of(hero_obj, "backgroundImageUrl").and_then(https_url) {
                art.insert("hero".into(), json!(bg));
                art.insert("hero2x".into(), json!(bg));
                art.insert("background".into(), json!(bg));
                art.insert("hasHero".into(), json!(true));
                if art.get("header").and_then(Value::as_str).unwrap_or("").is_empty() {
                    let wide_thumb = resize_epic_img(&bg, 854, 480);
                    art.insert("header".into(), json!(wide_thumb));
                    art.insert("main".into(), json!(wide_thumb));
                }
            }
            if let Some(port) = str_of(hero_obj, "portraitBackgroundImageUrl").and_then(https_url) {
                if art.get("capsule").and_then(Value::as_str).unwrap_or("").is_empty() {
                    art.insert("capsule".into(), json!(resize_epic_img(&port, 360, 480)));
                    art.insert("hasCapsule".into(), json!(true));
                }
            }
        }

        let mut shots = obj.get("screenshots").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut seen: HashSet<String> = shots.iter().filter_map(|s| str_of(s, "full").map(str::to_string)).collect();
        let push_shot = |src: &str, shots: &mut Vec<Value>, seen: &mut HashSet<String>| {
            if let Some(u) = https_url(src) {
                if seen.insert(u.clone()) && shots.len() < 12 {
                    shots.push(json!({ "thumb": resize_epic_img(&u, 854, 480), "full": u }));
                }
            }
        };
        if let Some(arr) = data["carousel"]["items"].as_array() {
            for ci in arr {
                if let Some(src) = str_of(&ci["image"], "src") {
                    push_shot(src, &mut shots, &mut seen);
                }
            }
        }
        if let Some(arr) = data["gallery"]["galleryImages"].as_array() {
            for gi in arr {
                if let Some(src) = str_of(gi, "src") {
                    push_shot(src, &mut shots, &mut seen);
                }
            }
        }
        obj.insert("screenshots".into(), Value::Array(shots));
    }

    let coming_soon = item["comingSoon"] == true;
    let free = item["price"]["free"] == true;
    let store_url = str_of(&item, "storeUrl").map(str::to_string).unwrap_or_else(|| store_url_for(locale, slug, false));

    json!({
        "item": item,
        "name": name,
        "short": short,
        "about": about,
        "released": released,
        "comingSoon": coming_soon,
        "free": free,
        "developers": developers,
        "publishers": publishers,
        "genres": genres,
        "minimum": minimum,
        "recommended": recommended,
        "languages": languages,
        "storeUrl": store_url
    })
}

/// Product detail page for an Epic Games Store title.
pub async fn product(app: &AppHandle, slug: &str, id: &str, lang: &str) -> Result<Value, String> {
    let locale = locale_for(lang);
    let clean = clean_slug(slug);
    let cache_key = format!("{locale}:{clean}:{id}");

    {
        let guard = PRODUCT_MEM.lock().unwrap();
        if let Some((exp, v)) = guard.get(&cache_key) {
            if *exp > Instant::now() {
                return Ok(v.clone());
            }
        }
    }

    let base_item = load_shelves(app, lang).await.ok().and_then(|data| {
        data.all_items
            .into_iter()
            .find(|it| (!id.is_empty() && str_of(it, "appid") == Some(id)) || (!clean.is_empty() && str_of(it, "slug") == Some(clean.as_str())))
    });

    let effective_slug = if !clean.is_empty() {
        clean
    } else {
        base_item.as_ref().and_then(|it| str_of(it, "slug")).unwrap_or("").to_string()
    };

    let cms_json = if !effective_slug.is_empty() {
        let primary = format!("{PRODUCT_CMS_URL}/{locale}/content/products/{effective_slug}");
        match get_json(&primary).await {
            Ok(v) => Some(v),
            Err(_) if locale != "en-US" => {
                let fallback = format!("{PRODUCT_CMS_URL}/en-US/content/products/{effective_slug}");
                get_json(&fallback).await.ok()
            }
            Err(_) => None,
        }
    } else {
        None
    };

    let result = parse_product_detail(base_item.as_ref(), cms_json.as_ref(), &effective_slug, id, locale);

    if cms_json.is_some() || base_item.is_some() {
        let now = Instant::now();
        let mut guard = PRODUCT_MEM.lock().unwrap();
        if guard.len() >= PRODUCT_CACHE_CAP {
            guard.retain(|_, (exp, _)| *exp > now);
            while guard.len() >= PRODUCT_CACHE_CAP {
                let Some(oldest) = guard.iter().min_by_key(|(_, (exp, _))| *exp).map(|(k, _)| k.clone()) else { break };
                guard.remove(&oldest);
            }
        }
        guard.insert(cache_key, (now + MEM_TTL, result.clone()));
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_storefront_and_enriches_carousel_slide_with_price() {
        let sf = json!({
            "data": {
                "Storefront": {
                    "storefrontModulesPaginated": {
                        "modules": [
                            {
                                "id": "new-carousel-definitive",
                                "type": "saleCarousel",
                                "slides": [
                                    {
                                        "title": "The Witcher 3: Wild Hunt",
                                        "description": "RPG lendário remasterizado.",
                                        "image": { "src": "https://cdn2.unrealengine.com/w3-hero.jpg" },
                                        "thumbnail": { "src": "https://cdn2.unrealengine.com/w3-tall.jpg" },
                                        "logoImage": { "src": "https://cdn2.unrealengine.com/w3-logo.png" },
                                        "link": { "src": "/p/the-witcher-3-wild-hunt" },
                                        "offer": { "namespace": "ns1", "id": "offer1" }
                                    }
                                ]
                            },
                            {
                                "id": "games-on-sale",
                                "type": "group",
                                "offers": [
                                    {
                                        "offer": {
                                            "id": "offer1",
                                            "namespace": "ns1",
                                            "title": "The Witcher 3: Wild Hunt",
                                            "offerType": "BASE_GAME",
                                            "developerDisplayName": "CD PROJEKT RED",
                                            "publisherDisplayName": "CD PROJEKT RED",
                                            "releaseDate": "2015-05-18T00:00:00.000Z",
                                            "catalogNs": { "mappings": [{ "pageSlug": "the-witcher-3-wild-hunt", "pageType": "productHome" }] },
                                            "keyImages": [
                                                { "type": "OfferImageTall", "url": "https://cdn1.epicgames.com/w3-tall-offer.jpg" },
                                                { "type": "OfferImageWide", "url": "https://cdn1.epicgames.com/w3-wide-offer.jpg" }
                                            ],
                                            "price": {
                                                "totalPrice": {
                                                    "discountPrice": 2599,
                                                    "originalPrice": 12999,
                                                    "discount": 10400,
                                                    "fmtPrice": { "originalPrice": "R$ 129,99", "discountPrice": "R$ 25,99" }
                                                }
                                            }
                                        }
                                    }
                                ]
                            }
                        ]
                    }
                }
            }
        });

        let parsed = parse_storefront(&sf, None, "pt-BR");
        let feat = parsed.shelves["featured"].as_array().unwrap();
        assert_eq!(feat.len(), 1);
        assert_eq!(feat[0]["appid"], "epicstore:offer1");
        assert_eq!(feat[0]["art"]["hero"], "https://cdn2.unrealengine.com/w3-hero.jpg");
        assert_eq!(feat[0]["art"]["logo"], "https://cdn2.unrealengine.com/w3-logo.png");
        assert_eq!(feat[0]["price"]["final"], "R$ 25,99");
        assert_eq!(feat[0]["price"]["original"], "R$ 129,99");
        assert_eq!(feat[0]["price"]["discount"], 80);
        assert_eq!(feat[0]["developer"], "CD PROJEKT RED");
        assert_eq!(feat[0]["storeUrl"], "https://store.epicgames.com/pt-br/p/the-witcher-3-wild-hunt");
    }

    #[test]
    fn parses_free_games_promotions_with_100_percent_discount() {
        let fg = json!({
            "data": {
                "Catalog": {
                    "searchStore": {
                        "elements": [
                            {
                                "id": "free1",
                                "namespace": "nsfree",
                                "title": "Alan Wake",
                                "offerType": "BASE_GAME",
                                "catalogNs": { "mappings": [{ "pageSlug": "alan-wake", "pageType": "productHome" }] },
                                "keyImages": [
                                    { "type": "OfferImageTall", "url": "https://cdn1.epicgames.com/aw-tall.jpg" },
                                    { "type": "OfferImageWide", "url": "https://cdn1.epicgames.com/aw-wide.jpg" }
                                ],
                                "price": {
                                    "totalPrice": {
                                        "discountPrice": 0,
                                        "originalPrice": 5999,
                                        "discount": 5999,
                                        "fmtPrice": { "originalPrice": "R$ 59,99", "discountPrice": "0" }
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [{ "promotionalOffers": [{ "startDate": "2026-12-17" }] }]
                                }
                            }
                        ]
                    }
                }
            }
        });

        let list = parse_free_games(&fg, "pt-BR");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["price"]["free"], true);
        assert_eq!(list[0]["price"]["discount"], 100);
        assert_eq!(list[0]["price"]["original"], "R$ 59,99");
        assert_eq!(list[0]["comingSoon"], false);
    }

    #[test]
    fn parses_prices_paid_discounted_and_free_to_play() {
        let f2p = json!({ "price": { "totalPrice": { "discountPrice": 0, "originalPrice": 0, "discount": 0, "fmtPrice": { "originalPrice": "0", "discountPrice": "0" } } } });
        assert_eq!(parse_price(&f2p), json!({ "free": true }));

        let full = json!({ "price": { "totalPrice": { "discountPrice": 19990, "originalPrice": 19990, "discount": 0, "fmtPrice": { "originalPrice": "R$ 199,90", "discountPrice": "R$ 199,90" } } } });
        assert_eq!(parse_price(&full), json!({ "final": "R$ 199,90", "discount": 0 }));

        let sale = json!({ "price": { "totalPrice": { "discountPrice": 569, "originalPrice": 5699, "discount": 5130, "fmtPrice": { "originalPrice": "R$ 56,99", "discountPrice": "R$ 5,69" } } } });
        assert_eq!(parse_price(&sale), json!({ "final": "R$ 5,69", "original": "R$ 56,99", "discount": 90 }));
    }

    #[test]
    fn extracts_slugs_and_store_urls_in_priority_order() {
        assert_eq!(clean_slug("/p/the-witcher-3-wild-hunt?lang=pt-BR"), "the-witcher-3-wild-hunt");
        assert_eq!(clean_slug("hello-neighbor-hide-and-seek/home"), "hello-neighbor-hide-and-seek");
        assert_eq!(store_url_for("pt-BR", "control", false), "https://store.epicgames.com/pt-br/p/control");
        assert_eq!(store_url_for("pt-BR", "mega-pack", true), "https://store.epicgames.com/pt-br/bundles/mega-pack");
    }

    #[test]
    fn parses_product_cms_detail_and_requirements() {
        let cms = json!({
            "productName": "Hello Neighbor: Hide and Seek",
            "pages": [
                {
                    "type": "productHome",
                    "data": {
                        "about": { "title": "Hello Neighbor", "description": "História trágica.", "developerAttribution": "tinyBuild" },
                        "meta": { "releaseDate": "2018-12-07T05:00:00.000Z", "developer": ["tinyBuild"], "publisher": ["tinyBuild Games"], "tags": ["ACTION", "STEALTH"] },
                        "hero": {
                            "logoImage": { "src": "https://cdn2.unrealengine.com/hn-logo.png" },
                            "backgroundImageUrl": "https://cdn2.unrealengine.com/hn-hero.jpg"
                        },
                        "gallery": {
                            "galleryImages": [
                                { "src": "https://cdn2.unrealengine.com/hn-shot1.jpg" },
                                { "src": "https://cdn2.unrealengine.com/hn-shot2.jpg" }
                            ]
                        },
                        "requirements": {
                            "languages": ["Português (Brasil)", "Inglês"],
                            "systems": [
                                {
                                    "systemType": "Windows",
                                    "details": [
                                        { "title": "SO", "minimum": "Windows 7", "recommended": "Windows 10" },
                                        { "title": "Memória", "minimum": "8 GB", "recommended": "16 GB" }
                                    ]
                                }
                            ]
                        }
                    }
                }
            ]
        });

        let detail = parse_product_detail(None, Some(&cms), "hello-neighbor-hide-and-seek", "epicstore:hn1", "pt-BR");
        assert_eq!(detail["name"], "Hello Neighbor: Hide and Seek");
        assert_eq!(detail["about"], "História trágica.");
        assert_eq!(detail["genres"], "ACTION, STEALTH");
        assert_eq!(detail["released"], "2018-12-07");
        assert_eq!(detail["languages"], "Português (Brasil), Inglês");
        assert_eq!(detail["item"]["art"]["logo"], "https://cdn2.unrealengine.com/hn-logo.png");
        assert_eq!(detail["item"]["screenshots"].as_array().unwrap().len(), 2);
        assert!(detail["minimum"].as_str().unwrap().contains("SO: Windows 7"));
        assert!(detail["recommended"].as_str().unwrap().contains("Memória: 16 GB"));
    }

    #[test]
    fn scores_and_sorts_search_results() {
        let items = vec![
            json!({ "name": "Super Witch Adventures", "developer": "Dev A", "slug": "super-witch" }),
            json!({ "name": "The Witcher 3", "developer": "CD PROJEKT RED", "slug": "the-witcher-3" }),
            json!({ "name": "Cyberpunk 2077", "developer": "CD PROJEKT RED", "slug": "cyberpunk-2077" }),
        ];
        let res = search_items(&items, "witcher");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0]["name"], "The Witcher 3");

        let by_dev = search_items(&items, "projekt");
        assert_eq!(by_dev.len(), 2);
    }

    #[test]
    fn resizes_epic_cdn_images_and_keeps_logo_and_hero_raw() {
        assert_eq!(
            resize_epic_img("https://cdn1.epicgames.com/salesEvent/cover.jpg", 360, 480),
            "https://cdn1.epicgames.com/salesEvent/cover.jpg?resize=1&w=360&h=480&quality=medium"
        );
        assert_eq!(
            resize_epic_img("https://cdn2.unrealengine.com/wide.jpg?foo=1", 854, 480),
            "https://cdn2.unrealengine.com/wide.jpg?foo=1&resize=1&w=854&h=480&quality=medium"
        );
        // Already resized or non-Epic URL stays untouched.
        assert_eq!(
            resize_epic_img("https://cdn1.epicgames.com/x.jpg?resize=1&w=360&h=480&quality=medium", 854, 480),
            "https://cdn1.epicgames.com/x.jpg?resize=1&w=360&h=480&quality=medium"
        );
        assert_eq!(
            resize_epic_img("https://shared.akamai.steamstatic.com/a.jpg", 360, 480),
            "https://shared.akamai.steamstatic.com/a.jpg"
        );

        let offer = json!({
            "id": "o1",
            "namespace": "ns1",
            "title": "Test Game",
            "offerType": "BASE_GAME",
            "keyImages": [
                { "type": "OfferImageTall", "url": "https://cdn1.epicgames.com/tall.jpg" },
                { "type": "OfferImageWide", "url": "https://cdn2.unrealengine.com/wide.jpg" },
                { "type": "DieselGameBoxLogo", "url": "https://cdn2.unrealengine.com/logo.png" },
                { "type": "GalleryImage", "url": "https://cdn1.epicgames.com/shot.jpg" }
            ]
        });
        let parsed = parse_offer(&offer, "pt-BR", false, false).unwrap();
        assert_eq!(parsed["art"]["capsule"], "https://cdn1.epicgames.com/tall.jpg?resize=1&w=360&h=480&quality=medium");
        assert_eq!(parsed["art"]["main"], "https://cdn2.unrealengine.com/wide.jpg?resize=1&w=854&h=480&quality=medium");
        assert_eq!(parsed["art"]["header"], "https://cdn2.unrealengine.com/wide.jpg?resize=1&w=854&h=480&quality=medium");
        assert_eq!(parsed["art"]["hero"], "https://cdn2.unrealengine.com/wide.jpg");
        assert_eq!(parsed["art"]["logo"], "https://cdn2.unrealengine.com/logo.png");
        assert_eq!(parsed["screenshots"][0]["thumb"], "https://cdn1.epicgames.com/shot.jpg?resize=1&w=854&h=480&quality=medium");
        assert_eq!(parsed["screenshots"][0]["full"], "https://cdn1.epicgames.com/shot.jpg");
    }

    #[test]
    fn clean_slug_handles_locale_prefix_full_url_and_rejects_editorial() {
        assert_eq!(clean_slug("/pt-BR/p/alan-wake-2"), "alan-wake-2");
        assert_eq!(clean_slug("https://store.epicgames.com/en-US/p/fortnite?lang=en"), "fortnite");
        assert_eq!(clean_slug("/sales-and-specials/mega-sale"), "");
        assert_eq!(clean_slug("/news/update"), "");
        assert_eq!(clean_slug("p/cyberpunk-2077"), "cyberpunk-2077");
        assert_eq!(clean_slug("alan-wake-2"), "alan-wake-2");
    }

    #[test]
    fn parse_offer_handles_non_ascii_release_date_without_panic() {
        let offer = json!({
            "id": "o2",
            "namespace": "ns2",
            "title": "Non ASCII Date",
            "offerType": "BASE_GAME",
            "releaseDate": "Próximamente…",
            "keyImages": []
        });
        let _ = parse_offer(&offer, "pt-BR", false, false);
    }
}
