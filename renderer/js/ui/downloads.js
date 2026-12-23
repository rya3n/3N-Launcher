// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

// Steam updates and Epic downloads in the interface: wording, progress, the
// tile progress bar and starting an update (the data comes from
// main/steamdownloads.js and main/epicdownloads.js).

import { h, fmtBytes, escapeHtml } from '../util.js';
import { icon } from '../icons.js';
import { api, state, findGame, downloadFor, pushNotification, isInstalled } from '../state.js';
import { sfx } from '../sound.js';
import { mouseActive } from '../input.js';
import { mountOverlay, FocusList } from './overlay.js';
import { optionsMenu, confirmDialog } from './dialogs.js';
import { renderHints } from './glyphs.js';
import { tileArt } from './tiles.js';
import { t } from '../i18n.js';

import { ACTIVE } from './downloadBatch.js';
export { ACTIVE };

const STORE_META = {
  steam: { icon: 'steam', label: 'Steam', downloadingKey: 'Downloading from Steam', downloadOnKey: 'Download on Steam', fromKey: 'Download from Steam' },
  epic: { icon: 'epic', label: 'Epic Games', downloadingKey: 'Downloading from Epic Games', downloadOnKey: 'Download on Epic Games', fromKey: 'Download from Epic Games' },
  xbox: { icon: 'download', label: 'Xbox', downloadingKey: 'Downloading from Xbox', downloadOnKey: 'Download on Xbox', fromKey: 'Download from Xbox' },
  store3n: { icon: 'store3n', label: '3N Store', downloadingKey: 'Downloading from 3N Store', downloadOnKey: 'Download on 3N Store', fromKey: 'Download from 3N Store' },
};

const normTitle = (s) => String(s || '').toLowerCase().replace(/[™®©]/g, '').replace(/[^a-z0-9]+/g, ' ').trim();

export function storeMeta(source) {
  return STORE_META[source] || { icon: 'download', label: 'PC', downloadingKey: 'Downloading…', downloadOnKey: 'Download', fromKey: 'Download' };
}

export function storeBadgeHtml(source) {
  const m = storeMeta(source);
  return `<span class="store-pill">${icon(m.icon)}<span>${escapeHtml(t(m.label))}</span></span>`;
}

/**
 * Returns every owned copy of `game` across Steam, Epic Games, and Xbox,
 * deduplicated by store (keeping `game` itself first).
 */
export function ownedCopiesOf(game) {
  if (!game) return [];
  const allowed = new Set(['steam', 'epic', 'xbox', 'store3n']);
  const title = normTitle(game.name);
  const appid = game.steamAppId ? String(game.steamAppId) : '';
  const bySource = new Map();
  if (allowed.has(game.source)) bySource.set(game.source, game);
  for (const g of state.games || []) {
    if (!allowed.has(g.source)) continue;
    const sameId = appid && g.steamAppId && String(g.steamAppId) === appid;
    const sameTitle = title && normTitle(g.name) === title;
    if (!sameId && !sameTitle) continue;
    const prev = bySource.get(g.source);
    if (!prev) bySource.set(g.source, g);
    else if (prev !== game && !isInstalled(prev) && isInstalled(g)) bySource.set(g.source, g);
  }
  const list = [...bySource.values()];
  list.sort((a, b) => (a.source === game.source ? -1 : b.source === game.source ? 1 : 0));
  return list;
}

/** Label and icon for a game's Download button (including multi-store choice). */
export function downloadButtonMeta(game) {
  const copies = ownedCopiesOf(game);
  const downloadable = copies.filter((c) => !isInstalled(c));
  if (downloadable.length > 1) {
    return { label: 'Download · Choose Store', icon: 'download', withIcon: true, copies, downloadable };
  }
  const target = downloadable[0] || game;
  const m = storeMeta(target && target.source);
  return { label: m.downloadOnKey, icon: m.icon, withIcon: true, copies, downloadable };
}

/** Steam is working on it right now: the bar gets the PS5's moving glow. */
export const pulsing = (d) => !!d && (d.status === 'downloading' || d.status === 'installing');

/** "10 min left", "1 h 5 min left". */
export function fmtLeft(sec) {
  if (!(sec > 0)) return '';
  const m = Math.ceil(sec / 60);
  if (m < 2) return t('Less than a minute left');
  if (m < 60) return t('{m} min left', { m });
  return t('{h} h {m} min left', { h: Math.floor(m / 60), m: m % 60 });
}

/** Convert bytes/s to decimal network-speed units; sizes stay in bytes. */
export function fmtSpeed(bytesPerSecond) {
  if (!(bytesPerSecond > 0) || !Number.isFinite(bytesPerSecond)) return '';
  const megabits = (bytesPerSecond * 8) / 1_000_000;
  if (megabits >= 1000) return `${(megabits / 1000).toFixed(2)} Gb/s`;
  return `${megabits.toFixed(megabits < 1 ? 2 : 1)} Mb/s`;
}

const hasControlApi = () => typeof api.downloadsControl === 'function';

export function isSteamDownload(d) {
  return !!d && /^\d+$/.test(String(d.appid || '')) && d.source !== 'epic' && !d.legendary && !d.xbox && !d.store3n;
}

export function canPauseDownload(d) {
  return !!d && (d.legendary || d.xbox || (isSteamDownload(d) && hasControlApi()));
}

export function canCancelDownload(d) {
  return !!d && (d.legendary || d.xbox || d.store3n || (isSteamDownload(d) && hasControlApi()));
}

export function primaryDownloadMeta(d) {
  if (!d) return { label: 'Downloading…', icon: 'download', withIcon: true };
  if (d.status === 'paused') return { label: 'Paused', icon: 'pause', withIcon: true };
  if (d.status === 'installing') return { label: 'Installing…', icon: 'download', withIcon: true };
  if (d.status === 'queued') return { label: 'Queued', icon: 'download', withIcon: true };
  if (d.status === 'error') return { label: 'Try Again', icon: 'download', withIcon: true };
  return { label: 'Downloading…', icon: 'download', withIcon: true };
}

function cleanErr(err) {
  return String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, '');
}

export async function pauseDownload(d) {
  if (!d) return false;
  try {
    await api.downloadsControl(d.appid, 'pause');
    return true;
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Couldn't pause"),
      body: `${d.name} · ${t(cleanErr(err))}`,
      icon: 'info',
      kind: 'downloads',
      gameId: d.gameId || undefined,
    });
    return false;
  }
}

export async function resumeDownload(d) {
  if (!d) return false;
  try {
    if (d.store3n) {
      await api.downloadsControl(d.appid, 'retry');
    } else if ((d.xbox || d.legendary || isSteamDownload(d)) && hasControlApi()) {
      await api.downloadsControl(d.appid, 'resume');
    } else {
      const g = d.gameId ? findGame(d.gameId) : null;
      if (g) await startUpdate(g);
    }
    return true;
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Can't download {name}", { name: d.name }),
      body: t(cleanErr(err)),
      icon: 'info',
      kind: 'downloads',
      gameId: d.gameId || undefined,
    });
    return false;
  }
}

export async function cancelDownload(d, { onBeforeCancel } = {}) {
  if (!d) return false;
  const ok = await confirmDialog(
    d.install
      ? {
          title: t('Cancel and Delete {name}?', { name: d.name }),
          message: 'The downloaded data will be deleted.',
          confirmLabel: 'Cancel and Delete',
          cancelLabel: 'Keep Downloading',
          danger: true,
        }
      : {
          title: t('Cancel the update for {name}?', { name: d.name }),
          message: 'The update data downloaded so far will be deleted. The installed game stays on your PC.',
          confirmLabel: 'Cancel Update',
          cancelLabel: 'Keep Downloading',
          danger: true,
        }
  );
  if (!ok) return false;
  try {
    if (onBeforeCancel) onBeforeCancel();
    await api.downloadsControl(d.appid, 'cancel');
    return true;
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Couldn't cancel"),
      body: `${d.name} · ${t(cleanErr(err))}`,
      icon: 'info',
      kind: 'downloads',
      gameId: d.gameId || undefined,
    });
    return false;
  }
}

export function downloadActionItems(d, { router, onBeforeCancel, onNavigate, includeViewDownloads = false, includeGoToGame = false } = {}) {
  if (!d) return [];
  const g = d.gameId ? findGame(d.gameId) : null;
  const items = [
    d.status === 'paused' || d.status === 'error'
      ? {
          label: d.status === 'error' ? 'Try Again' : 'Resume',
          icon: d.status === 'error' ? 'download' : 'play',
          run: () => resumeDownload(d),
        }
      : null,
    (d.status === 'downloading' || d.status === 'queued' || d.status === 'starting') && canPauseDownload(d)
      ? { label: 'Pause', icon: 'pause', run: () => pauseDownload(d) }
      : null,
    d.status !== 'available' && canCancelDownload(d)
      ? {
          label: d.install ? 'Cancel and Delete' : 'Cancel Update',
          icon: 'trash',
          danger: true,
          run: () => cancelDownload(d, { onBeforeCancel }),
        }
      : null,
    includeViewDownloads && router
      ? {
          label: 'View in Downloads',
          icon: 'download',
          run: () => {
            if (onNavigate) onNavigate();
            router.open('downloads', { appid: d.appid });
          },
        }
      : null,
    includeGoToGame && g && router
      ? {
          label: 'Go to Game',
          icon: 'gamepad',
          run: () => {
            if (onNavigate) onNavigate();
            router.open('hub', { id: g.id });
          },
        }
      : null,
    d.xbox
      ? { label: 'Open in the Xbox App', icon: 'external', run: () => api.downloadsOpenXbox(d.appid) }
      : d.legendary || d.store3n
        ? null
        : d.source === 'epic'
          ? { label: 'Open Epic Games Launcher', icon: 'external', run: () => api.downloadsOpenEpic() }
          : { label: 'Open Steam Downloads', icon: 'steam', run: () => api.downloadsOpenSteam() },
  ].filter(Boolean);
  return items;
}

export function openDownloadMenu(d, anchor, opts = {}) {
  if (!d) return Promise.resolve(null);
  return optionsMenu({
    title: d.name,
    anchor,
    items: downloadActionItems(d, opts),
  });
}

/** What is happening, in a few words. */
export function statusText(d) {
  if (!d) return '';
  switch (d.status) {
    case 'downloading':
      return d.phase === 'preparing' ? t('Preparing…') : d.install ? t('Downloading…') : t('Downloading update');
    case 'installing':
      return d.phase === 'checking' ? t('Checking game files…') : d.phase === 'verifying' ? t('Verifying…') : t('Installing…');
    case 'queued':
      return t('Queued');
    case 'starting':
      if (d.restartingSteam) return t('Restarting Steam…');
      if (d.waitingSteam) return t('Starting Steam…');
      return d.phase === 'confirm' ? t('Confirm the install in Steam') : t('Starting…');
    case 'paused':
      if (d.legendary || d.xbox) return t('Paused');
      if (d.source === 'epic') return d.launcherRunning ? t('Paused') : t('Waiting for the Epic Games Launcher');
      return d.steamRunning ? t('Paused') : t('Waiting for Steam');
    case 'error':
      return d.error ? t(d.error) : t("Couldn't update");
    default:
      return d.scheduled ? t('Update available · Steam updates it {when}', { when: when(d.scheduled) }) : t('Update available');
  }
}

function when(ts) {
  const d = new Date(ts);
  const today = new Date();
  const time = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  if (d.toDateString() === today.toDateString()) return t('at {time}', { time });
  return t('on {date}', { date: d.toLocaleDateString([], { weekday: 'short', day: 'numeric', month: 'short' }) });
}

/** 0…1 for the progress bar (installing: what has been written so far). */
export function progressOf(d) {
  if (!d) return 0;
  if (d.status === 'installing' && d.phase !== 'checking' && d.stageTotal > 0) return Math.min(1, d.staged / d.stageTotal);
  return d.total > 0 ? Math.min(1, d.done / d.total) : 0;
}

/** "8.0 GB/23.3 GB (10 min left)" for the Downloads screen. */
export function sizeLine(d) {
  if (!d || !d.total) return '';
  const left = d.status === 'downloading' ? fmtLeft(d.eta) : '';
  return `${fmtBytes(d.done)}/${fmtBytes(d.total)}${left ? ` (${left})` : ''}`;
}

/** Ask Steam to update the game now (Epic: its launcher, where downloads are resumed). */
export async function startUpdate(game) {
  if (!game) return;
  sfx.select();
  // An Xbox game in the Microsoft Store's install queue (src-tauri/src/xboxinstalls.rs):
  // the paused or failed download carries on.
  if (game.source === 'xbox') {
    const d = downloadFor(game);
    if (!d || !d.xbox) return isInstalled(game) ? undefined : startInstall(game);
    try {
      await api.downloadsControl(d.appid, 'resume');
    } catch (err) {
      sfx.error();
      pushNotification({ error: true, title: t("Can't download {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
    }
    return;
  }
  // Installed through Legendary (signed in to Epic here): the update, or the
  // download that stopped, carries on in the background.
  if (game.source === 'epic' && game.legendaryApp && (!isInstalled(game) || (game.launch && game.launch.type === 'legendary'))) {
    try {
      await api.downloadsUpdate(game.id);
    } catch (err) {
      sfx.error();
      pushNotification({ error: true, title: t("Can't update {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
    }
    return;
  }
  if (game.source === 'epic') {
    api.downloadsOpenEpic();
    pushNotification({ title: 'Resume the download in the Epic Games Launcher', body: game.name, icon: 'download', kind: 'downloads', gameId: game.id, silent: true });
    return;
  }
  try {
    await api.downloadsUpdate(game.id);
    pushNotification({ title: 'Update requested', body: game.name, icon: 'download', kind: 'downloads', gameId: game.id, silent: true });
  } catch (err) {
    sfx.error();
    pushNotification({ error: true, title: t("Can't update {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
  }
}

/** Download any Xbox / PC Game Pass title directly by Store Product ID (zero login required). */
export async function startXboxProductInstall(productId, name) {
  const pid = String(productId || '').trim().toUpperCase();
  if (!pid) return;
  sfx.select();
  const key = `xbox:${pid}`;
  const pseudoGame = { id: `xbox-store-${pid.toLowerCase()}`, name: name || pid, source: 'xbox', storeId: pid };
  let info = null;
  try {
    info = await api.downloadsInstallInfo(key);
  } catch {}
  let target = '';
  if (info && info.libraries.length) {
    target = await installDialog(pseudoGame, info);
    if (!target) return;
  }
  try {
    const r = await api.downloadsInstall(key, target, name || '');
    if (r && r.handedOff) {
      pushNotification({
        title: r.handedOff === 'store' ? 'Install it in the Microsoft Store' : 'Install it in the Xbox app',
        body: name || pid,
        icon: 'download',
        kind: 'downloads',
        silent: true,
      });
    }
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Can't download {name}", { name: name || pid }),
      body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''),
      icon: 'info',
      kind: 'downloads',
    });
  }
}

/** Download a game from Loja 3N: choose drive, then download and register automatically. */
export async function startStore3nInstall(item) {
  const slug = String((item && item.slug) || String((item && item.appid) || '').replace(/^store3n:/i, '')).trim();
  if (!slug) return;
  sfx.select();
  const name = (item && item.name) || slug;
  const cover = item && item.art && (item.art.capsule || item.art.header || item.art.hero);
  const pseudoGame = { id: `store3n-${slug}`, name, source: 'store3n', _remoteCover: cover || null };
  let info = null;
  try {
    info = await api.store3nInstallInfo(slug);
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Can't download {name}", { name }),
      body: String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''),
      icon: 'info',
      kind: 'downloads',
    });
    return;
  }
  let target = '';
  if (info && info.libraries && info.libraries.length) {
    target = await installDialog(pseudoGame, info);
    if (!target) return;
  } else {
    sfx.error();
    pushNotification({ error: true, title: t("Can't download {name}", { name }), body: t('No drives found'), icon: 'info', kind: 'downloads' });
    return;
  }
  try {
    await api.store3nInstall(slug, target);
    pushNotification({ title: 'Download started', body: name, icon: 'download', kind: 'downloads', gameId: pseudoGame.id, silent: true });
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Can't download {name}", { name }),
      body: String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''),
      icon: 'info',
      kind: 'downloads',
    });
  }
}

/** Link an already-downloaded local executable to a Loja 3N catalog entry. */
export async function linkStore3nLocal(item) {
  const slug = String((item && item.slug) || String((item && item.appid) || '').replace(/^store3n:/i, '')).trim();
  if (!slug) return null;
  const name = (item && item.name) || slug;
  const { browseFiles } = await import('./filebrowser.js');
  const picked = await browseFiles({
    title: 'Select Game Executable',
    mode: 'file',
    exts: ['exe', 'bat', 'cmd', 'lnk'],
    key: 'store3n-exe',
  });
  if (!picked || typeof picked !== 'string') return null;
  try {
    return await api.store3nLinkLocal(slug, picked);
  } catch (err) {
    sfx.error();
    pushNotification({
      error: true,
      title: t("Can't download {name}", { name }),
      body: String((err && err.message) || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''),
      icon: 'info',
      kind: 'library',
    });
    return null;
  }
}

/** Download a game the account owns: choose store if owned on multiple, then pick drive and start download. */
export async function startInstall(game) {
  if (!game) return;
  sfx.select();
  const copies = ownedCopiesOf(game);
  const downloadable = copies.filter((c) => !isInstalled(c));
  const installedOthers = copies.filter((c) => isInstalled(c) && c.id !== game.id);
  if (downloadable.length > 1) {
    const picked = await chooseStoreDialog(downloadable, game);
    if (!picked) return;
    game = picked;
  }
  const extraNote = installedOthers.length
    ? t('Already installed on {store}.', { store: storeMeta(installedOthers[0].source).label })
    : '';
  // An Xbox game (signed in to Xbox here): the Microsoft Store's install
  // service downloads it in the background, into Downloads; when it can't,
  // the game's page in the Xbox app, where it installs. The library has it as
  // installed once Windows does.
  if (game.source === 'xbox') {
    // Where to: the drives Windows can install Store games to.
    let info = null;
    try {
      info = await api.downloadsInstallInfo(game.id);
    } catch {}
    let target = '';
    if (info && info.libraries.length) {
      target = await installDialog(game, info, { extraNote });
      if (!target) return;
    }
    try {
      const r = await api.downloadsInstall(game.id, target);
      if (r && r.handedOff) pushNotification({ title: r.handedOff === 'store' ? 'Install it in the Microsoft Store' : 'Install it in the Xbox app', body: game.name, icon: 'download', kind: 'downloads', gameId: game.id, silent: true });
    } catch (err) {
      sfx.error();
      pushNotification({ error: true, title: t("Can't download {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
    }
    return;
  }
  // Signed in to Epic here: where to (the launcher's own dialog), then
  // Legendary downloads it in the background.
  if (game.source === 'epic' && game.legendaryApp) {
    let info = null;
    try {
      info = await api.downloadsInstallInfo(game.id);
    } catch {}
    if (info && info.libraries.length) {
      const base = await installDialog(game, info, { extraNote });
      if (!base) return;
      try {
        await api.downloadsInstall(game.id, base);
      } catch (err) {
        sfx.error();
        pushNotification({ error: true, title: t("Can't download {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
      }
      return;
    }
    // (Signed out since: the Epic Games Launcher's dialog, below.)
  }
  // An Epic game: Epic's own install dialog (where to, then its download); the
  // library has it as installed once Epic is done.
  if (game.source === 'epic') {
    try {
      await api.downloadsInstall(game.id);
      pushNotification({ title: 'Finish the install in the Epic Games Launcher', body: game.name, icon: 'download', kind: 'downloads', gameId: game.id, silent: true });
    } catch (err) {
      sfx.error();
      pushNotification({ error: true, title: t("Can't download {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
    }
    return;
  }
  let info = null;
  try {
    info = await api.downloadsInstallInfo(game.id);
  } catch {}
  // No library to choose from (Steam not found…): Steam's own install dialog.
  const library = info && info.libraries.length ? await installDialog(game, info, { extraNote }) : undefined;
  if (library === null) return; // cancelled
  try {
    await api.downloadsInstall(game.id, library);
    if (!library) pushNotification({ title: 'Confirm the install in Steam', body: game.name, icon: 'download', kind: 'downloads', gameId: game.id, silent: true });
  } catch (err) {
    sfx.error();
    pushNotification({ error: true, title: t("Can't download {name}", { name: game.name }), body: String(err.message || err).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''), icon: 'info', kind: 'downloads', gameId: game.id });
  }
}

/**
 * PS5-style store picker when the user owns the same game on more than one store.
 * Resolves with the chosen library entry, or null when cancelled.
 */
function chooseStoreDialog(copies, preferredGame) {
  return new Promise((resolve) => {
    const optEls = copies.map((c) => {
      const m = storeMeta(c.source);
      const el = h('button', {
        class: 'id-lib sp-store-opt fx',
        html: `<span class="id-radio"><i></i></span>
          <span class="id-drive">${icon(m.icon)}</span>
          <span class="id-text"><b>${escapeHtml(m.label)}</b><em>${escapeHtml(t(m.fromKey))}</em></span>`,
      });
      el._copy = c;
      return el;
    });
    const cancel = h('button', { class: 'dlg-btn fx', text: t('Cancel') });
    const els = [...optEls, cancel];
    const hints = h('div', { class: 'dlg-hints' });
    renderHints(hints, [
      ['confirm', 'Select'],
      ['back', 'Cancel'],
    ]);
    const root = h(
      'div',
      { class: 'overlay dialog-overlay' },
      h(
        'div',
        { class: 'dialog install-dialog store-pick-dialog' },
        h(
          'div',
          { class: 'id-head' },
          h('div', { class: 'id-cover' }, tileArt(preferredGame)),
          h(
            'div',
            { class: 'id-title' },
            h('div', { class: 'dlg-title', text: preferredGame.name }),
            h('div', { class: 'id-sizes' }, h('span', { text: t('You own this game on more than one store. Choose where to download:') }))
          )
        ),
        h('div', { class: 'id-label', text: t('Choose Store') }),
        h('div', { class: 'id-libs' }, ...optEls),
        h('div', { class: 'dlg-btns' }, cancel),
        hints
      )
    );
    const startIdx = Math.max(0, copies.findIndex((c) => c.id === preferredGame.id));
    optEls.forEach((el, i) => el.classList.toggle('on', i === startIdx));
    const nav = new FocusList(els, {
      index: startIdx,
      onChange: (_el, idx) => optEls.forEach((b, j) => b.classList.toggle('on', j === idx)),
    });
    els.forEach((el, i) => {
      el.addEventListener('mouseenter', () => mouseActive() && nav.set(i));
      el.addEventListener('click', () => {
        nav.set(i);
        press();
      });
    });
    function press() {
      const el = nav.current;
      if (!el) return;
      if (el === cancel) return done(null);
      done(el._copy);
    }
    let resolved = false;
    const ctl = mountOverlay(
      root,
      (action) => {
        if (action === 'up' || action === 'down' || action === 'left' || action === 'right') {
          const d = action === 'up' || action === 'left' ? -1 : 1;
          if (nav.move(d)) sfx.move();
          else sfx.bump();
        } else if (action === 'confirm') press();
        else if (action === 'back') done(null);
        return true;
      },
      {
        dimApp: true,
        onClose: () => {
          if (!resolved) {
            resolved = true;
            resolve(null);
          }
        },
      }
    );
    sfx.open();
    function done(v) {
      if (resolved) return;
      resolved = true;
      v ? sfx.select() : sfx.back();
      ctl.close();
      resolve(v);
    }
  });
}

/**
 * The launcher's own "where to install" step (instead of Steam's dialog):
 * the game's sizes and each Steam library drive with its free space.
 * Resolves with the chosen library folder, or null when cancelled.
 */
function installDialog(game, info, { extraNote = '' } = {}) {
  return new Promise((resolve) => {
    const m = storeMeta(game && game.source);
    const need = info.size || info.download || 0;
    const fits = (l) => !need || !l.free || l.free > need * 1.05;
    // Pre-selected: the drive with the most room that fits.
    const sorted = info.libraries.slice().sort((a, b) => b.free - a.free);
    let chosen = (sorted.find(fits) || sorted[0]).path;
    const blocked = info.gameRunning;
    const libEls = info.libraries.map((l) => {
      const ok = fits(l);
      const el = h('button', {
        class: `id-lib fx${ok ? '' : ' disabled'}`,
        html: `<span class="id-radio"><i></i></span>
          <span class="id-drive">${icon('storage')}</span>
          <span class="id-text"><b>${escapeHtml(l.drive)}</b><em>${escapeHtml(l.path)}</em></span>
          <span class="id-free">${escapeHtml(ok ? t('{size} free', { size: fmtBytes(l.free) }) : t('Not enough space'))}</span>
          ${l.total ? `<span class="id-bar"><i style="width:${Math.min(100, Math.round(((l.total - l.free) / l.total) * 100))}%"></i></span>` : ''}`,
      });
      el._lib = l;
      return el;
    });
    const go = h('button', { class: `dlg-btn fx${blocked ? ' disabled' : ''}`, text: t(m.downloadOnKey) });
    const cancel = h('button', { class: 'dlg-btn fx', text: t('Cancel') });
    const els = [...libEls, go, cancel];
    const baseNote = blocked
      ? t('Close the game first: Steam restarts in the background to start the download.')
      : info.steamRunning
        ? t('Steam restarts in the background to start the download.')
        : info.note
          ? t(info.note)
          : '';
    const note = [baseNote, extraNote].filter(Boolean).join(' ');
    const hints = h('div', { class: 'dlg-hints' });
    renderHints(hints, [
      ['confirm', 'Select'],
      ['back', 'Cancel'],
    ]);
    const root = h(
      'div',
      { class: 'overlay dialog-overlay' },
      h(
        'div',
        { class: 'dialog install-dialog' },
        h(
          'div',
          { class: 'id-head' },
          h('div', { class: 'id-cover' }, game && game._remoteCover && !game.art ? h('div', { class: 'tile-art cover' }, h('img', { class: 'ta-img', src: game._remoteCover, alt: '' })) : tileArt(game)),
          h(
            'div',
            { class: 'id-title' },
            h('div', { class: 'dlg-title', text: game.name }),
            h('div', { class: 'id-store', html: `${icon(m.icon)}<span>${escapeHtml(t(m.downloadingKey))}</span>` }),
            h(
              'div',
              { class: 'id-sizes' },
              info.download ? h('span', { html: `${escapeHtml(t('Download size'))} <b>${escapeHtml(fmtBytes(info.download))}</b>` }) : null,
              info.size ? h('span', { html: `${escapeHtml(t('Space needed'))} <b>${escapeHtml(fmtBytes(info.size))}</b>` }) : null
            )
          )
        ),
        h('div', { class: 'id-label', text: t('Install To') }),
        h('div', { class: 'id-libs' }, ...libEls),
        note ? h('div', { class: 'dlg-msg id-note', text: note }) : null,
        h('div', { class: 'dlg-btns' }, go, cancel),
        hints
      )
    );
    const paint = () => libEls.forEach((el) => el.classList.toggle('on', el._lib.path === chosen));
    paint();
    const firstOn = Math.max(0, libEls.findIndex((el) => el._lib.path === chosen));
    const nav = new FocusList(els, { index: blocked ? els.length - 1 : els.indexOf(go) >= 0 ? els.indexOf(go) : firstOn });
    els.forEach((el, i) => {
      el.addEventListener('mouseenter', () => mouseActive() && !el.classList.contains('disabled') && nav.set(i));
      el.addEventListener('click', () => {
        nav.set(i);
        press();
      });
    });
    function press() {
      const el = nav.current;
      if (!el || el.classList.contains('disabled')) return sfx.bump();
      if (el === cancel) return done(null);
      if (el === go) return done(chosen);
      chosen = el._lib.path;
      sfx.toggle(true);
      paint();
    }
    let resolved = false;
    const ctl = mountOverlay(
      root,
      (action) => {
        if (action === 'up' || action === 'down' || action === 'left' || action === 'right') {
          const d = action === 'up' || action === 'left' ? -1 : 1;
          if (nav.move(d)) sfx.move();
          else sfx.bump();
        } else if (action === 'confirm') press();
        else if (action === 'back') done(null);
        return true;
      },
      {
        dimApp: true,
        onClose: () => {
          if (!resolved) {
            resolved = true;
            resolve(null);
          }
        },
      }
    );
    sfx.open();
    function done(v) {
      if (resolved) return;
      resolved = true;
      v ? sfx.select() : sfx.back();
      ctl.close();
      resolve(v);
    }
  });
}

/* Tiles -------------------------------------------------------------- */

/** A progress bar (download under way) or a badge (update available) on a game tile. */
export function tileDownload(game) {
  const el = h('div', { class: 'tile-dl', dataset: { id: game.id } }, h('i'));
  paintTile(el, downloadFor(game));
  return el;
}

function paintTile(el, d) {
  const active = !!d && ACTIVE.has(d.status);
  const paused = active && (d.status === 'paused' || d.status === 'queued');
  el.classList.toggle('active', active);
  el.classList.toggle('available', !!d && (d.status === 'available' || d.status === 'error'));
  el.classList.toggle('paused', paused);
  el.classList.toggle('pulse', pulsing(d));
  el.firstChild.style.width = active ? `${Math.max(2, progressOf(d) * 100)}%` : '0';
  if (!!d && !active && !el.querySelector('.tdl-ic')) el.append(h('span', { class: 'tdl-ic', html: icon('download') }));
  else if ((!d || active) && el.querySelector('.tdl-ic')) el.querySelector('.tdl-ic').remove();
  if (paused && !el.querySelector('.tdl-pause')) el.append(h('span', { class: 'tdl-pause', html: icon('pause') }));
  else if (!paused && el.querySelector('.tdl-pause')) el.querySelector('.tdl-pause').remove();
}

/** Bring every tile under root up to date. */
export function updateTileDownloads(root) {
  if (!root) return;
  root.querySelectorAll('.tile-dl').forEach((el) => paintTile(el, downloadFor(findGame(el.dataset.id))));
}

/** Changes worth rebuilding things for (status, not progress). */
export function downloadsSig() {
  return (state.downloads.items || []).map((d) => `${d.appid}:${d.status}`).join(',');
}
