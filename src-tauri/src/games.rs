//! Running games, the counterpart of the launch / pause / sleep / close parts
//! of main/main.js: game:launch with the "Starting…" cover, continuing and
//! closing games, pausing a game while a menu is in front of it, the
//! launcher's in-game sleep, what happens when a game ends, and quitting.

use crate::util::{now_ms, send, truthy};
use crate::{controller, emulators, launcher, library, monitor, overlay, setting, winapi};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        LazyLock, Mutex, OnceLock,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow, WindowEvent};

#[derive(Default)]
pub struct GamesState {
    /// The game process suspended while a menu is in front, and the one being closed.
    paused_pid: Mutex<Option<u32>>,
    /// The game process in efficiency mode while the launcher is in front of it.
    eco_pid: Mutex<Option<u32>>,
    closing_pid: Mutex<Option<u32>>,
    pause_gen: AtomicU64,
    pause_lock: tokio::sync::Mutex<()>,
    /// The launch watch (whenGameShows): its token, the game, and when it
    /// exited while still starting.
    launch_watch: AtomicU64,
    launch_watch_id: Mutex<Option<String>>,
    handoff_id: Mutex<Option<String>>,
    launch_ended_at: AtomicI64,
    cover_on: AtomicBool,
    dl_cover: AtomicBool,
    /// In-game sleep (setSleep).
    asleep: AtomicBool,
    sleep_gen: AtomicU64,
    /// Last focus state the window events were sent for.
    main_focused: AtomicBool,
    /// Last timestamp (ms) when the launcher window had or lost foreground focus.
    last_main_focus_at: AtomicI64,
    allow_steam_until: AtomicI64,
    last_playtime_refresh: AtomicI64,
    quitting: AtomicBool,
    /// The page was told the window is out of sight (update_occlusion), and
    /// the background re-check's turn.
    occluded: AtomicBool,
    occlusion_gen: AtomicU64,
}

fn main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    app.get_webview_window("main")
}

pub fn hwnd_of(win: &WebviewWindow) -> isize {
    win.hwnd().map(|h| h.0 as isize).unwrap_or(0)
}


/// The launcher window's handle, kept once known: asking Tauri for it from
/// another thread waits for the main thread, which the window-event thread
/// must never do.
static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn main_hwnd(app: &AppHandle) -> isize {
    let h = MAIN_HWND.load(Ordering::Relaxed);
    if h != 0 {
        return h;
    }
    main_window(app).map(|w| hwnd_of(&w)).unwrap_or(0)
}

/// win.isFocused(): the launcher window is the active window.
pub fn main_focused(app: &AppHandle) -> bool {
    let h = main_hwnd(app);
    h != 0 && winapi::foreground_hwnd() == h
}

pub fn main_minimized(app: &AppHandle) -> bool {
    winapi::is_iconic(main_hwnd(app))
}

/// launcherInFront(): visible, not minimized, focused.
pub fn launcher_in_front(app: &AppHandle) -> bool {
    let h = main_hwnd(app);
    h != 0 && winapi::is_visible(h) && !winapi::is_iconic(h) && winapi::foreground_hwnd() == h
}

/// True when the launcher window is visible on screen and not minimized.
pub fn main_visible_not_iconic(app: &AppHandle) -> bool {
    let h = main_hwnd(app);
    h != 0 && winapi::is_visible(h) && !winapi::is_iconic(h)
}

/// True when the launcher had or just lost foreground focus within `within_ms`.
pub fn recently_focused_main(app: &AppHandle, within_ms: i64) -> bool {
    if main_focused(app) {
        return true;
    }
    let last = launcher(app).games.last_main_focus_at.load(Ordering::SeqCst);
    last > 0 && now_ms() - last <= within_ms
}

pub fn is_fullscreen(app: &AppHandle) -> bool {
    main_window(app).is_some_and(|w| w.is_fullscreen().unwrap_or(false))
}

pub fn window_state(app: &AppHandle) -> Value {
    json!({
        "fullscreen": is_fullscreen(app),
        "focused": main_focused(app),
        "maximized": main_window(app).is_some_and(|w| w.is_maximized().unwrap_or(false)),
    })
}

fn push_state(app: &AppHandle) {
    send(app, "window:state", window_state(app));
}

/// isFullScreen() can lag the event on Windows, so re-check shortly after.
fn push_soon(app: &AppHandle) {
    push_state(app);
    for ms in [250u64, 800] {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            push_state(&app);
        });
    }
}

/* ---------------------------------------------------------------- */
/* The launcher window's events                                      */
/* ---------------------------------------------------------------- */

static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn watch_main_window(app: &AppHandle, win: &WebviewWindow) {
    let _ = APP.set(app.clone());
    MAIN_HWND.store(hwnd_of(win), Ordering::Relaxed);
    let a = app.clone();
    win.on_window_event(move |e| match e {
        WindowEvent::Resized(_) => push_soon(&a),
        WindowEvent::Destroyed => {
            // The overlay window keeps the app alive otherwise.
            overlay::destroy(&a);
            quit(&a);
        }
        _ => {}
    });
    // Focus and minimize: Windows' own events (no polling). Tauri's Focused
    // event misses the window coming back (WebView2's child window takes the focus).
    // The hook's thread only passes them on: handling them asks Tauri things
    // (window state), which waits for the main thread, and a hook thread that
    // stops pumping messages can hold up the windows the events come from.
    let (tx, rx) = std::sync::mpsc::channel::<(winapi::WinEvent, isize)>();
    let _ = WIN_EVENTS.set(Mutex::new(tx));
    std::thread::Builder::new()
        .name("win-events-work".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            for (kind, hwnd) in rx {
                on_win_event(kind, hwnd);
            }
        })
        .ok();
    std::thread::Builder::new()
        .name("win-events".into())
        .stack_size(128 * 1024)
        .spawn(|| winapi::run_win_event_hook(pass_win_event))
        .ok();
    // Once more after start-up, whatever the hook saw (see recheck_focus).
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(2500));
        recheck_focus();
    });
}

static WIN_EVENTS: OnceLock<Mutex<std::sync::mpsc::Sender<(winapi::WinEvent, isize)>>> = OnceLock::new();

fn pass_win_event(kind: winapi::WinEvent, hwnd: isize) {
    if let Some(tx) = WIN_EVENTS.get() {
        let _ = tx.lock().unwrap().send((kind, hwnd));
    }
}

/// Look at the launcher's focus as Windows has it now, as if it had just
/// changed. The hook can miss the window's first activation; the focus it
/// then compared against stayed "not focused", so a game taking the
/// foreground later was no change: the page never heard it lost the focus,
/// and the menu music played on into the game's loading screen.
pub fn recheck_focus() {
    pass_win_event(winapi::WinEvent::Foreground, 0);
}

/// True when the launcher window should remain topmost for a launch/download cover
/// or the brief anti-flash Steam guard.
pub fn keep_main_topmost(app: &AppHandle) -> bool {
    let g = &launcher(app).games;
    g.cover_on.load(Ordering::SeqCst)
        || g.dl_cover.load(Ordering::SeqCst)
        || controller::steam_topmost_active(app)
}

/// Temporarily allow intentional Steam windows opened by the user from the launcher
/// (e.g. Downloads, Friends, Install dialog, steam:// links).
pub fn allow_steam_window(app: &AppHandle, duration_ms: i64) {
    crate::store_manager::cancel_steam_shutdown();
    let until = now_ms() + duration_ms;
    launcher(app)
        .games
        .allow_steam_until
        .fetch_max(until, Ordering::SeqCst);
}

pub fn steam_window_allowed(app: &AppHandle) -> bool {
    now_ms() < launcher(app).games.allow_steam_until.load(Ordering::SeqCst)
}

/// True while a game launch cover, watcher, or window handoff is active.
pub fn launch_in_progress(app: &AppHandle) -> bool {
    let g = &launcher(app).games;
    g.cover_on.load(Ordering::SeqCst)
        || g.launch_watch_id.lock().unwrap().is_some()
        || g.handoff_id.lock().unwrap().is_some()
}

#[allow(clippy::too_many_arguments)]
fn should_suppress_steam_event(
    guard_active: bool,
    overlay_visible: bool,
    manage_steam: bool,
    allow_steam_active: bool,
    was_main_focused: bool,
    recent_main_focus: bool,
    has_session: bool,
    launch_in_progress: bool,
    idle_ms: u64,
    is_large_window: bool,
) -> bool {
    if guard_active || overlay_visible {
        return true;
    }
    manage_steam
        && !allow_steam_active
        && !launch_in_progress
        && is_large_window
        && idle_ms >= 600
        && (was_main_focused || recent_main_focus || has_session)
}

fn on_win_event(kind: winapi::WinEvent, hwnd: isize) {
    let Some(app) = APP.get() else { return };
    if matches!(kind, winapi::WinEvent::Foreground | winapi::WinEvent::MinimizeEnd)
        && hwnd != 0
        && winapi::is_steam_client_window(hwnd)
    {
        let guard_active = controller::steam_guard_active(app);
        let ov_vis = overlay::visible(app);
        let manage_steam = setting(app, "manageSteam") != false;
        let allow_steam_active = now_ms() < launcher(app).games.allow_steam_until.load(Ordering::SeqCst);
        let was_main = launcher(app).games.main_focused.load(Ordering::SeqCst);
        let recent = recently_focused_main(app, 600);
        let has_sess = !launcher(app).monitor.is_empty() || crate::cloudgaming::any_running();
        let launching = launch_in_progress(app);
        let idle = winapi::last_input_idle_ms();
        let large = winapi::window_rect(hwnd).is_some_and(|(_, _, w, ht)| w >= 650 && ht >= 420);
        if should_suppress_steam_event(
            guard_active,
            ov_vis,
            manage_steam,
            allow_steam_active,
            was_main,
            recent,
            has_sess,
            launching,
            idle,
            large,
        ) {
            winapi::minimize_steam_window(hwnd);
            if ov_vis {
                winapi::move_top(overlay::hwnd(app));
            } else if was_main || recent || !has_sess {
                winapi::move_top(main_hwnd(app));
                let a = app.clone();
                tauri::async_runtime::spawn(async move {
                    if !main_focused(&a) && !overlay::visible(&a) {
                        show_launcher(&a, None).await;
                    }
                });
                return;
            } else {
                let a = app.clone();
                tauri::async_runtime::spawn(async move {
                    let fg = winapi::foreground_hwnd();
                    if fg == hwnd || (fg != 0 && winapi::is_steam_client_window(fg)) {
                        if let Some(gh) = overlay::active_session_hwnd(&a) {
                            let sys = launcher(&a).system.clone();
                            let _ = sys.focus_window(gh).await;
                        }
                    }
                });
                return;
            }
        }
    }
    update_occlusion(app);
    match kind {
        winapi::WinEvent::Foreground => {
            let focused = main_focused(app);
            if !focused && !launcher(app).monitor.is_empty() {
                monitor::poke(app, 200);
            }
            if launcher(app).games.main_focused.swap(focused, Ordering::SeqCst) != focused {
                if focused {
                    on_focus(app);
                } else {
                    on_blur(app);
                }
            }
        }
        winapi::WinEvent::MinimizeStart | winapi::WinEvent::MinimizeEnd => {
            if hwnd == main_hwnd(app) {
                // The event comes before the window counts as minimized (and a
                // minimized window can stay the foreground one).
                if matches!(kind, winapi::WinEvent::MinimizeStart) {
                    set_occluded(app, true);
                    watch_occlusion(app);
                } else {
                    set_occluded(app, false);
                }
                update_sleep(app);
            }
        }
    }
}

fn on_blur(app: &AppHandle) {
    launcher(app).games.last_main_focus_at.store(now_ms(), Ordering::SeqCst);
    crate::debug::note("focus", serde_json::json!({ "focused": false }));
    watch_occlusion(app);
    {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { controller::update_passthrough_mute(&app) });
    }
    push_state(app);
    schedule_pause(app);
    update_sleep(app);
}

fn on_focus(app: &AppHandle) {
    launcher(app).games.last_main_focus_at.store(now_ms(), Ordering::SeqCst);
    crate::debug::note("focus", serde_json::json!({ "focused": true }));
    set_occluded(app, false);
    set_sleep(app, false);
    ensure_fullscreen(app);
    controller::update_passthrough_mute(app);
    push_state(app);
    schedule_pause(app);
    let g = &launcher(app).games;
    if now_ms() - g.last_playtime_refresh.load(Ordering::SeqCst) > 30000 {
        g.last_playtime_refresh.store(now_ms(), Ordering::SeqCst);
        let app = app.clone();
        tauri::async_runtime::spawn(async move { library::refresh_steam_playtime(&app).await });
    }
}

/* ---------------------------------------------------------------- */
/* Out of sight                                                      */
/* ---------------------------------------------------------------- */
// Electron's Chromium stops a page's animation frames while its window is
// minimized or covered by another one (a full-screen game), and the page
// reads as hidden. WebView2 leaves that to the app, and its own switch for it
// (the controller's IsVisible) takes the page's picture away too: coming back
// showed black until the page drew again. So the launcher decides it the way
// Chromium does (winapi::covers) and tells the page, whose bridge holds its
// animation frames and reports it hidden; the picture stays.

pub fn update_occlusion(app: &AppHandle) {
    let h = main_hwnd(app);
    if h == 0 {
        return;
    }
    let out = !winapi::is_visible(h) || winapi::is_iconic(h) || winapi::covers(winapi::foreground_hwnd(), h);
    if launcher(app).games.occluded.load(Ordering::SeqCst) != out {
        set_occluded(app, out);
    }
}

pub fn set_occluded(app: &AppHandle, out: bool) {
    if launcher(app).games.occluded.swap(out, Ordering::SeqCst) != out {
        crate::debug::note("occluded", serde_json::json!({ "out": out }));
        crate::util::send_to(app, "main", "window:occluded", out);
    }
}

/// True while the launcher is in its in-game sleep state.
pub fn asleep(app: &AppHandle) -> bool {
    launcher(app).games.asleep.load(Ordering::SeqCst)
}

/// While the launcher isn't in front, look again periodically: a game can
/// go full screen (or move away) after it took the focus, and minimizing is
/// only seen for sure once it is done. Backs off while already asleep and
/// occluded to avoid waking the process every second during gameplay.
fn watch_occlusion(app: &AppHandle) {
    let g = &launcher(app).games;
    let gen = g.occlusion_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            let ms = {
                let g = &launcher(&app).games;
                if g.asleep.load(Ordering::SeqCst) && g.occluded.load(Ordering::SeqCst) { 3000 } else { 1000 }
            };
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let l = launcher(&app);
            if l.games.occlusion_gen.load(Ordering::SeqCst) != gen || l.games.quitting.load(Ordering::SeqCst) {
                return;
            }
            update_occlusion(&app);
            if launcher_in_front(&app) {
                return;
            }
        }
    });
}

/* ---------------------------------------------------------------- */
/* In game: the launcher steps aside                                 */
/* ---------------------------------------------------------------- */
// While a game is in front (launcher minimized or behind it, no menu or
// notification over the game) the launcher's renderer, GPU and service
// processes run in Windows' efficiency mode at a lower priority, all of its
// memory is trimmed, and both pages drop their audio output and polling (the
// hidden overlay page is also frozen). It all comes back the moment the
// launcher, a menu or a notification needs it (set_sleep(false) runs before
// anything shows).

pub fn update_sleep(app: &AppHandle) {
    let l = launcher(app);
    let gen = l.games.sleep_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let idle = (!l.monitor.is_empty() || crate::cloudgaming::any_running()) && !launcher_in_front(app) && !overlay::visible(app) && !overlay::toast_shown(app);
    if !idle {
        return set_sleep(app, false);
    }
    // Give the game a moment to take over (and the launcher to minimize) first.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5000)).await;
        if launcher(&app).games.sleep_gen.load(Ordering::SeqCst) == gen {
            set_sleep(&app, true);
        }
    });
}

pub fn set_sleep(app: &AppHandle, on: bool) {
    let l = launcher(app);
    if !on {
        l.games.sleep_gen.fetch_add(1, Ordering::SeqCst);
    }
    if l.games.asleep.load(Ordering::SeqCst) != on {
        crate::debug::note("sleep", serde_json::json!({ "asleep": on }));
    }
    if l.games.asleep.swap(on, Ordering::SeqCst) == on {
        return;
    }
    // The page is not asked to keep its memory low (WebView2's memory target):
    // in game that saved next to nothing (115 vs 119 MB private, the same
    // 438 MB of GPU memory; the trimming below does the work), but Chromium
    // dropped its decoded pictures and caches, and coming back rebuilt them
    // while the frames waited: 9 hitches of 21-89 ms in the first seconds,
    // against 2 of 22-36 ms without it (debug mode, 2026-11-29). Testing
    // builds can still try it: PS5GL_SLEEP=low.
    let testing = cfg!(debug_assertions) || std::env::args().any(|x| x == "--remote-debug");
    let depth = if testing { std::env::var("PS5GL_SLEEP").unwrap_or_default() } else { String::new() };
    let trim = depth != "none";
    if depth == "low" {
        if let Some(wv) = app.get_webview_window("main") {
            crate::webview2::memory_low(&wv, on);
        }
    }
    // WebView2's browser process (it passes our messages to the pages) and
    // this process keep their priority (the PS button); only their memory is trimmed.
    // While an embedded Discord voice call is active, keep helper QoS normal so
    // WebRTC audio never stutters.
    let voice_active = l.discord.web_in_call();
    let (browser, helpers) = winapi::webview_processes(std::process::id());
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("procQos", json!({ "pids": helpers, "eco": on && !voice_active, "lower": on && !voice_active, "trim": on && trim && !voice_active }), 8000).await;
        if on && trim {
            let mut own = vec![std::process::id()];
            own.extend(browser);
            let _ = sys.request("procQos", json!({ "pids": own, "eco": false, "trim": true }), 8000).await;
        }
    });
    if on {
        crate::steamstore::trim_cache();
        crate::gamepass::trim_cache();
        crate::epicstore::trim_cache();
        crate::store3n::trim_cache();
        crate::achievements::trim_cache(app);
        crate::ext_achievements::trim_cache(app);
        crate::emu_achievements::trim_cache(app);
    } else {
        crate::ds4_battery::wake();
    }
    send(app, "app:sleep", on);
}

pub fn sync_voice_qos(app: &AppHandle) {
    if !asleep(app) {
        return;
    }
    let l = launcher(app);
    let voice_active = l.discord.web_in_call();
    let (_, helpers) = winapi::webview_processes(std::process::id());
    let sys = l.system.clone();
    tauri::async_runtime::spawn(async move {
        let _ = sys.request("procQos", json!({ "pids": helpers, "eco": !voice_active, "lower": !voice_active, "trim": false }), 8000).await;
    });
}

/* ---------------------------------------------------------------- */
/* Pausing the game while a menu is in front                         */
/* ---------------------------------------------------------------- */
// Windows has no safe way to stop a game from reading the controller, so
// while the quick menu (or the home screen) is in front of a running game we
// suspend the game process - but only for games without anti-cheat files.
// The helper resumes everything if the launcher ever goes away.

pub fn schedule_pause(app: &AppHandle) {
    schedule_pause_in(app, 120);
}

fn schedule_pause_in(app: &AppHandle, ms: u64) {
    let gen = launcher(app).games.pause_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        if launcher(&app).games.pause_gen.load(Ordering::SeqCst) == gen {
            update_pause(&app).await;
        }
    });
}

pub async fn update_pause(app: &AppHandle) {
    let l = launcher(app);
    let _one_at_a_time = l.games.pause_lock.lock().await;
    let cur = l.monitor.current();
    let launcher_front = launcher_in_front(app);
    let mut want: Option<u32> = None;
    let mut want_eco: Option<u32> = None;
    if let Some((id, r)) = &cur {
        let age = now_ms() - r.since;
        let settled = age > 15000; // never pause a game that is still starting
        if !settled {
            schedule_pause_in(app, (15000 - age + 200).max(0) as u64);
        }
        let g = library::find(app, id);
        let real_pad = g.as_ref().is_some_and(|g| g["controllerMode"] == "real") && truthy(&setting(app, "controllerPassthrough"));
        // The capture menu never pauses the game (clips must keep recording).
        let menu_open = overlay::visible(app) && overlay::mode(app) != "capture";
        let closing = *l.games.closing_pid.lock().unwrap();
        let paused = *l.games.paused_pid.lock().unwrap();
        if (setting(app, "pauseGames") != false || real_pad) && settled && closing != Some(r.pid) && !l.monitor.has_anti_cheat(id) && (menu_open || launcher_front) {
            let mode = if real_pad { "always".to_string() } else { g.as_ref().and_then(|g| g["pauseMode"].as_str()).filter(|m| !m.is_empty()).unwrap_or("auto").to_string() };
            if mode == "always" {
                want = Some(r.pid);
            } else if mode == "auto" {
                // Connected to a server? Pausing would disconnect it, so let it run.
                let conns = if paused == Some(r.pid) {
                    0.0
                } else {
                    l.system.request("netConns", json!({ "pid": r.pid }), 3000).await.map(|v| crate::util::num(&v)).unwrap_or(1.0)
                };
                if conns == 0.0 {
                    want = Some(r.pid);
                }
            }
        }
        // Not paused (online, say) but behind the home screen: efficiency mode
        // and a lower priority for the game, so the launcher's drawing gets the
        // fast cores. Brawlhalla kept ~3 threads busy behind Home and WebView2's
        // compositor thread then ran 15-50x slower in bursts (Home, Explore and
        // the Library hitched), while HFW, idle in the background, was smooth
        // (debug mode, 2026-12-09). Never behind the quick menu: a match going
        // on behind it must keep its pace. Same rules as pausing otherwise.
        let mode = g.as_ref().and_then(|g| g["pauseMode"].as_str()).unwrap_or("auto");
        if want != Some(r.pid) && launcher_front && settled && closing != Some(r.pid) && setting(app, "pauseGames") != false && mode != "never" && !l.monitor.has_anti_cheat(id) {
            want_eco = Some(r.pid);
        }
    }
    set_game_eco(app, want_eco).await;
    // wait: the helper first waits for all controller buttons to be released,
    // so the game never wakes up with a button stuck down.
    let paused = *l.games.paused_pid.lock().unwrap();
    if let Some(p) = paused.filter(|p| Some(*p) != want) {
        let _ = l.system.request("resume", json!({ "pid": p, "wait": true }), 5000).await;
        *l.games.paused_pid.lock().unwrap() = None;
    }
    let paused = *l.games.paused_pid.lock().unwrap();
    if let Some(w) = want.filter(|w| Some(*w) != paused) {
        let ok = l.system.request("suspend", json!({ "pid": w, "wait": true }), 5000).await.is_ok_and(|v| truthy(&v));
        if ok {
            *l.games.paused_pid.lock().unwrap() = Some(w);
        }
    }
}

/// Efficiency mode for the game behind the launcher (None: no game in it).
/// Off gives the game back its own priority, and Windows decides its mode again.
async fn set_game_eco(app: &AppHandle, want: Option<u32>) {
    let l = launcher(app);
    let cur = *l.games.eco_pid.lock().unwrap();
    if cur == want {
        return;
    }
    if let Some(p) = cur {
        let _ = l.system.request("procQos", json!({ "pids": [p], "eco": false, "lower": false, "game": true }), 3000).await;
        crate::debug::note("gameEco", json!({ "pid": p, "on": false }));
    }
    if let Some(p) = want {
        let _ = l.system.request("procQos", json!({ "pids": [p], "eco": true, "lower": true, "game": true }), 3000).await;
        crate::debug::note("gameEco", json!({ "pid": p, "on": true }));
    }
    *l.games.eco_pid.lock().unwrap() = want;
}

pub async fn resume_now(app: &AppHandle) {
    let l = launcher(app);
    l.games.pause_gen.fetch_add(1, Ordering::SeqCst);
    // A pause still being applied (the helper first waits for the buttons to
    // be released) must finish before we look, or the game stays frozen.
    let _one_at_a_time = l.games.pause_lock.lock().await;
    // The game comes back at full speed.
    set_game_eco(app, None).await;
    let paused = l.games.paused_pid.lock().unwrap().take();
    if let Some(p) = paused {
        let _ = l.system.request("resume", json!({ "pid": p, "wait": true }), 5000).await;
    }
}

pub fn paused_pid(app: &AppHandle) -> Option<u32> {
    *launcher(app).games.paused_pid.lock().unwrap()
}

/* ---------------------------------------------------------------- */

static USER_WINDOWED: AtomicBool = AtomicBool::new(false);

pub fn set_user_windowed(on: bool) {
    USER_WINDOWED.store(on, Ordering::SeqCst);
}

/// Re-assert borderless fullscreen if a game changed display resolution while minimized.
pub fn ensure_fullscreen(app: &AppHandle) {
    if USER_WINDOWED.load(Ordering::SeqCst) || std::env::args().any(|a| a == "--windowed") || !crate::util::truthy(&setting(app, "fullscreen")) {
        return;
    }
    let Some(win) = main_window(app) else { return };
    let h = hwnd_of(&win);
    if h == 0 || !winapi::is_visible(h) || winapi::is_iconic(h) {
        return;
    }
    let fs_flag = win.is_fullscreen().unwrap_or(false);
    let wr = winapi::window_rect(h);
    let mr = winapi::window_monitor_rect(h);
    if !fs_flag || wr.is_some() && mr.is_some() && wr != mr {
        launch_trace(app, false, &format!("ensure_fullscreen fs_flag={fs_flag} wr={wr:?} mr={mr:?}"));
        if fs_flag {
            let _ = win.set_fullscreen(false);
        }
        let _ = win.set_fullscreen(true);
        push_soon(app);
    }
}

fn should_restore_on_exit(restore_setting: bool, was_in_launcher: bool, other_active: bool) -> bool {
    restore_setting && !was_in_launcher && !other_active
}

/// Bring the launcher to the front, optionally navigating somewhere.
pub async fn show_launcher(app: &AppHandle, nav: Option<Value>) {
    let Some(win) = main_window(app) else { return };
    let h = hwnd_of(&win);
    // Ensure no running game or cloud window stays stuck with WS_EX_TOPMOST above the launcher.
    let session_h = overlay::game_window(app)
        .map(|g| g as isize)
        .or_else(|| overlay::active_session_hwnd(app));
    if let Some(gh) = session_h {
        if gh != 0 && gh != h && winapi::is_topmost(gh) {
            winapi::set_topmost(gh, false);
        }
    }
    set_sleep(app, false);
    set_occluded(app, false);
    launcher(app).games.last_main_focus_at.store(now_ms(), Ordering::SeqCst);
    let was_iconic = winapi::is_iconic(h);
    let _ = win.unminimize();
    let _ = win.show();
    winapi::restore_and_show(h);
    if was_iconic {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    ensure_fullscreen(app);
    let l = launcher(app);
    if !l.system.focus_window(h).await || !main_focused(app) {
        // Bypass Windows foreground lock / DirectX mode reset with a brief topmost nudge.
        winapi::set_topmost(h, true);
        winapi::move_top(h);
        winapi::restore_and_show(h);
        let _ = l.system.focus_window(h).await;
        let _ = win.set_focus();
        let keep_top = keep_main_topmost(app);
        if !keep_top {
            winapi::set_topmost(h, false);
        }
    }
    ensure_fullscreen(app);
    // Keep the overlay ripple window on top of main while the reveal wave plays.
    if overlay::visible(app) {
        winapi::move_top(overlay::hwnd(app));
    }
    if let Some(wv) = app.get_webview_window("main") {
        crate::webview2::focus_page(&wv);
    }
    // Re-clear occlusion right before navigating so bridge.js never stalls rAF for launcherDrawn().
    set_occluded(app, false);
    if let Some(nav) = nav {
        send(app, "navigate", nav);
    }
}

/// Restore the launcher after a game or cloud gaming app exits, with one
/// post-settle focus re-check to survive DirectX mode resets or Steam popups.
pub fn restore_on_exit(app: &AppHandle) {
    let overlay_open = overlay::visible(app);
    let was_in_launcher = launcher_in_front(app) && !overlay_open;
    let other_active = !launcher(app).monitor.is_empty() || crate::cloudgaming::any_running();
    let restore = should_restore_on_exit(truthy(&setting(app, "restoreOnExit")), was_in_launcher, other_active);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if overlay_open {
            overlay::hide_now(&app, false).await;
        }
        if restore {
            show_launcher(&app, Some(json!({ "view": "home" }))).await;
            tokio::time::sleep(Duration::from_millis(350)).await;
            let l = launcher(&app);
            if !l.games.quitting.load(Ordering::SeqCst)
                && l.monitor.is_empty()
                && !crate::cloudgaming::any_running()
                && !launcher_in_front(&app)
            {
                show_launcher(&app, None).await;
            }
        }
    });
}

/// Monitor hook: the running list changed.
pub fn on_change(app: &AppHandle, list: Value) {
    send(app, "game:running", list.clone());
    schedule_pause(app);
    update_sleep(app);
    if truthy(&setting(app, "controllerPassthrough")) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            controller::apply_passthrough(&app, false).await;
        });
    }
    // A Steam game's achievements are watched while it runs (their pop-ups).
    crate::achievements::on_running(app, &list);
    // Recording follows the game: OBS's replay buffer runs while one is open.
    let app = app.clone();
    tauri::async_runtime::spawn(async move { crate::obs::on_running(&app, list).await });
}

/// Monitor hook: a game ended after `minutes`.
pub fn on_ended(app: &AppHandle, id: &str, minutes: i64) {
    crate::debug::note("gameEnded", serde_json::json!({ "game": id, "minutes": minutes }));
    let l = launcher(app);
    // It quit while still starting (or during launch handoff): abort handoff
    // immediately so it can never re-minimize the launcher after Alt+F4.
    let watching_this = l.games.launch_watch_id.lock().unwrap().as_deref() == Some(id);
    let handoff_this = {
        let mut h = l.games.handoff_id.lock().unwrap();
        if h.as_deref() == Some(id) {
            *h = None;
            true
        } else {
            false
        }
    };
    if watching_this || handoff_this {
        l.games.launch_ended_at.store(now_ms(), Ordering::SeqCst);
        if handoff_this {
            l.games.launch_watch.fetch_add(1, Ordering::SeqCst);
        }
        set_cover(app, false);
    }
    controller::clear_launching(app, id);
    if minutes > 0 {
        library::add_playtime(app, id, minutes);
    }
    if l.monitor.is_empty() {
        overlay::clear_picture(app);
    }
    send(app, "game:exited", json!({ "id": id, "minutes": minutes, "shortLived": minutes < 1 }));
    restore_on_exit(app);
    if let Some(g) = library::find(app, id) {
        if let Some(appid) = crate::store_manager::steam_appid_for_game(&g) {
            crate::store_manager::on_steam_game_ended(app, appid);
        } else if let Some(app_name) = crate::store_manager::epic_app_name_for_game(&g) {
            crate::store_manager::on_epic_game_ended(app, app_name);
        }
    }
}

/* ---------------------------------------------------------------- */
/* Launching                                                         */
/* ---------------------------------------------------------------- */

/// A running game's window as it is now (a JPEG data URL; null without one):
/// Continue's wave brings it in, as a PS5 does with the game's screen.
pub async fn frame(app: &AppHandle, id: &str) -> Value {
    let l = launcher(app);
    let Some(r) = l.monitor.get(id) else { return Value::Null };
    // A game that was in exclusive fullscreen is minimized now (nothing to
    // capture): the picture taken as its menu opened, as the menu showed it.
    let kept = overlay::picture_of(app, r.pid);
    if let (Some(p), Some((h, _))) = (&kept, overlay::fullscreen_window_of(app, r.pid)) {
        if winapi::is_iconic(h) {
            return json!(p);
        }
    }
    match l.system.request("captureProc", json!({ "pid": r.pid, "width": 1920 }), 900).await {
        Ok(v) => v["data"].as_str().map(|d| json!(format!("data:image/jpeg;base64,{d}"))).or(kept.map(|p| json!(p))).unwrap_or(Value::Null),
        Err(_) => kept.map_or(Value::Null, |p| json!(p)),
    }
}

/// The game under the in-game menu as it is now (a JPEG data URL): the window
/// that was in front when the menu opened if it's a running game's, else the
/// most recent game's own window (never another program's).
pub async fn menu_frame(app: &AppHandle, front: Option<i64>) -> Option<String> {
    let l = launcher(app);
    let list = l.monitor.list();
    let pids: Vec<u64> = list.as_array().map(|a| a.iter().filter_map(|r| r["pid"].as_u64()).collect()).unwrap_or_default();
    let req = match front.filter(|h| pids.contains(&(winapi::window_pid(*h as isize) as u64))) {
        Some(h) => ("captureWindow", json!({ "hwnd": h, "width": 1920 })),
        None => {
            let (_, r) = l.monitor.current()?;
            ("captureProc", json!({ "pid": r.pid, "width": 1920 }))
        }
    };
    let v = l.system.request(req.0, req.1, 900).await.ok()?;
    v["data"].as_str().map(|d| format!("data:image/jpeg;base64,{d}"))
}

pub async fn continue_game(app: &AppHandle, id: &str) -> Value {
    let l = launcher(app);
    let Some(r) = l.monitor.get(id) else {
        crate::debug::failure("game", "continue", "not found");
        return json!({ "continued": false });
    };
    resume_now(app).await;
    if overlay::visible(app) {
        overlay::hide_now(app, false).await;
    }
    // Grant foreground transfer from the active launcher window to the game process.
    winapi::allow_set_foreground_pid(r.pid);
    // A game that was in exclusive fullscreen goes back onto its own monitor first.
    let target = overlay::fullscreen_window_of(app, r.pid);
    let mut ok = match target {
        Some((h, rect)) => l.system.focus_window_onto(h, rect).await,
        None => l.system.request("focusProc", json!({ "pid": r.pid }), 4000).await.is_ok_and(|v| truthy(&v)),
    };
    if !ok {
        ok = winapi::focus_process_window(r.pid);
    }
    if crate::debug::on() {
        crate::debug::note("restore", json!({ "pid": r.pid, "exclusive": target.is_some(), "ok": ok,
            "foregroundMatches": crate::winapi::window_pid(crate::winapi::foreground_hwnd()) == r.pid }));
    }
    if ok && setting(app, "onLaunch") == "minimize" {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if let Some(w) = main_window(&app) {
                if !main_focused(&app) {
                    let _ = w.minimize();
                }
            }
        });
    }
    json!({ "continued": ok })
}

pub async fn launch(app: &AppHandle, id: &str) -> Result<Value, String> {
    crate::debug::note("launch", serde_json::json!({ "game": id }));
    let l = launcher(app);
    let Some(g) = library::find(app, id) else { return Err("Game not found".into()) };
    // Already running: bring it back instead of starting a second copy.
    if l.monitor.get(id).is_some() {
        return Ok(continue_game(app, id).await);
    }
    if crate::storage::moving(app, id) {
        return Err("Wait for this game to finish moving.".into());
    }
    l.monitor.note_launch(id);
    controller::note_launching(app, id);
    controller::apply_emulation(app);
    if g["source"] == "emulator" && emulators::PLATFORMS.contains(&g["platform"].as_str().unwrap_or("")) {
        let note = match controller::apply_switch_players(app, &g).await {
            Ok(n) => n,
            Err(e) => {
                eprintln!("[switch players] {e}");
                Some("The emulator’s players couldn’t be set up.".to_string())
            }
        };
        if let Some(note) = note {
            send(app, "notify", json!({ "title": g["name"], "body": note, "icon": "gamepad", "kind": "game", "gameId": g["id"] }));
        }
    }
    // The other emulators: the players' controllers, and Kyty's start script.
    if g["source"] == "emulator" && g["emu"].is_string() {
        let note = match controller::prepare_emu_launch(app, &g).await {
            Ok(n) => n,
            Err(e) => {
                eprintln!("[emu launch] {e}");
                Some(e)
            }
        };
        if let Some(note) = note {
            send(app, "notify", json!({ "title": g["name"], "body": note, "icon": "gamepad", "kind": "game", "gameId": g["id"] }));
        }
    }
    {
        // It never showed up: back to the usual controller.
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(91000)).await;
            controller::apply_emulation(&app);
        });
    }
    let prefer_direct = truthy(&setting(app, "preferDirect"));
    // Play time, "running" state and returning to the launcher are handled by
    // the game monitor, which also sees games started through Steam / Epic.
    let result = match crate::launcher::launch_game(app, &l.system, &g, prefer_direct).await {
        Ok(v) => v,
        Err(e) => {
            l.monitor.forget_launch(id);
            controller::clear_launching(app, id);
            return Err(e);
        }
    };
    // Only a successful handoff counts as a play. This also saves a newly found direct target.
    library::note_launch(app, id);
    crate::store3n::maybe_auto_fullscreen(&g);
    monitor::poke(app, 300);
    let app2 = app.clone();
    let id2 = id.to_string();
    let is_epic = g["source"] == "epic";
    let dirs = game_dirs(&g);
    when_game_shows(app, id, move |game_hwnd| {
        send(&app2, "game:started", json!({ "id": id2 }));
        handoff_and_minimize(app2, id2, game_hwnd, dirs, is_epic);
    });
    Ok(result)
}

/* Minimizing (or quitting) waits until the game is actually on screen, so
   the launcher never drops to the desktop while a game is still loading.
   Multiplayer games often show a small anti-cheat window first (Easy
   Anti-Cheat, EA Javelin, BattlEye); those don't count. A game window
   counts once it covers the screen (fullscreen/borderless), or has been up
   at a windowed size for a while. Meanwhile the launcher's Starting… screen
   stays on top, so pre-fullscreen splashes open behind it and are never seen. */
static BOOTSTRAP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)easyanticheat|^eac|eac_|_eac|start_protected_game|eaanticheat|anticheat|battleye|_be$|^be(service|_)|gamelaunchhelper|crashreport|splash").unwrap()
});

fn game_dirs(g: &Value) -> Vec<String> {
    let exe = g["exe"]
        .as_str()
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .or_else(|| (g["launch"]["type"] == "exe").then(|| g["launch"]["target"].as_str().unwrap_or("").to_string()).filter(|e| !e.is_empty()));
    let mut dirs: Vec<String> = std::iter::once(g["installDir"].clone())
        .chain(g["altDirs"].as_array().cloned().unwrap_or_default())
        .filter_map(|d| d.as_str().filter(|s| !s.is_empty()).map(str::to_string))
        .collect();
    if dirs.is_empty() {
        if let Some(e) = exe {
            dirs.push(crate::util::dirname(&e));
        }
    }
    dirs
}

fn is_fullscreen_win(w: &Value, excl_fs: bool) -> bool {
    let hwnd = w["hwnd"].as_i64().unwrap_or(0) as isize;
    let mw = if n(w, "mw") != 0.0 { n(w, "mw") } else { 1920.0 };
    let mh = if n(w, "mh") != 0.0 { n(w, "mh") } else { 1080.0 };
    if excl_fs && n(w, "w") >= 200.0 && n(w, "h") >= 140.0 {
        return true;
    }
    !winapi::has_caption(hwnd) && n(w, "w") >= 0.90 * mw && n(w, "h") >= 0.90 * mh
}

fn is_large_win(w: &Value) -> bool {
    let mw = if n(w, "mw") != 0.0 { n(w, "mw") } else { 1920.0 };
    let mh = if n(w, "mh") != 0.0 { n(w, "mh") } else { 1080.0 };
    n(w, "w") * n(w, "h") >= 0.35 * mw * mh
}

fn best_real_window(real: &[Value], excl_fs: bool) -> Option<Value> {
    real.iter()
        .max_by_key(|w| {
            let fs = u8::from(is_fullscreen_win(w, excl_fs));
            let fg = u8::from(truthy(&w["fg"]));
            let area = (n(w, "w").max(0.0) * n(w, "h").max(0.0)) as u64;
            (fs, fg, area)
        })
        .cloned()
}

fn launch_trace(app: &AppHandle, reset: bool, msg: &str) {
    if !crate::debug::on() {
        return;
    }
    let p = launcher(app).dirs.data.join("logs").join("launch-trace.log");
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let line = if reset {
        format!("\n--- [{}] {} ---\n", now_ms(), msg)
    } else {
        format!("[{}] {}\n", now_ms(), msg)
    };
    let too_big = reset && std::fs::metadata(&p).is_ok_and(|m| m.len() > 64 * 1024);
    if too_big {
        let _ = std::fs::write(&p, line);
    } else if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

fn snap_wins(wins: &[Value]) -> String {
    wins.iter()
        .map(|w| {
            let hwnd = w["hwnd"].as_i64().unwrap_or(0) as isize;
            format!(
                "{}:{}x{}/{}x{}:fg={}:ic={}:cap={}:{}",
                hwnd,
                w["w"].as_i64().unwrap_or(0),
                w["h"].as_i64().unwrap_or(0),
                w["mw"].as_i64().unwrap_or(0),
                w["mh"].as_i64().unwrap_or(0),
                truthy(&w["fg"]),
                truthy(&w["iconic"]),
                winapi::has_caption(hwnd),
                w["name"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Keep guarding focus across multi-window startup handoffs (Window #1 -> #2 -> #3)
/// and delay minimizing until the active game window settles cleanly.
fn handoff_and_minimize(app: AppHandle, id: String, game_hwnd: isize, dirs: Vec<String>, is_epic: bool) {
    let mode = setting(&app, "onLaunch").as_str().unwrap_or("").to_string();
    let post_token = launcher(&app).games.launch_watch.load(Ordering::SeqCst);
    *launcher(&app).games.handoff_id.lock().unwrap() = Some(id.clone());
    launch_trace(&app, false, &format!("handoff start id={id} hwnd={game_hwnd} mode={mode} epic={is_epic} excl={}", winapi::exclusive_fullscreen()));
    tauri::async_runtime::spawn(async move {
        let clear_handoff = |a: &AppHandle, gid: &str| {
            let l = launcher(a);
            let mut h = l.games.handoff_id.lock().unwrap();
            if h.as_deref() == Some(gid) {
                *h = None;
            }
        };
        let sys = launcher(&app).system.clone();
        if mode == "close" {
            // Give multi-window starters a brief moment to hand off foreground rights before quitting.
            if game_hwnd != 0 {
                winapi::allow_set_foreground(game_hwnd);
                let _ = sys.focus_window(game_hwnd).await;
            }
            if !winapi::exclusive_fullscreen() {
                tokio::time::sleep(Duration::from_millis(900)).await;
            }
            clear_handoff(&app, &id);
            if launcher(&app).games.launch_watch.load(Ordering::SeqCst) == post_token {
                quit(&app);
            }
            return;
        }
        let want_minimize = mode == "minimize";
        if game_hwnd == 0 && dirs.is_empty() {
            if want_minimize {
                tokio::time::sleep(Duration::from_millis(350)).await;
                if let Some(win) = main_window(&app) {
                    if !main_focused(&app) && !overlay::visible(&app) {
                        let _ = win.minimize();
                    }
                }
            }
            clear_handoff(&app, &id);
            return;
        }
        if game_hwnd != 0 {
            winapi::allow_set_foreground(game_hwnd);
            if winapi::is_iconic(game_hwnd) || winapi::foreground_hwnd() != game_hwnd {
                let _ = sys.focus_window(game_hwnd).await;
            }
        }
        let start = now_ms();
        let mut target = game_hwnd;
        let mut target_was_fs = winapi::exclusive_fullscreen();
        let mut seen_hwnds: std::collections::HashSet<i64> = std::collections::HashSet::new();
        if target != 0 {
            seen_hwnds.insert(target as i64);
        }
        let mut stable_since = if target != 0 && winapi::foreground_hwnd() == target && !winapi::is_iconic(target) { start } else { 0i64 };
        let mut minimized_done = false;
        let mut minimized_at = 0i64;
        let mut last_switch_at = start;
        let mut last_h_snap = String::new();
        let mut stable_checks = 0;
        loop {
            // Stay responsive during the transition, then back off for a stable fullscreen game.
            tokio::time::sleep(Duration::from_millis(if stable_checks > 6 { 600 } else { 200 })).await;
            let now = now_ms();
            if now - start > 15_000 {
                break;
            }
            let l = launcher(&app);
            if l.games.launch_watch.load(Ordering::SeqCst) != post_token || main_window(&app).is_none() || overlay::visible(&app) {
                break;
            }
            let closing_this = {
                let closing = *l.games.closing_pid.lock().unwrap();
                l.monitor.get(&id).is_some_and(|r| Some(r.pid) == closing)
            };
            if closing_this {
                break;
            }
            let ended = l.games.launch_ended_at.load(Ordering::SeqCst);
            if ended != 0 && l.monitor.get(&id).is_none() && now - ended > 4000 {
                break;
            }
            let fg_now = winapi::foreground_hwnd();
            if target != 0 && !winapi::is_window(target) {
                monitor::poke(&app, 120);
            }
            stable_checks = if fg_now == target && target_was_fs && target != 0 { stable_checks + 1 } else { 0 };
            let main_h = main_hwnd(&app);
            if minimized_done && fg_now == main_h && now - minimized_at > 700 {
                break;
            }
            let excl_fs = winapi::exclusive_fullscreen();
            if !dirs.is_empty() {
                if let Ok(v) = sys.request("dirWindows", json!({ "dirs": dirs }), 2000).await {
                    let wins = v.as_array().cloned().unwrap_or_default();
                    let snap = if crate::debug::on() { snap_wins(&wins) } else { String::new() };
                    if snap != last_h_snap {
                        last_h_snap = snap.clone();
                        launch_trace(&app, false, &format!("handoff +{}ms target={target} fg={fg_now} excl={excl_fs} min={minimized_done} wins=[{snap}]", now - start));
                    }
                    let non_boot: Vec<Value> = wins.into_iter().filter(|w| !BOOTSTRAP.is_match(w["name"].as_str().unwrap_or(""))).collect();
                    let (min_w, min_h) = if excl_fs { (200.0, 140.0) } else { (320.0, 200.0) };
                    let real: Vec<Value> = non_boot.iter().filter(|w| !truthy(&w["iconic"]) && n(w, "w") >= min_w && n(w, "h") >= min_h).cloned().collect();
                    if let Some(t) = non_boot.iter().find(|w| w["hwnd"].as_i64() == Some(target as i64)) {
                        if is_fullscreen_win(t, excl_fs) {
                            target_was_fs = true;
                        }
                    }
                    let cand = best_real_window(&real, excl_fs).or_else(|| {
                        if target == 0 || !winapi::is_window(target) {
                            non_boot.iter().find(|w| truthy(&w["iconic"])).cloned()
                        } else {
                            None
                        }
                    });
                    if let Some(c) = cand {
                        let c_hwnd = c["hwnd"].as_i64().unwrap_or(0) as isize;
                        let c_fs = is_fullscreen_win(&c, excl_fs);
                        let should_switch = c_hwnd != 0
                            && c_hwnd != target
                            && (!winapi::is_window(target)
                                || !winapi::is_visible(target)
                                || !seen_hwnds.contains(&(c_hwnd as i64))
                                || (c_fs && !target_was_fs));
                        if should_switch {
                            seen_hwnds.insert(c_hwnd as i64);
                            target = c_hwnd;
                            target_was_fs = c_fs;
                            stable_since = 0;
                            last_switch_at = now;
                            monitor::follow_window(&app, target).await;
                            winapi::allow_set_foreground(target);
                            let _ = sys.focus_window(target).await;
                            if !minimized_done {
                                winapi::place_behind(main_h, target);
                            }
                        }
                    }
                }
            }
            if target != 0 && winapi::is_window(target) {
                let fg = winapi::foreground_hwnd();
                let iconic = winapi::is_iconic(target);
                let launcher_hung_on_top = fg == main_h && (now - last_switch_at <= 2500 || (minimized_done && now - minimized_at <= 700));
                let bad_fg = fg == 0
                    || winapi::is_desktop_window(fg)
                    || (seen_hwnds.contains(&(fg as i64)) && fg != target)
                    || launcher_hung_on_top;
                if (iconic && (bad_fg || (minimized_done && now - minimized_at <= 2500))) || (fg != target && bad_fg) {
                    winapi::allow_set_foreground(target);
                    let _ = sys.focus_window(target).await;
                    if !minimized_done {
                        winapi::place_behind(main_h, target);
                    }
                    stable_since = 0;
                }
            }
            if want_minimize && !minimized_done {
                let target_ok = target != 0 && winapi::is_window(target) && !winapi::is_iconic(target) && winapi::foreground_hwnd() == target;
                stable_since = if target_ok { if stable_since == 0 { now } else { stable_since } } else { 0 };
                let ready = (excl_fs && stable_since != 0 && now - stable_since >= 750)
                    || (target_was_fs && stable_since != 0 && now - stable_since >= 1200)
                    || (now - start >= 3200 && target_ok)
                    || (now - start >= 5000 && !main_focused(&app));
                let still_active = {
                    let l = launcher(&app);
                    l.games.launch_watch.load(Ordering::SeqCst) == post_token && l.monitor.get(&id).is_some()
                };
                if ready && still_active && !main_focused(&app) && !overlay::visible(&app) {
                    if let Some(win) = main_window(&app) {
                        launch_trace(&app, false, &format!("handoff +{}ms -> win.minimize() target={target} excl={excl_fs} target_was_fs={target_was_fs}", now - start));
                        let _ = win.minimize();
                    }
                    minimized_done = true;
                    minimized_at = now_ms();
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    if target != 0 && winapi::is_window(target) && (winapi::is_iconic(target) || winapi::foreground_hwnd() != target) {
                        winapi::allow_set_foreground(target);
                        let _ = sys.focus_window(target).await;
                    }
                }
            }
        }
        clear_handoff(&app, &id);
    });
}

pub fn set_cover(app: &AppHandle, on: bool) {
    let l = launcher(app);
    let h = main_hwnd(app);
    if h == 0 || l.games.cover_on.load(Ordering::SeqCst) == on {
        return;
    }
    if on {
        if !winapi::is_visible(h) || winapi::is_iconic(h) {
            return;
        }
        l.games.cover_on.store(true, Ordering::SeqCst);
        winapi::set_topmost(h, true);
        winapi::move_top(h);
    } else {
        l.games.cover_on.store(false, Ordering::SeqCst);
        winapi::set_topmost(h, false);
    }
}

pub fn stop_watch(app: &AppHandle) {
    let g = &launcher(app).games;
    g.launch_watch.fetch_add(1, Ordering::SeqCst);
    *g.launch_watch_id.lock().unwrap() = None;
    set_cover(app, false);
}

fn n(v: &Value, k: &str) -> f64 {
    crate::util::num(&v[k])
}

fn when_game_shows(app: &AppHandle, id: &str, then: impl FnOnce(isize) + Send + 'static) {
    let l = launcher(app);
    let token = l.games.launch_watch.fetch_add(1, Ordering::SeqCst) + 1;
    *l.games.launch_watch_id.lock().unwrap() = Some(id.to_string());
    l.games.launch_ended_at.store(0, Ordering::SeqCst);
    let g = library::find(app, id).unwrap_or(Value::Null);
    let dirs = game_dirs(&g);
    let is_epic = g["source"] == "epic";
    set_cover(app, true);
    launch_trace(app, true, &format!("watch start id={id} epic={is_epic} dirs={dirs:?} main_hwnd={} overlay_hwnd={}", main_hwnd(app), overlay::hwnd(app)));
    let app = app.clone();
    let id = id.to_string();
    tauri::async_runtime::spawn(async move {
        let l = launcher(&app);
        let current = || l.games.launch_watch.load(Ordering::SeqCst) == token;
        let t0 = now_ms();
        let mut first_seen: HashMap<i64, i64> = HashMap::new();
        let mut first_small: HashMap<i64, i64> = HashMap::new();
        let mut first_iconic: HashMap<i64, i64> = HashMap::new();
        let (mut fs_since, mut foreign_since, mut away_since) = (0i64, 0i64, 0i64);
        let mut last_w_snap = String::new();
        let mut last_fg_log = -1i64;
        let mut then = Some(then);
        let finish = |gave_up: bool| {
            stop_watch(&app);
            if gave_up {
                send(&app, "game:started", json!({ "id": id, "gaveUp": true }));
            }
        };
        if !is_epic {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
        loop {
            if !current() || main_window(&app).is_none() {
                return;
            }
            let now = now_ms();
            if now - t0 > 180_000 {
                return finish(true); // never showed up: leave the launcher alone
            }
            let ended = l.games.launch_ended_at.load(Ordering::SeqCst);
            if ended != 0 && l.monitor.get(&id).is_none() && now - ended > 15000 {
                return finish(true); // it quit and didn't come back
            }
            let excl_fs = winapi::exclusive_fullscreen();
            if now - t0 > 90_000 || excl_fs {
                set_cover(&app, false);
            }
            let focused = main_focused(&app) && !main_minimized(&app);
            away_since = if focused { 0 } else if away_since == 0 { now } else { away_since };
            let fg = l.system.foreground().await;
            let mut game: Option<Value> = None;
            if !dirs.is_empty() {
                let wins = l.system.request("dirWindows", json!({ "dirs": dirs }), 4000).await.ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let snap = if crate::debug::on() { snap_wins(&wins) } else { String::new() };
                let fg_hwnd_dbg = fg.as_ref().and_then(|f| f["hwnd"].as_i64()).unwrap_or(0);
                if crate::debug::on() && (snap != last_w_snap || fg_hwnd_dbg != last_fg_log) {
                    last_w_snap = snap.clone();
                    last_fg_log = fg_hwnd_dbg;
                    let fg_name_dbg = fg.as_ref().and_then(|f| f["name"].as_str()).unwrap_or("");
                    launch_trace(&app, false, &format!("watch +{}ms cover={} excl={excl_fs} fg={fg_hwnd_dbg}({fg_name_dbg}) wins=[{snap}]", now - t0, l.games.cover_on.load(Ordering::SeqCst)));
                }
                let dir_hwnds: Vec<i64> = wins.iter().filter_map(|w| w["hwnd"].as_i64()).collect();
                let non_boot: Vec<Value> = wins.into_iter().filter(|w| !BOOTSTRAP.is_match(w["name"].as_str().unwrap_or(""))).collect();
                let (min_w, min_h) = if excl_fs { (200.0, 140.0) } else { (320.0, 200.0) };
                let real: Vec<Value> = non_boot.iter().filter(|w| !truthy(&w["iconic"]) && n(w, "w") >= min_w && n(w, "h") >= min_h).cloned().collect();

                for w in &real {
                    let h = w["hwnd"].as_i64().unwrap_or(0);
                    first_seen.entry(h).or_insert(now);
                }
                for w in non_boot.iter().filter(|w| !truthy(&w["iconic"]) && n(w, "w") >= 200.0 && n(w, "h") >= 140.0) {
                    let h = w["hwnd"].as_i64().unwrap_or(0);
                    first_small.entry(h).or_insert(now);
                }
                for w in non_boot.iter().filter(|w| truthy(&w["iconic"])) {
                    let h = w["hwnd"].as_i64().unwrap_or(0);
                    first_iconic.entry(h).or_insert(now);
                }
                let small_blocked = real.is_empty()
                    && non_boot.iter().any(|w| {
                        !truthy(&w["iconic"])
                            && n(w, "w") >= 200.0
                            && n(w, "h") >= 140.0
                            && now - first_small.get(&w["hwnd"].as_i64().unwrap_or(0)).copied().unwrap_or(now) >= 700
                    });
                let iconic_blocked = real.is_empty()
                    && non_boot.iter().any(|w| {
                        truthy(&w["iconic"])
                            && now - first_iconic.get(&w["hwnd"].as_i64().unwrap_or(0)).copied().unwrap_or(now) >= 500
                    });
                if small_blocked || iconic_blocked {
                    set_cover(&app, false);
                }
                let fs_win = best_real_window(&real, excl_fs).filter(|w| is_fullscreen_win(w, excl_fs));
                fs_since = if fs_win.is_some() { if fs_since == 0 { now } else { fs_since } } else { 0 };
                let settle_ms = if excl_fs { 400 } else { 900 };
                game = if fs_win.is_some() && now - fs_since >= settle_ms {
                    fs_win
                } else {
                    let large_windowed = real
                        .iter()
                        .find(|w| is_large_win(w) && now - first_seen.get(&w["hwnd"].as_i64().unwrap_or(0)).copied().unwrap_or(now) >= 12000)
                        .cloned();
                    let normal = large_windowed.or_else(|| {
                        real.iter()
                            .find(|w| now - first_seen.get(&w["hwnd"].as_i64().unwrap_or(0)).copied().unwrap_or(now) >= 12000 && n(w, "w") >= 640.0 && n(w, "h") >= 360.0)
                            .cloned()
                    });
                    normal
                        .or_else(|| {
                            if real.is_empty() {
                                non_boot
                                    .iter()
                                    .find(|w| {
                                        !truthy(&w["iconic"])
                                            && n(w, "w") >= 200.0
                                            && n(w, "h") >= 140.0
                                            && now - first_small.get(&w["hwnd"].as_i64().unwrap_or(0)).copied().unwrap_or(now) >= 8000
                                    })
                                    .cloned()
                            } else {
                                None
                            }
                        })
                        .or_else(|| {
                            if real.is_empty() {
                                non_boot
                                    .iter()
                                    .find(|w| truthy(&w["iconic"]) && now - first_iconic.get(&w["hwnd"].as_i64().unwrap_or(0)).copied().unwrap_or(now) >= 600)
                                    .cloned()
                            } else {
                                None
                            }
                        })
                };
                // Something outside the game is asking for attention (a store
                // sign-in, an update, an anti-cheat error): stop covering it.
                // Never treat our own windows, the launching game's own windows,
                // or the Windows desktop/taskbar shell as a foreign prompt.
                let fg_hwnd = fg.as_ref().and_then(|f| f["hwnd"].as_i64()).unwrap_or(0);
                let ours = fg_hwnd == main_hwnd(&app) as i64 || (fg_hwnd != 0 && fg_hwnd == overlay::hwnd(&app) as i64);
                let is_game_win = fg_hwnd != 0 && dir_hwnds.contains(&fg_hwnd);
                let is_desktop = winapi::is_desktop_window(fg_hwnd as isize);
                let foreign = fg.as_ref().is_some_and(|f| !ours && !is_game_win && !is_desktop && game.is_none() && !BOOTSTRAP.is_match(f["name"].as_str().unwrap_or("")) && n(f, "w") >= 300.0 && n(f, "h") >= 200.0);
                foreign_since = if foreign { if foreign_since == 0 { now } else { foreign_since } } else { 0 };
                if foreign_since != 0 && now - foreign_since > 3000 {
                    set_cover(&app, false);
                }
            } else if away_since != 0 && now - away_since > 5000 {
                // Nothing to look for (some store apps): something else has been
                // in front for a while, so that is the game.
                finish(false);
                if let Some(f) = then.take() {
                    f(0);
                }
                return;
            }
            if !current() {
                return;
            }
            if let Some(w) = game {
                let hwnd = w["hwnd"].as_i64().unwrap_or(0) as isize;
                launch_trace(&app, false, &format!("watch +{}ms MATCHED hwnd={hwnd} w={} h={} mw={} mh={} fs={} large={}", now - t0, n(&w, "w"), n(&w, "h"), n(&w, "mw"), n(&w, "mh"), is_fullscreen_win(&w, excl_fs), is_large_win(&w)));
                monitor::tick(&app).await;
                monitor::follow_window(&app, hwnd).await;
                if !current() {
                    return;
                }
                finish(false);
                winapi::allow_set_foreground(hwnd);
                l.system.focus_window(hwnd).await;
                winapi::place_behind(main_hwnd(&app), hwnd);
                if let Some(f) = then.take() {
                    f(hwnd);
                }
                return;
            }
            monitor::poke(&app, 0);
            tokio::time::sleep(Duration::from_millis(if is_epic { 120 } else { 200 })).await;
        }
    });
}

pub async fn close(app: &AppHandle, id: &str, from_overlay: bool) -> bool {
    let l = launcher(app);
    *l.games.closing_pid.lock().unwrap() = l.monitor.get(id).map(|r| r.pid);
    if l.games.paused_pid.lock().unwrap().is_some() {
        resume_now(app).await;
    }
    if from_overlay {
        // Put the home screen up in front of the game first and close the game
        // behind it, so the desktop never shows in between. The home screen
        // keeps the focus: the menu took it back from the launcher, and once
        // hidden it went to the window under it, the game (the launcher then
        // sat unfocused and fell asleep when a game didn't close).
        overlay::release_focus(app);
        show_launcher(app, Some(json!({ "view": "home" }))).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        overlay::hide_now(app, false).await;
        let h = main_hwnd(app);
        if h != 0 {
            l.system.focus_window(h).await;
            if let Some(wv) = app.get_webview_window("main") {
                crate::webview2::focus_page(&wv);
            }
        }
    }
    let r = monitor::close(app, id).await;
    *l.games.closing_pid.lock().unwrap() = None;
    r
}

/* ---------------------------------------------------------------- */
/* Steam downloads: while Steam is asked to update a game it shows    */
/* its window; the launcher stays in front of it.                     */
/* ---------------------------------------------------------------- */

pub fn downloads_cover(app: &AppHandle, on: bool) {
    let l = launcher(app);
    let h = main_hwnd(app);
    if h == 0 {
        return;
    }
    if on {
        let front = launcher_in_front(app);
        l.games.dl_cover.store(front, Ordering::SeqCst);
        if front {
            winapi::set_topmost(h, true);
        }
    } else if l.games.dl_cover.swap(false, Ordering::SeqCst) {
        if !l.games.cover_on.load(Ordering::SeqCst) {
            winapi::set_topmost(h, false);
        }
        let sys = l.system.clone();
        tauri::async_runtime::spawn(async move {
            sys.focus_window(h).await;
        });
    }
}

/// Steam's install dialog is answered: back to the launcher (if it was the one in use).
pub fn downloads_focus(app: &AppHandle) {
    let l = launcher(app);
    let h = main_hwnd(app);
    if h != 0 && winapi::is_visible(h) && !winapi::is_iconic(h) && l.monitor.is_empty() {
        let sys = l.system.clone();
        tauri::async_runtime::spawn(async move {
            sys.focus_window(h).await;
        });
    }
}

/* ---------------------------------------------------------------- */
/* Quitting                                                          */
/* ---------------------------------------------------------------- */

/// app.quit(): resume a paused game, close OBS cleanly first (it was started
/// by the launcher, in the tray). That can take a while (giving OBS its own
/// profile and scenes back, then waiting for it to exit), so the launcher is
/// gone from the screen at once and the clean-up gets 8 s at most.
pub fn quit(app: &AppHandle) {
    let l = launcher(app);
    if l.games.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(p) = paused_pid(app) {
        let sys = l.system.clone();
        tauri::async_runtime::spawn(async move {
            let _ = sys.request("resume", json!({ "pid": p }), 8000).await;
        });
    }
    // (The helper also gives games their own mode back when it exits.)
    if let Some(p) = *l.games.eco_pid.lock().unwrap() {
        let sys = l.system.clone();
        tauri::async_runtime::spawn(async move {
            let _ = sys.request("procQos", json!({ "pids": [p], "eco": false, "lower": false, "game": true }), 8000).await;
        });
    }
    if crate::obs::connected(app) {
        for label in ["main", "overlay"] {
            if let Some(w) = app.get_webview_window(label) {
                let _ = w.hide();
            }
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(8), crate::obs::shutdown(&app)).await;
            app.exit(0);
        });
    } else {
        app.exit(0);
    }
}

/// RunEvent::ExitRequested: true keeps the app running (quit() finishes it).
pub fn before_quit(app: &AppHandle) -> bool {
    if launcher(app).games.quitting.load(Ordering::SeqCst) {
        return false;
    }
    quit(app);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_on_exit_decision_respects_setting_focus_and_other_apps() {
        assert!(should_restore_on_exit(true, false, false));
        assert!(!should_restore_on_exit(false, false, false));
        assert!(!should_restore_on_exit(true, true, false));
        assert!(!should_restore_on_exit(true, false, true));
    }

    #[test]
    fn steam_win_event_suppression_blocks_controller_popups_but_allows_manual_switch() {
        assert!(should_suppress_steam_event(true, false, false, true, false, false, false, true, 0, false));
        assert!(should_suppress_steam_event(false, true, false, true, false, false, false, true, 0, false));
        assert!(should_suppress_steam_event(false, false, true, false, true, false, false, false, 800, true));
        assert!(!should_suppress_steam_event(false, false, true, true, true, false, false, false, 800, true));
        assert!(!should_suppress_steam_event(false, false, false, false, true, false, false, false, 800, true));
        assert!(!should_suppress_steam_event(false, false, true, false, true, true, true, false, 100, true));
        assert!(!should_suppress_steam_event(false, false, true, false, true, true, true, true, 1000, true));
        assert!(!should_suppress_steam_event(false, false, true, false, true, true, true, false, 1000, false));
    }
}
