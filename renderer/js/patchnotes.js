// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

// What changed in each version, for the full-screen What's New after an
// update (ui/whatsnew.js; app.js shows it once per version, after the cold
// boot, to someone who updated). Only versions with notes here get one.
// The text is English, translated like the rest of the interface (t()).

export const NOTES = {
  '2.5.0': {
    from: '2.4.0',
    summary: [
      ['Discord Console App (Full-Screen, 0 MB Idle RAM)', '1-click QR/password login, native Discord tile on the Games carousel with custom studio backdrop, background voice calls, and 100% WebView2 destruction outside calls.'],
      ['Controller Virtual Keyboard Fixes', 'Fixed controller freeze in Discord chat, direct Send (R2) message sending, reliable Circle/B cancel, and hit-rect detection so switching chats never opens the keyboard unexpectedly.'],
      ['System Requirements on Owned Games', 'On-demand cached System Requirements (Minimum & Recommended) card directly on owned Steam, Epic Games, and 3N Store game hubs with localized PT-BR support.'],
      ['Epic Games Achievements Fix', 'Migrated Epic achievements to Epic’s GraphQL API with automatic Legendary auth refresh, PT-BR/en-US fallback, and overlay CSP icon support.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['Discord Console App (Full-Screen, 0 MB Idle RAM)', 'Added 1-click embedded Discord Web (persist:discord-web) with QR code or password sign-in, no Client ID or Developer Portal needed. Discord sits directly on the Games carousel with a custom 1080p studio backdrop, runs truly full-screen with no top bar, keeps voice calls alive during games with Control Center mute/deafen/leave controls, and destroys its WebView2 completely (0 MB RAM) when closed outside a call.'],
          ['Controller Virtual Keyboard Fixes', 'Fixed Win32 focus handoff between WebView2 guests and launcher overlays so the on-screen keyboard never freezes on controller. Added direct Send (R2) message sending, clean Circle/B cancellation, SlateJS zero-width stripping, and click hit-rect checks so switching servers, channels, or friends never triggers the keyboard automatically.'],
          ['System Requirements on Owned Games', 'Added an on-demand cached System Requirements card (Minimum & Recommended) right on owned Steam, Epic Games, and 3N Store game hubs, with Epic-to-Steam fallback and localized PT-BR formatting.'],
          ['Epic Games Achievements Fix', 'Replaced the retired Epic REST endpoint (HTTP 404) with Epic’s GraphQL API (productAchievementsRecordBySandbox & playerAchievementGameRecordsBySandbox), added serialized Legendary auth refresh (5-min cooldown), PT-BR/en-US fallback, and Epic icon CSP allowance in the in-game overlay.'],
        ],
      },
    ],
  },
  '2.4.0': {
    from: '2.3.0',
    summary: [
      ['On-Demand Steam & Epic Games', 'Zero background store RAM at rest: Steam and Epic open silently only for games or downloads, wait for Cloud Sync, and close automatically.'],
      ['1-Click Account Sign-In & Steam Avatar Sync', 'Dedicated Steam, Epic Games, and Xbox sign-in sections in Users and Accounts, embedded Steam login with Steam Guard QR, and automatic Steam profile picture.'],
      ['Faster Epic Games Downloads', 'Parallel Epic CDN latency benchmark, high-speed HTTP chunk downloads with automatic HTTPS fallback, 24 workers, and instant EcoQoS lift during downloads.'],
      ['Zero-Quality-Loss Optimizations & Focused 3N Store', 'Suspended parked YouTube TV WebView2, adaptive DualShock 4 polling, pooled HTTP clients, sleep cache trim, and 3N Store focused on native PC recompilations.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['On-Demand Steam & Epic Games', 'Steam and Epic Games now stay closed at launcher startup (0 MB idle RAM) and launch silently only when starting a game or download. After closing a game, the launcher waits safely for Steam/Epic Cloud Sync and refreshes achievements/playtime before shutting down launcher-owned sessions, without ever closing a client you opened manually.'],
          ['1-Click Account Sign-In & Steam Avatar Sync', 'Reorganized Settings › Users and Accounts with dedicated Steam, Epic Games, and Xbox sections. Sign in to Steam directly inside the launcher (password or Steam Guard QR) with automatic Steam profile picture sync for your active 3N Launcher profile, plus streamlined 1-click Legendary sign-in for Epic Games.'],
          ['Faster Epic Games Downloads', 'Accelerated Legendary downloads by benchmarking Fastly, Akamai, and Cloudflare Epic CDNs in parallel (30-minute cache), enabling SHA-1-verified HTTP bulk chunks with automatic HTTPS fallback, scaling to 24 workers and 2 GiB shared memory, and restoring full CPU priority whenever Steam or Epic downloads start.'],
          ['Zero-Quality-Loss Optimizations & Focused 3N Store', 'Added native WebView2 suspension and low memory targets for parked YouTube TV, adaptive DualShock 4 battery polling, shared reqwest HTTP pools, sleep-mode cache trimming, and refocused 3N Store exclusively on native PC recompilations.'],
        ],
      },
    ],
  },
  '2.3.0': {
    from: '2.2.0',
    summary: [
      ['YouTube TV 4K60 & Spotify Connect', 'Dedicated YouTube TV app on the Media tab with uBlock Origin Lite and Quick Menu volume, plus Spotify Connect playlists in Music.'],
      ['PS5 Web Browser & Steam Store Trailers', 'Built-in PS5-style WebView2 browser with controller zoom and clipboard, plus muted auto-playing Steam Store trailers with HLS support.'],
      ['GOG Galaxy, Non-Steam Achievements & Profiles', 'GOG Galaxy library scanning and DRM-free launch, GOG/Epic/Achievement Watcher trophies, shortcut playtime, and linked Steam accounts per profile.'],
      ['Custom Appearance, Wi-Fi Manager & Ultrawide', 'Custom theme colors/rays/particles, 4-digit profile PIN, built-in Wi-Fi settings, configurable 5–12 library columns, and Win32 window restore fallback.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['YouTube TV 4K60 & Spotify Connect', 'Added YouTube TV in an isolated WebView2 profile (TVWebView) with SHA-256 verified uBlock Origin Lite, 4K60 MSE compatibility and Quick Menu volume control, plus official Spotify Connect OAuth PKCE (DPAPI-protected tokens) for browsing and playing playlists from the Music panel.'],
          ['PS5 Web Browser & Steam Store Trailers', 'Added a PS5-style built-in web browser (persist:browser) with L3/R3 zoom, on-screen keyboard and clipboard actions, plus Steam Store video trailers (MP4/WebM/HLS CMAF) with muted previews, audio toggle (X), fullscreen (Y), and automatic ambient music pausing.'],
          ['GOG Galaxy, Non-Steam Achievements & Profiles', 'Added GOG Galaxy scanning, DRM-free direct launch and storage support, non-Steam achievements (GOG SQLite, Epic EOS via Legendary, and Achievement Watcher formats), Steam non-Steam shortcut playtime (shortcuts.vdf), per-profile linked Steam accounts, and Win32 restore fallback (#69).'],
          ['Custom Appearance, Wi-Fi Manager & Ultrawide', 'Added custom background/ray/particle color controls in Appearance, optional 4-digit profile passcode PIN, built-in Wi-Fi network manager in Settings, configurable library/store columns (Auto or 5–12 for ultrawide monitors), and the disappearing logo worker fix (#66).'],
        ],
      },
    ],
  },
  '2.2.0': {
    from: '2.1.0',
    summary: [
      ['PS5 Control Center & Native Captures', 'In-game Control Center with Switcher, Downloads, Trophies card, frosted panels, native screenshots without OBS, and Steam PS-button shield.'],
      ['PS5-Faithful Downloads & Steam Controls', 'Real Pause, Resume, and Cancel & Delete for Steam downloads, PS5 progress formatting across every screen, and Store 3N cleanup.'],
      ['DualShock 4 Battery & Bluetooth Keepalive', 'Native DualShock 4 USB/Bluetooth battery and charging status, silent keepalive to prevent idle disconnects, and Windows BT power optimizer.'],
      ['Trophies, Cloud Gaming Art & Reliable Return', 'Fixed Steam trophy icons and high-count scaling, official Xbox/GeForce NOW hero art, and guaranteed launcher return on Alt+F4 or exit.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['PS5 Control Center & Native Captures', 'Upgraded the in-game Control Center with Switcher, Downloads/Uploads icon and live badge, Trophies activity card, frosted-glass panels, and Create/Capture Bar with native Windows screenshots (no OBS required). Fixed game TOPMOST navigation and added instant Steam popup and flash suppression on the PS/Guide button.'],
          ['PS5-Faithful Downloads & Steam Controls', 'Added real Pause, Resume, and Cancel & Delete controls for Steam downloads, unified PS5 progress formatting across Home, Hub, Quick Menu, Downloads and Store, and automatic partial-file cleanup for Store 3N.'],
          ['DualShock 4 Battery & Bluetooth Keepalive', 'Added native DualShock 4 battery and charging status over USB and Bluetooth, silent keepalive packets to prevent idle Bluetooth disconnects, and a Windows Bluetooth power optimizer in Settings.'],
          ['Trophies, Cloud Gaming Art & Reliable Return', 'Updated Steam trophy icon loading to community_assets with safe fallback and 100+/1000+ scaling, refreshed Xbox Cloud Gaming and GeForce NOW with official hero art/logos (removing the null label), and guaranteed launcher return on Alt+F4 or normal game exit.'],
        ],
      },
    ],
  },
  '2.1.0': {
    from: '2.0.2',
    summary: [
      ['Xbox Cloud Gaming & GeForce NOW', 'Full-screen cloud gaming with PS5-style launch splash, hero art, Quick Menu controls and launcher sleep.'],
      ['Expanded 3N Store', '8 curated recompiled classics across SNES, N64 and Xbox 360 / HD with built-in ZIP installer and auto full-screen launch.'],
      ['Managed Background Stores', 'Silent lightweight Steam startup, EcoQoS & RAM trimming for Steam/Epic web helpers, and clean shutdown on exit.'],
      ['3N Launcher Identity & Performance', 'Unified 3N Launcher branding, cleaner Store tabs, race-free artwork caching and lighter background I/O.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['Xbox Cloud Gaming & GeForce NOW', 'Launch Xbox Cloud Gaming and GeForce NOW in full screen with a quick PS5-style splash screen, thematic hero artwork, running status, Quick Menu controls (Return / Close), and launcher sleep while playing.'],
          ['Expanded 3N Store', 'Browse 8 curated recompiled PC classics organized across SNES, N64 and Xbox 360 / HD shelves, complete with built-in safe ZIP extraction, automatic full-screen launch and local executable linking.'],
          ['Managed Background Stores', 'Starts Steam silently in lightweight mode (-nochatui -nofriendsui) when closed, applies EcoQoS and RAM trimming to steamwebhelper.exe and EpicWebHelper.exe, and closes them cleanly on exit only if started by the launcher.'],
          ['3N Launcher Identity & Performance', 'Refreshed visible branding to 3N Launcher while preserving AGPL-3.0 upstream credit, streamlined Store tabs, fixed parallel artwork cache races and moved disk cache I/O off the main thread.'],
        ],
      },
    ],
  },
  '2.0.2': {
    from: '2.0.1',
    summary: [
      ['Full Controller Layout Editor', 'Remap buttons, sticks, square/cross dead zones, response curves and triggers per game for DualSense & Xbox.'],
      ['PC Game Pass in the Store', 'Browse & download PC Game Pass games directly through the Microsoft Store with zero sign-in required.'],
      ['Social & Quick Menu Overhaul', 'Unified light-mat Social tab, smoother Steam Friends scrolling and inline PS5 sliders for Discord volumes.'],
      ['Xbox & Store Reliability', 'Bundle downloads, stuck-queue dependency detection, QR Device Code sign-in and Player 1 slot reclaim.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['Controller Layout Editor', 'Full button remapping, stick dead zones (Circle, Cross, Square), anti-dead zone, custom response curves, outer-ring commands and trigger thresholds — configurable globally or per game for both DualSense and Xbox controllers, with a live visual tester.'],
          ['Zero-Login PC Game Pass Store', 'Browse Most Popular, Recently Added, Leaving Soon, Coming Soon and All PC Game Pass titles directly in the Store tab (and Store Search) and download them straight through Windows’ Microsoft Store service without signing in.'],
          ['Social & Discord Quick Menu Overhaul', 'Unified the Social tab with the Quick Menu’s PS5 light-mat panel, smoothed Steam Friends scrolling, aligned focus rings, animated Search Friends transitions and replaced Discord volume pop-ups with inline PS5 sliders.'],
          ['What’s New in Explore', 'The Explore What’s New card now summarizes the latest release and opens the full interactive patch notes viewer.'],
        ],
      },
      {
        id: 'controllers',
        icon: 'fAccessories',
        title: 'Controllers & Passthrough',
        items: [
          ['Xbox Virtual DualShock 4 & Slot 1 Reclaim', 'Xbox / XInput controllers can now output as virtual DualShock 4 (great for games that need HID or ignore secondary XInput slots) or reclaim Player 1 (Slot 1) cleanly on reconnect, with newly enumerated HID children automatically hidden by HidHide.'],
          ['Live Layout Preview', 'Preview physical vs. remapped stick travel, dead zone shapes and trigger pulls in real time under Settings › Accessories › Controller Layout.'],
          ['Clean Menu Unmute', 'Sticks mapped to commands and customized trigger thresholds now suppress held inputs cleanly when closing the Quick Menu.'],
        ],
      },
      {
        id: 'xbox',
        icon: 'download',
        title: 'Xbox & PC Game Pass',
        items: [
          ['Direct Store Bundle Expansion', 'Microsoft Store bundles (like Minecraft: Java & Bedrock Edition) are now expanded into their installable PC packages automatically instead of failing.'],
          ['Stuck-Queue & License Detection', 'Pre-checks Store install eligibility and detects installs stuck behind failed Windows dependencies so you get clear feedback instead of waiting forever.'],
          ['Controller-Friendly QR Sign-In', 'Optional Xbox Live sign-in now supports OAuth Device Code flow with an offline QR code and short code for phone approval.'],
        ],
      },
      {
        id: 'fixes',
        icon: 'check',
        title: 'UI, Artwork & Fixes',
        items: [
          ['Refreshed Store & Explore Tiles', 'Matched Home’s Store and Explore tiles to Game Library’s translucent PS5 tile style with a redesigned Store bag emblem.'],
          ['No Cold-Boot Audio Overlap', 'Equipping built-in PS5 or 30th Anniversary sound packs no longer overlaps cold-boot audio during manual launches.'],
          ['Screen Quick Menu Alignment', 'Aligned the Night Light toggle’s height and focus bar with Full Screen and the other Screen controls.'],
          ['Smarter SteamGridDB Caching', 'Cached SteamGridDB proxy metadata locally (7-day TTL) so bulk artwork refreshes are faster and lighter on requests.'],
          ['License & Attribution', 'Updated to AGPL-3.0-only with SPDX headers across the codebase and added Community links in Settings › About.'],
        ],
      },
    ],
  },
  '2.0.1': {
    from: '2.0.0',
    summary: [
      ['Performance & Lower RAM', 'Reduced idle memory, smoother scrolling and faster wake-up.'],
      ['Emulator Trophies & Logos', 'RetroAchievements & emulator trophies plus crisp logos.'],
      ['DualSense & Xbox Controls', 'Mic mute controls Discord, instant battery toast, Xbox Share button.'],
      ['New Languages', 'Added Vietnamese, Chinese and Russian localizations.'],
    ],
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['Performance & Lower RAM', 'Trimmed background memory usage, reduced idle polling and tightened animations across Home, Library and overlays.'],
          ['Emulator Achievements', 'Added achievement tracking and trophy pop-ups for supported emulators, plus high-quality emulator logos in Settings.'],
          ['New Languages', 'Added full Vietnamese, Simplified Chinese and Russian translations alongside existing languages.'],
          ['Controller Polish', 'DualSense mic mute toggles Discord mute when in a call, battery status pops up right after Home loads, and Xbox Share opens Captures.'],
        ],
      },
      {
        id: 'controllers',
        icon: 'fAccessories',
        title: 'Controllers & Audio',
        items: [
          ['DualSense Mute for Discord', 'Pressing the DualSense mute button mutes and unmutes your mic in an active Discord voice call.'],
          ['Instant Battery Notification', 'Controller battery level pops up right after the Home build-in finishes, with its notification sound.'],
          ['Xbox & GameSir Share Button', 'Dedicated Share buttons on licensed Xbox controllers now open the Capture menu just like DualSense Create.'],
          ['Default Light Haptics', 'Menu haptics now default to Light for a subtler feel out of the box, and manual launches no longer play the cold-boot sound.'],
        ],
      },
      {
        id: 'emulators',
        icon: 'trophy',
        title: 'Emulators & Library',
        items: [
          ['Emulator Achievements', 'Track unlocked trophies for supported emulators directly alongside your Steam achievements.'],
          ['High-Quality Emulator Logos', 'Every emulator in Settings now displays its crisp official logo, and Kyty is correctly labelled PS5.'],
          ['Refreshed Home Tiles', 'Explore and Steam Store tiles now match Game Library’s translucent PS5 tile style.'],
          ['Explore Patch Notes', 'The What’s New card in Explore now shows a summary of the latest changes and opens the full patch notes.'],
        ],
      },
      {
        id: 'fixes',
        icon: 'check',
        title: 'Fixes & Polish',
        items: [
          ['Social & Discord Call UI', 'Unified Social with the quick menu’s light-mat panel, smoothed Steam Friends scrolling, aligned focus rings and upgraded Discord volumes to inline PS5 sliders.'],
          ['Screen Quick Menu', 'Aligned the Night Light row height and focus bar with the other Screen toggles.'],
          ['Bug Hunting & Stability', 'Fixed dozens of UI edge cases, focus leaks, launch hiccups and audio overlap issues.'],
        ],
      },
    ],
  },
  '2.0.0': {
    from: '1.3.0',
    sections: [
      {
        id: 'highlights',
        icon: 'sparkle',
        title: 'Highlights',
        items: [
          ['The PS5, from Its Own Code', 'Particles, light, focus, sounds and animations are rebuilt from the PS5’s own shaders, layouts and timings.'],
          ['PS5 Files in the Download', 'The SST font and the PS5’s icons, sounds, music and backgrounds now come with the launcher.'],
          ['Steam Store', 'Browse Steam the way you browse PlayStation Store: Latest, Collections, Deals, Browse and Search.'],
          ['Trophies', 'Your Steam achievements as PS5 trophies: on Home, in the game hub, in a full list and as pop-ups.'],
          ['Epic Games, Complete', 'Epic games you own show in your library even when they aren’t installed, and their downloads show live.'],
          ['A PS5 Start-Up', 'The PS5’s cold boot when Windows starts the launcher, and Home building itself in after you pick a user.'],
        ],
      },
      {
        id: 'startup',
        icon: 'power',
        title: 'Start-Up',
        items: [
          ['Cold Boot', 'When Windows starts the launcher, the PS5’s start-up plays: the particles gather, the light comes up and you’re asked to press the PS button, with the PS5’s chime and music. Settings › System › Startup turns it off.'],
          ['Home Builds In', 'After you pick a user, Home puts itself together as on the PS5: the row, the top bar and the game’s art come in one after another.'],
          ['Controller Battery', 'Once Home is up, your controllers’ battery levels pop up under the clock.'],
          ['Waking and Leaving', 'Waking your PC with the launcher open plays the PS5’s rest mode sound, and Exit Launcher plays its log-out sound.'],
        ],
      },
      {
        id: 'look',
        icon: 'palette',
        title: 'Look and Feel',
        items: [
          ['Particles and Light', 'The background light and particles follow the PS5’s own presets in every design: on Home, in Settings, on the welcome screen and in the setup.'],
          ['Focus', 'The focus has the PS5’s colours and drifting light, and pressing ✕ presses it in the way the PS5 does.'],
          ['The Launch Ripple', 'Starting a game sends out the PS5’s own ripple. Continue on a running game ripples out of the button with the game’s picture.'],
          ['30th Anniversary Designs', 'Pick a PlayStation, PS2, PS3 or PS4 design in Settings › System › Appearance. Each changes the light, colours, particles, art and cursor sounds.'],
          ['Text and Panels', 'Text uses the PS5’s sizes and weights, and menus, pop-ups and the quick menu sit on the PS5’s panels.'],
        ],
      },
      {
        id: 'home',
        icon: 'fHome',
        title: 'Home and Trophies',
        items: [
          ['Game Row', 'Tiles have the PS5’s sizes, spacing and corners, and the background art changes over with the PS5’s own swap.'],
          ['Game Page', 'Pressing down from Play raises the game’s page as on the PS5. After a move, the logo and Play come back in on the PS5’s timing.'],
          ['Explore', 'Explore’s widgets follow the PS5’s Welcome Hub, with its backgrounds to choose from.'],
          ['Trophies', 'A game’s achievements show in a trophy box on Home and in the game hub, with the progress you’ve made.'],
          ['Trophy List', 'Sort by Recently Unlocked or Rarest First. Hidden trophies stay hidden until you unlock them, and each shows how many Steam players have it.'],
          ['Trophy Pop-Ups', 'Unlocking an achievement shows the PS5’s trophy pop-up, with its sound.'],
        ],
      },
      {
        id: 'store',
        icon: 'bag',
        title: 'Steam Store',
        items: [
          ['Laid Out Like PlayStation Store', 'Latest, Collections, Deals and Browse along the top, with Search beside them. Settings › Home Screen › Show Steam Store puts its tile next to Explore.'],
          ['Game Pages', 'Art, price, pictures, editions, add-ons and details. Games you own say In Your Library.'],
          ['Deals and Release Dates', 'Deals show everything that’s on sale, and upcoming games show their date the way the developer set it.'],
          ['Buying Stays in Steam', 'Buying opens the game’s page in the Steam app. Free games and games you own download like the rest of your library.'],
        ],
      },
      {
        id: 'library',
        icon: 'download',
        title: 'Library and Downloads',
        items: [
          ['Game Library', 'The library has been reworked: its section shows as you move to it, with clearer grid icons.'],
          ['Options Menu', 'A game’s Options menu follows the PS5’s: Close Game first while it’s running, then Rename and Delete, then the launcher’s own options.'],
          ['Your Epic Games', 'Epic games you own but haven’t installed are in your Game Library, read from the Epic Games Launcher without signing in. Download opens Epic’s install window.'],
          ['Live Epic Downloads', 'Epic installs and updates show in Downloads, on the game’s tile and in the quick menu, with progress, speed and time left, like Steam’s.'],
          ['File Browser', 'The file browser opens as a window over the dimmed screen, with new animations.'],
        ],
      },
      {
        id: 'menus',
        icon: 'qmBell',
        title: 'Menus and Notifications',
        items: [
          ['Notifications', 'Rebuilt on the PS5’s templates: its sizes and layouts, round pictures for people, and the PS button on notifications you can open.'],
          ['When They Show', 'Notifications wait for Home and sit under the clock while Home’s top row is showing. Display Time goes from Short (3 s) to Extra Long (20 s).'],
          ['Quick Menu', 'Looks and moves like the PS5’s control center, with its cards and a music card with a seek bar and playback buttons.'],
          ['Profile and Power', 'The profile menu opens as on the PS5, and Switch User goes back to the welcome screen. Power options come in the PS5’s order, each with a description.'],
          ['On-Screen Keyboard', 'The PS5 keyboard’s sizes and focus, Shift and Caps Lock as on the PS5, and its error sound.'],
          ['Settings', 'Settings follow the PS5’s order and names, with a description on every option, and messages use the PS5’s wording.'],
        ],
      },
      {
        id: 'sound',
        icon: 'fSound',
        title: 'Sounds and Haptics',
        items: [
          ['The PS5’s Sounds', 'Menus, dialogs, notifications, the keyboard and trophies play the PS5’s own sounds, at the moments the PS5 plays them.'],
          ['Music', 'The start-up screens play the PS5’s own start-up music, and Home can play the PS5’s home screen music (Settings › Sound › Home Screen Music).'],
          ['30th Anniversary Sounds', 'The PS1 to PS4 cursor, accept and back sounds, as sound themes of their own.'],
          ['Menu Haptics', 'DualSense controllers feel moves and presses in the menus, as on the PS5.'],
        ],
      },
      {
        id: 'fixes',
        icon: 'check',
        title: 'Fixes',
        items: [
          ['Profile Pictures', 'Custom profile pictures show again instead of the default one.'],
          ['Quick Menu Icons', 'The quick menu’s icons no longer shift by a pixel when the focus leaves them.'],
          ['Notifications at Start-Up', 'Notifications no longer cover the start-up screens or the user select. "Updating library" waits until Home is up.'],
        ],
      },
    ],
  },
};

/** This version's notes, or null. */
export function notesFor(version) {
  return NOTES[version] || null;
}

/** Notes for this version, or the newest entry in NOTES when none matches. */
export function latestNotes(version) {
  if (version && NOTES[version]) return { version, notes: NOTES[version] };
  const keys = Object.keys(NOTES);
  if (!keys.length) return null;
  return { version: keys[0], notes: NOTES[keys[0]] };
}
